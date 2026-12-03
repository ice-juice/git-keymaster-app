mod model;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod process;
use crate::error::{AppError, Result};
pub use model::GhCliStatus;
use model::*;
use serde::Serialize;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, OnceLock,
};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Preflight,
    Starting,
    AwaitingAuthorization,
    Persisting,
    Verifying,
    Cancelling,
    CleanupPending,
    Succeeded,
    Failed,
    Expired,
    Cancelled,
    ExternalStateChanged,
}
impl Phase {
    pub fn terminal(&self) -> bool {
        matches!(
            self,
            Self::Succeeded
                | Self::Failed
                | Self::Expired
                | Self::Cancelled
                | Self::ExternalStateChanged
        )
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GhLoginAttempt {
    pub attempt_id: String,
    pub generation: u64,
    pub sequence: u64,
    pub host: String,
    pub phase: Phase,
    pub terminal: bool,
    pub user_code: Option<String>,
    pub verification_url: String,
    pub started_at: u64,
    pub finished_at: Option<u64>,
    pub error_class: Option<String>,
    pub exit_code: Option<i32>,
    pub before: Option<GhCliStatus>,
    pub current_status: Option<GhCliStatus>,
    pub diagnostics: Vec<String>,
}
struct Record {
    view: GhLoginAttempt,
    cancel: Arc<AtomicBool>,
}
#[derive(Default)]
struct Manager {
    generation: u64,
    current: Option<Record>,
}
static MANAGER: OnceLock<Mutex<Manager>> = OnceLock::new();
fn manager() -> &'static Mutex<Manager> {
    MANAGER.get_or_init(|| Mutex::new(Manager::default()))
}
fn lock_manager() -> std::sync::MutexGuard<'static, Manager> {
    manager().lock().unwrap_or_else(|e| e.into_inner())
}

fn change(id: &str, update: impl FnOnce(&mut GhLoginAttempt)) {
    let mut m = lock_manager();
    publish(&mut m, id, update);
}
fn publish(m: &mut Manager, id: &str, update: impl FnOnce(&mut GhLoginAttempt)) {
    if let Some(r) = m.current.as_mut().filter(|r| r.view.attempt_id == id) {
        update(&mut r.view);
        // Cancellation and terminal publication are serialized by this same mutex.
        // A callback that checked the flag before cancellation cannot publish success afterwards.
        if r.cancel.load(Ordering::SeqCst)
            && !matches!(r.view.phase, Phase::Cancelled | Phase::ExternalStateChanged)
        {
            r.view.phase = if r.view.phase.terminal() {
                if r.view
                    .before
                    .as_ref()
                    .zip(r.view.current_status.as_ref())
                    .is_some_and(|(before, after)| metadata_changed(before, after))
                {
                    Phase::ExternalStateChanged
                } else {
                    Phase::Cancelled
                }
            } else {
                Phase::Cancelling
            };
            r.view.user_code = None;
        }
        r.view.sequence = r.view.sequence.saturating_add(1);
        r.view.terminal = r.view.phase.terminal();
        if matches!(r.view.phase, Phase::CleanupPending | Phase::Cancelling) {
            r.view.user_code = None;
        }
        if r.view.terminal {
            r.view.user_code = None;
            r.view.finished_at = Some(unix_time());
        }
    }
}
fn progress(id: &str, phase: Phase) {
    let mut m = lock_manager();
    if let Some(r) = m.current.as_mut().filter(|r| r.view.attempt_id == id) {
        if !r.cancel.load(Ordering::SeqCst) && !r.view.terminal {
            r.view.phase = phase;
            r.view.sequence += 1;
        }
    }
}
fn fail(id: &str, class: &str) {
    change(id, |v| {
        v.phase = if class == "codeExpired" {
            Phase::Expired
        } else {
            Phase::Failed
        };
        v.error_class = Some(class.into());
        v.diagnostics.push(format!("failure:{class}"));
    });
}

pub fn current(id: Option<&str>) -> Result<Option<GhLoginAttempt>> {
    let mut m = lock_manager();
    if m.current.as_ref().is_some_and(|r| {
        r.view.terminal
            && r.view
                .finished_at
                .is_some_and(|t| unix_time().saturating_sub(t) > 86400)
    }) {
        m.current = None;
    }
    if let (Some(id), Some(r)) = (id, m.current.as_ref()) {
        if r.view.attempt_id != id {
            return Err(AppError::Invalid("登录尝试已失效，请重新检查".into()));
        }
    }
    Ok(m.current.as_ref().map(|r| r.view.clone()))
}

