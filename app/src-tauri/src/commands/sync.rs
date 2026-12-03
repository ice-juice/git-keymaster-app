//! 云端同步与本地离线备份 IPC 命令（M6 + v1.1）

use crate::app_config::{self, clamp_auto_sync_minutes};
use crate::commands::{recover_lock, AppState};
use crate::error::{AppError, Result};
use crate::sync::backup::{self, BackupSummary};
use crate::sync::engine::{self, CloudRestorePreview, CloudSyncStatus, SnapshotMeta, SyncResult};
use crate::sync::s3::{S3Client, S3Config};
use crate::vault::Vault;
use serde::Serialize;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, State};

const VIEW_CACHE_TTL: Duration = Duration::from_secs(45);

struct CloudViewCache {
    status: Mutex<Option<(Instant, CloudSyncStatus)>>,
    snapshots: Mutex<Option<(Instant, Vec<SnapshotMeta>)>>,
    client: Mutex<Option<(S3Config, S3Client)>>,
}

fn view_cache() -> &'static CloudViewCache {
    static CACHE: OnceLock<CloudViewCache> = OnceLock::new();
    CACHE.get_or_init(|| CloudViewCache {
        status: Mutex::new(None),
        snapshots: Mutex::new(None),
        client: Mutex::new(None),
    })
}

fn cached_status(max_age: Duration) -> Option<CloudSyncStatus> {
    let guard = view_cache().status.lock().ok()?;
    let (at, st) = guard.as_ref()?;
    (at.elapsed() <= max_age).then(|| st.clone())
}

fn last_status() -> Option<CloudSyncStatus> {
    view_cache()
        .status
        .lock()
        .ok()?
        .as_ref()
        .map(|(_, st)| st.clone())
}

fn store_status(st: CloudSyncStatus) {
    if let Ok(mut guard) = view_cache().status.lock() {
        *guard = Some((Instant::now(), st));
    }
}

fn cached_snapshots(max_age: Duration) -> Option<Vec<SnapshotMeta>> {
    let guard = view_cache().snapshots.lock().ok()?;
    let (at, items) = guard.as_ref()?;
    (at.elapsed() <= max_age).then(|| items.clone())
}

fn last_snapshots() -> Option<Vec<SnapshotMeta>> {
    view_cache()
        .snapshots
        .lock()
        .ok()?
        .as_ref()
        .map(|(_, items)| items.clone())
}

fn store_snapshots(items: Vec<SnapshotMeta>) {
    if let Ok(mut guard) = view_cache().snapshots.lock() {
        *guard = Some((Instant::now(), items));
    }
}

pub fn invalidate_cloud_view_cache() {
    invalidate_view_cache();
}

/// 启动/定时/编辑同步完成后写入界面缓存，避免用户稍后进页再打一遍云端。
pub fn remember_view_after_sync(vault: &Vault, client: &S3Client) {
    if let Ok(st) = engine::get_sync_status_lite(vault, client) {
        store_status(st);
    }
    if let Ok(items) = engine::list_snapshots(vault, client) {
        store_snapshots(items);
    }
}

fn invalidate_view_cache() {
    if let Ok(mut g) = view_cache().status.lock() {
        *g = None;
    }
    if let Ok(mut g) = view_cache().snapshots.lock() {
        *g = None;
    }
}

pub(crate) fn invalidate_client_cache() {
    let old = view_cache().client.lock().ok().and_then(|mut g| g.take());
    if old.is_some() {
        // reqwest::blocking::Client 在 Tokio worker 上 drop 会 panic。
        let _ = std::thread::Builder::new()
            .name("drop-s3-client".into())
            .spawn(move || drop(old));
    }
}

/// `reqwest::blocking` 不能在 `#[tauri::command(async)]` 的 Tokio 线程里创建或收尾。
async fn run_cloud_io<T, F>(f: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| AppError::Other(format!("云同步任务中断：{e}")))?
}

fn reuse_or_create_s3_client(
    sync_config: S3Config,
    app_cfg: &crate::app_config::AppConfig,
) -> Result<S3Client> {
    if let Ok(cache) = view_cache().client.lock() {
        if let Some((cfg, client)) = cache.as_ref() {
            if cfg == &sync_config {
                return Ok(client.clone());
            }
        }
    }
    let client = S3Client::from_app(sync_config.clone(), app_cfg)?;
    if let Ok(mut cache) = view_cache().client.lock() {
        *cache = Some((sync_config, client.clone()));
    }
    Ok(client)
}

