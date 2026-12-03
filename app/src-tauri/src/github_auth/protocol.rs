//! Fixed-origin, bounded single-step GitHub protocol. The manager owns polling
//! and refresh recovery, so ambiguous token rotations are never auto-retried.
use reqwest::{Client, Response, StatusCode};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use super::{
    models::{Capabilities, Credential, GitHubUser},
    AuthError, AuthResult,
};

const TOKEN_LIMIT: usize = 32 * 1024;
const API_LIMIT: usize = 2 * 1024 * 1024;

pub struct DeviceGrant {
    pub device_code: Zeroizing<String>,
    pub user_code: String,
    pub interval: u64,
    pub expires_in: u64,
}

#[derive(Deserialize, Zeroize, ZeroizeOnDrop)]
struct DeviceBody {
    #[serde(default)]
    device_code: String,
    #[serde(default)]
    user_code: String,
    #[serde(default)]
    verification_uri: String,
    #[serde(default)]
    expires_in: u64,
    #[serde(default)]
    interval: u64,
    error: Option<String>,
}

#[derive(Deserialize, Zeroize, ZeroizeOnDrop)]
struct TokenBody {
    access_token: Option<String>,
    refresh_token: Option<String>,
    token_type: Option<String>,
    expires_in: Option<u64>,
    refresh_token_expires_in: Option<u64>,
    scope: Option<String>,
    error: Option<String>,
    interval: Option<u64>,
}

pub struct TokenPair {
    pub access: Zeroizing<String>,
    pub refresh: Zeroizing<String>,
    pub scopes: Vec<String>,
    pub issued_at: i64,
    pub expires_at: i64,
    pub refresh_expires_at: i64,
}

impl TokenPair {
    pub fn into_credential(
        mut self,
        connection_id: String,
        revision: u64,
        client_id: String,
        user_id: String,
    ) -> Credential {
        Credential {
            schema_version: 1,
            connection_id,
            revision,
            client_id,
            user_id,
            host: super::HOST.into(),
            access_token: std::mem::take(&mut *self.access),
            refresh_token: Some(std::mem::take(&mut *self.refresh)),
            scopes: self.scopes,
            issued_at: self.issued_at,
            expires_at: Some(self.expires_at),
            refresh_expires_at: Some(self.refresh_expires_at),
        }
    }
}

pub enum PollResult {
    Pending(u64),
    Authorized(TokenPair),
}

