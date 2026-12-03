//! GitHub CLI integration. Credentials stay with gh; cancellation never logs out an account.
#[path = "../gh/mod.rs"]
mod managed;

use crate::error::{AppError, Result};
pub use managed::{GhCliStatus, GhLoginAttempt};

#[tauri::command(async)]
pub async fn gh_cli_status() -> Result<GhCliStatus> {
    tauri::async_runtime::spawn_blocking(managed::status)
        .await
        .map_err(|_| AppError::Other("查询 GitHub CLI 状态中断".into()))
}

#[tauri::command]
pub fn gh_cli_login(
    accept_storage_risk: bool,
    require_secure_storage: Option<bool>,
) -> Result<GhLoginAttempt> {
    managed::start(accept_storage_risk, require_secure_storage.unwrap_or(false))
}

#[tauri::command]
pub fn gh_cli_login_state(attempt_id: Option<String>) -> Result<Option<GhLoginAttempt>> {
    managed::current(attempt_id.as_deref())
}

#[tauri::command]
pub fn gh_cli_cancel(attempt_id: String) -> Result<GhLoginAttempt> {
    managed::cancel(&attempt_id)
}

pub fn shutdown_login() {
    managed::shutdown();
}