fn clone_unlocked_vault(state: &AppState) -> Result<Vault> {
    crate::commands::clone_unlocked_vault(state)
}

fn reuse_s3_client(state: &AppState, sync_config: S3Config) -> Result<S3Client> {
    let app_cfg = recover_lock(&state.config).clone();
    reuse_or_create_s3_client(sync_config, &app_cfg)
}

// ==================== M6 本地加密备份导出/导入 ====================

#[tauri::command(async)]
pub fn export_vault_backup(
    state: State<AppState>,
    dest_path: String,
    password: String,
    access_password: String,
) -> Result<BackupSummary> {
    let vault = clone_unlocked_vault(&state)?;
    // 这一步会把全部私钥、账号密码、TOTP 种子和 PAT 打成一个可随手拷走的文件，
    // 加密口令还由调用方自己定。所以必须当场验访问密码，不吃免密查看窗口的便利——
    // 否则一台没锁的机器前，任何人点几下就能整仓带走。
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    vault.verify_password(&access_password)?;
    backup::export_backup(&vault, Path::new(&dest_path), &password)
}

#[tauri::command(async)]
pub fn inspect_vault_backup(
    src_path: String,
    password: String,
) -> Result<BackupSummary> {
    let payload = backup::inspect_backup(Path::new(&src_path), &password)?;
    Ok(backup::summarize(&payload))
}

#[tauri::command(async)]
pub fn import_vault_backup(
    app: AppHandle,
    state: State<AppState>,
    src_path: String,
    password: String,
    merge: bool,
) -> Result<BackupSummary> {
    crate::commands::ensure_writes_allowed(&state)?;
    let vault = clone_unlocked_vault(&state)?;
    let summary = backup::import_backup(&vault, Path::new(&src_path), &password, merge)?;
    crate::sync::scheduler::kick_publish(app);
    Ok(summary)
}

// ==================== v1.1 云端同步 ====================

#[tauri::command]
pub fn get_cloud_sync_config(state: State<AppState>) -> Result<Option<S3Config>> {
    let unlocked = crate::commands::vault_is_unlocked(&state);
    let config = recover_lock(&state.config);
    if unlocked {
        Ok(config.cloud_sync.clone())
    } else {
        Ok(config.redact_cloud_sync())
    }
}

#[tauri::command]
pub fn save_cloud_sync_config(
    app: AppHandle,
    state: State<AppState>,
    sync_config: Option<S3Config>,
) -> Result<()> {
    let vault = clone_unlocked_vault(&state)?;
    let configured = sync_config.is_some();
    let mut sync_config = sync_config;
    match sync_config.as_mut() {
        Some(cfg) => {
            if cfg.secret_access_key.trim().is_empty() {
                if let Some(sk) = crate::store::cloud_sync_secret(&vault)? {
                    cfg.secret_access_key = sk;
                }
            }
            if cfg.secret_access_key.trim().is_empty() {
                return Err(AppError::Invalid(
                    "请填写完整的 Endpoint、Bucket、Access Key 与 Secret Key".into(),
                ));
            }
            crate::store::set_cloud_sync_secret(&vault, Some(cfg.secret_access_key.clone()))?;
        }
        None => crate::store::set_cloud_sync_secret(&vault, None)?,
    }
    let mut config = recover_lock(&state.config);
    let _ = config.take_pending_legacy_secrets();
    config.cloud_sync = sync_config;
    config.save()?;
    drop(config);
    invalidate_view_cache();
    invalidate_client_cache();
    if configured {
        crate::sync::scheduler::capture_sync_key_from_state(&state);
        crate::sync::scheduler::refresh_background_sync(&app);
        crate::sync::scheduler::kick_full_sync(app);
    } else {
        crate::sync::scheduler::refresh_background_sync(&app);
    }
    Ok(())
}

#[tauri::command]
pub fn export_s3_config(
    state: State<AppState>,
    dest_path: String,
    sync_config: S3Config,
    access_password: String,
) -> Result<()> {
    let vault = clone_unlocked_vault(&state)?;
    export_s3_config_authorized(&vault, Path::new(&dest_path), sync_config, &access_password)
}