pub fn cancel(id: &str) -> Result<GhLoginAttempt> {
    let mut m = lock_manager();
    let r = m
        .current
        .as_mut()
        .filter(|r| r.view.attempt_id == id)
        .ok_or_else(|| AppError::Invalid("登录尝试已失效，未取消其他尝试".into()))?;
    if !r.view.terminal {
        r.cancel.store(true, Ordering::SeqCst);
        r.view.phase = Phase::Cancelling;
        r.view.user_code = None;
        r.view.sequence += 1;
    }
    Ok(r.view.clone())
}
pub fn shutdown() {
    {
        let mut m = lock_manager();
        if let Some(r) = m.current.as_mut() {
            r.cancel.store(true, Ordering::SeqCst);
        }
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        if lock_manager()
            .current
            .as_ref()
            .map_or(true, |r| r.view.terminal)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub fn start(accept_storage_risk: bool, require_secure_storage: bool) -> Result<GhLoginAttempt> {
    if !accept_storage_risk || require_secure_storage {
        return Err(AppError::Invalid(
            "gh 可能回退为明文保存凭据。未接受此风险或要求严格安全存储时，不启动应用托管登录。"
                .into(),
        ));
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        return Err(AppError::Unsupported("GitHub CLI 登录"));
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let mut m = lock_manager();
        if m.current.as_ref().is_some_and(|r| !r.view.terminal) {
            return Err(AppError::Invalid(
                "已有登录尝试，取消并等待清理后才能重试".into(),
            ));
        }
        m.generation = m.generation.saturating_add(1);
        let id = uuid::Uuid::new_v4().to_string();
        let view = GhLoginAttempt {
            attempt_id: id.clone(),
            generation: m.generation,
            sequence: 1,
            host: HOST.into(),
            phase: Phase::Preflight,
            terminal: false,
            user_code: None,
            verification_url: "https://github.com/login/device".into(),
            started_at: unix_time(),
            finished_at: None,
            error_class: None,
            exit_code: None,
            before: None,
            current_status: None,
            diagnostics: vec!["preflight:started".into()],
        };
        let cancel = Arc::new(AtomicBool::new(false));
        m.current = Some(Record {
            view: view.clone(),
            cancel: cancel.clone(),
        });
        drop(m);
        let worker_id = id.clone();
        if std::thread::Builder::new()
            .name("gh-login-supervisor".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| run_login(&worker_id, &cancel));
                if result.is_err() {
                    change(&worker_id, |v| {
                        v.phase = Phase::CleanupPending;
                        v.error_class = Some("supervisorInterrupted".into());
                    });
                }
            })
            .is_err()
        {
            fail(&id, "spawnFailed");
            return Err(AppError::Other("无法启动登录监督任务，请稍后重试".into()));
        }
        Ok(view)
    }
}

