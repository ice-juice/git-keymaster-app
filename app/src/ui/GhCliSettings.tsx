import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useTranslation } from "react-i18next";
import { api } from "../lib/ipc";
import { writeClipboard } from "../lib/clipboard";
import { acceptGhAttempt, ghDiagnostic, type GhCliStatus, type GhLoginAttempt } from "../shared/ghLogin";

const copy = {
  zh: {
    hint: "连接本机 GitHub CLI。凭据由 gh 保管，保险库锁定不会退出 gh。",
    risk: "gh 在系统凭据库不可用时可能把凭据保存为明文文件。仅凭登录成功无法保证安全存储。",
    accept: "我了解并接受 gh 的存储风险", strict: "我要求凭据绝不明文落盘（关闭应用托管登录）",
    strictHint: "当前集成无法提供此保证，因此不会启动托管登录。外部终端登录也可能有相同风险。",
    login: "开始登录 / 更换账号", cancel: "取消本次尝试", refresh: "重新检查", install: "安装或升级 gh", open: "打开 GitHub 设备页",
    wait: "浏览器授权后，请等待 gh 保存凭据并完成验证。", cancelHint: "取消只停止本次进程，不退出原账号。若 gh 已完成保存，会显示变化后的状态。",
    saved: "账号名来自 gh 保存的配置；凭据认证结果如下。", verifiedIdentity: "账号身份已向 GitHub 核验。",
    environment: "环境变量凭据优先。更换登录前请调整应用启动环境，再重新打开应用；不会自动清除变量。",
    supported: "支持的 gh 输出协议版本", root: "gh 配置目录", code: "本次用户码", noCode: "正在等待 gh 输出设备码。不会读取剪贴板旧码。",
    reconcile: "正在停止本次进程并核对 gh 状态；原账号不会被退出。", changed: "本次尝试已取消，但 gh 状态已改变。请核对账号；没有自动退出任何账号。",
    diagnostic: "复制脱敏诊断", switchBack: "复制切回原账号的终端命令", terminal: "终端独立登录：gh auth login --hostname github.com --web。应用不能取消外部终端进程。",
    active: "活动", inactive: "非活动", savedAccounts: "移除环境覆盖后的保存账号", status: "认证状态", checked: "最近检查", unknown: "未知", error: "操作未完成，请重新检查。",
  },
  en: {
    hint: "Connect the local GitHub CLI. gh manages credentials independently of the vault lock.",
    risk: "If the system credential store is unavailable, gh may save credentials in a plaintext file. Successful login does not prove secure storage.",
    accept: "I understand and accept gh's storage risk", strict: "I require credentials to never be saved as plaintext (disable managed login)",
    strictHint: "This integration cannot guarantee that requirement and will not start login. An external terminal may have the same storage risk.",
    login: "Sign in / change account", cancel: "Cancel this attempt", refresh: "Check again", install: "Install or update gh", open: "Open GitHub device page",
    wait: "After browser authorization, wait for gh to save and verify the credential.", cancelHint: "Cancellation stops only this attempt, without logging out existing accounts. Changes already saved by gh are shown separately.",
    saved: "Account names come from saved gh configuration; credential authentication is shown below.", verifiedIdentity: "Account identity was verified with GitHub.",
    environment: "Environment credentials take priority. Adjust the environment used to launch the app, then restart it before signing in. Variables are not changed automatically.",
    supported: "Supported gh protocol versions", root: "gh configuration directory", code: "Current user code", noCode: "Waiting for this gh process's device code. The clipboard is not read.",
    reconcile: "Stopping this process and reconciling gh state. Existing accounts will not be logged out.", changed: "This attempt was cancelled, but gh state changed. Review the accounts; none was automatically logged out.",
    diagnostic: "Copy sanitized diagnostics", switchBack: "Copy terminal command to switch to the previous account", terminal: "Independent terminal login: gh auth login --hostname github.com --web. The app cannot cancel external terminal processes.",
    active: "Active", inactive: "Inactive", savedAccounts: "Saved accounts without environment override", status: "Authentication", checked: "Last checked", unknown: "Unknown", error: "The operation did not finish. Check again.",
  },
};

