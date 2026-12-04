//! Network command dispatch. Blocking clients must be created, used and dropped
//! entirely on the blocking pool, never on Tauri's async executor or UI thread.
use super::*;
use std::sync::atomic::Ordering;
use tauri::Manager;

struct LockerIoSession {
    vault: Vault,
    epoch: u64,
}

impl LockerIoSession {
    fn capture(state: &AppState) -> Result<Self> {
        if state.reset_busy.load(Ordering::SeqCst) {
            return Err(AppError::Busy);
        }
        let active = recover_lock(&state.vault);
        let vault = active
            .as_ref()
            .filter(|v| v.is_unlocked())
            .ok_or(AppError::Locked)?
            .clone();
        let epoch = state.session_epoch.load(Ordering::SeqCst);
        Ok(Self { vault, epoch })
    }

    fn check(&self, state: &AppState) -> Result<()> {
        if state.reset_busy.load(Ordering::SeqCst) {
            return Err(AppError::Busy);
        }
        if state.session_epoch.load(Ordering::SeqCst) != self.epoch {
            return Err(AppError::Locked);
        }
        let active = recover_lock(&state.vault);
        if !active.as_ref().is_some_and(|v| {
            v.is_unlocked()
                && v.same_session(&self.vault)
                && v.workspace_id() == self.vault.workspace_id()
                && v.root() == self.vault.root()
                && state.session_epoch.load(Ordering::SeqCst) == self.epoch
        }) {
            return Err(AppError::Locked);
        }
        Ok(())
    }

    fn run<T>(&self, state: &AppState, task: impl FnOnce() -> Result<T>) -> Result<T> {
        self.check(state)?;
        // Enter only on the blocking thread. No TLS guard is held across await.
        let _session = v2::enter_epoch(self.epoch);
        let result = task();
        self.check(state)?;
        result
    }
}

async fn run_locker_blocking<T, F>(task: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|_| AppError::Other("寄存柜后台任务异常中断，请查询原操作状态后继续。".into()))?
}

