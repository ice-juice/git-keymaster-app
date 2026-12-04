//! Cloudflare onboarding IPC. Progress is secret-free; completed configuration is session-bound.
use crate::cloudflare::{
    onboarding::{self, SetupRequest, SetupResult, SetupStatus},
    CfError, CfResult,
};
use crate::commands::{recover_lock, AppState};
use crate::vault::Vault;
use std::sync::{atomic::Ordering, Arc};
use tauri::{AppHandle, Manager, State, WebviewWindow};

struct Context {
    vault: Vault,
    epoch: u64,
    proxy: Option<crate::app_config::NetworkProxy>,
    valid: Arc<dyn Fn() -> bool + Send + Sync>,
}
fn context(app: &AppHandle, window: &WebviewWindow, state: &AppState) -> CfResult<Context> {
    if window.label() != "main" {
        return Err(CfError::new("INVALID_WINDOW", "此窗口不能管理云连接"));
    }
    let vault = crate::commands::clone_unlocked_vault(state).map_err(CfError::from_app)?;
    let epoch = state.session_epoch.load(Ordering::SeqCst);
    let workspace = vault.workspace_id().to_string();
    let root = vault.root().to_path_buf();
    let expected = vault.clone();
    let handle = app.clone();
    let valid = Arc::new(move || {
        let state = handle.state::<AppState>();
        if state.reset_busy.load(Ordering::SeqCst)
            || state.session_epoch.load(Ordering::SeqCst) != epoch
        {
            return false;
        }
        let active = recover_lock(&state.vault).as_ref().is_some_and(|v| {
            v.is_unlocked()
                && v.workspace_id() == workspace
                && v.root() == root
                && v.same_session(&expected)
        });
        active
    });
    let proxy = crate::net::for_cloud_sync(&recover_lock(&state.config));
    Ok(Context {
        vault,
        epoch,
        proxy,
        valid,
    })
}

#[tauri::command]
pub fn cloudflare_setup_start(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    request: SetupRequest,
) -> CfResult<SetupStatus> {
    crate::commands::ensure_writes_allowed(&state).map_err(CfError::from_app)?;
    let ctx = context(&app, &window, &state)?;
    let reuse = if request.storage_mode == "reuseSync" {
        let mut config = recover_lock(&state.config).cloud_sync.clone();
        if let Some(c) = config.as_mut() {
            if c.secret_access_key.is_empty() {
                c.secret_access_key = crate::store::cloud_sync_secret(&ctx.vault)
                    .map_err(CfError::from_app)?
                    .unwrap_or_default();
            }
        }
        config
    } else {
        None
    };
    onboarding::start(ctx.vault, ctx.epoch, request, reuse, ctx.proxy, ctx.valid)
}
#[tauri::command]
pub fn cloudflare_setup_status(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    task_id: Option<String>,
) -> CfResult<Option<SetupStatus>> {
    let ctx = context(&app, &window, &state)?;
    onboarding::status(&ctx.vault, ctx.epoch, task_id.as_deref())
}
#[tauri::command]
pub fn cloudflare_setup_continue(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    task_id: String,
    account_id: Option<String>,
) -> CfResult<SetupStatus> {
    crate::commands::ensure_writes_allowed(&state).map_err(CfError::from_app)?;
    let ctx = context(&app, &window, &state)?;
    onboarding::resume(
        ctx.vault, ctx.epoch, &task_id, account_id, ctx.proxy, ctx.valid,
    )
}
#[tauri::command]
pub fn cloudflare_setup_cancel(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    task_id: String,
) -> CfResult<SetupStatus> {
    let ctx = context(&app, &window, &state)?;
    onboarding::cancel(&ctx.vault, &task_id)
}
#[tauri::command]
pub fn cloudflare_setup_result(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    task_id: String,
) -> CfResult<SetupResult> {
    let ctx = context(&app, &window, &state)?;
    onboarding::result(&ctx.vault, ctx.epoch, &task_id)
}
