use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

use super::{
    catalog::Repository,
    models::*,
    protocol::{GitHubHttp, PollResult, TokenPair},
    secure_store::NativeStore,
    AuthError, AuthResult,
};

type SessionGuard = dyn Fn(&mut dyn FnMut() -> AuthResult<()>) -> AuthResult<()> + Send + Sync;

/// The guard checks the live workspace/epoch under the vault mutex. Callbacks
/// may commit bounded, nonsecret metadata, never await network/native storage.
#[derive(Clone)]
pub struct SessionLease {
    pub workspace_id: String,
    pub epoch: u64,
    pub config_root: PathBuf,
    guard: Arc<SessionGuard>,
    cancellation: Arc<tokio::sync::Notify>,
}

impl SessionLease {
    pub fn new(
        workspace_id: String,
        epoch: u64,
        config_root: PathBuf,
        guard: Arc<SessionGuard>,
        cancellation: Arc<tokio::sync::Notify>,
    ) -> Self {
        Self {
            workspace_id,
            epoch,
            config_root,
            guard,
            cancellation,
        }
    }
    pub fn check(&self) -> AuthResult<()> {
        (self.guard)(&mut || Ok(()))
    }
    pub fn commit(&self, mut operation: impl FnMut() -> AuthResult<()>) -> AuthResult<()> {
        (self.guard)(&mut operation)
    }
    pub async fn run<T>(
        &self,
        future: impl std::future::Future<Output = AuthResult<T>>,
    ) -> AuthResult<T> {
        let cancelled = self.cancellation.notified();
        tokio::pin!(cancelled);
        cancelled.as_mut().enable();
        self.check()?;
        tokio::select! {
            biased;
            _ = &mut cancelled => Err(AuthError::stale()),
            result = future => { self.check()?; result }
        }
    }
}

struct AttemptState {
    view: AttemptView,
    pending: Option<(TokenPair, GitHubUser)>,
    confirm_until: Option<Instant>,
}

struct Attempt {
    request_id: String,
    lease: SessionLease,
    target: Option<String>,
    created: Instant,
    cancelled: AtomicBool,
    state: Mutex<AttemptState>,
    task: Mutex<Option<tokio::task::AbortHandle>>,
}

struct PendingRefreshSave {
    credential: Credential,
    workspace_id: String,
    epoch: u64,
    previous_revision: u64,
    expires: Instant,
}

impl Attempt {
    fn check(&self) -> AuthResult<()> {
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(AuthError::stale());
        }
        self.lease.check()
    }
    fn view(&self) -> AuthResult<AttemptView> {
        self.state
            .lock()
            .map(|s| s.view.clone())
            .map_err(|_| AuthError::busy())
    }
    fn update(&self, update: impl FnOnce(&mut AttemptState)) -> AuthResult<()> {
        self.check()?;
        let mut state = self.state.lock().map_err(|_| AuthError::busy())?;
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(AuthError::stale());
        }
        update(&mut state);
        state.view.version += 1;
        Ok(())
    }
    fn fail(&self, error: AuthError) {
        if let Ok(mut state) = self.state.lock() {
            if terminal(&state.view.phase) {
                return;
            }
            state.pending = None;
            state.view.user_code = None;
            state.view.phase = match error.code.as_str() {
                "OAUTH_DEVICE_EXPIRED" => AttemptPhase::Expired,
                "OAUTH_DENIED" => AttemptPhase::Denied,
                "OAUTH_STALE_SESSION" | "OAUTH_LOCKED" => AttemptPhase::Cancelled,
                _ => AttemptPhase::Failed,
            };
            state.view.error = Some(error);
            state.view.version += 1;
        }
    }
    fn invalidate(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Ok(task) = self.task.lock() {
            if let Some(task) = task.as_ref() {
                task.abort();
            }
        }
        if let Ok(mut state) = self.state.lock() {
            state.pending = None;
            if !terminal(&state.view.phase) {
                state.view.phase = AttemptPhase::Cancelled;
                state.view.version += 1;
            }
            state.view.user_code = None;
            state.view.user = None;
        }
    }
}

