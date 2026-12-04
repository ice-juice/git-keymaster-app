//! Bounded, cancellable CLI transport. Captured output can contain secrets and is never logged.
use super::{toolchain::Toolchain, CfError, CfResult};
use serde_json::Value;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use zeroize::Zeroize;

pub const PROFILE: &str = "git-keymaster";
/// Explicitly bounded OAuth grant; account token provisioning is a sensitive opt-in
/// in Cloudflare's authorization page and must not be silently replaced by all scopes.
pub const AUTH_SCOPES: [&str; 8] = [
    "account:read",
    "user:read",
    "workers:write",
    "workers_scripts:write",
    "d1:write",
    "account_api_tokens:create",
    "workers-r2.write",
    "workers-r2-bucket-item.write",
];

pub fn auth_create_args() -> Vec<&'static str> {
    let mut args = vec!["auth", "create", PROFILE, "--scopes"];
    args.extend(AUTH_SCOPES);
    args
}
#[derive(Clone)]
pub struct Guard {
    pub cancel: Arc<AtomicBool>,
    pub valid: Arc<dyn Fn() -> bool + Send + Sync>,
}
impl Guard {
    pub fn check(&self) -> CfResult<()> {
        if self.cancel.load(Ordering::SeqCst) {
            return Err(CfError::new(
                "CANCELLED",
                "已停止接入；已创建的云端资源会保留，稍后可继续",
            ));
        }
        if !(self.valid)() {
            return Err(CfError::new(
                "SESSION_CHANGED",
                "工作空间已锁定或切换，请回到原工作空间后继续",
            ));
        }
        Ok(())
    }
}

pub struct Output {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
}
impl Drop for Output {
    fn drop(&mut self) {
        self.stdout.zeroize();
        self.stderr.zeroize();
    }
}

pub fn run(
    tc: &Toolchain,
    args: &[&str],
    account: Option<&str>,
    input: Option<&[u8]>,
    timeout: Duration,
    guard: &Guard,
) -> CfResult<Output> {
    guard.check()?;
    let work = tc.root.join("work");
    std::fs::create_dir_all(&work).map_err(CfError::io)?;
    let mut command = Command::new(&tc.node);
    command
        .arg(&tc.entry)
        .args(args)
        .arg("--profile")
        .arg(PROFILE)
        .current_dir(work)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Never inherit another project's token, account, headers, API host, or profile.
    for (name, _) in std::env::vars_os() {
        let text = name.to_string_lossy().to_ascii_uppercase();
        if text.starts_with("CLOUDFLARE_")
            || text.starts_with("WRANGLER_")
            || text == "NODE_OPTIONS"
        {
            command.env_remove(name);
        }
    }
    command
        .env("NO_COLOR", "1")
        .env("CF_QUIET", "1")
        .env("CF_SEND_TELEMETRY", "false")
        .env("CLOUDFLARE_AUTH_PROFILE", PROFILE);
    if let Some(account) = account {
        command.env("CLOUDFLARE_ACCOUNT_ID", account);
    }
    crate::sys::hide_console(&mut command);
    let mut child = command.spawn().map_err(CfError::io)?;
    let pid = child.id();
    if let Some(mut stdin) = child.stdin.take() {
        if let Some(input) = input {
            stdin.write_all(input).map_err(CfError::io)?;
        }
    }
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| CfError::new("CLI_IO", "无法读取 Cloudflare 工具输出"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| CfError::new("CLI_IO", "无法读取 Cloudflare 工具状态"))?;
    let read = |stream: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let mut reader = stream.take(4 * 1024 * 1024 + 1);
            let result = reader.read_to_end(&mut bytes);
            (bytes, result.is_ok())
        })
    };
    let out_thread = read(Box::new(stdout));
    let err_thread = read(Box::new(stderr));
    let start = Instant::now();
    let mut failure = None;
    let exit = loop {
        if let Err(e) = guard.check() {
            failure = Some(e);
            crate::sys::kill_pid(pid);
        }
        if start.elapsed() > timeout && failure.is_none() {
            failure = Some(CfError::new(
                "TIMEOUT",
                "Cloudflare 操作超时，继续时将先核对已创建资源",
            ));
            crate::sys::kill_pid(pid);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(-1),
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => {
                crate::sys::kill_pid(pid);
                break -1;
            }
        }
    };
    let (mut out, out_ok) = out_thread.join().unwrap_or_default();
    let (mut err, err_ok) = err_thread.join().unwrap_or_default();
    if let Some(e) = failure {
        out.zeroize();
        err.zeroize();
        return Err(e);
    }
    if !out_ok || !err_ok || out.len() > 4 * 1024 * 1024 || err.len() > 4 * 1024 * 1024 {
        out.zeroize();
        err.zeroize();
        return Err(CfError::new(
            "CLI_OUTPUT",
            "Cloudflare 工具输出异常，请重试",
        ));
    }
    let result = Output {
        stdout: String::from_utf8_lossy(&out).into_owned(),
        stderr: String::from_utf8_lossy(&err).into_owned(),
        code: exit,
    };
    out.zeroize();
    err.zeroize();
    guard.check()?;
    Ok(result)
}

