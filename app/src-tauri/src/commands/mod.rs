//! IPC 命令层：薄封装，仅做参数校验 + 编排 + 结果映射。
//! **绝不在此写机密逻辑，绝不把私钥/口令/MK 传回前端。**

pub mod accounts;
pub mod agent;
pub mod assets;
pub mod biometric;
pub mod files;
pub mod gh_cli;
pub mod github_auth;
pub mod locale;
pub mod locker;
pub mod cloudflare;
pub mod notes;
pub mod onboarding;
pub mod proxy;
pub mod qr;
pub mod repo;
pub mod screen;
pub mod secrets_ui;
pub mod security;
pub mod security_migration;
pub mod sync;
pub mod totp;
pub mod update;
pub mod vault;
pub mod window;
pub mod write;

use crate::app_config::AppConfig;
use crate::error::{AppError, Result};
use crate::vault::Vault;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

/// 配置/状态锁被先前 panic 污染后仍取出内部值，避免 IPC 在 WebView 回调里二次 unwrap 把进程杀掉。
pub fn recover_lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn vault_is_unlocked(state: &AppState) -> bool {
    recover_lock(&state.vault)
        .as_ref()
        .is_some_and(|v| v.is_unlocked())
}

/// 复制一份已解锁的保险库后立刻放开进程锁。
/// 解密大文件时不能占着这把锁：`vault_status` 在桌面跑在窗口线程、在安卓跑在 WebView 桥上。
pub fn clone_unlocked_vault(state: &AppState) -> Result<Vault> {
    if state.reset_busy.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(AppError::Busy);
    }
    let guard = recover_lock(&state.vault);
    let Some(v) = guard.as_ref() else {
        return Err(AppError::NotInitialized);
    };
    if !v.is_unlocked() {
        return Err(AppError::Locked);
    }
    Ok(v.clone())
}

/// 解锁后把旧 config.json 明文迁进信封，并回填内存。失败不阻断解锁。
pub fn hydrate_config_secrets(state: &AppState) {
    let vault = {
        let guard = recover_lock(&state.vault);
        match guard.as_ref() {
            Some(v) if v.is_unlocked() => v.clone(),
            _ => return,
        }
    };
    let mut cfg = recover_lock(&state.config);
    if let Err(e) = crate::store::migrate_and_hydrate_config_secrets(&vault, &mut cfg) {
        log::warn!("无法把云同步/代理密钥迁入保险库：{e}");
        return;
    }
    if let Err(e) = cfg.save() {
        log::warn!("迁入密钥后无法回写本机配置：{e}");
    }
}

/// 解锁限速：连续失败递增延迟，防手动试探。
#[derive(Default)]
pub struct UnlockGuard {
    pub fails: u32,
    pub blocked_until: Option<Instant>,
}

impl UnlockGuard {
    /// 返回剩余冷却毫秒；0 表示可尝试。
    pub fn remaining_ms(&self) -> u128 {
        match self.blocked_until {
            Some(t) => {
                let now = Instant::now();
                if now < t {
                    (t - now).as_millis()
                } else {
                    0
                }
            }
            None => 0,
        }
    }

    pub fn record_failure(&mut self) {
        self.fails += 1;
        // 1s,2s,4s,8s... 上限 30s；10 次后固定 30s 冷却。
        let secs = if self.fails >= 10 {
            30
        } else {
            (1u64 << (self.fails.min(5) - 1)).min(30)
        };
        self.blocked_until = Some(Instant::now() + std::time::Duration::from_secs(secs));
    }

    pub fn reset(&mut self) {
        self.fails = 0;
        self.blocked_until = None;
    }
}

