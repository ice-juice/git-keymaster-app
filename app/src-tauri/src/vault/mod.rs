//! 加密工作空间（vault）：所有密钥资产的加密权威副本。
//!
//! 目录结构（见 规划设计.md §4.7）：
//! ```text
//! <工作空间>/
//! ├── vault.json      # 头部（版本 / KDF 参数 / 两个信封），唯一不加密文件，无明文机密
//! ├── data/           # identities.enc / secrets.enc / settings.enc（M2+）
//! ├── keys/           # <keyId>.enc 私钥加密副本（M2+）
//! ├── backups/        # 本地历史快照
//! ├── sync/           # manifest.enc（v1.1）
//! └── audit.log       # 脱敏操作日志
//! ```

pub mod crypto;
pub mod envelope;
pub mod header;
pub mod kdf;
pub mod recovery;

use crate::error::{AppError, Result};
use crypto::MasterKey;
use header::{Envelopes, KdfParams, VaultHeader, VAULT_VERSION};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const VAULT_FILE: &str = "vault.json";

/// vault 管理器：持有工作空间路径、头部；解锁后在内存中持有 MK。
#[derive(Clone)]
pub struct Vault {
    root: PathBuf,
    header: VaultHeader,
    /// Some 表示已解锁；MasterKey 在 Drop 时清零。
    // Clones share one revocable key slot; background jobs cannot retain a second MK.
    mk: Arc<Mutex<Option<MasterKey>>>,
}

