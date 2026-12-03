//! Camera permission is queried independently of camera device availability.

use crate::error::AppError;
use crate::error::Result;
use serde::{Deserialize, Serialize};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
#[cfg(target_os = "android")]
use tauri::Manager;
use tauri::{AppHandle, Runtime};

static CAMERA_REQUEST: Mutex<Option<(String, Arc<AtomicBool>)>> = Mutex::new(None);

struct CameraRequest {
    id: String,
    cancelled: Arc<AtomicBool>,
}
impl CameraRequest {
    fn begin(id: String) -> Result<Self> {
        if id.is_empty()
            || id.len() > 64
            || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        {
            return Err(AppError::Invalid("无效的相机请求标识".into()));
        }
        let mut active = CAMERA_REQUEST.lock().unwrap_or_else(|e| e.into_inner());
        if active.is_some() {
            return Err(AppError::Other(
                "系统相机授权仍在处理中，请关闭已有系统提示后重试。".into(),
            ));
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        *active = Some((id.clone(), cancelled.clone()));
        Ok(Self { id, cancelled })
    }
}
impl Drop for CameraRequest {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        let mut active = CAMERA_REQUEST.lock().unwrap_or_else(|e| e.into_inner());
        if active
            .as_ref()
            .is_some_and(|(id, token)| id == &self.id && Arc::ptr_eq(token, &self.cancelled))
        {
            *active = None;
        }
    }
}

