//! Independent locker storage. Nothing here saves cloud_sync or starts syncing.
use super::*;
use crate::model::{LockerStorageBinding, LockerStorageConfig, Secrets};
use crate::sync::s3::S3Config;
use sha2::{Digest, Sha256};
use std::sync::atomic::Ordering;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReusableSyncStorage {
    pub endpoint: String,
    pub bucket: String,
    pub region: String,
    pub prefix: String,
    pub account_id: String,
    pub jurisdiction: String,
    pub has_secret: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LockerStorageState {
    pub config: Option<S3Config>,
    pub has_secret: bool,
    pub source: String,
    pub revision: String,
    pub can_switch: bool,
    pub blocked_reason: Option<String>,
    pub reusable_sync: Option<ReusableSyncStorage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LockerStorageWorkerInput {
    pub base_url: String,
    pub shared_secret: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LockerStorageTestResult {
    pub ok: bool,
    pub elapsed_ms: u128,
    pub checked_at: String,
    pub revision: String,
    pub saved_config: bool,
}

pub(crate) fn storage_binding_of(config: &S3Config) -> LockerStorageBinding {
    LockerStorageBinding {
        endpoint: config.endpoint.trim().trim_end_matches('/').into(),
        bucket: config.bucket.trim().into(),
        region: config.region.trim().into(),
        prefix: config.prefix.trim_matches('/').into(),
    }
}

fn saved_sync(state: &AppState, vault: &Vault) -> Result<Option<S3Config>> {
    let mut config = recover_lock(&state.config).cloud_sync.clone();
    if let Some(config) = config.as_mut() {
        if config.secret_access_key.trim().is_empty() {
            config.secret_access_key = store::cloud_sync_secret(vault)?.unwrap_or_default();
        }
    }
    Ok(config)
}

/// Internal-only accessor. The returned credential must never cross IPC/logging.
pub(crate) fn effective_storage_config(
    state: &AppState,
    vault: &Vault,
) -> Result<Option<S3Config>> {
    let secrets = store::load_secrets(vault)?;
    if let Some(storage) = secrets.locker_storage {
        Ok(Some(storage.config))
    } else {
        saved_sync(state, vault)
    }
}

/// Only official, unambiguous R2 endpoints are eligible for automatic reuse.
pub(crate) fn r2_account(config: &S3Config) -> Option<(String, String)> {
    let url = reqwest::Url::parse(config.endpoint.trim()).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port().is_some()
        || !matches!(url.path(), "" | "/")
    {
        return None;
    }
    let host = url.host_str()?;
    let prefix = host.strip_suffix(".r2.cloudflarestorage.com")?;
    let mut parts = prefix.split('.');
    let account = parts.next()?;
    if account.len() != 32 || !account.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let jurisdiction = parts.next().unwrap_or("default");
    if !matches!(jurisdiction, "default" | "eu" | "fedramp") || parts.next().is_some() {
        return None;
    }
    Some((account.into(), jurisdiction.into()))
}

fn reusable(config: Option<&S3Config>) -> Option<ReusableSyncStorage> {
    let config = config.filter(|c| c.has_usable_secret())?;
    let (account_id, jurisdiction) = r2_account(config)?;
    Some(ReusableSyncStorage {
        endpoint: config.endpoint.clone(),
        bucket: config.bucket.clone(),
        region: config.region.clone(),
        prefix: config.prefix.clone(),
        account_id,
        jurisdiction,
        has_secret: true,
    })
}

fn digest(value: &impl Serialize) -> Result<String> {
    let bytes = zeroize::Zeroizing::new(serde_json::to_vec(value)?);
    Ok(format!("{:x}", Sha256::digest(bytes.as_slice())))
}

/// Includes the session and reuse candidate: a late result cannot apply after a
/// lock/workspace switch, secret rotation, or concurrent sync configuration edit.
#[doc(hidden)]
pub fn storage_revision(state: &AppState, vault: &Vault) -> Result<String> {
    let secrets = store::load_secrets(vault)?;
    digest(&(
        vault.workspace_id(),
        vault.root().to_string_lossy(),
        state.session_epoch.load(Ordering::SeqCst),
        &secrets.locker_storage,
        &secrets.locker_connection_revision,
        &secrets.locker_worker_base_url,
        &secrets.locker_worker_secret,
        saved_sync(state, vault)?,
    ))
}

pub(crate) fn storage_change_blocker(vault: &Vault) -> Result<Option<String>> {
    let journal = v2::read_journal(vault)?;
    if journal.operations.values().any(|op| {
        op.view.status != "completed"
            && (op.view.recoverable || !matches!(op.view.status.as_str(), "failed" | "cancelled"))
    }) {
        return Ok(Some(
            "存在进行中或可恢复的寄存/领取操作，请先处理完再更换存储。".into(),
        ));
    }
    if journal.ended.iter().any(|e| e.cleanup != "cleaned") {
        return Ok(Some(
            "存在等待清理的寄存文件，请完成清理后再更换存储。".into(),
        ));
    }
    let data = store::load_locker(vault)?;
    if data.entries.iter().any(|e| {
        !data.deleted_entries.contains_key(&e.id)
            && !journal
                .ended
                .iter()
                .any(|ended| ended.id == e.id && ended.cleanup == "cleaned")
    }) {
        return Ok(Some(
            "还有寄存文件使用当前存储，请结束并完成清理后再更换。".into(),
        ));
    }
    Ok(None)
}

fn existing_bindings_match(vault: &Vault, expected: &LockerStorageBinding) -> Result<bool> {
    let entries = store::load_locker(vault)?;
    let journal = v2::read_journal(vault)?;
    Ok(entries
        .entries
        .iter()
        .filter(|e| !entries.deleted_entries.contains_key(&e.id))
        .all(|e| e.storage_binding.as_ref() == Some(expected))
        && journal
            .operations
            .values()
            .filter(|op| op.view.status != "completed")
            .all(|op| op.storage_binding.as_ref() == Some(expected))
        && journal
            .ended
            .iter()
            .filter(|e| e.cleanup != "cleaned")
            .all(|e| e.storage_binding.as_ref() == Some(expected)))
}

#[doc(hidden)]
pub fn storage_state(state: &AppState, vault: &Vault) -> Result<LockerStorageState> {
    v2::ensure_identity(state, vault)?;
    let secrets = store::load_secrets(vault)?;
    let mut config = effective_storage_config(state, vault)?;
    let has_secret = config
        .as_ref()
        .is_some_and(|c| !c.secret_access_key.trim().is_empty());
    let source = secrets
        .locker_storage
        .as_ref()
        .map(|s| s.source.as_str())
        .unwrap_or(if config.is_some() { "legacy" } else { "none" })
        .into();
    if let Some(c) = config.as_mut() {
        c.secret_access_key.clear();
    }
    let blocked_reason = storage_change_blocker(vault)?;
    let result = LockerStorageState {
        config,
        has_secret,
        source,
        revision: storage_revision(state, vault)?,
        can_switch: blocked_reason.is_none(),
        blocked_reason,
        reusable_sync: reusable(saved_sync(state, vault)?.as_ref()),
    };
    v2::ensure_identity(state, vault)?;
    Ok(result)
}

fn normalize_config(mut config: S3Config) -> Result<S3Config> {
    config.endpoint = config.endpoint.trim().trim_end_matches('/').into();
    config.bucket = config.bucket.trim().into();
    config.region = config.region.trim().into();
    config.prefix = config.prefix.trim().trim_matches('/').into();
    config.access_key_id = config.access_key_id.trim().into();
    config.secret_access_key = config.secret_access_key.trim().into();
    let url = reqwest::Url::parse(&config.endpoint)
        .map_err(|_| AppError::Invalid("存储 Endpoint 无效".into()))?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(AppError::Invalid(
            "存储 Endpoint 需为不含凭据、查询或片段的 HTTP(S) 地址".into(),
        ));
    }
    if config.bucket.is_empty()
        || config.region.is_empty()
        || config.access_key_id.is_empty()
        || config.bucket.contains(['/', '\\'])
        || config.prefix.split('/').any(|p| matches!(p, "." | ".."))
    {
        return Err(AppError::Invalid(
            "请填写有效的 Bucket、Region、Access Key 和目录前缀".into(),
        ));
    }
    Ok(config)
}

fn prepare_config(
    state: &AppState,
    vault: &Vault,
    config: Option<S3Config>,
    mode: &str,
) -> Result<S3Config> {
    if mode == "reuseSync" {
        let candidate = saved_sync(state, vault)?
            .ok_or_else(|| AppError::Invalid("没有已保存的云同步 R2 配置可复用".into()))?;
        if reusable(Some(&candidate)).is_none() {
            return Err(AppError::Invalid(
                "已保存的云同步配置不是可识别且凭据完整的 Cloudflare R2".into(),
            ));
        }
        return normalize_config(candidate);
    }
    if mode != "independent" {
        return Err(AppError::Invalid("存储连接方式无效".into()));
    }
    let mut candidate =
        normalize_config(config.ok_or_else(|| AppError::Invalid("请填写寄存柜存储配置".into()))?)?;
    if candidate.secret_access_key.is_empty() {
        let current = effective_storage_config(state, vault)?;
        if let Some(current) = current.filter(|c| {
            storage_binding_of(c) == storage_binding_of(&candidate)
                && c.access_key_id.trim() == candidate.access_key_id
        }) {
            candidate.secret_access_key = current.secret_access_key;
        }
    }
    if !candidate.has_usable_secret() {
        return Err(AppError::Invalid(
            "新目标或访问密钥身份需要填写 Secret Access Key；不会沿用其他连接的密钥。".into(),
        ));
    }
    Ok(candidate)
}

pub(crate) fn stamp_connection(secrets: &mut Secrets) {
    secrets.locker_connection_revision = Some(uuid::Uuid::new_v4().to_string());
    secrets.locker_connection_updated_at = Some(now());
}

fn apply_worker(secrets: &mut Secrets, worker: LockerStorageWorkerInput) -> Result<()> {
    let base = worker.base_url.trim().trim_end_matches('/');
    let url =
        reqwest::Url::parse(base).map_err(|_| AppError::Invalid("取件服务地址无效".into()))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || worker.shared_secret.trim().is_empty()
    {
        return Err(AppError::Invalid(
            "请提供有效的取件服务地址和共享密钥".into(),
        ));
    }
    if secrets.locker_worker_base_url.as_deref() != Some(base) {
        secrets.locker_worker_workers_dev_url = None;
    }
    secrets.locker_worker_base_url = Some(base.into());
    secrets.locker_worker_secret = Some(worker.shared_secret.trim().into());
    Ok(())
}

/// Used by manual IPC and the deployment coordinator. No cloud-sync scheduling.
#[doc(hidden)]
pub fn save_storage_config(
    state: &AppState,
    vault: &Vault,
    config: Option<S3Config>,
    mode: &str,
    expected_revision: &str,
    worker: Option<LockerStorageWorkerInput>,
) -> Result<LockerStorageState> {
    let _mutation = recover_lock(&v2::MUTATION);
    v2::ensure_current(state, vault)?;
    store::transaction(vault, || {
        v2::ensure_current(state, vault)?;
        if storage_revision(state, vault)? != expected_revision {
            return Err(AppError::Invalid(
                "连接或工作空间会话已改变，请刷新连接后重新确认。".into(),
            ));
        }
        let candidate = prepare_config(state, vault, config, mode)?;
        let old = effective_storage_config(state, vault)?;
        let changed_target = match old.as_ref() {
            Some(c) => storage_binding_of(c) != storage_binding_of(&candidate),
            None => !existing_bindings_match(vault, &storage_binding_of(&candidate))?,
        };
        let mut secrets = store::load_secrets(vault)?;
        let previous_service = secrets
            .locker_worker_base_url
            .as_deref()
            .unwrap_or("")
            .trim()
            .trim_end_matches('/');
        let changed_service = worker.as_ref().is_some_and(|worker| {
            !previous_service.is_empty()
                && previous_service != worker.base_url.trim().trim_end_matches('/')
        });
        // The atomic deployment path must preserve the same live-item guard as
        // manual Worker configuration. Keeping the bucket does not make an old
        // share/claim portable to a different Worker. Same-address credential
        // repair, and adding a service where none existed, remain available.
        if changed_target || changed_service {
            if let Some(reason) = storage_change_blocker(vault)? {
                return Err(AppError::Invalid(reason));
            }
        }
        secrets.locker_storage = Some(LockerStorageConfig {
            config: candidate,
            source: if mode == "reuseSync" {
                "sync"
            } else {
                "independent"
            }
            .into(),
        });
        if let Some(worker) = worker {
            apply_worker(&mut secrets, worker)?;
        }
        stamp_connection(&mut secrets);
        v2::ensure_current(state, vault)?;
        store::save_secrets(vault, &secrets)
    })?;
    storage_state(state, vault)
}

#[tauri::command(async)]
pub fn locker_storage_get(state: State<'_, AppState>) -> Result<LockerStorageState> {
    let (_session, vault) = v2::capture(&state)?;
    storage_state(&state, &vault)
}

#[tauri::command(async)]
pub fn locker_storage_save(
    state: State<'_, AppState>,
    config: Option<S3Config>,
    mode: String,
    expected_revision: String,
    worker: Option<LockerStorageWorkerInput>,
) -> Result<LockerStorageState> {
    let (_session, vault) = v2::capture(&state)?;
    save_storage_config(&state, &vault, config, &mode, &expected_revision, worker)
}

#[doc(hidden)]
pub fn probe_storage(client: &S3Client) -> Result<u128> {
    let path = format!("locker-probes/{}", uuid::Uuid::new_v4());
    let payload = b"locker-storage-connection-probe-v1";
    let started = Instant::now();
    let result = (|| {
        client.put_object(&path, payload)?;
        if client.get_object(&path)?.as_deref() != Some(payload.as_slice()) {
            return Err(AppError::Invalid("存储连接测试读取内容不匹配".into()));
        }
        Ok(())
    })();
    // Try cleanup even when PUT's response was lost: it may have committed.
    let cleanup = client.delete_object(&path);
    if cleanup.is_err() {
        return Err(AppError::Invalid(format!(
            "连接测试对象清理失败，请检查删除权限后重试。测试对象：{path}"
        )));
    }
    result?;
    Ok(started.elapsed().as_millis())
}

#[derive(Clone)]
struct Verification {
    at: Instant,
    checked_at: String,
    storage: bool,
    service: bool,
}
static VERIFIED: LazyLock<Mutex<std::collections::HashMap<String, Verification>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));
const VERIFICATION_TTL: Duration = Duration::from_secs(10 * 60);

