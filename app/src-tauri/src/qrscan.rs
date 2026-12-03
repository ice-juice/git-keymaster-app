//! 二维码解码（图片/屏幕）与 otpauth 二维码生成。

use crate::error::{AppError, Result};
use crate::model::TotpEntry;
use crate::totp::{parse_otpauth, parse_otpauth_migration, ParsedOtpauth};
use image::{DynamicImage, ImageFormat};
use serde::Serialize;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc, Mutex,
};
use zeroize::Zeroize;

#[cfg(target_os = "macos")]
mod macos;

pub const MAX_SCAN_PIXELS: usize = 32_000_000;
pub const MAX_QR_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

pub fn image_size_supported(width: u32, height: u32) -> bool {
    width != 0 && height != 0 && u64::from(width) * u64::from(height) <= MAX_SCAN_PIXELS as u64
}

#[derive(Clone)]
pub struct ScanCancellation(Arc<ScanControl>);
struct ScanControl {
    cancelled: AtomicBool,
    native_inflight: AtomicUsize,
}
#[cfg(target_os = "macos")]
pub struct NativeScanWork(ScanCancellation);
#[cfg(target_os = "macos")]
impl Drop for NativeScanWork {
    fn drop(&mut self) {
        self.0 .0.native_inflight.fetch_sub(1, Ordering::AcqRel);
    }
}
impl ScanCancellation {
    pub fn cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }
    fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
    }
    #[cfg(target_os = "macos")]
    pub fn hold_native_work(&self) -> NativeScanWork {
        self.0.native_inflight.fetch_add(1, Ordering::AcqRel);
        NativeScanWork(self.clone())
    }
}

static ACTIVE_SCAN: Mutex<Option<(String, ScanCancellation)>> = Mutex::new(None);