/// 全局应用状态。
pub struct AppState {
    /// Device-local OAuth sessions; never stored in synced vault secrets.
    pub github_auth: std::sync::Arc<crate::github_auth::manager::AuthManager>,
    /// Prevent workspace adoption/unlock while a destructive reset is authenticating or running.
    pub reset_busy: AtomicBool,
    /// Changes at lock/unlock/workspace replacement; native lock callbacks may
    /// revoke it before waiting for the vault/OAuth teardown mutexes.
    /// Long-running operations must not deliver stale secrets into a new session.
    pub session_epoch: AtomicU64,
    pub vault: Mutex<Option<Vault>>,
    pub config: Mutex<AppConfig>,
    pub unlock_guard: Mutex<UnlockGuard>,
    /// 免提权 fallback 启动的 agent 环境（sock/pid）。
    pub agent_env: Mutex<crate::agent::AgentEnv>,
    /// 用户已确认退出时放行 CloseRequested，避免再次弹出确认框。
    pub allow_exit: AtomicBool,
    /// 自动同步进行中，避免重叠拉取/推送。
    pub auto_sync_busy: AtomicBool,
    /// 最近一次自动同步尝试时刻（进程内）。只用于 20 秒去重，到期与否看配置里的真实时钟。
    pub last_periodic_sync: Mutex<Option<Instant>>,
    /// 编辑后若当时正在同步，结束后再推一次。
    pub pending_edit_publish: AtomicBool,
    /// 保存云配置时若同步正忙，结束后再做一次先拉后推。
    pub pending_full_sync: AtomicBool,
    /// 本进程是否已经尝试过首启云同步。失败也不在本进程里重打；持久标记见配置。
    pub startup_sync_done: AtomicBool,
    /// Prepared recovery rotations never replace the live credential until confirmed.
    pub pending_recovery: Mutex<Option<vault::PendingRecovery>>,
    /// 历史字段：云同步不再用它挡住写入。手动路径仍会检查。
    pub writes_locked: AtomicBool,
    /// 后台启动任务进行中，避免重叠。
    pub bootstrap_busy: AtomicBool,
    /// 给界面看的启动阶段说明。
    pub startup_note: Mutex<Option<String>>,
    /// 更新下载/安装进行中，避免重叠。
    pub update_busy: AtomicBool,
    /// 查看 OTP/密码的内存级免密窗口到期时刻。
    pub reveal_grace: Mutex<Option<Instant>>,
    /// 前端上报的当前网络是否非按量（Wi-Fi / 以太网）。默认按非按量处理。
    pub network_unmetered: AtomicBool,
    /// 最近一次用户活动时刻，供空闲自动锁定判定（见 `crate::autolock`）。
    pub last_activity: Mutex<Instant>,
}

impl AppState {
    pub fn new() -> Self {
        Self::with_config(AppConfig::load())
    }

    #[cfg(test)]
    pub fn new_for_test(config: AppConfig) -> Self {
        Self::with_config(config)
    }

    /// Explicit configuration construction for isolated native acceptance tools.
    /// Does not load/migrate the current user's application configuration.
    #[doc(hidden)]
    pub fn with_config(config: AppConfig) -> Self {
        AppState {
            github_auth: std::sync::Arc::new(crate::github_auth::manager::AuthManager::default()),
            reset_busy: AtomicBool::new(false),
            session_epoch: AtomicU64::new(1),
            vault: Mutex::new(None),
            config: Mutex::new(config),
            unlock_guard: Mutex::new(UnlockGuard::default()),
            agent_env: Mutex::new(crate::agent::AgentEnv::default()),
            allow_exit: AtomicBool::new(false),
            auto_sync_busy: AtomicBool::new(false),
            last_periodic_sync: Mutex::new(None),
            pending_edit_publish: AtomicBool::new(false),
            pending_full_sync: AtomicBool::new(false),
            startup_sync_done: AtomicBool::new(false),
            pending_recovery: Mutex::new(None),
            writes_locked: AtomicBool::new(false),
            bootstrap_busy: AtomicBool::new(false),
            startup_note: Mutex::new(None),
            update_busy: AtomicBool::new(false),
            reveal_grace: Mutex::new(None),
            network_unmetered: AtomicBool::new(true),
            last_activity: Mutex::new(Instant::now()),
        }
    }
}

pub fn clear_reveal_grace(state: &AppState) {
    if let Ok(mut g) = state.reveal_grace.lock() {
        *g = None;
    }
}

/// 指纹重认证通过后刷新免密查看窗口（与验密成功收尾一致）。
pub fn refresh_reveal_grace(state: &AppState) {
    let minutes = recover_lock(&state.config).reveal_grace_minutes;
    if minutes > 0 {
        *recover_lock(&state.reveal_grace) =
            Some(Instant::now() + std::time::Duration::from_secs(u64::from(minutes) * 60));
    } else {
        *recover_lock(&state.reveal_grace) = None;
    }
}