/// 导出文件带 Secret Key，必须当场验访问密码，不能只靠「已经解锁」。
pub fn export_s3_config_authorized(
    vault: &Vault,
    dest: &Path,
    mut sync_config: S3Config,
    access_password: &str,
) -> Result<()> {
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    vault.verify_password(access_password)?;
    if sync_config.secret_access_key.trim().is_empty() {
        if let Some(sk) = crate::store::cloud_sync_secret(vault)? {
            sync_config.secret_access_key = sk;
        }
    }
    if sync_config.secret_access_key.trim().is_empty() {
        return Err(AppError::Invalid("尚未配置 Secret Access Key".into()));
    }
    crate::sync::s3::write_s3_config_file(dest, &sync_config)
}

#[tauri::command]
pub fn import_s3_config(src_path: String) -> Result<S3Config> {
    let cfg = crate::sync::s3::read_s3_config_file(Path::new(&src_path))?;
    validate_s3_config(&cfg)?;
    Ok(cfg)
}

/// 手机端系统选文件给的是内容 URI，`std::fs` 读不到；由前端读成文本再解析。
#[tauri::command]
pub fn import_s3_config_text(raw: String) -> Result<S3Config> {
    let cfg = crate::sync::s3::parse_s3_config_file(&raw)?;
    validate_s3_config(&cfg)?;
    Ok(cfg)
}

#[tauri::command]
pub fn test_cloud_sync_config(state: State<AppState>, sync_config: S3Config) -> Result<u128> {
    let proxy = {
        let cfg = recover_lock(&state.config);
        crate::net::for_cloud_sync(&cfg)
    };
    let client = S3Client::new_with_proxy(sync_config, proxy.as_ref())?;
    client.test_connection()
}

