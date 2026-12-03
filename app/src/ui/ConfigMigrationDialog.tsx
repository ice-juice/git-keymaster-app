import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { useTranslation } from "react-i18next";
import { errMessage, api, type BackupSummary } from "../lib/ipc";
import { useApp } from "../store";
import { RecoverySessionGuard, subscribeRecoveryInvalidation } from "../shared/recoverySession";

type Workspace = { path: string; workspaceId: string | null };
type Candidate = { id: string; path: string; source: string; revision: string | null; state: string; problem: string | null; workspacePath: string | null; workspaceId: string | null; modifiedAt: number | null; bytes: number };
type Transaction = { id: string; phase: string; createdAt: number; canRollback: boolean };
type Inventory = { state: string; blocking: boolean; targetPath: string | null; problem: string | null; candidates: Candidate[]; transactions: Transaction[]; workspaces: Workspace[] };
type Preview = { sourceId: string; sourceRevision: string; targetRevision: string | null; fields: { field: string; current: string; source: string; sensitive: boolean }[]; sourceWorkspace: Workspace | null; currentWorkspace: Workspace | null };

const fieldNames: Record<string, [string, string]> = {
  workspacePath: ["工作空间", "Workspace"], autoLockMinutes: ["自动锁定分钟数", "Auto-lock minutes"], lockOnSleep: ["休眠/锁屏锁定", "Lock on sleep"], allowScreenshots: ["允许截图", "Allow screenshots"], networkProxy: ["网络代理", "Network proxy"], updateSource: ["更新来源", "Update source"], cloudSync: ["云同步配置", "Cloud sync"], autoSyncMinutes: ["同步间隔", "Sync interval"], autoCheckUpdate: ["自动检查更新", "Check updates"], launchAtLogin: ["开机启动", "Launch at login"], closeAction: ["关闭窗口动作", "Close action"], uiLocale: ["界面语言", "Language"], clipboardClearSeconds: ["剪贴板清除秒数", "Clipboard expiry"], revealGraceMinutes: ["查看机密免验证分钟数", "Reveal grace minutes"],
};
const ownedPauseCommands = new Set([
  "configuration_migration_apply", "configuration_migration_resume", "configuration_migration_rollback",
  "configuration_relocate_workspace", "configuration_copy_workspace", "configuration_restore_backup",
]);

