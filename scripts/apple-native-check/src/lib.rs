#![allow(dead_code)]
//! Compile-only harness: real Apple adapters and framework types, stub app glue.
extern crate self as tauri;

pub mod error {
    #[derive(Debug)]
    pub enum AppError {
        Other(String),
        Invalid(String),
        Io(String),
        Crypto,
        BiometricCancelled,
        BiometricStale,
    }
    impl From<std::io::Error> for AppError {
        fn from(e: std::io::Error) -> Self {
            Self::Io(e.to_string())
        }
    }
    pub type Result<T> = std::result::Result<T, AppError>;
}
#[derive(Clone)]
pub struct AppHandle;
pub struct Window;
pub trait Manager {
    fn get_webview_window(&self, _: &str) -> Option<Window>;
}
impl Manager for AppHandle {
    fn get_webview_window(&self, _: &str) -> Option<Window> {
        None
    }
}
impl AppHandle {
    pub fn run_on_main_thread(&self, _: impl FnOnce() + Send + 'static) -> Result<(), ()> {
        Ok(())
    }
}
impl Window {
    pub fn ns_window(&self) -> Result<*mut std::ffi::c_void, ()> {
        Ok(std::ptr::null_mut())
    }
    pub fn is_visible(&self) -> Result<bool, ()> {
        Ok(false)
    }
    pub fn hide(&self) -> Result<(), ()> {
        Ok(())
    }
    pub fn show(&self) -> Result<(), ()> {
        Ok(())
    }
}
#[derive(Clone, Copy)]
pub enum LockReason {
    Sleep,
    ScreenLock,
}
fn system_security_lock(_: &AppHandle, _: LockReason) {}
pub mod autolock {
    pub fn security_gate_closed() -> bool {
        false
    }
}
#[path = "../../../app/src-tauri/src/autolock/macos.rs"]
pub mod lock_native;
#[path = "../../../app/src-tauri/src/screen_protect/macos.rs"]
pub mod screen_native;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PermissionState {
    Granted,
    Denied,
    Restricted,
    NotDetermined,
    Unknown,
    Unavailable,
}
pub struct PermissionStatus {
    pub granted: bool,
    pub can_request: bool,
}
impl PermissionStatus {
    pub fn new(state: PermissionState, _: bool) -> Self {
        Self {
            granted: state == PermissionState::Granted,
            can_request: state == PermissionState::NotDetermined,
        }
    }
}
pub fn camera_authorization_state(_: i64) -> PermissionState {
    PermissionState::Unknown
}
pub mod camera_perm {
    pub use crate::{PermissionState, PermissionStatus};
}
#[path = "../../../app/src-tauri/src/camera_perm/macos.rs"]
pub mod camera_native;

#[derive(Clone)]
pub struct ScanCancellation;
pub struct NativeScanWork;
impl ScanCancellation {
    pub fn cancelled(&self) -> bool {
        false
    }
    pub fn hold_native_work(&self) -> NativeScanWork {
        NativeScanWork
    }
}
pub const MAX_SCAN_PIXELS: usize = 32_000_000;
pub struct ScreenScanError;
impl ScreenScanError {
    pub fn new(_: Option<String>, _: &str, _: impl Into<String>) -> Self {
        Self
    }
    pub fn cancelled() -> Self {
        Self
    }
}
#[path = "../../../app/src-tauri/src/qrscan/macos.rs"]
pub mod capture_native;

pub struct BiometricAvailability {
    pub available: bool,
    pub kind: &'static str,
    pub strong: bool,
    pub fingerprint: bool,
    pub face: bool,
}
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
pub mod store {
    pub struct Env {
        pub key_ref: String,
    }
    pub fn load() -> crate::error::Result<Env> {
        Err(crate::error::AppError::BiometricStale)
    }
}
pub mod vault {
    pub mod crypto {
        pub const KEY_LEN: usize = 32;
        pub fn fill_random(_: &mut [u8]) {}
    }
}
pub mod sys {
    pub fn run_timeout(
        _: &str,
        _: &[&str],
        _: std::time::Duration,
    ) -> crate::error::Result<(String, String, i32)> {
        Err(crate::error::AppError::Crypto)
    }
}
#[path = "../../../app/src-tauri/src/biometric/apple.rs"]
pub mod biometric_native;