pub struct ScanLease {
    pub attempt_id: String,
    pub cancellation: ScanCancellation,
}
impl Drop for ScanLease {
    fn drop(&mut self) {
        self.cancellation.cancel();
        if self.cancellation.0.native_inflight.load(Ordering::Acquire) != 0 {
            let token = self.cancellation.clone();
            std::thread::spawn(move || {
                // System dialogs/capture callbacks cannot always be cancelled. Keep
                // the single-flight slot until they release their buffers/closures.
                while token.0.native_inflight.load(Ordering::Acquire) != 0 {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                let mut active = ACTIVE_SCAN.lock().unwrap_or_else(|e| e.into_inner());
                if active
                    .as_ref()
                    .is_some_and(|(_, current)| Arc::ptr_eq(&current.0, &token.0))
                {
                    *active = None;
                }
            });
            return;
        }
        let mut active = ACTIVE_SCAN.lock().unwrap_or_else(|e| e.into_inner());
        if active
            .as_ref()
            .is_some_and(|(_, current)| Arc::ptr_eq(&current.0, &self.cancellation.0))
        {
            *active = None;
        }
    }
}

pub fn begin_scan(attempt_id: String) -> Result<ScanLease> {
    if attempt_id.is_empty()
        || attempt_id.len() > 64
        || !attempt_id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
    {
        return Err(AppError::Invalid("无效的扫描标识".into()));
    }
    let mut active = ACTIVE_SCAN.lock().unwrap_or_else(|e| e.into_inner());
    if active.is_some() {
        return Err(AppError::Other(
            "上一次屏幕扫描仍在清理，请稍后重试；系统授权窗口关闭后才能开始新的扫描。".into(),
        ));
    }
    let cancellation = ScanCancellation(Arc::new(ScanControl {
        cancelled: AtomicBool::new(false),
        native_inflight: AtomicUsize::new(0),
    }));
    *active = Some((attempt_id.clone(), cancellation.clone()));
    Ok(ScanLease {
        attempt_id,
        cancellation,
    })
}

pub fn cancel_scan(attempt_id: &str) -> bool {
    let active = ACTIVE_SCAN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((id, token)) = active.as_ref().filter(|(id, _)| id == attempt_id) {
        let _ = id;
        token.cancel();
        true
    } else {
        false
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenScanError {
    pub display: Option<String>,
    pub code: String,
    pub message: String,
}
impl ScreenScanError {
    pub fn new(display: Option<String>, code: &str, message: impl Into<String>) -> Self {
        Self {
            display,
            code: code.into(),
            message: message.into(),
        }
    }
    pub fn cancelled() -> Self {
        Self::new(None, "cancelled", "已取消扫描")
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenScanReport {
    pub attempt_id: String,
    pub hits: Vec<ScreenHit>,
    pub errors: Vec<ScreenScanError>,
    pub cancelled: bool,
    pub permission: crate::camera_perm::PermissionStatus,
}
impl ScreenScanReport {
    pub fn discard(&mut self) {
        for hit in &mut self.hits {
            hit.uri.zeroize();
            hit.parsed.secret.zeroize();
        }
        self.hits.clear();
        self.cancelled = true;
    }
}

pub fn screen_permission() -> crate::camera_perm::PermissionStatus {
    #[cfg(target_os = "macos")]
    {
        macos::permission()
    }
    #[cfg(not(target_os = "macos"))]
    {
        crate::camera_perm::PermissionStatus::new(
            crate::camera_perm::PermissionState::Unknown,
            false,
        )
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenHit {
    pub display: String,
    pub uri: String,
    pub parsed: ScreenParsed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenParsed {
    pub issuer: String,
    pub account: String,
    pub algorithm: String,
    pub digits: u8,
    pub period: u32,
    pub secret: String,
}

impl From<&ParsedOtpauth> for ScreenParsed {
    fn from(p: &ParsedOtpauth) -> Self {
        ScreenParsed {
            issuer: p.issuer.clone(),
            account: p.account.clone(),
            algorithm: p.algorithm.clone(),
            digits: p.digits,
            period: p.period,
            secret: p.secret.clone(),
        }
    }
}

pub fn decode_image_bytes(bytes: &[u8]) -> Result<Vec<String>> {
    if bytes.len() as u64 > MAX_QR_IMAGE_BYTES {
        return Err(AppError::Invalid(
            "二维码图片超过 64 MiB，请先裁剪图片。".into(),
        ));
    }
    let format = image::guess_format(bytes)
        .map_err(|_| AppError::Invalid("无法读取二维码图片格式".into()))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(32_768);
    limits.max_image_height = Some(32_768);
    limits.max_alloc = Some(MAX_SCAN_PIXELS as u64 * 4);
    let mut dimensions = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    dimensions.limits(limits.clone());
    let (width, height) = dimensions
        .into_dimensions()
        .map_err(|_| AppError::Invalid("无法读取二维码图片尺寸".into()))?;
    if !image_size_supported(width, height) {
        return Err(AppError::Invalid(
            "二维码图片超过 3200 万像素，请先裁剪需要识别的区域。".into(),
        ));
    }
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    reader.limits(limits);
    let img = reader
        .decode()
        .map_err(|_| AppError::Invalid("无法读取二维码图片，或图片超过解码内存上限".into()))?;
    decode_dynamic(&img)
}

fn decode_dynamic(img: &DynamicImage) -> Result<Vec<String>> {
    let luma = img.to_luma8();
    let mut prepared = rqrr::PreparedImage::prepare(luma);
    let mut out = Vec::new();
    for grid in prepared.detect_grids() {
        if let Ok((_, content)) = grid.decode() {
            let t = content.trim().to_string();
            if !t.is_empty() && !out.contains(&t) {
                out.push(t);
            }
        }
    }
    Ok(out)
}

pub fn import_from_image(bytes: &[u8]) -> Result<ParsedOtpauth> {
    let entries = import_all_from_image(bytes)?;
    Ok(entries.into_iter().next().unwrap())
}

pub fn import_all_from_image(bytes: &[u8]) -> Result<Vec<ParsedOtpauth>> {
    let texts = decode_image_bytes(bytes)?;
    let entries = collect_totp_from_texts(&texts);
    if entries.is_empty() {
        return Err(AppError::Invalid(
            "图片中未识别到 otpauth 或 Google 身份验证器导出二维码".into(),
        ));
    }
    Ok(entries)
}

pub fn collect_totp_from_texts(texts: &[String]) -> Vec<ParsedOtpauth> {
    let mut out = Vec::new();
    for t in texts {
        let lower = t.to_ascii_lowercase();
        if lower.starts_with("otpauth-migration://") {
            if let Ok(batch) = parse_otpauth_migration(t) {
                out.extend(batch.entries);
            }
        } else if lower.starts_with("otpauth://") {
            if let Ok(parsed) = parse_otpauth(t) {
                out.push(parsed);
            }
        }
    }
    out
}

fn stub_entry(p: &ParsedOtpauth) -> TotpEntry {
    TotpEntry {
        id: String::new(),
        issuer: p.issuer.clone(),
        account: p.account.clone(),
        note: None,
        url: None,
        group: None,
        algorithm: p.algorithm.clone(),
        digits: p.digits,
        period: p.period,
        icon: None,
        sort_order: 0,
        created_at: String::new(),
        updated_at: String::new(),
        has_seed: true,
    }
}

pub fn scan_screen(lease: &ScanLease) -> Result<ScreenScanReport> {
    let mut report = ScreenScanReport {
        attempt_id: lease.attempt_id.clone(),
        hits: vec![],
        errors: vec![],
        cancelled: false,
        permission: screen_permission(),
    };
    #[cfg(target_os = "macos")]
    {
        match macos::request_permission(&lease.cancellation) {
            Ok(permission) => report.permission = permission,
            Err(error) => {
                report.errors.push(error);
                report.cancelled = lease.cancellation.cancelled();
                return Ok(report);
            }
        }
        if !report.permission.granted {
            report.errors.push(ScreenScanError::new(
                None,
                "permissionRequired",
                "尚未获得屏幕录制权限。可打开系统设置后重试，或直接导入二维码图片。",
            ));
            return Ok(report);
        }
        let (frames, errors) = macos::capture(&lease.cancellation);
        report.errors = errors;
        for frame in frames {
            if lease.cancellation.cancelled() {
                break;
            }
            if let Some(image) =
                image::RgbaImage::from_raw(frame.width, frame.height, frame.rgba.to_vec())
            {
                append_captured(&mut report, frame.name, DynamicImage::ImageRgba8(image));
            }
        }
    }
    #[cfg(windows)]
    {
        let monitors = xcap::Monitor::all()
            .map_err(|_| AppError::Other("无法枚举显示器，请重试或改用图片导入。".into()))?;
        let mut total_pixels = 0usize;
        for (index, monitor) in monitors.iter().enumerate() {
            if lease.cancellation.cancelled() {
                break;
            }
            let name = format!("显示器 {}", index + 1);
            let pixels = (monitor.width().unwrap_or(0) as usize)
                .checked_mul(monitor.height().unwrap_or(0) as usize)
                .unwrap_or(usize::MAX);
            total_pixels = total_pixels.saturating_add(pixels);
            if pixels == 0 || total_pixels > MAX_SCAN_PIXELS {
                report.errors.push(ScreenScanError::new(
                    Some(name),
                    "imageTooLarge",
                    "显示器分辨率总量超过扫描上限，请改用图片导入。",
                ));
                continue;
            }
            match monitor.capture_image() {
                Ok(captured) => {
                    append_captured(&mut report, name, DynamicImage::ImageRgba8(captured))
                }
                Err(_) => report.errors.push(ScreenScanError::new(
                    Some(name),
                    "captureFailed",
                    "此显示器抓取失败，可能已断开；其他显示器结果仍可使用。",
                )),
            }
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    report.errors.push(ScreenScanError::new(
        None,
        "unsupported",
        "当前平台未提供屏幕扫码，请改用图片或 otpauth URI 导入。",
    ));
    if lease.cancellation.cancelled() {
        report.discard();
    }
    Ok(report)
}

fn append_captured(report: &mut ScreenScanReport, display: String, mut image: DynamicImage) {
    let texts = decode_dynamic(&image).unwrap_or_default();
    if let Some(rgba) = image.as_mut_rgba8() {
        rgba.as_mut().zeroize();
    }
    let entries = collect_totp_from_texts(&texts);
    if entries.is_empty() && !texts.is_empty() {
        report.errors.push(ScreenScanError::new(
            Some(display.clone()),
            "unsupportedQr",
            "发现二维码，但不是可导入的验证码格式。",
        ));
    }
    for mut parsed in entries {
        report.hits.push(ScreenHit {
            display: display.clone(),
            uri: crate::totp::build_otpauth(&stub_entry(&parsed), &parsed.secret),
            parsed: ScreenParsed::from(&parsed),
        });
        parsed.secret.zeroize();
    }
    for mut text in texts {
        text.zeroize();
    }
}

pub fn render_otpauth_png_b64(uri: &str) -> Result<String> {
    render_qr_png_b64(uri)
}

pub fn render_qr_png_b64(payload: &str) -> Result<String> {
    let code = qrcode::QrCode::new(payload.as_bytes())
        .map_err(|_| AppError::Invalid("无法生成二维码（内容过长或非法）".into()))?;
    let img = code
        .render::<image::Luma<u8>>()
        .quiet_zone(true)
        .min_dimensions(240, 240)
        .build();
    let mut png = Vec::new();
    {
        let mut cursor = std::io::Cursor::new(&mut png);
        img.write_to(&mut cursor, ImageFormat::Png)
            .map_err(|_| AppError::Invalid("二维码 PNG 编码失败".into()))?;
    }
    use base64::Engine;
    Ok(base64::engine::general_purpose::STANDARD.encode(png))
}

#[cfg(test)]
mod tests {
    #[test]
    fn cancelled_scan_cannot_cancel_a_replacement() {
        let first = super::begin_scan("scan-one".into()).unwrap();
        assert!(super::begin_scan("scan-two".into()).is_err());
        assert!(super::cancel_scan("scan-one"));
        assert!(super::begin_scan("scan-two".into()).is_err());
        drop(first);
        let second = super::begin_scan("scan-two".into()).unwrap();
        assert!(!super::cancel_scan("scan-one"));
        assert!(!second.cancellation.cancelled());
    }

    #[test]
    fn discarded_scan_never_returns_totp_secrets() {
        let mut report = super::ScreenScanReport {
            attempt_id: "old".into(),
            hits: vec![super::ScreenHit {
                display: "test".into(),
                uri: "otpauth://totp/test?secret=JBSWY3DP".into(),
                parsed: super::ScreenParsed {
                    issuer: "test".into(),
                    account: "test".into(),
                    algorithm: "SHA1".into(),
                    digits: 6,
                    period: 30,
                    secret: "JBSWY3DP".into(),
                },
            }],
            errors: vec![],
            cancelled: false,
            permission: crate::camera_perm::PermissionStatus::new(
                crate::camera_perm::PermissionState::Unknown,
                false,
            ),
        };
        report.discard();
        let serialized = serde_json::to_string(&report).unwrap();
        assert!(report.cancelled);
        assert!(!serialized.contains("JBSWY3DP"));
    }

    #[test]
    fn malformed_scan_id_is_rejected_before_capture() {
        assert!(super::begin_scan("../../other".into()).is_err());
    }

    #[test]
    fn image_limit_rejects_zero_huge_and_overflow_dimensions() {
        assert!(!super::image_size_supported(7680, 4320));
        assert!(super::image_size_supported(3840, 2160));
        assert!(!super::image_size_supported(0, 100));
        assert!(!super::image_size_supported(u32::MAX, u32::MAX));
    }
}
