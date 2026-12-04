//! Shared Cloudflare onboarding; OAuth stays in the application CLI profile.
pub mod cli;
pub mod onboarding;
mod store;
pub mod toolchain;

use serde::{Deserialize, Serialize};
pub type CfResult<T> = std::result::Result<T, CfError>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CfError {
    pub code: String,
    pub message: String,
}
impl CfError {
    pub fn new(code: &str, message: &str) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
    pub fn io(_: std::io::Error) -> Self {
        Self::new(
            "LOCAL_IO",
            "无法读写 Cloudflare 接入数据，请检查磁盘空间和目录权限",
        )
    }
    pub fn network() -> Self {
        Self::new("NETWORK", "无法连接 Cloudflare，请检查网络后重试")
    }
    pub fn from_app(e: crate::error::AppError) -> Self {
        Self::new(e.code(), &e.to_string())
    }
}
impl std::fmt::Display for CfError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}
impl std::error::Error for CfError {}
