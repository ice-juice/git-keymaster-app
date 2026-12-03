//! Dedicated native OAuth IPC. No secret-bearing response or arbitrary URL API.
use crate::commands::{recover_lock, AppState};
use crate::github_auth::{
    actions::{KeyOutcome, RecoveryOutcome},
    manager::{AuthManager, ConnectionsView, SessionLease},
    models::{AttemptView, ConnectionSummary},
    protocol::{GitHubHttp, OrganizationPage},
    AuthError, AuthResult,
};
use std::sync::{atomic::Ordering, Arc};
use tauri::{AppHandle, Manager, State, WebviewWindow};

fn context(
    app: &AppHandle,
    window: &WebviewWindow,
    state: &AppState,
) -> AuthResult<(Arc<AuthManager>, SessionLease)> {
    if !cfg!(any(windows, target_os = "macos", target_os = "linux")) {
        return Err(AuthError::new(
            "OAUTH_UNSUPPORTED_PLATFORM",
            "此平台暂不支持原生 GitHub 连接",
        ));
    }
    if window.label() != "main" {
        return Err(AuthError::invalid());
    }
    if state.reset_busy.load(Ordering::SeqCst) {
        return Err(AuthError::busy());
    }
    if recover_lock(&state.config).load_error.is_some() {
        return Err(AuthError::catalog());
    }
    let (workspace, root, epoch) = {
        let guard = recover_lock(&state.vault);
        let vault = guard
            .as_ref()
            .filter(|v| v.is_unlocked())
            .ok_or_else(AuthError::locked)?;
        (
            vault.workspace_id().to_string(),
            vault.root().to_path_buf(),
            state.session_epoch.load(Ordering::SeqCst),
        )
    };
    let config_root = crate::identity::app_config_dir();
    if !config_root.is_absolute() || config_root.starts_with(std::env::temp_dir()) {
        return Err(AuthError::catalog());
    }
    let manager = state.github_auth.clone();
    let expected_workspace = workspace.clone();
    let handle = app.clone();
    let guard = Arc::new(move |operation: &mut dyn FnMut() -> AuthResult<()>| {
        let state = handle.state::<AppState>();
        let current = recover_lock(&state.vault);
        if state.reset_busy.load(Ordering::SeqCst)
            || state.session_epoch.load(Ordering::SeqCst) != epoch
            || !current.as_ref().is_some_and(|v| {
                v.is_unlocked() && v.workspace_id() == expected_workspace && v.root() == root
            })
        {
            return Err(AuthError::stale());
        }
        operation()
    });
    let lease = SessionLease::new(
        workspace,
        epoch,
        config_root,
        guard,
        manager.cancellation_signal(),
    );
    Ok((manager, lease))
}

fn http(state: &AppState, manager: &AuthManager) -> AuthResult<GitHubHttp> {
    let proxy = crate::net::effective(&recover_lock(&state.config));
    GitHubHttp::new(manager.configured_client_id()?, proxy.as_ref())
}

