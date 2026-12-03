use serde::Serialize;
use std::sync::Arc;

use super::{
    catalog::{KeyOperation, Repository},
    manager::{AuthManager, SessionLease},
    models::*,
    protocol::{public_fingerprint, GitHubHttp, OrganizationPage},
    AuthError, AuthResult,
};

struct ConnectionUse {
    connection: Connection,
    credential: Credential,
    repository: Arc<Repository>,
    _serial: tokio::sync::OwnedMutexGuard<()>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyOutcome {
    pub operation_id: String,
    pub outcome: String,
    pub account: GitHubUser,
    pub fingerprint: String,
    pub error: Option<AuthError>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryOutcome {
    pub recovered: usize,
    pub unavailable: usize,
}

async fn blocking<T: Send + 'static>(
    lease: &SessionLease,
    action: impl FnOnce() -> AuthResult<T> + Send + 'static,
) -> AuthResult<T> {
    lease
        .run(async move {
            tokio::task::spawn_blocking(action)
                .await
                .map_err(|_| AuthError::storage())?
        })
        .await
}

fn next_revision(repository: &Repository, connection: &Connection) -> AuthResult<u64> {
    let snapshot = repository.snapshot()?;
    snapshot
        .pending
        .iter()
        .filter(|p| p.connection_id == connection.id)
        .map(|p| p.revision)
        .chain(std::iter::once(connection.revision))
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(AuthError::catalog)
}

fn ready_state(scopes: &[String]) -> ConnectionState {
    let caps = Capabilities::from_scopes(scopes);
    if caps.organizations && caps.upload_public_key {
        ConnectionState::Connected
    } else {
        ConnectionState::Limited
    }
}

async fn commit_refresh(
    lease: &SessionLease,
    repository: &Arc<Repository>,
    old: &Connection,
    credential: Credential,
) -> AuthResult<(Connection, Credential)> {
    let mut updated = old.clone();
    updated.revision = credential.revision;
    updated.credential_key = super::catalog::credential_key(&old.id, credential.revision);
    updated.scopes = credential.scopes.clone();
    updated.expires_at = credential.expires_at;
    updated.state = ready_state(&credential.scopes);
    updated.last_verified_at = Some(super::unix_now());
    updated.refresh_pending = false;
    let committed = updated.clone();
    let previous = old.revision;
    let commit_repo = repository.clone();
    let commit_lease = lease.clone();
    blocking(lease, move || {
        commit_lease.commit(|| commit_repo.activate(committed.clone(), Some(previous)))
    })
    .await?;
    let cleanup_repo = repository.clone();
    let _ = blocking(lease, move || cleanup_repo.cleanup_unused()).await;
    Ok((updated, credential))
}

async fn persist_refreshed(
    manager: &Arc<AuthManager>,
    lease: &SessionLease,
    repository: &Arc<Repository>,
    connection: &Connection,
    next: Credential,
) -> AuthResult<(Connection, Credential)> {
    let stage_repo = repository.clone();
    let (next, saved) = blocking(lease, move || {
        let saved = stage_repo.retry_stage(&next, true);
        Ok((next, saved))
    })
    .await?;
    if saved.is_err() {
        manager.remember_refresh_save(lease, connection.revision, next)?;
        return Err(AuthError::new(
            "OAUTH_SAVE_RETRY_REQUIRED",
            "新凭据已签发，但系统保存未完成；保持解锁并点击验证连接，可重试保存，无需再次授权",
        ));
    }
    commit_refresh(lease, repository, connection, next).await
}

async fn recover_refresh(
    manager: &Arc<AuthManager>,
    lease: &SessionLease,
    http: &GitHubHttp,
    repository: &Arc<Repository>,
    connection: &Connection,
) -> AuthResult<(Connection, Credential)> {
    if let Some(candidate) = manager.take_refresh_save(lease, connection)? {
        if candidate.needs_refresh(super::unix_now()) {
            return Err(AuthError::reconnect());
        }
        return persist_refreshed(manager, lease, repository, connection, candidate).await;
    }
    let pending = repository
        .snapshot()?
        .pending
        .into_iter()
        .filter(|p| {
            p.connection_id == connection.id && p.refresh && p.revision > connection.revision
        })
        .max_by_key(|p| p.revision)
        .ok_or_else(AuthError::reconnect)?;
    let read_repo = repository.clone();
    let key = pending.key;
    let candidate = blocking(lease, move || read_repo.staged_credential(&key)).await?;
    if candidate.user_id != connection.user.id
        || candidate.client_id != connection.client_id
        || candidate.needs_refresh(super::unix_now())
    {
        return Err(AuthError::reconnect());
    }
    let identity = lease.run(http.whoami(&candidate.access_token)).await?;
    if identity.id != connection.user.id {
        return Err(AuthError::reconnect());
    }
    commit_refresh(lease, repository, connection, candidate).await
}

async fn refresh(
    manager: &Arc<AuthManager>,
    lease: &SessionLease,
    http: &GitHubHttp,
    repository: &Arc<Repository>,
    connection: &Connection,
    credential: Credential,
) -> AuthResult<(Connection, Credential)> {
    let token = credential
        .refresh_token
        .as_deref()
        .ok_or_else(AuthError::reconnect)?;
    if credential
        .refresh_expires_at
        .is_none_or(|t| t <= super::unix_now())
    {
        return Err(AuthError::reconnect());
    }
    let mark_repo = repository.clone();
    let id = connection.id.clone();
    let revision = connection.revision;
    blocking(lease, move || mark_repo.mark_refresh(&id, revision)).await?;
    let pair = lease.run(http.refresh(token)).await?;
    let user = lease.run(http.whoami(&pair.access)).await?;
    if user.id != connection.user.id {
        return Err(AuthError::new(
            "OAUTH_ACCOUNT_MISMATCH",
            "刷新后的账号与原连接不符，请重新连接",
        ));
    }
    let next = pair.into_credential(
        connection.id.clone(),
        next_revision(repository, connection)?,
        connection.client_id.clone(),
        user.id,
    );
    persist_refreshed(manager, lease, repository, connection, next).await
}

impl AuthManager {
    async fn acquire(
        self: &Arc<Self>,
        lease: &SessionLease,
        http: &GitHubHttp,
        id: &str,
        require_bound: bool,
    ) -> AuthResult<ConnectionUse> {
        let repository = self.repository(lease).await?;
        let serial = self.connection_lock(id)?.lock_owned().await;
        lease.check()?;
        let mut connection = repository
            .snapshot()?
            .connections
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(AuthError::invalid)?;
        if connection.state == ConnectionState::DisconnectPending {
            return Err(AuthError::new(
                "OAUTH_DISCONNECT_PENDING",
                "此连接已停用，等待完成凭据清理",
            ));
        }
        if Some(connection.client_id.as_str()) != self.client_id() {
            return Err(AuthError::new(
                "OAUTH_CLIENT_CHANGED",
                "此连接属于另一 OAuth App，请使用对应构建或重新连接",
            ));
        }
        if require_bound && !connection.workspace_ids.contains(&lease.workspace_id) {
            return Err(AuthError::new(
                "OAUTH_NOT_BOUND",
                "请先将此 GitHub 账号连接到当前工作空间",
            ));
        }
        let (mut credential, refreshed) = if connection.refresh_pending {
            let (new_connection, credential) =
                recover_refresh(self, lease, http, &repository, &connection).await?;
            connection = new_connection;
            (credential, true)
        } else {
            if connection.state == ConnectionState::NeedsReconnect {
                return Err(AuthError::reconnect());
            }
            let native_repo = repository.clone();
            let stored = connection.clone();
            let credential = blocking(lease, move || native_repo.credential(&stored)).await?;
            if credential.needs_refresh(super::unix_now()) {
                let (new_connection, credential) =
                    refresh(self, lease, http, &repository, &connection, credential).await?;
                connection = new_connection;
                (credential, true)
            } else {
                (credential, false)
            }
        };
        let checked = lease.run(http.whoami(&credential.access_token)).await;
        let user = match checked {
            Ok(user) => user,
            Err(error) if error.code == "OAUTH_UNAUTHORIZED" && !refreshed => {
                let (new_connection, new_credential) =
                    refresh(self, lease, http, &repository, &connection, credential).await?;
                connection = new_connection;
                credential = new_credential;
                lease.run(http.whoami(&credential.access_token)).await?
            }
            Err(error) => return Err(error),
        };
        if user.id != connection.user.id {
            return Err(AuthError::new(
                "OAUTH_ACCOUNT_MISMATCH",
                "此凭据对应的 GitHub 账号与连接记录不符，请重新连接",
            ));
        }
        connection.user = user;
        connection.scopes = credential.scopes.clone();
        connection.expires_at = credential.expires_at;
        connection.state = ready_state(&credential.scopes);
        connection.last_verified_at = Some(super::unix_now());
        let updated = connection.clone();
        let update_repo = repository.clone();
        let commit_lease = lease.clone();
        blocking(lease, move || {
            commit_lease.commit(|| {
                update_repo.transaction(|catalog| {
                    let target = catalog
                        .connections
                        .iter_mut()
                        .find(|c| {
                            c.id == updated.id
                                && c.revision == updated.revision
                                && c.state != ConnectionState::DisconnectPending
                        })
                        .ok_or_else(AuthError::stale)?;
                    *target = updated.clone();
                    Ok(())
                })
            })
        })
        .await?;
        Ok(ConnectionUse {
            connection,
            credential,
            repository,
            _serial: serial,
        })
    }