fn terminal(phase: &AttemptPhase) -> bool {
    matches!(
        phase,
        AttemptPhase::Connected
            | AttemptPhase::Cancelled
            | AttemptPhase::Expired
            | AttemptPhase::Denied
            | AttemptPhase::Failed
    )
}

pub struct AuthManager {
    client_id: Option<String>,
    repository: Mutex<Option<(PathBuf, Arc<Repository>)>>,
    attempts: Mutex<HashMap<String, Arc<Attempt>>>,
    connection_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    cancellation: Arc<tokio::sync::Notify>,
    pending_refresh: Mutex<HashMap<String, PendingRefreshSave>>,
}

impl Default for AuthManager {
    fn default() -> Self {
        Self {
            client_id: super::client_id().map(str::to_owned),
            repository: Mutex::new(None),
            attempts: Mutex::new(HashMap::new()),
            connection_locks: Mutex::new(HashMap::new()),
            cancellation: Arc::new(tokio::sync::Notify::new()),
            pending_refresh: Mutex::new(HashMap::new()),
        }
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionsView {
    pub configured: bool,
    pub supported: bool,
    pub connections: Vec<ConnectionSummary>,
    pub pending_cleanup_count: usize,
    pub recoverable_attempts: usize,
}

impl AuthManager {
    #[cfg(test)]
    pub(crate) fn for_test(root: PathBuf, repository: Arc<Repository>) -> Arc<Self> {
        Arc::new(Self {
            client_id: Some("test-client".into()),
            repository: Mutex::new(Some((root.join("github-oauth"), repository))),
            ..Self::default()
        })
    }
    pub fn configured_client_id(&self) -> AuthResult<&str> {
        self.client_id.as_deref().ok_or_else(|| {
            AuthError::new(
                "OAUTH_NOT_CONFIGURED",
                "当前构建尚未配置 GitHub 登录，请先按创建指引配置 OAuth App Client ID",
            )
        })
    }
    pub fn client_id(&self) -> Option<&str> {
        self.client_id.as_deref()
    }
    pub fn invalidate_sessions(&self) {
        self.notify_session_revoked();
        self.clear_invalidated_sessions();
    }
    /// Notification only: never wait for the pending/attempt mutexes on the UI
    /// thread. The caller changes the session epoch before issuing this signal.
    pub(crate) fn notify_session_revoked(&self) {
        self.cancellation.notify_waiters();
    }
    /// Complete teardown may wait for bounded synchronous OAuth commits. Run
    /// this off the native system-lock callback and before acknowledging unlock UI.
    pub(crate) fn clear_invalidated_sessions(&self) {
        if let Ok(mut pending) = self.pending_refresh.lock() {
            pending.clear();
        }
        if let Ok(attempts) = self.attempts.lock() {
            for attempt in attempts.values() {
                attempt.invalidate();
            }
        }
    }
    pub fn cancellation_signal(&self) -> Arc<tokio::sync::Notify> {
        self.cancellation.clone()
    }

    pub fn remember_refresh_save(
        self: &Arc<Self>,
        lease: &SessionLease,
        previous_revision: u64,
        credential: Credential,
    ) -> AuthResult<()> {
        self.remember_refresh_save_for(
            lease,
            previous_revision,
            credential,
            Duration::from_secs(120),
        )
    }

    fn remember_refresh_save_for(
        self: &Arc<Self>,
        lease: &SessionLease,
        previous_revision: u64,
        credential: Credential,
        lifetime: Duration,
    ) -> AuthResult<()> {
        let id = credential.connection_id.clone();
        let expires = Instant::now() + lifetime;
        let mut value = Some(credential);
        lease.commit(|| {
            let credential = value.take().ok_or_else(AuthError::stale)?;
            let mut pending = self.pending_refresh.lock().map_err(|_| AuthError::busy())?;
            pending.retain(|_, p| p.expires > Instant::now());
            pending.insert(
                credential.connection_id.clone(),
                PendingRefreshSave {
                    credential,
                    workspace_id: lease.workspace_id.clone(),
                    epoch: lease.epoch,
                    previous_revision,
                    expires,
                },
            );
            Ok(())
        })?;
        // The timer owns no credentials and cannot keep the manager alive.
        // An older timer must not erase a later save retry for this connection.
        let manager = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep_until(tokio::time::Instant::from_std(expires)).await;
            if let Some(manager) = manager.upgrade() {
                if let Ok(mut pending) = manager.pending_refresh.lock() {
                    if pending.get(&id).is_some_and(|p| p.expires == expires) {
                        pending.remove(&id);
                    }
                }
            }
        });
        Ok(())
    }