pub(super) async fn with_locker_io<T, F>(app: AppHandle, state: &AppState, task: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(AppHandle, &AppState) -> Result<T> + Send + 'static,
{
    // Capture at IPC dispatch, not after a queued worker eventually starts.
    let session = LockerIoSession::capture(state)?;
    run_locker_blocking(move || {
        let state = app.state::<AppState>();
        session.run(state.inner(), || task(app.clone(), state.inner()))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::s3::S3Config;
    use std::net::TcpListener;
    use std::sync::{atomic::AtomicBool, Arc};
    use std::time::{Duration, Instant};

    struct Fixture {
        root: PathBuf,
        state: AppState,
    }
    impl Fixture {
        fn new(endpoint: &str, worker: bool) -> Self {
            let root =
                std::env::temp_dir().join(format!("locker-io-test-{}", uuid::Uuid::new_v4()));
            let (vault, mut recovery) = Vault::init(
                &root.join("vault"),
                "test-password",
                crate::vault::header::KdfParams::new(
                    crate::vault::kdf::MEM_FLOOR_KIB,
                    crate::vault::kdf::ITERS_FLOOR,
                    1,
                ),
            )
            .unwrap();
            recovery.zeroize();
            let mut config = crate::app_config::AppConfig::default();
            config.cloud_sync = Some(S3Config {
                endpoint: endpoint.into(),
                bucket: "qa-bucket".into(),
                region: "auto".into(),
                prefix: "qa/".into(),
                access_key_id: "qa-access".into(),
                secret_access_key: "qa-secret".into(),
            });
            let state = AppState::new_for_test(config);
            *recover_lock(&state.vault) = Some(vault.clone());
            if worker {
                let mut secrets = store::load_secrets(&vault).unwrap();
                secrets.locker_worker_base_url = Some(endpoint.into());
                secrets.locker_worker_secret = Some("qa-owner-secret".into());
                store::save_secrets(&vault, &secrets).unwrap();
            }
            Self { root, state }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            assert!(self
                .root
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("locker-io-test-"));
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
    fn listener() -> (String, TcpListener) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        (
            format!("http://{}", listener.local_addr().unwrap()),
            listener,
        )
    }
    fn request(listener: &TcpListener) -> (std::net::TcpStream, String, Vec<u8>) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(e) => panic!("local QA server did not receive a request: {}", e.kind()),
            }
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).unwrap();
        let length = head
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|v| v.trim().parse::<usize>().ok())
            })
            .unwrap_or(0);
        let mut body = vec![0; length];
        stream.read_exact(&mut body).unwrap();
        (stream, head, body)
    }
    fn response(mut stream: std::net::TcpStream, body: &[u8]) {
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
        stream.write_all(body).unwrap();
    }
    fn health() -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({"service":"file-locker","ok":true,"protocolVersion":2,"schemaVersion":2,
            "capabilities":["private-items","lookup","claims","resume","stop-share","cleanup-status"]})).unwrap()
    }

    #[test]
    fn native_runtime_connection_status_builds_and_drops_http_clients_on_blocking_pool() {
        let (base, listener) = listener();
        let fixture = Arc::new(Fixture::new(&base, true));
        let server = std::thread::spawn(move || {
            let (stream, head, _) = request(&listener);
            assert!(head.starts_with("GET /v2/health "));
            response(stream, &health());
        });
        let scope = LockerIoSession::capture(&fixture.state).unwrap();
        let value = tauri::async_runtime::block_on(async move {
            let caller = std::thread::current().id();
            run_locker_blocking(move || {
                scope.run(&fixture.state, || {
                    assert_ne!(std::thread::current().id(), caller);
                    let result = v2::locker_connection_status_work(&fixture.state, Some(false))?;
                    Ok(serde_json::to_value(result).unwrap())
                })
            })
            .await
        })
        .unwrap();
        server.join().unwrap();
        assert_eq!(value["storageConfigured"], true);
        assert_eq!(value["serviceReady"], true);
        assert!(value["error"].is_null());
    }

    #[test]
    fn native_runtime_storage_test_completes_real_local_put_get_delete() {
        let (base, listener) = listener();
        let fixture = Arc::new(Fixture::new(&base, false));
        let server = std::thread::spawn(move || {
            let mut paths = Vec::new();
            let mut payload = Vec::new();
            for method in ["PUT", "GET", "DELETE"] {
                let (stream, head, body) = request(&listener);
                let parts: Vec<_> = head.lines().next().unwrap().split_whitespace().collect();
                assert_eq!(parts[0], method);
                paths.push(parts[1].to_string());
                if method == "PUT" {
                    payload = body;
                }
                response(stream, if method == "GET" { &payload } else { b"" });
            }
            assert_eq!(paths.len(), 3);
            assert!(paths[0].contains("/locker-probes/"));
            assert!(paths.iter().all(|path| path == &paths[0]));
        });
        let scope = LockerIoSession::capture(&fixture.state).unwrap();
        let result = tauri::async_runtime::block_on(async move {
            run_locker_blocking(move || {
                scope.run(&fixture.state, || {
                    storage::locker_storage_test_work(&fixture.state, None, None, None)
                })
            })
            .await
        })
        .unwrap();
        server.join().unwrap();
        assert!(result.ok && result.saved_config);
    }

    #[test]
    fn native_runtime_network_failure_returns_connection_error_instead_of_panicking() {
        let (base, listener) = listener();
        let fixture = Arc::new(Fixture::new(&base, true));
        let server = std::thread::spawn(move || {
            let (mut stream, head, _) = request(&listener);
            assert!(head.starts_with("GET /v2/health "));
            stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").unwrap();
        });
        let scope = LockerIoSession::capture(&fixture.state).unwrap();
        let value = tauri::async_runtime::block_on(async move {
            run_locker_blocking(move || {
                scope.run(&fixture.state, || {
                    let result = v2::locker_connection_status_work(&fixture.state, Some(false))?;
                    Ok(serde_json::to_value(result).unwrap())
                })
            })
            .await
        })
        .unwrap();
        server.join().unwrap();
        assert_eq!(value["storageConfigured"], true);
        assert_eq!(value["serviceReady"], false);
        assert_eq!(value["serviceVerified"], false);
        assert!(value["error"].as_str().is_some_and(|e| !e.is_empty()));
    }

    #[test]
    fn queued_request_rejects_a_new_session_before_executing_its_body() {
        let fixture = Arc::new(Fixture::new("http://127.0.0.1:1", false));
        let scope = LockerIoSession::capture(&fixture.state).unwrap();
        fixture.state.session_epoch.fetch_add(1, Ordering::SeqCst);
        let executed = Arc::new(AtomicBool::new(false));
        let seen = executed.clone();
        let result = tauri::async_runtime::block_on(async move {
            run_locker_blocking(move || {
                scope.run(&fixture.state, || {
                    seen.store(true, Ordering::SeqCst);
                    Ok(())
                })
            })
            .await
        });
        assert!(matches!(result, Err(AppError::Locked)));
        assert!(!executed.load(Ordering::SeqCst));
    }

    #[test]
    fn late_network_result_cannot_cross_a_lock_and_reunlock_epoch() {
        let (base, listener) = listener();
        let fixture = Arc::new(Fixture::new(&base, true));
        let incoming = fixture.clone();
        let server = std::thread::spawn(move || {
            let (stream, _, _) = request(&listener);
            incoming.state.session_epoch.fetch_add(1, Ordering::SeqCst);
            response(stream, &health());
        });
        let scope = LockerIoSession::capture(&fixture.state).unwrap();
        let result = tauri::async_runtime::block_on(async move {
            run_locker_blocking(move || {
                scope.run(&fixture.state, || {
                    v2::locker_connection_status_work(&fixture.state, Some(false)).map(|_| ())
                })
            })
            .await
        });
        server.join().unwrap();
        assert!(matches!(result, Err(AppError::Locked)));
    }
}