    pub async fn verify(
        self: &Arc<Self>,
        lease: SessionLease,
        http: GitHubHttp,
        id: &str,
    ) -> AuthResult<ConnectionSummary> {
        let usage = self.acquire(&lease, &http, id, true).await?;
        Ok(usage
            .connection
            .summary(&lease.workspace_id, self.client_id()))
    }

    pub async fn bind(
        self: &Arc<Self>,
        lease: SessionLease,
        http: GitHubHttp,
        id: &str,
        expected_user: &str,
    ) -> AuthResult<ConnectionSummary> {
        let mut usage = self.acquire(&lease, &http, id, false).await?;
        if usage.connection.user.id != expected_user {
            return Err(AuthError::stale());
        }
        if !usage.connection.workspace_ids.contains(&lease.workspace_id) {
            usage
                .connection
                .workspace_ids
                .push(lease.workspace_id.clone());
        }
        let repo = usage.repository.clone();
        let connection = usage.connection.clone();
        let guarded = lease.clone();
        blocking(&lease, move || {
            guarded.commit(|| {
                repo.transaction(|catalog| {
                    let target = catalog
                        .connections
                        .iter_mut()
                        .find(|c| {
                            c.id == connection.id
                                && c.revision == connection.revision
                                && c.state != ConnectionState::DisconnectPending
                        })
                        .ok_or_else(AuthError::stale)?;
                    *target = connection.clone();
                    Ok(())
                })
            })
        })
        .await?;
        Ok(usage
            .connection
            .summary(&lease.workspace_id, self.client_id()))
    }