#[derive(Clone)]
pub struct GitHubHttp {
    client: Client,
    client_id: String,
    oauth_origin: String,
    api_origin: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Organization {
    pub id: String,
    pub login: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationPage {
    pub organizations: Vec<Organization>,
    pub next_page: Option<u32>,
    pub complete: bool,
}

#[derive(Deserialize)]
struct ApiUser {
    id: u64,
    login: String,
    name: Option<String>,
}
#[derive(Deserialize)]
struct ApiOrganization {
    id: u64,
    login: String,
}
#[derive(Deserialize)]
struct ApiKey {
    key: String,
}

impl GitHubHttp {
    #[cfg(test)]
    pub(crate) fn for_test(origin: &str) -> Self {
        let url = url::Url::parse(origin).unwrap();
        assert_eq!(url.host_str(), Some("127.0.0.1"));
        Self {
            client: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(3))
                .build()
                .unwrap(),
            client_id: "test-client".into(),
            oauth_origin: origin.into(),
            api_origin: origin.into(),
        }
    }
    pub fn new(
        client_id: &str,
        proxy: Option<&crate::app_config::NetworkProxy>,
    ) -> AuthResult<Self> {
        let mut builder = Client::builder()
            .user_agent(concat!("Git-Keymaster/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(20));
        if let Some(proxy) = proxy {
            builder = crate::net::apply_reqwest_async(builder, proxy).map_err(|_| {
                AuthError::new("OAUTH_PROXY_INVALID", "应用代理配置无效，请检查网络设置")
            })?;
        }
        Ok(Self {
            client: builder.build().map_err(|_| AuthError::network())?,
            client_id: client_id.into(),
            oauth_origin: "https://github.com".into(),
            api_origin: super::API_ORIGIN.into(),
        })
    }

    pub async fn device_start(&self) -> AuthResult<DeviceGrant> {
        let response = self
            .client
            .post(format!("{}/login/device/code", self.oauth_origin))
            .header("Accept", "application/json")
            .form(&[
                ("client_id", self.client_id.as_str()),
                ("scope", super::SCOPES),
            ])
            .send()
            .await
            .map_err(|_| AuthError::network())?;
        let status = response.status();
        let retry = retry_after(&response);
        let bytes = bounded(response, TOKEN_LIMIT).await?;
        let mut body: DeviceBody =
            serde_json::from_slice(&bytes).map_err(|_| http_error(status, retry))?;
        if let Some(error) = body.error.as_deref() {
            return Err(oauth_error(error));
        }
        if !status.is_success() {
            return Err(http_error(status, retry));
        }
        if body.device_code.len() < 16
            || body.device_code.len() > 1024
            || !body.device_code.is_ascii()
            || body.user_code.is_empty()
            || body.user_code.len() > 32
            || !body
                .user_code
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || body.verification_uri != super::DEVICE_URL
            || !(1..=3600).contains(&body.expires_in)
            || !(1..=300).contains(&body.interval)
        {
            return Err(AuthError::protocol());
        }
        Ok(DeviceGrant {
            device_code: Zeroizing::new(std::mem::take(&mut body.device_code)),
            user_code: std::mem::take(&mut body.user_code),
            interval: body.interval,
            expires_in: body.expires_in,
        })
    }

    pub async fn device_poll(&self, code: &str, interval: u64) -> AuthResult<PollResult> {
        let response = self
            .client
            .post(format!("{}/login/oauth/access_token", self.oauth_origin))
            .header("Accept", "application/json")
            .form(&[
                ("client_id", self.client_id.as_str()),
                ("device_code", code),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ])
            .send()
            .await
            .map_err(|_| AuthError::network())?;
        let status = response.status();
        let retry = retry_after(&response);
        let bytes = bounded(response, TOKEN_LIMIT).await?;
        parse_poll(&bytes, status, retry, interval, super::unix_now())
    }

    /// Once sent, a failed response is ambiguous: GitHub may have consumed the
    /// refresh token. The caller must persist refresh intent before this call.
    pub async fn refresh(&self, refresh_token: &str) -> AuthResult<TokenPair> {
        let response = self
            .client
            .post(format!("{}/login/oauth/access_token", self.oauth_origin))
            .header("Accept", "application/json")
            .form(&[
                ("client_id", self.client_id.as_str()),
                ("refresh_token", refresh_token),
                ("grant_type", "refresh_token"),
            ])
            .send()
            .await
            .map_err(|_| {
                AuthError::new(
                    "OAUTH_REFRESH_UNKNOWN",
                    "刷新结果无法确认，请重新连接；不会重复使用可能已失效的刷新令牌",
                )
            })?;
        let status = response.status();
        let retry = retry_after(&response);
        let bytes = bounded(response, TOKEN_LIMIT)
            .await
            .map_err(|_| AuthError::reconnect())?;
        let body: TokenBody = serde_json::from_slice(&bytes).map_err(|_| AuthError::reconnect())?;
        if let Some(error) = body.error.as_deref() {
            return Err(oauth_error(error));
        }
        if !status.is_success() {
            return Err(http_error(status, retry));
        }
        token_pair(body, super::unix_now())
    }

    fn api_get(&self, path: &str, token: &str) -> reqwest::RequestBuilder {
        self.client
            .get(format!("{}{path}", self.api_origin))
            .bearer_auth(token)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2026-03-10")
    }

    pub async fn whoami(&self, token: &str) -> AuthResult<GitHubUser> {
        let response = self
            .api_get("/user", token)
            .send()
            .await
            .map_err(|_| AuthError::network())?;
        let status = response.status();
        let retry = retry_after(&response);
        if !status.is_success() {
            return Err(http_error(status, retry));
        }
        let bytes = bounded(response, API_LIMIT).await?;
        let body: ApiUser = serde_json::from_slice(&bytes).map_err(|_| AuthError::protocol())?;
        if body.id == 0 || !valid_login(&body.login) {
            return Err(AuthError::protocol());
        }
        Ok(GitHubUser {
            id: body.id.to_string(),
            login: body.login,
            name: body
                .name
                .filter(|s| s.len() <= 256 && !s.chars().any(char::is_control)),
        })
    }

    pub async fn organizations(&self, token: &str, page: u32) -> AuthResult<OrganizationPage> {
        if !(1..=1000).contains(&page) {
            return Err(AuthError::invalid());
        }
        let response = self
            .api_get(&format!("/user/orgs?per_page=100&page={page}"), token)
            .send()
            .await
            .map_err(|_| AuthError::network())?;
        let status = response.status();
        let retry = retry_after(&response);
        if !status.is_success() {
            return Err(http_error(status, retry));
        }
        let next = next_page(&response, "/user/orgs", &self.api_origin, page)?;
        let bytes = bounded(response, API_LIMIT).await?;
        let values: Vec<ApiOrganization> =
            serde_json::from_slice(&bytes).map_err(|_| AuthError::protocol())?;
        if values.len() > 100 || values.iter().any(|o| o.id == 0 || !valid_login(&o.login)) {
            return Err(AuthError::protocol());
        }
        Ok(OrganizationPage {
            organizations: values
                .into_iter()
                .map(|o| Organization {
                    id: o.id.to_string(),
                    login: o.login,
                })
                .collect(),
            next_page: next,
            complete: next.is_none(),
        })
    }

    pub async fn key_exists_page(
        &self,
        token: &str,
        fingerprint: &str,
        page: u32,
    ) -> AuthResult<(bool, Option<u32>)> {
        if !(1..=1000).contains(&page) {
            return Err(AuthError::invalid());
        }
        let response = self
            .api_get(&format!("/user/keys?per_page=100&page={page}"), token)
            .send()
            .await
            .map_err(|_| AuthError::network())?;
        let status = response.status();
        let retry = retry_after(&response);
        if !status.is_success() {
            return Err(http_error(status, retry));
        }
        let next = next_page(&response, "/user/keys", &self.api_origin, page)?;
        let bytes = bounded(response, API_LIMIT).await?;
        let keys: Vec<ApiKey> =
            serde_json::from_slice(&bytes).map_err(|_| AuthError::protocol())?;
        if keys.len() > 100 {
            return Err(AuthError::protocol());
        }
        Ok((
            keys.iter()
                .any(|k| public_fingerprint(&k.key).as_deref() == Ok(fingerprint)),
            next,
        ))
    }

    /// The manager records operation intent first. Any response other than a
    /// confirmed 201 is reconciled by reading this same account's public keys.
    pub async fn add_public_key(
        &self,
        token: &str,
        public_key: &str,
        title: &str,
    ) -> AuthResult<()> {
        #[derive(Serialize)]
        struct AddKey<'a> {
            key: &'a str,
            title: &'a str,
        }
        let response = self
            .client
            .post(format!("{}/user/keys", self.api_origin))
            .bearer_auth(token)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2026-03-10")
            .json(&AddKey {
                key: public_key,
                title,
            })
            .send()
            .await
            .map_err(|_| {
                AuthError::new(
                    "OAUTH_WRITE_UNKNOWN",
                    "公钥上传结果尚未确认，请核对后再重试",
                )
            })?;
        let status = response.status();
        let retry = retry_after(&response);
        if status == StatusCode::CREATED {
            return Ok(());
        }
        if status == StatusCode::UNPROCESSABLE_ENTITY {
            return Err(AuthError::new(
                "OAUTH_KEY_REJECTED",
                "GitHub 未接受此公钥，需核对是否已被当前或其他账号使用",
            ));
        }
        Err(http_error(status, retry))
    }
}

pub fn public_fingerprint(key: &str) -> AuthResult<String> {
    ssh_key::PublicKey::from_openssh(key.trim())
        .map(|key| key.fingerprint(ssh_key::HashAlg::Sha256).to_string())
        .map_err(|_| AuthError::new("OAUTH_INVALID_PUBLIC_KEY", "当前 SSH 公钥格式无效"))
}

fn valid_login(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn parse_poll(
    bytes: &[u8],
    status: StatusCode,
    retry: Option<u64>,
    interval: u64,
    now: i64,
) -> AuthResult<PollResult> {
    let body: TokenBody = serde_json::from_slice(bytes).map_err(|_| http_error(status, retry))?;
    match body.error.as_deref() {
        Some("authorization_pending") => Ok(PollResult::Pending(interval)),
        Some("slow_down") => Ok(PollResult::Pending(
            body.interval
                .unwrap_or(0)
                .max(interval.saturating_add(5))
                .min(3600),
        )),
        Some(error) => Err(oauth_error(error)),
        None if !status.is_success() => Err(http_error(status, retry)),
        None => token_pair(body, now).map(PollResult::Authorized),
    }
}

fn token_pair(mut body: TokenBody, now: i64) -> AuthResult<TokenPair> {
    if body
        .token_type
        .as_deref()
        .is_none_or(|t| !t.eq_ignore_ascii_case("bearer"))
    {
        return Err(AuthError::protocol());
    }
    let access = Zeroizing::new(body.access_token.take().ok_or_else(AuthError::protocol)?);
    let refresh = Zeroizing::new(body.refresh_token.take().ok_or_else(|| {
        AuthError::new(
            "OAUTH_EXPIRING_TOKEN_REQUIRED",
            "当前 OAuth App 未返回可刷新凭据，请检查 offline_access 与应用配置",
        )
    })?);
    if access.is_empty() || refresh.is_empty() || access.len() > 4096 || refresh.len() > 4096 {
        return Err(AuthError::protocol());
    }
    let access_ttl = body
        .expires_in
        .filter(|n| (1..=31_622_400).contains(n))
        .ok_or_else(AuthError::protocol)?;
    let refresh_ttl = body
        .refresh_token_expires_in
        .filter(|n| (1..=315_576_000).contains(n))
        .ok_or_else(AuthError::protocol)?;
    let mut scopes: Vec<_> = body
        .scope
        .as_deref()
        .unwrap_or_default()
        .split([',', ' '])
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    scopes.sort();
    scopes.dedup();
    if scopes.len() > 64 || scopes.iter().any(|s| s.len() > 80 || !s.is_ascii()) {
        return Err(AuthError::protocol());
    }
    // Missing business capabilities is a limited connection, not an excuse to
    // silently request repo/admin permissions.
    let _ = Capabilities::from_scopes(&scopes);
    Ok(TokenPair {
        access,
        refresh,
        scopes,
        issued_at: now,
        expires_at: now.saturating_add(access_ttl as i64),
        refresh_expires_at: now.saturating_add(refresh_ttl as i64),
    })
}

fn oauth_error(code: &str) -> AuthError {
    match code {
        "expired_token" | "token_expired" => {
            AuthError::new("OAUTH_DEVICE_EXPIRED", "本次设备码已过期，请重新连接")
        }
        "access_denied" => AuthError::new("OAUTH_DENIED", "你已拒绝本次 GitHub 授权"),
        "device_flow_disabled" => AuthError::new(
            "OAUTH_DEVICE_FLOW_DISABLED",
            "此 OAuth App 尚未启用 Device Flow，请按创建指引启用",
        ),
        "incorrect_client_credentials" => AuthError::new(
            "OAUTH_CLIENT_ID_INVALID",
            "此构建的 OAuth Client ID 无效，请核对应用配置",
        ),
        "bad_refresh_token" => AuthError::reconnect(),
        "incorrect_device_code" => AuthError::new(
            "OAUTH_DEVICE_INVALID",
            "本次设备码已失效或已使用，请重新连接",
        ),
        _ => AuthError::protocol(),
    }
}

fn retry_after(response: &Response) -> Option<u64> {
    let direct = response
        .headers()
        .get("retry-after")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .map(|n| n.min(3600));
    if direct.is_some() {
        return direct;
    }
    if response
        .headers()
        .get("x-ratelimit-remaining")
        .is_some_and(|v| v == "0")
    {
        let reset = response
            .headers()
            .get("x-ratelimit-reset")
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.parse::<i64>().ok());
        return Some(
            reset
                .map(|r| (r - super::unix_now()).clamp(1, 3600) as u64)
                .unwrap_or(60),
        );
    }
    None
}

fn http_error(status: StatusCode, retry: Option<u64>) -> AuthError {
    let mut error = match status.as_u16() {
        401 => AuthError::new(
            "OAUTH_UNAUTHORIZED",
            "GitHub 凭据已失效，需要验证或重新连接",
        ),
        403 if retry.is_some() => {
            AuthError::new("OAUTH_RATE_LIMITED", "GitHub 暂时限制请求，请稍后重试")
        }
        403 => AuthError::new(
            "OAUTH_PERMISSION_DENIED",
            "GitHub 权限或组织策略不允许此操作，请检查授权范围和 SSO",
        ),
        404 => AuthError::new(
            "OAUTH_RESOURCE_UNAVAILABLE",
            "GitHub 资源不可见或不存在，请核对当前账号和访问权限",
        ),
        429 => AuthError::new("OAUTH_RATE_LIMITED", "GitHub 暂时限制请求，请稍后重试"),
        500..=599 => AuthError::network(),
        _ => AuthError::protocol(),
    };
    error.retry_after_seconds = retry;
    error
}

async fn bounded(mut response: Response, limit: usize) -> AuthResult<Zeroizing<Vec<u8>>> {
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err(AuthError::protocol());
    }
    let mut bytes = Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await.map_err(|_| AuthError::network())? {
        if bytes.len().saturating_add(chunk.len()) > limit {
            return Err(AuthError::protocol());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn next_page(
    response: &Response,
    path: &str,
    origin: &str,
    current: u32,
) -> AuthResult<Option<u32>> {
    let Some(header) = response.headers().get("link") else {
        return Ok(None);
    };
    parse_next_link(
        header.to_str().map_err(|_| AuthError::protocol())?,
        path,
        origin,
        current,
    )
}

fn parse_next_link(
    header: &str,
    path: &str,
    origin: &str,
    current: u32,
) -> AuthResult<Option<u32>> {
    if header.len() > 8192 {
        return Err(AuthError::protocol());
    }
    for part in header.split(',') {
        if !part.split(';').skip(1).any(|p| p.trim() == "rel=\"next\"") {
            continue;
        }
        let address = part.split(';').next().unwrap_or("").trim();
        let raw = address
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
            .ok_or_else(AuthError::protocol)?;
        let url = url::Url::parse(raw).map_err(|_| AuthError::protocol())?;
        let expected = url::Url::parse(origin).map_err(|_| AuthError::protocol())?;
        if url.origin() != expected.origin()
            || url.path() != path
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(AuthError::protocol());
        }
        let pages: Vec<_> = url
            .query_pairs()
            .filter(|(k, _)| k == "page")
            .map(|(_, v)| v.parse::<u32>())
            .collect();
        let [Ok(page)] = pages.as_slice() else {
            return Err(AuthError::protocol());
        };
        if *page != current + 1 || *page > 1000 {
            return Err(AuthError::protocol());
        }
        return Ok(Some(*page));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pending_and_slow_down_obey_provider_interval() {
        assert!(matches!(
            parse_poll(
                br#"{"error":"authorization_pending"}"#,
                StatusCode::OK,
                None,
                5,
                100
            ),
            Ok(PollResult::Pending(5))
        ));
        assert!(matches!(
            parse_poll(
                br#"{"error":"slow_down","interval":17}"#,
                StatusCode::OK,
                None,
                5,
                100
            ),
            Ok(PollResult::Pending(17))
        ));
        assert!(matches!(
            parse_poll(
                br#"{"error":"slow_down","interval":1}"#,
                StatusCode::OK,
                None,
                10,
                100
            ),
            Ok(PollResult::Pending(15))
        ));
    }
    #[test]
    fn oauth_errors_in_http_success_never_become_connected() {
        for (wire, expected) in [
            ("access_denied", "OAUTH_DENIED"),
            ("device_flow_disabled", "OAUTH_DEVICE_FLOW_DISABLED"),
            ("expired_token", "OAUTH_DEVICE_EXPIRED"),
        ] {
            let json = format!("{{\"error\":\"{wire}\",\"error_description\":\"private-canary\"}}");
            let error = match parse_poll(json.as_bytes(), StatusCode::OK, None, 5, 100) {
                Err(e) => e,
                _ => panic!("expected error"),
            };
            assert_eq!(error.code, expected);
            assert!(!serde_json::to_string(&error)
                .unwrap()
                .contains("private-canary"));
        }
    }
    #[test]
    fn refresh_pair_and_lifetimes_are_required() {
        let json = br#"{"access_token":"access-canary","refresh_token":"refresh-canary","token_type":"bearer","expires_in":28800,"refresh_token_expires_in":15897600,"scope":"read:org,write:public_key"}"#;
        let Ok(PollResult::Authorized(pair)) = parse_poll(json, StatusCode::OK, None, 5, 100)
        else {
            panic!("expected pair")
        };
        assert_eq!(pair.expires_at, 28900);
        assert_eq!(pair.refresh_expires_at, 15897700);
        assert!(Capabilities::from_scopes(&pair.scopes).upload_public_key);
        assert!(parse_poll(
            br#"{"access_token":"access-canary","token_type":"bearer"}"#,
            StatusCode::OK,
            None,
            5,
            100
        )
        .is_err());
    }
    #[test]
    fn pagination_never_forwards_credentials_to_other_origins_or_paths() {
        assert_eq!(
            parse_next_link(
                "<https://api.github.com/user/orgs?page=2&per_page=100>; rel=\"next\"",
                "/user/orgs",
                super::super::API_ORIGIN,
                1
            )
            .unwrap(),
            Some(2)
        );
        for address in [
            "https://evil.invalid/user/orgs?page=2",
            "https://api.github.com/other?page=2",
            "https://api.github.com/user/orgs?page=1",
            "https://user@api.github.com/user/orgs?page=2",
            "http://api.github.com/user/orgs?page=2",
        ] {
            assert!(parse_next_link(
                &format!("<{address}>; rel=\"next\""),
                "/user/orgs",
                super::super::API_ORIGIN,
                1
            )
            .is_err());
        }
    }
}