pub(super) fn verification_key(state: &AppState, vault: &Vault) -> Result<String> {
    let secrets = store::load_secrets(vault)?;
    digest(&(
        vault.workspace_id(),
        vault.root().to_string_lossy(),
        state.session_epoch.load(Ordering::SeqCst),
        effective_storage_config(state, vault)?,
        secrets.locker_connection_revision,
        secrets.locker_worker_base_url,
        secrets.locker_worker_secret,
    ))
}
pub(super) fn cached_verification(key: &str) -> Option<(bool, bool, String)> {
    let mut cache = recover_lock(&VERIFIED);
    cache.retain(|_, v| v.at.elapsed() < VERIFICATION_TTL);
    cache
        .get(key)
        .map(|v| (v.storage, v.service, v.checked_at.clone()))
}
pub(super) fn record_verification(key: String, storage: bool, service: bool, checked_at: String) {
    let mut cache = recover_lock(&VERIFIED);
    cache.retain(|_, v| v.at.elapsed() < VERIFICATION_TTL);
    if cache.len() > 128 {
        cache.clear();
    }
    cache.insert(
        key,
        Verification {
            at: Instant::now(),
            checked_at,
            storage,
            service,
        },
    );
}
pub(super) fn forget_verification(key: &str) {
    recover_lock(&VERIFIED).remove(key);
}
pub(super) fn invalidate_service_verification(key: &str) {
    if let Some(value) = recover_lock(&VERIFIED).get_mut(key) {
        value.service = false;
    }
}

