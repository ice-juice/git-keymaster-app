use super::{camera_authorization_state, PermissionState, PermissionStatus};
use crate::error::{AppError, Result};
use block2::RcBlock;
use objc2::runtime::{AnyClass, Bool};
use objc2::{msg_send, MainThreadMarker};
use objc2_foundation::ns_string;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

#[link(name = "AVFoundation", kind = "framework")]
extern "C" {}

pub fn status() -> PermissionStatus {
    let Some(cls) = AnyClass::get(c"AVCaptureDevice") else {
        return PermissionStatus::new(PermissionState::Unavailable, true);
    };
    let value: i64 = unsafe { msg_send![cls, authorizationStatusForMediaType: ns_string!("vide")] };
    PermissionStatus::new(camera_authorization_state(value), true)
}

pub fn request(cancelled: &Arc<AtomicBool>) -> Result<PermissionStatus> {
    if cancelled.load(Ordering::Acquire) || crate::autolock::security_gate_closed() {
        return Err(AppError::Other("相机请求已取消或保险库正在锁定。".into()));
    }
    let before = status();
    if !before.can_request {
        return Ok(before);
    }
    if MainThreadMarker::new().is_some() {
        return Err(AppError::Other("不能在主线程等待相机授权".into()));
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let queued_cancel = cancelled.clone();
    dispatch2::DispatchQueue::main().exec_async(move || unsafe {
        if queued_cancel.load(Ordering::Acquire) || crate::autolock::security_gate_closed() {
            let _ = tx.send(false); return;
        }
        let Some(cls) = AnyClass::get(c"AVCaptureDevice") else {
            let _ = tx.send(false); return;
        };
        let callback = RcBlock::new(move |allowed: Bool| { let _ = tx.send(allowed.as_bool()); });
        let _: () = msg_send![cls, requestAccessForMediaType: ns_string!("vide"), completionHandler: &*callback];
    });
    rx.recv_timeout(Duration::from_secs(120))
        .map_err(|_| AppError::Other("相机授权等待超时；可在系统设置中确认后重试".into()))?;
    if cancelled.load(Ordering::Acquire) || crate::autolock::security_gate_closed() {
        return Err(AppError::Other("相机请求已取消或保险库正在锁定。".into()));
    }
    Ok(status())
}

pub fn open_settings(kind: &str) -> Result<()> {
    let url = match kind {
        "screenRecording" => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
        }
        "camera" => "x-apple.systempreferences:com.apple.preference.security?Privacy_Camera",
        _ => return Err(AppError::Invalid("不支持的权限设置类型".into())),
    };
    let result = std::process::Command::new("/usr/bin/open")
        .arg(url)
        .status()?;
    if result.success() {
        Ok(())
    } else {
        Err(AppError::Other(
            "无法打开系统设置。请前往系统设置 → 隐私与安全性 → 相机或屏幕录制。".into(),
        ))
    }
}
