//! Resumable shared R2 onboarding. Completing a task never changes sync settings.
use super::{
    cli::{self, Guard},
    store,
    toolchain::{self, Toolchain},
    CfError, CfResult,
};
use crate::app_config::NetworkProxy;
use crate::sync::s3::{S3Client, S3Config};
use crate::vault::Vault;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, Once, OnceLock,
};
use std::time::Duration;
use zeroize::Zeroize;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupRequest {
    pub target: String,
    pub storage_mode: String,
    pub bucket_name: String,
    pub prefix: String,
    pub account_id: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    pub name: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupStatus {
    pub task_id: String,
    pub target: String,
    pub storage_mode: String,
    pub phase: String,
    pub running: bool,
    pub accounts: Vec<Account>,
    pub account_id: Option<String>,
    pub bucket_name: String,
    pub message: String,
    pub error_code: Option<String>,
    pub error: Option<String>,
    pub activation_url: Option<String>,
    pub can_resume: bool,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerResult {
    pub base_url: String,
    pub shared_secret: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupResult {
    pub task_id: String,
    pub target: String,
    pub storage_mode: String,
    pub config: S3Config,
    pub worker: Option<WorkerResult>,
}

/// Non-secret identifiers for local diagnostics and cleanup of this exact task.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupResourceIds {
    pub task_id: String,
    pub account_id: Option<String>,
    pub bucket_name: String,
    pub worker_name: String,
    pub database_name: String,
    pub database_id: Option<String>,
    pub data_token_id: Option<String>,
    pub deploy_token_id: Option<String>,
}

pub fn resource_ids(vault: &Vault, task: &str) -> CfResult<SetupResourceIds> {
    let record = load_record(vault, task)?;
    Ok(SetupResourceIds {
        task_id: record.status.task_id.clone(),
        account_id: record.status.account_id.clone(),
        bucket_name: record.request.bucket_name.clone(),
        worker_name: record.worker_name.clone(),
        database_name: record.database_name.clone(),
        database_id: record.database_id.clone(),
        data_token_id: record.data_token_id.clone(),
        deploy_token_id: record.deploy_token_id.clone(),
    })
}

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    workspace_id: String,
    session_epoch: u64,
    #[serde(default)]
    session_nonce: String,
    request: SetupRequest,
    status: SetupStatus,
    config: Option<S3Config>,
    worker: Option<WorkerResult>,
    jurisdiction: String,
    bucket_created: bool,
    bucket_create_started: bool,
    credentials_started: bool,
    data_token_id: Option<String>,
    deploy_token_id: Option<String>,
    deploy_token: Option<String>,
    deploy_token_expiry: i64,
    database_id: Option<String>,
    worker_name: String,
    database_name: String,
    secret: Option<String>,
    needs_auth: bool,
}
impl Drop for Record {
    fn drop(&mut self) {
        if let Some(c) = self.config.as_mut() {
            c.secret_access_key.zeroize();
        }
        if let Some(w) = self.worker.as_mut() {
            w.shared_secret.zeroize();
        }
        if let Some(s) = self.secret.as_mut() {
            s.zeroize();
        }
        if let Some(s) = self.deploy_token.as_mut() {
            s.zeroize();
        }
    }
}
struct Job {
    status: Mutex<SetupStatus>,
    workspace_id: String,
    session_epoch: u64,
    cancel: Arc<AtomicBool>,
    exited: AtomicBool,
}
fn jobs() -> &'static Mutex<HashMap<String, Arc<Job>>> {
    static JOBS: OnceLock<Mutex<HashMap<String, Arc<Job>>>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}
fn session_nonce() -> &'static str {
    static NONCE: OnceLock<String> = OnceLock::new();
    NONCE.get_or_init(|| uuid::Uuid::new_v4().to_string())
}
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

thread_local! { static PRIVATE_SETUP_PANIC: Cell<bool> = const { Cell::new(false) }; }
/// The normal panic hook runs before catch_unwind. Filter only this private
/// worker scope so credentials in a provider panic never reach stderr/logs.
fn private_panic_scope() -> PrivatePanicScope {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !PRIVATE_SETUP_PANIC.try_with(Cell::get).unwrap_or(false) {
                previous(info);
            }
        }));
    });
    let prior = PRIVATE_SETUP_PANIC.with(|flag| flag.replace(true));
    PrivatePanicScope(prior)
}
struct PrivatePanicScope(bool);
impl Drop for PrivatePanicScope {
    fn drop(&mut self) {
        let _ = PRIVATE_SETUP_PANIC.try_with(|flag| flag.set(self.0));
    }
}

struct WorkerExitGuard(Arc<Job>);
impl Drop for WorkerExitGuard {
    fn drop(&mut self) {
        let mut status = lock(&self.0.status);
        if status.running {
            status.running = false;
            status.phase = "failed".into();
            status.error_code = Some("BACKGROUND_INTERRUPTED".into());
            status.error = Some("接入后台任务意外中断，已保存的进度可恢复，请继续".into());
            status.message = "接入后台任务意外中断，已保存的进度可恢复，请继续".into();
            status.can_resume = true;
        }
        drop(status);
        // No checkpoint writes may follow this lifecycle release.
        self.0.exited.store(true, Ordering::Release);
    }
}
fn job_status(job: &Job) -> SetupStatus {
    let mut status = lock(&job.status).clone();
    if !job.exited.load(Ordering::Acquire) {
        status.can_resume = false;
    }
    status
}
struct PreviousJob(Option<Arc<Job>>);
fn ensure_previous_worker_exited(vault: &Vault, task: &str) -> CfResult<PreviousJob> {
    let previous = lock(jobs()).get(task).cloned();
    if let Some(job) = &previous {
        if job.workspace_id != vault.workspace_id() {
            return Err(CfError::new(
                "SESSION_CHANGED",
                "此接入任务属于另一个工作空间",
            ));
        }
        if !job.exited.load(Ordering::Acquire) {
            return Err(CfError::new(
                "SETUP_BUSY",
                "上一轮接入仍在停止或保存进度，请稍后继续",
            ));
        }
    }
    Ok(PreviousJob(previous))
}