#[tauri::command]
pub async fn github_connections_list(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> AuthResult<ConnectionsView> {
    let (manager, lease) = context(&app, &window, &state)?;
    manager.list(lease).await
}

#[tauri::command]
pub async fn github_device_start(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    request_id: String,
    target_connection_id: Option<String>,
) -> AuthResult<AttemptView> {
    crate::commands::ensure_writes_allowed(&state).map_err(|_| AuthError::busy())?;
    let (manager, lease) = context(&app, &window, &state)?;
    let http = http(&state, &manager)?;
    manager
        .start(lease, http, request_id, target_connection_id)
        .await
}

#[tauri::command]
pub fn github_device_status(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    attempt_id: String,
) -> AuthResult<AttemptView> {
    let (manager, lease) = context(&app, &window, &state)?;
    manager.status(&attempt_id, &lease)
}

#[tauri::command]
pub fn github_device_cancel(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    attempt_id: String,
) -> AuthResult<AttemptView> {
    let (manager, lease) = context(&app, &window, &state)?;
    manager.cancel(&attempt_id, &lease)
}

#[tauri::command]
pub async fn github_connection_confirm(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    attempt_id: String,
    expected_github_user_id: String,
) -> AuthResult<ConnectionSummary> {
    let (manager, lease) = context(&app, &window, &state)?;
    manager
        .confirm(&attempt_id, &expected_github_user_id, lease)
        .await
}

#[tauri::command]
pub async fn github_connection_verify(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    connection_id: String,
) -> AuthResult<ConnectionSummary> {
    let (manager, lease) = context(&app, &window, &state)?;
    let http = http(&state, &manager)?;
    manager.verify(lease, http, &connection_id).await
}

#[tauri::command]
pub async fn github_connection_bind(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    connection_id: String,
    expected_workspace_id: String,
    expected_github_user_id: String,
) -> AuthResult<ConnectionSummary> {
    let (manager, lease) = context(&app, &window, &state)?;
    if lease.workspace_id != expected_workspace_id {
        return Err(AuthError::stale());
    }
    let http = http(&state, &manager)?;
    manager
        .bind(lease, http, &connection_id, &expected_github_user_id)
        .await
}

#[tauri::command]
pub async fn github_connection_disconnect(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    connection_id: String,
    mode: String,
) -> AuthResult<()> {
    let (manager, lease) = context(&app, &window, &state)?;
    let device = match mode.as_str() {
        "device" => true,
        "workspace" => false,
        _ => return Err(AuthError::invalid()),
    };
    manager.disconnect(lease, &connection_id, device).await
}

#[tauri::command]
pub async fn github_orgs_list(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    connection_id: String,
    page: Option<u32>,
) -> AuthResult<OrganizationPage> {
    let (manager, lease) = context(&app, &window, &state)?;
    let http = http(&state, &manager)?;
    manager
        .organizations(lease, http, &connection_id, page.unwrap_or(1))
        .await
}

#[tauri::command]
pub async fn github_public_key_add(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    connection_id: String,
    expected_github_user_id: String,
    key_id: String,
    expected_fingerprint: String,
    title: String,
    operation_id: String,
    retry_after_operation_id: Option<String>,
) -> AuthResult<KeyOutcome> {
    crate::commands::ensure_writes_allowed(&state).map_err(|_| AuthError::busy())?;
    let (manager, lease) = context(&app, &window, &state)?;
    let public_key = {
        let guard = recover_lock(&state.vault);
        let vault = guard
            .as_ref()
            .filter(|v| v.is_unlocked() && v.workspace_id() == lease.workspace_id)
            .ok_or_else(AuthError::stale)?;
        let data = crate::store::load_data(vault).map_err(|_| {
            AuthError::new("OAUTH_KEY_UNAVAILABLE", "无法读取当前工作空间的 SSH 公钥")
        })?;
        data.keys
            .iter()
            .find(|k| k.id == key_id)
            .map(|k| k.public_openssh.clone())
            .ok_or_else(AuthError::invalid)?
    };
    let http = http(&state, &manager)?;
    manager
        .upload_key(
            lease,
            http,
            &connection_id,
            &expected_github_user_id,
            &expected_fingerprint,
            public_key,
            title,
            operation_id,
            retry_after_operation_id,
        )
        .await
}

#[tauri::command]
pub async fn github_connections_cleanup(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    include_orphans: Option<bool>,
) -> AuthResult<usize> {
    let (manager, lease) = context(&app, &window, &state)?;
    manager
        .cleanup(lease, include_orphans.unwrap_or(false))
        .await
}

#[tauri::command]
pub async fn github_connections_recover(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> AuthResult<RecoveryOutcome> {
    let (manager, lease) = context(&app, &window, &state)?;
    let http = http(&state, &manager)?;
    manager.recover_connections(lease, http).await
}
