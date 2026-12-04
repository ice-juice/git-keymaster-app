//! Opt-in live Cloudflare acceptance runner. Never run from normal tests/builds.
//!
//! cargo build --locked --example cloudflare_live_qa
//! cloudflare_live_qa sync-new --qa-dir <repo>/.xiaojiu/cloudflare-live-qa-NAME
//!   --account-id <exact-account-id> --bucket <explicit-qa-bucket> --prefix qa/
//! cloudflare_live_qa resume --qa-dir <same-dir> --task-id <printed-id>
//!   --account-id <same-account-id> --bucket <same-bucket>
//!
//! Modes: sync-new, locker-new, locker-reuse, resume. Exit: 0 verified, 3 waiting
//! for user/external state, 2 failure. No token, Secret Access Key, Worker secret,
//! or recovery key is printed. Result credentials stay in the QA encrypted vault.
//! The fixed password below is FOR THIS MARKED QA VAULT ONLY, not user data.
use app_lib::{
    app_config::AppConfig,
    cloudflare::{
        onboarding::{self, SetupRequest, SetupResult, SetupStatus},
        CfResult,
    },
    commands::{locker, recover_lock, AppState},
    error::Result as AppResult,
    locker::worker::{self, WorkerEndpoint},
    sync::s3::{S3Client, S3Config},
    vault::{self, crypto, Vault},
};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use zeroize::{Zeroize, Zeroizing};

const QA_PASSWORD: &str = "GkmCloudflareLiveQa-2026-only!";
const QA_KIND: &str = "git-keymaster-cloudflare-live-qa-v1";
const QA_LABEL: &[u8] = b"cloudflare-live-qa-ledger-v1";
type QaResult<T> = Result<T, Failure>;
struct Failure {
    stage: &'static str,
    code: String,
}
fn fail(stage: &'static str, code: &str) -> Failure {
    Failure {
        stage,
        code: code.into(),
    }
}
fn require(value: bool, stage: &'static str, code: &str) -> QaResult<()> {
    if value {
        Ok(())
    } else {
        Err(fail(stage, code))
    }
}
fn app<T>(stage: &'static str, result: AppResult<T>) -> QaResult<T> {
    result.map_err(|e| fail(stage, e.code()))
}
fn cf<T>(stage: &'static str, result: CfResult<T>) -> QaResult<T> {
    result.map_err(|e| fail(stage, &e.code))
}
fn io<T>(stage: &'static str, result: std::io::Result<T>) -> QaResult<T> {
    result.map_err(|_| fail(stage, "LOCAL_IO"))
}
fn emit(value: Value) {
    println!("{value}");
}