impl Vault {
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn is_unlocked(&self) -> bool {
        if crate::autolock::security_gate_closed() { return false; }
        self.mk.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }
    /// Actual key state for the native resume gate; a busy key slot is treated as
    /// loaded so the UI cannot acknowledge teardown before it really finished.
    pub(crate) fn has_loaded_master_key(&self) -> bool {
        self.mk.try_lock().map(|slot| slot.is_some()).unwrap_or(true)
    }
    pub fn same_session(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.mk, &other.mk)
    }
    pub fn workspace_id(&self) -> &str {
        &self.header.workspace_id
    }
    pub fn header(&self) -> &VaultHeader {
        &self.header
    }

    fn vault_path(root: &Path) -> PathBuf {
        root.join(VAULT_FILE)
    }

    /// 目标目录是否已是一个已初始化的工作空间。
    ///
    /// 原子写中途被杀掉时，正本可能暂时只剩 `vault.json.prev`。
    /// 先找回再判断，避免虚拟机硬重启后被误当成未初始化。
    pub fn exists(root: &Path) -> bool {
        let path = Self::vault_path(root);
        recover_previous_if_missing(&path);
        path.is_file()
    }

    /// 初始化新工作空间：生成 MK 与恢复密钥，写 vault.json 与子目录骨架。
    /// 返回 (Vault[已解锁], 恢复密钥展示串)。
    pub fn init(root: &Path, password: &str, kdf: KdfParams) -> Result<(Self, String)> {
        if crate::autolock::security_gate_closed() { return Err(AppError::Locked); }
        let gate_generation = crate::autolock::security_gate_state().generation;
        if password.is_empty() {
            return Err(AppError::Invalid("访问密码不能为空".into()));
        }
        if Self::exists(root) {
            return Err(AppError::AlreadyInitialized(root.display().to_string()));
        }
        std::fs::create_dir_all(root)?;
        restrict_dir_to_owner(root);
        for sub in [
            "data", "keys", "backups", "sync", "ssh-keys", "ssh", "icons", "blobs",
        ] {
            let dir = root.join(sub);
            std::fs::create_dir_all(&dir)?;
            restrict_dir_to_owner(&dir);
        }

        let mut kdf = kdf;
        kdf.clamp_to_safe_bounds();

        let mk = MasterKey::random();
        let (recovery_secret, mut recovery_display) = recovery::generate();

        let password_env = envelope::wrap_with_password(&mk, password, &kdf)?;
        let recovery_env = envelope::wrap_with_recovery(&mk, &recovery_secret)?;

        let header = VaultHeader {
            version: VAULT_VERSION,
            workspace_id: uuid::Uuid::new_v4().to_string(),
            created_at: now_iso8601(),
            kdf,
            envelopes: Envelopes {
                password: password_env,
                recovery: recovery_env,
            },
        };

        let vault = Vault {
            root: root.to_path_buf(),
            header,
            mk: Arc::new(Mutex::new(Some(mk))),
        };
        vault.persist_header()?;
        if crate::autolock::security_gate_closed() || crate::autolock::security_gate_state().generation != gate_generation {
            use zeroize::Zeroize;
            recovery_display.zeroize();
            return Err(AppError::Locked);
        }
        Ok((vault, recovery_display))
    }

    /// 加载已有工作空间的头部（处于锁定状态）。
    pub fn load(root: &Path) -> Result<Self> {
        let path = Self::vault_path(root);
        recover_previous_if_missing(&path);
        if !path.is_file() {
            return Err(AppError::NotInitialized);
        }
        let raw = std::fs::read_to_string(&path)?;
        let header: VaultHeader = serde_json::from_str(&raw)?;
        if header.version != VAULT_VERSION {
            return Err(AppError::Invalid("不支持的保险库格式版本".into()));
        }
        // Validate KDF only when deriving a password key. Recovery remains available
        // even for a damaged/over-budget KDF header, and no parameter is silently changed.
        Ok(Vault {
            root: root.to_path_buf(),
            header,
            mk: Arc::new(Mutex::new(None)),
        })
    }

    /// 用访问密码解锁。
    pub fn unlock_with_password(&mut self, password: &str) -> Result<()> {
        kdf::ensure_affordable(&self.header.kdf)?;
        let mk = envelope::unwrap_with_password(
            &self.header.envelopes.password,
            password,
            &self.header.kdf,
        )?;
        self.install_master_key(mk)?;
        Ok(())
    }

    /// 用恢复密钥解锁（忘记密码/换机场景）。
    pub fn unlock_with_recovery(&mut self, recovery_input: &str) -> Result<()> {
        let secret = recovery::parse(recovery_input)?;
        let mk = envelope::unwrap_with_recovery(&self.header.envelopes.recovery, &secret)?;
        self.install_master_key(mk)?;
        Ok(())
    }

    /// 二次验证：校验访问密码是否正确（不改变解锁状态）。用于查看机密前的重认证。
    pub fn verify_password(&self, password: &str) -> Result<()> {
        kdf::ensure_affordable(&self.header.kdf)?;
        envelope::unwrap_with_password(&self.header.envelopes.password, password, &self.header.kdf)
            .map(|_| ())
    }

    /// 当前 KDF 参数（供设置页展示与移动端兼容性判断）。
    pub fn kdf_params(&self) -> &KdfParams {
        &self.header.kdf
    }

    /// 降低 KDF 参数，让内存受限的设备（手机）也能用访问密码解锁。
    ///
    /// 只用新参数**重新包裹密码信封**（毫秒级），不触碰任何业务数据；
    /// 恢复信封与生物识别信封都不依赖 KDF 参数，因此不受影响。
    ///
    /// 目标参数由调用方标定后传入（便于测试注入快参数，也避免这里再吃一次标定耗时）。
    /// 返回 `None` 表示当前参数已不高于目标、无需改动。
    ///
    /// 注意：改完必须把头部推到云端，其它设备才拿得到新参数。
    pub fn relax_kdf(&mut self, password: &str, target: KdfParams) -> Result<Option<KdfParams>> {
        let mut target = target;
        target.clamp_to_safe_bounds();
        if target.mem_kib > kdf::MEM_CEIL_MOBILE_SAFE_KIB {
            return Err(AppError::Invalid(format!(
                "目标参数 {} MiB 仍高于移动端安全上限 {} MiB",
                target.mem_kib / 1024,
                kdf::MEM_CEIL_MOBILE_SAFE_KIB / 1024
            )));
        }
        if self.header.kdf.mem_kib <= target.mem_kib {
            return Ok(None);
        }
        // 用**旧**参数解开（本机是桌面，跑得动；护栏只挡解锁路径，不挡这里）。
        let mk = envelope::unwrap_with_password(
            &self.header.envelopes.password,
            password,
            &self.header.kdf,
        )?;
        let new_env = envelope::wrap_with_password(&mk, password, &target)?;

        // 落盘失败要回滚内存中的头部，否则会出现"内存已换、磁盘还是旧的"的分叉。
        let old_kdf = std::mem::replace(&mut self.header.kdf, target.clone());
        let old_env = std::mem::replace(&mut self.header.envelopes.password, new_env);
        if let Err(e) = self.persist_header() {
            self.header.kdf = old_kdf;
            self.header.envelopes.password = old_env;
            return Err(e);
        }
        self.install_master_key(mk)?;
        Ok(Some(target))
    }

    /// 锁定：清零 MK。
    /// 云同步 / 代理密钥在 AppConfig 内存里，由 `lock_in_memory` 一并清掉；
    /// 这里只动主密钥，避免 Vault 反过来依赖本机配置。
    pub fn lock(&mut self) {
        *self.mk.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// 装上主密钥，不读业务数据。调用方应先放开保险库锁，再自行校验。
    pub fn install_master_key(&mut self, mk: MasterKey) -> Result<()> {
        if crate::autolock::security_gate_closed() { return Err(AppError::Locked); }
        self.lock();
        // Do not reactivate a slot held by stale jobs from an earlier session.
        self.mk = Arc::new(Mutex::new(Some(mk)));
        Ok(())
    }

    /// 用已恢复的主密钥解锁，并确认能解开身份库。
    ///
    /// 会解密 `identities.enc`。不要在还握着进程级保险库锁时调用，否则窗口线程上的
    /// 状态查询会一直等到整份冷文件解密完。同步线程手里的是一份副本，可以走这里。
    pub fn unlock_with_master_key(&mut self, mk: MasterKey) -> Result<()> {
        self.install_master_key(mk)?;
        crate::store::invalidate_plaintext_cache();
        if self.master_key_opens_data().is_err() {
            self.lock();
            crate::store::invalidate_plaintext_cache();
            return Err(AppError::BadPassword);
        }
        Ok(())
    }

    /// 身份库存在时，主密钥必须能通过 AEAD。文件还没建过则算通过。
    pub fn master_key_opens_data(&self) -> Result<()> {
        let data_file = self.root.join("data").join("identities.enc");
        if data_file.is_file() && crate::store::load_data_uncached(self).is_err() {
            return Err(AppError::BadPassword);
        }
        Ok(())
    }

    /// 复制主密钥字节（仅用于写入本机免验证会话）。
    pub fn master_key_bytes(&self) -> Result<[u8; crypto::KEY_LEN]> {
        self.with_key(|mk| *mk.as_bytes())
    }

    pub fn master_key(&self) -> Result<MasterKey> {
        self.with_key(Clone::clone)
    }

    pub fn object_name(&self, logical_path: &str) -> Result<String> {
        self.with_key(|mk| mk.object_name(logical_path))
    }

    fn with_key<T>(&self, f: impl FnOnce(&MasterKey) -> T) -> Result<T> {
        if crate::autolock::security_gate_closed() { return Err(AppError::Locked); }
        let guard = self.mk.lock().unwrap_or_else(|e| e.into_inner());
        if crate::autolock::security_gate_closed() { return Err(AppError::Locked); }
        Ok(f(guard.as_ref().ok_or(AppError::Locked)?))
    }

    /// 派生子密钥（需已解锁）。
    pub fn subkey(&self, label: &[u8]) -> Result<[u8; crypto::KEY_LEN]> {
        self.with_key(|mk| mk.subkey(label))
    }

    /// 改访问密码：仅用新密码重新包裹 MK（毫秒级，不重加密数据）。
    /// 需先用旧密码校验（要求当前已解锁或提供旧密码）。
    pub fn change_password(&mut self, old_password: &str, new_password: &str) -> Result<()> {
        if new_password.is_empty() {
            return Err(AppError::Invalid("新密码不能为空".into()));
        }
        // 用恢复密钥在手机上解锁后仍可能走到这里，而改密要跑一次 Argon2。
        kdf::ensure_affordable(&self.header.kdf)?;
        // 用旧密码解出 MK（即便已解锁也强制校验旧密码，防越权改密）。
        let mk = envelope::unwrap_with_password(
            &self.header.envelopes.password,
            old_password,
            &self.header.kdf,
        )?;
        let new_env = envelope::wrap_with_password(&mk, new_password, &self.header.kdf)?;
        let old_env = std::mem::replace(&mut self.header.envelopes.password, new_env);
        if let Err(e) = self.persist_header() {
            self.header.envelopes.password = old_env;
            return Err(e);
        }
        // 保持解锁态一致。
        self.install_master_key(mk)?;
        Ok(())
    }

    /// Recovery authenticates the existing MK before replacing only its password envelope.
    pub fn reset_password_with_recovery(
        &mut self,
        recovery_input: &str,
        new_password: &str,
        target: KdfParams,
    ) -> Result<()> {
        let secret = recovery::parse(recovery_input)?;
        let mk = envelope::unwrap_with_recovery(&self.header.envelopes.recovery, &secret)?;
        target.validate()?;
        let new_env = envelope::wrap_with_password(&mk, new_password, &target)?;
        let old_header = self.header.clone();
        self.header.kdf = target;
        self.header.envelopes.password = new_env;
        if let Err(e) = self.persist_header() {
            self.header = old_header;
            return Err(e);
        }
        self.install_master_key(mk)?;
        Ok(())
    }

    /// 轮换恢复密钥：生成新的一把并作废旧的（需已解锁）。返回新展示串。
    pub fn rotate_recovery_key(&mut self) -> Result<String> {
        let mk = self.master_key()?;
        let (secret, display) = recovery::generate();
        let new_env = envelope::wrap_with_recovery(&mk, &secret)?;
        self.commit_recovery_envelope(new_env)?;
        Ok(display)
    }

    /// Prepare without changing the current recovery credential.
    pub fn prepare_recovery_key(&self) -> Result<(header::Envelope, String)> {
        let mk = self.master_key()?;
        let (secret, display) = recovery::generate();
        Ok((envelope::wrap_with_recovery(&mk, &secret)?, display))
    }

    pub fn commit_recovery_envelope(&mut self, envelope: header::Envelope) -> Result<()> {
        if !self.is_unlocked() {
            return Err(AppError::Locked);
        }
        let old = std::mem::replace(&mut self.header.envelopes.recovery, envelope);
        if let Err(e) = self.persist_header() {
            self.header.envelopes.recovery = old;
            return Err(e);
        }
        Ok(())
    }

    /// 仅用于云端预览：用已解开的 MK 构造内存中的 Vault（不落盘）。
    pub fn from_header_unlocked(header: VaultHeader, mk: MasterKey) -> Self {
        Vault {
            root: PathBuf::new(),
            header,
            mk: Arc::new(Mutex::new(Some(mk))),
        }
    }

    /// 换机恢复：沿用旧工作空间头部与 MK，用新访问密码重新包裹后落盘。
    /// 恢复信封保持不变，旧恢复密钥在新机器上仍可解锁。
    pub fn restore(
        root: &Path,
        mut header: VaultHeader,
        mk: MasterKey,
        new_password: &str,
    ) -> Result<Self> {
        if new_password.is_empty() {
            return Err(AppError::Invalid("访问密码不能为空".into()));
        }
        if Self::exists(root) {
            return Err(AppError::AlreadyInitialized(root.display().to_string()));
        }
        std::fs::create_dir_all(root)?;
        restrict_dir_to_owner(root);
        for sub in [
            "data", "keys", "backups", "sync", "ssh-keys", "ssh", "icons", "blobs",
        ] {
            let dir = root.join(sub);
            std::fs::create_dir_all(&dir)?;
            restrict_dir_to_owner(&dir);
        }
        header.kdf.clamp_to_safe_bounds();
        header.envelopes.password = envelope::wrap_with_password(&mk, new_password, &header.kdf)?;
        let vault = Vault {
            root: root.to_path_buf(),
            header,
            mk: Arc::new(Mutex::new(Some(mk))),
        };
        vault.persist_header()?;
        Ok(vault)
    }

    /// 原子写入 vault.json（临时文件 + rename）。
    fn persist_header(&self) -> Result<()> {
        let path = Self::vault_path(&self.root);
        let json = serde_json::to_string_pretty(&self.header)?;
        atomic_write(&path, json.as_bytes())
    }
}

