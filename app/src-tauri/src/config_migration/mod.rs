//! Explicit, recoverable local-configuration migration. No credential is returned over IPC.
//! Original files and encrypted workspaces are never removed by this module.
use crate::app_config::AppConfig;
use crate::commands::{recover_lock, AppState};
use crate::error::{AppError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{atomic::Ordering, Mutex};
use tauri::State;

const CONFIG: &str = "config.json";
const JOURNAL_DIR: &str = "configuration-migrations";
const MAX_CONFIG: u64 = 4 * 1024 * 1024;
static MIGRATION_LOCK: Mutex<()> = Mutex::new(());
const FIELDS: &[&str] = &[
    "workspacePath",
    "autoLockMinutes",
    "lockOnSleep",
    "allowScreenshots",
    "networkProxy",
    "updateSource",
    "cloudSync",
    "autoSyncMinutes",
    "autoCheckUpdate",
    "launchAtLogin",
    "closeAction",
    "uiLocale",
    "clipboardClearSeconds",
    "revealGraceMinutes",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceReference {
    pub path: String,
    pub workspace_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub id: String,
    pub path: String,
    pub source: String,
    pub revision: Option<String>,
    pub state: String,
    pub problem: Option<String>,
    pub workspace_path: Option<String>,
    pub workspace_id: Option<String>,
    pub workspace_state: Option<String>,
    pub modified_at: Option<u64>,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Inventory {
    pub state: String,
    pub blocking: bool,
    pub target_path: Option<String>,
    pub problem: Option<String>,
    pub candidates: Vec<Candidate>,
    pub transactions: Vec<TransactionSummary>,
    pub workspaces: Vec<WorkspaceReference>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldConflict {
    pub field: String,
    pub current: String,
    pub source: String,
    pub sensitive: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub source_id: String,
    pub source_revision: String,
    pub target_revision: Option<String>,
    pub fields: Vec<FieldConflict>,
    pub source_workspace: Option<WorkspaceReference>,
    pub current_workspace: Option<WorkspaceReference>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyRequest {
    pub source_path: String,
    pub source_revision: String,
    pub target_revision: Option<String>,
    pub choices: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Journal {
    version: u32,
    id: String,
    phase: String,
    source_path: String,
    source_revision: String,
    before_revision: Option<String>,
    after_revision: String,
    created_at: u64,
    #[serde(default)]
    biometric_revision: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransactionSummary {
    pub id: String,
    pub phase: String,
    pub created_at: u64,
    pub can_rollback: bool,
}

fn invalid(message: impl Into<String>) -> AppError {
    AppError::Invalid(message.into())
}
fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn checked_read(path: &Path) -> Result<Vec<u8>> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(invalid("配置必须是普通文件，不能使用链接"));
    }
    if metadata.len() > MAX_CONFIG {
        return Err(invalid("配置文件超过安全读取上限"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_CONFIG + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CONFIG {
        return Err(invalid("配置文件读取期间大小发生变化"));
    }
    Ok(bytes)
}

fn optional_read(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => checked_read(path).map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn source_revision(dir: &Path, config: &[u8]) -> Result<String> {
    let mut hash = Sha256::new();
    hash.update(b"configuration-source-v1\0");
    hash.update(config);
    if let Some(envelope) = optional_read(&dir.join("biometric.env"))? {
        hash.update(b"\0biometric.env\0");
        hash.update(envelope);
    }
    Ok(format!("{:x}", hash.finalize()))
}

/// Explicit selection may live on removable media, but must be owned by this user on Unix.
fn check_directory(path: &Path) -> Result<PathBuf> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(invalid("请选择真实配置目录，不接受目录链接"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != unsafe { libc::geteuid() } {
            return Err(invalid("旧配置目录不属于当前用户，请先核实目录所有者"));
        }
    }
    Ok(std::fs::canonicalize(path)?)
}

fn config_file(dir: &Path) -> Result<Option<PathBuf>> {
    for name in [CONFIG, "config.json.prev"] {
        let path = dir.join(name);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => return Ok(Some(path)),
            Ok(_) => return Err(invalid("配置路径不是普通文件或包含符号链接")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(None)
}

fn raw_config(dir: &Path) -> Result<Option<(Vec<u8>, Value)>> {
    let Some(path) = config_file(dir)? else {
        return Ok(None);
    };
    check_directory(dir)?;
    let bytes = checked_read(&path)?;
    let value: Value = serde_json::from_slice(&bytes)?;
    let parsed: AppConfig = serde_json::from_value(value.clone())?;
    if parsed.onboarding.version != 1 {
        return Err(invalid("配置版本较新，请用兼容版本打开，原文件已保留"));
    }
    Ok(Some((bytes, value)))
}

fn workspace(value: &Value) -> Option<WorkspaceReference> {
    let path = value.get("workspacePath")?.as_str()?.to_string();
    let workspace_id = checked_read(&Path::new(&path).join("vault.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<crate::vault::header::VaultHeader>(&b).ok())
        .map(|h| h.workspace_id);
    Some(WorkspaceReference { path, workspace_id })
}

fn workspace_read_state(path: &Path) -> (String, Option<String>) {
    let raw = match checked_read(&path.join("vault.json")) {
        Ok(raw) => Ok(raw),
        Err(AppError::Io(_)) if !path.join("vault.json").exists() => {
            checked_read(&path.join("vault.json.prev"))
        }
        Err(error) => Err(error),
    };
    match raw {
        Ok(bytes) => match serde_json::from_slice::<crate::vault::header::VaultHeader>(&bytes) {
            Ok(header)
                if header.version == crate::vault::header::VAULT_VERSION
                    && !header.workspace_id.is_empty() =>
            {
                ("readable".into(), None)
            }
            _ => (
                "corrupt".into(),
                Some("保险库头部损坏或版本不受支持，请保留目录并从备份恢复".into()),
            ),
        },
        Err(error) => {
            let missing = matches!(std::fs::metadata(path.join("vault.json")), Err(ref e) if e.kind() == std::io::ErrorKind::NotFound);
            (
                if missing {
                    "recoveryRequired"
                } else {
                    "accessBlocked"
                }
                .into(),
                Some(format!(
                    "保险库当前不可读取：{error}。请重试目录权限或重新定位原库；不会创建空库"
                )),
            )
        }
    }
}

fn candidate(path: &Path, source: &str) -> Option<Candidate> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        _ => (),
    }
    let mut item = Candidate {
        id: digest(path.to_string_lossy().as_bytes()),
        path: path.to_string_lossy().into_owned(),
        source: source.into(),
        revision: None,
        state: "accessBlocked".into(),
        problem: None,
        workspace_path: None,
        workspace_id: None,
        workspace_state: None,
        modified_at: None,
        bytes: 0,
    };
    match raw_config(path) {
        Ok(None) => return None,
        Ok(Some((bytes, value))) => {
            let reference = workspace(&value);
            item.revision = if source == "current" {
                Some(digest(&bytes))
            } else {
                match source_revision(path, &bytes) {
                    Ok(revision) => Some(revision),
                    Err(error) => {
                        item.problem = Some(error.to_string());
                        return Some(item);
                    }
                }
            };
            item.state = "readable".into();
            item.bytes = bytes.len() as u64;
            item.workspace_path = reference.as_ref().map(|v| v.path.clone());
            item.workspace_id = reference.and_then(|v| v.workspace_id);
            if let Some(path) = &item.workspace_path {
                let (state, problem) = workspace_read_state(Path::new(path));
                item.workspace_state = Some(state);
                if problem.is_some() {
                    item.problem = problem;
                }
            }
            item.modified_at = config_file(path)
                .ok()
                .flatten()
                .and_then(|p| std::fs::metadata(p).ok())
                .and_then(|m| m.modified().ok())
                .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs());
        }
        Err(e) => {
            item.state = if matches!(e, AppError::Serde(_)) {
                "corrupt"
            } else {
                "accessBlocked"
            }
            .into();
            item.problem = Some(e.to_string());
        }
    }
    Some(item)
}

fn default_paths(target: &Path) -> Vec<(PathBuf, &'static str)> {
    let mut result = vec![(target.to_owned(), "current")];
    if let Some(base) = target.parent() {
        result.push((base.join(crate::identity::LEGACY_APP_DIR), "legacyName"));
    }
    #[cfg(target_os = "macos")]
    for root in [
        std::env::var_os("TMPDIR").map(PathBuf::from),
        Some(std::env::temp_dir()),
    ]
    .into_iter()
    .flatten()
    {
        result.push((root.join(crate::identity::APP_DIR), "legacyTemporary"));
        result.push((
            root.join(crate::identity::LEGACY_APP_DIR),
            "legacyTemporary",
        ));
    }
    result
}

fn receipt(path: &Path, revision: &str) -> String {
    digest(format!("{}\0{revision}", path.to_string_lossy()).as_bytes())
}
fn candidate_receipt(item: &Candidate) -> String {
    let path = std::fs::canonicalize(&item.path).unwrap_or_else(|_| PathBuf::from(&item.path));
    receipt(&path, item.revision.as_deref().unwrap_or(&item.state))
}

fn inventory_at(target: &Path, paths: Vec<(PathBuf, &str)>) -> Inventory {
    let current = raw_config(target).ok().flatten().map(|(_, v)| v);
    let receipts: Vec<String> = current
        .as_ref()
        .and_then(|v| v.get("configurationMigrationReceipts"))
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let workspaces = current
        .as_ref()
        .and_then(|v| v.get("workspaceHistory"))
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let mut seen = BTreeSet::new();
    let candidates: Vec<_> = paths
        .into_iter()
        .filter_map(|(path, source)| {
            let key = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if !seen.insert(key.clone()) {
                return None;
            }
            let c = candidate(&path, source)?;
            if source != "current" && receipts.contains(&candidate_receipt(&c)) {
                return None;
            }
            Some(c)
        })
        .collect();
    let bad = candidates.iter().find(|c| c.state != "readable");
    let legacy = candidates.iter().any(|c| c.source != "current");
    let has_current = candidates.iter().any(|c| c.source == "current");
    let unavailable_workspace = candidates.iter().find(|c| {
        c.source == "current"
            && c.workspace_state
                .as_deref()
                .is_some_and(|state| state != "readable")
    });
    let transaction_result = transaction_list(target);
    let transaction_problem = transaction_result.as_ref().err().map(ToString::to_string);
    let transactions = transaction_result.unwrap_or_default();
    let interrupted = transactions
        .iter()
        .any(|t| matches!(t.phase.as_str(), "preparing" | "prepared"));
    let state = if bad.is_some() {
        bad.unwrap().state.as_str()
    } else if let Some(workspace) = unavailable_workspace {
        workspace
            .workspace_state
            .as_deref()
            .unwrap_or("recoveryRequired")
    } else if interrupted || transaction_problem.is_some() {
        "recoveryRequired"
    } else if legacy && has_current {
        "conflict"
    } else if legacy {
        "migrationNeeded"
    } else if has_current {
        "existing"
    } else {
        "newUser"
    }
    .to_string();
    Inventory {
        blocking: bad.is_some()
            || legacy
            || interrupted
            || transaction_problem.is_some()
            || unavailable_workspace.is_some(),
        state,
        target_path: Some(target.to_string_lossy().into_owned()),
        problem: bad
            .and_then(|b| b.problem.clone())
            .or(transaction_problem)
            .or_else(|| unavailable_workspace.and_then(|c| c.problem.clone())),
        candidates,
        transactions,
        workspaces,
    }
}

pub fn startup_problem() -> Option<String> {
    if let Err(e) = crate::identity::ensure_persistent_config_base() {
        return Some(e.to_string());
    }
    #[cfg(target_os = "macos")]
    {
        let target = crate::identity::app_config_dir();
        let status = inventory_at(&target, default_paths(&target));
        if status.blocking {
            return Some(
                "检测到待处理的旧配置或配置访问问题，请先完成配置恢复，原数据不会覆盖".into(),
            );
        }
    }
    None
}

fn inventory(extra_path: Option<&str>) -> Result<Inventory> {
    crate::identity::ensure_persistent_config_base()?;
    let target = crate::identity::app_config_dir();
    let mut paths = default_paths(&target);
    if let Some(path) = extra_path.filter(|p| !p.trim().is_empty()) {
        paths.push((check_directory(Path::new(path))?, "selected"));
    }
    Ok(inventory_at(&target, paths))
}

fn redacted(field: &str, value: Option<&Value>) -> String {
    if matches!(field, "networkProxy" | "cloudSync" | "updateSource") {
        return if value.is_some_and(|v| !v.is_null()) {
            "已设置（内容隐藏）"
        } else {
            "未设置"
        }
        .into();
    }
    match value {
        None | Some(Value::Null) => "未设置".into(),
        Some(Value::String(v)) => v.clone(),
        Some(v) => v.to_string(),
    }
}

fn preview_at(target: &Path, source: &Path) -> Result<Preview> {
    let source = check_directory(source)?;
    let (raw, value) = raw_config(&source)?.ok_or_else(|| invalid("未找到旧配置文件"))?;
    let current = raw_config(target)?;
    let fields = FIELDS
        .iter()
        .filter(|field| {
            current
                .as_ref()
                .is_some_and(|(_, c)| c.get(**field) != value.get(**field))
        })
        .map(|field| FieldConflict {
            field: (*field).into(),
            current: redacted(field, current.as_ref().and_then(|(_, c)| c.get(*field))),
            source: redacted(field, value.get(*field)),
            sensitive: matches!(*field, "networkProxy" | "cloudSync" | "updateSource"),
        })
        .collect();
    Ok(Preview {
        source_id: digest(source.to_string_lossy().as_bytes()),
        source_revision: source_revision(&source, &raw)?,
        target_revision: current.as_ref().map(|(r, _)| digest(r)),
        source_workspace: workspace(&value),
        current_workspace: current.as_ref().and_then(|(_, c)| workspace(c)),
        fields,
    })
}

fn private_dir(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => return Ok(()),
        Ok(_) => return Err(invalid("目标不是安全的普通目录")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}
fn private_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    #[cfg(windows)]
    {
        use crate::platform::PlatformOps;
        crate::platform::current().secure_key_file(path)?;
    }
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn require_space(available: u64, needed: u64) -> Result<()> {
    let required = needed.saturating_add(16 * 1024 * 1024);
    if available < required {
        return Err(invalid(format!(
            "磁盘空间不足：本次需要至少 {} MiB（含暂存、备份和余量），当前可用 {} MiB；原件保留",
            required.div_ceil(1024 * 1024),
            available / 1024 / 1024
        )));
    }
    Ok(())
}

fn check_space(path: &Path, needed: u64) -> Result<()> {
    let mut ancestor = path;
    loop {
        match std::fs::metadata(ancestor) {
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                ancestor = ancestor
                    .parent()
                    .ok_or_else(|| invalid("目的目录缺少可访问的父目录"))?
            }
            Err(error) => return Err(error.into()),
        }
    }
    #[cfg(windows)]
    let available = {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetDiskFreeSpaceExW(
                directory: *const u16,
                available: *mut u64,
                total: *mut u64,
                free: *mut u64,
            ) -> i32;
        }
        let name: Vec<u16> = ancestor
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut available = 0u64;
        if unsafe {
            GetDiskFreeSpaceExW(
                name.as_ptr(),
                &mut available,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        available
    };
    #[cfg(unix)]
    let available = {
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::CString::new(ancestor.as_os_str().as_bytes())
            .map_err(|_| invalid("目录包含非法字符"))?;
        let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        if unsafe { libc::statvfs(name.as_ptr(), stat.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let stat = unsafe { stat.assume_init() };
        (stat.f_bavail as u64).saturating_mul(if stat.f_frsize == 0 {
            stat.f_bsize as u64
        } else {
            stat.f_frsize as u64
        })
    };
    #[cfg(not(any(windows, unix)))]
    let available = return Err(AppError::Unsupported("本平台尚未支持迁移空间检查"));
    require_space(available, needed)
}
fn save_journal(dir: &Path, journal: &Journal) -> Result<()> {
    crate::vault::atomic_write(
        &dir.join("journal.json"),
        &serde_json::to_vec_pretty(journal)?,
    )?;
    sync_directory(dir)
}
fn sync_directory(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        std::fs::File::open(dir)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

fn publish_new_directory(from: &Path, to: &Path) -> Result<()> {
    match std::fs::symlink_metadata(to) {
        Ok(_) => return Err(invalid("目的目录已存在，不会覆盖")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    #[cfg(windows)]
    {
        std::fs::rename(from, to)?;
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::unix::ffi::OsStrExt;
        let old = std::ffi::CString::new(from.as_os_str().as_bytes())
            .map_err(|_| invalid("目录包含NUL"))?;
        let new = std::ffi::CString::new(to.as_os_str().as_bytes())
            .map_err(|_| invalid("目录包含NUL"))?;
        #[cfg(target_os = "macos")]
        let rc = unsafe {
            extern "C" {
                fn renamex_np(
                    old: *const std::os::raw::c_char,
                    new: *const std::os::raw::c_char,
                    flags: u32,
                ) -> i32;
            }
            renamex_np(old.as_ptr(), new.as_ptr(), 4)
        };
        #[cfg(target_os = "linux")]
        let rc = unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                old.as_ptr(),
                libc::AT_FDCWD,
                new.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        if rc != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = (from, to);
        return Err(AppError::Unsupported("独立工作空间恢复仅支持桌面端"));
    }
    if let Some(parent) = to.parent() {
        sync_directory(parent)?;
    }
    Ok(())
}
fn transactions_root(target: &Path) -> Result<PathBuf> {
    Ok(target
        .parent()
        .ok_or_else(|| invalid("配置目录缺少父目录"))?
        .join(JOURNAL_DIR))
}
fn transaction_list(target: &Path) -> Result<Vec<TransactionSummary>> {
    let root = transactions_root(target)?;
    let entries = match std::fs::read_dir(root) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut items = Vec::new();
    for entry in entries.take(100) {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        if std::fs::read_dir(entry.path())?.next().is_none() {
            continue;
        }
        let raw = checked_read(&entry.path().join("journal.json"))?;
        let journal = serde_json::from_slice::<Journal>(&raw)
            .map_err(|_| invalid("迁移记录损坏，请保留记录并从原配置或保险库恢复"))?;
        items.push(TransactionSummary {
            can_rollback: matches!(journal.phase.as_str(), "preparing" | "prepared")
                || (journal.before_revision.is_some() && journal.phase == "committed"),
            id: journal.id,
            phase: journal.phase,
            created_at: journal.created_at,
        });
    }
    items.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(items)
}

#[cfg(test)]
fn apply_at(target: &Path, request: &ApplyRequest) -> Result<String> {
    apply_checked(target, request, &|| Ok(()))
}
fn apply_checked(
    target: &Path,
    request: &ApplyRequest,
    check: &dyn Fn() -> Result<()>,
) -> Result<String> {
    check()?;
    let source = check_directory(Path::new(&request.source_path))?;
    if std::fs::canonicalize(target).ok().as_ref() == Some(&source) {
        return Err(invalid("请选择旧配置来源，当前配置无需迁移"));
    }
    let preview = preview_at(target, &source)?;
    if preview.source_revision != request.source_revision
        || preview.target_revision != request.target_revision
    {
        return Err(invalid(
            "新旧配置已变化，请刷新差异后重新选择；本次没有写入",
        ));
    }
    for field in &preview.fields {
        if !matches!(
            request.choices.get(&field.field).map(String::as_str),
            Some("source" | "current")
        ) {
            return Err(invalid(format!(
                "请选择字段「{}」使用新值还是旧值",
                field.field
            )));
        }
    }
    if request
        .choices
        .keys()
        .any(|key| !FIELDS.contains(&key.as_str()))
    {
        return Err(invalid("不允许合并凭据或未知配置字段"));
    }
    let (source_raw, source_value) = raw_config(&source)?.ok_or_else(|| invalid("来源已消失"))?;
    let current = raw_config(target)?;
    let mut merged = current
        .as_ref()
        .map(|(_, c)| c.clone())
        .unwrap_or_else(|| source_value.clone());
    for (field, choice) in &request.choices {
        if choice == "source" {
            if let Some(value) = source_value.get(field) {
                merged[field] = value.clone();
            } else {
                merged.as_object_mut().unwrap().remove(field);
            }
        }
    }
    let mut references: Vec<WorkspaceReference> = merged
        .get("workspaceHistory")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    for reference in [
        workspace(&source_value),
        current.as_ref().and_then(|(_, v)| workspace(v)),
    ]
    .into_iter()
    .flatten()
    {
        if !references.iter().any(|r| r.path == reference.path) {
            references.push(reference);
        }
    }
    merged["workspaceHistory"] = serde_json::to_value(references)?;
    let mut receipts: Vec<String> = merged
        .get("configurationMigrationReceipts")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    receipts.push(receipt(&source, &request.source_revision));
    receipts.sort();
    receipts.dedup();
    merged["configurationMigrationReceipts"] = serde_json::to_value(receipts)?;
    merged["graceDays"] = json!(0);
    // A copied envelope is retained as an encrypted recovery artifact, never silently activated.
    if current.is_none()
        || current.as_ref().and_then(|(_, v)| v.get("workspacePath")) != merged.get("workspacePath")
    {
        merged["biometricUnlockEnabled"] = json!(false);
        merged["biometricRevealEnabled"] = json!(false);
        merged["biometricRevealSecret"] = json!(false);
        merged["initialCloudSyncDone"] = json!(false);
        merged["autoSyncMinutes"] = json!(0);
    }
    if merged
        .get("machineId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .is_empty()
    {
        merged["machineId"] = json!(uuid::Uuid::new_v4().to_string());
    }
    let _: AppConfig = serde_json::from_value(merged.clone())?;
    let output = serde_json::to_vec_pretty(&merged)?;
    check_space(
        target,
        (source_raw.len()
            + current.as_ref().map(|(r, _)| r.len()).unwrap_or_default()
            + output.len() * 2) as u64,
    )?;
    let id = uuid::Uuid::new_v4().to_string();
    let transaction_root = transactions_root(target)?;
    private_dir(&transaction_root)?;
    let dir = transaction_root.join(&id);
    private_dir(&dir)?;
    let biometric = optional_read(&source.join("biometric.env"))?;
    let selected_workspace = workspace(&merged).and_then(|w| w.workspace_id);
    let safe_biometric = biometric.as_ref().filter(|raw| {
        serde_json::from_slice::<crate::biometric::store::BiometricEnvFile>(raw)
            .ok()
            .is_some_and(|binding| {
                binding.version == crate::biometric::store::VERSION
                    && Some(binding.workspace_id) == selected_workspace
                    && binding.platform == "macos"
                    && binding.key_ref.starts_with("gam-vault-acl-v2-")
            })
    });
    let mut journal = Journal {
        version: 1,
        id: id.clone(),
        phase: "preparing".into(),
        source_path: source.to_string_lossy().into_owned(),
        source_revision: request.source_revision.clone(),
        before_revision: request.target_revision.clone(),
        after_revision: digest(&output),
        created_at: now(),
        biometric_revision: safe_biometric.map(|raw| digest(raw)),
    };
    save_journal(&dir, &journal)?;
    private_write(&dir.join("source-config.json"), &source_raw)?;
    if let Some((raw, _)) = &current {
        private_write(&dir.join("before-config.json"), raw)?;
    }
    if let Some(raw) = &biometric {
        private_write(&dir.join("source-biometric.env"), raw)?;
    }
    private_write(&dir.join("prepared-config.json"), &output)?;
    if checked_read(&dir.join("prepared-config.json"))? != output {
        return Err(invalid("暂存配置完整性校验失败，原件保留"));
    }
    journal.phase = "prepared".into();
    save_journal(&dir, &journal)?;
    finish_prepared_checked(target, &dir, &mut journal, check)?;
    Ok(id)
}

#[cfg(test)]
fn finish_prepared(target: &Path, dir: &Path, journal: &mut Journal) -> Result<()> {
    finish_prepared_checked(target, dir, journal, &|| Ok(()))
}
fn finish_prepared_checked(
    target: &Path,
    dir: &Path,
    journal: &mut Journal,
    check: &dyn Fn() -> Result<()>,
) -> Result<()> {
    check()?;
    let current = raw_config(target)?.map(|(r, _)| digest(&r));
    if current.as_deref() == Some(&journal.after_revision) {
        install_biometric_reference(target, dir, journal)?;
        journal.phase = "committed".into();
        return save_journal(dir, journal);
    }
    if current != journal.before_revision {
        return Err(invalid(
            "目标配置已变化，暂存保留，请重新预览；不会覆盖当前配置",
        ));
    }
    let source = raw_config(Path::new(&journal.source_path))?
        .ok_or_else(|| invalid("旧配置来源已消失，不能继续提交"))?;
    if source_revision(Path::new(&journal.source_path), &source.0)? != journal.source_revision {
        return Err(invalid("旧配置已变化，暂存保留，请重新预览"));
    }
    let output = checked_read(&dir.join("prepared-config.json"))?;
    if digest(&output) != journal.after_revision {
        return Err(invalid("迁移暂存完整性验证失败"));
    }
    private_dir(target)?;
    check()?;
    crate::vault::atomic_write(&target.join(CONFIG), &output)?;
    sync_directory(target)?;
    if digest(&checked_read(&target.join(CONFIG))?) != journal.after_revision {
        return Err(invalid("提交后完整性验证失败；原件及备份保留"));
    }
    install_biometric_reference(target, dir, journal)?;
    journal.phase = "committed".into();
    save_journal(dir, journal)
}

fn install_biometric_reference(target: &Path, dir: &Path, journal: &Journal) -> Result<()> {
    if let Some(expected) = &journal.biometric_revision {
        let raw = checked_read(&dir.join("source-biometric.env"))?;
        if digest(&raw) != *expected {
            return Err(invalid("生物识别加密引用备份校验失败"));
        }
        // Never replace an existing binding, never enable a binding merely because bytes copied.
        match std::fs::symlink_metadata(target.join("biometric.env")) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                private_write(&target.join("biometric.env"), &raw)?
            }
            Err(e) => return Err(e.into()),
            Ok(_) => (),
        }
    }
    Ok(())
}

fn journal_for(target: &Path, id: &str) -> Result<(PathBuf, Journal)> {
    uuid::Uuid::parse_str(id).map_err(|_| invalid("迁移记录编号无效"))?;
    let dir = transactions_root(target)?.join(id);
    check_directory(&dir)?;
    let journal: Journal = serde_json::from_slice(&checked_read(&dir.join("journal.json"))?)?;
    if journal.id != id || journal.version != 1 {
        return Err(invalid("不支持的迁移记录"));
    }
    Ok((dir, journal))
}

struct StatePause<'a> {
    state: &'a AppState,
    epoch: u64,
    generation: u64,
}
impl<'a> StatePause<'a> {
    fn acquire(state: &'a AppState) -> Result<Self> {
        if crate::autolock::security_gate_closed() {
            return Err(AppError::Locked);
        }
        state
            .reset_busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| AppError::Busy)?;
        crate::commands::vault::lock_in_memory(state);
        if state.auto_sync_busy.load(Ordering::SeqCst)
            || state.bootstrap_busy.load(Ordering::SeqCst)
        {
            state.reset_busy.store(false, Ordering::SeqCst);
            return Err(AppError::Busy);
        }
        let paused = Self {
            state,
            epoch: state.session_epoch.load(Ordering::SeqCst),
            generation: crate::autolock::security_gate_state().generation,
        };
        paused.verify()?;
        Ok(paused)
    }
    fn verify(&self) -> Result<()> {
        if crate::autolock::security_gate_closed()
            || crate::autolock::security_gate_state().generation != self.generation
            || self.state.session_epoch.load(Ordering::SeqCst) != self.epoch
        {
            return Err(AppError::Locked);
        }
        Ok(())
    }
    fn reload(&self) -> Result<()> {
        self.verify()?;
        *recover_lock(&self.state.vault) = None;
        *recover_lock(&self.state.config) = AppConfig::load();
        self.state.session_epoch.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}
impl Drop for StatePause<'_> {
    fn drop(&mut self) {
        self.state.reset_busy.store(false, Ordering::SeqCst);
    }
}

fn authenticate_workspace(
    state: &AppState,
    root: &Path,
    credential: &str,
    recovery: bool,
) -> Result<crate::vault::Vault> {
    if recover_lock(&state.unlock_guard).remaining_ms() > 0 {
        return Err(AppError::RateLimited);
    }
    let mut vault = crate::vault::Vault::load(root)?;
    let result = if recovery {
        vault.unlock_with_recovery(credential)
    } else {
        vault.unlock_with_password(credential)
    };
    if let Err(error) = result {
        recover_lock(&state.unlock_guard).record_failure();
        return Err(error);
    }
    recover_lock(&state.unlock_guard).reset();
    Ok(vault)
}

#[tauri::command(async)]
pub fn configuration_migration_inventory(extra_path: Option<String>) -> Result<Inventory> {
    inventory(extra_path.as_deref())
}
#[tauri::command(async)]
pub fn configuration_migration_preview(source_path: String) -> Result<Preview> {
    crate::identity::ensure_persistent_config_base()?;
    preview_at(&crate::identity::app_config_dir(), Path::new(&source_path))
}
#[tauri::command(async)]
pub fn configuration_migration_apply(
    state: State<'_, AppState>,
    request: ApplyRequest,
) -> Result<Inventory> {
    let _guard = MIGRATION_LOCK.lock().map_err(|_| AppError::Busy)?;
    let paused = StatePause::acquire(&state)?;
    crate::identity::ensure_persistent_config_base()?;
    apply_checked(&crate::identity::app_config_dir(), &request, &|| {
        paused.verify()
    })?;
    paused.reload()?;
    inventory(None)
}
#[tauri::command(async)]
pub fn configuration_migration_resume(
    state: State<'_, AppState>,
    transaction_id: String,
) -> Result<Inventory> {
    let _guard = MIGRATION_LOCK.lock().map_err(|_| AppError::Busy)?;
    let paused = StatePause::acquire(&state)?;
    let target = crate::identity::app_config_dir();
    let (dir, mut journal) = journal_for(&target, &transaction_id)?;
    if journal.phase == "prepared" {
        finish_prepared_checked(&target, &dir, &mut journal, &|| paused.verify())?;
    }
    paused.reload()?;
    inventory(None)
}
#[tauri::command(async)]
pub fn configuration_migration_rollback(
    state: State<'_, AppState>,
    transaction_id: String,
) -> Result<Inventory> {
    let _guard = MIGRATION_LOCK.lock().map_err(|_| AppError::Busy)?;
    let paused = StatePause::acquire(&state)?;
    let target = crate::identity::app_config_dir();
    rollback_checked(&target, &transaction_id, &|| paused.verify())?;
    paused.reload()?;
    inventory(None)
}

fn rollback_checked(
    target: &Path,
    transaction_id: &str,
    check: &dyn Fn() -> Result<()>,
) -> Result<()> {
    check()?;
    let (dir, mut journal) = journal_for(&target, &transaction_id)?;
    let actual = raw_config(target)?.map(|(raw, _)| digest(&raw));
    // Atomic config replacement is the commit point, even when the journal write was interrupted.
    if matches!(journal.phase.as_str(), "preparing" | "prepared")
        && actual.as_deref() == Some(&journal.after_revision)
    {
        journal.phase = "committed".into();
    }
    if matches!(journal.phase.as_str(), "preparing" | "prepared") {
        journal.phase = "abandoned".into();
        save_journal(&dir, &journal)?;
    } else if journal.phase == "committed" {
        if journal.before_revision.is_none() {
            return Err(invalid("本次迁移前没有当前配置，已提交的配置和副本会保留。请重新定位要使用的原工作空间；不会假装撤销或删除保险库"));
        }
        let before = checked_read(&dir.join("before-config.json"))?;
        if Some(digest(&before)) != journal.before_revision {
            return Err(invalid("迁移前配置备份损坏，不能回滚"));
        }
        let current = raw_config(&target)?.ok_or_else(|| invalid("当前配置已消失"))?;
        // Config changes since migration must not be silently overwritten.
        if digest(&current.0) != journal.after_revision {
            return Err(invalid(
                "迁移后配置已修改，请选择原工作空间恢复；不会覆盖新配置或保险库",
            ));
        }
        private_write(
            &dir.join(format!("rollback-current-{}.json", uuid::Uuid::new_v4())),
            &current.0,
        )?;
        check()?;
        crate::vault::atomic_write(&target.join(CONFIG), &before)?;
        journal.phase = "rolledBack".into();
        save_journal(&dir, &journal)?;
    }
    Ok(())
}

#[tauri::command(async)]
pub fn configuration_relocate_workspace(
    state: State<'_, AppState>,
    path: String,
    credential: String,
    use_recovery_key: bool,
    risk_acknowledgement: Option<String>,
) -> Result<Inventory> {
    let _guard = MIGRATION_LOCK.lock().map_err(|_| AppError::Busy)?;
    crate::identity::ensure_persistent_config_base()?;
    let check = crate::workspace_path::inspect(&path);
    if let Some(error) = check.error {
        return Err(invalid(error));
    }
    if check
        .risk_id
        .as_deref()
        .is_some_and(|risk| Some(risk) != risk_acknowledgement.as_deref())
    {
        return Err(invalid("请先确认当前云盘目录风险"));
    }
    let credential = zeroize::Zeroizing::new(credential);
    let paused = StatePause::acquire(&state)?;
    let root = check_directory(Path::new(&path))?;
    let mut vault = authenticate_workspace(&state, &root, &credential, use_recovery_key)?;
    // Authentication establishes that the chosen workspace belongs to these credentials.
    let id = vault.workspace_id().to_string();
    vault.lock();
    let target = crate::identity::app_config_dir();
    let (old, corrupt_backup) = match raw_config(&target) {
        Ok(old) => (old, None),
        Err(AppError::Serde(_)) => {
            let original =
                config_file(&target)?.ok_or_else(|| invalid("损坏配置已消失，请重新检查"))?;
            (None, Some(checked_read(&original)?))
        }
        Err(error) => return Err(error),
    };
    let mut value = old
        .as_ref()
        .map(|(_, v)| v.clone())
        .unwrap_or(serde_json::to_value(AppConfig::default())?);
    value["workspacePath"] = json!(root.to_string_lossy());
    value["biometricUnlockEnabled"] = json!(false);
    value["biometricRevealEnabled"] = json!(false);
    value["biometricRevealSecret"] = json!(false);
    value["graceDays"] = json!(0);
    value["autoSyncMinutes"] = json!(0);
    value["cloudSync"] = Value::Null;
    value["machineId"] = json!(value
        .get("machineId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()));
    let mut refs: Vec<WorkspaceReference> = value
        .get("workspaceHistory")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    if !refs.iter().any(|r| r.path == root.to_string_lossy()) {
        refs.push(WorkspaceReference {
            path: root.to_string_lossy().into_owned(),
            workspace_id: Some(id),
        });
    }
    value["workspaceHistory"] = serde_json::to_value(refs)?;
    // Re-location is explicit; acknowledge old readable sources while preserving originals.
    let status = inventory(None)?;
    value["configurationMigrationReceipts"] = json!(status
        .candidates
        .iter()
        .filter(|c| c.source != "current")
        .map(candidate_receipt)
        .collect::<Vec<_>>());
    private_dir(&target)?;
    if let Some(raw) = old.map(|(raw, _)| raw).or(corrupt_backup) {
        let root = transactions_root(&target)?;
        private_dir(&root)?;
        private_write(
            &root.join(format!("relocate-before-{}.json", uuid::Uuid::new_v4())),
            &raw,
        )?;
    }
    paused.verify()?;
    crate::vault::atomic_write(&target.join(CONFIG), &serde_json::to_vec_pretty(&value)?)?;
    paused.reload()?;
    inventory(None)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct CopyFile {
    path: String,
    bytes: u64,
    hash: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CopyJournal {
    version: u32,
    source: String,
    destination: String,
    files: Vec<CopyFile>,
    phase: String,
}

fn file_hash(path: &Path) -> Result<(u64, String)> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(invalid("保险库副本包含链接或特殊文件，已停止复制"));
    }
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut count = 0u64;
    let mut chunk = [0u8; 65536];
    loop {
        let read = file.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        hash.update(&chunk[..read]);
        count += read as u64;
    }
    if count != meta.len() {
        return Err(invalid("复制期间文件大小变化，请停止其它写入后重试"));
    }
    Ok((count, format!("{:x}", hash.finalize())))
}
fn collect_workspace_files(root: &Path) -> Result<Vec<CopyFile>> {
    fn walk(root: &Path, path: &Path, items: &mut Vec<CopyFile>, depth: usize) -> Result<()> {
        if depth > 32 || items.len() > 100_000 {
            return Err(invalid("保险库目录过大或层级过深，请先检查目录范围"));
        }
        let meta = std::fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() {
            return Err(invalid("保险库目录包含符号链接，不能安全复制"));
        }
        if meta.is_dir() {
            for entry in std::fs::read_dir(path)? {
                walk(root, &entry?.path(), items, depth + 1)?;
            }
        } else {
            let rel = path
                .strip_prefix(root)
                .map_err(|_| invalid("复制路径越界"))?;
            let (bytes, hash) = file_hash(path)?;
            items.push(CopyFile {
                path: rel.to_string_lossy().into_owned(),
                bytes,
                hash,
            });
        }
        Ok(())
    }
    let mut files = Vec::new();
    // Authoritative encrypted data only. Deployment keys, sockets, processes and repositories are reconstructed separately.
    for name in [
        "vault.json",
        "data",
        "keys",
        "blobs",
        "backups",
        "sync",
        "icons",
    ] {
        let path = root.join(name);
        match std::fs::symlink_metadata(&path) {
            Ok(_) => walk(root, &path, &mut files, 0)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && name != "vault.json" => (),
            Err(e) => return Err(e.into()),
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}
#[cfg(test)]
fn copy_workspace_at(source: &Path, destination: &Path) -> Result<()> {
    copy_workspace_checked(source, destination, &|| Ok(()))
}
fn copy_workspace_checked(
    source: &Path,
    destination: &Path,
    check: &dyn Fn() -> Result<()>,
) -> Result<()> {
    check()?;
    let files = collect_workspace_files(source)?;
    check_space(destination, files.iter().map(|file| file.bytes).sum())?;
    let parent = destination
        .parent()
        .ok_or_else(|| invalid("目的目录缺少父目录"))?;
    if destination.starts_with(source) || source.starts_with(destination) {
        return Err(invalid("原保险库与目标目录不能相互包含"));
    }
    private_dir(parent)?;
    let key = digest(format!("{}\0{}", source.display(), destination.display()).as_bytes());
    let transaction = parent.join(format!(".keymaster-copy-{}", &key[..20]));
    private_dir(&transaction)?;
    let record = transaction.join("copy-journal.json");
    let mut journal = match std::fs::read(&record) {
        Ok(raw) => {
            let previous: CopyJournal = serde_json::from_slice(&raw)?;
            if previous.version != 1
                || previous.source != source.to_string_lossy()
                || previous.destination != destination.to_string_lossy()
                || previous.files != files
            {
                return Err(invalid(
                    "原保险库在上次复制后已变化，请选择新的目的目录；旧暂存和原件保留",
                ));
            }
            previous
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => CopyJournal {
            version: 1,
            source: source.to_string_lossy().into_owned(),
            destination: destination.to_string_lossy().into_owned(),
            files: files.clone(),
            phase: "prepared".into(),
        },
        Err(e) => return Err(e.into()),
    };
    if destination.exists() {
        if record.is_file()
            && !transaction.join("staging").exists()
            && collect_workspace_files(destination)? == files
        {
            journal.phase = "committed".into();
            crate::vault::atomic_write(&record, &serde_json::to_vec_pretty(&journal)?)?;
            return Ok(());
        }
        return Err(invalid(
            "目的目录已存在，不会覆盖。请选择新目录或检查上次复制结果",
        ));
    }
    crate::vault::atomic_write(&record, &serde_json::to_vec_pretty(&journal)?)?;
    let staging = transaction.join("staging");
    private_dir(&staging)?;
    for entry in &files {
        check()?;
        let to = staging.join(&entry.path);
        if let Some(parent) = to.parent() {
            private_dir(parent)?;
        }
        match std::fs::symlink_metadata(&to) {
            Ok(meta) => {
                if !meta.is_file() || meta.file_type().is_symlink() {
                    return Err(invalid("复制暂存包含不安全路径"));
                }
                if file_hash(&to)? == (entry.bytes, entry.hash.clone()) {
                    continue;
                }
                // Only this journal-owned incomplete staged file is replaced; never a source or destination.
                std::fs::remove_file(&to)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        let mut input = std::fs::File::open(source.join(&entry.path))?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut output = options.open(&to)?;
        #[cfg(windows)]
        {
            use crate::platform::PlatformOps;
            crate::platform::current().secure_key_file(&to)?;
        }
        std::io::copy(&mut input, &mut output)?;
        output.sync_all()?;
        if file_hash(&to)? != (entry.bytes, entry.hash.clone()) {
            return Err(invalid("复制内容完整性校验失败，原件保留，可重试"));
        }
    }
    if collect_workspace_files(source)? != files || collect_workspace_files(&staging)? != files {
        return Err(invalid("原数据或暂存在复制期间变化，未切换工作空间"));
    }
    check()?;
    publish_new_directory(&staging, destination)?;
    sync_directory(parent)?;
    journal.phase = "committed".into();
    crate::vault::atomic_write(&record, &serde_json::to_vec_pretty(&journal)?)?;
    Ok(())
}

#[tauri::command(async)]
pub fn configuration_copy_workspace(
    state: State<'_, AppState>,
    source_path: String,
    destination_path: String,
    credential: String,
    use_recovery_key: bool,
    risk_acknowledgement: Option<String>,
) -> Result<()> {
    let _guard = MIGRATION_LOCK.lock().map_err(|_| AppError::Busy)?;
    crate::identity::ensure_persistent_config_base()?;
    crate::workspace_path::authorize_new(&destination_path, risk_acknowledgement.as_deref())?;
    let source = check_directory(Path::new(&source_path))?;
    let destination = crate::workspace_path::normalize_destination(Path::new(&destination_path))?;
    let paused = StatePause::acquire(&state)?;
    let credential = zeroize::Zeroizing::new(credential);
    let mut vault = authenticate_workspace(&state, &source, &credential, use_recovery_key)?;
    crate::store::load_data_uncached(&vault)?;
    let result = crate::store::with_exclusive_workspace(&source, || {
        copy_workspace_checked(&source, &destination, &|| paused.verify())
    });
    vault.lock();
    result
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoredBackup {
    pub path: String,
    pub workspace_id: String,
    /// The newly created vault's recovery key, shown once for explicit acknowledgement.
    pub recovery_key: String,
    pub summary: crate::sync::backup::BackupSummary,
}

#[cfg(test)]
fn restore_backup_at(
    source: &Path,
    destination: &Path,
    backup_password: &str,
    new_password: &str,
    kdf: crate::vault::header::KdfParams,
) -> Result<RestoredBackup> {
    restore_backup_checked(
        source,
        destination,
        backup_password,
        new_password,
        kdf,
        &|| Ok(()),
    )
}
fn restore_backup_checked(
    source: &Path,
    destination: &Path,
    backup_password: &str,
    new_password: &str,
    kdf: crate::vault::header::KdfParams,
    check: &dyn Fn() -> Result<()>,
) -> Result<RestoredBackup> {
    check()?;
    if destination.exists() {
        return Err(invalid("恢复目的目录必须是新目录，不会覆盖已有文件"));
    }
    let before = file_hash(source)?;
    check_space(destination, before.0.saturating_mul(4))?;
    // Decrypt and validate before creating a destination; wrong password cannot leave an empty vault.
    let inspected = crate::sync::backup::inspect_backup(source, backup_password)?;
    let expected_summary = crate::sync::backup::summarize(&inspected);
    if !expected_summary.complete {
        return Err(invalid("备份不完整，请选择完整加密备份"));
    }
    drop(inspected);
    let parent = destination
        .parent()
        .ok_or_else(|| invalid("恢复目的目录缺少父目录"))?;
    private_dir(parent)?;
    let journal_dir = parent.join(format!(
        ".km-r-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    ));
    private_dir(&journal_dir)?;
    let staging = journal_dir.join("v");
    crate::vault::atomic_write(
        &journal_dir.join("restore.json"),
        &serde_json::to_vec(
            &json!({"version":1,"source":source.to_string_lossy(),"sourceHash":before.1,"destination":destination.to_string_lossy(),"phase":"preparing"}),
        )?,
    )?;
    let (mut vault, recovery_key) = crate::vault::Vault::init(&staging, new_password, kdf)?;
    let recovery_key = zeroize::Zeroizing::new(recovery_key);
    let summary = crate::sync::backup::import_backup(&vault, source, backup_password, false)?;
    if file_hash(source)? != before {
        return Err(invalid("备份文件在恢复过程中变化；原件和加密暂存保留"));
    }
    // Verify every imported container before publishing a folder.
    crate::store::load_data_uncached(&vault)?;
    crate::store::load_secrets(&vault)?;
    crate::store::load_accounts(&vault)?;
    crate::store::load_totp(&vault)?;
    crate::store::load_files(&vault)?;
    crate::store::load_notes(&vault)?;
    crate::store::load_locker(&vault)?;
    let workspace_id = vault.workspace_id().to_string();
    vault.lock();
    let hashes = collect_workspace_files(&staging)?;
    if destination.exists() {
        return Err(invalid("恢复目的目录已被其它操作创建，原件和加密暂存保留"));
    }
    check()?;
    publish_new_directory(&staging, destination)?;
    sync_directory(parent)?;
    if collect_workspace_files(destination)? != hashes {
        return Err(invalid("恢复目录完整性检查失败，请保留原备份后重新恢复"));
    }
    crate::vault::atomic_write(
        &journal_dir.join("restore.json"),
        &serde_json::to_vec(
            &json!({"version":1,"source":source.to_string_lossy(),"sourceHash":before.1,"destination":destination.to_string_lossy(),"phase":"committed"}),
        )?,
    )?;
    Ok(RestoredBackup {
        path: destination.to_string_lossy().into_owned(),
        workspace_id,
        recovery_key: recovery_key.to_string(),
        summary,
    })
}

#[tauri::command(async)]
pub fn configuration_restore_backup(
    state: State<'_, AppState>,
    backup_path: String,
    destination_path: String,
    backup_password: String,
    new_password: String,
    risk_acknowledgement: Option<String>,
) -> Result<RestoredBackup> {
    let _guard = MIGRATION_LOCK.lock().map_err(|_| AppError::Busy)?;
    crate::identity::ensure_persistent_config_base()?;
    crate::commands::vault::validate_new_access_password(&new_password)?;
    crate::workspace_path::authorize_new(&destination_path, risk_acknowledgement.as_deref())?;
    let source = std::fs::canonicalize(&backup_path)?;
    let destination = crate::workspace_path::normalize_destination(Path::new(&destination_path))?;
    let paused = StatePause::acquire(&state)?;
    if recover_lock(&state.unlock_guard).remaining_ms() > 0 {
        return Err(AppError::RateLimited);
    }
    let backup_password = zeroize::Zeroizing::new(backup_password);
    let new_password = zeroize::Zeroizing::new(new_password);
    let result = restore_backup_checked(
        &source,
        &destination,
        &backup_password,
        &new_password,
        crate::vault::kdf::calibrate(crate::vault::kdf::DEFAULT_TARGET_MS),
        &|| paused.verify(),
    );
    if result.is_err() {
        recover_lock(&state.unlock_guard).record_failure();
    } else {
        recover_lock(&state.unlock_guard).reset();
    }
    // A new recovery code must be saved and re-entered before the separate relocate command adopts it.
    let mut restored = result?;
    if let Err(error) = paused.verify() {
        use zeroize::Zeroize;
        restored.recovery_key.zeroize();
        return Err(error);
    }
    Ok(restored)
}

#[cfg(test)]
mod tests;