struct Args {
    mode: String,
    qa_dir: PathBuf,
    account: String,
    bucket: String,
    prefix: String,
    task: Option<String>,
    timeout: Duration,
}
fn args() -> QaResult<Args> {
    let mut raw = std::env::args().skip(1);
    let mode = raw
        .next()
        .ok_or_else(|| fail("arguments", "MODE_REQUIRED"))?;
    require(
        matches!(
            mode.as_str(),
            "sync-new" | "locker-new" | "locker-reuse" | "resume"
        ),
        "arguments",
        "INVALID_MODE",
    )?;
    let mut values = HashMap::new();
    while let Some(key) = raw.next() {
        require(
            matches!(
                key.as_str(),
                "--qa-dir"
                    | "--account-id"
                    | "--bucket"
                    | "--prefix"
                    | "--task-id"
                    | "--timeout-seconds"
            ),
            "arguments",
            "UNKNOWN_ARGUMENT",
        )?;
        let value = raw
            .next()
            .ok_or_else(|| fail("arguments", "VALUE_REQUIRED"))?;
        require(
            values.insert(key, value).is_none(),
            "arguments",
            "DUPLICATE_ARGUMENT",
        )?;
    }
    let mut take = |name: &str| {
        values
            .remove(name)
            .ok_or_else(|| fail("arguments", "REQUIRED_ARGUMENT_MISSING"))
    };
    let qa_dir = PathBuf::from(take("--qa-dir")?);
    let account = take("--account-id")?;
    let bucket = take("--bucket")?;
    require(
        account.len() == 32 && account.bytes().all(|c| c.is_ascii_hexdigit()),
        "arguments",
        "INVALID_ACCOUNT",
    )?;
    require(
        (3..=63).contains(&bucket.len())
            && bucket
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            && !bucket.starts_with('-')
            && !bucket.ends_with('-'),
        "arguments",
        "INVALID_BUCKET",
    )?;
    let prefix = values.remove("--prefix").unwrap_or_else(|| "qa/".into());
    let task = values.remove("--task-id");
    require(
        (mode == "resume") == task.is_some(),
        "arguments",
        "RESUME_REQUIRES_EXACT_TASK",
    )?;
    if let Some(task) = &task {
        require(
            uuid::Uuid::parse_str(task).is_ok(),
            "arguments",
            "INVALID_TASK",
        )?;
    }
    let timeout = values
        .remove("--timeout-seconds")
        .map(|s| s.parse::<u64>())
        .transpose()
        .map_err(|_| fail("arguments", "INVALID_TIMEOUT"))?
        .unwrap_or(900);
    require(
        (10..=3600).contains(&timeout),
        "arguments",
        "INVALID_TIMEOUT",
    )?;
    Ok(Args {
        mode,
        qa_dir,
        account,
        bucket,
        prefix,
        task,
        timeout: Duration::from_secs(timeout),
    })
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}
fn reject_links(path: &Path) -> QaResult<()> {
    let metadata = io("qa_path", fs::symlink_metadata(path))?;
    require(!is_link(&metadata), "qa_path", "LINKS_NOT_ALLOWED")?;
    if metadata.is_dir() {
        for entry in io("qa_path", fs::read_dir(path))? {
            reject_links(&io("qa_path", entry)?.path())?;
        }
    }
    Ok(())
}
fn prepare_directory(input: &Path) -> QaResult<(PathBuf, fs::File)> {
    require(
        input.is_absolute()
            && !input
                .components()
                .any(|p| matches!(p, Component::ParentDir)),
        "qa_path",
        "ABSOLUTE_QA_PATH_REQUIRED",
    )?;
    let repo = io(
        "qa_path",
        fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")),
    )?;
    let allowed = io("qa_path", fs::canonicalize(repo.join(".xiaojiu")))?;
    let parent = io(
        "qa_path",
        fs::canonicalize(
            input
                .parent()
                .ok_or_else(|| fail("qa_path", "INVALID_QA_PATH"))?,
        ),
    )?;
    let name = input
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| fail("qa_path", "INVALID_QA_NAME"))?;
    require(
        parent == allowed
            && name.starts_with("cloudflare-live-qa-")
            && name.len() > "cloudflare-live-qa-".len(),
        "qa_path",
        "ONLY_DEDICATED_REPOSITORY_QA_DIRECTORY_ALLOWED",
    )?;
    let root = parent.join(name);
    if !root.exists() {
        io("qa_path", fs::create_dir(&root))?;
    }
    reject_links(&root)?;
    let marker = root.join("qa-marker.json");
    if !marker.exists() {
        require(
            io("qa_path", fs::read_dir(&root))?.next().is_none(),
            "qa_path",
            "EXISTING_UNMARKED_DIRECTORY_REFUSED",
        )?;
        io(
            "qa_marker",
            fs::write(
                &marker,
                serde_json::to_vec(&json!({"kind":QA_KIND,"root":root}))
                    .map_err(|_| fail("qa_marker", "JSON"))?,
            ),
        )?;
    } else {
        let value: Value = serde_json::from_slice(&io("qa_marker", fs::read(&marker))?)
            .map_err(|_| fail("qa_marker", "INVALID_MARKER"))?;
        require(
            value.get("kind").and_then(Value::as_str) == Some(QA_KIND)
                && value.get("root").and_then(Value::as_str) == root.to_str(),
            "qa_marker",
            "MARKER_MISMATCH",
        )?;
    }
    vault::restrict_dir_to_owner(&root);
    let lock = io(
        "qa_lock",
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("runner.lock")),
    )?;
    io("qa_lock", lock.try_lock_exclusive())?;
    Ok((root, lock))
}