const stateLabels: Record<string, [string, string]> = {
  notInstalled: ["未安装", "Not installed"], unsupportedVersion: ["版本或输出协议不兼容", "Unsupported version or schema"], noCredential: ["没有凭据", "No credential"],
  verifying: ["正在验证", "Verifying"], verified: ["凭据认证有效", "Credential authenticated"], invalidCredential: ["凭据失效，需要重新登录", "Credential invalid; sign in again"],
  unknownNetwork: ["网络异常，暂时无法验证", "Network unavailable; verification unknown"], configError: ["配置或凭据库访问失败", "Configuration or credential store error"],
  identityConflict: ["身份冲突，请核对", "Identity conflict; review accounts"], unknown: ["暂时无法确定", "Unknown"],
  preflight: ["检查登录条件", "Checking login prerequisites"], starting: ["启动登录", "Starting login"], awaitingAuthorization: ["等待浏览器授权", "Waiting for browser authorization"],
  persisting: ["授权完成，等待保存", "Authorized; waiting for persistence"], cancelling: ["正在取消和核对", "Cancelling and reconciling"],
  succeeded: ["登录并验证完成", "Login verified"], failed: ["登录未完成", "Login did not complete"], expired: ["登录等待已过期，请重试", "Login wait expired; retry"],
  cancelled: ["已取消本次尝试", "Attempt cancelled"], externalStateChanged: ["gh 状态发生变化", "gh state changed"],
  environment: ["环境变量", "Environment"], keyring: ["系统凭据库", "System credential store"], plaintextFile: ["明文配置文件", "Plaintext configuration file"],
  permissionDenied: ["没有目标目录访问权限，请检查该目录的权限", "Access denied; check the target directory permissions"], readOnlyVolume: ["目标卷只读，请选择可写位置", "Target volume is read-only"],
  noSpace: ["目标磁盘空间不足", "Insufficient disk space"], credentialStore: ["系统凭据库不可用、锁定或拒绝访问", "Credential store unavailable, locked, or denied"],
  tls: ["TLS 或证书验证失败，请检查网络配置", "TLS or certificate verification failed"], proxy: ["代理连接失败，请检查代理配置", "Proxy connection failed"],
  timeout: ["网络请求超时，请稍后重新检查", "Network request timed out; check again"], dns: ["无法解析服务地址", "Could not resolve the service address"], network: ["网络连接失败", "Network connection failed"],
  accessRestricted: ["服务拒绝访问或限流，请检查权限、SSO及限制", "Access restricted or rate limited; check permissions and SSO"],
  environmentCredential: ["检测到环境凭据，托管登录已停止", "Environment credential detected; managed login stopped"],
  outputLimit: ["gh 输出超出安全限制，请升级后重试", "gh output exceeded the safety limit"], spawnFailed: ["无法启动并管理 gh 进程", "Could not start or own the gh process"],
  configRootUnavailable: ["无法确定 gh 配置目录", "Could not determine gh configuration directory"], verificationFailed: ["gh 已退出，但认证未验证成功", "gh exited but authentication was not verified"],
  configIO: ["无法创建或写入 gh 配置目录", "Could not create or write the gh configuration directory"], notDirectory: ["gh 配置路径不是目录", "gh configuration path is not a directory"],
  processWait: ["无法确认本次进程退出，请重新检查", "Could not confirm process exit; check again"], supervisorInterrupted: ["本次登录已中断，请重新检查", "This login was interrupted; check again"],
  cleanupPending: ["等待本次进程清理，暂不能重试", "Waiting for process cleanup; retry is disabled"], cleanupFailed: ["尚未确认本次进程清理完成，请等待后重新检查", "Process cleanup is not confirmed; wait and check again"], loginOutputChanged: ["gh 登录完成输出不兼容，请重新检查实际账号", "gh completion output is incompatible; check the actual account"],
  preflightUnknown: ["现有账号状态不明确，请先重新检查", "Existing account state is unknown; check again first"], schema: ["gh 输出格式不兼容，请检查版本", "Incompatible gh output schema"],
  environmentIdentityMismatch: ["环境凭据与检测到的账号来源不一致", "Credential source does not match the environment"], activeAccountAmbiguous: ["无法确定唯一活动账号", "Could not determine a single active account"],
  identityMismatch: ["保存账号与 GitHub 返回身份不同，请核对账号", "Saved account differs from the identity returned by GitHub"],
  codeExpired: ["本次授权已过期，请重新登录", "Authorization expired; start a new login"], authorizationDenied: ["本次授权被拒绝，可重新开始", "Authorization was denied; you can start again"],
};