    pub async fn disconnect(
        self: &Arc<Self>,
        lease: SessionLease,
        id: &str,
        device: bool,
    ) -> AuthResult<()> {
        let repository = self.repository(&lease).await?;
        let _serial = self.connection_lock(id)?.lock_owned().await;
        lease.check()?;
        self.discard_refresh_save(id)?;
        let id = id.to_string();
        if device {
            blocking(&lease, move || repository.disconnect(&id)).await
        } else {
            let workspace = lease.workspace_id.clone();
            let guarded = lease.clone();
            blocking(&lease, move || {
                guarded.commit(|| {
                    repository.transaction(|catalog| {
                        let c = catalog
                            .connections
                            .iter_mut()
                            .find(|c| c.id == id)
                            .ok_or_else(AuthError::invalid)?;
                        c.workspace_ids.retain(|w| w != &workspace);
                        Ok(())
                    })
                })
            })
            .await
        }
    }

    pub async fn organizations(
        self: &Arc<Self>,
        lease: SessionLease,
        http: GitHubHttp,
        id: &str,
        page: u32,
    ) -> AuthResult<OrganizationPage> {
        let usage = self.acquire(&lease, &http, id, true).await?;
        if !Capabilities::from_scopes(&usage.credential.scopes).organizations {
            return Err(AuthError::new(
                "OAUTH_ORGANIZATION_SCOPE_REQUIRED",
                "此连接没有读取组织的权限，请重新授权",
            ));
        }
        lease
            .run(http.organizations(&usage.credential.access_token, page))
            .await
    }