#[derive(Default, Serialize, Deserialize)]
struct Ledger {
    epoch: u64,
    tasks: Vec<Task>,
    sync_source: Option<S3Config>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Task {
    id: String,
    target: String,
    storage_mode: String,
    account: String,
    bucket: String,
    prefix: String,
    applied: bool,
}
impl Drop for Ledger {
    fn drop(&mut self) {
        if let Some(c) = self.sync_source.as_mut() {
            c.secret_access_key.zeroize();
        }
    }
}
fn ledger_path(vault: &Vault) -> PathBuf {
    vault.root().join("data/cloudflare-live-qa.enc")
}
fn load_ledger(vault: &Vault) -> QaResult<Ledger> {
    let path = ledger_path(vault);
    if !path.exists() {
        return Ok(Ledger::default());
    }
    let bytes = io("ledger_read", fs::read(path))?;
    require(
        bytes.len() > crypto::XNONCE_LEN && bytes.len() < 1024 * 1024,
        "ledger_read",
        "INVALID_ENVELOPE",
    )?;
    let key = Zeroizing::new(app("ledger_key", vault.subkey(QA_LABEL))?);
    let mut nonce = [0; crypto::XNONCE_LEN];
    nonce.copy_from_slice(&bytes[..crypto::XNONCE_LEN]);
    let plain = Zeroizing::new(app(
        "ledger_decrypt",
        crypto::aead_decrypt(&key, &nonce, &bytes[crypto::XNONCE_LEN..]),
    )?);
    serde_json::from_slice(&plain).map_err(|_| fail("ledger_read", "INVALID_LEDGER"))
}
fn save_ledger(vault: &Vault, ledger: &Ledger) -> QaResult<()> {
    let key = Zeroizing::new(app("ledger_key", vault.subkey(QA_LABEL))?);
    let plain =
        Zeroizing::new(serde_json::to_vec(ledger).map_err(|_| fail("ledger_write", "JSON"))?);
    let nonce = crypto::new_nonce();
    let mut bytes = nonce.to_vec();
    bytes.extend(app(
        "ledger_encrypt",
        crypto::aead_encrypt(&key, &nonce, &plain),
    )?);
    app(
        "ledger_write",
        vault::atomic_write(&ledger_path(vault), &bytes),
    )
}
fn open_vault(root: &Path) -> QaResult<Vault> {
    let path = root.join("vault");
    if Vault::exists(&path) {
        let mut vault = app("vault_load", Vault::load(&path))?;
        app("vault_unlock", vault.unlock_with_password(QA_PASSWORD))?;
        Ok(vault)
    } else {
        require(
            !path.exists() || io("vault_path", fs::read_dir(&path))?.next().is_none(),
            "vault_path",
            "NON_QA_VAULT_REFUSED",
        )?;
        let (vault, mut recovery) = app(
            "vault_init",
            Vault::init(
                &path,
                QA_PASSWORD,
                app_lib::vault::header::KdfParams::new(
                    app_lib::vault::kdf::MEM_FLOOR_KIB,
                    app_lib::vault::kdf::ITERS_FLOOR,
                    1,
                ),
            ),
        )?;
        recovery.zeroize();
        Ok(vault)
    }
}

fn progress(status: &SetupStatus) -> Value {
    json!({"event":"progress","taskId":status.task_id,"target":status.target,"storageMode":status.storage_mode,
        "phase":status.phase,"running":status.running,"accountId":status.account_id,"bucket":status.bucket_name,
        "errorCode":status.error_code,"canResume":status.can_resume,"activationUrl":status.activation_url})
}
fn sync_unchanged(state: &AppState, baseline: &Option<S3Config>) -> QaResult<()> {
    require(
        recover_lock(&state.config).cloud_sync == *baseline
            && recover_lock(&state.config).auto_sync_minutes == 0
            && !state.pending_full_sync.load(Ordering::SeqCst)
            && !state.pending_edit_publish.load(Ordering::SeqCst)
            && !state.auto_sync_busy.load(Ordering::SeqCst),
        "sync_boundary",
        "UNEXPECTED_SYNC_MUTATION",
    )
}
fn assert_redacted(state: &AppState, vault: &Vault, result: &SetupResult) -> QaResult<()> {
    let view = app("storage_get", locker::storage_state(state, vault))?;
    require(
        view.has_secret
            && view
                .config
                .as_ref()
                .is_some_and(|c| c.secret_access_key.is_empty()),
        "storage_redaction",
        "SECRET_RETURNED_OR_MISSING",
    )?;
    let encoded = serde_json::to_string(&view).map_err(|_| fail("storage_redaction", "JSON"))?;
    require(
        !encoded.contains(&result.config.secret_access_key)
            && !result
                .worker
                .as_ref()
                .is_some_and(|w| !w.shared_secret.is_empty() && encoded.contains(&w.shared_secret)),
        "storage_redaction",
        "SECRET_LEAK",
    )
}
fn verify_service(config: &S3Config, worker: &onboarding::WorkerResult) -> QaResult<()> {
    let client = app("service_client", S3Client::new(config.clone()))?;
    let endpoint = WorkerEndpoint {
        base: worker.base_url.clone(),
        secret: worker.shared_secret.clone(),
    };
    app("service_health", worker::v2_health(&endpoint, None))?;
    let path = format!("locker-probes/live-qa-{}", uuid::Uuid::new_v4());
    let bytes = b"git-keymaster-live-binding-qa";
    let checked = (|| -> QaResult<()> {
        app("service_probe_put", client.put_object(&path, bytes))?;
        let value: Value = app(
            "service_probe_binding",
            worker::v2_json(
                &endpoint,
                "POST",
                "/v2/probe",
                Some(&json!({"objectKey":client.full_key(&path),"cipherSize":bytes.len()})),
                true,
                None,
            ),
        )?;
        require(
            value.get("objectExists").and_then(Value::as_bool) == Some(true),
            "service_probe_binding",
            "BINDING_MISMATCH",
        )
    })();
    let cleanup = app("service_probe_cleanup", client.delete_object(&path));
    cleanup?;
    checked
}

/// This audit is a cleanup locator, not permission to delete every named object.
/// Names are allocated before creation; a reused bucket is never task-owned.
/// The production encrypted checkpoint remains the source of ownership receipts.
struct ResourceAudit {
    vault: Vault,
    root: PathBuf,
    epoch: u64,
    task: Option<String>,
    outcome: String,
}
impl ResourceAudit {
    fn new(vault: &Vault, root: &Path, epoch: u64) -> Self {
        Self {
            vault: vault.clone(),
            root: root.to_owned(),
            epoch,
            task: None,
            outcome: "failed".into(),
        }
    }

