//! macOS 14+ uses SCScreenshotManager, not the deprecated xcap monitor path.
//! Only APIs available in 14.0 are called; API availability and TCC behavior still
//! require acceptance on the minimum supported OS and signed package.
use super::{ScanCancellation, ScreenScanError, MAX_SCAN_PIXELS};
use crate::camera_perm::{PermissionState, PermissionStatus};
use block2::RcBlock;
use objc2::AnyThread;
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration, SCWindow,
};
use std::{
    ffi::c_void,
    sync::mpsc,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

pub struct CapturedFrame {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub rgba: Zeroizing<Vec<u8>>,
}

enum CaptureEvent {
    Count(usize),
    Frame(Result<CapturedFrame, ScreenScanError>),
}

#[repr(C)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGImageGetWidth(image: *const c_void) -> usize;
    fn CGImageGetHeight(image: *const c_void) -> usize;
    fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
    fn CGColorSpaceRelease(space: *mut c_void);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits: usize,
        row: usize,
        color: *mut c_void,
        info: u32,
    ) -> *mut c_void;
    fn CGContextDrawImage(context: *mut c_void, rect: Rect, image: *const c_void);
    fn CGContextRelease(context: *mut c_void);
}

pub fn permission() -> PermissionStatus {
    let granted = unsafe { CGPreflightScreenCaptureAccess() };
    // CoreGraphics only exposes a Boolean. false cannot distinguish "never asked"
    // from denied/restricted, so it must not be mislabeled as a known denial.
    let mut status = PermissionStatus::new(
        if granted {
            PermissionState::Granted
        } else {
            PermissionState::Unknown
        },
        true,
    );
    status.can_request = !granted;
    status
}

pub fn request_permission(cancel: &ScanCancellation) -> Result<PermissionStatus, ScreenScanError> {
    if cancel.cancelled() || crate::autolock::security_gate_closed() {
        return Err(ScreenScanError::cancelled());
    }
    let before = permission();
    if before.granted {
        return Ok(before);
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let pending = cancel.hold_native_work();
    let request_cancel = cancel.clone();
    dispatch2::DispatchQueue::main().exec_async(move || {
        let _keep_until_dialog_returns = &pending;
        // A cancelled request queued behind other main-thread work must never
        // open a new system dialog after its scanner has been dismissed.
        if request_cancel.cancelled() || crate::autolock::security_gate_closed() {
            let _ = tx.send(false);
            return;
        }
        let result = unsafe { CGRequestScreenCaptureAccess() };
        let _ = tx.send(result);
    });
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        if cancel.cancelled() {
            return Err(ScreenScanError::cancelled());
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(_) => return Ok(permission()),
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < deadline => (),
            _ => {
                return Err(ScreenScanError::new(
                    None,
                    "permissionTimeout",
                    "屏幕录制授权等待超时，请在系统设置中确认后重试。",
                ))
            }
        }
    }
}