/// 目标文件被挪走后留下的上一份，供安装更新杀进程后找回。
pub fn previous_path(path: &Path) -> PathBuf {
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("f");
    path.with_file_name(format!("{name}.prev"))
}

/// 正本不在、但 `.prev` 还在时，把上一份搬回来。更新安装杀掉进程时可能停在这个窗口。
pub fn recover_previous_if_missing(path: &Path) {
    if path.is_file() {
        return;
    }
    let bak = previous_path(path);
    if !bak.is_file() {
        return;
    }
    if let Err(error) = std::fs::rename(&bak, path) {
        log::warn!(
            "无法原子恢复上一份文件 {}：{error}，保留恢复副本",
            path.display()
        );
    }
}

/// 原子写：先写临时文件，再把正本挪到 `.prev`，最后把新文件改名就位。
/// 绝不先删除正本；安装更新中途杀进程时，至少还能从 `.prev` 找回。
pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| AppError::Invalid("无效路径".into()))?;
    std::fs::create_dir_all(dir)
        .map_err(|e| AppError::Io(format!("创建目录 {} 失败：{e}", dir.display())))?;
    let tmp = dir.join(format!(
        ".{}.tmp-{}",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("f"),
        uuid::Uuid::new_v4()
    ));
    let write_tmp = || -> std::io::Result<()> {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        #[cfg(windows)]
        {
            use crate::platform::PlatformOps;
            // The file is still empty: establish restrictive ACL before any payload is written.
            crate::platform::current()
                .secure_key_file(&tmp)
                .map_err(|e| {
                    std::io::Error::new(std::io::ErrorKind::PermissionDenied, e.to_string())
                })?;
        }
        file.write_all(data)?;
        file.sync_all()
    };
    if let Err(e) = write_tmp() {
        let _ = std::fs::remove_file(&tmp);
        return Err(AppError::Io(format!(
            "写入临时文件 {} 失败：{e}",
            tmp.display()
        )));
    }
    // 在 rename 之前收权限，正本才不会有一瞬间是 0644。
    // 这条路径写的是 vault.json / *.enc / blobs / config.json，
    // 默认 umask 下同机其他用户可读。
    restrict_to_owner(&tmp);
    if let Err(e) = replace_file_with_tmp(path, &tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(AppError::Io(format!("写入 {} 失败：{e}", path.display())));
    }
    let _ = std::fs::remove_file(&tmp);
    Ok(())
}

