//! 本机指纹信封 `biometric.env`：不进 vault.json，不云同步。

use crate::error::{AppError, Result};
use crate::vault::header::Envelope;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const FILE_NAME: &str = "biometric.env";
pub const VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BiometricEnvFile {
    pub version: u32,
    pub platform: String,
    pub workspace_id: String,
    pub key_ref: String,
    pub challenge: String,
    pub envelope: Envelope,
    pub created_at: String,
    /// password | fingerprint | auto。旧文件没有该字段。
    #[serde(default)]
    pub method: Option<String>,
}

pub fn file_path() -> PathBuf {
    crate::app_config::config_dir().join(FILE_NAME)
}

pub fn current_platform() -> &'static str {
    #[cfg(windows)]
    {
        "windows"
    }
    #[cfg(target_os = "macos")]
    {
        "macos"
    }
    #[cfg(target_os = "android")]
    {
        "android"
    }
    #[cfg(target_os = "ios")]
    {
        "ios"
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "android", target_os = "ios")))]
    {
        "linux"
    }
}

pub fn encode_challenge(bytes: &[u8]) -> String {
    B64.encode(bytes)
}

pub fn decode_challenge(s: &str) -> Result<Vec<u8>> {
    B64.decode(s)
        .map_err(|_| AppError::Serde("biometric.env challenge 不是合法 base64".into()))
}

pub fn load() -> Result<BiometricEnvFile> {
    load_at(&file_path())
}

fn load_at(path: &std::path::Path) -> Result<BiometricEnvFile> {
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match std::fs::metadata(crate::vault::previous_path(&path)) {
                Ok(_) => return Err(AppError::Invalid("生物识别登记文件缺失，已保留旧副本；请先使用访问密码或恢复密钥解锁并检查登记状态。".into())),
                Err(previous) if previous.kind() == std::io::ErrorKind::NotFound => return Err(AppError::NotInitialized),
                Err(previous) => return Err(previous.into()),
            }
        }
        Err(error) => return Err(error.into()),
    };
    let file: BiometricEnvFile = serde_json::from_str(&raw)?;
    if file.version != VERSION {
        return Err(AppError::Invalid("不支持的指纹信封版本".into()));
    }
    Ok(file)
}

pub fn save(file: &BiometricEnvFile) -> Result<()> {
    let json = serde_json::to_string_pretty(file)?;
    crate::vault::atomic_write(&file_path(), json.as_bytes())
}

pub fn clear() {
    let _ = std::fs::remove_file(file_path());
    let _ = std::fs::remove_file(crate::vault::previous_path(&file_path()));
}

pub fn clear_checked() -> Result<()> {
    for path in [file_path(), crate::vault::previous_path(&file_path())] {
        match std::fs::remove_file(path) {
            Ok(()) => (),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

pub fn binding_matches(file: &BiometricEnvFile, workspace_id: &str) -> bool {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if !file.key_ref.starts_with(super::apple::KEY_PREFIX) {
        return false;
    }
    file.workspace_id == workspace_id && file.platform == current_platform()
}

/// 校验工作空间与平台；不匹配保留原绑定，避免查询另一个库破坏恢复材料。
pub fn load_for_workspace(workspace_id: &str) -> Result<BiometricEnvFile> {
    load_for_workspace_at(&file_path(), workspace_id)
}

fn load_for_workspace_at(path: &std::path::Path, workspace_id: &str) -> Result<BiometricEnvFile> {
    let file = match load_at(path) {
        Ok(f) => f,
        Err(AppError::NotInitialized) => return Err(AppError::BiometricStale),
        Err(e) => return Err(e),
    };
    if !binding_matches(&file, workspace_id) {
        return Err(AppError::BiometricStale);
    }
    Ok(file)
}

pub fn is_enrolled_for(workspace_id: &str) -> bool {
    load_for_workspace(workspace_id).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::header::Envelope;

    #[test]
    fn looking_up_another_workspace_preserves_its_envelope() {
        let dir =
            std::env::temp_dir().join(format!("gkm-biometric-store-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        let bytes = serde_json::to_vec(&sample("original-workspace")).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        assert!(matches!(
            load_for_workspace_at(&path, "other-workspace"),
            Err(AppError::BiometricStale)
        ));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert!(load_for_workspace_at(&path, "original-workspace").is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn corrupt_or_inaccessible_envelope_is_not_a_new_registration() {
        let dir =
            std::env::temp_dir().join(format!("gkm-biometric-invalid-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        std::fs::write(&path, b"not-json").unwrap();
        assert!(!matches!(load_at(&path), Err(AppError::NotInitialized)));
        assert_eq!(std::fs::read(&path).unwrap(), b"not-json");
        assert!(!matches!(load_at(&dir), Err(AppError::NotInitialized)));
        std::fs::remove_file(&path).unwrap();
        std::fs::write(crate::vault::previous_path(&path), b"old-envelope").unwrap();
        assert!(!matches!(load_at(&path), Err(AppError::NotInitialized)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn sample(workspace_id: &str) -> BiometricEnvFile {
        BiometricEnvFile {
            version: VERSION,
            platform: current_platform().into(),
            workspace_id: workspace_id.into(),
            key_ref: "gam-vault-acl-v2-ws-1".into(),
            challenge: encode_challenge(&[1, 2, 3, 4]),
            envelope: Envelope {
                salt: "c2FsdA==".into(),
                nonce: "bm9uY2U=".into(),
                wrapped_key: "d3JhcA==".into(),
            },
            created_at: "2026-09-10T00:00:00Z".into(),
            method: Some("fingerprint".into()),
        }
    }

    #[test]
    fn pack_unpack_roundtrip() {
        let file = sample("ws-1");
        let json = serde_json::to_string(&file).unwrap();
        let back: BiometricEnvFile = serde_json::from_str(&json).unwrap();
        assert_eq!(back.version, VERSION);
        assert_eq!(back.workspace_id, "ws-1");
        assert_eq!(back.key_ref, file.key_ref);
        assert_eq!(decode_challenge(&back.challenge).unwrap(), vec![1, 2, 3, 4]);
        assert_eq!(back.envelope.wrapped_key, "d3JhcA==");
    }

    #[test]
    fn workspace_mismatch_rejected() {
        let file = sample("ws-expected");
        assert!(binding_matches(&file, "ws-expected"));
        assert!(!binding_matches(&file, "ws-other"));
        let mut other_os = file.clone();
        other_os.platform = "not-this-os".into();
        assert!(!binding_matches(&other_os, "ws-expected"));
    }
}
