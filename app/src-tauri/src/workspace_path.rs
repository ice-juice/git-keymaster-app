//! 工作空间目录规则：非法字符拒绝；空格 / 非 ASCII / 同步盘只警告。

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PathCheck {
    /// 可继续，但建议改路径。
    pub warning: Option<String>,
    /// 不可继续。
    pub error: Option<String>,
    /// Bind acknowledgement to the canonical destination and the detected risk.
    pub risk_id: Option<String>,
    pub normalized_path: Option<String>,
}

const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

const SYNC_HITS: &[(&str, &str)] = &[
    ("onedrive", "OneDrive"),
    ("dropbox", "Dropbox"),
    ("google drive", "Google Drive"),
    ("googledrive", "Google Drive"),
    ("icloud", "iCloud"),
    ("com~apple~clouddocs", "iCloud Drive"),
    ("坚果云", "坚果云"),
    ("nutstore", "坚果云"),
    ("百度网盘", "百度网盘"),
    ("baidunetdisk", "百度网盘"),
];

pub fn inspect(path: &str) -> PathCheck {
    let trimmed = if cfg!(windows) { path.trim() } else { path };
    if trimmed.trim().is_empty() {
        return PathCheck {
            warning: None,
            error: Some("请选择或填写工作空间目录".into()),
            risk_id: None,
            normalized_path: None,
        };
    }
    if let Some(error) = illegal_reason(trimmed) {
        return PathCheck {
            warning: None,
            error: Some(error),
            risk_id: None,
            normalized_path: None,
        };
    }
    let mut warnings = Vec::new();
    let normalized = normalize_destination(Path::new(trimmed));
    let normalized_text = normalized
        .as_ref()
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    let detected = normalized_text.as_deref().unwrap_or(trimmed);
    let cloud_warning = sync_drive_warning(detected).or_else(|| sync_drive_warning(trimmed));
    let risk_id = cloud_warning.as_ref().map(|_| risk_fingerprint(detected));
    if let Some(w) = cloud_warning {
        warnings.push(w);
    }
    if let Some(w) = awkward_path_warning(trimmed) {
        warnings.push(w);
    }
    PathCheck {
        warning: if warnings.is_empty() {
            None
        } else {
            Some(warnings.join(" "))
        },
        error: normalized
            .err()
            .map(|e| format!("无法检查目录权限或位置：{e}")),
        risk_id,
        normalized_path: normalized_text,
    }
}

pub fn reject_if_invalid(path: &str) -> crate::error::Result<()> {
    if let Some(error) = inspect(path).error {
        return Err(crate::error::AppError::Invalid(error));
    }
    Ok(())
}

fn risk_fingerprint(path: &str) -> String {
    format!(
        "{:x}",
        Sha256::digest(format!("cloud-workspace-v1\0{path}").as_bytes())
    )
}

/// Resolve the existing ancestor without mistaking permission failure for a missing path.
pub fn normalize_destination(path: &Path) -> std::io::Result<PathBuf> {
    if !path.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "请选择绝对路径",
        ));
    }
    let mut tail = Vec::new();
    let mut ancestor = path;
    loop {
        match std::fs::metadata(ancestor) {
            Ok(meta) => {
                if !meta.is_dir() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::NotADirectory,
                        "目标路径或父路径是普通文件，请选择目录；原文件已保留",
                    ));
                }
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // metadata follows symlinks. A dangling link is an existing
                // object, not permission to reinterpret its target as a new folder.
                match std::fs::symlink_metadata(ancestor) {
                    Ok(_) => return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "目录链接的目标不存在或不可访问，请修复链接或选择真实目录；原链接已保留",
                    )),
                    Err(link_error) if link_error.kind() == std::io::ErrorKind::NotFound => (),
                    Err(link_error) => return Err(link_error),
                }
                let name = ancestor.file_name().ok_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::InvalidInput, "目录没有可访问的父目录")
                })?;
                tail.push(name.to_os_string());
                ancestor = ancestor.parent().ok_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::NotFound, "父目录不存在")
                })?;
            }
            Err(e) => return Err(e),
        }
    }
    let mut resolved = std::fs::canonicalize(ancestor)?;
    for name in tail.into_iter().rev() {
        resolved.push(name);
    }
    if resolved
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "目录不能包含未解析的上级路径",
        ));
    }
    Ok(resolved)
}