    pub async fn upload_key(
        self: &Arc<Self>,
        lease: SessionLease,
        http: GitHubHttp,
        id: &str,
        expected_user: &str,
        expected_fingerprint: &str,
        key: String,
        title: String,
        mut operation_id: String,
        retry_after_operation_id: Option<String>,
    ) -> AuthResult<KeyOutcome> {
        if uuid::Uuid::parse_str(&operation_id).is_err()
            || title.trim().is_empty()
            || title.len() > 255
            || title.chars().any(char::is_control)
        {
            return Err(AuthError::invalid());
        }
        let fingerprint = public_fingerprint(&key)?;
        if fingerprint != expected_fingerprint {
            return Err(AuthError::new(
                "OAUTH_PUBLIC_KEY_CHANGED",
                "公钥与已确认的指纹不一致，请重新核对后上传",
            ));
        }
        let usage = self.acquire(&lease, &http, id, true).await?;
        if usage.connection.user.id != expected_user {
            return Err(AuthError::stale());
        }
        if !Capabilities::from_scopes(&usage.credential.scopes).upload_public_key {
            return Err(AuthError::new(
                "OAUTH_PUBLIC_KEY_SCOPE_REQUIRED",
                "此连接没有添加 SSH 公钥的权限，请重新授权",
            ));
        }
        let snapshot = usage.repository.snapshot()?;
        let exact = snapshot
            .key_operations
            .iter()
            .find(|o| o.id == operation_id)
            .cloned();
        let same_operation = |o: &&KeyOperation| {
            o.connection_id == id
                && o.user_id == expected_user
                && o.workspace_id == lease.workspace_id
                && o.fingerprint == fingerprint
        };
        let outstanding = snapshot
            .key_operations
            .iter()
            .filter(same_operation)
            .find(|o| o.outcome == "unknown")
            .cloned();
        let mut supersede = None;
        let existing = if exact.is_some() {
            exact
        } else if let Some(previous_id) = retry_after_operation_id.as_ref() {
            let previous = snapshot
                .key_operations
                .iter()
                .filter(same_operation)
                .find(|o| &o.id == previous_id && o.outcome == "unknown")
                .ok_or_else(AuthError::invalid)?;
            if previous.id == operation_id {
                return Err(AuthError::invalid());
            }
            supersede = Some(previous.id.clone());
            None
        } else {
            outstanding
        };
        if let Some(existing) = &existing {
            if existing.connection_id != id
                || existing.user_id != expected_user
                || existing.workspace_id != lease.workspace_id
                || existing.fingerprint != fingerprint
            {
                return Err(AuthError::invalid());
            }
            operation_id = existing.id.clone();
            if matches!(existing.outcome.as_str(), "created" | "alreadyPresent") {
                return Ok(KeyOutcome {
                    operation_id,
                    outcome: existing.outcome.clone(),
                    account: usage.connection.user,
                    fingerprint,
                    error: None,
                });
            }
        }
        if existing.is_none() {
            let intent = KeyOperation {
                id: operation_id.clone(),
                connection_id: id.into(),
                user_id: expected_user.into(),
                workspace_id: lease.workspace_id.clone(),
                fingerprint: fingerprint.clone(),
                created_at: super::unix_now(),
                outcome: "unknown".into(),
            };
            let repository = usage.repository.clone();
            let guarded = lease.clone();
            blocking(&lease, move || {
                guarded.commit(|| {
                    repository.transaction(|catalog| {
                        if let Some(previous_id) = &supersede {
                            let previous = catalog
                                .key_operations
                                .iter_mut()
                                .find(|o| &o.id == previous_id && o.outcome == "unknown")
                                .ok_or_else(AuthError::stale)?;
                            previous.outcome = "supersededByUser".into();
                        }
                        // Keep unresolved writes; prune only acknowledged old results.
                        if catalog.key_operations.len() >= 512 {
                            catalog.key_operations.retain(|o| {
                                o.outcome == "unknown" || o.created_at > super::unix_now() - 86400
                            });
                        }
                        if catalog.key_operations.len() >= 1024 {
                            return Err(AuthError::busy());
                        }
                        catalog.key_operations.push(intent.clone());
                        Ok(())
                    })
                })
            })
            .await?;
        }
        // An operation ID with unknown outcome only reconciles. It is never
        // used as a pretend GitHub idempotency key to blindly repeat a POST.
        let write = if existing.is_none() {
            lease
                .run(http.add_public_key(&usage.credential.access_token, &key, title.trim()))
                .await
        } else {
            Err(AuthError::new(
                "OAUTH_WRITE_UNKNOWN",
                "正在核对上次公钥上传结果",
            ))
        };
        let (outcome, error) = match write {
            Ok(()) => ("created", None),
            Err(error) => {
                lease.check()?;
                let mut page = 1;
                let mut found = false;
                loop {
                    match lease
                        .run(http.key_exists_page(
                            &usage.credential.access_token,
                            &fingerprint,
                            page,
                        ))
                        .await
                    {
                        Ok((true, _)) => {
                            found = true;
                            break;
                        }
                        Ok((false, Some(next))) => page = next,
                        Ok((false, None)) => break,
                        Err(_) => break,
                    }
                }
                if found {
                    ("alreadyPresent", None)
                } else {
                    ("unknown", Some(error))
                }
            }
        };
        let record_id = operation_id.clone();
        let result = outcome.to_string();
        let repo = usage.repository.clone();
        let guarded = lease.clone();
        blocking(&lease, move || {
            guarded.commit(|| {
                repo.transaction(|catalog| {
                    let op = catalog
                        .key_operations
                        .iter_mut()
                        .find(|o| o.id == record_id)
                        .ok_or_else(AuthError::invalid)?;
                    op.outcome = result.clone();
                    Ok(())
                })
            })
        })
        .await?;
        Ok(KeyOutcome {
            operation_id,
            outcome: outcome.into(),
            account: usage.connection.user,
            fingerprint,
            error,
        })
    }