pub fn start(
    vault: Vault,
    epoch: u64,
    mut request: SetupRequest,
    reuse: Option<S3Config>,
    proxy: Option<NetworkProxy>,
    valid: Arc<dyn Fn() -> bool + Send + Sync>,
) -> CfResult<SetupStatus> {
    validate_request(&request)?;
    let task = uuid::Uuid::new_v4().to_string();
    let suffix = task.replace('-', "")[..12].to_string();
    let mut jurisdiction = "default".to_string();
    let config = if request.storage_mode == "reuseSync" {
        let cfg =
            reuse.ok_or_else(|| CfError::new("NO_REUSABLE_R2", "没有可沿用的已保存 R2 连接"))?;
        let (account, region) = r2_identity(&cfg.endpoint).ok_or_else(|| {
            CfError::new(
                "NO_REUSABLE_R2",
                "已保存的存储不是可识别的 Cloudflare R2 端点",
            )
        })?;
        if !cfg.has_usable_secret() {
            return Err(CfError::new("NO_REUSABLE_R2", "云同步的 R2 访问凭据不完整"));
        }
        if request.account_id.as_ref().is_some_and(|id| id != &account) {
            return Err(CfError::new(
                "ACCOUNT_MISMATCH",
                "所选账号与云同步的 R2 账号不同",
            ));
        }
        request.account_id = Some(account);
        request.bucket_name = cfg.bucket.clone();
        request.prefix = cfg.prefix.clone();
        jurisdiction = region;
        Some(cfg)
    } else {
        None
    };
    if request.bucket_name.trim().is_empty() {
        request.bucket_name = format!("gkm-{}-{suffix}", request.target);
    }
    validate_bucket(&request.bucket_name)?;
    let status = SetupStatus {
        task_id: task.clone(),
        target: request.target.clone(),
        storage_mode: request.storage_mode.clone(),
        phase: "preparing_tools".into(),
        running: true,
        accounts: vec![],
        account_id: request.account_id.clone(),
        bucket_name: request.bucket_name.clone(),
        message: "正在准备 Cloudflare 接入".into(),
        error_code: None,
        error: None,
        activation_url: None,
        can_resume: false,
    };
    let record = Record {
        workspace_id: vault.workspace_id().into(),
        session_epoch: epoch,
        session_nonce: session_nonce().into(),
        request,
        status: status.clone(),
        config,
        worker: None,
        jurisdiction,
        bucket_created: false,
        bucket_create_started: false,
        credentials_started: false,
        data_token_id: None,
        deploy_token_id: None,
        deploy_token: None,
        deploy_token_expiry: 0,
        database_id: None,
        worker_name: format!("gkm-locker-{suffix}"),
        database_name: format!("gkm-locker-{suffix}"),
        secret: None,
        needs_auth: false,
    };
    {
        let all = lock(jobs());
        if all.values().any(|job| {
            job.workspace_id == vault.workspace_id() && !job.exited.load(Ordering::Acquire)
        }) {
            return Err(CfError::new(
                "SETUP_BUSY",
                "当前工作空间已有接入任务正在进行",
            ));
        }
    }
    launch(vault, record, proxy, valid, None)?;
    Ok(status)
}

pub fn status(vault: &Vault, epoch: u64, task: Option<&str>) -> CfResult<Option<SetupStatus>> {
    let task = task.map(str::to_string).or_else(|| store::latest(vault));
    let Some(task) = task else { return Ok(None) };
    if let Some(job) = lock(jobs()).get(&task).cloned() {
        if job.workspace_id != vault.workspace_id() {
            return Err(CfError::new(
                "SESSION_CHANGED",
                "此接入任务属于另一个工作空间",
            ));
        }
        let mut status = job_status(&job);
        if job.session_epoch != epoch && !status.running {
            mark_revalidation(&mut status);
        }
        if !job.exited.load(Ordering::Acquire) {
            status.can_resume = false;
        }
        return Ok(Some(status));
    }
    let mut record: Record = store::load(vault, &task)?;
    check_workspace(&record, vault)?;
    if record.status.running {
        record.status.running = false;
        record.status.phase = "failed".into();
        record.status.can_resume = true;
        record.status.message = "接入已中断，可以核对进度后继续".into();
        record.status.error_code = Some("INTERRUPTED".into());
    }
    if record.session_epoch != epoch || record.session_nonce != session_nonce() {
        mark_revalidation(&mut record.status);
    }
    Ok(Some(record.status.clone()))
}

pub fn resume(
    vault: Vault,
    epoch: u64,
    task: &str,
    account: Option<String>,
    proxy: Option<NetworkProxy>,
    valid: Arc<dyn Fn() -> bool + Send + Sync>,
) -> CfResult<SetupStatus> {
    let previous = ensure_previous_worker_exited(&vault, task)?;
    let mut record = load_record(&vault, task)?;
    if record.status.running {
        return Err(CfError::new("SETUP_BUSY", "接入任务仍在进行"));
    }
    if record.status.phase == "ready"
        && record.session_epoch == epoch
        && record.session_nonce == session_nonce()
    {
        return Ok(record.status.clone());
    }
    if let Some(account) = account {
        validate_account(&account)?;
        if record
            .status
            .account_id
            .as_ref()
            .is_some_and(|prior| prior != &account)
            && (record.bucket_create_started || record.database_id.is_some())
        {
            return Err(CfError::new(
                "ACCOUNT_MISMATCH",
                "资源已绑定原账号，不能在恢复时改换账号",
            ));
        }
        if !record.status.accounts.iter().any(|a| a.id == account) {
            return Err(CfError::new(
                "ACCOUNT_MISMATCH",
                "所选账号不在本次授权账号列表中",
            ));
        }
        if let Some(cfg) = record.config.as_ref() {
            if r2_identity(&cfg.endpoint).is_some_and(|(id, _)| id != account) {
                return Err(CfError::new("ACCOUNT_MISMATCH", "所选账号与存储连接不一致"));
            }
        }
        record.status.account_id = Some(account);
    }
    record.session_epoch = epoch;
    record.session_nonce = session_nonce().into();
    record.status.running = true;
    record.status.can_resume = false;
    record.status.error = None;
    record.status.error_code = None;
    let result = record.status.clone();
    launch(vault, record, proxy, valid, Some(previous))?;
    Ok(result)
}