pub fn is_temporary(path: &Path) -> bool {
    let Ok(resolved) = normalize_destination(path) else {
        return false;
    };
    let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
    if resolved.starts_with(&temp) {
        return true;
    }
    #[cfg(target_os = "macos")]
    if resolved.starts_with("/private/var/folders")
        || resolved.starts_with("/private/tmp")
        || resolved.starts_with("/tmp")
    {
        return true;
    }
    false
}

/// Only new destinations are blocked. Existing cloud workspaces remain recoverable.
pub fn authorize_new(path: &str, acknowledged_risk: Option<&str>) -> crate::error::Result<()> {
    use crate::error::AppError;
    let check = inspect(path);
    if let Some(error) = check.error {
        return Err(AppError::Invalid(error));
    }
    if is_temporary(Path::new(path)) {
        return Err(AppError::Invalid(
            "临时目录可能被系统清理，请选择本地持久目录；已有保险库可通过恢复入口迁出".into(),
        ));
    }
    if check
        .risk_id
        .as_deref()
        .is_some_and(|risk| Some(risk) != acknowledged_risk)
    {
        return Err(AppError::Invalid(
            "请确认当前云盘目录的风险后继续；目录变化后需要重新确认".into(),
        ));
    }
    let normalized = normalize_destination(Path::new(path))?;
    if check.normalized_path.as_deref() != Some(normalized.to_string_lossy().as_ref()) {
        return Err(AppError::Invalid(
            "目标目录位置已变化，请重新检查并确认云盘风险".into(),
        ));
    }
    let mut parent = normalized.as_path();
    while !parent.exists() {
        parent = parent
            .parent()
            .ok_or_else(|| AppError::Invalid("没有可创建的父目录".into()))?;
    }
    if std::fs::metadata(parent)?.permissions().readonly() {
        return Err(AppError::Invalid(
            "目标目录或父目录只读，不能创建保险库".into(),
        ));
    }
    // Mode bits do not establish writeability (readonly mounts, ACLs, quotas).
    // Only the explicit create/restore operation probes; inspect remains read-only.
    probe_writable_parent(parent)?;
    Ok(())
}

