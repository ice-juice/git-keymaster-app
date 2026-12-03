use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const HOST: &str = "github.com";
/// Exact upstream source contracts reviewed 2026-12-03. Real-account OS certification is separate.
pub const SUPPORTED_VERSIONS: &[&str] = &["2.105.0", "2.106.0"];
pub const MAX_OUTPUT: usize = 64 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Verification {
    NotInstalled,
    UnsupportedVersion,
    NoCredential,
    Verifying,
    Verified,
    InvalidCredential,
    UnknownNetwork,
    ConfigError,
    IdentityConflict,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CredentialSource {
    Environment,
    Keyring,
    PlaintextFile,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GhAccount {
    pub host: String,
    pub login: Option<String>,
    pub active: bool,
    pub source: CredentialSource,
    pub source_name: String,
    pub verification: Verification,
    pub error_class: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GhCliStatus {
    pub installed: bool,
    pub logged_in: bool,
    pub login: Option<String>,
    pub host: String,
    pub version: Option<String>,
    pub compatible: bool,
    pub supported_versions: Vec<String>,
    pub verification: Verification,
    pub accounts: Vec<GhAccount>,
    pub saved_accounts: Vec<GhAccount>,
    pub saved_verification: Option<Verification>,
    pub environment_source: Option<String>,
    pub config_root: Option<String>,
    pub error_class: Option<String>,
    pub checked_at: u64,
    pub identity_assurance: String,
}

impl GhCliStatus {
    pub fn empty() -> Self {
        Self {
            installed: false,
            logged_in: false,
            login: None,
            host: HOST.into(),
            version: None,
            compatible: false,
            supported_versions: SUPPORTED_VERSIONS.iter().map(|s| s.to_string()).collect(),
            verification: Verification::NotInstalled,
            accounts: vec![],
            saved_accounts: vec![],
            saved_verification: None,
            environment_source: None,
            config_root: None,
            error_class: None,
            checked_at: unix_time(),
            identity_assurance: "savedIdentity".into(),
        }
    }
    pub fn set_error(&mut self, class: &str) {
        self.error_class = Some(class.into());
        self.verification = verification_for_error(class);
        self.logged_in = false;
    }
}

pub fn unix_time() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn parse_version(output: &str) -> Option<String> {
    let value = output
        .lines()
        .find_map(|line| line.strip_prefix("gh version "))?
        .split_whitespace()
        .next()?;
    let v = semver::Version::parse(value).ok()?;
    if !v.pre.is_empty() || !v.build.is_empty() {
        return None;
    }
    Some(v.to_string())
}
pub fn supported(version: &str) -> bool {
    SUPPORTED_VERSIONS.contains(&version)
}
pub fn environment_source(gh: bool, github: bool) -> Option<String> {
    if gh {
        Some("GH_TOKEN".into())
    } else if github {
        Some("GITHUB_TOKEN".into())
    } else {
        None
    }
}
pub fn config_root(
    gh: Option<&str>,
    xdg: Option<&str>,
    appdata: Option<&str>,
    home: Option<&str>,
    windows: bool,
) -> Option<PathBuf> {
    fn nonempty(v: Option<&str>) -> Option<&str> {
        v.filter(|s| !s.is_empty())
    }
    if let Some(v) = nonempty(gh) {
        return Some(PathBuf::from(v));
    }
    if let Some(v) = nonempty(xdg) {
        return Some(PathBuf::from(v).join("gh"));
    }
    if windows {
        if let Some(v) = nonempty(appdata) {
            return Some(PathBuf::from(v).join("GitHub CLI"));
        }
    }
    nonempty(home).map(|v| PathBuf::from(v).join(".config").join("gh"))
}

pub fn classify_error(text: &str) -> &'static str {
    let t = text.to_ascii_lowercase();
    if t.contains("http 401")
        || t.contains("bad credentials")
        || t.contains("token has expired")
        || t.contains("token is invalid")
        || t.contains("refresh token") && t.contains("rejected")
    {
        "invalidCredential"
    } else if t.contains("http 403")
        || t.contains("http 429")
        || t.contains("rate limit")
        || t.contains("saml")
        || t.contains("sso")
    {
        "accessRestricted"
    } else if t.contains("no space")
        || t.contains("disk full")
        || t.contains("os error 28")
        || t.contains("os error 112")
    {
        "noSpace"
    } else if t.contains("read-only") || t.contains("read only") {
        "readOnlyVolume"
    } else if t.contains("keyring")
        || t.contains("keychain")
        || t.contains("credential store")
        || t.contains("secret service")
    {
        "credentialStore"
    } else if t.contains("permission denied")
        || t.contains("access is denied")
        || t.contains("access denied")
    {
        "permissionDenied"
    } else if t.contains("certificate") || t.contains("tls") || t.contains("x509") {
        "tls"
    } else if t.contains("proxy") {
        "proxy"
    } else if t.contains("timeout") || t.contains("timed out") || t.contains("deadline exceeded") {
        "timeout"
    } else if t.contains("no such host") || t.contains("resolve host") || t.contains("lookup ") {
        "dns"
    } else if t.contains("connection") || t.contains("network") || t.contains("http 5") {
        "network"
    } else if t.contains("unknown flag") || t.contains("unknown json field") {
        "unsupportedVersion"
    } else if t.contains("expired_token") || t.contains("code has expired") {
        "codeExpired"
    } else if t.contains("access_denied") || t.contains("authorization denied") {
        "authorizationDenied"
    } else {
        "unknown"
    }
}
pub fn verification_for_error(class: &str) -> Verification {
    match class {
        "invalidCredential" => Verification::InvalidCredential,
        "tls" | "proxy" | "timeout" | "dns" | "network" => Verification::UnknownNetwork,
        "permissionDenied"
        | "readOnlyVolume"
        | "noSpace"
        | "credentialStore"
        | "configRootUnavailable"
        | "notDirectory" => Verification::ConfigError,
        "unsupportedVersion" | "schema" => Verification::UnsupportedVersion,
        _ => Verification::Unknown,
    }
}

#[derive(Deserialize)]
struct RawStatus {
    hosts: std::collections::HashMap<String, Vec<RawAccount>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAccount {
    host: String,
    login: String,
    active: bool,
    state: String,
    token_source: String,
    #[serde(default)]
    error: String,
}
pub fn valid_login(v: &str) -> bool {
    let name = v.strip_suffix("[bot]").unwrap_or(v);
    !name.is_empty()
        && v.len() <= 100
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}
pub fn parse_accounts(output: &str) -> Result<Vec<GhAccount>, &'static str> {
    if output.len() > MAX_OUTPUT {
        return Err("schema");
    }
    let raw: RawStatus = serde_json::from_str(output).map_err(|_| "schema")?;
    let entries = raw.hosts.get(HOST).map(Vec::as_slice).unwrap_or(&[]);
    if entries.len() > 100 {
        return Err("schema");
    }
    entries
        .iter()
        .map(|entry| {
            if entry.host != HOST || !entry.login.is_empty() && !valid_login(&entry.login) {
                return Err("schema");
            }
            let (verification, error_class) = match entry.state.as_str() {
                "success" if valid_login(&entry.login) && entry.error.is_empty() => {
                    (Verification::Verified, None)
                }
                "timeout" => (Verification::UnknownNetwork, Some("timeout".into())),
                "refresh_expired" => (
                    Verification::InvalidCredential,
                    Some("invalidCredential".into()),
                ),
                "error" => {
                    let class = classify_error(&entry.error);
                    (verification_for_error(class), Some(class.into()))
                }
                _ => return Err("schema"),
            };
            let (source, source_name) = match entry.token_source.as_str() {
                "GH_TOKEN" | "GITHUB_TOKEN" => {
                    (CredentialSource::Environment, entry.token_source.clone())
                }
                "keyring" => (CredentialSource::Keyring, "keyring".into()),
                s if s.ends_with("hosts.yml") => {
                    (CredentialSource::PlaintextFile, "hosts.yml".into())
                }
                _ => (CredentialSource::Unknown, "unknown".into()),
            };
            Ok(GhAccount {
                host: HOST.into(),
                login: valid_login(&entry.login).then(|| entry.login.clone()),
                active: entry.active,
                source,
                source_name,
                verification,
                error_class,
            })
        })
        .collect()
}
pub fn apply_accounts(status: &mut GhCliStatus, accounts: Vec<GhAccount>) {
    let active: Vec<_> = accounts.iter().filter(|a| a.active).collect();
    match active.as_slice() {
        [] if accounts.is_empty() => status.verification = Verification::NoCredential,
        [a] => {
            status.login = a.login.clone();
            status.verification = a.verification.clone();
            status.error_class = a.error_class.clone();
            if let Some(source) = &status.environment_source {
                if a.source != CredentialSource::Environment || &a.source_name != source {
                    status.verification = Verification::IdentityConflict;
                    status.error_class = Some("environmentIdentityMismatch".into());
                } else {
                    status.identity_assurance = "verifiedIdentity".into();
                }
            } else if a.source == CredentialSource::Environment {
                status.verification = Verification::IdentityConflict;
                status.error_class = Some("environmentIdentityMismatch".into());
            }
        }
        _ => {
            status.verification = Verification::IdentityConflict;
            status.error_class = Some("activeAccountAmbiguous".into());
        }
    }
    status.logged_in = status.verification == Verification::Verified;
    status.accounts = accounts;
}
/// A public user code is accepted only from this child process's known prompt. Clipboard is never read.
pub fn parse_user_code(output: &str) -> Option<String> {
    let clean = strip_ansi(output);
    clean
        .lines()
        .filter(|l| l.to_ascii_lowercase().contains("one-time code"))
        .find_map(|line| {
            line.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                .find_map(|word| {
                    let b = word.as_bytes();
                    (b.len() == 9
                        && b[4] == b'-'
                        && b.iter()
                            .enumerate()
                            .all(|(i, b)| i == 4 || b.is_ascii_alphanumeric()))
                    .then(|| word.to_ascii_uppercase())
                })
        })
}
pub fn parse_login_identity(output: &str) -> Option<String> {
    strip_ansi(output).lines().rev().find_map(|line| {
        let line = line.trim();
        let name = line
            .strip_prefix("✓ Logged in as ")
            .or_else(|| line.strip_prefix("✔ Logged in as "))?
            .trim();
        valid_login(name).then(|| name.to_string())
    })
}
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::new();
    let mut escape = false;
    let mut csi = false;
    for c in text.chars() {
        if escape {
            if c == '[' && !csi {
                csi = true;
                continue;
            }
            if !csi || ('@'..='~').contains(&c) {
                escape = false;
                csi = false;
            }
            continue;
        }
        if c == '\u{1b}' {
            escape = true;
            continue;
        }
        if !c.is_control() || c == '\n' || c == '\r' || c == '\t' {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(active: bool, state: &str, error: &str, source: &str) -> serde_json::Value {
        serde_json::json!({"host":HOST,"login":"alice","active":active,"state":state,"error":error,"tokenSource":source})
    }
    #[test]
    fn json_exit_zero_is_not_success() {
        let j=serde_json::json!({"hosts":{HOST:[sample(true,"error","HTTP 401: Bad credentials","keyring")]}}).to_string();
        let mut s = GhCliStatus::empty();
        apply_accounts(&mut s, parse_accounts(&j).unwrap());
        assert_eq!(s.verification, Verification::InvalidCredential);
        assert!(!s.logged_in);
        assert_eq!(s.login.as_deref(), Some("alice"));
    }
    #[test]
    fn nonactive_success_cannot_mask_active_timeout() {
        let j=serde_json::json!({"hosts":{HOST:[sample(false,"success","","keyring"),sample(true,"timeout","","keyring")]}}).to_string();
        let mut s = GhCliStatus::empty();
        apply_accounts(&mut s, parse_accounts(&j).unwrap());
        assert_eq!(s.verification, Verification::UnknownNetwork);
        assert!(!s.logged_in);
    }
    #[test]
    fn environment_priority_and_mismatch() {
        assert_eq!(environment_source(true, true).as_deref(), Some("GH_TOKEN"));
        let j = serde_json::json!({"hosts":{HOST:[sample(true,"success","","GITHUB_TOKEN")]}})
            .to_string();
        let mut s = GhCliStatus::empty();
        s.environment_source = Some("GH_TOKEN".into());
        apply_accounts(&mut s, parse_accounts(&j).unwrap());
        assert_eq!(s.verification, Verification::IdentityConflict);
    }
    #[test]
    fn unknown_schema_and_host_rejected() {
        assert!(parse_accounts(r#"{"hosts":{"github.com":[{"login":"alice"}]}}"#).is_err());
        let mut a = sample(true, "success", "", "keyring");
        a["host"] = "evil.example".into();
        assert!(parse_accounts(&serde_json::json!({"hosts":{HOST:[a]}}).to_string()).is_err());
    }
    #[test]
    fn diagnostics_are_allowlisted() {
        for (raw, class) in [
            ("HTTP 403 ghp_CANARY", "accessRestricted"),
            ("proxy https://a:secret@localhost", "proxy"),
            ("x509 ghp_CANARY", "tls"),
            ("random secret", "unknown"),
        ] {
            assert_eq!(classify_error(raw), class);
        }
    }
    #[test]
    fn gh_config_priority() {
        assert_eq!(
            config_root(Some("gh-dir"), Some("xdg"), Some("app"), Some("user"), true),
            Some(PathBuf::from("gh-dir"))
        );
        assert_eq!(
            config_root(None, Some("xdg"), Some("app"), Some("user"), true),
            Some(PathBuf::from("xdg").join("gh"))
        );
        assert_eq!(
            config_root(None, None, Some("app"), Some("user"), true),
            Some(PathBuf::from("app").join("GitHub CLI"))
        );
        assert_eq!(
            config_root(None, None, Some("app"), Some("user"), false),
            Some(PathBuf::from("user").join(".config/gh"))
        );
        assert!(config_root(None, None, None, None, false).is_none());
    }
    #[test]
    fn code_requires_prompt() {
        assert_eq!(parse_user_code("old clipboard ABCD-1234"), None);
        assert_eq!(
            parse_user_code("! First copy your one-time code: \u{1b}[1mABCD-1234\u{1b}[0m"),
            Some("ABCD-1234".into())
        );
        assert_eq!(
            parse_user_code("! One-time code (ABCD-1234) copied to clipboard"),
            Some("ABCD-1234".into())
        );
        assert_eq!(parse_user_code("! one-time code ghp_CANARY"), None);
    }
    #[test]
    fn exact_versions_only() {
        assert_eq!(
            parse_version("gh version 2.106.0 (2026-11-25)"),
            Some("2.106.0".into())
        );
        assert!(supported("2.105.0"));
        assert!(!supported("2.107.0"));
        assert!(parse_version("gh version 2.106.0-dev").is_none());
    }
    #[test]
    fn identity_rejects_credential_shapes_and_accepts_bots() {
        assert!(valid_login("github-actions[bot]"));
        assert!(!valid_login("ghp_SYNTHETIC_CANARY"));
        assert!(!valid_login("alice\nAuthorization: token secret"));
    }
    #[test]
    fn login_completion_requires_owned_success_prompt() {
        assert_eq!(parse_login_identity("! Failed to log in as alice"), None);
        assert_eq!(
            parse_login_identity(
                "✓ Logged in as bob\n! You were already logged in to this account"
            ),
            Some("bob".into())
        );
        assert_eq!(
            parse_login_identity("✓ Logged in as ghp_SYNTHETIC_CANARY"),
            None
        );
    }
}
