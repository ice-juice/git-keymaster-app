use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use zeroize::Zeroizing;

use super::{
    catalog::Repository,
    manager::{AuthManager, SessionLease},
    models::*,
    secure_store::SecretStore,
    AuthError, AuthResult,
};

#[derive(Default)]
pub struct MemoryStore {
    pub values: Mutex<HashMap<String, Vec<u8>>>,
    pub fail_write: AtomicBool,
    pub fail_delete: AtomicBool,
    pub write_delay_ms: AtomicU64,
    pub writes: AtomicUsize,
}
impl SecretStore for MemoryStore {
    fn write(&self, key: &str, value: &[u8]) -> AuthResult<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(
            self.write_delay_ms.load(Ordering::SeqCst),
        ));
        if self.fail_write.load(Ordering::SeqCst) {
            return Err(AuthError::storage());
        }
        self.values.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn read(&self, key: &str) -> AuthResult<Zeroizing<Vec<u8>>> {
        self.values
            .lock()
            .unwrap()
            .get(key)
            .cloned()
            .map(Zeroizing::new)
            .ok_or_else(AuthError::reconnect)
    }
    fn delete(&self, key: &str) -> AuthResult<()> {
        if self.fail_delete.load(Ordering::SeqCst) {
            return Err(AuthError::storage());
        }
        self.values.lock().unwrap().remove(key);
        Ok(())
    }
    fn list(&self) -> AuthResult<Vec<String>> {
        Ok(self.values.lock().unwrap().keys().cloned().collect())
    }
}