fn probe_writable_parent(parent: &Path) -> crate::error::Result<()> {
    use std::io::Write;
    let path = parent.join(format!(
        ".git-keymaster-write-probe-{}",
        uuid::Uuid::new_v4()
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&path).map_err(write_probe_error)?;
    let result = file
        .write_all(b"writeability probe")
        .and_then(|_| file.sync_all());
    drop(file);
    let removed = std::fs::remove_file(&path);
    if let Err(error) = result {
        return Err(write_probe_error(error));
    }
    if let Err(error) = removed {
        return Err(crate::error::AppError::Invalid(format!(
            "目录写入探针清理失败，已停止新建。请检查目录删除权限后重试：{error}"
        )));
    }
    Ok(())
}

fn write_probe_error(error: std::io::Error) -> crate::error::AppError {
    let raw = error.raw_os_error();
    let message = if cfg!(windows) && raw == Some(19) || cfg!(unix) && raw == Some(30) {
        "目标卷只读，不能创建保险库，请选择可写的持久目录"
    } else if cfg!(windows) && matches!(raw, Some(39 | 112))
        || cfg!(unix) && matches!(raw, Some(28 | 69 | 122))
    {
        "目标磁盘空间或配额不足，不能创建保险库"
    } else if error.kind() == std::io::ErrorKind::PermissionDenied {
        "目标目录没有写入权限，请恢复该目录的访问权限或选择其他持久目录"
    } else {
        "无法验证目标目录可以写入，请检查目录访问、磁盘状态后重试"
    };
    crate::error::AppError::Invalid(message.into())
}

pub fn sync_drive_warning(path: &str) -> Option<String> {
    let lower = path.to_lowercase();
    for (needle, label) in SYNC_HITS {
        if lower.contains(needle) {
            return Some(format!(
                "该路径位于「{label}」同步盘。多端并发写入、按需下载和文件冲突可能损坏保险库。建议改用本地持久目录及应用内同步/加密备份；了解风险后可以继续。"
            ));
        }
    }
    None
}

fn awkward_path_warning(path: &str) -> Option<String> {
    let has_space = path.chars().any(|c| c.is_whitespace());
    let has_non_ascii = path.chars().any(|c| !c.is_ascii());
    if !has_space && !has_non_ascii {
        return None;
    }
    let mut why = Vec::new();
    if has_non_ascii {
        why.push("非英文字符");
    }
    if has_space {
        why.push("空格");
    }
    let example = if cfg!(windows) {
        "D:\\git-keymaster-ws"
    } else {
        "~/git-keymaster-workspace"
    };
    Some(format!("该路径含有{}。部分外部工具对路径转义支持不同，请确认 Git / OpenSSH 可用；可选择更简单的本地目录，例如 {example}。", why.join("和")))
}

fn illegal_reason(path: &str) -> Option<String> {
    if path.chars().any(|c| c.is_control()) {
        return Some("路径含有不可见控制字符，无法用作工作空间。".into());
    }
    if !cfg!(windows) {
        return None;
    }
    for (i, ch) in path.char_indices() {
        if matches!(ch, '<' | '>' | '"' | '|' | '?' | '*') {
            return Some(format!(
                "路径含有非法字符「{ch}」。请去掉 < > \" | ? * 这类符号。"
            ));
        }
        if ch == ':' && !is_windows_drive_colon(path, i) {
            return Some("路径中的冒号只能用在 Windows 盘符（例如 D:\\），其它位置不合法。".into());
        }
    }
    for component in path_components(path) {
        if component.is_empty() || component == "." || component == ".." {
            continue;
        }
        if component.ends_with(' ') || component.ends_with('.') {
            return Some("路径中的文件夹名不能以空格或小数点结尾。".into());
        }
        if is_reserved_component(component) {
            return Some(format!(
                "「{component}」是 Windows 保留名，不能作为工作空间目录的一部分。"
            ));
        }
    }
    None
}

fn is_windows_drive_colon(path: &str, colon_index: usize) -> bool {
    colon_index == 1 && path.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
}

fn path_components(path: &str) -> impl Iterator<Item = &str> {
    let rest = if is_windows_drive_colon(path, 1) && path.len() >= 2 {
        &path[2..]
    } else {
        path
    };
    rest.split(['/', '\\'])
}

fn is_reserved_component(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    RESERVED.iter().any(|r| stem.eq_ignore_ascii_case(r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_is_error() {
        assert!(inspect("").error.is_some());
        assert!(inspect("   ").error.is_some());
    }

    #[test]
    fn ascii_local_path_is_ok() {
        let c = inspect(r"D:\git-keymaster-ws");
        assert!(c.warning.is_none());
    }

    #[test]
    #[cfg(windows)]
    fn illegal_chars_are_rejected() {
        assert!(inspect(r"D:\git|keymaster").error.unwrap().contains('|'));
        assert!(inspect(r"D:\foo:bar").error.unwrap().contains("冒号"));
        assert!(inspect(r"D:\CON\vault").error.unwrap().contains("CON"));
        assert!(inspect(r"D:\folder\NUL").error.unwrap().contains("NUL"));
        assert!(inspect(r"D:\ends-with. ").error.is_some());
    }

    #[test]
    #[cfg(windows)]
    fn drive_colon_is_allowed() {
        assert!(inspect(r"C:\git-keymaster-ws").error.is_none());
    }

    #[test]
    #[cfg(windows)]
    fn space_and_non_ascii_warn_but_allow() {
        let space = inspect(r"D:\git keymaster");
        assert!(space.error.is_none());
        assert!(space.warning.as_deref().unwrap().contains("空格"));

        let cjk = inspect(r"D:\我的密钥库");
        assert!(cjk.error.is_none());
        assert!(cjk.warning.as_deref().unwrap().contains("非英文字符"));
    }

    #[test]
    #[cfg(windows)]
    fn sync_drive_still_warns() {
        let c = inspect(r"C:\Users\me\OneDrive\git-keymaster-ws");
        assert!(c.error.is_none());
        assert!(c.warning.as_deref().unwrap().contains("OneDrive"));
    }

    #[test]
    fn sync_and_space_combine() {
        let c = inspect(r"C:\Users\me\OneDrive\git vault");
        let w = c.warning.unwrap();
        assert!(w.contains("OneDrive"));
        assert!(w.contains("空格"));
    }

    #[test]
    fn real_icloud_location_is_detected() {
        assert!(
            sync_drive_warning("/Users/me/Library/Mobile Documents/com~apple~CloudDocs/vault")
                .is_some()
        );
        assert!(
            sync_drive_warning("/Users/me/Library/Mobile Documents/COM~APPLE~CLOUDDOCS/vault")
                .is_some()
        );
        assert!(sync_drive_warning("/Users/me/ordinary/vault").is_none());
    }

    #[test]
    fn temporary_destination_is_rejected_even_without_cloud_risk() {
        let path = std::env::temp_dir().join(format!(
            "keymaster-not-a-persistent-vault-{}",
            uuid::Uuid::new_v4()
        ));
        assert!(authorize_new(&path.to_string_lossy(), None)
            .unwrap_err()
            .to_string()
            .contains("临时目录"));
    }

    #[test]
    fn acknowledgement_binds_normalized_location() {
        let one = risk_fingerprint("/cloud/vault-one");
        let two = risk_fingerprint("/cloud/vault-two");
        assert_ne!(one, two);
    }

    #[cfg(unix)]
    #[test]
    fn unix_names_are_not_rejected_by_windows_rules() {
        assert!(illegal_reason("/Users/me/CON/a:b/end. ").is_none());
        assert!(illegal_reason("/Users/me/bad\0path").is_some());
    }

    #[test]
    fn regular_file_cannot_be_a_workspace_or_parent() {
        let root =
            std::env::temp_dir().join(format!("keymaster-path-file-{}", uuid::Uuid::new_v4()));
        std::fs::write(&root, b"original").unwrap();
        assert!(inspect(&root.to_string_lossy()).error.is_some());
        assert!(inspect(&root.join("child").to_string_lossy())
            .error
            .is_some());
        assert_eq!(std::fs::read(&root).unwrap(), b"original");
        std::fs::remove_file(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn dangling_link_and_child_are_not_absent_directories() {
        let root =
            std::env::temp_dir().join(format!("keymaster-path-link-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let alias = root.join("link");
        std::os::unix::fs::symlink(root.join("absent"), &alias).unwrap();
        assert!(inspect(&alias.to_string_lossy()).error.is_some());
        assert!(inspect(&alias.join("child").to_string_lossy())
            .error
            .is_some());
        assert!(std::fs::symlink_metadata(&alias)
            .unwrap()
            .file_type()
            .is_symlink());
        std::fs::remove_file(alias).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn write_probe_leaves_no_fixture_and_reports_io_categories() {
        let root =
            std::env::temp_dir().join(format!("keymaster-path-probe-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        probe_writable_parent(&root).unwrap();
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        std::fs::remove_dir(root).unwrap();
        assert!(
            write_probe_error(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
                .to_string()
                .contains("权限")
        );
        assert!(
            write_probe_error(std::io::Error::from_raw_os_error(if cfg!(windows) {
                19
            } else {
                30
            }))
            .to_string()
            .contains("只读")
        );
        assert!(
            write_probe_error(std::io::Error::from_raw_os_error(if cfg!(windows) {
                112
            } else {
                28
            }))
            .to_string()
            .contains("空间")
        );
    }
}