#[tauri::command]
pub async fn locker_storage_test(
    app: AppHandle,
    state: State<'_, AppState>,
    config: Option<S3Config>,
    mode: Option<String>,
    expected_revision: Option<String>,
) -> Result<LockerStorageTestResult> {
    with_locker_io(app, &state, move |_app, state| locker_storage_test_work(state, config, mode, expected_revision)).await
}

pub(super) fn locker_storage_test_work(
    state: &AppState,
    config: Option<S3Config>,
    mode: Option<String>,
    expected_revision: Option<String>,
) -> Result<LockerStorageTestResult> {
    let (_session, vault) = v2::capture(&state)?;
    v2::ensure_current(&state, &vault)?;
    let revision = storage_revision(&state, &vault)?;
    if expected_revision.as_ref().is_some_and(|r| r != &revision) {
        return Err(AppError::Invalid("连接已改变，请刷新后重新检测".into()));
    }
    let current = effective_storage_config(&state, &vault)?;
    let candidate = if config.is_some() || mode.as_deref() == Some("reuseSync") {
        prepare_config(
            &state,
            &vault,
            config,
            mode.as_deref().unwrap_or("independent"),
        )?
    } else {
        normalize_config(
            current
                .clone()
                .ok_or_else(|| AppError::Invalid("请先填写存储配置".into()))?,
        )?
    };
    let saved_config = current
        .as_ref()
        .is_some_and(|c| normalize_config(c.clone()).ok().as_ref() == Some(&candidate));
    let key = verification_key(&state, &vault)?;
    let client = S3Client::from_app(candidate, &recover_lock(&state.config))?;
    let result = probe_storage(&client);
    v2::ensure_current(&state, &vault)?;
    if storage_revision(&state, &vault)? != revision {
        return Err(AppError::Invalid(
            "检测期间连接发生变化，请使用当前配置重新检测".into(),
        ));
    }
    let elapsed_ms = match result {
        Ok(ms) => ms,
        Err(error) => {
            if saved_config {
                forget_verification(&key);
            }
            return Err(error);
        }
    };
    let checked_at = now();
    if saved_config {
        // A storage-only probe cannot renew the service's authentication/binding evidence.
        record_verification(key, true, false, checked_at.clone());
    }
    Ok(LockerStorageTestResult {
        ok: true,
        elapsed_ms,
        checked_at,
        revision,
        saved_config,
    })
}

