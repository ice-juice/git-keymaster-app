//! A journal for a non-atomic pair of stores: native secrets and nonsecret
//! metadata. Interrupted writes retain a cleanup/recovery record; bad files
//! are never treated as a fresh installation.
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, RwLock,
};
use zeroize::Zeroizing;

use super::{
    models::{Connection, ConnectionState, Credential},
    secure_store::SecretStore,
    AuthError, AuthResult,
};

const MAX_CATALOG_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PendingCredential {
    pub key: String,
    pub connection_id: String,
    pub revision: u64,
    pub refresh: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeyOperation {
    pub id: String,
    pub connection_id: String,
    pub user_id: String,
    pub workspace_id: String,
    pub fingerprint: String,
    pub created_at: i64,
    pub outcome: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Catalog {
    pub schema_version: u32,
    pub connections: Vec<Connection>,
    pub pending: Vec<PendingCredential>,
    pub cleanup: Vec<String>,
    pub key_operations: Vec<KeyOperation>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self {
            schema_version: 1,
            connections: vec![],
            pending: vec![],
            cleanup: vec![],
            key_operations: vec![],
        }
    }
}

impl Catalog {
    fn validate(&self) -> AuthResult<()> {
        if self.schema_version != 1
            || self.connections.len() > 256
            || self.pending.len() > 512
            || self.cleanup.len() > 1024
            || self.key_operations.len() > 1024
        {
            return Err(AuthError::catalog());
        }
        let mut ids = std::collections::HashSet::new();
        let mut subjects = std::collections::HashSet::new();
        for c in &self.connections {
            if !ids.insert(&c.id)
                || !subjects.insert((&c.client_id, &c.user.id))
                || uuid::Uuid::parse_str(&c.id).is_err()
                || c.credential_key != credential_key(&c.id, c.revision)
                || c.revision == 0
                || c.workspace_ids.len() > 256
                || c.workspace_ids
                    .iter()
                    .any(|w| uuid::Uuid::parse_str(w).is_err())
            {
                return Err(AuthError::catalog());
            }
        }
        for p in &self.pending {
            if uuid::Uuid::parse_str(&p.connection_id).is_err()
                || p.revision == 0
                || p.key != credential_key(&p.connection_id, p.revision)
            {
                return Err(AuthError::catalog());
            }
        }
        for key in &self.cleanup {
            valid_credential_key(key)?;
        }
        Ok(())
    }
}

pub fn credential_key(id: &str, revision: u64) -> String {
    format!("{id}.{revision}")
}

fn valid_credential_key(key: &str) -> AuthResult<()> {
    let Some((id, rev)) = key.rsplit_once('.') else {
        return Err(AuthError::catalog());
    };
    if uuid::Uuid::parse_str(id).is_err() || rev.parse::<u64>().ok().is_none_or(|v| v == 0) {
        return Err(AuthError::catalog());
    }
    Ok(())
}

pub struct Repository {
    path: PathBuf,
    catalog: Mutex<Catalog>,
    secrets: Arc<dyn SecretStore>,
    // Held for this manager's lifetime; a second process cannot rotate tokens.
    _ownership: File,
    native_writes: RwLock<()>,
    retired: AtomicBool,
}

impl Repository {
    pub fn open(root: &Path, secrets: Arc<dyn SecretStore>) -> AuthResult<Self> {
        if !root.is_absolute() {
            return Err(AuthError::catalog());
        }
        std::fs::create_dir_all(root).map_err(|_| AuthError::catalog())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700))
                .map_err(|_| AuthError::catalog())?;
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let ownership = options
            .open(root.join("manager.lock"))
            .map_err(|_| AuthError::catalog())?;
        ownership
            .try_lock_exclusive()
            .map_err(|_| AuthError::busy())?;
        let path = root.join("index.json");
        let catalog = match std::fs::metadata(&path) {
            Ok(meta) => {
                if !meta.is_file() || meta.len() > MAX_CATALOG_BYTES {
                    return Err(AuthError::catalog());
                }
                let bytes = std::fs::read(&path).map_err(|_| AuthError::catalog())?;
                let mut data: Catalog =
                    serde_json::from_slice(&bytes).map_err(|_| AuthError::catalog())?;
                data.validate()?;
                for connection in &mut data.connections {
                    if connection.refresh_pending {
                        connection.state = ConnectionState::NeedsReconnect;
                    } else if matches!(
                        connection.state,
                        ConnectionState::Connected | ConnectionState::Limited
                    ) {
                        connection.state = ConnectionState::NeedsVerification;
                    }
                }
                data
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Catalog::default(),
            Err(_) => return Err(AuthError::catalog()),
        };
        Ok(Self {
            path,
            catalog: Mutex::new(catalog),
            secrets,
            _ownership: ownership,
            native_writes: RwLock::new(()),
            retired: AtomicBool::new(false),
        })
    }

    pub fn snapshot(&self) -> AuthResult<Catalog> {
        self.catalog
            .lock()
            .map(|c| c.clone())
            .map_err(|_| AuthError::catalog())
    }

    pub fn transaction<T>(
        &self,
        action: impl FnOnce(&mut Catalog) -> AuthResult<T>,
    ) -> AuthResult<T> {
        let mut guard = self.catalog.lock().map_err(|_| AuthError::catalog())?;
        if self.retired.load(Ordering::SeqCst) {
            return Err(AuthError::stale());
        }
        let mut next = guard.clone();
        let value = action(&mut next)?;
        next.validate()?;
        let bytes = serde_json::to_vec(&next).map_err(|_| AuthError::catalog())?;
        if bytes.len() as u64 > MAX_CATALOG_BYTES {
            return Err(AuthError::catalog());
        }
        crate::vault::atomic_write(&self.path, &bytes).map_err(|_| AuthError::catalog())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o600))
                .map_err(|_| AuthError::catalog())?;
        }
        *guard = next;
        Ok(value)
    }

    /// Journal before native-store I/O. Even an error may have stored a value,
    /// so retain the intent until confirmed cleanup or activation.
    pub fn stage(&self, credential: &Credential, refresh: bool) -> AuthResult<String> {
        let _native = self
            .native_writes
            .read()
            .map_err(|_| AuthError::storage())?;
        if self.retired.load(Ordering::SeqCst) {
            return Err(AuthError::stale());
        }
        credential.validate()?;
        let key = credential_key(&credential.connection_id, credential.revision);
        self.transaction(|catalog| {
            if catalog.connections.iter().any(|c| c.credential_key == key)
                || catalog.pending.iter().any(|p| p.key == key)
            {
                return Err(AuthError::busy());
            }
            catalog.pending.push(PendingCredential {
                key: key.clone(),
                connection_id: credential.connection_id.clone(),
                revision: credential.revision,
                refresh,
            });
            Ok(())
        })?;
        let bytes =
            Zeroizing::new(serde_json::to_vec(credential).map_err(|_| AuthError::protocol())?);
        self.secrets.write(&key, &bytes)?;
        Ok(key)
    }

    pub fn credential(&self, connection: &Connection) -> AuthResult<Credential> {
        let credential = self.staged_credential(&connection.credential_key)?;
        if credential.connection_id != connection.id
            || credential.revision != connection.revision
            || credential.user_id != connection.user.id
            || credential.client_id != connection.client_id
        {
            return Err(AuthError::new(
                "OAUTH_CREDENTIAL_MISMATCH",
                "本机凭据与账号记录不一致，请重新连接",
            ));
        }
        Ok(credential)
    }

    /// Retry saving an already-issued pair, not the OAuth refresh exchange.
    pub fn retry_stage(&self, credential: &Credential, refresh: bool) -> AuthResult<String> {
        let key = credential_key(&credential.connection_id, credential.revision);
        let snapshot = self.snapshot()?;
        if !snapshot
            .pending
            .iter()
            .any(|p| p.key == key && p.refresh == refresh)
        {
            return self.stage(credential, refresh);
        }
        let _native = self
            .native_writes
            .read()
            .map_err(|_| AuthError::storage())?;
        if self.retired.load(Ordering::SeqCst) {
            return Err(AuthError::stale());
        }
        credential.validate()?;
        let bytes =
            Zeroizing::new(serde_json::to_vec(credential).map_err(|_| AuthError::protocol())?);
        self.secrets.write(&key, &bytes)?;
        Ok(key)
    }

    pub fn staged_credential(&self, key: &str) -> AuthResult<Credential> {
        valid_credential_key(key)?;
        let bytes = self.secrets.read(key)?;
        if bytes.len() > 32 * 1024 {
            return Err(AuthError::protocol());
        }
        let value: Credential =
            serde_json::from_slice(&bytes).map_err(|_| AuthError::protocol())?;
        value.validate()?;
        if credential_key(&value.connection_id, value.revision) != key {
            return Err(AuthError::protocol());
        }
        Ok(value)
    }

    pub fn activate(
        &self,
        connection: Connection,
        previous_revision: Option<u64>,
    ) -> AuthResult<()> {
        self.transaction(|catalog| {
            let index = catalog
                .connections
                .iter()
                .position(|c| c.id == connection.id);
            match (index, previous_revision) {
                (Some(i), Some(revision))
                    if catalog.connections[i].revision == revision
                        && catalog.connections[i].state != ConnectionState::DisconnectPending => {}
                (None, None) => {}
                _ => return Err(AuthError::stale()),
            }
            if !catalog
                .pending
                .iter()
                .any(|p| p.key == connection.credential_key)
            {
                return Err(AuthError::catalog());
            }
            // The per-connection manager lock excludes another live stage.
            // Superseded failed attempts must not leave forgotten native tokens.
            for pending in catalog
                .pending
                .iter()
                .filter(|p| p.connection_id == connection.id && p.key != connection.credential_key)
            {
                catalog.cleanup.push(pending.key.clone());
            }
            catalog.pending.retain(|p| p.connection_id != connection.id);
            if let Some(index) = index {
                catalog
                    .cleanup
                    .push(catalog.connections[index].credential_key.clone());
                catalog.connections[index] = connection;
            } else {
                catalog.connections.push(connection);
            }
            Ok(())
        })
    }

    pub fn abandon(&self, key: &str) -> AuthResult<()> {
        let _native = self
            .native_writes
            .read()
            .map_err(|_| AuthError::storage())?;
        if self.retired.load(Ordering::SeqCst) {
            return Err(AuthError::stale());
        }
        let snapshot = self.snapshot()?;
        if snapshot.connections.iter().any(|c| c.credential_key == key) {
            return Err(AuthError::busy());
        }
        if !snapshot.pending.iter().any(|p| p.key == key)
            && !snapshot.cleanup.iter().any(|k| k == key)
        {
            return Err(AuthError::invalid());
        }
        self.secrets.delete(key)?;
        self.transaction(|catalog| {
            catalog.pending.retain(|p| p.key != key);
            catalog.cleanup.retain(|k| k != key);
            Ok(())
        })
    }

    pub fn mark_refresh(&self, id: &str, revision: u64) -> AuthResult<()> {
        self.transaction(|catalog| {
            let c = catalog
                .connections
                .iter_mut()
                .find(|c| c.id == id && c.revision == revision)
                .ok_or_else(AuthError::stale)?;
            if c.refresh_pending || c.state == ConnectionState::DisconnectPending {
                return Err(AuthError::reconnect());
            }
            c.refresh_pending = true;
            c.state = ConnectionState::NeedsReconnect;
            Ok(())
        })
    }

    pub fn mark_state(&self, id: &str, revision: u64, state: ConnectionState) -> AuthResult<()> {
        self.transaction(|catalog| {
            let c = catalog
                .connections
                .iter_mut()
                .find(|c| c.id == id && c.revision == revision)
                .ok_or_else(AuthError::stale)?;
            if c.state == ConnectionState::DisconnectPending {
                return Err(AuthError::stale());
            }
            c.state = state;
            Ok(())
        })
    }

    pub fn disconnect(&self, id: &str) -> AuthResult<()> {
        let _native = self
            .native_writes
            .read()
            .map_err(|_| AuthError::storage())?;
        if self.retired.load(Ordering::SeqCst) {
            return Err(AuthError::stale());
        }
        self.transaction(|catalog| {
            let c = catalog
                .connections
                .iter_mut()
                .find(|c| c.id == id)
                .ok_or_else(AuthError::invalid)?;
            c.state = ConnectionState::DisconnectPending;
            Ok(())
        })?;
        let snapshot = self.snapshot()?;
        let c = snapshot
            .connections
            .iter()
            .find(|c| c.id == id)
            .ok_or_else(AuthError::invalid)?;
        self.secrets.delete(&c.credential_key)?;
        for pending in snapshot.pending.iter().filter(|p| p.connection_id == id) {
            self.secrets.delete(&pending.key)?;
        }
        for key in snapshot
            .cleanup
            .iter()
            .filter(|k| k.starts_with(&format!("{id}.")))
        {
            self.secrets.delete(key)?;
        }
        self.transaction(|catalog| {
            catalog.connections.retain(|c| c.id != id);
            catalog.pending.retain(|p| p.connection_id != id);
            catalog
                .cleanup
                .retain(|k| !k.starts_with(&format!("{id}.")));
            catalog.key_operations.retain(|o| o.connection_id != id);
            Ok(())
        })
    }

    pub fn cleanup_unused(&self) -> AuthResult<usize> {
        let snapshot = self.snapshot()?;
        let mut removed = 0;
        for key in &snapshot.cleanup {
            self.abandon(key)?;
            removed += 1;
        }
        Ok(removed)
    }

    pub fn orphan_keys(&self) -> AuthResult<Vec<String>> {
        let snapshot = self.snapshot()?;
        Ok(self
            .secrets
            .list()?
            .into_iter()
            .filter(|k| {
                !snapshot.connections.iter().any(|c| &c.credential_key == k)
                    && !snapshot.pending.iter().any(|p| &p.key == k)
                    && !snapshot.cleanup.contains(k)
            })
            .collect())
    }

    pub fn adopt_recovered(&self, connection: Connection) -> AuthResult<()> {
        self.transaction(|catalog| {
            if catalog.connections.iter().any(|c| {
                c.id == connection.id
                    || (c.client_id == connection.client_id && c.user.id == connection.user.id)
            }) || catalog
                .pending
                .iter()
                .any(|p| p.key == connection.credential_key)
                || catalog.cleanup.contains(&connection.credential_key)
            {
                return Err(AuthError::stale());
            }
            catalog.connections.push(connection.clone());
            Ok(())
        })
    }

    pub fn queue_orphan_cleanup(&self, key: &str) -> AuthResult<()> {
        valid_credential_key(key)?;
        self.transaction(|catalog| {
            if catalog.connections.iter().any(|c| c.credential_key == key)
                || catalog.pending.iter().any(|p| p.key == key)
            {
                return Err(AuthError::busy());
            }
            if !catalog.cleanup.iter().any(|k| k == key) {
                catalog.cleanup.push(key.into());
            }
            Ok(())
        })
    }

    /// Explicit factory-reset/cleanup only. Does not touch biometric or gh.
    pub fn purge_owned_credentials(&self) -> AuthResult<()> {
        let _native = self
            .native_writes
            .write()
            .map_err(|_| AuthError::storage())?;
        self.transaction(|catalog| {
            for c in &mut catalog.connections {
                c.state = ConnectionState::DisconnectPending;
            }
            Ok(())
        })?;
        for key in self.secrets.list()? {
            self.secrets.delete(&key)?;
        }
        self.transaction(|catalog| {
            *catalog = Catalog::default();
            Ok(())
        })?;
        self.retired.store(true, Ordering::SeqCst);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github_auth::models::GitHubUser;
    use std::collections::HashMap;
    #[derive(Default)]
    struct MemoryStore(Mutex<HashMap<String, Vec<u8>>>);
    impl SecretStore for MemoryStore {
        fn write(&self, k: &str, v: &[u8]) -> AuthResult<()> {
            self.0.lock().unwrap().insert(k.into(), v.into());
            Ok(())
        }
        fn read(&self, k: &str) -> AuthResult<Zeroizing<Vec<u8>>> {
            self.0
                .lock()
                .unwrap()
                .get(k)
                .cloned()
                .map(Zeroizing::new)
                .ok_or_else(AuthError::reconnect)
        }
        fn delete(&self, k: &str) -> AuthResult<()> {
            self.0.lock().unwrap().remove(k);
            Ok(())
        }
        fn list(&self) -> AuthResult<Vec<String>> {
            Ok(self.0.lock().unwrap().keys().cloned().collect())
        }
    }
    fn root() -> PathBuf {
        std::env::temp_dir().join(format!("gkm-oauth-test-{}", uuid::Uuid::new_v4()))
    }
    fn credential(id: &str) -> Credential {
        Credential {
            schema_version: 1,
            connection_id: id.into(),
            revision: 1,
            client_id: "test-client".into(),
            host: super::super::HOST.into(),
            user_id: "42".into(),
            access_token: "access-canary-never-in-index".into(),
            refresh_token: Some("refresh-canary-never-in-index".into()),
            scopes: vec![],
            issued_at: 1,
            expires_at: Some(200),
            refresh_expires_at: Some(300),
        }
    }
    fn connection(id: &str) -> Connection {
        Connection {
            id: id.into(),
            client_id: "test-client".into(),
            user: GitHubUser {
                id: "42".into(),
                login: "tester".into(),
                name: None,
            },
            scopes: vec![],
            revision: 1,
            credential_key: credential_key(id, 1),
            workspace_ids: vec![],
            state: ConnectionState::Connected,
            last_verified_at: Some(1),
            expires_at: Some(200),
            refresh_pending: false,
        }
    }
    #[test]
    fn corrupt_catalog_is_preserved_and_never_reinitialized() {
        let root = root();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("index.json");
        std::fs::write(&path, b"unreadable-original").unwrap();
        assert!(Repository::open(&root, Arc::new(MemoryStore::default())).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"unreadable-original");
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn staged_secret_survives_interruption_as_explicit_recoverable_intent() {
        let root = root();
        let store = Arc::new(MemoryStore::default());
        let id = uuid::Uuid::new_v4().to_string();
        {
            let repo = Repository::open(&root, store.clone()).unwrap();
            repo.stage(&credential(&id), false).unwrap();
            assert!(repo.snapshot().unwrap().connections.is_empty());
        }
        let repo = Repository::open(&root, store.clone()).unwrap();
        assert_eq!(repo.snapshot().unwrap().pending.len(), 1);
        let index = std::fs::read_to_string(root.join("index.json")).unwrap();
        assert!(!index.contains("canary"));
        repo.abandon(&credential_key(&id, 1)).unwrap();
        assert!(store.list().unwrap().is_empty());
        drop(repo);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn second_manager_cannot_consume_the_same_refresh_token() {
        let root = root();
        let store = Arc::new(MemoryStore::default());
        let first = Repository::open(&root, store.clone()).unwrap();
        assert!(Repository::open(&root, store.clone()).is_err());
        drop(first);
        drop(Repository::open(&root, store).unwrap());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn ambiguous_refresh_persists_reconnect_requirement_across_restart() {
        let root = root();
        let store = Arc::new(MemoryStore::default());
        let id = uuid::Uuid::new_v4().to_string();
        {
            let repo = Repository::open(&root, store.clone()).unwrap();
            repo.stage(&credential(&id), false).unwrap();
            repo.activate(connection(&id), None).unwrap();
            repo.mark_refresh(&id, 1).unwrap();
        }
        let repo = Repository::open(&root, store).unwrap();
        assert_eq!(
            repo.snapshot().unwrap().connections[0].state,
            ConnectionState::NeedsReconnect
        );
        assert!(repo.mark_refresh(&id, 1).is_err());
        drop(repo);
        std::fs::remove_dir_all(root).unwrap();
    }
}
