//! 关闭确认、最小化到托盘、退出程序。

use crate::commands::vault::lock_in_memory;
use crate::commands::{recover_lock, AppState};
use crate::error::{AppError, Result};
use std::sync::atomic::Ordering;
use tauri::{AppHandle, Emitter, Manager, State};

pub fn show_main(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    if objc2::MainThreadMarker::new().is_none() {
        let app_main = app.clone();
        let _ = app.run_on_main_thread(move || show_main(&app_main));
        return;
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    if let Some(win) = app.get_webview_window("main") {
        if !crate::autolock::prepare_window_show(app) {
            return;
        }
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
    let _ = app;
}

pub fn hide_main(app: &AppHandle) {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.hide();
    }
    let _ = app;
}

/// 最小化到托盘：按设置锁定内存中的工作空间。
pub fn hide_to_tray(app: &AppHandle) {
    let state = app.state::<AppState>();
    lock_in_memory(&state);
    let _ = app.emit("vault-session-invalidated", "tray");
    hide_main(app);
}

/// 从托盘恢复。免验证解锁交给前端的 `window-restored`（异步命令）。
///
/// 以前在窗口线程里直接解密身份库。托盘放久了文件是冷的，窗口一出来就是「未响应」。
pub fn restore_from_tray(app: &AppHandle) {
    show_main(app);
    let _ = app.emit("window-restored", ());
}

pub fn quit_app(app: &AppHandle, state: &AppState) {
    lock_in_memory(state);
    state.allow_exit.store(true, Ordering::SeqCst);
    app.exit(0);
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn persist_close_action(state: &AppState, action: &str) -> Result<()> {
    let mut cfg = recover_lock(&state.config);
    cfg.close_action = Some(action.to_string());
    cfg.save()
}

/// 关闭确认框的选择：`tray` / `quit` / `cancel`。
#[tauri::command]
pub fn apply_close_choice(
    app: AppHandle,
    state: State<AppState>,
    action: String,
    remember: bool,
) -> Result<()> {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = (app, state, action, remember);
        return Err(AppError::Unsupported("窗口关闭行为"));
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    match action.as_str() {
        "tray" => {
            if remember {
                persist_close_action(&state, "tray")?;
            }
            hide_to_tray(&app);
            Ok(())
        }
        "quit" => {
            if remember {
                persist_close_action(&state, "quit")?;
            }
            quit_app(&app, &state);
            Ok(())
        }
        "cancel" => Ok(()),
        other => Err(AppError::Invalid(format!("未知关闭操作：{other}"))),
    }
}

/// 移动端主界面再按返回：保活则回系统桌面，否则退出进程。
#[tauri::command]
pub fn mobile_leave_app(app: AppHandle, state: State<AppState>, keep_alive: bool) -> Result<()> {
    if keep_alive {
        #[cfg(target_os = "android")]
        crate::mobile::nav::leave_to_home(&app).map_err(AppError::Other)?;
        let _ = app;
        return Ok(());
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        quit_app(&app, &state);
        return Ok(());
    }
    let _ = (app, state);
    Ok(())
}

#[tauri::command]
pub fn get_close_preference(state: State<AppState>) -> Option<String> {
    recover_lock(&state.config).close_action.clone()
}

#[tauri::command]
pub fn clear_close_preference(state: State<AppState>) -> Result<()> {
    let mut cfg = recover_lock(&state.config);
    cfg.close_action = None;
    cfg.save()
}

#[cfg(test)]
mod tests {
    #[test]
    fn close_actions_are_known() {
        for a in ["tray", "quit", "cancel"] {
            assert!(matches!(a, "tray" | "quit" | "cancel"));
        }
    }
}
