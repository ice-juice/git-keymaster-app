//! macOS：`NSWindow.sharingType = NSWindowSharingNone`，不用 Windows API。

use objc2::runtime::AnyObject;
use objc2::{msg_send, MainThreadMarker};
use tauri::{AppHandle, Manager};

/// `NSWindowSharingNone` / `NSWindowSharingReadOnly`
const SHARE_NONE: usize = 0;
const SHARE_READ_ONLY: usize = 1;

pub fn set_sharing_none(app: &AppHandle, protect: bool) {
    let _ = set_sharing_none_checked(app, protect);
}

pub fn set_sharing_none_checked(app: &AppHandle, protect: bool) -> Result<(), String> {
    if MainThreadMarker::new().is_some() {
        return set_on_main(app, protect);
    }
    let app_main = app.clone();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    app.run_on_main_thread(move || {
        let _ = tx.send(set_on_main(&app_main, protect));
    })
    .map_err(|_| "无法调度屏幕保护设置".to_string())?;
    rx.recv_timeout(std::time::Duration::from_secs(2))
        .map_err(|_| "应用屏幕保护设置超时".to_string())?
}

fn set_on_main(app: &AppHandle, protect: bool) -> Result<(), String> {
    let Some(win) = app.get_webview_window("main") else {
        return Err("主窗口不可用，屏幕保护尚未应用".into());
    };
    let Ok(ptr) = win.ns_window() else {
        return Err("无法取得 macOS 窗口".into());
    };
    let obj = ptr as *mut AnyObject;
    if obj.is_null() {
        return Err("macOS 窗口尚未创建".into());
    }
    let sharing = if protect { SHARE_NONE } else { SHARE_READ_ONLY };
    unsafe {
        let _: () = msg_send![obj, setSharingType: sharing];
        let actual: usize = msg_send![obj, sharingType];
        if actual != sharing {
            return Err("系统未接受窗口分享设置".into());
        }
    }
    // This verifies only the advisory flag, never whether a screenshot is blocked.
    Ok(())
}