export function GhCliSettings() {
  const { i18n } = useTranslation(); const english = !i18n.language.startsWith("zh"); const c = copy[english ? "en" : "zh"];
  const label = (v: string | null | undefined) => stateLabels[v ?? "unknown"]?.[english ? 1 : 0] ?? (v || c.unknown);
  const [status, setStatus] = useState<GhCliStatus | null>(null); const [attempt, setAttempt] = useState<GhLoginAttempt | null>(null);
  const activeRef = useRef<GhLoginAttempt | null>(null); const mounted = useRef(true); const revision = useRef(0);
  const [accepted, setAccepted] = useState(false); const [strict, setStrict] = useState(false); const [busy, setBusy] = useState(false); const [error, setError] = useState("");
  const apply = (next: GhLoginAttempt | null) => {
    if (!mounted.current || !next || !acceptGhAttempt(activeRef.current, next)) return;
    activeRef.current = next; setAttempt(next); if (next.currentStatus) setStatus(next.currentStatus);
  };
  const refresh = async () => {
    const ticket = ++revision.current; setError("");
    try { const result = await invoke<GhCliStatus>("gh_cli_status"); if (mounted.current && ticket === revision.current && (!activeRef.current || activeRef.current.terminal)) setStatus(result);
    } catch { if (mounted.current) setError(c.error); }
  };
  useEffect(() => {
    mounted.current = true; void refresh();
    const poll = () => invoke<GhLoginAttempt | null>("gh_cli_login_state", { attemptId: null }).then(apply).catch(() => { if (mounted.current) setError(c.error); });
    void poll(); const timer = window.setInterval(() => void poll(), 750);
    return () => { mounted.current = false; revision.current += 1; window.clearInterval(timer); };
    // Backend owns lifecycle; remount reattaches rather than creating another attempt.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const start = async () => {
    if (!accepted || strict) return; setBusy(true); setError(""); revision.current += 1;
    try { apply(await invoke<GhLoginAttempt>("gh_cli_login", { acceptStorageRisk: accepted, requireSecureStorage: strict })); }
    catch { setError(c.error); } finally { if (mounted.current) setBusy(false); }
  };
  const cancel = async () => {
    const owned = activeRef.current; if (!owned || owned.terminal) return; setBusy(true); setError(""); revision.current += 1;
    try { apply(await invoke<GhLoginAttempt>("gh_cli_cancel", { attemptId: owned.attemptId })); }
    catch { setError(c.error); } finally { if (mounted.current) setBusy(false); }
  };
  const active = !!attempt && !attempt.terminal;
  return <div className="stack" id="setting-gh-cli">
    <p className="muted">{c.hint}</p>
    {error && <div role="alert" className="callout warn">{error}</div>}
    <div className="kv"><span>{c.status}</span><span>{label(status?.verification)}{status?.login ? ` · ${status.login}` : ""}</span></div>
    {status && <><div className="muted">github.com · gh {status.version ?? c.unknown}</div>
      <div className="muted">{c.checked}：{new Date(status.checkedAt * 1000).toLocaleString()}</div>
      <div className="muted">{status.identityAssurance === "verifiedIdentity" ? c.verifiedIdentity : c.saved}</div>
      {status.configRoot && <div style={{ overflowWrap: "anywhere" }}>{c.root}：<code>{status.configRoot}</code></div>}
      {!status.compatible && <div className="callout warn">{c.supported}：{status.supportedVersions.join(" / ")}</div>}
      {status.errorClass && <div className="callout warn">{label(status.errorClass)}</div>}
      {status.environmentSource && <div className="callout warn">{status.environmentSource}：{c.environment}</div>}
      {status.accounts.map((a, i) => <div className="kv" key={`${a.login}-${i}`}><span>{a.login ?? c.unknown} · {a.active ? c.active : c.inactive}</span><span>{label(a.verification)} · {label(a.source)}</span></div>)}
      {status.savedAccounts.length > 0 && <div><div className="muted">{c.savedAccounts}</div>{status.savedAccounts.map((a, i) => <div key={`${a.login}-${i}`}>{a.login ?? c.unknown} · {a.active ? c.active : c.inactive} · {label(a.verification)}</div>)}</div>}
    </>}
    <div className="callout warn">{c.risk}</div>
    <label className="row"><input type="checkbox" checked={accepted} onChange={e => setAccepted(e.target.checked)} disabled={active} />{c.accept}</label>
    <label className="row"><input type="checkbox" checked={strict} onChange={e => setStrict(e.target.checked)} disabled={active} />{c.strict}</label>
    {strict && <div className="callout info">{c.strictHint}</div>}
    {attempt && <div className="stack" aria-live="polite"><strong>{label(attempt.phase)}</strong>
      {attempt.errorClass && <span>{label(attempt.errorClass)}</span>}
      {attempt.phase === "cancelling" && <span>{c.reconcile}</span>}
      {attempt.phase === "externalStateChanged" && <span>{c.changed}</span>}
      {attempt.phase === "externalStateChanged" && attempt.before?.login && !attempt.before.environmentSource && <button type="button" className="btn ghost sm" onClick={() => void writeClipboard(`gh auth switch --hostname github.com --user ${attempt.before!.login}`)}>{c.switchBack} · {attempt.before.login}</button>}
      {attempt.userCode && active && <div className="callout info"><div>{c.code}</div><div className="mono" style={{ fontSize: 28, letterSpacing: "0.1em" }}>{attempt.userCode}</div>
        <button className="btn ghost sm" type="button" onClick={() => void api.openUrl("https://github.com/login/device")}>{c.open}</button><p>{c.wait}</p></div>}
      {active && !attempt.userCode && ["starting", "preflight"].includes(attempt.phase) && <span>{c.noCode}</span>}
    </div>}
    <div className="row" style={{ flexWrap: "wrap", gap: 8 }}>
      <button type="button" className="btn primary sm" disabled={busy || active || !accepted || strict || !status?.compatible || !!status.environmentSource} onClick={() => void start()}>{c.login}</button>
      {active && <button type="button" className="btn ghost sm" disabled={busy || attempt.phase === "cancelling"} onClick={() => void cancel()}>{c.cancel}</button>}
      <button type="button" className="btn ghost sm" disabled={active} onClick={() => void refresh()}>{c.refresh}</button>
      <button type="button" className="btn ghost sm" onClick={() => void api.openUrl("https://cli.github.com/")}>{c.install}</button>
      {attempt && <button type="button" className="btn ghost sm" onClick={() => void writeClipboard(ghDiagnostic(attempt))}>{c.diagnostic}</button>}
    </div>
    <p className="muted">{c.cancelHint}</p><p className="muted">{c.terminal}</p>
  </div>;
}
