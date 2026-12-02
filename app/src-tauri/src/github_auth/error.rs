use serde::Serialize;

/// Only application-owned messages are serialized. Never attach raw HTTP/store errors.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AuthError {
    pub code: String,
    pub message: String,
    pub retry_after_seconds: Option<u64>,
}

pub type AuthResult<T> = Result<T, AuthError>;

impl AuthError {
    pub fn new(code: &str, message: &str) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            retry_after_seconds: None,
        }
    }
    pub fn locked() -> Self {
        Self::new("OAUTH_LOCKED", "请先解锁当前工作空间")
    }
    pub fn stale() -> Self {
        Self::new(
            "OAUTH_STALE_SESSION",
            "工作空间或登录会话已变化，请重新操作",
        )
    }
    pub fn busy() -> Self {
        Self::new("OAUTH_BUSY", "连接正在处理另一项操作，请稍后重试")
    }
    pub fn storage() -> Self {
        Self::new(
            "OAUTH_STORAGE_UNAVAILABLE",
            "无法访问系统凭据库，请解锁或修复系统凭据服务后重试；不会保存为明文",
        )
    }
    pub fn catalog() -> Self {
        Self::new(
            "OAUTH_CATALOG_UNAVAILABLE",
            "本机 GitHub 连接索引不可读或无法安全写入，原文件已保留",
        )
    }
    pub fn reconnect() -> Self {
        Self::new(
            "OAUTH_RECONNECT_REQUIRED",
            "此连接需要重新授权，原有 PAT 和 gh 登录不受影响",
        )
    }
    pub fn invalid() -> Self {
        Self::new(
            "OAUTH_INVALID_REQUEST",
            "GitHub 连接请求无效，请刷新页面后重试",
        )
    }
    pub fn protocol() -> Self {
        Self::new(
            "OAUTH_PROTOCOL_ERROR",
            "GitHub 授权响应不符合预期，请检查应用配置后重试",
        )
    }
    pub fn network() -> Self {
        Self::new(
            "OAUTH_NETWORK_UNAVAILABLE",
            "暂时无法验证 GitHub，请检查网络或代理后重试",
        )
    }
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for AuthError {}