pub fn json(
    tc: &Toolchain,
    args: &[&str],
    account: Option<&str>,
    guard: &Guard,
) -> CfResult<Value> {
    let result = run(tc, args, account, None, Duration::from_secs(120), guard)?;
    if result.code != 0 {
        return Err(classify_failure(&format!(
            "{}\n{}",
            result.stdout, result.stderr
        )));
    }
    let value: Value = if result.stdout.trim().is_empty() {
        Value::Null
    } else {
        serde_json::from_str(result.stdout.trim()).map_err(|_| {
            CfError::new(
                "CLI_RESPONSE",
                "Cloudflare 返回了无法识别的结果，未将其当作成功",
            )
        })?
    };
    if value.get("success") == Some(&Value::Bool(false)) {
        return Err(classify_failure(&value.to_string()));
    }
    let page = result
        .stderr
        .lines()
        .filter_map(|line| line.trim().strip_prefix("result_info:"))
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .last();
    Ok(if let Some(page) = page {
        serde_json::json!({"result":value,"result_info":page})
    } else {
        value
    })
}

pub fn result(value: &Value) -> &Value {
    value.get("result").unwrap_or(value)
}
pub fn array(value: &Value) -> Vec<Value> {
    result(value).as_array().cloned().unwrap_or_default()
}

pub fn classify_failure(raw: &str) -> CfError {
    let text = raw.to_ascii_lowercase();
    if text.contains("please enable r2")
        || text.contains("r2 is not enabled")
        || text.contains("r2 has not been enabled")
        || text.contains("enable r2 in")
    {
        CfError::new(
            "R2_NOT_ENABLED",
            "此账号尚未开通 R2，请在 Cloudflare 完成开通后继续",
        )
    } else if text.contains("not logged in")
        || text.contains("not authenticated")
        || text.contains("token expired")
        || text.contains("invalid access token")
        || text.contains("unauthenticated")
        || text.contains("401")
        || text.contains("no credentials")
        || (text.contains("profile") && text.contains("not found"))
    {
        CfError::new("AUTH_REQUIRED", "Cloudflare 授权已失效，请重新授权后继续")
    } else if text.contains("permission")
        || text.contains("forbidden")
        || text.contains("403")
        || text.contains("not authorized")
        || text.contains("authentication error")
    {
        CfError::new(
            "PERMISSION_DENIED",
            "当前账号或授权缺少所需权限，请检查 R2、取件服务及账号令牌创建权限",
        )
    } else if text.contains("enotfound")
        || text.contains("econn")
        || text.contains("fetch failed")
        || text.contains("network")
        || text.contains("timeout")
    {
        CfError::network()
    } else if text.contains("already exists") || text.contains("conflict") || text.contains("409") {
        CfError::new(
            "RESOURCE_CONFLICT",
            "云端存在同名资源；请确认归属或使用不同名称，未覆盖现有资源",
        )
    } else {
        CfError::new(
            "CLOUDFLARE_FAILED",
            "Cloudflare 操作未完成，请检查授权与网络后继续；已创建资源会先核对",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn activation_is_not_inferred_from_permission_or_network_failure() {
        assert_eq!(
            classify_failure("Please enable R2 through the Cloudflare Dashboard").code,
            "R2_NOT_ENABLED"
        );
        assert_eq!(
            classify_failure("HTTP 403 permission denied").code,
            "PERMISSION_DENIED"
        );
        assert_eq!(classify_failure("fetch failed").code, "NETWORK");
        assert_eq!(
            classify_failure("HTTP 500 internal error").code,
            "CLOUDFLARE_FAILED"
        );
    }
    #[test]
    fn errors_never_echo_secret_bearing_output() {
        let error = classify_failure("permission denied token=very-secret-value");
        assert!(!error.message.contains("very-secret-value"));
    }
    #[test]
    fn cancellation_and_session_changes_stop_before_process_start() {
        let cancel = Arc::new(AtomicBool::new(false));
        let guard = Guard {
            cancel: cancel.clone(),
            valid: Arc::new(|| false),
        };
        assert_eq!(guard.check().unwrap_err().code, "SESSION_CHANGED");
        cancel.store(true, Ordering::SeqCst);
        assert_eq!(guard.check().unwrap_err().code, "CANCELLED");
    }
    #[test]
    fn oauth_requests_only_the_explicit_verified_scope_set() {
        let args = auth_create_args();
        assert_eq!(&args[..4], &["auth", "create", "git-keymaster", "--scopes"]);
        assert_eq!(args.len(), 12);
        assert!(args.contains(&"account_api_tokens:create"));
        assert!(!args.iter().any(|v| v.contains('*') || *v == "all"));
    }
}