/** Mount outside OnboardingBoundary: unreadable configuration must never reveal the create-vault flow. */
export function ConfigMigrationDialog({ onResolved }: { onResolved: () => void | Promise<void> }) {
  const { i18n } = useTranslation();
  const en = i18n.language.startsWith("en");
  const tr = useCallback((zh: string, english: string) => en ? english : zh, [en]);
  const gate = useApp(s => s.securityGate);
  const operationEpoch = useRef(0);
  const sessionGuard = useRef(new RecoverySessionGuard());
  const [inventory, setInventory] = useState<Inventory | null>(null);
  const [opened, setOpened] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [source, setSource] = useState("");
  const [preview, setPreview] = useState<Preview | null>(null);
  const [choices, setChoices] = useState<Record<string, string>>({});
  const [workspacePath, setWorkspacePath] = useState("");
  const [credential, setCredential] = useState("");
  const [recovery, setRecovery] = useState(false);
  const [riskId, setRiskId] = useState<string | null>(null);
  const [riskText, setRiskText] = useState<string | null>(null);
  const [riskAccepted, setRiskAccepted] = useState(false);
  const [destination, setDestination] = useState("");
  const [destinationRiskId, setDestinationRiskId] = useState<string | null>(null);
  const [destinationWarning, setDestinationWarning] = useState<string | null>(null);
  const [destinationAcknowledged, setDestinationAcknowledged] = useState<string | null>(null);
  const [backupPath, setBackupPath] = useState("");
  const [backupPassword, setBackupPassword] = useState("");
  const [backupSummary, setBackupSummary] = useState<BackupSummary | null>(null);
  const [newPassword, setNewPassword] = useState("");
  const [newPasswordAgain, setNewPasswordAgain] = useState("");
  const [restored, setRestored] = useState<{ path: string; workspaceId: string; recoveryKey: string; summary: BackupSummary } | null>(null);
  const [recoveryConfirmation, setRecoveryConfirmation] = useState("");
  const clearSecrets = useCallback(() => {
    setCredential(""); setBackupPassword(""); setNewPassword(""); setNewPasswordAgain(""); setRestored(null); setRecoveryConfirmation(""); setBackupSummary(null);
  }, []);
  useEffect(() => {
    const guard = sessionGuard.current;
    guard.mount();
    const revoke = () => {
      guard.invalidate(); operationEpoch.current += 1;
      clearSecrets(); setBusy(false);
    };
    const unsubscribe = subscribeRecoveryInvalidation(revoke);
    const unsubscribeStore = useApp.subscribe((next, previous) => {
      if (guard.observe(previous.status, next.status, next.statusError && !previous.statusError)) revoke();
    });
    let disposed = false;
    const unlisteners: (() => void)[] = [];
    // App may be hidden behind onboarding; listen here rather than relying on route lifetime.
    for (const event of ["vault-auto-locked", "vault-session-invalidated"]) {
      void listen(event, revoke).then(stop => { if (disposed) stop(); else unlisteners.push(stop); }).catch(() => { /* Browser fixtures lack native events. Status/manual boundaries still apply. */ });
    }
    return () => {
      disposed = true; unlisteners.forEach(stop => stop()); unsubscribe(); unsubscribeStore();
      operationEpoch.current += 1; guard.dispose();
    };
  }, [clearSecrets]);
  useEffect(() => {
    operationEpoch.current += 1;
    // External system-lock events must immediately revoke local secret UI state.
    // oxlint-disable-next-line react/set-state-in-effect
    clearSecrets(); setBusy(false);
  }, [gate.generation, gate.covered, clearSecrets]);
  const guarded = useCallback(async <T,>(action: () => Promise<T>): Promise<T> => {
    const epoch = operationEpoch.current;
    const sessionRevision = sessionGuard.current.capture();
    const before = useApp.getState().securityGate;
    if (before.covered) throw new Error(tr("系统锁定中，请稍后重新操作", "System locked; try again after resuming"));
    const result = await action();
    const after = useApp.getState().securityGate;
    if (epoch !== operationEpoch.current || !sessionGuard.current.isCurrent(sessionRevision) || after.covered || before.generation !== after.generation) throw new Error(tr("安全状态已变化，旧操作结果已丢弃；已完成的副本仍在目的目录，可用你设置的密码重新定位", "Security state changed; stale results were discarded. Completed copies remain at the destination and can be located with your password."));
    return result;
  }, [tr]);
  const invokeSafe = useCallback(async <T,>(command: string, args?: Record<string, unknown>) => {
    const endOwnedPause = ownedPauseCommands.has(command) ? sessionGuard.current.beginOwnedPause(!!useApp.getState().status?.unlocked) : undefined;
    let succeeded = false;
    try { const result = await guarded(() => invoke<T>(command, args)); succeeded = true; return result; } finally { endOwnedPause?.(succeeded); }
  }, [guarded]);
  function dismiss() { operationEpoch.current += 1; clearSecrets(); setOpened(false); }
  const refresh = useCallback(async (extraPath?: string) => {
    const result = await invokeSafe<Inventory>("configuration_migration_inventory", { extraPath });
    setInventory(result);
    return result;
  }, [invokeSafe]);
  useEffect(() => {
    // Synchronize this recovery boundary with the native configuration inventory.
    const revision = sessionGuard.current.capture();
    // oxlint-disable-next-line react/set-state-in-effect
    void refresh().catch(e => { if (sessionGuard.current.isCurrent(revision)) { setError(errMessage(e)); setOpened(true); } });
    const show = () => { setOpened(true); void refresh().catch(e => { if (sessionGuard.current.isMounted()) setError(errMessage(e)); }); };
    window.addEventListener("open-configuration-recovery", show);
    return () => window.removeEventListener("open-configuration-recovery", show);
  }, [refresh]);

  async function perform(action: () => Promise<void>) {
    if (useApp.getState().securityGate.covered) return;
    const epoch = ++operationEpoch.current;
    setBusy(true); setError("");
    try { await action(); } catch (e) {
      if (!sessionGuard.current.isMounted()) return;
      if (epoch === operationEpoch.current) setError(errMessage(e));
      else setError(tr("安全状态已变化，旧操作结果已丢弃；已完成的副本仍在目的目录，可重新定位", "Security state changed; stale results were discarded. Completed copies remain at the destination."));
    } finally { if (sessionGuard.current.isMounted() && epoch === operationEpoch.current) setBusy(false); }
  }
  async function inspectSource(path: string) {
    setSource(path);
    const next = await invokeSafe<Preview>("configuration_migration_preview", { sourcePath: path });
    setPreview(next);
    // Preserve a draft on refresh. New conflicts always require an explicit decision.
    setChoices(old => Object.fromEntries(next.fields.map(f => [f.field, preview?.sourceId === next.sourceId ? old[f.field] || "" : ""])));
  }
  async function pickSource() {
    const selected = await open({ directory: true, multiple: false, title: tr("选择旧配置目录", "Select old configuration") });
    if (typeof selected === "string") { await refresh(selected); await inspectSource(selected); }
  }
  async function setExistingPath(path: string) {
    setWorkspacePath(path); setRiskAccepted(false); setRiskId(null); setRiskText(null);
    const check = await guarded(() => api.checkWorkspacePath(path));
    setRiskId(check.riskId ?? null); setRiskText(check.warning);
    if (check.error) throw new Error(check.error);
  }
  async function pickWorkspace() {
    const selected = await open({ directory: true, multiple: false, title: tr("选择已有保险库目录", "Select existing vault folder") });
    if (typeof selected === "string") await setExistingPath(selected);
  }
  function changeDestination(path: string) { setDestination(path); setDestinationRiskId(null); setDestinationWarning(null); setDestinationAcknowledged(null); }
  async function validateDestination() {
    const check = await guarded(() => api.checkWorkspacePath(destination));
    setDestinationRiskId(check.riskId ?? null); setDestinationWarning(check.warning);
    if (check.error) throw new Error(check.error);
    if (check.riskId && destinationAcknowledged !== check.riskId) throw new Error(tr("请确认当前云盘目的目录的风险，或选择本地持久目录", "Acknowledge the risk of this cloud destination, or choose a local folder"));
    return check.riskId;
  }
  async function pickBackup() {
    const selected = await open({ directory: false, multiple: false, filters: [{ name: "Git Keymaster backup", extensions: ["gambackup"] }] });
    if (typeof selected === "string") { setBackupPath(selected); setBackupSummary(null); setBackupPassword(""); setRestored(null); }
  }
  async function finish(next: Inventory) {
    setInventory(next); setPreview(null); setCredential(""); setRestored(null); setRecoveryConfirmation(""); setBackupPassword(""); setNewPassword(""); setNewPasswordAgain("");
    if (!next.blocking) { setOpened(false); await onResolved(); }
  }
  if (gate.covered || (!opened && !inventory?.blocking)) return null;
  return <div role="dialog" aria-modal="true" aria-labelledby="config-recovery-title" style={{ position: "fixed", inset: 0, zIndex: 10000, background: "var(--bg)", overflowY: "auto", padding: 24 }}>
    <div className="card stack" style={{ maxWidth: 940, margin: "0 auto", padding: 24, gap: 16 }}>
      <h2 id="config-recovery-title">{tr("找回配置与工作空间", "Recover configuration and workspace")}</h2>
      <p>{tr("原目录和保险库会保留。找不到旧配置不代表保险库丢失：可以重新选择原保险库，用密码或恢复密钥确认后恢复引用。", "Original directories and vaults are kept. Missing configuration does not mean a missing vault: select the original vault and verify it with its password or recovery key.")}</p>
      {inventory?.problem && <div className="callout warn">{inventory.problem}</div>}
      {error && <div className="callout danger" role="alert">{error}</div>}
      <div className="row" style={{ flexWrap: "wrap" }}>
        <button className="btn" disabled={busy} onClick={() => void perform(async () => { await refresh(); })}>{tr("重新检查", "Check again")}</button>
        <button className="btn" disabled={busy} onClick={() => void perform(pickSource)}>{tr("选择旧配置目录", "Choose old configuration")}</button>
        <button className="btn" disabled={busy} onClick={() => void perform(pickWorkspace)}>{tr("重新定位已有保险库", "Locate existing vault")}</button>
        <button className="btn" disabled={busy} onClick={() => void perform(pickBackup)}>{tr("从加密备份文件恢复", "Restore encrypted backup file")}</button>
        {!inventory?.blocking && <button className="btn" disabled={busy} onClick={dismiss}>{tr("关闭", "Close")}</button>}
      </div>
      {inventory?.candidates.map(c => <div key={c.id} className="field" style={{ overflowWrap: "anywhere" }}>
        <strong>{c.source === "current" ? tr("当前配置", "Current configuration") : tr("旧配置", "Previous configuration")}</strong>
        <div>{c.path}</div>
        <div className="muted">{c.workspacePath ?? tr("尚未指定工作空间", "No workspace selected")} · {c.workspaceId ?? tr("库身份尚未验证", "Vault identity unverified")}</div>
        {c.modifiedAt && <small>{new Date(c.modifiedAt * 1000).toLocaleString()} · {c.bytes} bytes</small>}
        {c.problem && <div className="callout warn">{c.problem}</div>}
        {c.source !== "current" && c.state === "readable" && <button className="btn" disabled={busy} onClick={() => void perform(() => inspectSource(c.path))}>{tr("比较并选择", "Compare and choose")}</button>}
      </div>)}
      {preview && <section className="stack" style={{ gap: 10 }}>
        <h3>{tr("选择要保留的配置", "Choose configuration values")}</h3>
        <p>{tr("修改时间只作参考。两个工作空间引用都会保留，当前启用项由你选择；敏感字段只显示是否已设置。", "Timestamps are context only. Both workspace references are retained; choose the active one. Sensitive values are hidden.")}</p>
        {preview.fields.map(field => <div className="field" key={field.field}>
          <label htmlFor={`migration-${field.field}`}>{fieldNames[field.field]?.[en ? 1 : 0] ?? field.field}</label>
          <select id={`migration-${field.field}`} className="input" disabled={busy} value={choices[field.field] ?? ""} onChange={e => setChoices(p => ({ ...p, [field.field]: e.target.value }))}>
            <option value="">{tr("请选择", "Choose a value")}</option>
            <option value="current">{tr("保留当前", "Keep current")}: {field.current}</option>
            <option value="source">{tr("采用旧配置", "Use previous")}: {field.source}</option>
          </select>
        </div>)}
        {!preview.fields.length && <p>{tr("没有字段冲突。将复制旧配置，原件保留；已存在的相同配置不会被清除。", "No field conflicts. Previous configuration will be copied with originals retained.")}</p>}
        <div className="row" style={{ flexWrap: "wrap" }}>
          <button className="btn" disabled={busy} onClick={() => setChoices(Object.fromEntries(preview.fields.map(f => [f.field, "current"])))}>{tr("全部保留当前", "Keep all current")}</button>
          <button className="btn" disabled={busy} onClick={() => setChoices(Object.fromEntries(preview.fields.map(f => [f.field, "source"])))}>{tr("全部采用旧值", "Use all previous")}</button>
          <button className="btn primary" disabled={busy || preview.fields.some(f => !choices[f.field])} onClick={() => void perform(async () => {
            const next = await invokeSafe<Inventory>("configuration_migration_apply", { request: { sourcePath: source, sourceRevision: preview.sourceRevision, targetRevision: preview.targetRevision, choices } }); await finish(next);
          })}>{tr("备份并应用选择", "Back up and apply")}</button>
        </div>
      </section>}
      {!!inventory?.workspaces.length && <section className="stack"><h3>{tr("保留的工作空间", "Retained workspaces")}</h3>{inventory.workspaces.map(ws => <button key={ws.path} className="btn" style={{ overflowWrap: "anywhere", textAlign: "start" }} disabled={busy} onClick={() => void perform(() => setExistingPath(ws.path))}>{ws.path}</button>)}</section>}
      {workspacePath && <section className="stack" style={{ gap: 10 }}>
        <h3>{tr("验证并恢复工作空间引用", "Verify and restore workspace reference")}</h3><div style={{ overflowWrap: "anywhere" }}>{workspacePath}</div>
        <label className="row"><input type="checkbox" checked={recovery} onChange={e => { setRecovery(e.target.checked); setCredential(""); }} />{tr("使用恢复密钥", "Use recovery key")}</label>
        <input className="input" type="password" autoComplete="off" value={credential} onChange={e => setCredential(e.target.value)} aria-label={recovery ? tr("恢复密钥", "Recovery key") : tr("原访问密码", "Original password")} placeholder={recovery ? tr("恢复密钥", "Recovery key") : tr("原访问密码", "Original password")} />
        {riskText && <div className="callout warn">{riskText}</div>}
        {riskId && <label><input type="checkbox" checked={riskAccepted} onChange={e => setRiskAccepted(e.target.checked)} /> {tr("我了解此云盘目录的风险，继续使用", "I understand the risk and want to use this cloud folder")}</label>}
        <button className="btn primary" disabled={busy || !credential || (!!riskId && !riskAccepted)} onClick={() => void perform(async () => { await finish(await invokeSafe<Inventory>("configuration_relocate_workspace", { path: workspacePath, credential, useRecoveryKey: recovery, riskAcknowledgement: riskAccepted ? riskId : null })); })}>{tr("验证并恢复引用", "Verify and restore reference")}</button>
        <p>{tr("临时目录中的保险库应先复制到持久位置。下方选择新目的目录后执行复制；原目录保留。", "Copy a temporary vault to a persistent location. Choose a new destination below; originals are retained.")}</p>
      </section>}
      {(workspacePath || backupPath) && <section className="stack" style={{ gap: 10 }}>
        <label htmlFor="config-recovery-destination">{tr("新目的目录", "New destination folder")}</label>
        <div className="row"><input id="config-recovery-destination" className="input" value={destination} onChange={e => changeDestination(e.target.value)} placeholder={tr("新的完整目录路径", "New full folder path")} /><button className="btn" disabled={busy} onClick={() => void perform(async () => { const p = await open({ directory: true, multiple: false }); if (typeof p === "string") changeDestination(p.replace(/[\\/]$/, "") + "/recovered-keymaster"); })}>{tr("选择位置", "Choose location")}</button><button className="btn" disabled={busy || !destination} onClick={() => void perform(async () => { await validateDestination(); })}>{tr("检查目录", "Check folder")}</button></div>
        {destinationWarning && <div className="callout warn">{destinationWarning}</div>}
        {destinationRiskId && <label><input type="checkbox" checked={destinationAcknowledged === destinationRiskId} onChange={e => setDestinationAcknowledged(e.target.checked ? destinationRiskId : null)} /> {tr("我了解此云盘目的目录的风险，继续", "I understand the risk of this cloud destination")}</label>}
        {workspacePath && <button className="btn" disabled={busy || !credential || !destination} onClick={() => void perform(async () => { const risk = await validateDestination(); await invokeSafe("configuration_copy_workspace", { sourcePath: workspacePath, destinationPath: destination, credential, useRecoveryKey: recovery, riskAcknowledgement: risk }); await setExistingPath(destination); setCredential(""); })}>{tr("验证并复制保险库，保留原件", "Verify and copy vault, keep original")}</button>}
      </section>}
      {backupPath && !restored && <section className="stack" style={{ gap: 10 }}>
        <h3>{tr("恢复加密备份", "Restore encrypted backup")}</h3><div style={{ overflowWrap: "anywhere" }}>{backupPath}</div>
        <input className="input" type="password" autoComplete="off" value={backupPassword} onChange={e => { setBackupPassword(e.target.value); setBackupSummary(null); }} placeholder={tr("备份文件密码", "Backup file password")} aria-label={tr("备份文件密码", "Backup file password")} />
        <button className="btn" disabled={busy || !backupPassword} onClick={() => void perform(async () => setBackupSummary(await guarded(() => api.inspectVaultBackup(backupPath, backupPassword))))}>{tr("验证备份并查看摘要", "Verify backup and preview")}</button>
        {backupSummary && <div className="callout info">{tr("备份验证成功", "Backup verified")}: {backupSummary.identityCount} {tr("身份", "identities")}, {backupSummary.keyCount} {tr("密钥", "keys")}, {backupSummary.accountCount} {tr("账号", "accounts")}, {backupSummary.totpCount} 2FA</div>}
        <input className="input" type="password" autoComplete="new-password" value={newPassword} onChange={e => setNewPassword(e.target.value)} placeholder={tr("恢复后的新访问密码", "New vault password")} aria-label={tr("恢复后的新访问密码", "New vault password")} />
        <input className="input" type="password" autoComplete="new-password" value={newPasswordAgain} onChange={e => setNewPasswordAgain(e.target.value)} placeholder={tr("再次输入新访问密码", "Repeat new vault password")} aria-label={tr("再次输入新访问密码", "Repeat new vault password")} />
        <button className="btn primary" disabled={busy || !backupSummary || !destination || newPassword.length < 8 || newPassword !== newPasswordAgain} onClick={() => void perform(async () => { const risk = await validateDestination(); setRestored(await invokeSafe("configuration_restore_backup", { backupPath, destinationPath: destination, backupPassword, newPassword, riskAcknowledgement: risk })); setBackupPassword(""); setNewPassword(""); setNewPasswordAgain(""); })}>{tr("恢复到新目录，保留原备份", "Restore into new folder, keep backup")}</button>
      </section>}
      {restored && <section className="stack" style={{ gap: 10 }}>
        <h3>{tr("保存新的恢复密钥", "Save the new recovery key")}</h3>
        <p>{tr("备份已经恢复到新目录，当前工作空间尚未切换。请离线保存这份新恢复密钥，再重新输入确认。原备份密码仍只用于原备份文件。", "Backup restored to a new folder; the active workspace has not changed. Save this new recovery key offline, then re-enter it. The original backup password still applies only to the backup file.")}</p>
        <code style={{ overflowWrap: "anywhere" }}>{restored.recoveryKey}</code>
        <input className="input" type="password" autoComplete="off" value={recoveryConfirmation} onChange={e => setRecoveryConfirmation(e.target.value)} placeholder={tr("重新输入新恢复密钥", "Re-enter the new recovery key")} aria-label={tr("重新输入新恢复密钥", "Re-enter the new recovery key")} />
        <button className="btn primary" disabled={busy || recoveryConfirmation.replace(/[\s-]/g, "").toUpperCase() !== restored.recoveryKey.replace(/[\s-]/g, "").toUpperCase()} onClick={() => void perform(async () => { const check = await guarded(() => api.checkWorkspacePath(restored.path)); await finish(await invokeSafe<Inventory>("configuration_relocate_workspace", { path: restored.path, credential: recoveryConfirmation, useRecoveryKey: true, riskAcknowledgement: check.riskId === destinationAcknowledged ? check.riskId : null })); })}>{tr("验证新恢复密钥并使用此库", "Verify recovery key and use this vault")}</button>
      </section>}
      {!!inventory?.transactions.length && <section className="stack" style={{ gap: 8 }}><h3>{tr("迁移记录与恢复", "Migration history and recovery")}</h3>{inventory.transactions.map(tx => <div key={tx.id} className="row" style={{ flexWrap: "wrap" }}><span>{new Date(tx.createdAt * 1000).toLocaleString()} · {tx.phase}</span>{tx.phase === "prepared" && <button className="btn" disabled={busy} onClick={() => void perform(async () => finish(await invokeSafe<Inventory>("configuration_migration_resume", { transactionId: tx.id }))) }>{tr("继续中断迁移", "Resume interrupted migration")}</button>}{(tx.canRollback || tx.phase === "prepared") && <button className="btn" disabled={busy} onClick={() => void perform(async () => finish(await invokeSafe<Inventory>("configuration_migration_rollback", { transactionId: tx.id }))) }>{tr("撤销本次配置迁移", "Undo this configuration migration")}</button>}</div>)}</section>}
      <p className="muted">{tr("系统钥匙串不会被复制。工作空间验证后需要重新登记生物识别；自动同步保持关闭，确认云端来源后再启用。", "System Keychain items are not copied. Re-enroll biometrics after workspace verification; automatic sync remains off until its source is confirmed.")}</p>
    </div>
  </div>;
}
