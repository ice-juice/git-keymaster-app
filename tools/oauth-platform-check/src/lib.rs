//! Compile the actual production credential adapter without Tauri/WebView SDKs.
//! A successful check is type evidence only, never a native-store acceptance.
#[path = "../../../app/src-tauri/src/github_auth/error.rs"]
pub mod error;
pub use error::{AuthError, AuthResult};
#[path = "../../../app/src-tauri/src/github_auth/secure_store.rs"]
pub mod secure_store;

#[cfg(all(test, target_os = "linux"))]
mod linux_tests;
