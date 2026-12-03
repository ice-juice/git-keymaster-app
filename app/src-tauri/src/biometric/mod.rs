//! 平台原生生物识别：解锁走硬件密钥绑定（路线 B），隐私重认证走存在性确认（路线 A）。

pub(crate) mod store;

#[cfg(target_os = "android")]
mod android;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple;
#[cfg(not(any(windows, target_os = "macos", target_os = "ios", target_os = "android")))]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "android")]
use android as backend;
#[cfg(any(target_os = "macos", target_os = "ios"))]
use apple as backend;
#[cfg(not(any(windows, target_os = "macos", target_os = "ios", target_os = "android")))]
use linux as backend;
#[cfg(windows)]
use windows as backend;

use crate::error::{AppError, Result};
use crate::vault::crypto::{MasterKey, KEY_LEN};
use crate::vault::envelope;
use serde::Serialize;
use std::sync::Mutex;
#[cfg(any(windows, target_os = "android"))]
use tauri::Manager;
use tauri::{AppHandle, Runtime};
use zeroize::Zeroizing;

pub use store::{is_enrolled_for, BiometricEnvFile};

#[derive(Debug, Clone, Copy)]
pub struct BiometricAvailability {
    pub available: bool,
    pub kind: &'static str,
    pub strong: bool,
    pub fingerprint: bool,
    pub face: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BiometricStatus {
    pub available: bool,
    pub strong: bool,
    pub kind: String,
    pub enabled: bool,
    pub reveal_enabled: bool,
    pub reveal_secret: bool,
    pub stale: bool,
    pub fingerprint_available: bool,
    pub face_available: bool,
    pub preferred_method: String,
    pub enrolled_method: String,
    pub protection: Option<BiometricProtectionStatus>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BiometricProtectionStatus {
    pub storage: String,
    pub policy_available: bool,
    pub acl_verified_this_session: bool,
    pub binding_present: bool,
    pub signing_identifier: Option<String>,
    pub signing_team: Option<String>,
    pub signing_kind: String,
    pub keychain_access_groups: Vec<String>,
    pub last_failure: Option<String>,
}

#[cfg(windows)]
static PROMPT_HWND: Mutex<Option<isize>> = Mutex::new(None);
#[cfg(target_os = "android")]
static APP: Mutex<Option<AppHandle>> = Mutex::new(None);
static METHOD: Mutex<String> = Mutex::new(String::new());

/// 注册 Android 原生生物识别插件。桌面端为空插件。
pub fn init<R: Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri::plugin::Builder::new("app-biometric")
        .setup(|app, api| {
            #[cfg(target_os = "android")]
            {
                let handle =
                    api.register_android_plugin("com.jeck.gitkeymaster", "BiometricPlugin")?;
                app.manage(android::BiometricHandle(handle));
            }
            #[cfg(not(target_os = "android"))]
            {
                let _ = (app, api);
            }
            Ok(())
        })
        .build()
}

pub fn bind_window(app: &AppHandle) {
    #[cfg(windows)]
    {
        if let Some(w) = app.get_webview_window("main") {
            if let Ok(h) = w.hwnd() {
                *PROMPT_HWND.lock().unwrap_or_else(|e| e.into_inner()) = Some(h.0 as isize);
            }
        }
    }
    #[cfg(target_os = "android")]
    {
        *APP.lock().unwrap_or_else(|e| e.into_inner()) = Some(app.clone());
    }
    let _ = app;
}

#[cfg(windows)]
pub(crate) fn prompt_hwnd() -> Option<isize> {
    *PROMPT_HWND.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(target_os = "android")]
pub(crate) fn android_app() -> Result<AppHandle> {
    APP.lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| AppError::Invalid("生物识别组件尚未就绪".into()))
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn session_method() -> String {
    let raw = METHOD.lock().unwrap_or_else(|e| e.into_inner()).clone();
    crate::app_config::clamp_biometric_method(&raw)
}

fn set_session_method(method: &str) {
    *METHOD.lock().unwrap_or_else(|e| e.into_inner()) =
        crate::app_config::clamp_biometric_method(method);
}

pub fn availability() -> BiometricAvailability {
    backend::availability()
}

pub fn status(workspace_id: Option<&str>, cfg: &crate::app_config::AppConfig) -> BiometricStatus {
    let avail = availability();
    let preferred = crate::app_config::clamp_biometric_method(&cfg.biometric_method);
    set_session_method(&preferred);
    let enrolled = workspace_id.map(store::is_enrolled_for).unwrap_or(false);
    let enrolled_method = workspace_id
        .and_then(|id| store::load_for_workspace(id).ok())
        .and_then(|file| file.method)
        .unwrap_or_else(|| preferred.clone());
    let stale = cfg.biometric_unlock_enabled && workspace_id.is_some() && !enrolled;
    let kind = if enrolled {
        enrolled_method.clone()
    } else if preferred != "auto" {
        preferred.clone()
    } else {
        avail.kind.to_string()
    };
    if enrolled {
        set_session_method(&enrolled_method);
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let protection = Some(apple::protection_status(enrolled, avail.available));
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let protection = None;
    BiometricStatus {
        available: avail.available,
        strong: avail.strong,
        kind,
        enabled: cfg.biometric_unlock_enabled && enrolled,
        reveal_enabled: cfg.biometric_reveal_enabled,
        reveal_secret: cfg.biometric_reveal_secret,
        stale,
        fingerprint_available: avail.fingerprint,
        face_available: avail.face,
        preferred_method: preferred,
        enrolled_method,
        protection,
    }
}

/// A freshly created OS key is not published until the caller rechecks its vault epoch.
pub struct PendingEnrollment {
    file: BiometricEnvFile,
    previous: Option<BiometricEnvFile>,
    keep_key: bool,
}

impl Drop for PendingEnrollment {
    fn drop(&mut self) {
        if !self.keep_key {
            let _ = backend::remove(&self.file.key_ref);
        }
    }
}

impl PendingEnrollment {
    pub fn commit(mut self, cfg: &mut crate::app_config::AppConfig, method: String) -> Result<()> {
        // The command holds the config/vault guards only for this short disk transaction.
        if let Err(error) = store::save(&self.file) {
            // An atomic replace can report an error after rename/sync and failed
            // rollback. Keep this ACL key until the envelope state is reconciled.
            self.keep_key = true;
            return Err(error);
        }
        let mut next = cfg.clone();
        next.biometric_unlock_enabled = true;
        next.biometric_reveal_enabled = true;
        next.biometric_method = method;
        if let Err(error) = next.save() {
            let restored = match &self.previous {
                Some(previous) => store::save(previous),
                None => store::clear_checked(),
            };
            if restored.is_err() {
                // Do not delete a key that the on-disk envelope may still reference.
                self.keep_key = true;
                return Err(AppError::Other("生物识别设置保存失败，原绑定与新密钥均已保留。请使用访问密码或恢复密钥解锁后重试。".into()));
            }
            return Err(error);
        }
        self.keep_key = true;
        *cfg = next;
        if let Some(previous) = &self.previous {
            if previous.key_ref != self.file.key_ref
                && previous.platform == store::current_platform()
            {
                if let Err(error) = backend::remove(&previous.key_ref) {
                    log::warn!("新生物识别绑定已保存；旧绑定清理失败：{error}");
                }
            }
        }
        Ok(())
    }
}

pub fn prepare_enrollment(vault: &crate::vault::Vault, method: &str) -> Result<PendingEnrollment> {
    if !vault.is_unlocked() {
        return Err(AppError::Locked);
    }
    let workspace_id = vault.workspace_id();
    let previous = match store::load() {
        Ok(file) => Some(file),
        Err(AppError::NotInitialized) => None,
        Err(error) => return Err(error),
    };
    let method = crate::app_config::clamp_biometric_method(method);
    set_session_method(&method);
    let avail = availability();
    if method == "password" {
        return Err(AppError::Invalid(
            "当前解锁方式为访问密码，无需绑定指纹".into(),
        ));
    }
    if !avail.fingerprint && !avail.available {
        return Err(AppError::Invalid("本机未检测到可用的指纹".into()));
    }
    if !avail.available {
        return Err(AppError::Invalid(
            "本机未检测到可用的指纹 / 人脸 / Windows Hello 硬件".into(),
        ));
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let key_ref = format!(
        "{}{}-{}",
        apple::KEY_PREFIX,
        workspace_id,
        uuid::Uuid::new_v4().simple()
    );
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let key_ref = format!("gam-vault-{workspace_id}-{}", uuid::Uuid::new_v4().simple());
    let mut challenge = vec![0u8; KEY_LEN];
    crate::vault::crypto::fill_random(&mut challenge);
    let raw = match backend::enroll(&key_ref, &challenge) {
        Ok(v) => Zeroizing::new(v),
        Err(e) => {
            let _ = backend::remove(&key_ref);
            return Err(e);
        }
    };
    // Acquire a key only after the system prompt; a concurrent lock revokes vault.
    let wrapped = vault
        .master_key()
        .and_then(|mk| envelope::wrap_with_biometric(&mk, &raw));
    let envelope = match wrapped {
        Ok(env) => env,
        Err(e) => {
            let _ = backend::remove(&key_ref);
            return Err(e);
        }
    };
    let file = BiometricEnvFile {
        version: store::VERSION,
        platform: store::current_platform().into(),
        workspace_id: workspace_id.to_string(),
        key_ref,
        challenge: store::encode_challenge(&challenge),
        envelope,
        created_at: crate::util::now_rfc3339(),
        method: Some(method),
    };
    Ok(PendingEnrollment {
        file,
        previous,
        keep_key: false,
    })
}

pub fn disable() -> Result<()> {
    match store::load() {
        Ok(file) => backend::remove(&file.key_ref)?,
        Err(AppError::NotInitialized) => (),
        Err(error) => return Err(error),
    }
    store::clear_checked()
}

pub fn unlock_master_key(workspace_id: &str) -> Result<MasterKey> {
    let file = store::load_for_workspace(workspace_id)?;
    set_session_method(file.method.as_deref().unwrap_or("auto"));
    let challenge = store::decode_challenge(&file.challenge)?;
    let raw = Zeroizing::new(backend::derive(&file.key_ref, &challenge)?);
    envelope::unwrap_with_biometric(&file.envelope, &raw)
}

pub fn verify_presence(prompt: &str) -> Result<()> {
    if let Ok(file) = store::load() {
        set_session_method(file.method.as_deref().unwrap_or("auto"));
    }
    backend::verify_presence(prompt)
}

pub fn factory_reset_cleanup() {
    if let Ok(file) = store::load() {
        let _ = backend::remove(&file.key_ref);
    }
    store::clear();
    clear_session_secrets();
}

pub fn clear_session_secrets() {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    backend::clear_cache();
}