    pub async fn recover_connections(
        self: &Arc<Self>,
        lease: SessionLease,
        http: GitHubHttp,
    ) -> AuthResult<RecoveryOutcome> {
        let repository = self.repository(&lease).await?;
        let mut result = RecoveryOutcome {
            recovered: 0,
            unavailable: 0,
        };
        let snapshot = repository.snapshot()?;
        for connection in snapshot.connections.iter().filter(|c| c.refresh_pending) {
            match self.acquire(&lease, &http, &connection.id, false).await {
                Ok(_) => result.recovered += 1,
                Err(_) => {
                    lease.check()?;
                    result.unavailable += 1;
                }
            }
        }
        let search_repo = repository.clone();
        let keys = blocking(&lease, move || search_repo.orphan_keys()).await?;
        let mut candidates = Vec::new();
        for key in keys {
            let read_repo = repository.clone();
            match blocking(&lease, move || read_repo.staged_credential(&key)).await {
                Ok(credential) => candidates.push(credential),
                Err(_) => {
                    lease.check()?;
                    result.unavailable += 1;
                }
            }
        }
        candidates.sort_by(|a, b| {
            b.issued_at
                .cmp(&a.issued_at)
                .then_with(|| b.revision.cmp(&a.revision))
        });
        for candidate in candidates {
            let _serial = self
                .connection_lock(&candidate.connection_id)?
                .lock_owned()
                .await;
            if repository.snapshot()?.connections.iter().any(|c| {
                c.id == candidate.connection_id
                    || (c.client_id == candidate.client_id && c.user.id == candidate.user_id)
            }) {
                continue;
            }
            if candidate.needs_refresh(super::unix_now()) {
                result.unavailable += 1;
                continue;
            }
            let user = match lease.run(http.whoami(&candidate.access_token)).await {
                Ok(user) if user.id == candidate.user_id => user,
                _ => {
                    lease.check()?;
                    result.unavailable += 1;
                    continue;
                }
            };
            let connection = Connection {
                id: candidate.connection_id.clone(),
                client_id: candidate.client_id.clone(),
                user,
                scopes: candidate.scopes.clone(),
                revision: candidate.revision,
                credential_key: super::catalog::credential_key(
                    &candidate.connection_id,
                    candidate.revision,
                ),
                workspace_ids: vec![],
                state: ready_state(&candidate.scopes),
                last_verified_at: Some(super::unix_now()),
                expires_at: candidate.expires_at,
                refresh_pending: false,
            };
            let recovered_repo = repository.clone();
            let guarded = lease.clone();
            blocking(&lease, move || {
                guarded.commit(|| recovered_repo.adopt_recovered(connection.clone()))
            })
            .await?;
            result.recovered += 1;
        }
        Ok(result)
    }