pub fn cancel(vault: &Vault, task: &str) -> CfResult<SetupStatus> {
    if let Some(job) = lock(jobs()).get(task).cloned() {
        if job.workspace_id != vault.workspace_id() {
            return Err(CfError::new(
                "SESSION_CHANGED",
                "此接入任务属于另一个工作空间",
            ));
        }
        let mut status = lock(&job.status);
        job.cancel.store(true, Ordering::SeqCst);
        if !job.exited.load(Ordering::Acquire) {
            if status.running {
                status.message = "正在停止；已创建的云端资源会保留".into();
            }
            let mut view = status.clone();
            view.can_resume = false;
            return Ok(view);
        }
    }
    let previous = ensure_previous_worker_exited(vault, task)?;
    let mut record = load_record(vault, task)?;
    record.status.running = false;
    record.status.phase = "cancelled".into();
    record.status.can_resume = true;
    record.status.message = "已暂停接入；已创建资源会保留，可以稍后继续".into();
    let job = reserve_job(&record, Some(&previous))?;
    let completion = WorkerExitGuard(job.clone());
    store::save(vault, task, &record)?;
    *lock(&job.status) = record.status.clone();
    drop(completion);
    Ok(record.status.clone())
}
pub fn result(vault: &Vault, epoch: u64, task: &str) -> CfResult<SetupResult> {
    let record = load_record(vault, task)?;
    if record.session_epoch != epoch || record.session_nonce != session_nonce() {
        return Err(CfError::new(
            "SESSION_CHANGED",
            "此结果属于先前的解锁会话，请恢复任务后重新验证",
        ));
    }
    if record.status.phase != "ready" {
        return Err(CfError::new("NOT_READY", "接入尚未验证完成"));
    }
    let config = record
        .config
        .clone()
        .ok_or_else(|| CfError::new("NOT_READY", "接入配置不完整"))?;
    Ok(SetupResult {
        task_id: task.into(),
        target: record.request.target.clone(),
        storage_mode: record.request.storage_mode.clone(),
        config,
        worker: record.worker.clone(),
    })
}
fn load_record(vault: &Vault, task: &str) -> CfResult<Record> {
    let mut record: Record = store::load(vault, task)?;
    if let Some(job) = lock(jobs()).get(task).cloned() {
        record.status = job_status(&job);
    } else if record.status.running {
        record.status.running = false;
        record.status.can_resume = true;
    }
    check_workspace(&record, vault)?;
    Ok(record)
}
fn mark_revalidation(status: &mut SetupStatus) {
    if status.phase == "ready" {
        status.phase = "failed".into();
        status.error_code = Some("SESSION_CHANGED".into());
        status.message = "解锁会话已变化，请继续以重新验证原连接".into();
        status.can_resume = true;
    }
}
fn check_workspace(record: &Record, vault: &Vault) -> CfResult<()> {
    if record.workspace_id != vault.workspace_id() {
        Err(CfError::new(
            "SESSION_CHANGED",
            "此接入任务属于另一个工作空间",
        ))
    } else {
        Ok(())
    }
}
fn launch(
    vault: Vault,
    record: Record,
    proxy: Option<NetworkProxy>,
    valid: Arc<dyn Fn() -> bool + Send + Sync>,
    previous: Option<PreviousJob>,
) -> CfResult<()> {
    let job = reserve_job(&record, previous.as_ref())?;
    // Admission is reserved before any write; concurrent resumes cannot both
    // publish their next checkpoint while racing to start the new generation.
    if let Err(error) = store::save(&vault, &record.status.task_id, &record) {
        let _completion = WorkerExitGuard(job.clone());
        set_failure_status(&mut lock(&job.status), &error);
        return Err(error);
    }
    let failed_job = job.clone();
    let failed_vault = vault.clone();
    let task_id = record.status.task_id.clone();
    let started = std::thread::Builder::new()
        .name("cloudflare-setup".into())
        .spawn(move || {
            let guard = Guard {
                cancel: job.cancel.clone(),
                valid,
            };
            execute_job(&vault, record, job.clone(), |record| {
                run(&vault, record, &job, proxy.as_ref(), &guard)
            });
        });
    if started.is_err() {
        let _completion = WorkerExitGuard(failed_job.clone());
        let error = CfError::new(
            "BACKGROUND_START_FAILED",
            "无法启动接入后台任务，已保存的进度可恢复，请稍后继续",
        );
        if let Ok(mut record) = store::load::<Record>(&failed_vault, &task_id) {
            finish_failure(&failed_vault, &mut record, &failed_job, error.clone());
        } else {
            set_failure_status(&mut lock(&failed_job.status), &error);
        }
        return Err(error);
    }
    Ok(())
}

fn reserve_job(record: &Record, previous: Option<&PreviousJob>) -> CfResult<Arc<Job>> {
    let job = Arc::new(Job {
        status: Mutex::new(record.status.clone()),
        workspace_id: record.workspace_id.clone(),
        session_epoch: record.session_epoch,
        cancel: Arc::new(AtomicBool::new(false)),
        exited: AtomicBool::new(false),
    });
    let mut all = lock(jobs());
    if let Some(previous) = previous {
        let unchanged = match (previous.0.as_ref(), all.get(&record.status.task_id)) {
            (None, None) => true,
            (Some(expected), Some(current)) => Arc::ptr_eq(expected, current),
            _ => false,
        };
        if !unchanged {
            return Err(CfError::new(
                "SETUP_BUSY",
                "此任务已开始新一轮接入，请刷新进度",
            ));
        }
    }
    if all.values().any(|existing| {
        existing.workspace_id == record.workspace_id && !existing.exited.load(Ordering::Acquire)
    }) {
        return Err(CfError::new(
            "SETUP_BUSY",
            "上一轮接入仍在运行或保存进度，请稍后继续",
        ));
    }
    all.insert(record.status.task_id.clone(), job.clone());
    Ok(job)
}

fn execute_job(
    vault: &Vault,
    mut record: Record,
    job: Arc<Job>,
    work: impl FnOnce(&mut Record) -> CfResult<()>,
) {
    let _private = private_panic_scope();
    let _completion = WorkerExitGuard(job.clone());
    let outcome = catch_unwind(AssertUnwindSafe(|| work(&mut record)));
    let error = match outcome {
        Ok(Ok(())) if !lock(&job.status).running => None,
        Ok(Ok(())) => Some(CfError::new(
            "BACKGROUND_INTERRUPTED",
            "接入后台任务未完成，已保存的进度可恢复，请继续",
        )),
        Ok(Err(error)) => Some(error),
        Err(mut payload) => {
            if let Some(text) = payload.downcast_mut::<String>() {
                text.zeroize();
            }
            // Do not format/debug/log the panic payload: provider failures can
            // embed a credential. Preserve only a stable, recoverable error.
            Some(CfError::new(
                "BACKGROUND_PANIC",
                "接入后台任务意外中断，已保存的进度可恢复，请继续",
            ))
        }
    };
    if let Some(error) = error {
        finish_failure(vault, &mut record, &job, error);
    }
}

fn set_failure_status(status: &mut SetupStatus, error: &CfError) {
    status.running = false;
    status.phase = if error.code == "CANCELLED" {
        "cancelled"
    } else {
        "failed"
    }
    .into();
    status.message = error.message.clone();
    status.error = Some(error.message.clone());
    status.error_code = Some(error.code.clone());
    status.can_resume = !matches!(
        error.code.as_str(),
        "RESOURCE_CONFLICT"
            | "RESOURCE_RESULT_UNKNOWN"
            | "INVALID_REQUEST"
            | "INVALID_BUCKET"
            | "ACCOUNT_MISMATCH"
    );
}
fn finish_failure(vault: &Vault, record: &mut Record, job: &Job, error: CfError) {
    finish_failure_with(record, job, error, |record| {
        store::save(vault, &record.status.task_id, record)
    });
}
fn finish_failure_with(
    record: &mut Record,
    job: &Job,
    error: CfError,
    persist: impl FnOnce(&Record) -> CfResult<()>,
) {
    set_failure_status(&mut record.status, &error);
    record.needs_auth = matches!(error.code.as_str(), "AUTH_REQUIRED" | "PERMISSION_DENIED");
    // Publish the terminal state before persistence. A revoked vault or an I/O
    // failure must never strand the live job in running=true.
    *lock(&job.status) = record.status.clone();
    let _ = persist(record);
}
fn update(
    vault: &Vault,
    record: &mut Record,
    job: &Job,
    phase: &str,
    message: &str,
) -> CfResult<()> {
    record.status.phase = phase.into();
    record.status.message = message.into();
    record.status.error = None;
    record.status.error_code = None;
    store::save(vault, &record.status.task_id, record)?;
    *lock(&job.status) = record.status.clone();
    Ok(())
}
fn checkpoint(vault: &Vault, record: &Record, job: &Job) -> CfResult<()> {
    store::save(vault, &record.status.task_id, record)?;
    *lock(&job.status) = record.status.clone();
    Ok(())
}
fn tool_root() -> std::path::PathBuf {
    crate::app_config::config_dir().join("tools/cloudflare")
}