/// 收到「仅所有者可读写」。Windows 上依赖用户目录自身的 ACL，不额外处理。
pub fn restrict_to_owner(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
            log::warn!("收紧 {} 权限失败：{e}", path.display());
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

/// 目录收到 0700，避免同机其他用户枚举工作空间内容。
pub fn restrict_dir_to_owner(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn make_writable(path: &Path) {
    if let Ok(meta) = std::fs::metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = std::fs::set_permissions(path, perms);
        }
    }
}

fn sync_parent(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        std::fs::File::open(parent)?.sync_all()?;
    }
    let _ = path;
    Ok(())
}

fn replace_file_with_tmp(path: &Path, tmp: &Path) -> std::io::Result<()> {
    let bak = previous_path(path);
    if path.exists() {
        if !path.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "目标不是普通文件",
            ));
        }
        make_writable(path);
        if bak.exists() {
            make_writable(&bak);
            std::fs::remove_file(&bak)?;
        }
        // Fail closed: never truncate the sole good copy to work around rename errors.
        rename_with_retry(path, &bak)?;
    }
    match rename_with_retry(tmp, path).and_then(|_| sync_parent(path)) {
        Ok(()) => Ok(()), // Keep one previous complete version for crash recovery.
        Err(error) => {
            if path.is_file() {
                let _ = rename_with_retry(path, tmp);
            }
            if !path.exists() && bak.is_file() {
                let _ = rename_with_retry(&bak, path);
                let _ = sync_parent(path);
            }
            Err(error)
        }
    }
}