/// A synced target change must not strand a locally resumable operation. The
/// enclosing secrets transaction will abort and leave both configurations intact.
pub(crate) fn ensure_storage_merge_allowed(
    vault: &Vault,
    local: &Secrets,
    remote: &Secrets,
) -> Result<()> {
    if !crate::model::locker_connection_remote_wins(local, remote) {
        return Ok(());
    }
    let old = local
        .locker_storage
        .as_ref()
        .map(|s| storage_binding_of(&s.config));
    let next = remote
        .locker_storage
        .as_ref()
        .map(|s| storage_binding_of(&s.config));
    // Pre-upgrade V2 entries already carry a frozen binding. Adopting the same
    // connection record is safe; do not mistake that migration for a bucket swap.
    let adopts_existing_binding = if old.is_none() && next.is_some() {
        existing_bindings_match(vault, next.as_ref().unwrap())?
    } else {
        false
    };
    let old_service = local
        .locker_worker_base_url
        .as_deref()
        .unwrap_or("")
        .trim_end_matches('/');
    let next_service = remote
        .locker_worker_base_url
        .as_deref()
        .unwrap_or("")
        .trim_end_matches('/');
    let changed_service = !old_service.is_empty() && old_service != next_service;
    if (old != next && !adopts_existing_binding) || changed_service {
        if let Some(reason) = storage_change_blocker(vault)? {
            return Err(AppError::Invalid(format!(
                "另一设备更换了寄存柜连接；{reason} 当前配置已保留，请处理完成后重试同步。"
            )));
        }
    }
    Ok(())
}