    pub fn take_refresh_save(
        &self,
        lease: &SessionLease,
        connection: &Connection,
    ) -> AuthResult<Option<Credential>> {
        lease.check()?;
        let value = self
            .pending_refresh
            .lock()
            .map_err(|_| AuthError::busy())?
            .remove(&connection.id);
        Ok(value
            .filter(|p| {
                p.workspace_id == lease.workspace_id
                    && p.epoch == lease.epoch
                    && p.previous_revision == connection.revision
                    && p.expires > Instant::now()
            })
            .map(|p| p.credential))
    }

    #[cfg(test)]
    pub(crate) fn pending_refresh_count(&self) -> usize {
        self.pending_refresh.lock().unwrap().len()
    }

    pub(crate) fn discard_refresh_save(&self, id: &str) -> AuthResult<()> {
        self.pending_refresh
            .lock()
            .map_err(|_| AuthError::busy())?
            .remove(id);
        Ok(())
    }

    /// Invoked only after the existing reset confirmation and reauthentication.
    /// Retire old repository handles so a delayed stage cannot recreate secrets.
    pub fn reset_credentials(&self, config_root: &std::path::Path) -> AuthResult<()> {
        self.invalidate_sessions();
        let mut slot = self.repository.lock().map_err(|_| AuthError::busy())?;
        // An unconfigured build that has never saved OAuth data must not make
        // existing PAT-only users depend on a new system credential service.
        if self.client_id.is_none() && !config_root.join("github-oauth/index.json").exists() {
            *slot = None;
            return Ok(());
        }
        let repository = if let Some((_, repository)) = &*slot {
            repository.clone()
        } else {
            Arc::new(Repository::open(
                &config_root.join("github-oauth"),
                Arc::new(NativeStore::default()),
            )?)
        };
        repository.purge_owned_credentials()?;
        *slot = None;
        Ok(())
    }

    pub async fn repository(self: &Arc<Self>, lease: &SessionLease) -> AuthResult<Arc<Repository>> {
        lease.check()?;
        let manager = self.clone();
        let root = lease.config_root.join("github-oauth");
        let result = tokio::task::spawn_blocking(move || {
            let mut slot = manager.repository.lock().map_err(|_| AuthError::busy())?;
            if let Some((loaded, repository)) = &*slot {
                if *loaded != root {
                    return Err(AuthError::catalog());
                }
                return Ok(repository.clone());
            }
            let repository = Arc::new(Repository::open(&root, Arc::new(NativeStore::default()))?);
            *slot = Some((root, repository.clone()));
            Ok(repository)
        })
        .await
        .map_err(|_| AuthError::catalog())??;
        lease.check()?;
        Ok(result)
    }

    pub fn connection_lock(&self, id: &str) -> AuthResult<Arc<tokio::sync::Mutex<()>>> {
        let mut locks = self
            .connection_locks
            .lock()
            .map_err(|_| AuthError::busy())?;
        Ok(locks.entry(id.into()).or_default().clone())
    }