#[tauri::command]
pub async fn get_cloud_sync_status(
    state: State<'_, AppState>,
    lite: Option<bool>,
) -> Result<CloudSyncStatus> {
    let lite = lite.unwrap_or(false);
    // 轻量进页刷新可复用热缓存；手动「刷新」走完整探测。
    if lite {
        if let Some(st) = cached_status(VIEW_CACHE_TTL) {
            return Ok(st);
        }
    }

    let vault = clone_unlocked_vault(&state)?;
    let (sync_config, app_cfg) = {
        let config = recover_lock(&state.config);
        (config.cloud_sync.clone(), config.clone())
    };

    let sync_config = match sync_config {
        Some(c) if c.has_usable_secret() => c,
        Some(_) | None => {
            let st = engine::local_sync_status(&vault, false)?;
            store_status(st.clone());
            return Ok(st);
        }
    };

    let st = run_cloud_io(move || {
        let client = reuse_or_create_s3_client(sync_config, &app_cfg)?;
        if lite {
            engine::get_sync_status_lite(&vault, &client)
        } else {
            engine::get_sync_status(&vault, &client)
        }
    })
    .await?;
    store_status(st.clone());
    Ok(st)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudSyncPageData {
    pub config: Option<S3Config>,
    pub auto_sync: AutoSyncSettings,
    pub status: CloudSyncStatus,
    pub snapshots: Vec<SnapshotMeta>,
    pub remote_fresh: bool,
}

/// 页面首屏：只读本地配置/计数与缓存，绝不访问云端。
#[tauri::command]
pub fn get_cloud_sync_page(state: State<AppState>) -> Result<CloudSyncPageData> {
    let vault = clone_unlocked_vault(&state)?;
    let (config, auto_sync) = {
        let cfg = recover_lock(&state.config);
        (
            cfg.cloud_sync.clone(),
            auto_sync_from_cfg(&cfg),
        )
    };

    let configured = config.is_some();
    // 只展示启动/自动同步留下的结果，进页不再探测云端。
    let status = last_status().unwrap_or(engine::local_sync_status(&vault, configured)?);
    let snapshots = last_snapshots().unwrap_or_default();
    let remote_fresh = true;

    Ok(CloudSyncPageData {
        config,
        auto_sync,
        status,
        snapshots,
        remote_fresh,
    })
}

#[tauri::command]
pub async fn cloud_sync_push(app: AppHandle, state: State<'_, AppState>) -> Result<SyncResult> {
    crate::commands::ensure_writes_allowed(&state)?;
    let vault = clone_unlocked_vault(&state)?;
    let (sync_config, app_cfg) = {
        let config = recover_lock(&state.config);
        (
            config
                .cloud_sync
                .clone()
                .filter(|c| c.has_usable_secret())
                .ok_or_else(|| AppError::Invalid("尚未配置云存储连接参数".into()))?,
            config.clone(),
        )
    };

    let app_done = app.clone();
    let result = run_cloud_io(move || {
        let client = reuse_or_create_s3_client(sync_config, &app_cfg)?;
        let progress = |p: engine::BlobSyncProgress| {
            let _ = app.emit("blob-sync-progress", &p);
        };
        let result = engine::push_to_cloud_with(&vault, &client, engine::BlobSyncScope::All, Some(&progress))?;
        let _ = crate::commands::write::reconcile_ssh_hosts(&vault);
        Ok(result)
    })
    .await?;
    invalidate_view_cache();
    let _ = app_done.emit("vault-data-changed", ());
    Ok(result)
}

#[tauri::command]
pub async fn cloud_sync_pull(app: AppHandle, state: State<'_, AppState>) -> Result<SyncResult> {
    let vault = clone_unlocked_vault(&state)?;
    let (sync_config, app_cfg) = {
        let config = recover_lock(&state.config);
        (
            config
                .cloud_sync
                .clone()
                .filter(|c| c.has_usable_secret())
                .ok_or_else(|| AppError::Invalid("尚未配置云存储连接参数".into()))?,
            config.clone(),
        )
    };

    let app_done = app.clone();
    let result = run_cloud_io(move || {
        let client = reuse_or_create_s3_client(sync_config, &app_cfg)?;
        let progress = |p: engine::BlobSyncProgress| {
            let _ = app.emit("blob-sync-progress", &p);
        };
        let result = engine::pull_from_cloud_with(&vault, &client, engine::BlobSyncScope::All, Some(&progress))?;
        let _ = crate::commands::write::reconcile_ssh_hosts(&vault);
        Ok(result)
    })
    .await?;
    invalidate_view_cache();
    let _ = app_done.emit("vault-data-changed", ());
    Ok(result)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoSyncSettings {
    pub minutes: u32,
    pub last_auto_sync_at: Option<String>,
    pub last_auto_sync_message: Option<String>,
    pub default_minutes: u32,
    pub sync_attachments_wifi_only: bool,
    pub sync_attachments_manual_only: bool,
}

fn auto_sync_from_cfg(cfg: &crate::app_config::AppConfig) -> AutoSyncSettings {
    AutoSyncSettings {
        minutes: cfg.auto_sync_minutes,
        last_auto_sync_at: cfg.last_auto_sync_at.clone(),
        last_auto_sync_message: cfg.last_auto_sync_message.clone(),
        default_minutes: app_config::DEFAULT_AUTO_SYNC_MINUTES,
        sync_attachments_wifi_only: cfg.sync_attachments_wifi_only,
        sync_attachments_manual_only: cfg.sync_attachments_manual_only,
    }
}

#[tauri::command]
pub fn get_auto_sync_settings(state: State<AppState>) -> AutoSyncSettings {
    auto_sync_from_cfg(&recover_lock(&state.config))
}

#[tauri::command]
pub fn set_auto_sync_minutes(app: AppHandle, state: State<AppState>, minutes: u32) -> Result<u32> {
    let minutes = clamp_auto_sync_minutes(minutes);
    {
        let mut cfg = recover_lock(&state.config);
        cfg.auto_sync_minutes = minutes;
        cfg.save()?;
    }
    crate::sync::scheduler::refresh_background_sync(&app);
    Ok(minutes)
}

#[tauri::command]
pub fn set_attachment_sync_guards(
    state: State<AppState>,
    wifi_only: bool,
    manual_only: bool,
) -> Result<AutoSyncSettings> {
    let mut cfg = recover_lock(&state.config);
    cfg.sync_attachments_wifi_only = wifi_only;
    cfg.sync_attachments_manual_only = manual_only;
    cfg.save()?;
    Ok(auto_sync_from_cfg(&cfg))
}

#[tauri::command]
pub fn report_network_unmetered(state: State<AppState>, unmetered: bool) {
    state
        .network_unmetered
        .store(unmetered, std::sync::atomic::Ordering::Relaxed);
}

fn require_client(state: &AppState) -> Result<S3Client> {
    if !crate::commands::vault_is_unlocked(state) {
        return Err(AppError::Locked);
    }
    let sync_config = state
        .config
        .lock()
        .unwrap()
        .cloud_sync
        .clone()
        .ok_or_else(|| AppError::Invalid("尚未配置云存储连接参数".into()))?;
    if !sync_config.has_usable_secret() {
        return Err(AppError::Locked);
    }
    reuse_s3_client(state, sync_config)
}

#[tauri::command]
pub async fn list_cloud_snapshots(
    state: State<'_, AppState>,
    force: Option<bool>,
) -> Result<Vec<SnapshotMeta>> {
    if !force.unwrap_or(false) {
        if let Some(items) = cached_snapshots(VIEW_CACHE_TTL) {
            return Ok(items);
        }
    }
    // 「立即同步」结束后还会强制拉一次快照。同步命令会占住窗口主线程。
    let vault = clone_unlocked_vault(&state)?;
    let (sync_config, app_cfg) = {
        let config = recover_lock(&state.config);
        let sync_config = config
            .cloud_sync
            .clone()
            .ok_or_else(|| AppError::Invalid("尚未配置云存储连接参数".into()))?;
        if !sync_config.has_usable_secret() {
            return Err(AppError::Locked);
        }
        (sync_config, config.clone())
    };
    let items = run_cloud_io(move || {
        let client = reuse_or_create_s3_client(sync_config, &app_cfg)?;
        engine::list_snapshots(&vault, &client)
    })
    .await?;
    store_snapshots(items.clone());
    Ok(items)
}

#[tauri::command(async)]
pub fn restore_cloud_snapshot(
    app: AppHandle,
    state: State<AppState>,
    snapshot_id: String,
) -> Result<SyncResult> {
    crate::commands::ensure_writes_allowed(&state)?;
    let vault = clone_unlocked_vault(&state)?;
    let client = require_client(&state)?;
    let mut result = engine::restore_snapshot(&vault, &client, &snapshot_id)?;
    if let Err(e) = crate::commands::write::reconcile_ssh_hosts(&vault) {
        result.message.push_str(&format!("；SSH 部署未完成：{e}"));
    }
    invalidate_view_cache();
    match engine::push_to_cloud(&vault, &client) {
        Ok(pushed) => result.message.push_str(&format!("；已推送到云端：{}", pushed.message)),
        Err(e) => result.message.push_str(&format!("；本地已恢复，但云端未确认提交：{e}")),
    }
    let _ = app.emit("vault-data-changed", ());
    Ok(result)
}

/// 手动「立即同步」走先拉后推：XChaCha20-Poly1305、压缩和阻塞 HTTP。
///
/// 同步命令会在收到 IPC 的线程上跑完。桌面这条线程就是窗口主线程，Windows 会标成「未响应」。
/// 安卓是 WebView 的 JavaBridge（`Ipc.postMessage` → `Rust.ipc`），堵住之后页面不能滑、不能点、返回键的
/// `evaluateJavascript` 也排不上。两端都要把活放进 `spawn_blocking`。
/// `reqwest::blocking` 也不能留在 async 命令的 Tokio worker 上。
#[tauri::command]
pub async fn run_auto_sync_now(app: AppHandle) -> Result<Option<SyncResult>> {
    run_cloud_io(move || crate::sync::scheduler::run(&app, "manual")).await
}

#[tauri::command]
pub async fn resolve_cloud_sync_conflicts(
    app: AppHandle,
    state: State<'_, AppState>,
    resolutions: Vec<crate::sync::conflicts::ConflictResolution>,
) -> Result<SyncResult> {
    crate::commands::ensure_writes_allowed(&state)?;
    clone_unlocked_vault(&state)?;
    run_cloud_io(move || {
        crate::sync::scheduler::run_resolving(&app, "resolve", Some(&resolutions))?
            .ok_or_else(|| AppError::Invalid("同步未执行，请确认保险库已解锁且云同步配置可用".into()))
    }).await
}

fn validate_s3_config(cfg: &S3Config) -> Result<()> {
    if cfg.endpoint.trim().is_empty()
        || cfg.bucket.trim().is_empty()
        || cfg.access_key_id.trim().is_empty()
        || cfg.secret_access_key.trim().is_empty()
    {
        return Err(AppError::Invalid(
            "请填写完整的 Endpoint、Bucket、Access Key 与 Secret Key".into(),
        ));
    }
    Ok(())
}

/// 新设备：用恢复密钥验证云端工作空间并预览资产（不落盘）。
#[tauri::command]
pub fn preview_cloud_restore(
    sync_config: S3Config,
    recovery_key: String,
) -> Result<CloudRestorePreview> {
    validate_s3_config(&sync_config)?;
    if recovery_key.trim().is_empty() {
        return Err(AppError::Invalid("请输入恢复密钥".into()));
    }
    let client = S3Client::from_app(sync_config, &crate::app_config::AppConfig::load())?;
    engine::preview_cloud_restore(&client, &recovery_key)
}

/// 新设备：用恢复密钥重建工作空间并拉取云端数据，再设置本机访问密码。
#[tauri::command(async)]
pub fn restore_from_cloud(
    app: AppHandle,
    state: State<AppState>,
    path: String,
    password: String,
    recovery_key: String,
    sync_config: S3Config,
    include_repos: Option<bool>,
    risk_acknowledgement: Option<String>,
) -> Result<SyncResult> {
    crate::commands::ensure_writes_allowed(&state)?;
    crate::identity::ensure_persistent_config_base()?;
    if let Some(problem) = recover_lock(&state.config).load_error.clone() {
        return Err(AppError::Invalid(problem));
    }
    let expected_epoch = state.session_epoch.load(std::sync::atomic::Ordering::SeqCst);
    let security_generation = crate::autolock::security_gate_state().generation;
    validate_s3_config(&sync_config)?;
    crate::workspace_path::authorize_new(&path, risk_acknowledgement.as_deref())?;
    crate::commands::vault::validate_new_access_password(&password)?;
    if recovery_key.trim().is_empty() {
        return Err(AppError::Invalid("请输入恢复密钥".into()));
    }
    let root = std::path::PathBuf::from(&path);
    if crate::vault::Vault::exists(&root) {
        return Err(AppError::AlreadyInitialized(path));
    }

    let client = S3Client::from_app(sync_config.clone(), &recover_lock(&state.config))?;
    let (vault, result) = engine::restore_from_cloud(
        &root,
        &password,
        &recovery_key,
        &client,
        include_repos.unwrap_or(false),
    )?;
    crate::commands::vault::adopt_unlocked_vault(&state, vault, path, Some(sync_config), expected_epoch, security_generation)?;
    if let Ok(guard) = state.vault.lock() {
        if let Some(v) = guard.as_ref() {
            let _ = crate::commands::write::reconcile_ssh_hosts(v);
        }
    }
    crate::commands::vault::schedule_after_unlock(app);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::header::KdfParams;
    use crate::vault::kdf::{ITERS_FLOOR, MEM_FLOOR_KIB};

    fn unlocked_vault() -> (Vault, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!("gam-s3-export-{}", uuid::Uuid::new_v4()));
        let kdf = KdfParams::new(MEM_FLOOR_KIB, ITERS_FLOOR, 1);
        let (v, _rec) = Vault::init(&root, "access-pw", kdf).unwrap();
        (v, root)
    }

    fn sample_s3(secret: &str) -> S3Config {
        S3Config {
            endpoint: "https://example.r2.cloudflarestorage.com".into(),
            bucket: "vault".into(),
            region: "auto".into(),
            access_key_id: "AKIAEXAMPLE".into(),
            secret_access_key: secret.into(),
            prefix: "gam-sync/".into(),
        }
    }

    #[test]
    fn locked_get_redacts_and_sync_is_unusable() {
        let cfg = sample_s3("sk-should-not-leak");
        let mut app = crate::app_config::AppConfig::default();
        app.cloud_sync = Some(cfg.clone());
        let redacted = app.redact_cloud_sync().unwrap();
        assert!(redacted.secret_access_key.is_empty());
        assert_eq!(redacted.access_key_id, "AKIAEXAMPLE");
        assert!(cfg.has_usable_secret());
        let mut locked = cfg.clone();
        locked.secret_access_key.clear();
        assert!(!locked.has_usable_secret(), "锁定清密钥后调度器不得静默同步");
    }

    #[test]
    fn export_s3_requires_access_password_and_unlock() {
        let (mut vault, root) = unlocked_vault();
        crate::store::set_cloud_sync_secret(&vault, Some("sk-export".into())).unwrap();
        let dest = root.join("exported.json");
        let cfg = sample_s3("sk-export");

        let empty = export_s3_config_authorized(&vault, &dest, cfg.clone(), "");
        assert!(empty.is_err(), "无访问密码不得导出");

        let wrong = export_s3_config_authorized(&vault, &dest, cfg.clone(), "nope");
        assert!(wrong.is_err(), "访问密码错误不得导出");

        export_s3_config_authorized(&vault, &dest, cfg.clone(), "access-pw").unwrap();
        let raw = std::fs::read_to_string(&dest).unwrap();
        assert!(raw.contains("sk-export"));

        vault.lock();
        let locked = export_s3_config_authorized(&vault, &root.join("locked.json"), cfg, "access-pw");
        assert!(matches!(locked, Err(AppError::Locked)));
        std::fs::remove_dir_all(&root).ok();
    }

    /// 同步 `#[tauri::command]` 跑在窗口主线程上。立即同步若改回同步函数，这里编不过。
    #[test]
    fn run_auto_sync_now_is_async_command() {
        fn assert_future<F: std::future::Future>(_: fn(tauri::AppHandle) -> F) {}
        assert_future(run_auto_sync_now);
    }

    /// 命令体必须走 `run_cloud_io`。只改成 async 仍会在 Tokio worker 上创建 blocking Client 并 panic。
    #[test]
    fn manual_sync_and_snapshot_list_use_cloud_io_offload() {
        let src = include_str!("sync.rs");
        for signature in [
            "pub async fn run_auto_sync_now",
            "pub async fn list_cloud_snapshots",
        ] {
            let start = src.find(signature).unwrap_or_else(|| {
                panic!("{signature} 必须是 async 命令，否则窗口主线程会被云同步堵住")
            });
            let rest = &src[start..];
            let next = rest[signature.len()..]
                .find("\n#[tauri::command]")
                .map(|i| i + signature.len())
                .unwrap_or(rest.len());
            let body = &rest[..next];
            assert!(
                body.contains("run_cloud_io"),
                "{signature} 必须经 run_cloud_io 把加解密和阻塞 HTTP 移出窗口主线程"
            );
        }
    }

    /// `run_cloud_io` 是立即同步的实际执行点：工作线程必须离开调用线程，
    /// 并且允许创建 `reqwest::blocking::Client`（在 Tokio worker 上会 panic）。
    #[test]
    fn cloud_io_offload_does_not_block_the_caller() {
        let caller = std::thread::current().id();
        tauri::async_runtime::block_on(async move {
            let (started_tx, started_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
            let (ping_tx, ping_rx) = std::sync::mpsc::channel();

            let work = tauri::async_runtime::spawn(async move {
                run_cloud_io(move || {
                    let worker = std::thread::current().id();
                    let _ = started_tx.send(worker);
                    let _client = reqwest::blocking::Client::builder()
                        .timeout(std::time::Duration::from_secs(1))
                        .build()
                        .expect("spawn_blocking 内应能创建 blocking Client");
                    let _ = release_rx.recv_timeout(std::time::Duration::from_secs(5));
                    Ok::<_, crate::error::AppError>(worker)
                })
                .await
            });

            let worker = tauri::async_runtime::spawn_blocking(move || {
                started_rx
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .expect("阻塞段没有启动")
            })
            .await
            .expect("等待阻塞段失败");
            assert_ne!(
                worker, caller,
                "云同步的加解密和阻塞 HTTP 不能留在命令线程上，否则窗口主线程会未响应"
            );

            let ping = tauri::async_runtime::spawn(async move {
                let _ = ping_tx.send(1u8);
            });
            // 等待放在 spawn_blocking 上，避免把当前运行时线程堵死。
            // 阻塞段还占着工作线程时，这个异步任务必须已经跑完。
            let got = tauri::async_runtime::spawn_blocking(move || {
                ping_rx
                    .recv_timeout(std::time::Duration::from_secs(2))
                    .expect("阻塞同步占住了异步运行时，界面命令会排不上队")
            })
            .await
            .expect("等待异步任务失败");
            assert_eq!(got, 1);
            ping.await.expect("ping 任务被取消");

            let _ = release_tx.send(());
            let finished_on = work.await.expect("同步任务被取消").expect("run_cloud_io");
            assert_eq!(finished_on, worker);
        });
    }
}