    fn capture(&self, terminal: bool) -> QaResult<()> {
        let Some(task) = self.task.as_deref() else {
            return Ok(());
        };
        require(
            uuid::Uuid::parse_str(task).is_ok(),
            "resource_audit",
            "INVALID_TASK",
        )?;
        let ids = cf("resource_ids", onboarding::resource_ids(&self.vault, task))?;
        // Query only non-secret status. No raw Record, SetupResult or config is
        // serialized here, even if the backend adds fields to those types later.
        let status = onboarding::status(&self.vault, self.epoch, Some(task))
            .ok()
            .flatten();
        let target = status.as_ref().map(|s| s.target.as_str());
        let storage_mode = status.as_ref().map(|s| s.storage_mode.as_str());
        let locker_target = target == Some("locker");
        let summary = json!({
            "event": "resource_ids",
            "schemaVersion": 1,
            "taskId": ids.task_id,
            "capturedAt": app_lib::util::now_rfc3339(),
            "terminal": terminal,
            "outcome": if terminal { Some(self.outcome.as_str()) } else { None },
            "target": target,
            "storageMode": storage_mode,
            "phase": status.as_ref().map(|s| s.phase.as_str()),
            "running": status.as_ref().map(|s| s.running),
            "resources": {
                "accountId": ids.account_id,
                "bucketName": ids.bucket_name,
                "plannedWorkerName": if locker_target { Some(ids.worker_name.as_str()) } else { None },
                "plannedDatabaseName": if locker_target { Some(ids.database_name.as_str()) } else { None },
                "databaseId": ids.database_id,
                "dataCredentialResourceId": ids.data_token_id,
                "deploymentCredentialResourceId": ids.deploy_token_id,
            },
            "cleanup": {
                "requiresCheckpointAndCloudReconciliation": true,
                "bucketIsReused": storage_mode.map(|mode| mode == "reuseSync"),
                "deleteReusedBucket": false,
                "plannedNameProvesCreation": false,
            },
        });
        let encoded =
            serde_json::to_vec_pretty(&summary).map_err(|_| fail("resource_audit", "JSON"))?;
        app(
            "resource_audit_write",
            vault::atomic_write(
                &self.root.join(format!("resource-ids-{task}.json")),
                &encoded,
            ),
        )?;
        if terminal {
            emit(summary);
        }
        Ok(())
    }
}
impl Drop for ResourceAudit {
    fn drop(&mut self) {
        // Runs for successful returns and every `?` failure after the task is
        // identified. Do not hide the original result if local evidence fails.
        if let Err(error) = self.capture(true) {
            emit(
                json!({"event":"resource_audit_failed","taskId":self.task,"stage":error.stage,"code":error.code}),
            );
        }
    }
}

fn run() -> QaResult<i32> {
    let args = args()?;
    let (root, _lock) = prepare_directory(&args.qa_dir)?;
    let vault = open_vault(&root)?;
    let mut ledger = load_ledger(&vault)?;
    ledger.epoch = ledger
        .epoch
        .checked_add(1)
        .ok_or_else(|| fail("session", "EPOCH_OVERFLOW"))?;
    save_ledger(&vault, &ledger)?;
    let epoch = ledger.epoch;
    let mut config = AppConfig::default();
    config.workspace_path = Some(vault.root().to_string_lossy().into_owned());
    config.auto_sync_minutes = 0;
    config.initial_cloud_sync_done = true;
    // QA fixture for the saved-sync reuse branch. Credentials came from a real
    // earlier sync-new task; this does not call the save-and-start-sync command.
    config.cloud_sync = ledger.sync_source.clone();
    let baseline = config.cloud_sync.clone();
    let state = Arc::new(AppState::with_config(config));
    *recover_lock(&state.vault) = Some(vault.clone());
    state.session_epoch.store(epoch, Ordering::SeqCst);
    let current = state.clone();
    let expected = vault.clone();
    let alive = Arc::new(AtomicBool::new(true));
    let live = alive.clone();
    let valid: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || {
        if !live.load(Ordering::SeqCst) || current.session_epoch.load(Ordering::SeqCst) != epoch {
            return false;
        }
        let ok = recover_lock(&current.vault).as_ref().is_some_and(|v| {
            v.is_unlocked() && v.same_session(&expected) && v.root() == expected.root()
        });
        ok
    });
    let initial_revision = app("storage_revision", locker::storage_revision(&state, &vault))?;
    let mut resource_audit = ResourceAudit::new(&vault, &root, epoch);
    let initial = if args.mode == "resume" {
        let task = ledger
            .tasks
            .iter()
            .find(|t| Some(&t.id) == args.task.as_ref())
            .cloned()
            .ok_or_else(|| fail("resume", "TASK_NOT_IN_QA_LEDGER"))?;
        require(
            task.account == args.account && task.bucket == args.bucket,
            "resume",
            "EXPLICIT_RESOURCE_MISMATCH",
        )?;
        resource_audit.task = Some(task.id.clone());
        // The original selected account is already persisted in the checkpoint.
        // Passing no account avoids attempting a new selection before auth lists exist.
        cf(
            "resume",
            onboarding::resume(vault.clone(), epoch, &task.id, None, None, valid.clone()),
        )?
    } else {
        require(
            !ledger
                .tasks
                .iter()
                .any(|t| t.account == args.account && t.bucket == args.bucket && !t.applied),
            "start",
            "USE_RESUME_FOR_EXISTING_QA_TASK",
        )?;
        let target = if args.mode == "sync-new" {
            "sync"
        } else {
            "locker"
        };
        let mode = if args.mode == "locker-reuse" {
            "reuseSync"
        } else {
            "new"
        };
        let reuse = if mode == "reuseSync" {
            let c = ledger
                .sync_source
                .clone()
                .ok_or_else(|| fail("reuse", "RUN_SYNC_NEW_FIRST"))?;
            require(
                c.bucket == args.bucket
                    && onboarding::r2_identity(&c.endpoint).is_some_and(|(a, _)| a == args.account),
                "reuse",
                "EXPLICIT_RESOURCE_MISMATCH",
            )?;
            Some(c)
        } else {
            None
        };
        let request = SetupRequest {
            target: target.into(),
            storage_mode: mode.into(),
            bucket_name: args.bucket.clone(),
            prefix: args.prefix.clone(),
            account_id: Some(args.account.clone()),
        };
        let started = cf(
            "start",
            onboarding::start(vault.clone(), epoch, request, reuse, None, valid.clone()),
        )?;
        resource_audit.task = Some(started.task_id.clone());
        ledger.tasks.push(Task {
            id: started.task_id.clone(),
            target: target.into(),
            storage_mode: mode.into(),
            account: args.account.clone(),
            bucket: args.bucket.clone(),
            prefix: args.prefix.clone(),
            applied: false,
        });
        save_ledger(&vault, &ledger)?;
        started
    };
    let task_id = initial.task_id.clone();
    emit(
        json!({"event":"qa_context","qaDirectory":root,"workspaceId":vault.workspace_id(),"taskId":task_id,"cliProfile":app_lib::cloudflare::cli::PROFILE}),
    );
    let started = Instant::now();
    let mut last = String::new();
    let mut next = initial;
    loop {
        require(
            next.account_id.as_ref().is_none_or(|a| a == &args.account)
                && next.bucket_name == args.bucket,
            "resource_binding",
            "BACKEND_TARGET_CHANGED",
        )?;
        let view = progress(&next);
        let encoded = view.to_string();
        if encoded != last {
            emit(view);
            last = encoded;
            resource_audit.capture(false)?;
        }
        if !next.running {
            break;
        }
        if started.elapsed() > args.timeout {
            let _ = onboarding::cancel(&vault, &task_id);
            alive.store(false, Ordering::SeqCst);
            for _ in 0..100 {
                std::thread::sleep(Duration::from_millis(100));
                if let Ok(Some(s)) = onboarding::status(&vault, epoch, Some(&task_id)) {
                    if !s.running {
                        break;
                    }
                }
            }
            emit(
                json!({"event":"paused","phase":"runner_timeout","taskId":task_id,"canResume":true}),
            );
            resource_audit.outcome = "runner_timeout".into();
            return Ok(3);
        }
        std::thread::sleep(Duration::from_millis(750));
        next = cf("status", onboarding::status(&vault, epoch, Some(&task_id)))?
            .ok_or_else(|| fail("status", "TASK_MISSING"))?;
    }
    sync_unchanged(&state, &baseline)?;
    if next.phase != "ready" {
        resource_audit.outcome = next.phase.clone();
        emit(
            json!({"event":"checkpoint_retained","taskId":task_id,"phase":next.phase,"bucket":args.bucket,"accountId":args.account,"canResume":next.can_resume}),
        );
        return if next.phase == "awaiting_r2_activation"
            || next.phase == "awaiting_account"
            || next.phase == "cancelled"
        {
            Ok(3)
        } else {
            Err(fail(
                "onboarding",
                next.error_code.as_deref().unwrap_or("NOT_READY"),
            ))
        };
    }
    let mut result = cf("result", onboarding::result(&vault, epoch, &task_id))?;
    require(
        result.config.has_usable_secret()
            && result.config.bucket == args.bucket
            && onboarding::r2_identity(&result.config.endpoint)
                .is_some_and(|(a, _)| a == args.account),
        "result_binding",
        "RESULT_TARGET_MISMATCH",
    )?;
    app(
        "storage_read_write_delete",
        locker::probe_storage(&app(
            "storage_client",
            S3Client::new(result.config.clone()),
        )?),
    )?;
    if result.target == "sync" {
        // The automatic sync result is a draft, not permission to upload a vault.
        ledger.sync_source = Some(result.config.clone());
        save_ledger(&vault, &ledger)?;
        emit(
            json!({"event":"assertions","taskId":task_id,"storageReadWriteDelete":true,"syncConfigurationUnchanged":true,"resultEncrypted":true,"automaticSyncStarted":false}),
        );
    } else {
        let w = result
            .worker
            .as_ref()
            .ok_or_else(|| fail("locker_result", "WORKER_MISSING"))?;
        let input = locker::LockerStorageWorkerInput {
            base_url: w.base_url.clone(),
            shared_secret: w.shared_secret.clone(),
        };
        app(
            "manual_save_api",
            locker::save_storage_config(
                &state,
                &vault,
                Some(result.config.clone()),
                "independent",
                &initial_revision,
                Some(input),
            ),
        )?;
        assert_redacted(&state, &vault, &result)?;
        // Exercise the same API with an empty secret and the same identity. The
        // final mode reflects the requested automatic route, including reuse.
        let view = app("manual_get_api", locker::storage_state(&state, &vault))?;
        let mode = if result.storage_mode == "reuseSync" {
            "reuseSync"
        } else {
            "independent"
        };
        app(
            "automatic_save_api",
            locker::save_storage_config(&state, &vault, view.config, mode, &view.revision, None),
        )?;
        assert_redacted(&state, &vault, &result)?;
        verify_service(&result.config, w)?;
        sync_unchanged(&state, &baseline)?;
        emit(
            json!({"event":"assertions","taskId":task_id,"manualSave":true,"automaticSave":true,"getRedacted":true,"storageReadWriteDelete":true,"workerHealth":true,"workerBucketBinding":true,"probeCleanup":true,"syncConfigurationUnchanged":true,"automaticSyncStarted":false,"workerUrl":w.base_url}),
        );
    }
    if let Some(task) = ledger.tasks.iter_mut().find(|t| t.id == task_id) {
        task.applied = true;
    }
    save_ledger(&vault, &ledger)?;
    result.config.secret_access_key.zeroize();
    if let Some(w) = result.worker.as_mut() {
        w.shared_secret.zeroize();
    }
    emit(
        json!({"event":"verified","taskId":task_id,"target":result.target,"bucket":args.bucket,"accountId":args.account}),
    );
    resource_audit.outcome = "verified".into();
    Ok(0)
}

fn main() {
    // Production errors can contain remote text. Only allowlisted error codes
    // and stages are printed; never Debug-print a Result, config, or checkpoint.
    let exit = match run() {
        Ok(code) => code,
        Err(error) => {
            emit(json!({"event":"failed","stage":error.stage,"code":error.code}));
            2
        }
    };
    std::process::exit(exit);
}