    pub async fn list(self: &Arc<Self>, lease: SessionLease) -> AuthResult<ConnectionsView> {
        let repository = self.repository(&lease).await?;
        let snapshot = repository.snapshot()?;
        lease.check()?;
        let pending_refresh = self.pending_refresh.lock().map_err(|_| AuthError::busy())?;
        Ok(ConnectionsView {
            configured: self.client_id.is_some(),
            supported: cfg!(any(windows, target_os = "macos", target_os = "linux")),
            connections: snapshot
                .connections
                .iter()
                .map(|c| {
                    let mut summary = c.summary(&lease.workspace_id, self.client_id());
                    if c.state != ConnectionState::DisconnectPending
                        && pending_refresh.get(&c.id).is_some_and(|p| {
                            p.previous_revision == c.revision
                                && p.epoch == lease.epoch
                                && p.workspace_id == lease.workspace_id
                                && p.expires > Instant::now()
                        })
                    {
                        summary.state = ConnectionState::SavePending;
                    }
                    summary
                })
                .collect(),
            pending_cleanup_count: snapshot.cleanup.len()
                + snapshot
                    .connections
                    .iter()
                    .filter(|c| c.state == ConnectionState::DisconnectPending)
                    .count()
                + snapshot.pending.iter().filter(|p| !p.refresh).count(),
            recoverable_attempts: snapshot.pending.len(),
        })
    }

    pub async fn start(
        self: &Arc<Self>,
        lease: SessionLease,
        http: GitHubHttp,
        request_id: String,
        target: Option<String>,
    ) -> AuthResult<AttemptView> {
        if uuid::Uuid::parse_str(&request_id).is_err() {
            return Err(AuthError::invalid());
        }
        self.configured_client_id()?;
        lease.check()?;
        let repository = self.repository(&lease).await?;
        if let Some(id) = &target {
            let snapshot = repository.snapshot()?;
            let connection = snapshot
                .connections
                .iter()
                .find(|c| &c.id == id)
                .ok_or_else(AuthError::invalid)?;
            if !connection.workspace_ids.contains(&lease.workspace_id)
                || Some(connection.client_id.as_str()) != self.client_id()
                || connection.state == ConnectionState::DisconnectPending
            {
                return Err(AuthError::invalid());
            }
        }
        let attempt = {
            let mut attempts = self.attempts.lock().map_err(|_| AuthError::busy())?;
            if let Some(existing) = attempts.values().find(|a| {
                a.request_id == request_id
                    && a.lease.workspace_id == lease.workspace_id
                    && a.lease.epoch == lease.epoch
            }) {
                if existing.target != target {
                    return Err(AuthError::invalid());
                }
                return existing.view();
            }
            for existing in attempts.values() {
                if existing.view()?.phase == AttemptPhase::Committing {
                    return Err(AuthError::busy());
                }
                if !terminal(&existing.view()?.phase) {
                    existing.invalidate();
                }
            }
            attempts.retain(|_, a| a.created.elapsed() < Duration::from_secs(3600));
            if attempts.len() >= 32 {
                if let Some(oldest) = attempts
                    .iter()
                    .min_by_key(|(_, a)| a.created)
                    .map(|(id, _)| id.clone())
                {
                    attempts.remove(&oldest);
                }
            }
            let id = uuid::Uuid::new_v4().to_string();
            let attempt = Arc::new(Attempt {
                request_id,
                lease,
                target,
                created: Instant::now(),
                cancelled: AtomicBool::new(false),
                task: Mutex::new(None),
                state: Mutex::new(AttemptState {
                    view: AttemptView {
                        id: id.clone(),
                        phase: AttemptPhase::RequestingCode,
                        user_code: None,
                        verification_uri: None,
                        expires_at: None,
                        user: None,
                        error: None,
                        connection_id: None,
                        version: 1,
                    },
                    pending: None,
                    confirm_until: None,
                }),
            });
            attempts.insert(id, attempt.clone());
            attempt
        };
        let task_attempt = attempt.clone();
        let task = tokio::spawn(async move {
            if let Err(error) = run_device(task_attempt.clone(), http, repository).await {
                task_attempt.fail(error);
            }
        });
        *attempt.task.lock().map_err(|_| AuthError::busy())? = Some(task.abort_handle());
        attempt.view()
    }