/// An offline device may create an old-target item after another device changed
/// its empty connection. Never import that item into an unusable target silently.
pub(crate) fn ensure_storage_entries_compatible(
    secrets: &Secrets,
    data: &crate::model::LockerData,
) -> Result<()> {
    let Some(connection) = secrets.locker_storage.as_ref() else {
        return Ok(());
    };
    let expected = storage_binding_of(&connection.config);
    let service = secrets
        .locker_worker_base_url
        .as_deref()
        .unwrap_or("")
        .trim_end_matches('/');
    for entry in data
        .entries
        .iter()
        .filter(|e| !data.deleted_entries.contains_key(&e.id))
    {
        if entry
            .storage_binding
            .as_ref()
            .is_some_and(|binding| binding != &expected)
            || entry
                .service
                .as_ref()
                .is_some_and(|s| s.base_url.trim_end_matches('/') != service)
        {
            return Err(AppError::Invalid("同步中发现仍使用另一连接的寄存文件，已保留原配置与记录。请在原设备完成取件与清理，再同步；更换默认桶不会迁移原文件。".into()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    struct Fixture {
        root: PathBuf,
        vault: Vault,
        state: AppState,
    }
    impl Fixture {
        fn new() -> Self {
            let root =
                std::env::temp_dir().join(format!("locker-storage-test-{}", uuid::Uuid::new_v4()));
            let (vault, _) = Vault::init(
                &root.join("vault"),
                "test-password",
                crate::vault::header::KdfParams::new(
                    crate::vault::kdf::MEM_FLOOR_KIB,
                    crate::vault::kdf::ITERS_FLOOR,
                    1,
                ),
            )
            .unwrap();
            let state = AppState::new();
            *recover_lock(&state.config) = crate::app_config::AppConfig::default();
            *recover_lock(&state.vault) = Some(vault.clone());
            Self { root, vault, state }
        }
        fn save(&self, config: S3Config, mode: &str) -> Result<LockerStorageState> {
            let revision = storage_revision(&self.state, &self.vault)?;
            save_storage_config(
                &self.state,
                &self.vault,
                Some(config),
                mode,
                &revision,
                None,
            )
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            assert!(self
                .root
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("locker-storage-test-"));
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
    fn config(bucket: &str) -> S3Config {
        S3Config {
            endpoint: "https://0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com".into(),
            bucket: bucket.into(),
            region: "auto".into(),
            prefix: "locker/".into(),
            access_key_id: "test-access-id".into(),
            secret_access_key: "test-secret-do-not-expose".into(),
        }
    }

    #[test]
    fn independent_save_is_redacted_atomic_and_never_changes_sync_config() {
        let f = Fixture::new();
        let sync = config("sync-original");
        recover_lock(&f.state.config).cloud_sync = Some(sync.clone());
        let revision = storage_revision(&f.state, &f.vault).unwrap();
        let view = save_storage_config(
            &f.state,
            &f.vault,
            Some(config("locker-only")),
            "independent",
            &revision,
            Some(LockerStorageWorkerInput {
                base_url: "https://pickup.example.com".into(),
                shared_secret: "owner-only-test-secret".into(),
            }),
        )
        .unwrap();
        assert!(view.config.as_ref().unwrap().secret_access_key.is_empty());
        assert!(view.has_secret);
        assert!(!serde_json::to_string(&view)
            .unwrap()
            .contains("test-secret-do-not-expose"));
        assert_eq!(recover_lock(&f.state.config).cloud_sync, Some(sync));
        assert!(!f.state.pending_full_sync.load(Ordering::SeqCst));
        assert!(!f.state.pending_edit_publish.load(Ordering::SeqCst));
        let secrets = store::load_secrets(&f.vault).unwrap();
        assert_eq!(
            secrets.locker_worker_secret.as_deref(),
            Some("owner-only-test-secret")
        );
        assert_eq!(
            secrets.locker_storage.as_ref().unwrap().config.bucket,
            "locker-only"
        );

        // Invalid service must roll back the storage mutation as well.
        let attempted = save_storage_config(
            &f.state,
            &f.vault,
            Some(config("must-not-commit")),
            "independent",
            &view.revision,
            Some(LockerStorageWorkerInput {
                base_url: "not-a-url".into(),
                shared_secret: "x".into(),
            }),
        );
        assert!(attempted.is_err());
        assert_eq!(
            effective_storage_config(&f.state, &f.vault)
                .unwrap()
                .unwrap()
                .bucket,
            "locker-only"
        );
    }

    #[test]
    fn reused_storage_is_frozen_and_stale_or_new_identity_updates_fail() {
        let f = Fixture::new();
        recover_lock(&f.state.config).cloud_sync = Some(config("sync-a"));
        let first = f.save(config("ignored-draft"), "reuseSync").unwrap();
        assert_eq!(first.source, "sync");
        recover_lock(&f.state.config).cloud_sync = Some(config("sync-b"));
        assert_eq!(
            effective_storage_config(&f.state, &f.vault)
                .unwrap()
                .unwrap()
                .bucket,
            "sync-a"
        );
        assert!(save_storage_config(
            &f.state,
            &f.vault,
            Some(config("late")),
            "independent",
            &first.revision,
            None
        )
        .is_err());
        let mut same = config("sync-a");
        same.secret_access_key.clear();
        assert!(f.save(same.clone(), "independent").is_ok());
        same.access_key_id = "new-access-id".into();
        assert!(f.save(same, "independent").is_err());
        let before_lock = storage_revision(&f.state, &f.vault).unwrap();
        f.state.session_epoch.fetch_add(1, Ordering::SeqCst);
        assert!(save_storage_config(
            &f.state,
            &f.vault,
            Some(config("stale-session")),
            "independent",
            &before_lock,
            None
        )
        .is_err());
    }

    #[test]
    fn active_bound_item_blocks_atomic_worker_replacement_and_preserves_both_configs() {
        let f = Fixture::new();
        let original = config("occupied-bucket");
        let revision = storage_revision(&f.state, &f.vault).unwrap();
        save_storage_config(
            &f.state,
            &f.vault,
            Some(original.clone()),
            "independent",
            &revision,
            Some(LockerStorageWorkerInput {
                base_url: "https://pickup.example.com".into(),
                shared_secret: "original-owner-secret".into(),
            }),
        )
        .unwrap();
        let entry: crate::model::LockerEntry = serde_json::from_value(serde_json::json!({
            "id":"existing-bound-item", "name":"report.pdf", "originalName":"report.pdf", "size":5,
            "objectName":"existing-cipher", "pickupCode":"123456", "codeHash":"hash", "wrapSelf":"wrapped",
            "createdAt":"2026-12-04T00:00:00Z", "maxPulls":3, "pullsLeft":2,
            "storageBinding":storage_binding_of(&original),
            "service":{"baseUrl":"https://pickup.example.com", "version":"existing-v2-version"}
        })).unwrap();
        let mut data = crate::model::LockerData::default();
        data.entries.push(entry);
        store::save_locker(&f.vault, &data).unwrap();
        let before = serde_json::to_value(store::load_secrets(&f.vault).unwrap()).unwrap();
        let stable_revision = storage_revision(&f.state, &f.vault).unwrap();

        for replacement in ["https://another-worker.example.com", ""] {
            let mut attempted_storage = original.clone();
            attempted_storage.secret_access_key = "must-not-be-saved".into();
            let result = save_storage_config(
                &f.state,
                &f.vault,
                Some(attempted_storage),
                "independent",
                &stable_revision,
                Some(LockerStorageWorkerInput {
                    base_url: replacement.into(),
                    shared_secret: "must-not-replace-owner-secret".into(),
                }),
            );
            let error = result
                .err()
                .expect("existing item must block Worker replacement/clear");
            assert!(error.to_string().contains("还有寄存文件"));
            assert!(
                serde_json::to_value(store::load_secrets(&f.vault).unwrap()).unwrap() == before
            );
            assert_eq!(store::load_locker(&f.vault).unwrap(), data);
            assert_eq!(
                storage_revision(&f.state, &f.vault).unwrap(),
                stable_revision
            );
        }

        save_storage_config(
            &f.state,
            &f.vault,
            Some(original),
            "independent",
            &stable_revision,
            Some(LockerStorageWorkerInput {
                base_url: " https://pickup.example.com/ ".into(),
                shared_secret: "repaired-owner-secret".into(),
            }),
        )
        .unwrap();
        let repaired = store::load_secrets(&f.vault).unwrap();
        assert_eq!(
            repaired.locker_worker_base_url.as_deref(),
            Some("https://pickup.example.com")
        );
        assert_eq!(
            repaired.locker_worker_secret.as_deref(),
            Some("repaired-owner-secret")
        );
        assert_eq!(store::load_locker(&f.vault).unwrap(), data);
    }

    #[test]
    fn recoverable_work_blocks_local_and_synced_target_change_but_not_credentials() {
        let f = Fixture::new();
        f.save(config("busy-bucket"), "independent").unwrap();
        let op = v2::new_operation(&uuid::Uuid::new_v4().to_string(), "put");
        v2::save_operation(&f.vault, &op).unwrap();
        assert!(!storage_state(&f.state, &f.vault).unwrap().can_switch);
        assert!(f.save(config("other-bucket"), "independent").is_err());
        let mut rotated = config("busy-bucket");
        rotated.secret_access_key = "rotated-secret".into();
        f.save(rotated, "independent").unwrap();
        let local = store::load_secrets(&f.vault).unwrap();
        let mut remote = local.clone();
        remote.locker_storage.as_mut().unwrap().config.bucket = "remote-bucket".into();
        remote.locker_connection_updated_at = Some("9999-01-01T00:00:00Z".into());
        assert!(ensure_storage_merge_allowed(&f.vault, &local, &remote).is_err());
        assert_eq!(
            effective_storage_config(&f.state, &f.vault)
                .unwrap()
                .unwrap()
                .bucket,
            "busy-bucket"
        );
        let mut done = op;
        done.view.status = "completed".into();
        done.view.recoverable = false;
        v2::save_operation(&f.vault, &done).unwrap();
        assert!(ensure_storage_merge_allowed(&f.vault, &local, &remote).is_ok());
        f.save(config("other-bucket"), "independent").unwrap();
    }

    #[test]
    fn connections_merge_as_one_deterministic_unit_and_old_clients_cannot_resurrect_fields() {
        let mut a = Secrets::default();
        a.locker_storage = Some(LockerStorageConfig {
            config: config("a"),
            source: "independent".into(),
        });
        a.locker_worker_base_url = Some("https://a.example.com".into());
        a.locker_worker_secret = Some("a-secret".into());
        a.locker_connection_revision = Some("a".into());
        a.locker_connection_updated_at = Some("2026-12-04T00:00:00Z".into());
        let mut b = a.clone();
        b.locker_storage.as_mut().unwrap().config = config("b");
        b.locker_worker_base_url = Some("https://b.example.com".into());
        b.locker_worker_secret = None;
        b.locker_connection_revision = Some("b".into());
        let ab = crate::model::merge_secrets(a.clone(), &b);
        let ba = crate::model::merge_secrets(b, &a);
        assert_eq!(ab.locker_storage, ba.locker_storage);
        assert_eq!(ab.locker_worker_base_url, ba.locker_worker_base_url);
        assert!(ab.locker_worker_secret.is_none());
        a.locker_connection_revision = None;
        assert!(crate::model::merge_secrets(ab, &a)
            .locker_worker_secret
            .is_none());
    }

    #[test]
    fn legacy_operation_can_adopt_its_same_binding_but_not_a_remote_new_bucket() {
        let f = Fixture::new();
        let cfg = config("legacy-target");
        recover_lock(&f.state.config).cloud_sync = Some(cfg.clone());
        let mut op = v2::new_operation(&uuid::Uuid::new_v4().to_string(), "put");
        op.storage_binding = Some(storage_binding_of(&cfg));
        v2::save_operation(&f.vault, &op).unwrap();
        let local = store::load_secrets(&f.vault).unwrap();
        let mut remote = local.clone();
        remote.locker_storage = Some(LockerStorageConfig {
            config: cfg,
            source: "sync".into(),
        });
        stamp_connection(&mut remote);
        assert!(ensure_storage_merge_allowed(&f.vault, &local, &remote).is_ok());
        remote.locker_storage.as_mut().unwrap().config.bucket = "wrong-bucket".into();
        assert!(ensure_storage_merge_allowed(&f.vault, &local, &remote).is_err());
    }

    #[test]
    fn offline_old_target_entry_is_rejected_before_sync_commit() {
        let mut secrets = Secrets::default();
        secrets.locker_storage = Some(LockerStorageConfig {
            config: config("new-bucket"),
            source: "independent".into(),
        });
        let entry: crate::model::LockerEntry = serde_json::from_value(serde_json::json!({
            "id":"offline-item", "name":"file", "originalName":"file", "size":5,
            "objectName":"cipher", "pickupCode":"123456", "codeHash":"hash", "wrapSelf":"wrapped",
            "createdAt":"2026-12-04T00:00:00Z", "storageBinding": storage_binding_of(&config("old-bucket"))
        })).unwrap();
        let mut data = crate::model::LockerData::default();
        data.entries.push(entry);
        assert!(ensure_storage_entries_compatible(&secrets, &data).is_err());
        data.deleted_entries
            .insert("offline-item".into(), "2026-12-05T00:00:00Z".into());
        assert!(ensure_storage_entries_compatible(&secrets, &data).is_ok());
    }

    #[test]
    fn official_r2_detection_rejects_lookalikes_and_accepts_jurisdictions() {
        let mut c = config("r2");
        assert_eq!(r2_account(&c).unwrap().1, "default");
        c.endpoint = "https://0123456789abcdef0123456789abcdef.eu.r2.cloudflarestorage.com".into();
        assert_eq!(r2_account(&c).unwrap().1, "eu");
        for invalid in [
            "https://r2.example.com",
            "https://0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com.evil.test",
            "https://token@0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com",
            "http://0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com",
        ] {
            c.endpoint = invalid.into();
            assert!(r2_account(&c).is_none());
        }
    }

    fn probe_server(delete_status: u16) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut paths = Vec::new();
            for (method, status) in [("PUT", 200), ("GET", 200), ("DELETE", delete_status)] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut bytes = Vec::new();
                let mut byte = [0];
                while !bytes.ends_with(b"\r\n\r\n") {
                    stream.read_exact(&mut byte).unwrap();
                    bytes.push(byte[0]);
                }
                let headers = String::from_utf8(bytes).unwrap();
                let request: Vec<_> = headers.lines().next().unwrap().split_whitespace().collect();
                assert_eq!(request[0], method);
                paths.push(request[1].into());
                let len = headers
                    .lines()
                    .find_map(|h| {
                        h.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|v| v.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                let mut body = vec![0; len];
                stream.read_exact(&mut body).unwrap();
                let response = if method == "GET" {
                    b"locker-storage-connection-probe-v1".as_slice()
                } else {
                    b""
                };
                write!(
                    stream,
                    "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    response.len()
                )
                .unwrap();
                stream.write_all(response).unwrap();
            }
            paths
        });
        (base, handle)
    }

    #[test]
    fn storage_probe_uses_unique_object_and_reports_cleanup_failure() {
        let mut used = Vec::new();
        for delete_status in [200, 403] {
            let (base, server) = probe_server(delete_status);
            let mut cfg = config("test-bucket");
            cfg.endpoint = base;
            let result = probe_storage(&S3Client::new(cfg).unwrap());
            assert_eq!(result.is_ok(), delete_status == 200);
            if let Err(err) = result {
                assert!(err.to_string().contains("清理失败"));
            }
            let paths = server.join().unwrap();
            assert!(paths.iter().all(|p| p == &paths[0]));
            assert!(paths[0].contains("/locker-probes/"));
            used.push(paths[0].clone());
        }
        assert_ne!(used[0], used[1]);
    }

    #[test]
    fn ordinary_reads_keep_verification_but_connection_or_session_changes_invalidate_it() {
        let f = Fixture::new();
        f.save(config("verify-bucket"), "independent").unwrap();
        let key = verification_key(&f.state, &f.vault).unwrap();
        record_verification(key.clone(), true, true, now());
        assert!(
            cached_verification(&verification_key(&f.state, &f.vault).unwrap())
                .unwrap()
                .1
        );
        let mut rotated = config("verify-bucket");
        rotated.secret_access_key = "another-secret".into();
        f.save(rotated, "independent").unwrap();
        assert!(cached_verification(&verification_key(&f.state, &f.vault).unwrap()).is_none());
        assert!(cached_verification(&key).is_some());
        f.state.session_epoch.fetch_add(1, Ordering::SeqCst);
        assert!(cached_verification(&verification_key(&f.state, &f.vault).unwrap()).is_none());
    }
}