fn rename_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    for attempt in 0..4 {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 3 => {
                std::thread::sleep(std::time::Duration::from_millis(20 * (attempt as u64 + 1)));
                make_writable(from);
                make_writable(to);
            }
            Err(e) => return Err(e),
        }
    }
    std::fs::rename(from, to)
}

fn now_iso8601() -> String {
    use time::format_description::well_known::Rfc3339;
    time::OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::kdf::{ITERS_FLOOR, MEM_FLOOR_KIB};

    fn fast_kdf() -> KdfParams {
        KdfParams::new(MEM_FLOOR_KIB, ITERS_FLOOR, 1)
    }

    fn temp_root() -> PathBuf {
        std::env::temp_dir().join(format!("gam-test-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn locking_revokes_all_clones_and_unlock_does_not_reactivate_them() {
        let root = temp_root();
        let (mut vault, _) = Vault::init(&root, "pw", fast_kdf()).unwrap();
        let old_job = vault.clone();
        assert!(old_job.subkey(crypto::LABEL_METADATA).is_ok());
        vault.lock();
        assert!(!old_job.is_unlocked());
        assert!(old_job.master_key_bytes().is_err());
        vault.unlock_with_password("pw").unwrap();
        assert!(vault.is_unlocked());
        assert!(!old_job.is_unlocked());
        assert!(old_job.subkey(crypto::LABEL_METADATA).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn prepared_recovery_is_not_live_until_commit() {
        let root = temp_root();
        let (mut vault, old_code) = Vault::init(&root, "pw", fast_kdf()).unwrap();
        let (pending, new_code) = vault.prepare_recovery_key().unwrap();
        let mut disk = Vault::load(&root).unwrap();
        disk.unlock_with_recovery(&old_code).unwrap();
        assert!(disk.unlock_with_recovery(&new_code).is_err());
        vault.commit_recovery_envelope(pending).unwrap();
        let mut disk = Vault::load(&root).unwrap();
        disk.unlock_with_recovery(&new_code).unwrap();
        assert!(disk.unlock_with_recovery(&old_code).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovery_password_reset_authenticates_before_mutation() {
        let root = temp_root();
        let (mut vault, recovery) = Vault::init(&root, "old-password", fast_kdf()).unwrap();
        let original = std::fs::read(root.join(VAULT_FILE)).unwrap();
        let (_, wrong_recovery) = recovery::generate();
        assert!(vault
            .reset_password_with_recovery(&wrong_recovery, "new-password", fast_kdf())
            .is_err());
        assert_eq!(std::fs::read(root.join(VAULT_FILE)).unwrap(), original);
        let old_clone = vault.clone();
        vault
            .reset_password_with_recovery(&recovery, "new-password", fast_kdf())
            .unwrap();
        assert!(!old_clone.is_unlocked());
        let mut disk = Vault::load(&root).unwrap();
        disk.unlock_with_password("new-password").unwrap();
        assert!(disk.verify_password("old-password").is_err());
        disk.unlock_with_recovery(&recovery).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_credential_persistence_keeps_memory_and_disk_unchanged() {
        let root = temp_root();
        let (mut vault, old_code) = Vault::init(&root, "pw", fast_kdf()).unwrap();
        let original = std::fs::read(root.join(VAULT_FILE)).unwrap();
        // Deterministic storage fault: the reserved previous-file path is a directory.
        std::fs::create_dir(previous_path(&root.join(VAULT_FILE))).unwrap();
        assert!(vault.change_password("pw", "new-password").is_err());
        vault.verify_password("pw").unwrap();
        assert!(vault.verify_password("new-password").is_err());
        let (pending, _) = vault.prepare_recovery_key().unwrap();
        assert!(vault.commit_recovery_envelope(pending).is_err());
        assert_eq!(std::fs::read(root.join(VAULT_FILE)).unwrap(), original);
        let mut disk = Vault::load(&root).unwrap();
        disk.unlock_with_recovery(&old_code).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn atomic_write_replaces_existing_and_readonly_file() {
        let dir = temp_root();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("note.txt");
        std::fs::write(&path, b"old").unwrap();
        atomic_write(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");

        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&path, perms).unwrap();
        atomic_write(&path, b"newer").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"newer");
        assert_eq!(
            std::fs::read(previous_path(&path)).unwrap(),
            b"new",
            "保留上一个完整版本"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn recover_previous_restores_when_primary_missing() {
        let dir = temp_root();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("secrets.enc");
        std::fs::write(&path, b"live").unwrap();
        atomic_write(&path, b"next").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"next");

        std::fs::write(previous_path(&path), b"live").unwrap();
        std::fs::remove_file(&path).unwrap();
        recover_previous_if_missing(&path);
        assert_eq!(std::fs::read(&path).unwrap(), b"live");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn exists_recovers_vault_header_left_as_prev() {
        let root = temp_root();
        let (v, _rec) = Vault::init(&root, "pw", fast_kdf()).unwrap();
        drop(v);
        let path = root.join(VAULT_FILE);
        let prev = previous_path(&path);
        std::fs::rename(&path, &prev).unwrap();
        assert!(Vault::exists(&root), "中断的原子写不应被当成未初始化");
        assert!(path.is_file());
        assert!(Vault::load(&root).is_ok());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn relax_kdf_is_noop_when_already_light_enough() {
        let root = temp_root();
        let (mut v, _rec) = Vault::init(&root, "pw", fast_kdf()).unwrap();
        // 目标与当前相同 → 无需改动。
        let got = v.relax_kdf("pw", fast_kdf()).unwrap();
        assert!(got.is_none(), "已经足够轻时不应重写头部");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn relax_kdf_rewraps_password_envelope_and_keeps_recovery() {
        let root = temp_root();
        // 造一个"偏重"的保险库（仍用测试级小参数，只要高于目标即可触发降参）。
        let heavy = KdfParams::new(MEM_FLOOR_KIB * 2, ITERS_FLOOR, 1);
        let (_v, recovery) = Vault::init(&root, "pw", heavy.clone()).unwrap();

        let mut v = Vault::load(&root).unwrap();
        assert_eq!(v.kdf_params().mem_kib, heavy.mem_kib);

        let target = fast_kdf();
        let applied = v
            .relax_kdf("pw", target.clone())
            .unwrap()
            .expect("应发生降参");
        assert_eq!(applied.mem_kib, target.mem_kib);
        assert_eq!(v.kdf_params().mem_kib, target.mem_kib);
        assert!(v.is_unlocked(), "降参后应保持解锁态");

        // 重开：新参数已落盘，旧密码仍能解锁。
        let mut reopened = Vault::load(&root).unwrap();
        assert_eq!(reopened.kdf_params().mem_kib, target.mem_kib);
        reopened.unlock_with_password("pw").unwrap();

        // 恢复信封不依赖 KDF 参数，降参不得影响它。
        let mut by_recovery = Vault::load(&root).unwrap();
        by_recovery.unlock_with_recovery(&recovery).unwrap();
        assert!(by_recovery.is_unlocked());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn relax_kdf_rejects_wrong_password_and_too_heavy_target() {
        let root = temp_root();
        let heavy = KdfParams::new(MEM_FLOOR_KIB * 2, ITERS_FLOOR, 1);
        let _ = Vault::init(&root, "pw", heavy).unwrap();
        let mut v = Vault::load(&root).unwrap();

        assert_eq!(
            v.relax_kdf("wrong", fast_kdf()).unwrap_err().code(),
            "BAD_PASSWORD"
        );
        // 目标本身还超出移动端上限 → 拒绝，免得白降一场仍打不开。
        let still_heavy = KdfParams::new(crate::vault::kdf::MEM_CEIL_KIB, ITERS_FLOOR, 1);
        assert_eq!(
            v.relax_kdf("pw", still_heavy).unwrap_err().code(),
            "INVALID"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn init_creates_header_without_plaintext_secret() {
        let root = temp_root();
        let (_v, _rec) = Vault::init(&root, "pw123", fast_kdf()).unwrap();
        let raw = std::fs::read_to_string(root.join(VAULT_FILE)).unwrap();
        // 头部里不得出现明文密码或原始 MK 字样；至少确保结构存在。
        assert!(raw.contains("envelopes"));
        assert!(raw.contains("wrappedKey"));
        assert!(!raw.contains("pw123"));
        assert!(Vault::exists(&root));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn reopen_and_unlock_with_password() {
        let root = temp_root();
        let (_v, _rec) = Vault::init(&root, "s3cret", fast_kdf()).unwrap();
        // 模拟重开：重新 load（锁定）再解锁。
        let mut reopened = Vault::load(&root).unwrap();
        assert!(!reopened.is_unlocked());
        reopened.unlock_with_password("s3cret").unwrap();
        assert!(reopened.is_unlocked());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn wrong_password_fails() {
        let root = temp_root();
        let _ = Vault::init(&root, "right", fast_kdf()).unwrap();
        let mut v = Vault::load(&root).unwrap();
        assert_eq!(
            v.unlock_with_password("wrong").unwrap_err().code(),
            "BAD_PASSWORD"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn recovery_key_unlocks() {
        let root = temp_root();
        let (_v, rec) = Vault::init(&root, "pw", fast_kdf()).unwrap();
        let mut v = Vault::load(&root).unwrap();
        v.unlock_with_recovery(&rec).unwrap();
        assert!(v.is_unlocked());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn change_password_keeps_data_and_invalidates_old() {
        let root = temp_root();
        let (_v, _rec) = Vault::init(&root, "old", fast_kdf()).unwrap();
        let mut v = Vault::load(&root).unwrap();
        v.unlock_with_password("old").unwrap();
        v.change_password("old", "new").unwrap();

        // 旧密码失效、新密码可用（重新 load 验证已落盘）。
        let mut v2 = Vault::load(&root).unwrap();
        assert!(v2.unlock_with_password("old").is_err());
        assert!(v2.unlock_with_password("new").is_ok());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn change_password_requires_correct_old() {
        let root = temp_root();
        let (_v, _r) = Vault::init(&root, "old", fast_kdf()).unwrap();
        let mut v = Vault::load(&root).unwrap();
        v.unlock_with_password("old").unwrap();
        assert!(v.change_password("bogus", "new").is_err());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn rotate_recovery_key_invalidates_old() {
        let root = temp_root();
        let (_v, old_rec) = Vault::init(&root, "pw", fast_kdf()).unwrap();
        let mut v = Vault::load(&root).unwrap();
        v.unlock_with_password("pw").unwrap();
        let new_rec = v.rotate_recovery_key().unwrap();
        assert_ne!(old_rec, new_rec);

        let mut v2 = Vault::load(&root).unwrap();
        assert!(
            v2.unlock_with_recovery(&old_rec).is_err(),
            "旧恢复密钥应失效"
        );
        assert!(
            v2.unlock_with_recovery(&new_rec).is_ok(),
            "新恢复密钥应可用"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn subkey_requires_unlock() {
        let root = temp_root();
        let _ = Vault::init(&root, "pw", fast_kdf()).unwrap();
        let mut v = Vault::load(&root).unwrap();
        assert!(v.subkey(crypto::LABEL_METADATA).is_err());
        v.unlock_with_password("pw").unwrap();
        assert!(v.subkey(crypto::LABEL_METADATA).is_ok());
        v.lock();
        assert!(!v.is_unlocked());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn double_init_rejected() {
        let root = temp_root();
        let _ = Vault::init(&root, "pw", fast_kdf()).unwrap();
        assert!(Vault::init(&root, "pw", fast_kdf()).is_err());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn verify_password_requires_correct_access_password() {
        let root = temp_root();
        let (v, _) = Vault::init(&root, "access-pw", fast_kdf()).unwrap();
        assert!(v.verify_password("").is_err(), "空密码不得通过二次验证");
        assert!(
            v.verify_password("nope").is_err(),
            "错误密码不得通过二次验证"
        );
        v.verify_password("access-pw").unwrap();
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn restore_keeps_workspace_id_mk_and_recovery() {
        let src = temp_root();
        let (v, rec) = Vault::init(&src, "old-pw", fast_kdf()).unwrap();
        let ws = v.workspace_id().to_string();
        let sync_key = v.subkey(crypto::LABEL_SYNC_OBJECT).unwrap();
        let header = v.header().clone();
        let mk = MasterKey::from_bytes(v.master_key_bytes().unwrap());

        let dest = temp_root();
        let restored = Vault::restore(&dest, header, mk, "new-pw").unwrap();
        assert_eq!(restored.workspace_id(), ws);
        assert_eq!(
            restored.subkey(crypto::LABEL_SYNC_OBJECT).unwrap(),
            sync_key
        );

        let mut by_pw = Vault::load(&dest).unwrap();
        assert!(by_pw.unlock_with_password("old-pw").is_err());
        by_pw.unlock_with_password("new-pw").unwrap();

        let mut by_rec = Vault::load(&dest).unwrap();
        by_rec.unlock_with_recovery(&rec).unwrap();
        assert_eq!(by_rec.subkey(crypto::LABEL_SYNC_OBJECT).unwrap(), sync_key);

        std::fs::remove_dir_all(&src).ok();
        std::fs::remove_dir_all(&dest).ok();
    }

    /// 装钥匙和校验必须能拆开：校验会解密身份库，不能在还握着进程锁时做。
    #[test]
    fn install_master_key_stays_unlocked_when_ciphertext_is_garbage() {
        let root = temp_root();
        let (v, _) = Vault::init(&root, "pw", fast_kdf()).unwrap();
        let mk = MasterKey::from_bytes(v.master_key_bytes().unwrap());
        let mut locked = Vault::load(&root).unwrap();
        locked.install_master_key(mk).unwrap();
        assert!(locked.is_unlocked());
        assert!(locked.master_key_opens_data().is_ok());
        std::fs::write(root.join("data").join("identities.enc"), b"not-a-vault").unwrap();
        assert!(locked.master_key_opens_data().is_err());
        assert!(locked.is_unlocked());
        std::fs::remove_dir_all(&root).ok();
    }
}