/// 查看 OTP/密码：窗口内可免密；否则必须 verify_password。
pub fn ensure_reveal_authorized(
    state: &AppState,
    password: Option<&str>,
) -> crate::error::Result<()> {
    use crate::error::AppError;
    let minutes = recover_lock(&state.config).reveal_grace_minutes;
    let now = Instant::now();
    // Publish authorization while the session is stable, not after a concurrent lock.
    let vault = recover_lock(&state.vault);
    let v = vault
        .as_ref()
        .filter(|v| v.is_unlocked())
        .ok_or(AppError::Locked)?;
    {
        let g = recover_lock(&state.reveal_grace);
        if let Some(until) = *g {
            if now < until {
                return Ok(());
            }
        }
    }
    let Some(pw) = password.filter(|s| !s.is_empty()) else {
        return Err(AppError::NeedReauth);
    };
    v.verify_password(pw)?;
    if minutes > 0 {
        *recover_lock(&state.reveal_grace) =
            Some(now + std::time::Duration::from_secs(u64::from(minutes) * 60));
    } else {
        *recover_lock(&state.reveal_grace) = None;
    }
    Ok(())
}

pub fn ensure_writes_allowed(state: &AppState) -> crate::error::Result<()> {
    if crate::autolock::security_gate_closed() {
        return Err(crate::error::AppError::Locked);
    }
    if state.reset_busy.load(std::sync::atomic::Ordering::SeqCst)
        || state
            .writes_locked
            .load(std::sync::atomic::Ordering::SeqCst)
    {
        return Err(crate::error::AppError::Busy);
    }
    Ok(())
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    /// Revoke leases and wake in-flight OAuth work without acquiring OAuth locks.
    /// Safe for the native lock callback after its cover/gate has been closed.
    /// The teardown worker must still call `advance_session_epoch` before it
    /// announces locking complete, so pending secret buffers are also erased.
    pub fn revoke_session_access(&self) {
        self.session_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.github_auth.notify_session_revoked();
    }

    /// Call at the same existing vault-mutex boundary as the prior epoch bump.
    /// Cancels in-flight OAuth HTTP work and drops pending confirmation tokens.
    pub fn advance_session_epoch(&self) {
        self.revoke_session_access();
        self.github_auth.clear_invalidated_sessions();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reauthentication_preserves_password_spaces_and_rejects_locked_grace() {
        let root = std::env::temp_dir().join(format!("gam-reauth-{}", uuid::Uuid::new_v4()));
        let (vault, _) = Vault::init(
            &root,
            " abc def ",
            crate::vault::header::KdfParams::new(
                crate::vault::kdf::MEM_FLOOR_KIB,
                crate::vault::kdf::ITERS_FLOOR,
                1,
            ),
        )
        .unwrap();
        let mut config = AppConfig::default();
        config.reveal_grace_minutes = 5;
        let state = AppState::new_for_test(config);
        *recover_lock(&state.vault) = Some(vault);
        assert!(ensure_reveal_authorized(&state, Some("abc def")).is_err());
        assert!(ensure_reveal_authorized(&state, Some(" abc def ")).is_ok());
        assert!(ensure_reveal_authorized(&state, None).is_ok());
        // Do not invoke app teardown/real clipboard from a unit test.
        recover_lock(&state.vault).as_mut().unwrap().lock();
        assert!(ensure_reveal_authorized(&state, None).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unlock_guard_backs_off_and_resets() {
        let mut g = UnlockGuard::default();
        assert_eq!(g.remaining_ms(), 0, "初始可尝试");
        g.record_failure();
        assert_eq!(g.fails, 1);
        assert!(g.remaining_ms() > 0, "失败后进入冷却");
        g.record_failure();
        assert_eq!(g.fails, 2);
        // 成功后清零。
        g.reset();
        assert_eq!(g.fails, 0);
        assert_eq!(g.remaining_ms(), 0);
    }

    #[test]
    fn unlock_guard_caps_after_many_failures() {
        let mut g = UnlockGuard::default();
        for _ in 0..12 {
            g.record_failure();
        }
        assert_eq!(g.fails, 12);
        // 达上限后仍处于冷却（30s 档）。
        assert!(g.remaining_ms() > 0);
    }
}