fn run(
    vault: &Vault,
    record: &mut Record,
    job: &Job,
    proxy: Option<&NetworkProxy>,
    guard: &Guard,
) -> CfResult<()> {
    guard.check()?;
    update(
        vault,
        record,
        job,
        "preparing_tools",
        "正在准备固定版本 Cloudflare 工具",
    )?;
    let tc = toolchain::ensure(&tool_root(), proxy, guard, |message| {
        record.status.message = message.into();
        *lock(&job.status) = record.status.clone();
    })?;
    guard.check()?;
    update(
        vault,
        record,
        job,
        "authorizing",
        "正在检查 Cloudflare 授权",
    )?;
    let account_result = if record.needs_auth {
        Err(CfError::new("AUTH_REQUIRED", "需要重新授权"))
    } else {
        list_accounts(&tc, guard)
    };
    let accounts = match account_result {
        Ok(value) => value,
        Err(e) if e.code == "AUTH_REQUIRED" => {
            update(
                vault,
                record,
                job,
                "authorizing",
                "请在 Cloudflare 授权页展开 Sensitive scopes，勾选 Account API Token Provisioning，再点击 Authorize。完成后将自动继续",
            )?;
            let login = cli::run(
                &tc,
                &cli::auth_create_args(),
                None,
                None,
                Duration::from_secs(900),
                guard,
            )?;
            if login.code != 0 {
                return Err(cli::classify_failure(&format!(
                    "{}{}",
                    login.stdout, login.stderr
                )));
            }
            record.needs_auth = false;
            list_accounts(&tc, guard)?
        }
        Err(e) => return Err(e),
    };
    record.status.accounts = accounts
        .iter()
        .filter_map(|a| {
            Some(Account {
                id: a.get("id")?.as_str()?.into(),
                name: a
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Cloudflare")
                    .into(),
            })
        })
        .collect();
    if record.status.accounts.is_empty() {
        return Err(CfError::new(
            "NO_ACCOUNT",
            "此授权没有可访问的 Cloudflare 账号",
        ));
    }
    if record.status.account_id.is_none() && record.status.accounts.len() == 1 {
        record.status.account_id = Some(record.status.accounts[0].id.clone());
    }
    let Some(account) = record.status.account_id.clone() else {
        record.status.running = false;
        record.status.can_resume = true;
        update(
            vault,
            record,
            job,
            "selecting_account",
            "请选择用于本次接入的 Cloudflare 账号",
        )?;
        return Ok(());
    };
    validate_account(&account)?;
    if !record.status.accounts.iter().any(|a| a.id == account) {
        return Err(CfError::new(
            "ACCOUNT_MISMATCH",
            "本次授权无法访问原接入账号，请重新授权",
        ));
    }
    update(
        vault,
        record,
        job,
        "checking_r2",
        "正在检查所选账号的 R2 开通状态",
    )?;
    let bucket_list = match list_buckets(&tc, &account, &record.jurisdiction, guard) {
        Ok(v) => v,
        Err(e) if e.code == "R2_NOT_ENABLED" => {
            record.status.running = false;
            record.status.can_resume = true;
            record.status.activation_url =
                Some(format!("https://dash.cloudflare.com/{account}/r2/overview"));
            update(vault,record,job,"awaiting_r2_activation","此账号尚未开通 R2。请前往 Cloudflare 开通，完成后返回继续；超出免费用量可能产生费用")?;
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    record.status.activation_url = None;
    let bucket = &record.request.bucket_name;
    let exists = bucket_list
        .iter()
        .any(|v| v.get("name").and_then(Value::as_str) == Some(bucket));
    if record.bucket_created && !exists {
        return Err(CfError::new(
            "RESOURCE_CONFLICT",
            "本次已创建的存储桶已不存在，请核对云端资源；未自动重建或改变目标",
        ));
    }
    if record.request.storage_mode == "reuseSync" {
        if !exists {
            return Err(CfError::new(
                "BUCKET_NOT_FOUND",
                "所选账号下找不到云同步使用的 R2 桶",
            ));
        }
    } else if !record.bucket_created {
        if exists {
            return Err(CfError::new(
                if record.bucket_create_started {
                    "RESOURCE_RESULT_UNKNOWN"
                } else {
                    "RESOURCE_CONFLICT"
                },
                if record.bucket_create_started {
                    "上次创建结果未能保存，云端已有同名桶；无法自动证明归属，请核对该桶后使用新的名称开始接入"
                } else {
                    "存在同名 R2 桶。为避免接管其他数据，请使用新的桶名"
                },
            ));
        }
        update(
            vault,
            record,
            job,
            "creating_bucket",
            "正在创建本次接入的 R2 存储桶",
        )?;
        if !exists {
            record.bucket_create_started = true;
            checkpoint(vault, record, job)?;
            cli::json(
                &tc,
                &[
                    "r2",
                    "buckets",
                    "create",
                    "--name",
                    &record.request.bucket_name,
                ],
                Some(&account),
                guard,
            )?;
        }
        record.bucket_created = true;
        checkpoint(vault, record, job)?;
    }
    if record.config.is_none() {
        update(
            vault,
            record,
            job,
            "creating_credentials",
            "正在创建仅限此存储桶的读写凭据",
        )?;
        let name = format!("gkm-storage-{}", record.status.task_id);
        if record.credentials_started {
            recover_lost_token(&tc, &account, &name, guard)?;
        }
        record.credentials_started = true;
        checkpoint(vault, record, job)?;
        let groups = permission_groups(&tc, &account, guard)?;
        let permission = permission(&groups, "Workers R2 Storage Bucket Item Write")?;
        let resource = format!(
            "com.cloudflare.edge.r2.bucket.{}_{}_{}",
            account, record.jurisdiction, record.request.bucket_name
        );
        let policy = json!([{"effect":"allow","resources":{resource:"*"},"permission_groups":[{"id":permission}]}]);
        let token = create_token(&tc, &account, &name, &policy, None, guard)?;
        let id = token
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| CfError::new("TOKEN_RESPONSE", "未取得存储凭据标识"))?
            .to_string();
        let value = token
            .get("value")
            .and_then(Value::as_str)
            .ok_or_else(|| CfError::new("TOKEN_RESPONSE", "未取得存储凭据，请继续以重新核对"))?;
        let secret = format!("{:x}", Sha256::digest(value.as_bytes()));
        record.data_token_id = Some(id.clone());
        record.config = Some(S3Config {
            endpoint: r2_endpoint(&account, &record.jurisdiction),
            bucket: record.request.bucket_name.clone(),
            region: "auto".into(),
            access_key_id: id,
            secret_access_key: secret,
            prefix: record.request.prefix.clone(),
        });
        checkpoint(vault, record, job)?;
    }
    if record.request.target == "locker" && record.worker.is_none() {
        deploy_service(vault, record, job, &tc, &account, proxy, guard)?;
    }
    guard.check()?;
    update(
        vault,
        record,
        job,
        "verifying",
        "正在验证存储读写与连接，测试对象将自动清理",
    )?;
    verify_connection(record, proxy, guard)?;
    guard.check()?;
    record.status.running = false;
    record.status.can_resume = false;
    let message = if record.request.target == "sync" {
        "连接已验证，可以装填配置；保存后才会开始同步"
    } else {
        "存储与取件服务已验证，可以保存连接"
    };
    update(vault, record, job, "ready", message)?;
    Ok(())
}

fn list_buckets(
    tc: &Toolchain,
    account: &str,
    jurisdiction: &str,
    guard: &Guard,
) -> CfResult<Vec<Value>> {
    let mut all = vec![];
    let mut cursor = String::new();
    for _ in 0..100 {
        let mut args = vec!["r2", "buckets", "list", "--per-page", "1000"];
        if jurisdiction != "default" {
            args.extend(["--cf-r2-jurisdiction", jurisdiction]);
        }
        if !cursor.is_empty() {
            args.extend(["--cursor", &cursor]);
        }
        let value = cli::json(tc, &args, Some(account), guard)?;
        let result = cli::result(&value);
        let buckets = result
            .get("buckets")
            .and_then(Value::as_array)
            .or_else(|| result.as_array())
            .ok_or_else(|| CfError::new("CLI_RESPONSE", "无法识别 R2 桶列表，未假定账号已开通"))?;
        all.extend(buckets.iter().cloned());
        let next = result
            .get("cursor")
            .and_then(Value::as_str)
            .or_else(|| {
                value
                    .get("result_info")
                    .and_then(|r| r.get("cursor"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("")
            .to_string();
        if next.is_empty() {
            return Ok(all);
        }
        if next == cursor {
            return Err(CfError::new("CLI_RESPONSE", "R2 列表分页未推进"));
        }
        cursor = next;
    }
    Err(CfError::new("RESOURCE_LIMIT", "R2 桶列表超过安全查询上限"))
}
fn list_accounts(tc: &Toolchain, guard: &Guard) -> CfResult<Vec<Value>> {
    let mut accounts = vec![];
    for page in 1..=100 {
        let page_arg = page.to_string();
        let value = cli::json(
            tc,
            &["accounts", "list", "--per-page", "50", "--page", &page_arg],
            None,
            guard,
        )?;
        let items = cli::array(&value);
        let len = items.len();
        accounts.extend(items);
        if len < 50 {
            return Ok(accounts);
        }
    }
    Err(CfError::new("RESOURCE_LIMIT", "账号列表超过安全查询上限"))
}
fn permission_groups(tc: &Toolchain, account: &str, guard: &Guard) -> CfResult<Vec<Value>> {
    Ok(cli::array(&cli::json(
        tc,
        &["accounts", "tokens", "permission-groups", "list"],
        Some(account),
        guard,
    )?))
}
fn permission(groups: &[Value], name: &str) -> CfResult<String> {
    groups
        .iter()
        .find(|p| {
            p.get("name").and_then(Value::as_str) == Some(name)
                && p.get("is_selectable") != Some(&Value::Bool(false))
        })
        .and_then(|p| p.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| {
            CfError::new(
                "PERMISSION_DENIED",
                &format!(
                    "当前授权缺少 {name} 权限；创建账号令牌还需要令牌配置权限或超级管理员权限"
                ),
            )
        })
}
fn create_token(
    tc: &Toolchain,
    account: &str,
    name: &str,
    policies: &Value,
    expiry: Option<&str>,
    guard: &Guard,
) -> CfResult<Value> {
    let policy = policies.to_string();
    let mut args = vec![
        "accounts",
        "tokens",
        "create",
        "--name",
        name,
        "--policies",
        &policy,
    ];
    if let Some(expiry) = expiry {
        args.extend(["--expires-on", expiry]);
    }
    let value = cli::json(tc, &args, Some(account), guard)?;
    Ok(cli::result(&value).clone())
}
fn recover_lost_token(tc: &Toolchain, account: &str, name: &str, guard: &Guard) -> CfResult<()> {
    let mut tokens = vec![];
    for page in 1..=100 {
        let page_arg = page.to_string();
        let value = cli::json(
            tc,
            &[
                "accounts",
                "tokens",
                "list",
                "--per-page",
                "50",
                "--page",
                &page_arg,
            ],
            Some(account),
            guard,
        )?;
        let items = cli::array(&value);
        let count = items.len();
        tokens.extend(items);
        if count < 50 {
            break;
        }
        if page == 100 {
            return Err(CfError::new(
                "RESOURCE_LIMIT",
                "账号令牌列表超过安全查询上限",
            ));
        }
    }
    for token in tokens {
        if token.get("name").and_then(Value::as_str) == Some(name) {
            let id = token
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| CfError::new("TOKEN_RESPONSE", "无法确认本次未完成凭据的标识"))?;
            // Only the exact UUID-owned token from this task; never revoke a user's other token.
            cli::json(
                tc,
                &["accounts", "tokens", "delete", id, "--force"],
                Some(account),
                guard,
            )?;
        }
    }
    Ok(())
}

fn deploy_service(
    vault: &Vault,
    record: &mut Record,
    job: &Job,
    tc: &Toolchain,
    account: &str,
    proxy: Option<&NetworkProxy>,
    guard: &Guard,
) -> CfResult<()> {
    update(
        vault,
        record,
        job,
        "deploying_service",
        "正在准备取件服务及数据库",
    )?;
    if record.deploy_token.is_none()
        || record.deploy_token_expiry < time::OffsetDateTime::now_utc().unix_timestamp() + 120
    {
        let groups = permission_groups(tc, account, guard)?;
        let mut selected = vec![];
        for name in [
            "Workers Scripts Write",
            "D1 Write",
            "Workers R2 Storage Read",
        ] {
            selected.push(json!({"id":permission(&groups,name)?}));
        }
        let resource = format!("com.cloudflare.api.account.{account}");
        let policies =
            json!([{"effect":"allow","resources":{resource:"*"},"permission_groups":selected}]);
        let expires = time::OffsetDateTime::now_utc() + time::Duration::hours(2);
        let expiry = expires
            .format(&time::format_description::well_known::Rfc3339)
            .map_err(|_| CfError::new("TIME", "无法生成授权有效期"))?;
        let name = format!("gkm-deploy-{}", record.status.task_id);
        recover_lost_token(tc, account, &name, guard)?;
        let token = create_token(tc, account, &name, &policies, Some(&expiry), guard)?;
        record.deploy_token = token
            .get("value")
            .and_then(Value::as_str)
            .map(str::to_string);
        record.deploy_token_id = token.get("id").and_then(Value::as_str).map(str::to_string);
        record.deploy_token_expiry = expires.unix_timestamp();
        if record.deploy_token.is_none() {
            return Err(CfError::new("TOKEN_RESPONSE", "未取得取件服务部署权限"));
        }
        checkpoint(vault, record, job)?;
    }
    let mut client = crate::locker::deploy::cf::CfClient::for_script(
        record.deploy_token.as_deref().unwrap_or(""),
        proxy,
        &record.worker_name,
    )
    .map_err(|e| deployment_error(e, guard))?;
    client
        .set_owner(&record.status.task_id)
        .map_err(|e| deployment_error(e, guard))?;
    client
        .set_r2_jurisdiction(&record.jurisdiction)
        .map_err(|e| deployment_error(e, guard))?;
    let lease = guard.clone();
    client.set_request_guard(Arc::new(move || lease.check().is_ok()));
    guard.check()?;
    if record.database_id.is_none() {
        record.database_id = Some(
            client
                .find_or_create_d1(account, &record.database_name)
                .map_err(|e| deployment_error(e, guard))?,
        );
        checkpoint(vault, record, job)?;
    }
    let database = record.database_id.clone().unwrap_or_default();
    let tables = client
        .locker_table_names(account, &database)
        .map_err(|e| deployment_error(e, guard))?;
    if !tables.iter().any(|n| n == "locker") {
        client
            .apply_locker_sql(account, &database)
            .map_err(|e| deployment_error(e, guard))?;
    }
    // Old installers executed V1 statements separately: the table may exist
    // even when an interrupted install never created its sweep index.
    client
        .query_d1(
            account,
            &database,
            "CREATE INDEX IF NOT EXISTS idx_locker_sweep ON locker (expire_at, pulls_left)",
        )
        .map_err(|e| deployment_error(e, guard))?;
    client
        .apply_locker_v2_sql(account, &database)
        .map_err(|e| deployment_error(e, guard))?;
    guard.check()?;
    if record.secret.is_none() {
        use base64::Engine;
        let mut bytes = [0u8; 32];
        crate::vault::crypto::fill_random(&mut bytes);
        record.secret = Some(base64::engine::general_purpose::STANDARD.encode(bytes));
        bytes.zeroize();
        checkpoint(vault, record, job)?;
    }
    client
        .upload_script(account, &record.request.bucket_name, &database)
        .map_err(|e| deployment_error(e, guard))?;
    guard.check()?;
    client
        .put_secret(account, record.secret.as_deref().unwrap_or(""))
        .map_err(|e| deployment_error(e, guard))?;
    client
        .put_cron(account)
        .map_err(|e| deployment_error(e, guard))?;
    let name = record
        .status
        .accounts
        .iter()
        .find(|a| a.id == account)
        .map(|a| a.name.as_str())
        .unwrap_or("locker");
    let url = client
        .ensure_workers_dev(account, name)
        .map_err(|e| deployment_error(e, guard))?;
    record.worker = Some(WorkerResult {
        base_url: url,
        shared_secret: record.secret.clone().unwrap_or_default(),
    });
    checkpoint(vault, record, job)?;
    Ok(())
}
fn deployment_error(error: crate::error::AppError, guard: &Guard) -> CfError {
    if let Err(interrupted) = guard.check() {
        return interrupted;
    }
    let text = error.to_string();
    if text.contains("归属标识不匹配") {
        return CfError::new(
            "RESOURCE_CONFLICT",
            "同名取件服务的归属标识不匹配，已阻止覆盖",
        );
    }
    if text.contains("令牌无效或权限不够") {
        return CfError::new(
            "PERMISSION_DENIED",
            "部署授权已失效或缺少所需权限，请检查账号与授权后继续",
        );
    }
    if text.contains("连接 Cloudflare 失败") {
        return CfError::network();
    }
    // Provider responses may echo secret-bearing inputs. Only bounded status codes
    // are useful diagnostics here; never surface the original response body.
    let status = text
        .split("HTTP ")
        .nth(1)
        .and_then(|tail| tail.get(..3))
        .filter(|digits| digits.bytes().all(|c| c.is_ascii_digit()));
    let message = if let Some(status) = status {
        format!("Cloudflare 部署未完成（HTTP {status}），请检查资源权限后继续")
    } else {
        "Cloudflare 部署未完成，请检查资源权限和网络后继续".into()
    };
    CfError::new("DEPLOY_FAILED", &message)
}
fn verify_connection(record: &Record, proxy: Option<&NetworkProxy>, guard: &Guard) -> CfResult<()> {
    let config = record
        .config
        .clone()
        .ok_or_else(|| CfError::new("NOT_READY", "存储配置不完整"))?;
    let client = S3Client::new_with_proxy(config, proxy).map_err(CfError::from_app)?;
    let key = format!("setup-probes/{}", record.status.task_id);
    let payload = b"git-keymaster-cloudflare-connection-v1";
    guard.check()?;
    client
        .put_object(&key, payload)
        .map_err(CfError::from_app)?;
    let checked = (|| -> CfResult<()> {
        guard.check()?;
        if client
            .get_object(&key)
            .map_err(CfError::from_app)?
            .as_deref()
            != Some(payload)
        {
            return Err(CfError::new("STORAGE_VERIFY", "存储读回内容不一致"));
        }
        if let Some(worker) = &record.worker {
            let endpoint = crate::locker::worker::WorkerEndpoint {
                base: worker.base_url.clone(),
                secret: worker.shared_secret.clone(),
            };
            let mut last = None;
            for i in 0..6 {
                guard.check()?;
                match crate::locker::worker::v2_health(&endpoint, proxy) {
                    Ok(()) => {
                        last = None;
                        break;
                    }
                    Err(e) => last = Some(CfError::from_app(e)),
                }
                if i < 5 {
                    std::thread::sleep(Duration::from_secs(2));
                }
            }
            if let Some(e) = last {
                return Err(e);
            }
            let probe: Value = crate::locker::worker::v2_json(
                &endpoint,
                "POST",
                "/v2/probe",
                Some(&json!({"objectKey":client.full_key(&key),"cipherSize":payload.len()})),
                true,
                proxy,
            )
            .map_err(CfError::from_app)?;
            if probe.get("objectExists").and_then(Value::as_bool) != Some(true) {
                return Err(CfError::new(
                    "BINDING_VERIFY",
                    "取件服务未发现客户端写入的测试对象，请检查存储桶绑定",
                ));
            }
        }
        Ok(())
    })();
    // Once locked/cancelled, no more cloud requests are sent. The deterministic
    // task-owned probe path is checked and cleaned when this task is resumed.
    guard.check()?;
    // Cleanup is part of completion, including ordinary verification failures.
    let cleanup = client.delete_object(&key).map_err(|_| {
        CfError::new(
            "PROBE_CLEANUP",
            "连接测试对象未能清理，请继续以重试验证和清理",
        )
    });
    cleanup?;
    checked
}
pub fn r2_identity(endpoint: &str) -> Option<(String, String)> {
    let url = url::Url::parse(endpoint).ok()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !matches!(url.path(), "" | "/")
    {
        return None;
    }
    let host = url.host_str()?.strip_suffix(".r2.cloudflarestorage.com")?;
    let mut parts = host.split('.');
    let account = parts.next()?;
    validate_account(account).ok()?;
    let jurisdiction = parts.next().unwrap_or("default");
    if !matches!(jurisdiction, "default" | "eu" | "us" | "fedramp") || parts.next().is_some() {
        return None;
    }
    Some((account.into(), jurisdiction.into()))
}
fn r2_endpoint(account: &str, jurisdiction: &str) -> String {
    if jurisdiction == "default" {
        format!("https://{account}.r2.cloudflarestorage.com")
    } else {
        format!("https://{account}.{jurisdiction}.r2.cloudflarestorage.com")
    }
}
fn validate_request(r: &SetupRequest) -> CfResult<()> {
    if !matches!(r.target.as_str(), "sync" | "locker")
        || !matches!(r.storage_mode.as_str(), "new" | "reuseSync")
        || (r.target == "sync" && r.storage_mode != "new")
    {
        return Err(CfError::new("INVALID_REQUEST", "接入目标或存储选择无效"));
    }
    if r.prefix.len() > 256 || r.prefix.chars().any(char::is_control) || r.prefix.contains("..") {
        return Err(CfError::new("INVALID_PREFIX", "存储目录前缀无效"));
    }
    if let Some(account) = &r.account_id {
        validate_account(account)?;
    }
    Ok(())
}
fn validate_account(id: &str) -> CfResult<()> {
    if id.len() == 32 && id.chars().all(|c| c.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(CfError::new("INVALID_ACCOUNT", "Cloudflare 账号标识无效"))
    }
}
fn validate_bucket(name: &str) -> CfResult<()> {
    if (3..=63).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
        && !name.ends_with('-')
    {
        Ok(())
    } else {
        Err(CfError::new(
            "INVALID_BUCKET",
            "桶名须为 3–63 位小写字母、数字或短横线，且不能以短横线开头或结尾",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn worker_fixture(prefix: &str) -> (std::path::PathBuf, Vault, Record, Arc<Job>) {
        let root = std::env::temp_dir().join(format!("{prefix}{}", uuid::Uuid::new_v4()));
        let (vault, _) = Vault::init(
            &root,
            "test-password",
            crate::vault::header::KdfParams::new(
                crate::vault::kdf::MEM_FLOOR_KIB,
                crate::vault::kdf::ITERS_FLOOR,
                1,
            ),
        )
        .unwrap();
        let mut record = fixture_record(vault.workspace_id());
        record.status.running = true;
        record.status.phase = "preparing_tools".into();
        record.status.can_resume = false;
        store::save(&vault, &record.status.task_id, &record).unwrap();
        let job = Arc::new(Job {
            status: Mutex::new(record.status.clone()),
            workspace_id: record.workspace_id.clone(),
            session_epoch: record.session_epoch,
            cancel: Arc::new(AtomicBool::new(false)),
            exited: AtomicBool::new(false),
        });
        (root, vault, record, job)
    }
    #[test]
    fn panicking_worker_publishes_resumable_terminal_without_panic_secrets() {
        let (root, vault, record, job) = worker_fixture("gkm-cf-panic-test-");
        let task = record.status.task_id.clone();
        let worker_vault = vault.clone();
        let worker_job = job.clone();
        std::thread::spawn(move || {
            execute_job(&worker_vault, record, worker_job, |record| {
                std::panic::panic_any(record.config.as_ref().unwrap().secret_access_key.clone());
            })
        })
        .join()
        .unwrap();
        let view = lock(&job.status).clone();
        assert!(!view.running);
        assert!(view.can_resume);
        assert_eq!(view.error_code.as_deref(), Some("BACKGROUND_PANIC"));
        let serialized = serde_json::to_string(&view).unwrap();
        assert!(!serialized.contains("test-secret-never-in-status"));
        let saved: Record = store::load(&vault, &task).unwrap();
        assert!(!saved.status.running);
        assert_eq!(
            saved.config.as_ref().unwrap().secret_access_key,
            "test-secret-never-in-status"
        );
        assert!(root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("gkm-cf-panic-test-"));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn panic_after_vault_revocation_still_ends_live_running_state() {
        let (root, mut vault, record, job) = worker_fixture("gkm-cf-panic-lock-test-");
        let task = record.status.task_id.clone();
        let worker_vault = vault.clone();
        let mut revoked = worker_vault.clone();
        let worker_job = job.clone();
        std::thread::spawn(move || {
            execute_job(&worker_vault, record, worker_job, |_| {
                revoked.lock();
                std::panic::panic_any(String::from("private-provider-payload"));
            })
        })
        .join()
        .unwrap();
        assert!(!lock(&job.status).running);
        assert!(lock(&job.status).can_resume);
        vault.unlock_with_password("test-password").unwrap();
        let restored = status(&vault, 2, Some(&task)).unwrap().unwrap();
        assert!(!restored.running);
        assert!(restored.can_resume);
        assert!(!serde_json::to_string(&restored)
            .unwrap()
            .contains("private-provider-payload"));
        assert!(root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("gkm-cf-panic-lock-test-"));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn worker_return_without_terminal_transition_is_recoverable() {
        let (root, vault, record, job) = worker_fixture("gkm-cf-worker-exit-test-");
        execute_job(&vault, record, job.clone(), |_| Ok(()));
        let view = lock(&job.status).clone();
        assert!(!view.running);
        assert!(view.can_resume);
        assert_eq!(view.error_code.as_deref(), Some("BACKGROUND_INTERRUPTED"));
        assert!(root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("gkm-cf-worker-exit-test-"));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn resume_cannot_cross_old_workers_final_checkpoint_write() {
        let (root, vault, mut record, job) = worker_fixture("gkm-cf-final-save-race-");
        let task = record.status.task_id.clone();
        lock(jobs()).insert(task.clone(), job.clone());
        let (saving_tx, saving_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let worker_vault = vault.clone();
        let worker_job = job.clone();
        let old_worker = std::thread::spawn(move || {
            let _completion = WorkerExitGuard(worker_job.clone());
            finish_failure_with(&mut record, &worker_job, CfError::network(), |record| {
                saving_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
                store::save(&worker_vault, &record.status.task_id, record)
            });
        });
        saving_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let began = std::time::Instant::now();
        let terminal = status(&vault, 1, Some(&task)).unwrap().unwrap();
        assert!(!terminal.running);
        assert!(!terminal.can_resume);
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "terminal status must not wait for checkpoint I/O"
        );
        let denied = resume(vault.clone(), 2, &task, None, None, Arc::new(|| true))
            .err()
            .unwrap();
        assert_eq!(denied.code, "SETUP_BUSY");
        let cancelled = cancel(&vault, &task).unwrap();
        assert!(!cancelled.running);
        assert!(!cancelled.can_resume);
        let before: Record = store::load(&vault, &task).unwrap();
        assert_eq!(before.session_epoch, 1);
        assert_eq!(before.status.phase, "preparing_tools");
        release_tx.send(()).unwrap();
        old_worker.join().unwrap();
        assert!(job.exited.load(Ordering::Acquire));
        assert!(status(&vault, 1, Some(&task)).unwrap().unwrap().can_resume);

        // Reserve the next generation, persist it, then ensure an older reader
        // cannot overwrite it even after the replacement has also exited.
        let previous = ensure_previous_worker_exited(&vault, &task).unwrap();
        let mut next: Record = store::load(&vault, &task).unwrap();
        next.session_epoch = 2;
        next.status.message = "new-generation-checkpoint".into();
        let replacement = reserve_job(&next, Some(&previous)).unwrap();
        let completion = WorkerExitGuard(replacement);
        store::save(&vault, &task, &next).unwrap();
        drop(completion);
        assert_eq!(
            reserve_job(&next, Some(&previous)).err().unwrap().code,
            "SETUP_BUSY"
        );
        let saved: Record = store::load(&vault, &task).unwrap();
        assert_eq!(saved.session_epoch, 2);
        assert_eq!(saved.status.message, "new-generation-checkpoint");
        lock(jobs()).remove(&task);
        assert!(root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("gkm-cf-final-save-race-"));
        std::fs::remove_dir_all(root).unwrap();
    }
    fn fixture_record(workspace: &str) -> Record {
        let task = uuid::Uuid::new_v4().to_string();
        let request = SetupRequest {
            target: "sync".into(),
            storage_mode: "new".into(),
            bucket_name: "test-only-bucket".into(),
            prefix: "test/".into(),
            account_id: Some("0123456789abcdef0123456789abcdef".into()),
        };
        let status = SetupStatus {
            task_id: task,
            target: "sync".into(),
            storage_mode: "new".into(),
            phase: "awaiting_r2_activation".into(),
            running: false,
            accounts: vec![],
            account_id: request.account_id.clone(),
            bucket_name: request.bucket_name.clone(),
            message: "等待开通".into(),
            error_code: None,
            error: None,
            activation_url: Some("https://dash.cloudflare.com/?to=/:account/r2/overview".into()),
            can_resume: true,
        };
        Record {
            workspace_id: workspace.into(),
            session_epoch: 1,
            session_nonce: session_nonce().into(),
            request,
            status,
            config: Some(S3Config {
                endpoint: "https://0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com"
                    .into(),
                bucket: "test-only-bucket".into(),
                region: "auto".into(),
                access_key_id: "test-key-id".into(),
                secret_access_key: "test-secret-never-in-status".into(),
                prefix: "test/".into(),
            }),
            worker: None,
            jurisdiction: "default".into(),
            bucket_created: false,
            bucket_create_started: false,
            credentials_started: false,
            data_token_id: None,
            deploy_token_id: None,
            deploy_token: Some("test-management-token-never-in-status".into()),
            deploy_token_expiry: 0,
            database_id: None,
            worker_name: "test-worker".into(),
            database_name: "test-database".into(),
            secret: None,
            needs_auth: false,
        }
    }
    #[test]
    fn waiting_context_survives_restart_and_completed_result_is_session_bound() {
        let root = std::env::temp_dir().join(format!("gkm-cf-resume-{}", uuid::Uuid::new_v4()));
        let (vault, _) = Vault::init(
            &root,
            "test-password",
            crate::vault::header::KdfParams::new(
                crate::vault::kdf::MEM_FLOOR_KIB,
                crate::vault::kdf::ITERS_FLOOR,
                1,
            ),
        )
        .unwrap();
        let mut record = fixture_record(vault.workspace_id());
        let task = record.status.task_id.clone();
        store::save(&vault, &task, &record).unwrap();
        let resumed = status(&vault, 2, Some(&task)).unwrap().unwrap();
        assert_eq!(resumed.phase, "awaiting_r2_activation");
        assert_eq!(resumed.account_id, record.status.account_id);
        assert_eq!(resumed.storage_mode, "new");
        assert!(resumed.can_resume);
        let serialized = serde_json::to_string(&resumed).unwrap();
        assert!(!serialized.contains("test-secret"));
        assert!(!serialized.contains("test-management-token"));
        record.status.phase = "ready".into();
        store::save(&vault, &task, &record).unwrap();
        assert_eq!(
            result(&vault, 2, &task).err().unwrap().code,
            "SESSION_CHANGED"
        );
        let old_ready = status(&vault, 2, Some(&task)).unwrap().unwrap();
        assert_eq!(old_ready.phase, "failed");
        assert!(old_ready.can_resume);
        assert!(result(&vault, 1, &task).is_ok());
        let resources = serde_json::to_string(&resource_ids(&vault, &task).unwrap()).unwrap();
        assert!(!resources.contains("test-secret"));
        assert!(!resources.contains("test-management-token"));
        assert!(!resources.contains("secretAccessKey"));
        record.session_nonce = "previous-process".into();
        store::save(&vault, &task, &record).unwrap();
        assert_eq!(
            result(&vault, 1, &task).err().unwrap().code,
            "SESSION_CHANGED"
        );
        assert!(status(&vault, 1, Some(&task)).unwrap().unwrap().can_resume);
        assert!(root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("gkm-cf-resume-"));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn failed_probe_cleanup_cannot_be_reported_ready() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for expected in ["PUT", "GET", "DELETE"] {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(10)))
                    .unwrap();
                let mut header = Vec::new();
                let mut byte = [0];
                while !header.ends_with(b"\r\n\r\n") {
                    socket.read_exact(&mut byte).unwrap();
                    header.push(byte[0]);
                }
                let text = String::from_utf8(header).unwrap();
                assert!(text.starts_with(expected));
                let length = text
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|v| v.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                let mut body = vec![0u8; length];
                socket.read_exact(&mut body).unwrap();
                let body = if expected == "GET" {
                    "git-keymaster-cloudflare-connection-v1"
                } else {
                    ""
                };
                let status = if expected == "DELETE" {
                    "500 Internal Server Error"
                } else {
                    "200 OK"
                };
                write!(
                    socket,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let mut record = fixture_record("workspace");
        record.config.as_mut().unwrap().endpoint = endpoint;
        let guard = Guard {
            cancel: Arc::new(AtomicBool::new(false)),
            valid: Arc::new(|| true),
        };
        assert_eq!(
            verify_connection(&record, None, &guard).err().unwrap().code,
            "PROBE_CLEANUP"
        );
        server.join().unwrap();
    }
    #[test]
    fn native_deployment_errors_never_echo_response_secrets() {
        let guard = Guard {
            cancel: Arc::new(AtomicBool::new(false)),
            valid: Arc::new(|| true),
        };
        let error = deployment_error(
            crate::error::AppError::Invalid(
                "Cloudflare 返回 HTTP 400: invalid secret example-secret-value".into(),
            ),
            &guard,
        );
        assert_eq!(error.code, "DEPLOY_FAILED");
        assert!(error.message.contains("HTTP 400"));
        assert!(!error.message.contains("example-secret-value"));
    }
    #[test]
    fn only_exact_r2_endpoints_are_reusable() {
        let id = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            r2_identity(&format!("https://{id}.eu.r2.cloudflarestorage.com")),
            Some((id.into(), "eu".into()))
        );
        for url in [
            format!("https://{id}.r2.cloudflarestorage.com.evil.test"),
            format!("http://{id}.r2.cloudflarestorage.com"),
            format!("https://{id}.r2.cloudflarestorage.com/path"),
            format!("https://user@{id}.r2.cloudflarestorage.com"),
        ] {
            assert!(r2_identity(&url).is_none());
        }
    }
    #[test]
    fn permission_must_be_selectable() {
        let groups = vec![
            json!({"id":"secret-free-id","name":"Workers R2 Storage Bucket Item Write","is_selectable":false}),
        ];
        assert_eq!(
            permission(&groups, "Workers R2 Storage Bucket Item Write")
                .unwrap_err()
                .code,
            "PERMISSION_DENIED"
        );
    }
    #[test]
    fn bucket_validation_does_not_normalize_a_different_target() {
        assert!(validate_bucket("valid-bucket-1").is_ok());
        for name in ["Upper", "-start", "end-", "ab", "bucket/name"] {
            assert!(validate_bucket(name).is_err());
        }
    }
}