    fn attempt(&self, id: &str, lease: &SessionLease) -> AuthResult<Arc<Attempt>> {
        lease.check()?;
        let attempt = self
            .attempts
            .lock()
            .map_err(|_| AuthError::busy())?
            .get(id)
            .cloned()
            .ok_or_else(AuthError::invalid)?;
        if attempt.lease.workspace_id != lease.workspace_id || attempt.lease.epoch != lease.epoch {
            return Err(AuthError::stale());
        }
        Ok(attempt)
    }

    pub fn status(&self, id: &str, lease: &SessionLease) -> AuthResult<AttemptView> {
        self.attempt(id, lease)?.view()
    }

    pub fn cancel(&self, id: &str, lease: &SessionLease) -> AuthResult<AttemptView> {
        let attempt = self.attempt(id, lease)?;
        let mut state = attempt.state.lock().map_err(|_| AuthError::busy())?;
        if state.view.phase == AttemptPhase::Committing {
            return Err(AuthError::busy());
        }
        if state.view.phase == AttemptPhase::Connected {
            return Ok(state.view.clone());
        }
        attempt.cancelled.store(true, Ordering::SeqCst);
        state.pending = None;
        state.view.phase = AttemptPhase::Cancelled;
        state.view.user_code = None;
        state.view.user = None;
        state.view.version += 1;
        let view = state.view.clone();
        drop(state);
        if let Some(task) = attempt.task.lock().map_err(|_| AuthError::busy())?.as_ref() {
            task.abort();
        }
        Ok(view)
    }

    pub async fn confirm(
        self: &Arc<Self>,
        id: &str,
        expected_user_id: &str,
        lease: SessionLease,
    ) -> AuthResult<ConnectionSummary> {
        let attempt = self.attempt(id, &lease)?;
        let repository = self.repository(&lease).await?;
        let (tokens, user) = {
            let mut state = attempt.state.lock().map_err(|_| AuthError::busy())?;
            if state.view.phase != AttemptPhase::AwaitingConfirmation
                || state.confirm_until.is_none_or(|d| Instant::now() >= d)
                || attempt.cancelled.load(Ordering::SeqCst)
            {
                return Err(AuthError::stale());
            }
            if state
                .pending
                .as_ref()
                .is_none_or(|(_, u)| u.id != expected_user_id)
            {
                return Err(AuthError::invalid());
            }
            let pair = state.pending.take().ok_or_else(AuthError::stale)?;
            state.view.phase = AttemptPhase::Committing;
            state.view.version += 1;
            pair
        };
        let result = self
            .commit_connection(&attempt, &lease, repository, tokens, user)
            .await;
        if let Err(error) = &result {
            attempt.fail(error.clone());
        }
        result
    }

