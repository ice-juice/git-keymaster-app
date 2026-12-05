//! Full encrypted pull/resolve/CAS/push against a loopback-only object store.
use super::*;
use crate::sync::conflicts::{ConflictChoice, ConflictResolution};
use crate::sync::s3::S3Config;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[path = "group_sync_tests.rs"]
mod group_sync_tests;

#[derive(Default)]
struct Objects {
    items: HashMap<String, (Vec<u8>, String)>,
    generation: u64,
    fail_commit: bool,
}
struct Cloud {
    client: S3Client,
    objects: Arc<Mutex<Objects>>,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl Cloud {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let objects = Arc::new(Mutex::new(Objects::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, done) = (objects.clone(), stop.clone());
        let worker = std::thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                let (mut stream, _) = match listener.accept() {
                    Ok(stream) => stream,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(2));
                        continue;
                    }
                    Err(e) => panic!("{e}"),
                };
                // Accepted Windows sockets inherit nonblocking mode from the listener.
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let mut bytes = Vec::new();
                let mut buffer = [0; 4096];
                let end = loop {
                    let n = stream.read(&mut buffer).unwrap();
                    assert!(n > 0);
                    bytes.extend_from_slice(&buffer[..n]);
                    if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                        break end + 4;
                    }
                };
                let header = String::from_utf8_lossy(&bytes[..end]).to_string();
                let mut lines = header.lines();
                let first: Vec<_> = lines.next().unwrap().split_whitespace().collect();
                let (method, path) = (first[0], first[1].to_owned());
                let headers: HashMap<_, _> = lines
                    .filter_map(|line| line.split_once(':'))
                    .map(|(k, v)| (k.to_ascii_lowercase(), v.trim().to_owned()))
                    .collect();
                let size = headers
                    .get("content-length")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);
                while bytes.len() < end + size {
                    let n = stream.read(&mut buffer).unwrap();
                    assert!(n > 0);
                    bytes.extend_from_slice(&buffer[..n]);
                }
                let mut objects = shared.lock().unwrap();
                let current = objects.items.get(&path).cloned();
                let (status, body, etag) = if method == "PUT" {
                    let mismatch = headers
                        .get("if-match")
                        .is_some_and(|expected| current.as_ref().map(|(_, e)| e) != Some(expected))
                        || (headers.contains_key("if-none-match") && current.is_some());
                    if mismatch {
                        (412, Vec::new(), String::new())
                    } else if path.ends_with("/manifest.enc") && objects.fail_commit {
                        objects.fail_commit = false;
                        (503, Vec::new(), String::new())
                    } else {
                        objects.generation += 1;
                        let etag = format!("\"{}\"", objects.generation);
                        objects
                            .items
                            .insert(path, (bytes[end..end + size].to_vec(), etag.clone()));
                        (200, Vec::new(), etag)
                    }
                } else {
                    assert_eq!(method, "GET");
                    current
                        .map(|(b, e)| (200, b, e))
                        .unwrap_or((404, Vec::new(), String::new()))
                };
                drop(objects);
                let response = format!("HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nETag: {etag}\r\nConnection: close\r\n\r\n", body.len());
                stream.write_all(response.as_bytes()).unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        let client = S3Client::new(S3Config {
            endpoint: format!("http://{address}"),
            bucket: "synthetic".into(),
            region: "auto".into(),
            access_key_id: "synthetic".into(),
            secret_access_key: "synthetic".into(),
            prefix: String::new(),
        })
        .unwrap();
        Self {
            client,
            objects,
            stop,
            worker: Some(worker),
        }
    }
    fn manifest(&self) -> Vec<u8> {
        self.objects.lock().unwrap().items["/synthetic/manifest.enc"]
            .0
            .clone()
    }
}
impl Drop for Cloud {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.worker.take().unwrap().join();
    }
}