pub fn status() -> GhCliStatus {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        GhCliStatus::empty()
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        query_status(None)
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn query_status(cancel: Option<&AtomicBool>) -> GhCliStatus {
    let mut s = GhCliStatus::empty();
    let Some(exe) = crate::sys::resolve_bin("gh") else {
        return s;
    };
    let exe = exe.to_string_lossy();
    s.installed = true;
    s.verification = Verification::Verifying;
    let has_env = |key: &str| std::env::var_os(key).is_some_and(|v| !v.is_empty());
    s.environment_source = environment_source(has_env("GH_TOKEN"), has_env("GITHUB_TOKEN"));
    let root = resolved_config_root();
    s.config_root = root.as_ref().map(|p| p.display().to_string());
    let version = match process::run(
        process::command(&exe, &["--version"], false),
        Duration::from_secs(5),
        cancel,
    ) {
        Ok(out) => parse_version(&out.stdout),
        Err(class) => {
            s.set_error(class);
            return s;
        }
    };
    s.compatible = version.as_deref().is_some_and(supported);
    s.version = version;
    if !s.compatible {
        s.set_error("unsupportedVersion");
        return s;
    }
    if root.is_none() {
        s.set_error("configRootUnavailable");
        return s;
    }
    query_accounts(&exe, &mut s, false, cancel);
    if s.environment_source.is_some() && !cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
        let mut saved = GhCliStatus::empty();
        saved.installed = true;
        query_accounts(&exe, &mut saved, true, cancel);
        s.saved_accounts = saved.accounts;
        s.saved_verification = Some(saved.verification);
    }
    s.checked_at = unix_time();
    s
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn query_accounts(exe: &str, s: &mut GhCliStatus, saved_only: bool, cancel: Option<&AtomicBool>) {
    // --no-refresh is mandatory: in these gh versions even status may otherwise rotate or delete credentials.
    match process::run(
        process::command(
            exe,
            &[
                "auth",
                "status",
                "--hostname",
                HOST,
                "--json",
                "hosts",
                "--no-refresh",
            ],
            saved_only,
        ),
        Duration::from_secs(15),
        cancel,
    ) {
        Ok(out) if out.truncated => s.set_error("outputLimit"),
        Ok(out) if out.code != 0 => s.set_error(classify_error(&out.stderr)),
        Ok(out) => match parse_accounts(&out.stdout) {
            Ok(accounts) => apply_accounts(s, accounts),
            Err(class) => s.set_error(class),
        },
        Err(class) => s.set_error(class),
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn resolved_config_root() -> Option<std::path::PathBuf> {
    config_root(
        std::env::var("GH_CONFIG_DIR").ok().as_deref(),
        std::env::var("XDG_CONFIG_HOME").ok().as_deref(),
        std::env::var("APPDATA").ok().as_deref(),
        std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .ok()
            .as_deref(),
        cfg!(windows),
    )
}

fn metadata_changed(before: &GhCliStatus, after: &GhCliStatus) -> bool {
    let metadata = |s: &GhCliStatus| {
        let mut a = s
            .accounts
            .iter()
            .map(|a| format!("{}:{:?}:{}:{}", a.host, a.login, a.active, a.source_name))
            .collect::<Vec<_>>();
        a.sort();
        a
    };
    before.config_root != after.config_root
        || before.environment_source != after.environment_source
        || (matches!(
            after.verification,
            Verification::Verified
                | Verification::InvalidCredential
                | Verification::NoCredential
                | Verification::IdentityConflict
        ) && metadata(before) != metadata(after))
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn finish_cancel(id: &str, before: Option<&GhCliStatus>) {
    // This read is deliberately no-refresh and cannot remove an existing account.
    let after = query_status(None);
    let changed = before.is_some_and(|b| metadata_changed(b, &after));
    change(id, |v| {
        v.phase = if changed {
            Phase::ExternalStateChanged
        } else {
            Phase::Cancelled
        };
        v.current_status = Some(after);
        v.error_class = changed.then(|| "externalStateChanged".into());
        v.diagnostics
            .push("cancel:owned-process-reaped;no-logout".into());
    });
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn reap_login_child(id: &str, child: &mut process::OwnedProcess) {
    let mut reported = false;
    while child.stop().is_err() {
        if !reported {
            change(id, |v| {
                v.phase = Phase::CleanupPending;
                v.user_code = None;
                v.error_class = Some("cleanupFailed".into());
                v.diagnostics.push("cleanup:pending;retry-disabled".into());
            });
            reported = true;
        }
        // Retain the owned handle and attempt reservation until cleanup is confirmed.
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn run_login(id: &str, cancel: &AtomicBool) {
    let before = query_status(Some(cancel));
    if cancel.load(Ordering::SeqCst) {
        finish_cancel(id, None);
        return;
    }
    change(id, |v| {
        v.before = Some(before.clone());
        v.current_status = Some(before.clone());
    });
    if !before.compatible {
        fail(id, "unsupportedVersion");
        return;
    }
    if before.environment_source.is_some() {
        fail(id, "environmentCredential");
        return;
    }
    if matches!(
        before.verification,
        Verification::ConfigError
            | Verification::IdentityConflict
            | Verification::UnknownNetwork
            | Verification::Unknown
    ) {
        fail(
            id,
            before.error_class.as_deref().unwrap_or("preflightUnknown"),
        );
        return;
    }
    let Some(root) = resolved_config_root() else {
        fail(id, "configRootUnavailable");
        return;
    };
    if let Err(class) = process::probe_config(&root) {
        fail(id, class);
        return;
    }
    if cancel.load(Ordering::SeqCst) {
        finish_cancel(id, Some(&before));
        return;
    }
    let Some(exe) = crate::sys::resolve_bin("gh") else {
        fail(id, "notInstalled");
        return;
    };
    let exe = exe.to_string_lossy();
    progress(id, Phase::Starting);
    // Non-TTY + explicit flags skip git helper prompts and browser launch. The UI opens the fixed GitHub device URL.
    let cmd = process::command(
        &exe,
        &[
            "auth",
            "login",
            "--hostname",
            HOST,
            "--web",
            "--clipboard=false",
            "--skip-ssh-key",
        ],
        false,
    );
    let mut child = match process::OwnedProcess::spawn(cmd) {
        Ok(p) => p,
        Err(_) => {
            fail(id, "spawnFailed");
            return;
        }
    };
    let started = Instant::now();
    let mut code_seen = None;
    let mut authenticated = false;
    loop {
        if cancel.load(Ordering::SeqCst) {
            reap_login_child(id, &mut child);
            finish_cancel(id, Some(&before));
            return;
        }
        if started.elapsed() > Duration::from_secs(20 * 60) {
            reap_login_child(id, &mut child);
            fail(id, "codeExpired");
            return;
        }
        let stderr = zeroize::Zeroizing::new(child.stderr());
        if let Some(code) = parse_user_code(&stderr) {
            if code_seen.as_ref() != Some(&code) {
                code_seen = Some(code.clone());
                let mut m = lock_manager();
                if let Some(r) = m.current.as_mut().filter(|r| r.view.attempt_id == id) {
                    if !r.cancel.load(Ordering::SeqCst) {
                        r.view.user_code = Some(code);
                        r.view.phase = Phase::AwaitingAuthorization;
                        r.view.sequence += 1;
                    }
                }
            }
        }
        if !authenticated && stderr.contains("Authentication complete.") {
            authenticated = true;
            progress(id, Phase::Persisting);
        }
        match child.poll() {
            Ok(Some(exit)) => {
                reap_login_child(id, &mut child);
                let out = match child.finish(exit.code().unwrap_or(-1)) {
                    Ok(out) => out,
                    Err(_) => {
                        fail(id, "cleanupFailed");
                        return;
                    }
                };
                change(id, |v| v.exit_code = Some(out.code));
                if cancel.load(Ordering::SeqCst) {
                    finish_cancel(id, Some(&before));
                    return;
                }
                if out.truncated {
                    fail(id, "outputLimit");
                    return;
                }
                if out.code != 0 {
                    fail(id, classify_error(&out.stderr));
                    return;
                }
                let Some(owned_login) = parse_login_identity(&out.stderr) else {
                    fail(id, "loginOutputChanged");
                    return;
                };
                progress(id, Phase::Verifying);
                let mut after = query_status(Some(cancel));
                if cancel.load(Ordering::SeqCst) {
                    finish_cancel(id, Some(&before));
                    return;
                }
                if !after.logged_in {
                    change(id, |v| v.current_status = Some(after.clone()));
                    fail(
                        id,
                        after.error_class.as_deref().unwrap_or("verificationFailed"),
                    );
                    return;
                }
                if after.login.as_deref() != Some(owned_login.as_str()) {
                    after.logged_in = false;
                    after.verification = Verification::IdentityConflict;
                    after.error_class = Some("identityMismatch".into());
                    change(id, |v| {
                        v.phase = Phase::ExternalStateChanged;
                        v.error_class = Some("identityMismatch".into());
                        v.current_status = Some(after);
                    });
                    return;
                }
                // Only the explicit login completion may call gh api: gh can refresh its own credential here.
                match process::run(
                    process::command(
                        &exe,
                        &["api", "--hostname", HOST, "user", "--jq", ".login"],
                        false,
                    ),
                    Duration::from_secs(15),
                    Some(cancel),
                ) {
                    Ok(identity)
                        if identity.code == 0
                            && !identity.truncated
                            && valid_login(identity.stdout.trim()) =>
                    {
                        if after.login.as_deref() != Some(identity.stdout.trim()) {
                            after.logged_in = false;
                            after.verification = Verification::IdentityConflict;
                            after.error_class = Some("identityMismatch".into());
                        } else {
                            after.identity_assurance = "verifiedIdentity".into();
                        }
                    }
                    Ok(identity) => after.set_error(classify_error(&identity.stderr)),
                    Err(class) => after.set_error(class),
                }
                if cancel.load(Ordering::SeqCst) {
                    finish_cancel(id, Some(&before));
                    return;
                }
                let succeeded = after.logged_in && after.identity_assurance == "verifiedIdentity";
                change(id, |v| {
                    v.phase = if succeeded {
                        Phase::Succeeded
                    } else {
                        Phase::Failed
                    };
                    v.error_class = after.error_class.clone();
                    v.current_status = Some(after);
                    v.diagnostics
                        .push("exit:reaped;identity-check-after-login".into());
                });
                return;
            }
            Err(_) => {
                reap_login_child(id, &mut child);
                fail(id, "processWait");
                return;
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture_manager() -> Manager {
        Manager {
            generation: 2,
            current: Some(Record {
                cancel: Arc::new(AtomicBool::new(false)),
                view: GhLoginAttempt {
                    attempt_id: "attempt-b".into(),
                    generation: 2,
                    sequence: 1,
                    host: HOST.into(),
                    phase: Phase::AwaitingAuthorization,
                    terminal: false,
                    user_code: Some("ABCD-1234".into()),
                    verification_url: "https://github.com/login/device".into(),
                    started_at: unix_time(),
                    finished_at: None,
                    error_class: None,
                    exit_code: None,
                    before: None,
                    current_status: None,
                    diagnostics: vec![],
                },
            }),
        }
    }
    #[test]
    fn late_success_cannot_undo_cancel_or_resurrect_code() {
        let mut m = fixture_manager();
        m.current
            .as_ref()
            .unwrap()
            .cancel
            .store(true, Ordering::SeqCst);
        publish(&mut m, "attempt-b", |v| {
            v.phase = Phase::Succeeded;
            v.user_code = Some("EFGH-5678".into());
        });
        let v = &m.current.as_ref().unwrap().view;
        assert_eq!(v.phase, Phase::Cancelled);
        assert!(v.terminal);
        assert!(v.user_code.is_none());
    }
    #[test]
    fn previous_attempt_cannot_change_retry_generation() {
        let mut m = fixture_manager();
        publish(&mut m, "attempt-a", |v| v.phase = Phase::Succeeded);
        let v = &m.current.as_ref().unwrap().view;
        assert_eq!(v.phase, Phase::AwaitingAuthorization);
        assert_eq!(v.sequence, 1);
        assert_eq!(v.generation, 2);
    }
    #[test]
    fn cancelled_reconciliation_can_report_external_state_change() {
        let mut m = fixture_manager();
        m.current
            .as_ref()
            .unwrap()
            .cancel
            .store(true, Ordering::SeqCst);
        publish(&mut m, "attempt-b", |v| {
            v.phase = Phase::ExternalStateChanged
        });
        assert_eq!(
            m.current.as_ref().unwrap().view.phase,
            Phase::ExternalStateChanged
        );
    }
    #[test]
    fn rejects_unaccepted_storage_risk_without_starting() {
        assert!(start(false, false).is_err());
        assert!(start(true, true).is_err());
    }
    #[test]
    fn unknown_attempt_cancel_cannot_target_current() {
        assert!(cancel("does-not-exist").is_err());
    }
    #[test]
    fn snapshot_ignores_transient_network_but_detects_account_switch() {
        let a = GhCliStatus::empty();
        let mut b = a.clone();
        b.verification = Verification::UnknownNetwork;
        assert!(!metadata_changed(&a, &b));
        b.environment_source = Some("GH_TOKEN".into());
        assert!(metadata_changed(&a, &b));
    }
    #[test]
    fn reconciliation_timeout_does_not_invent_account_removal() {
        let mut before = GhCliStatus::empty();
        before.accounts.push(GhAccount {
            host: HOST.into(),
            login: Some("alice".into()),
            active: true,
            source: CredentialSource::Keyring,
            source_name: "keyring".into(),
            verification: Verification::Verified,
            error_class: None,
        });
        let mut after = GhCliStatus::empty();
        after.verification = Verification::UnknownNetwork;
        assert!(!metadata_changed(&before, &after));
        after.verification = Verification::NoCredential;
        assert!(metadata_changed(&before, &after));
    }
}
