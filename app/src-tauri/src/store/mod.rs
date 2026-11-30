//! 加密数据持久化：用 vault 派生的子密钥加密 identities/secrets/key 文件。
//! 文件格式：`nonce(24) || XChaCha20-Poly1305 密文`。

pub mod blob;
mod transaction;
pub use transaction::{transaction, with_exclusive_workspace};

use crate::error::{AppError, Result};
use crate::model::{
    AccountData, FileData, LockerData, NoteData, QrHistoryData, Secrets, TotpData, VaultData,
};
use crate::vault::crypto::{self, KEY_LEN, LABEL_KEYFILE, LABEL_METADATA, XNONCE_LEN};
use crate::vault::Vault;
use serde::de::DeserializeOwned;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

fn seal(key: &[u8; KEY_LEN], plaintext: &[u8]) -> Result<Vec<u8>> {
    let nonce = crypto::new_nonce();
    let ct = crypto::aead_encrypt(key, &nonce, plaintext)?;
    let mut out = Vec::with_capacity(XNONCE_LEN + ct.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

fn open(key: &[u8; KEY_LEN], data: &[u8]) -> Result<Vec<u8>> {
    if data.len() < XNONCE_LEN {
        return Err(AppError::Crypto);
    }
    let (n, ct) = data.split_at(XNONCE_LEN);
    let mut nonce = [0u8; XNONCE_LEN];
    nonce.copy_from_slice(n);
    crypto::aead_decrypt(key, &nonce, ct)
}

fn data_path(vault: &Vault) -> PathBuf {
    vault.root().join("data").join("identities.enc")
}
fn secrets_path(vault: &Vault) -> PathBuf {
    vault.root().join("data").join("secrets.enc")
}
/// 校验一个要拼进 vault 路径的标识。
///
/// `key_id` 与图标哈希都会被 `format!("{id}.enc")` 拼进工作空间，而它们**可以来自云端**：
/// 同步时 `keys/{id}.key` 的 id 是从清单里的逻辑路径切出来的（见 `sync::engine`）。
/// 一条 `keys/../../.ssh/id_rsa.key` 就能把文件写到工作空间外。
/// 本地生成的 id 是 UUID，所以这里收得很紧不会影响正常数据。
fn ensure_safe_id(kind: &str, id: &str) -> Result<()> {
    let ok = !id.is_empty()
        && id.len() <= 128
        && id != "."
        && id != ".."
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    if ok {
        Ok(())
    } else {
        Err(AppError::Invalid(format!("非法的{kind}标识：{id}")))
    }
}

fn key_path(vault: &Vault, key_id: &str) -> Result<PathBuf> {
    ensure_safe_id("密钥", key_id)?;
    Ok(vault.root().join("keys").join(format!("{key_id}.enc")))
}
fn totp_path(vault: &Vault) -> PathBuf {
    vault.root().join("data").join("totp.enc")
}
fn accounts_path(vault: &Vault) -> PathBuf {
    vault.root().join("data").join("accounts.enc")
}
fn files_path(vault: &Vault) -> PathBuf {
    vault.root().join("data").join("files.enc")
}
fn notes_path(vault: &Vault) -> PathBuf {
    vault.root().join("data").join("notes.enc")
}
fn qr_history_path(vault: &Vault) -> PathBuf {
    vault.root().join("data").join("qr-history.enc")
}
fn locker_path(vault: &Vault) -> PathBuf {
    vault.root().join("data").join("locker.enc")
}
fn icon_path(vault: &Vault, hash: &str) -> Result<PathBuf> {
    // 图标哈希同样从云端逻辑路径 `icons/{hash}.webp` 里切出来。
    if !crate::store::blob::is_sha256_hex(hash) {
        return Err(AppError::Invalid(format!("非法的图标哈希：{hash}")));
    }
    Ok(vault.root().join("icons").join(format!("{hash}.webp")))
}

/// 明文元数据缓存的代次。锁定、改密钥、成功落盘都会加一，并立刻丢掉缓存。
///
/// 解锁后侧栏、总览、首页会同时来读 identities / totp / accounts / files / notes。
/// 这些读以前各自占着保险库锁把同一份冷文件解密一遍。放置越久页缓存越冷，
/// 窗口线程上还要拿同一把锁的命令就干等，桌面被标成未响应，手机上 WebView 桥也点不动。
/// 缓存只在已解锁期间复用，锁定必须清掉。
static PLAINTEXT_GEN: AtomicU64 = AtomicU64::new(1);

struct PlainCache<T> {
    gen: u64,
    path: PathBuf,
    value: T,
}

static CACHE_DATA: Mutex<Option<PlainCache<VaultData>>> = Mutex::new(None);
static CACHE_SECRETS: Mutex<Option<PlainCache<Secrets>>> = Mutex::new(None);
static CACHE_TOTP: Mutex<Option<PlainCache<TotpData>>> = Mutex::new(None);
static CACHE_ACCOUNTS: Mutex<Option<PlainCache<AccountData>>> = Mutex::new(None);
static CACHE_FILES: Mutex<Option<PlainCache<FileData>>> = Mutex::new(None);
static CACHE_NOTES: Mutex<Option<PlainCache<NoteData>>> = Mutex::new(None);
static CACHE_QR_HISTORY: Mutex<Option<PlainCache<QrHistoryData>>> = Mutex::new(None);
static CACHE_LOCKER: Mutex<Option<PlainCache<LockerData>>> = Mutex::new(None);

fn cache_lock<T>(slot: &Mutex<Option<PlainCache<T>>>) -> MutexGuard<'_, Option<PlainCache<T>>> {
    slot.lock().unwrap_or_else(|e| e.into_inner())
}

/// 丢掉已解密的元数据。锁定和主密钥更换时调用，避免下一把钥匙读到上一把的明文。
pub fn invalidate_plaintext_cache() {
    PLAINTEXT_GEN.fetch_add(1, Ordering::AcqRel);
    *cache_lock(&CACHE_DATA) = None;
    *cache_lock(&CACHE_SECRETS) = None;
    *cache_lock(&CACHE_TOTP) = None;
    *cache_lock(&CACHE_ACCOUNTS) = None;
    *cache_lock(&CACHE_FILES) = None;
    *cache_lock(&CACHE_NOTES) = None;
    *cache_lock(&CACHE_QR_HISTORY) = None;
    *cache_lock(&CACHE_LOCKER) = None;
}

fn load_cached<T: Clone + Default + DeserializeOwned>(
    vault: &Vault,
    path: PathBuf,
    slot: &Mutex<Option<PlainCache<T>>>,
) -> Result<T> {
    let _access = transaction::access(vault.root())?;
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    let gen = PLAINTEXT_GEN.load(Ordering::Acquire);
    let mut guard = cache_lock(slot);
    if let Some(hit) = guard.as_ref() {
        if hit.gen == gen && hit.path == path {
            if !vault.is_unlocked() {
                return Err(AppError::Locked);
            }
            return Ok(hit.value.clone());
        }
    }
    // 同一类文件同时来的读在这把锁上排队，解密一次，后来的命中缓存。
    // 不拿保险库锁，窗口线程查状态不用等冷文件。
    let value: T = load_sealed(vault, &path)?;
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    if vault.is_unlocked() && PLAINTEXT_GEN.load(Ordering::Acquire) == gen {
        *guard = Some(PlainCache {
            gen,
            path,
            value: value.clone(),
        });
    }
    Ok(value)
}

fn load_sealed<T: Default + DeserializeOwned>(vault: &Vault, path: &Path) -> Result<T> {
    let _access = transaction::access(vault.root())?;
    let key = zeroize::Zeroizing::new(vault.subkey(LABEL_METADATA)?);
    // WAL recovery above runs first; then recover an interrupted single-file replace.
    // A present but unusable previous copy is an error, never an empty container.
    crate::vault::recover_previous_if_missing(path);
    if !path.exists() && crate::vault::previous_path(path).exists() {
        return Err(AppError::Io("元数据正本缺失且上一份副本无法恢复".into()));
    }
    let Some(raw) = transaction::read(vault.root(), path)? else {
        return Ok(T::default());
    };
    let plain = zeroize::Zeroizing::new(open(&key, &raw)?);
    Ok(serde_json::from_slice(&plain)?)
}

/// 读取元数据容器（不存在时返回默认）。需已解锁。
pub fn load_data(vault: &Vault) -> Result<VaultData> {
    load_cached(vault, data_path(vault), &CACHE_DATA)
}

/// 校验主密钥时绕过缓存。缓存里是上一把钥匙解出的明文，不能用来证明新钥匙有效。
pub fn load_data_uncached(vault: &Vault) -> Result<VaultData> {
    load_sealed(vault, &data_path(vault))
}

pub fn save_data(vault: &Vault, data: &VaultData) -> Result<()> {
    let _access = transaction::access(vault.root())?;
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    let key = zeroize::Zeroizing::new(vault.subkey(LABEL_METADATA)?);
    let json = zeroize::Zeroizing::new(serde_json::to_vec(data)?);
    let sealed = seal(&key, &json)?;
    transaction::write(vault.root(), &data_path(vault), &sealed)?;
    invalidate_plaintext_cache();
    Ok(())
}

pub fn load_secrets(vault: &Vault) -> Result<Secrets> {
    load_cached(vault, secrets_path(vault), &CACHE_SECRETS)
}

pub fn save_secrets(vault: &Vault, secrets: &Secrets) -> Result<()> {
    let _access = transaction::access(vault.root())?;
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    let key = zeroize::Zeroizing::new(vault.subkey(LABEL_METADATA)?);
    let json = zeroize::Zeroizing::new(serde_json::to_vec(secrets)?);
    let sealed = seal(&key, &json)?;
    transaction::write(vault.root(), &secrets_path(vault), &sealed)?;
    invalidate_plaintext_cache();
    Ok(())
}

/// Retain both pre-decision TOTP snapshots in the same encrypted transaction as the merge.
/// Deliberately local-only; no plaintext seed or recovery key is returned over IPC.
pub fn save_totp_conflict_backup(
    vault: &Vault,
    local: &TotpData,
    local_seeds: &std::collections::HashMap<String, String>,
    remote: &TotpData,
    remote_seeds: &std::collections::HashMap<String, String>,
) -> Result<()> {
    let _access = transaction::access(vault.root())?;
    let key = zeroize::Zeroizing::new(vault.subkey(LABEL_METADATA)?);
    let json = zeroize::Zeroizing::new(serde_json::to_vec(&(local, local_seeds, remote, remote_seeds))?);
    let path = vault.root().join("data").join(format!("totp-conflict-backup-{}.enc", uuid::Uuid::new_v4()));
    transaction::write(vault.root(), &path, &seal(&key, &json)?)
}

/// 首次解锁：把 config.json 里的旧明文写进 secrets.enc，再补回内存供设置页回填。
/// 必须先成功落盘信封，再清待迁区——反过来会在写失败时把唯一副本丢掉。
pub fn migrate_and_hydrate_config_secrets(
    vault: &Vault,
    cfg: &mut crate::app_config::AppConfig,
) -> Result<bool> {
    let mut secrets = load_secrets(vault)?;
    let mut dirty = false;

    if let Some(pending) = cfg.take_pending_legacy_secrets() {
        if let Some(sk) = pending.s3_secret_access_key {
            if !sk.trim().is_empty() {
                secrets.cloud_sync_secret_access_key = Some(sk);
                dirty = true;
            }
        }
        if let Some(pw) = pending.proxy_password {
            if !pw.trim().is_empty() {
                secrets.network_proxy_password = Some(pw);
                dirty = true;
            }
        }
    }

    // restore / 刚保存的表单可能还停在结构体字段上，待迁区未必有。
    if let Some(sk) = cfg.take_cloud_sync_secret() {
        secrets.cloud_sync_secret_access_key = Some(sk);
        dirty = true;
    }
    if let Some(pw) = cfg.take_proxy_password() {
        secrets.network_proxy_password = Some(pw);
        dirty = true;
    }

    if dirty {
        save_secrets(vault, &secrets)?;
    }

    cfg.apply_runtime_secrets(
        secrets.cloud_sync_secret_access_key.as_deref(),
        secrets.network_proxy_password.as_deref(),
    );
    Ok(dirty)
}

pub fn set_cloud_sync_secret(vault: &Vault, secret: Option<String>) -> Result<()> {
    let mut secrets = load_secrets(vault)?;
    let next = secret.filter(|s| !s.trim().is_empty());
    if secrets.cloud_sync_secret_access_key != next {
        secrets.cloud_sync_secret_access_key = next;
        save_secrets(vault, &secrets)?;
    }
    Ok(())
}

pub fn set_proxy_password(vault: &Vault, password: Option<String>) -> Result<()> {
    let mut secrets = load_secrets(vault)?;
    let next = password.filter(|s| !s.trim().is_empty());
    if secrets.network_proxy_password != next {
        secrets.network_proxy_password = next;
        save_secrets(vault, &secrets)?;
    }
    Ok(())
}

pub fn cloud_sync_secret(vault: &Vault) -> Result<Option<String>> {
    Ok(load_secrets(vault)?
        .cloud_sync_secret_access_key
        .filter(|s| !s.trim().is_empty()))
}

/// 保存私钥密文副本（keys/<id>.enc）。
pub fn save_key(vault: &Vault, key_id: &str, private_bytes: &[u8]) -> Result<()> {
    let _access = transaction::access(vault.root())?;
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    let key = zeroize::Zeroizing::new(vault.subkey(LABEL_KEYFILE)?);
    let sealed = seal(&key, private_bytes)?;
    transaction::write(vault.root(), &key_path(vault, key_id)?, &sealed)
}

/// 读取私钥密文副本明文（需已解锁）。
pub fn load_key(vault: &Vault, key_id: &str) -> Result<Vec<u8>> {
    let _access = transaction::access(vault.root())?;
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    let key = zeroize::Zeroizing::new(vault.subkey(LABEL_KEYFILE)?);
    let raw = transaction::read(vault.root(), &key_path(vault, key_id)?)?
        .ok_or_else(|| AppError::Invalid("密钥文件缺失".into()))?;
    open(&key, &raw)
}

pub fn key_exists(vault: &Vault, key_id: &str) -> bool {
    key_path(vault, key_id)
        .is_ok_and(|p| transaction::read(vault.root(), &p).is_ok_and(|b| b.is_some()))
}

/// 删除私钥密文副本（`keys/<id>.enc`）。文件已不在时视为成功。
pub fn delete_key(vault: &Vault, key_id: &str) -> Result<()> {
    let _access = transaction::access(vault.root())?;
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    let path = key_path(vault, key_id)?;
    transaction::delete(vault.root(), &path)
}

pub fn load_totp(vault: &Vault) -> Result<TotpData> {
    load_cached(vault, totp_path(vault), &CACHE_TOTP)
}

pub fn save_totp(vault: &Vault, data: &TotpData) -> Result<()> {
    let _access = transaction::access(vault.root())?;
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    let key = zeroize::Zeroizing::new(vault.subkey(LABEL_METADATA)?);
    let json = zeroize::Zeroizing::new(serde_json::to_vec(data)?);
    let sealed = seal(&key, &json)?;
    transaction::write(vault.root(), &totp_path(vault), &sealed)?;
    invalidate_plaintext_cache();
    Ok(())
}

pub fn load_accounts(vault: &Vault) -> Result<AccountData> {
    load_cached(vault, accounts_path(vault), &CACHE_ACCOUNTS)
}

pub fn save_accounts(vault: &Vault, data: &AccountData) -> Result<()> {
    let _access = transaction::access(vault.root())?;
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    let key = zeroize::Zeroizing::new(vault.subkey(LABEL_METADATA)?);
    let json = zeroize::Zeroizing::new(serde_json::to_vec(data)?);
    let sealed = seal(&key, &json)?;
    transaction::write(vault.root(), &accounts_path(vault), &sealed)?;
    invalidate_plaintext_cache();
    Ok(())
}

pub fn load_files(vault: &Vault) -> Result<FileData> {
    load_cached(vault, files_path(vault), &CACHE_FILES)
}

pub fn save_files(vault: &Vault, data: &FileData) -> Result<()> {
    let _access = transaction::access(vault.root())?;
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    let key = zeroize::Zeroizing::new(vault.subkey(LABEL_METADATA)?);
    let json = zeroize::Zeroizing::new(serde_json::to_vec(data)?);
    let sealed = seal(&key, &json)?;
    transaction::write(vault.root(), &files_path(vault), &sealed)?;
    invalidate_plaintext_cache();
    Ok(())
}

pub fn load_notes(vault: &Vault) -> Result<NoteData> {
    load_cached(vault, notes_path(vault), &CACHE_NOTES)
}

pub fn save_notes(vault: &Vault, data: &NoteData) -> Result<()> {
    let _access = transaction::access(vault.root())?;
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    let key = zeroize::Zeroizing::new(vault.subkey(LABEL_METADATA)?);
    let json = zeroize::Zeroizing::new(serde_json::to_vec(data)?);
    let sealed = seal(&key, &json)?;
    transaction::write(vault.root(), &notes_path(vault), &sealed)?;
    invalidate_plaintext_cache();
    Ok(())
}

pub fn load_qr_history(vault: &Vault) -> Result<QrHistoryData> {
    load_cached(vault, qr_history_path(vault), &CACHE_QR_HISTORY)
}

pub fn save_qr_history(vault: &Vault, data: &QrHistoryData) -> Result<()> {
    let _access = transaction::access(vault.root())?;
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    let mut data = data.clone();
    crate::model::normalize_qr_history(&mut data);
    let key = zeroize::Zeroizing::new(vault.subkey(LABEL_METADATA)?);
    let json = zeroize::Zeroizing::new(serde_json::to_vec(&data)?);
    let sealed = seal(&key, &json)?;
    transaction::write(vault.root(), &qr_history_path(vault), &sealed)?;
    invalidate_plaintext_cache();
    Ok(())
}

pub fn load_locker(vault: &Vault) -> Result<LockerData> {
    load_cached(vault, locker_path(vault), &CACHE_LOCKER)
}

pub fn save_locker(vault: &Vault, data: &LockerData) -> Result<()> {
    let _access = transaction::access(vault.root())?;
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    let key = zeroize::Zeroizing::new(vault.subkey(LABEL_METADATA)?);
    let json = zeroize::Zeroizing::new(serde_json::to_vec(data)?);
    let sealed = seal(&key, &json)?;
    transaction::write(vault.root(), &locker_path(vault), &sealed)?;
    invalidate_plaintext_cache();
    Ok(())
}

pub fn save_icon(vault: &Vault, hash: &str, webp: &[u8]) -> Result<()> {
    let _access = transaction::access(vault.root())?;
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    transaction::write(vault.root(), &icon_path(vault, hash)?, webp)
}

pub fn load_icon(vault: &Vault, hash: &str) -> Result<Vec<u8>> {
    let _access = transaction::access(vault.root())?;
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    let path = icon_path(vault, hash)?;
    transaction::read(vault.root(), &path)?
        .ok_or_else(|| AppError::Invalid("自定义图标不存在".into()))
}

pub fn icon_exists(vault: &Vault, hash: &str) -> bool {
    icon_path(vault, hash).is_ok_and(|p| p.is_file())
}

pub fn list_icon_hashes(vault: &Vault) -> Vec<String> {
    let dir = vault.root().join("icons");
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name();
        let Some(s) = name.to_str() else { continue };
        if let Some(hash) = s.strip_suffix(".webp") {
            if !hash.is_empty() {
                out.push(hash.to_string());
            }
        }
    }
    out
}