struct Devices {
    local: Vault,
    remote: Vault,
    roots: Vec<PathBuf>,
}
impl Devices {
    fn new() -> Self {
        let roots: Vec<_> = (0..2)
            .map(|_| {
                std::env::temp_dir().join(format!(
                    ".gkm-restore-conflict-test-{}",
                    uuid::Uuid::new_v4()
                ))
            })
            .collect();
        let kdf = crate::vault::header::KdfParams::new(
            crate::vault::kdf::MEM_FLOOR_KIB,
            crate::vault::kdf::ITERS_FLOOR,
            1,
        );
        let (local, recovery) = Vault::init(&roots[0], "synthetic-password", kdf).unwrap();
        for sub in [
            "data", "keys", "backups", "sync", "ssh-keys", "ssh", "icons", "blobs",
        ] {
            std::fs::create_dir_all(roots[1].join(sub)).unwrap();
        }
        std::fs::copy(roots[0].join("vault.json"), roots[1].join("vault.json")).unwrap();
        let mut remote = Vault::load(&roots[1]).unwrap();
        remote.unlock_with_recovery(&recovery).unwrap();
        for (vault, seed, at, digits) in [
            (&local, "LOCAL-SYNTHETIC-SEED", "2026-11-01T00:00:00Z", 6),
            (&remote, "REMOTE-SYNTHETIC-SEED", "2026-11-02T00:00:00Z", 8),
        ] {
            // Avoid ever reading or deploying the user's SSH configuration.
            std::fs::write(vault.root().join("ssh/config"), "").unwrap();
            let mut secrets = Secrets::default();
            secrets.totp_seeds.insert("a".into(), seed.into());
            let data = TotpData { entries: vec![serde_json::from_value(serde_json::json!({
                "id":"a", "issuer":"Synthetic", "account":"demo@example.test", "algorithm":"SHA1", "digits":digits,
                "period":30, "sortOrder":0, "createdAt":at, "updatedAt":at,
            })).unwrap()], ..Default::default() };
            store::transaction(vault, || {
                store::save_secrets(vault, &secrets)?;
                store::save_totp(vault, &data)
            })
            .unwrap();
        }
        Self {
            local,
            remote,
            roots,
        }
    }
    fn backups(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.local.root().join("data"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("totp-conflict-backup-")
            })
            .collect()
    }
}
impl Drop for Devices {
    fn drop(&mut self) {
        for root in &self.roots {
            let _ = std::fs::remove_dir_all(root);
        }
    }
}

fn decisions(error: AppError, choice: ConflictChoice) -> Vec<ConflictResolution> {
    let (AppError::SyncConflicts(items) | AppError::SyncConflictStale(items)) = error else {
        panic!("expected conflict: {error}")
    };
    assert_eq!(items.len(), 1);
    items
        .into_iter()
        .map(|c| ConflictResolution {
            id: c.id,
            local_version: c.local.version,
            remote_version: c.remote.version,
            choice,
        })
        .collect()
}

#[test]
fn encrypted_multidevice_resolution_stale_selection_backup_and_upload_retry() {
    for choice in [
        ConflictChoice::Local,
        ConflictChoice::Remote,
        ConflictChoice::Both,
    ] {
        let cloud = Cloud::new();
        let devices = Devices::new();
        push_to_cloud(&devices.remote, &cloud.client).unwrap();
        let original_manifest = cloud.manifest();
        let choices = decisions(
            pull_then_maybe_push(&devices.local, &cloud.client).unwrap_err(),
            choice,
        );
        assert_eq!(
            store::load_secrets(&devices.local).unwrap().totp_seeds["a"],
            "LOCAL-SYNTHETIC-SEED"
        );
        assert_eq!(cloud.manifest(), original_manifest);
        assert!(devices.backups().is_empty());

        let mut edited = store::load_totp(&devices.local).unwrap();
        edited.entries[0].note = Some("edited after preview".into());
        store::save_totp(&devices.local, &edited).unwrap();
        let choices = decisions(
            pull_then_maybe_push_resolving(
                &devices.local,
                &cloud.client,
                BlobSyncScope::All,
                None,
                Some(&choices),
            )
            .unwrap_err(),
            choice,
        );
        assert_eq!(cloud.manifest(), original_manifest);
        assert!(devices.backups().is_empty());

        if choice == ConflictChoice::Both {
            cloud.objects.lock().unwrap().fail_commit = true;
        }
        let outcome = pull_then_maybe_push_resolving(
            &devices.local,
            &cloud.client,
            BlobSyncScope::All,
            None,
            Some(&choices),
        );
        if choice == ConflictChoice::Both {
            assert!(outcome.unwrap_err().to_string().contains("已保存到本机"));
            assert_eq!(cloud.manifest(), original_manifest);
            pull_then_maybe_push(&devices.local, &cloud.client).unwrap();
        } else {
            outcome.unwrap();
        }
        let backups = devices.backups();
        assert_eq!(backups.len(), 1);
        let encrypted = std::fs::read(&backups[0]).unwrap();
        assert!(!String::from_utf8_lossy(&encrypted).contains("SYNTHETIC-SEED"));
        let plaintext = decrypt_payload(
            &devices
                .local
                .subkey(crate::vault::crypto::LABEL_METADATA)
                .unwrap(),
            &encrypted,
        )
        .unwrap();
        let backup = String::from_utf8(plaintext).unwrap();
        assert!(
            backup.contains("LOCAL-SYNTHETIC-SEED") && backup.contains("REMOTE-SYNTHETIC-SEED")
        );

        pull_then_maybe_push(&devices.remote, &cloud.client).unwrap();
        pull_then_maybe_push(&devices.local, &cloud.client).unwrap();
        let l = store::load_totp(&devices.local).unwrap();
        let r = store::load_totp(&devices.remote).unwrap();
        assert_eq!(
            l.entries.len(),
            if choice == ConflictChoice::Both { 2 } else { 1 }
        );
        assert_eq!(l.entries.len(), r.entries.len());
        assert_eq!(
            store::load_secrets(&devices.local).unwrap().totp_seeds,
            store::load_secrets(&devices.remote).unwrap().totp_seeds
        );
        assert_eq!(devices.backups().len(), 1);
    }
}