    pub async fn cleanup(
        self: &Arc<Self>,
        lease: SessionLease,
        include_orphans: bool,
    ) -> AuthResult<usize> {
        let repository = self.repository(&lease).await?;
        let snapshot = repository.snapshot()?;
        let mut removed = 0;
        for pending in snapshot.pending.iter().filter(|p| !p.refresh) {
            let _serial = self
                .connection_lock(&pending.connection_id)?
                .lock_owned()
                .await;
            if repository
                .snapshot()?
                .pending
                .iter()
                .any(|p| p.key == pending.key && !p.refresh)
            {
                let repo = repository.clone();
                let key = pending.key.clone();
                blocking(&lease, move || repo.abandon(&key)).await?;
                removed += 1;
            }
        }
        if include_orphans {
            let search = repository.clone();
            let keys = blocking(&lease, move || search.orphan_keys()).await?;
            for key in keys {
                let Some((id, _)) = key.rsplit_once('.') else {
                    continue;
                };
                let _serial = self.connection_lock(id)?.lock_owned().await;
                let repo = repository.clone();
                blocking(&lease, move || {
                    repo.queue_orphan_cleanup(&key)?;
                    repo.abandon(&key)
                })
                .await?;
                removed += 1;
            }
        }
        let repo = repository.clone();
        removed += blocking(&lease, move || repo.cleanup_unused()).await?;
        for connection in snapshot
            .connections
            .iter()
            .filter(|c| c.state == ConnectionState::DisconnectPending)
        {
            let _serial = self.connection_lock(&connection.id)?.lock_owned().await;
            let repo = repository.clone();
            let id = connection.id.clone();
            blocking(&lease, move || repo.disconnect(&id)).await?;
            removed += 1;
        }
        Ok(removed)
    }
}