    async fn commit_connection(
        self: &Arc<Self>,
        attempt: &Arc<Attempt>,
        lease: &SessionLease,
        repository: Arc<Repository>,
        tokens: TokenPair,
        user: GitHubUser,
    ) -> AuthResult<ConnectionSummary> {
        let client_id = self.configured_client_id()?.to_string();
        let snapshot = repository.snapshot()?;
        let existing = if let Some(id) = &attempt.target {
            snapshot.connections.iter().find(|c| &c.id == id)
        } else {
            snapshot
                .connections
                .iter()
                .find(|c| c.user.id == user.id && c.client_id == client_id)
        };
        if existing
            .is_some_and(|c| c.user.id != user.id || c.state == ConnectionState::DisconnectPending)
        {
            return Err(AuthError::new(
                "OAUTH_ACCOUNT_MISMATCH",
                "授权账号与原连接不同，原连接未替换",
            ));
        }
        let connection_id = existing
            .map(|c| c.id.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let serial = self.connection_lock(&connection_id)?;
        let _guard = serial.lock().await;
        attempt.check()?;
        let snapshot = repository.snapshot()?;
        let existing = snapshot.connections.iter().find(|c| c.id == connection_id);
        let previous = existing.map(|c| c.revision);
        let revision = snapshot
            .pending
            .iter()
            .filter(|p| p.connection_id == connection_id)
            .map(|p| p.revision)
            .chain(previous)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(AuthError::catalog)?;
        let scopes = tokens.scopes.clone();
        let expires_at = tokens.expires_at;
        let credential = tokens.into_credential(
            connection_id.clone(),
            revision,
            client_id.clone(),
            user.id.clone(),
        );
        let mut workspaces = existing
            .map(|c| c.workspace_ids.clone())
            .unwrap_or_default();
        if !workspaces.contains(&lease.workspace_id) {
            workspaces.push(lease.workspace_id.clone());
        }
        let native_repo = repository.clone();
        let key = tokio::task::spawn_blocking(move || native_repo.stage(&credential, false))
            .await
            .map_err(|_| AuthError::storage())??;
        let capabilities = Capabilities::from_scopes(&scopes);
        let connection = Connection {
            id: connection_id.clone(),
            client_id,
            user,
            scopes,
            revision,
            credential_key: key.clone(),
            workspace_ids: workspaces,
            state: if capabilities.organizations && capabilities.upload_public_key {
                ConnectionState::Connected
            } else {
                ConnectionState::Limited
            },
            last_verified_at: Some(super::unix_now()),
            expires_at: Some(expires_at),
            refresh_pending: false,
        };
        let commit_lease = lease.clone();
        let commit_attempt = attempt.clone();
        let commit_repo = repository.clone();
        let commit_connection = connection.clone();
        let commit = tokio::task::spawn_blocking(move || {
            commit_lease.commit(|| {
                if commit_attempt.cancelled.load(Ordering::SeqCst) {
                    return Err(AuthError::stale());
                }
                commit_repo.activate(commit_connection.clone(), previous)?;
                let mut state = commit_attempt.state.lock().map_err(|_| AuthError::busy())?;
                state.view.phase = AttemptPhase::Connected;
                state.view.connection_id = Some(commit_connection.id.clone());
                state.view.user_code = None;
                state.view.version += 1;
                Ok(())
            })
        })
        .await
        .map_err(|_| AuthError::catalog())?;
        if let Err(error) = commit {
            let cleanup_repo = repository.clone();
            let _ = tokio::task::spawn_blocking(move || cleanup_repo.abandon(&key)).await;
            return Err(error);
        }
        self.discard_refresh_save(&connection_id)?;
        let cleanup_repo = repository.clone();
        let _ = tokio::task::spawn_blocking(move || cleanup_repo.cleanup_unused()).await;
        lease.check()?;
        Ok(connection.summary(&lease.workspace_id, self.client_id()))
    }
}

async fn run_device(
    attempt: Arc<Attempt>,
    http: GitHubHttp,
    repository: Arc<Repository>,
) -> AuthResult<()> {
    attempt.check()?;
    let grant = attempt.lease.run(http.device_start()).await?;
    attempt.check()?;
    let deadline = Instant::now() + Duration::from_secs(grant.expires_in);
    attempt.update(|state| {
        state.view.phase = AttemptPhase::AwaitingUser;
        state.view.user_code = Some(grant.user_code.clone());
        state.view.verification_uri = Some(super::DEVICE_URL.into());
        state.view.expires_at = Some(super::unix_now() + grant.expires_in as i64);
    })?;
    let mut interval = grant.interval;
    let mut transient_failures = 0u32;
    loop {
        attempt.check()?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(AuthError::new(
                "OAUTH_DEVICE_EXPIRED",
                "本次设备码已过期，请重新连接",
            ));
        }
        tokio::time::sleep(Duration::from_secs(interval).min(remaining)).await;
        attempt.check()?;
        if Instant::now() >= deadline {
            continue;
        }
        let polled = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            attempt
                .lease
                .run(http.device_poll(&grant.device_code, interval)),
        )
        .await
        .map_err(|_| AuthError::new("OAUTH_DEVICE_EXPIRED", "本次设备码已过期，请重新连接"))?;
        match polled {
            Ok(PollResult::Pending(next)) => {
                interval = next;
                transient_failures = 0;
                attempt.update(|s| s.view.error = None)?;
            }
            Ok(PollResult::Authorized(tokens)) => {
                attempt.check()?;
                attempt.update(|s| s.view.phase = AttemptPhase::CheckingIdentity)?;
                let user = attempt.lease.run(http.whoami(&tokens.access)).await?;
                attempt.check()?;
                if let Some(id) = &attempt.target {
                    let snapshot = repository.snapshot()?;
                    if snapshot
                        .connections
                        .iter()
                        .find(|c| &c.id == id)
                        .is_none_or(|c| c.user.id != user.id)
                    {
                        return Err(AuthError::new(
                            "OAUTH_ACCOUNT_MISMATCH",
                            "浏览器授权的账号与原连接不同，请切换浏览器账号后重试",
                        ));
                    }
                }
                attempt.update(move |s| {
                    s.view.phase = AttemptPhase::AwaitingConfirmation;
                    s.view.user_code = None;
                    s.view.user = Some(user.clone());
                    s.view.error = None;
                    s.pending = Some((tokens, user));
                    s.confirm_until = Some(Instant::now() + Duration::from_secs(120));
                })?;
                tokio::time::sleep(Duration::from_secs(120)).await;
                let mut state = attempt.state.lock().map_err(|_| AuthError::busy())?;
                if state.view.phase == AttemptPhase::AwaitingConfirmation {
                    state.pending = None;
                    state.view.phase = AttemptPhase::Expired;
                    state.view.version += 1;
                }
                return Ok(());
            }
            Err(error)
                if matches!(
                    error.code.as_str(),
                    "OAUTH_NETWORK_UNAVAILABLE" | "OAUTH_RATE_LIMITED"
                ) =>
            {
                transient_failures += 1;
                if transient_failures > 5 {
                    return Err(error);
                }
                interval = interval
                    .saturating_mul(2)
                    .max(error.retry_after_seconds.unwrap_or(0))
                    .min(3600);
                attempt.update(|s| s.view.error = Some(error))?;
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github_auth::test_support::Harness;

    #[tokio::test]
    async fn lightweight_session_revoke_ignores_held_oauth_mutexes_and_notifies_old_request() {
        use crate::{app_config::AppConfig, commands::AppState};
        let h = Harness::new();
        let mut state = AppState::new_for_test(AppConfig::default());
        state.github_auth = h.manager.clone();
        let state = Arc::new(state);
        let expected_epoch = state.session_epoch.load(Ordering::SeqCst);
        let captured = state.clone();
        let lease = SessionLease::new(
            h.lease.workspace_id.clone(),
            expected_epoch,
            h.root.clone(),
            Arc::new(move |operation| {
                if captured.session_epoch.load(Ordering::SeqCst) != expected_epoch {
                    return Err(AuthError::stale());
                }
                operation()
            }),
            h.manager.cancellation_signal(),
        );
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let request_lease = lease.clone();
        let mut request = tokio::spawn(async move {
            request_lease
                .run(async move {
                    let _ = started_tx.send(());
                    std::future::pending::<AuthResult<()>>().await
                })
                .await
        });
        started_rx.await.unwrap(); // SessionLease::run has armed its cancellation waiter.
        let pending = h.manager.pending_refresh.lock().unwrap();
        let attempts = h.manager.attempts.lock().unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker_state = state.clone();
        let worker = std::thread::spawn(move || {
            worker_state.revoke_session_access();
            done_tx.send(()).unwrap();
        });
        let immediate = done_rx.recv_timeout(Duration::from_secs(1));
        let cancelled = if immediate.is_ok() {
            tokio::time::timeout(Duration::from_secs(1), &mut request)
                .await
                .ok()
        } else {
            None
        };
        // Release locks even on regression so a blocking implementation cannot
        // strand a test thread while we report the bounded-wait failure.
        drop(attempts);
        drop(pending);
        worker.join().unwrap();
        assert!(
            immediate.is_ok(),
            "lightweight revoke waited for an OAuth mutex"
        );
        let result = cancelled
            .expect("old request was not promptly notified")
            .unwrap();
        assert_eq!(result.unwrap_err().code, "OAUTH_STALE_SESSION");
        assert_eq!(
            state.session_epoch.load(Ordering::SeqCst),
            expected_epoch + 1
        );
        assert_eq!(lease.check().unwrap_err().code, "OAUTH_STALE_SESSION");
    }

    #[tokio::test]
    async fn full_session_advance_clears_refresh_save_and_confirmation_credentials() {
        use crate::{app_config::AppConfig, commands::AppState};
        let h = Harness::new();
        let connection = h.seed(false);
        h.manager
            .remember_refresh_save(
                &h.lease,
                connection.revision,
                h.repository.credential(&connection).unwrap(),
            )
            .unwrap();
        let user = GitHubUser {
            id: "42".into(),
            login: "fixture-user".into(),
            name: None,
        };
        let attempt = Arc::new(Attempt {
            request_id: "synthetic-confirmation".into(),
            lease: h.lease.clone(),
            target: None,
            created: Instant::now(),
            cancelled: AtomicBool::new(false),
            task: Mutex::new(None),
            state: Mutex::new(AttemptState {
                view: AttemptView {
                    id: "synthetic-attempt".into(),
                    phase: AttemptPhase::AwaitingConfirmation,
                    user_code: Some("TEST-CODE".into()),
                    verification_uri: None,
                    expires_at: None,
                    user: Some(user.clone()),
                    error: None,
                    connection_id: None,
                    version: 1,
                },
                pending: Some((
                    TokenPair {
                        access: zeroize::Zeroizing::new("synthetic-access".into()),
                        refresh: zeroize::Zeroizing::new("synthetic-refresh".into()),
                        scopes: vec![],
                        issued_at: 0,
                        expires_at: 1,
                        refresh_expires_at: 2,
                    },
                    user,
                )),
                confirm_until: Some(Instant::now() + Duration::from_secs(60)),
            }),
        });
        h.manager
            .attempts
            .lock()
            .unwrap()
            .insert("synthetic-attempt".into(), attempt.clone());
        let mut state = AppState::new_for_test(AppConfig::default());
        state.github_auth = h.manager.clone();
        let epoch = state.session_epoch.load(Ordering::SeqCst);
        state.revoke_session_access();
        assert_eq!(
            h.manager.pending_refresh_count(),
            1,
            "lightweight revoke must not take the secret mutex"
        );
        assert!(attempt.state.lock().unwrap().pending.is_some());
        state.advance_session_epoch();
        assert_eq!(state.session_epoch.load(Ordering::SeqCst), epoch + 2);
        assert_eq!(h.manager.pending_refresh_count(), 0);
        let view = attempt.state.lock().unwrap();
        assert!(view.pending.is_none());
        assert!(view.view.user_code.is_none() && view.view.user.is_none());
        assert_eq!(view.view.phase, AttemptPhase::Cancelled);
        assert!(attempt.cancelled.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn pending_refresh_is_erased_at_deadline_without_another_api_call() {
        let h = Harness::new();
        let connection = h.seed(false);
        let credential = h.repository.credential(&connection).unwrap();
        h.manager
            .remember_refresh_save_for(
                &h.lease,
                connection.revision,
                credential,
                Duration::from_millis(10),
            )
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while h.manager.pending_refresh_count() != 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("pending credential was not erased at its deadline");
    }
}