pub struct Harness {
    pub root: PathBuf,
    pub store: Arc<MemoryStore>,
    pub repository: Arc<Repository>,
    pub manager: Arc<AuthManager>,
    pub lease: SessionLease,
    epoch: Arc<AtomicU64>,
    gate: Arc<Mutex<()>>,
}
impl Harness {
    pub fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("gkm-oauth-integration-{}", uuid::Uuid::new_v4()));
        let store = Arc::new(MemoryStore::default());
        let repository =
            Arc::new(Repository::open(&root.join("github-oauth"), store.clone()).unwrap());
        let manager = AuthManager::for_test(root.clone(), repository.clone());
        let epoch = Arc::new(AtomicU64::new(1));
        let gate = Arc::new(Mutex::new(()));
        let captured = epoch.clone();
        let commit_gate = gate.clone();
        let lease = SessionLease::new(
            uuid::Uuid::new_v4().to_string(),
            1,
            root.clone(),
            Arc::new(move |operation| {
                let _gate = commit_gate.lock().unwrap();
                if captured.load(Ordering::SeqCst) != 1 {
                    return Err(AuthError::stale());
                }
                operation()
            }),
            manager.cancellation_signal(),
        );
        Self {
            root,
            store,
            repository,
            manager,
            lease,
            epoch,
            gate,
        }
    }
    pub fn invalidate(&self) {
        let _guard = self.gate.lock().unwrap();
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.manager.invalidate_sessions();
    }
    pub fn seed(&self, expired: bool) -> Connection {
        let id = uuid::Uuid::new_v4().to_string();
        let now = super::unix_now();
        let scopes = vec!["read:org".into(), "write:public_key".into()];
        let credential = Credential {
            schema_version: 1,
            connection_id: id.clone(),
            revision: 1,
            client_id: "test-client".into(),
            host: super::HOST.into(),
            user_id: "42".into(),
            access_token: "original-access-canary".into(),
            refresh_token: Some("original-refresh-canary".into()),
            scopes: scopes.clone(),
            issued_at: now - 500,
            expires_at: Some(if expired { now - 1 } else { now + 2000 }),
            refresh_expires_at: Some(now + 30000),
        };
        let key = self.repository.stage(&credential, false).unwrap();
        let connection = Connection {
            id,
            client_id: "test-client".into(),
            user: GitHubUser {
                id: "42".into(),
                login: "alice".into(),
                name: None,
            },
            scopes,
            revision: 1,
            credential_key: key,
            workspace_ids: vec![self.lease.workspace_id.clone()],
            state: ConnectionState::Connected,
            last_verified_at: Some(now),
            expires_at: credential.expires_at,
            refresh_pending: false,
        };
        self.repository.activate(connection.clone(), None).unwrap();
        connection
    }
    pub async fn wait_phase(&self, id: &str, phase: AttemptPhase) -> AttemptView {
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let view = self.manager.status(id, &self.lease).unwrap();
                if view.phase == phase {
                    break view;
                }
                if matches!(
                    view.phase,
                    AttemptPhase::Failed | AttemptPhase::Denied | AttemptPhase::Expired
                ) {
                    panic!("unexpected phase {:?}: {:?}", view.phase, view.error);
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("attempt did not reach expected phase")
    }
}
impl Drop for Harness {
    fn drop(&mut self) {
        self.manager.invalidate_sessions();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[derive(Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub body: String,
    pub headers: String,
}
pub struct Reply {
    pub status: u16,
    pub body: String,
    pub headers: Vec<(String, String)>,
    pub delay: Duration,
    pub close: bool,
}
impl Reply {
    pub fn json(body: serde_json::Value) -> Self {
        Self {
            status: 200,
            body: body.to_string(),
            headers: vec![],
            delay: Duration::ZERO,
            close: false,
        }
    }
    pub fn close() -> Self {
        Self {
            close: true,
            ..Self::json(serde_json::json!({}))
        }
    }
}
pub struct Server {
    pub origin: String,
    pub requests: Arc<Mutex<Vec<Request>>>,
    stop: Arc<AtomicBool>,
    task: Option<std::thread::JoinHandle<()>>,
}
impl Server {
    pub fn new(handler: impl Fn(&Request) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = requests.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let task = std::thread::spawn(move || {
            for socket in listener.incoming() {
                if stopped.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(mut socket) = socket else {
                    break;
                };
                let _ = socket.set_read_timeout(Some(Duration::from_secs(3)));
                let Some(request) = read_request(&mut socket) else {
                    continue;
                };
                captured.lock().unwrap().push(request.clone());
                let reply = handler(&request);
                if !reply.delay.is_zero() {
                    std::thread::sleep(reply.delay);
                }
                if reply.close {
                    continue;
                }
                let mut response=format!("HTTP/1.1 {} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",reply.status,reply.body.len());
                for (key, value) in reply.headers {
                    response.push_str(&format!("{key}: {value}\r\n"));
                }
                response.push_str("\r\n");
                response.push_str(&reply.body);
                let _ = socket.write_all(response.as_bytes());
            }
        });
        Self {
            origin,
            requests,
            stop,
            task: Some(task),
        }
    }
    pub fn count(&self, needle: &str) -> usize {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.path.contains(needle) || r.body.contains(needle))
            .count()
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.origin.trim_start_matches("http://"));
        if let Some(task) = self.task.take() {
            let _ = task.join();
        }
    }
}
fn read_request(socket: &mut TcpStream) -> Option<Request> {
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 2048];
    loop {
        let n = socket.read(&mut buffer).ok()?;
        if n == 0 {
            return None;
        }
        bytes.extend_from_slice(&buffer[..n]);
        if bytes.len() > 65536 {
            return None;
        }
        if let Some(index) = bytes.windows(4).position(|v| v == b"\r\n\r\n") {
            let headers = String::from_utf8(bytes[..index].to_vec()).ok()?;
            let length = headers
                .lines()
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, v)| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if bytes.len() < index + 4 + length {
                continue;
            }
            let first = headers
                .lines()
                .next()?
                .split_whitespace()
                .collect::<Vec<_>>();
            return Some(Request {
                method: first.first()?.to_string(),
                path: first.get(1)?.to_string(),
                body: String::from_utf8(bytes[index + 4..index + 4 + length].to_vec()).ok()?,
                headers,
            });
        }
    }
}
pub fn success(request: &Request) -> Reply {
    match request.path.as_str() {
        "/login/device/code" => Reply::json(
            serde_json::json!({"device_code":"0123456789abcdef0123456789abcdef01234567","user_code":"ABCD-1234","verification_uri":super::DEVICE_URL,"expires_in":30,"interval":1}),
        ),
        "/login/oauth/access_token" => Reply::json(
            serde_json::json!({"access_token":"new-access-canary","refresh_token":"new-refresh-canary","token_type":"bearer","expires_in":28800,"refresh_token_expires_in":15897600,"scope":"read:org write:public_key"}),
        ),
        "/user" => Reply::json(serde_json::json!({"id":42,"login":"alice","name":"Alice"})),
        _ => Reply::json(serde_json::json!([])),
    }
}
