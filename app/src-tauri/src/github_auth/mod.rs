//! Device-local GitHub OAuth. Secrets never enter vault sync, IPC, or gh.
pub mod actions;
pub mod catalog;
pub mod error;
#[cfg(test)]
mod integration_tests;
pub mod manager;
pub mod models;
pub mod protocol;
pub mod secure_store;
#[cfg(test)]
mod test_support;

pub use error::{AuthError, AuthResult};

pub const HOST: &str = "github.com";
pub const API_ORIGIN: &str = "https://api.github.com";
pub const DEVICE_URL: &str = "https://github.com/login/device";
pub const AUTHORIZATIONS_URL: &str = "https://github.com/settings/applications";
pub const SCOPES: &str = "read:org write:public_key offline_access";

pub fn client_id() -> Option<&'static str> {
    option_env!("GKM_GITHUB_OAUTH_CLIENT_ID")
        .map(str::trim)
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 160
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'_' || c == b'-')
        })
}

pub fn unix_now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}