/// Synchronization base revision commits together with merged local metadata.
pub fn save_sync_revision(vault: &Vault, etag: &str) -> Result<()> {
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    transaction::write(
        vault.root(),
        &vault.root().join("sync/remote-revision"),
        etag.as_bytes(),
    )
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct SyncAnchor {
    pub protocol: u32,
    pub generation: u64,
    pub digest: String,
}

pub fn load_sync_anchor(vault: &Vault, scope: &str) -> Result<Option<SyncAnchor>> {
    if !blob::is_sha256_hex(scope) {
        return Err(AppError::Invalid("同步版本锚范围无效".into()));
    }
    load_sealed(
        vault,
        &vault.root().join(format!("data/sync-anchor-{scope}.enc")),
    )
}

pub fn save_sync_anchor(vault: &Vault, scope: &str, anchor: &SyncAnchor) -> Result<()> {
    if !blob::is_sha256_hex(scope) {
        return Err(AppError::Invalid("同步版本锚范围无效".into()));
    }
    let _access = transaction::access(vault.root())?;
    let key = zeroize::Zeroizing::new(vault.subkey(LABEL_METADATA)?);
    let json = zeroize::Zeroizing::new(serde_json::to_vec(anchor)?);
    let sealed = seal(&key, &json)?;
    transaction::write(
        vault.root(),
        &vault.root().join(format!("data/sync-anchor-{scope}.enc")),
        &sealed,
    )
}

/// Both directions matter: a deleted container must not look like a legitimately
/// empty one while secrets still prove that live entries used to exist.
pub fn validate_secret_references(
    secrets: &Secrets,
    totp: &TotpData,
    accounts: &AccountData,
) -> Result<()> {
    if crate::model::secrets_incomplete_for_entries(secrets, totp, accounts) {
        return Err(AppError::Invalid(
            "数据不完整：账号密码或 TOTP 种子缺失".into(),
        ));
    }
    if secrets.account_secrets.keys().any(|id| {
        !accounts.deleted_entries.contains_key(id) && !accounts.entries.iter().any(|e| &e.id == id)
    }) {
        return Err(AppError::Invalid(
            "数据不完整：存在未关联账号的机密，账号容器可能缺失；请先保留原库并恢复完整备份".into(),
        ));
    }
    if secrets.totp_seeds.keys().any(|id| {
        !totp.deleted_entries.contains_key(id) && !totp.entries.iter().any(|e| &e.id == id)
    }) {
        return Err(AppError::Invalid(
            "数据不完整：存在未关联条目的 TOTP 种子，条目容器可能缺失；请先保留原库并恢复完整备份"
                .into(),
        ));
    }
    Ok(())
}

/// A complete encrypted workspace checkpoint before a user-requested restore.
/// It remains usable with the existing access/recovery credentials. Blob hard links
/// are safe because content-addressed blobs are immutable and never overwritten.
pub fn create_recovery_checkpoint(vault: &Vault) -> Result<PathBuf> {
    let _access = transaction::access(vault.root())?;
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    invalidate_plaintext_cache();
    let data = load_data(vault)?;
    let secrets = load_secrets(vault)?;
    let totp = load_totp(vault)?;
    let accounts = load_accounts(vault)?;
    let files = load_files(vault)?;
    let notes = load_notes(vault)?;
    let _ = load_qr_history(vault)?;
    let _ = load_locker(vault)?;
    validate_secret_references(&secrets, &totp, &accounts)?;
    if crate::model::secrets_incomplete_for_entries(&secrets, &totp, &accounts) {
        return Err(AppError::Invalid(
            "现用库缺少密码或种子，无法先建立完整恢复点；请先抢救备份".into(),
        ));
    }
    for key in &data.keys {
        let _ = zeroize::Zeroizing::new(load_key(vault, &key.id)?);
    }
    for hash in crate::model::collect_blob_hashes_all(&files, &notes, &accounts) {
        blob::read_blob(vault, &hash, std::io::sink())?;
    }
    let base = vault.root().join("backups");
    std::fs::create_dir_all(&base)?;
    let id = uuid::Uuid::new_v4();
    let staging = base.join(format!(".security-stage-{id}"));
    let ready = base.join(format!("security-{id}"));
    std::fs::create_dir(&staging)?;
    for (directory, suffix) in [
        ("data", ".enc"),
        ("keys", ".enc"),
        ("icons", ".webp"),
        ("blobs", ".blob"),
    ] {
        let source = vault.root().join(directory);
        let target = staging.join(directory);
        std::fs::create_dir(&target)?;
        if !source.exists() {
            continue;
        }
        for entry in std::fs::read_dir(&source)? {
            let entry = entry?;
            let name = entry.file_name();
            if !name.to_string_lossy().ends_with(suffix) {
                continue;
            }
            if !entry.file_type()?.is_file() {
                return Err(AppError::Invalid("恢复点来源包含非普通文件，已中止".into()));
            }
            let dest = target.join(name);
            if directory == "blobs" && std::fs::hard_link(entry.path(), &dest).is_ok() {
                continue;
            }
            std::fs::copy(entry.path(), &dest)?;
            // Windows FlushFileBuffers requires a writable file handle.
            std::fs::OpenOptions::new()
                .write(true)
                .open(&dest)?
                .sync_all()?;
        }
    }
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    crate::vault::atomic_write(
        &staging.join("vault.json"),
        &serde_json::to_vec_pretty(vault.header())?,
    )?;
    std::fs::rename(&staging, &ready)?;
    Ok(ready)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AccountSecret, Identity, KeyRecord};
    use crate::vault::header::KdfParams;
    use crate::vault::kdf::{ITERS_FLOOR, MEM_FLOOR_KIB};
    use std::collections::HashMap;

    fn unlocked_vault() -> (Vault, PathBuf) {
        let root = std::env::temp_dir().join(format!("gam-store-{}", uuid::Uuid::new_v4()));
        let kdf = KdfParams::new(MEM_FLOOR_KIB, ITERS_FLOOR, 1);
        let (v, _rec) = Vault::init(&root, "pw", kdf).unwrap();
        assert!(v.is_unlocked());
        // 确保 subkey 可用。
        let _ = v.subkey(LABEL_METADATA).unwrap();
        (v, root)
    }

    #[test]
    fn data_roundtrip_encrypted_on_disk() {
        let (v, root) = unlocked_vault();
        let mut data = VaultData::default();
        data.keys.push(KeyRecord {
            id: "k1".into(),
            name: "id_ed25519_techn".into(),
            algorithm: "ed25519".into(),
            fingerprint: "SHA256:abc".into(),
            public_openssh: "ssh-ed25519 AAAA techn".into(),
            bits: Some(256),
            has_passphrase: true,
            weak: false,
            source_path: None,
            deployed_path: None,
            imported_at: "now".into(),
            purpose_intent: String::new(),
        });
        data.identities.push(Identity {
            id: "i1".into(),
            name: "techn4950".into(),
            platform: "github".into(),
            host_alias: "github-techn".into(),
            real_host: "github.com".into(),
            user: "git".into(),
            email: None,
            git_user_name: None,
            key_id: Some("k1".into()),
            owners: vec!["vortaq-trad".into()],
            strict_mode: false,
            updated_at: String::new(),
        });
        save_data(&v, &data).unwrap();

        // 磁盘上不得出现明文标识。
        let raw = std::fs::read(data_path(&v)).unwrap();
        let as_text = String::from_utf8_lossy(&raw);
        assert!(!as_text.contains("techn4950"));
        assert!(!as_text.contains("vortaq-trad"));

        let loaded = load_data(&v).unwrap();
        assert_eq!(loaded.identities, data.identities);
        assert_eq!(loaded.keys, data.keys);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn key_file_roundtrip() {
        let (v, root) = unlocked_vault();
        let secret = b"-----BEGIN OPENSSH PRIVATE KEY-----\nfake\n-----END-----\n";
        save_key(&v, "k1", secret).unwrap();
        assert!(key_exists(&v, "k1"));
        let raw = std::fs::read(key_path(&v, "k1").unwrap()).unwrap();
        assert!(!raw.windows(4).any(|w| w == b"fake"), "密文不含明文片段");
        let got = load_key(&v, "k1").unwrap();
        assert_eq!(got, secret);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn secrets_roundtrip() {
        let (v, root) = unlocked_vault();
        let mut s = Secrets::default();
        s.key_passphrases.insert("k1".into(), "s3cr3t-pass".into());
        s.github_pat = Some("ghp_xxx".into());
        s.gitlab_pat = Some("glpat-xxx".into());
        s.gitee_pat = Some("gitee_xxx".into());
        save_secrets(&v, &s).unwrap();
        let raw = std::fs::read(secrets_path(&v)).unwrap();
        let raw_s = String::from_utf8_lossy(&raw);
        assert!(!raw_s.contains("s3cr3t-pass"));
        assert!(!raw_s.contains("glpat-xxx"));
        assert!(!raw_s.contains("gitee_xxx"));
        let got = load_secrets(&v).unwrap();
        assert_eq!(got.key_passphrases.get("k1").unwrap(), "s3cr3t-pass");
        assert_eq!(got.github_pat.as_deref(), Some("ghp_xxx"));
        assert_eq!(got.gitlab_pat.as_deref(), Some("glpat-xxx"));
        assert_eq!(got.gitee_pat.as_deref(), Some("gitee_xxx"));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn account_extra_fields_encrypted_on_disk() {
        let (v, root) = unlocked_vault();
        let mut s = Secrets::default();
        let mut extra = HashMap::new();
        extra.insert("recovery".into(), "secret-answer-xyz".into());
        s.account_secrets.insert(
            "acc1".into(),
            AccountSecret {
                password: "plain-pw-secret".into(),
                extra_fields: extra,
                history: vec![],
            },
        );
        save_secrets(&v, &s).unwrap();
        let raw = std::fs::read(secrets_path(&v)).unwrap();
        let text = String::from_utf8_lossy(&raw);
        assert!(!text.contains("plain-pw-secret"));
        assert!(!text.contains("secret-answer-xyz"));
        let got = load_secrets(&v).unwrap();
        assert_eq!(
            got.account_secrets
                .get("acc1")
                .and_then(|a| a.extra_fields.get("recovery"))
                .map(String::as_str),
            Some("secret-answer-xyz")
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn legacy_config_plaintext_migrates_off_disk() {
        let (v, root) = unlocked_vault();
        let mut cfg = crate::app_config::AppConfig::default();
        cfg.cloud_sync = Some(crate::sync::s3::S3Config {
            endpoint: "https://example.r2.cloudflarestorage.com".into(),
            bucket: "vault".into(),
            region: "auto".into(),
            access_key_id: "AKIAEXAMPLE".into(),
            secret_access_key: "sk-legacy-plain".into(),
            prefix: "gam-sync/".into(),
        });
        cfg.network_proxy = Some(crate::app_config::NetworkProxy {
            password: Some("proxy-legacy-plain".into()),
            ..crate::app_config::NetworkProxy::default()
        });
        cfg.capture_legacy_secrets();
        assert!(cfg.to_disk_json().unwrap().contains("sk-legacy-plain"));

        assert!(migrate_and_hydrate_config_secrets(&v, &mut cfg).unwrap());
        let disk = cfg.to_disk_json().unwrap();
        assert!(
            !disk.contains("sk-legacy-plain"),
            "迁走后 config.json 不得再留 Secret Key"
        );
        assert!(!disk.contains("proxy-legacy-plain"));
        assert!(disk.contains("AKIAEXAMPLE"));
        assert_eq!(
            cfg.cloud_sync.as_ref().unwrap().secret_access_key,
            "sk-legacy-plain"
        );

        let sealed = load_secrets(&v).unwrap();
        assert_eq!(
            sealed.cloud_sync_secret_access_key.as_deref(),
            Some("sk-legacy-plain")
        );
        assert_eq!(
            sealed.network_proxy_password.as_deref(),
            Some("proxy-legacy-plain")
        );

        cfg.clear_runtime_secrets();
        assert!(cfg
            .cloud_sync
            .as_ref()
            .unwrap()
            .secret_access_key
            .is_empty());
        assert!(!migrate_and_hydrate_config_secrets(&v, &mut cfg).unwrap());
        assert_eq!(
            cfg.cloud_sync.as_ref().unwrap().secret_access_key,
            "sk-legacy-plain"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn load_secrets_recovers_previous_copy() {
        let (v, root) = unlocked_vault();
        let mut s = Secrets::default();
        s.totp_seeds.insert("t1".into(), "JBSWY3DPEHPK3PXP".into());
        save_secrets(&v, &s).unwrap();
        let path = secrets_path(&v);
        let bak = crate::vault::previous_path(&path);
        std::fs::rename(&path, &bak).unwrap();
        let got = load_secrets(&v).unwrap();
        assert_eq!(got.totp_seeds.get("t1").unwrap(), "JBSWY3DPEHPK3PXP");
        assert!(path.is_file());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn recovery_checkpoint_retains_previous_credentials_and_data() {
        let (v, root) = unlocked_vault();
        let mut secrets = Secrets::default();
        secrets.github_pat = Some("synthetic-before".into());
        save_secrets(&v, &secrets).unwrap();
        let checkpoint = create_recovery_checkpoint(&v).unwrap();
        secrets.github_pat = Some("synthetic-after".into());
        save_secrets(&v, &secrets).unwrap();
        let mut previous = Vault::load(&checkpoint).unwrap();
        previous.unlock_with_password("pw").unwrap();
        assert_eq!(
            load_secrets(&previous).unwrap().github_pat.as_deref(),
            Some("synthetic-before")
        );
        assert_eq!(
            load_secrets(&v).unwrap().github_pat.as_deref(),
            Some("synthetic-after")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn totp_roundtrip_encrypted() {
        let (v, root) = unlocked_vault();
        let mut data = TotpData::default();
        data.entries.push(crate::model::TotpEntry {
            id: "t1".into(),
            issuer: "GitHub".into(),
            account: "techn4950".into(),
            note: Some("secret-note".into()),
            url: None,
            group: None,
            algorithm: "SHA1".into(),
            digits: 6,
            period: 30,
            icon: None,
            sort_order: 0,
            created_at: "now".into(),
            updated_at: "now".into(),
            has_seed: false,
        });
        save_totp(&v, &data).unwrap();
        let raw = std::fs::read(totp_path(&v)).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("techn4950"));
        let loaded = load_totp(&v).unwrap();
        assert_eq!(loaded.entries, data.entries);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn files_and_notes_roundtrip_encrypted() {
        let (v, root) = unlocked_vault();
        let mut files = FileData::default();
        files.entries.push(crate::model::FileEntry {
            id: "f1".into(),
            name: "护照扫描件".into(),
            original_name: "passport.png".into(),
            mime: Some("image/png".into()),
            size: 12,
            sha256: "aa".repeat(32),
            attachments: vec![],
            group: None,
            note: Some("secret-file-note".into()),
            icon: None,
            sort_order: 0,
            created_at: "now".into(),
            updated_at: "now".into(),
        });
        save_files(&v, &files).unwrap();
        let raw = std::fs::read(files_path(&v)).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("护照扫描件"));
        assert!(!String::from_utf8_lossy(&raw).contains("secret-file-note"));
        assert_eq!(load_files(&v).unwrap().entries, files.entries);

        let mut notes = NoteData::default();
        notes.entries.push(crate::model::NoteEntry {
            id: "n1".into(),
            title: "私密备忘".into(),
            format: "markdown".into(),
            group: None,
            tags: vec!["ops".into()],
            icon: None,
            pinned: true,
            sort_order: 0,
            excerpt: Some("正文摘要".into()),
            body_sha256: "bb".repeat(32),
            asset_hashes: vec!["cc".repeat(32)],
            created_at: "now".into(),
            updated_at: "now".into(),
        });
        save_notes(&v, &notes).unwrap();
        let raw = std::fs::read(notes_path(&v)).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("私密备忘"));
        assert_eq!(load_notes(&v).unwrap().entries, notes.entries);

        let mut qr = QrHistoryData::default();
        qr.scans.push(crate::model::QrHistoryEntry {
            id: "scan-1".into(),
            text: "otpauth://totp/qr-secret-payload".into(),
            at: 1_710_000_000_000,
            updated_at: "2026-03-01T00:00:00Z".into(),
        });
        qr.generations.push(crate::model::QrHistoryEntry {
            id: "gen-1".into(),
            text: "https://example.test/qr-gen-secret".into(),
            at: 1_710_000_100_000,
            updated_at: "2026-03-01T00:01:00Z".into(),
        });
        save_qr_history(&v, &qr).unwrap();
        let raw = std::fs::read(qr_history_path(&v)).unwrap();
        let disk = String::from_utf8_lossy(&raw);
        assert!(!disk.contains("qr-secret-payload"));
        assert!(!disk.contains("qr-gen-secret"));
        assert!(!disk.contains("otpauth"));
        let loaded = load_qr_history(&v).unwrap();
        assert_eq!(loaded.scans[0].text, "otpauth://totp/qr-secret-payload");
        assert_eq!(
            loaded.generations[0].text,
            "https://example.test/qr-gen-secret"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    /// 解锁后的并发读会打到同一份冷文件。缓存命中后删掉磁盘，仍应返回上一份明文；
    /// 锁定清缓存之后必须重新读盘，不能把上一把钥匙的明文留在进程里。
    #[test]
    fn plaintext_cache_serves_until_invalidated() {
        let (v, root) = unlocked_vault();
        let mut data = VaultData::default();
        data.identities.push(Identity {
            id: "id-1".into(),
            name: "cached".into(),
            platform: "github".into(),
            host_alias: "github-cached".into(),
            real_host: "github.com".into(),
            user: "git".into(),
            email: None,
            git_user_name: None,
            key_id: None,
            owners: vec![],
            strict_mode: false,
            updated_at: String::new(),
        });
        save_data(&v, &data).unwrap();
        assert_eq!(load_data(&v).unwrap().identities[0].name, "cached");

        std::fs::remove_file(data_path(&v)).unwrap();
        assert_eq!(
            load_data(&v).unwrap().identities[0].name,
            "cached",
            "同一代次内不应再读盘"
        );

        invalidate_plaintext_cache();
        assert!(
            load_data(&v).unwrap().identities.is_empty(),
            "清缓存后文件已不在，必须当成空库而不是继续吐旧明文"
        );
        std::fs::remove_dir_all(&root).ok();
    }
}
