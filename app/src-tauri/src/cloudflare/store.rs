//! Local-only encrypted onboarding checkpoints. Never included in sync manifests.
use super::{CfError, CfResult};
use crate::vault::{atomic_write, crypto, Vault};
use serde::{de::DeserializeOwned, Serialize};
use zeroize::Zeroize;

pub fn save<T: Serialize>(vault: &Vault, task: &str, value: &T) -> CfResult<()> {
    validate_id(task)?;
    let dir = vault.root().join("data/cloudflare-setup");
    std::fs::create_dir_all(&dir).map_err(CfError::io)?;
    crate::vault::restrict_dir_to_owner(&dir);
    let mut key = vault
        .subkey(b"cloudflare-onboarding-v1")
        .map_err(CfError::from_app)?;
    let mut plain =
        serde_json::to_vec(value).map_err(|_| CfError::new("CHECKPOINT", "无法保存接入进度"))?;
    let nonce = crypto::new_nonce();
    let encrypted = crypto::aead_encrypt(&key, &nonce, &plain).map_err(CfError::from_app);
    key.zeroize();
    plain.zeroize();
    let mut payload = nonce.to_vec();
    payload.extend(encrypted?);
    atomic_write(&dir.join(format!("{task}.enc")), &payload).map_err(CfError::from_app)
}
pub fn load<T: DeserializeOwned>(vault: &Vault, task: &str) -> CfResult<T> {
    validate_id(task)?;
    let path = vault
        .root()
        .join(format!("data/cloudflare-setup/{task}.enc"));
    crate::vault::recover_previous_if_missing(&path);
    let bytes = std::fs::read(path).map_err(CfError::io)?;
    if bytes.len() <= crypto::XNONCE_LEN || bytes.len() > 256 * 1024 {
        return Err(CfError::new("CHECKPOINT", "接入进度损坏，不能继续"));
    }
    let mut key = vault
        .subkey(b"cloudflare-onboarding-v1")
        .map_err(CfError::from_app)?;
    let mut nonce = [0u8; crypto::XNONCE_LEN];
    nonce.copy_from_slice(&bytes[..crypto::XNONCE_LEN]);
    let plain =
        crypto::aead_decrypt(&key, &nonce, &bytes[crypto::XNONCE_LEN..]).map_err(CfError::from_app);
    key.zeroize();
    let mut plain = plain?;
    let parsed = serde_json::from_slice(&plain)
        .map_err(|_| CfError::new("CHECKPOINT", "接入进度损坏，不能继续"));
    plain.zeroize();
    parsed
}
pub fn latest(vault: &Vault) -> Option<String> {
    let dir = std::fs::read_dir(vault.root().join("data/cloudflare-setup")).ok()?;
    let mut entries = dir
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let path = e.path();
            if path.extension()?.to_str()? != "enc" {
                return None;
            }
            Some((
                e.metadata().ok()?.modified().ok()?,
                path.file_stem()?.to_str()?.to_string(),
            ))
        })
        .collect::<Vec<_>>();
    entries.sort_by_key(|(time, _)| *time);
    entries.pop().map(|(_, id)| id)
}
fn validate_id(id: &str) -> CfResult<()> {
    uuid::Uuid::parse_str(id)
        .map(|_| ())
        .map_err(|_| CfError::new("INVALID_TASK", "接入任务标识无效"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checkpoint_is_encrypted_and_revoked_when_locked() {
        let root = std::env::temp_dir().join(format!("gkm-cf-checkpoint-{}", uuid::Uuid::new_v4()));
        let (mut vault, _) = Vault::init(
            &root,
            "test-password",
            crate::vault::header::KdfParams::new(
                crate::vault::kdf::MEM_FLOOR_KIB,
                crate::vault::kdf::ITERS_FLOOR,
                1,
            ),
        )
        .unwrap();
        let task = uuid::Uuid::new_v4().to_string();
        let value = serde_json::json!({"phase":"awaiting_r2_activation","accountId":"test-account","secret":"test-only-secret-never-in-progress"});
        save(&vault, &task, &value).unwrap();
        let bytes = std::fs::read(root.join(format!("data/cloudflare-setup/{task}.enc"))).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("test-only-secret-never-in-progress"));
        assert_eq!(load::<serde_json::Value>(&vault, &task).unwrap(), value);
        let clone = vault.clone();
        vault.lock();
        assert!(load::<serde_json::Value>(&clone, &task).is_err());
        assert!(save(&clone, &task, &value).is_err());
        assert!(root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("gkm-cf-checkpoint-"));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn task_identifier_cannot_escape_checkpoint_directory() {
        for id in ["../other", "task.enc", "C:\\secrets", "", "00000000/0000"] {
            assert!(validate_id(id).is_err());
        }
    }
}
