use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop};

use super::{AuthError, AuthResult};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GitHubUser {
    pub id: String,
    pub login: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    pub organizations: bool,
    pub upload_public_key: bool,
}

impl Capabilities {
    pub fn from_scopes(scopes: &[String]) -> Self {
        let has = |scope: &str| scopes.iter().any(|s| s == scope);
        Self {
            organizations: has("read:org") || has("write:org") || has("admin:org") || has("user"),
            upload_public_key: has("write:public_key") || has("admin:public_key"),
        }
    }
}

/// Serialize only inside secure_store, never derive Debug or return this over IPC.
#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Credential {
    pub schema_version: u32,
    pub connection_id: String,
    pub revision: u64,
    pub client_id: String,
    pub host: String,
    pub user_id: String,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub scopes: Vec<String>,
    pub issued_at: i64,
    pub expires_at: Option<i64>,
    pub refresh_expires_at: Option<i64>,
}

impl Credential {
    pub fn validate(&self) -> AuthResult<()> {
        if self.schema_version != 1
            || self.host != super::HOST
            || uuid::Uuid::parse_str(&self.connection_id).is_err()
            || self.revision == 0
            || self.client_id.is_empty()
            || self.client_id.len() > 160
            || self.user_id.is_empty()
            || !self.user_id.bytes().all(|c| c.is_ascii_digit())
            || self.access_token.is_empty()
            || self.access_token.len() > 4096
            || self
                .refresh_token
                .as_ref()
                .is_some_and(|t| t.is_empty() || t.len() > 4096)
            || self.scopes.len() > 64
            || self.scopes.iter().any(|s| s.len() > 80 || !s.is_ascii())
        {
            return Err(AuthError::protocol());
        }
        Ok(())
    }
    pub fn needs_refresh(&self, now: i64) -> bool {
        now < self.issued_at.saturating_sub(60)
            || self
                .expires_at
                .is_some_and(|expiry| expiry <= now.saturating_add(60))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionState {
    NeedsVerification,
    Connected,
    Limited,
    NeedsReconnect,
    SavePending,
    DisconnectPending,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Connection {
    pub id: String,
    pub client_id: String,
    pub user: GitHubUser,
    pub scopes: Vec<String>,
    pub revision: u64,
    pub credential_key: String,
    pub workspace_ids: Vec<String>,
    pub state: ConnectionState,
    pub last_verified_at: Option<i64>,
    pub expires_at: Option<i64>,
    pub refresh_pending: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionSummary {
    pub id: String,
    pub user: GitHubUser,
    pub capabilities: Capabilities,
    pub scopes: Vec<String>,
    pub state: ConnectionState,
    pub bound: bool,
    pub binding_count: usize,
    pub last_verified_at: Option<i64>,
    pub expires_at: Option<i64>,
    pub matches_build: bool,
}

impl Connection {
    pub fn summary(&self, workspace: &str, client_id: Option<&str>) -> ConnectionSummary {
        ConnectionSummary {
            id: self.id.clone(),
            user: self.user.clone(),
            capabilities: Capabilities::from_scopes(&self.scopes),
            scopes: self.scopes.clone(),
            state: self.state.clone(),
            bound: self.workspace_ids.iter().any(|id| id == workspace),
            binding_count: self.workspace_ids.len(),
            last_verified_at: self.last_verified_at,
            expires_at: self.expires_at,
            matches_build: client_id == Some(self.client_id.as_str()),
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AttemptPhase {
    RequestingCode,
    AwaitingUser,
    CheckingIdentity,
    AwaitingConfirmation,
    Committing,
    Connected,
    Cancelled,
    Expired,
    Denied,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttemptView {
    pub id: String,
    pub phase: AttemptPhase,
    pub user_code: Option<String>,
    pub verification_uri: Option<String>,
    pub expires_at: Option<i64>,
    pub user: Option<GitHubUser>,
    pub error: Option<AuthError>,
    pub connection_id: Option<String>,
    pub version: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scopes_are_capabilities_not_exact_string_equality() {
        let c = Capabilities::from_scopes(&[
            "read:org".into(),
            "write:public_key".into(),
            "offline_access".into(),
        ]);
        assert!(c.organizations && c.upload_public_key);
        let c = Capabilities::from_scopes(&["admin:org".into(), "admin:public_key".into()]);
        assert!(c.organizations && c.upload_public_key);
        let c = Capabilities::from_scopes(&["repo".into(), "gist".into()]);
        assert!(!c.organizations && !c.upload_public_key);
    }
}