pub fn capture(cancel: &ScanCancellation) -> (Vec<CapturedFrame>, Vec<ScreenScanError>) {
    if cancel.cancelled() || crate::autolock::security_gate_closed() {
        return (Vec::new(), Vec::new());
    }
    let (tx, rx) = mpsc::channel();
    let stop = cancel.clone();
    let pending = cancel.hold_native_work();
    let callback = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            let _keep_until_callback_released = &pending;
            if stop.cancelled() {
                return;
            }
            if content.is_null() || !error.is_null() {
                let _ = tx.send(CaptureEvent::Count(1));
                let _ = tx.send(CaptureEvent::Frame(Err(native_error(None, error))));
                return;
            }
            unsafe {
                let displays = (*content).displays();
                let count = displays.len();
                let _ = tx.send(CaptureEvent::Count(count));
                let mut total_pixels = 0usize;
                for (index, display) in displays.iter().enumerate() {
                    if stop.cancelled() {
                        break;
                    }
                    let name = format!("显示器 {}", display.displayID());
                    let width = usize::try_from(display.width()).unwrap_or(0);
                    let height = usize::try_from(display.height()).unwrap_or(0);
                    let pixels = width.checked_mul(height).unwrap_or(usize::MAX);
                    total_pixels = total_pixels.saturating_add(pixels);
                    if width == 0 || height == 0 || total_pixels > MAX_SCAN_PIXELS || index >= 8 {
                        let _ = tx.send(CaptureEvent::Frame(Err(ScreenScanError::new(
                            Some(name),
                            "imageTooLarge",
                            "显示器分辨率总量超过本次扫描上限，请改用选定图片导入。",
                        ))));
                        continue;
                    }
                    let excluded: objc2::rc::Retained<NSArray<SCWindow>> = NSArray::new();
                    let filter = SCContentFilter::initWithDisplay_excludingWindows(
                        SCContentFilter::alloc(),
                        &display,
                        &excluded,
                    );
                    let config = SCStreamConfiguration::new();
                    config.setWidth(width);
                    config.setHeight(height);
                    config.setShowsCursor(false);
                    let frame_tx = tx.clone();
                    let frame_stop = stop.clone();
                    let frame_pending = stop.hold_native_work();
                    let capture_callback =
                        RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
                            let _keep_until_frame_released = &frame_pending;
                            if frame_stop.cancelled() {
                                return;
                            }
                            let result = if image.is_null() || !error.is_null() {
                                Err(native_error(Some(name.clone()), error))
                            } else {
                                copy_rgba(image, name.clone())
                            };
                            let _ = frame_tx.send(CaptureEvent::Frame(result));
                        });
                    SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
                        &filter,
                        &config,
                        Some(&capture_callback),
                    );
                }
            }
        },
    );
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(false, true, &callback);
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut remaining = None;
    let mut frames = Vec::new();
    let mut errors = Vec::new();
    while remaining != Some(0) {
        if cancel.cancelled() {
            break;
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(CaptureEvent::Count(count)) => remaining = Some(count),
            Ok(CaptureEvent::Frame(result)) => {
                if let Some(left) = remaining.as_mut() {
                    *left = left.saturating_sub(1);
                }
                match result {
                    Ok(frame) => frames.push(frame),
                    Err(error) => errors.push(error),
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < deadline => (),
            _ => {
                errors.push(ScreenScanError::new(
                    None,
                    "captureTimeout",
                    "部分显示器抓取超时；可以重试或导入二维码图片。",
                ));
                break;
            }
        }
    }
    (frames, errors)
}

fn native_error(display: Option<String>, error: *mut NSError) -> ScreenScanError {
    let code = if error.is_null() {
        0
    } else {
        unsafe { (*error).code() }
    };
    // Never stringify native error userInfo, which may contain display/window names.
    match code {
        -3801 => ScreenScanError::new(
            display,
            "permissionDenied",
            "未获屏幕录制访问权限。请在系统设置 → 隐私与安全性 → 屏幕录制中允许访问，再返回重试。",
        ),
        -3806 | -3807 => ScreenScanError::new(
            display,
            "displayUnavailable",
            "显示器已断开或当前无法抓取，请重新扫描。",
        ),
        _ => ScreenScanError::new(
            display,
            "captureFailed",
            format!("系统未能抓取此显示器（错误码 {code}），请重试或改用图片导入。"),
        ),
    }
}

fn copy_rgba(image: *mut CGImage, name: String) -> Result<CapturedFrame, ScreenScanError> {
    unsafe {
        let image = image.cast::<c_void>();
        let width = CGImageGetWidth(image);
        let height = CGImageGetHeight(image);
        let pixels = width.checked_mul(height).unwrap_or(usize::MAX);
        if pixels == 0
            || pixels > MAX_SCAN_PIXELS
            || width > u32::MAX as usize
            || height > u32::MAX as usize
        {
            return Err(ScreenScanError::new(
                Some(name),
                "imageTooLarge",
                "抓取图像超过扫描上限。",
            ));
        }
        let mut rgba = Zeroizing::new(vec![0; pixels * 4]);
        let space = CGColorSpaceCreateDeviceRGB();
        if space.is_null() {
            return Err(ScreenScanError::new(
                Some(name),
                "captureFailed",
                "无法创建截图颜色空间。",
            ));
        }
        // RGBA 8-bit, premultiplied alpha last, big-endian byte order.
        let context = CGBitmapContextCreate(
            rgba.as_mut_ptr().cast(),
            width,
            height,
            8,
            width * 4,
            space,
            1 | (4 << 12),
        );
        CGColorSpaceRelease(space);
        if context.is_null() {
            return Err(ScreenScanError::new(
                Some(name),
                "captureFailed",
                "无法创建截图缓冲区。",
            ));
        }
        CGContextDrawImage(
            context,
            Rect {
                x: 0.0,
                y: 0.0,
                width: width as f64,
                height: height as f64,
            },
            image,
        );
        CGContextRelease(context);
        Ok(CapturedFrame {
            name,
            width: width as u32,
            height: height as u32,
            rgba,
        })
    }
}