#[tauri::command]
pub fn cancel_camera_permission(attempt_id: String) -> bool {
    let active = CAMERA_REQUEST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, token)) = active.as_ref().filter(|(id, _)| id == &attempt_id) {
        token.store(true, Ordering::Release);
        true
    } else {
        false
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraPermissionStatus {
    pub granted: bool,
    #[serde(default)]
    pub permanently_denied: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionState {
    NotDetermined,
    Granted,
    Denied,
    Restricted,
    Unavailable,
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionStatus {
    pub state: PermissionState,
    pub granted: bool,
    pub permanently_denied: bool,
    pub can_request: bool,
    pub settings_available: bool,
}

impl PermissionStatus {
    pub fn new(state: PermissionState, settings_available: bool) -> Self {
        Self {
            state,
            granted: state == PermissionState::Granted,
            permanently_denied: matches!(
                state,
                PermissionState::Denied | PermissionState::Restricted
            ),
            can_request: state == PermissionState::NotDetermined,
            settings_available,
        }
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    fn from_mobile(status: CameraPermissionStatus) -> Self {
        Self::new(
            if status.granted {
                PermissionState::Granted
            } else if status.permanently_denied {
                PermissionState::Denied
            } else {
                PermissionState::NotDetermined
            },
            true,
        )
    }
}

pub fn camera_authorization_state(value: i64) -> PermissionState {
    match value {
        0 => PermissionState::NotDetermined,
        1 => PermissionState::Restricted,
        2 => PermissionState::Denied,
        3 => PermissionState::Granted,
        _ => PermissionState::Unknown,
    }
}

#[tauri::command]
pub fn get_camera_permission() -> PermissionStatus {
    #[cfg(target_os = "macos")]
    {
        macos::status()
    }
    #[cfg(not(target_os = "macos"))]
    {
        PermissionStatus::new(
            PermissionState::Unknown,
            cfg!(any(target_os = "android", target_os = "ios")),
        )
    }
}

#[cfg(target_os = "android")]
struct CameraPermHandle<R: Runtime>(tauri::plugin::PluginHandle<R>);

pub fn init<R: Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri::plugin::Builder::new("camera-perm")
        .setup(|app, api| {
            #[cfg(target_os = "android")]
            {
                let handle =
                    api.register_android_plugin("com.jeck.gitkeymaster", "CameraPermPlugin")?;
                app.manage(CameraPermHandle(handle));
            }
            #[cfg(not(target_os = "android"))]
            {
                let _ = (app, api);
            }
            Ok(())
        })
        .build()
}

#[tauri::command]
pub async fn request_camera_permission(
    app: AppHandle,
    attempt_id: Option<String>,
) -> Result<PermissionStatus> {
    let request =
        CameraRequest::begin(attempt_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()))?;
    #[cfg(target_os = "android")]
    {
        let app = app.clone();
        return tauri::async_runtime::spawn_blocking(move || {
            let _request = request;
            let handle = app.state::<CameraPermHandle<tauri::Wry>>();
            handle
                .0
                .run_mobile_plugin::<CameraPermissionStatus>("requestCamera", ())
                .map(PermissionStatus::from_mobile)
                .map_err(|e| AppError::Other(format!("申请相机权限失败：{e}")))
        })
        .await
        .map_err(|e| AppError::Other(format!("申请相机权限中断：{e}")))?;
    }

    #[cfg(target_os = "ios")]
    {
        let _ = app;
        return tauri::async_runtime::spawn_blocking(move || {
            let _request = request;
            ios::request().map(PermissionStatus::from_mobile)
        })
        .await
        .map_err(|e| AppError::Other(format!("申请相机权限中断：{e}")))?;
    }

    #[cfg(target_os = "macos")]
    {
        let _ = app;
        return tauri::async_runtime::spawn_blocking(move || {
            let request = request;
            macos::request(&request.cancelled)
        })
        .await
        .map_err(|_| AppError::Other("申请相机权限中断".into()))?;
    }

    #[cfg(not(any(target_os = "android", target_os = "ios", target_os = "macos")))]
    {
        let _ = app;
        let _request = request;
        // OS permission cannot be read here. Let getUserMedia report its actual result.
        Ok(PermissionStatus::new(PermissionState::Unknown, false))
    }
}

#[tauri::command]
pub fn open_app_permission_settings(app: AppHandle, kind: Option<String>) -> Result<()> {
    let kind = kind.as_deref().unwrap_or("camera");
    if !matches!(kind, "camera" | "screenRecording") {
        return Err(AppError::Invalid("不支持的权限设置类型".into()));
    }
    #[cfg(target_os = "android")]
    {
        let handle = app.state::<CameraPermHandle<tauri::Wry>>();
        handle
            .0
            .run_mobile_plugin::<serde_json::Value>("openAppSettings", ())
            .map_err(|e| AppError::Other(format!("无法打开系统设置：{e}")))?;
        return Ok(());
    }

    #[cfg(target_os = "ios")]
    {
        let _ = app;
        return ios::open_settings();
    }

    #[cfg(target_os = "macos")]
    {
        let _ = app;
        macos::open_settings(kind)
    }
    #[cfg(not(any(target_os = "android", target_os = "ios", target_os = "macos")))]
    {
        let _ = app;
        Err(AppError::Unsupported("打开系统相机权限设置"))
    }
}

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apple_permission_states_are_not_collapsed_into_granted() {
        for (code, expected) in [
            (0, PermissionState::NotDetermined),
            (1, PermissionState::Restricted),
            (2, PermissionState::Denied),
            (3, PermissionState::Granted),
            (99, PermissionState::Unknown),
        ] {
            let status = PermissionStatus::new(camera_authorization_state(code), true);
            assert_eq!(status.state, expected);
            assert_eq!(status.granted, code == 3);
            assert_eq!(status.can_request, code == 0);
        }
    }

    #[test]
    fn camera_cancel_is_owned_and_keeps_single_request_until_finished() {
        let pending = CameraRequest::begin("camera-one".into()).unwrap();
        assert!(!cancel_camera_permission("other".into()));
        assert!(!pending.cancelled.load(Ordering::Acquire));
        assert!(cancel_camera_permission("camera-one".into()));
        assert!(pending.cancelled.load(Ordering::Acquire));
        assert!(CameraRequest::begin("camera-two".into()).is_err());
        drop(pending);
        let retry = CameraRequest::begin("camera-two".into()).unwrap();
        assert!(!cancel_camera_permission("camera-one".into()));
        assert!(!retry.cancelled.load(Ordering::Acquire));
    }
}

/// iOS：用 AVCaptureDevice 实问相机权限，禁止假装 granted。
#[cfg(target_os = "ios")]
mod ios {
    use super::CameraPermissionStatus;
    use crate::error::{AppError, Result};
    use block2::RcBlock;
    use objc2::runtime::{AnyClass, Bool};
    use objc2::{msg_send, MainThreadMarker};
    use objc2_foundation::{ns_string, NSString, NSURL};
    use objc2_ui_kit::UIApplication;
    use std::sync::mpsc;
    use std::time::Duration;

    #[link(name = "AVFoundation", kind = "framework")]
    extern "C" {}

    const TIMEOUT: Duration = Duration::from_secs(120);

    fn authorization_status() -> i64 {
        unsafe {
            let Some(cls) = AnyClass::get(c"AVCaptureDevice") else {
                return 0;
            };
            let media = ns_string!("vide");
            msg_send![cls, authorizationStatusForMediaType: media]
        }
    }

    pub fn request() -> Result<CameraPermissionStatus> {
        match authorization_status() {
            3 => Ok(CameraPermissionStatus {
                granted: true,
                permanently_denied: false,
            }),
            1 | 2 => Ok(CameraPermissionStatus {
                granted: false,
                permanently_denied: true,
            }),
            _ => request_access(),
        }
    }

    fn request_access() -> Result<CameraPermissionStatus> {
        let (tx, rx) = mpsc::channel();
        let kick = move || unsafe {
            let Some(cls) = AnyClass::get(c"AVCaptureDevice") else {
                let _ = tx.send(None);
                return;
            };
            let media = ns_string!("vide");
            let block = RcBlock::new(move |granted: Bool| {
                let _ = tx.send(Some(bool::from(granted)));
            });
            let _: () = msg_send![
                cls,
                requestAccessForMediaType: media,
                completionHandler: &*block
            ];
        };

        // 系统弹窗必须在主线程发起；等待放在 spawn_blocking 工作线程，避免卡死 UI。
        if MainThreadMarker::new().is_some() {
            return Err(AppError::Other("不能在主线程阻塞等待相机权限".into()));
        }
        dispatch2::DispatchQueue::main().exec_sync(kick);

        match rx.recv_timeout(TIMEOUT) {
            Ok(Some(true)) => Ok(CameraPermissionStatus {
                granted: true,
                permanently_denied: false,
            }),
            Ok(Some(false)) => Ok(CameraPermissionStatus {
                granted: false,
                permanently_denied: true,
            }),
            Ok(None) => Ok(CameraPermissionStatus {
                granted: false,
                permanently_denied: false,
            }),
            Err(_) => Err(AppError::Other("申请相机权限超时".into())),
        }
    }

    pub fn open_settings() -> Result<()> {
        fn open_now(mtm: MainThreadMarker) -> Result<()> {
            let ns = NSString::from_str("app-settings:");
            let nsurl = unsafe { NSURL::URLWithString(&ns) }
                .ok_or_else(|| AppError::Io("无法打开系统设置".into()))?;
            #[allow(deprecated)]
            let ok = unsafe { UIApplication::sharedApplication(mtm).openURL(&nsurl) };
            if !ok {
                return Err(AppError::Io("无法打开系统设置".into()));
            }
            Ok(())
        }

        if let Some(mtm) = MainThreadMarker::new() {
            return open_now(mtm);
        }
        let (tx, rx) = mpsc::channel();
        dispatch2::DispatchQueue::main().exec_sync(move || {
            let outcome = MainThreadMarker::new()
                .ok_or_else(|| AppError::Io("无法打开系统设置".into()))
                .and_then(open_now);
            let _ = tx.send(outcome);
        });
        rx.recv()
            .map_err(|_| AppError::Io("无法打开系统设置".into()))?
    }
}
