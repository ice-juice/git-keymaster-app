import { useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Check, CircleAlert, Cloud, ExternalLink, LoaderCircle, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { api, errMessage } from "../lib/ipc";
import { cloudflareApi, type CloudflareSetupResult, type CloudflareSetupStatus, type CloudflareSetupTarget } from "../lib/cloudflare";
import { canApplyCloudflareResult, cloudflareActivationUrl, cloudflareStage, validR2BucketName, type CloudflareSession } from "../shared/cloudflareUi";
import { useOverlayBack } from "../shared/mobileBack";
import { isMobilePlatform } from "../platform/resolve";
import { useApp } from "../store";
import { FieldLabel, InfoTip } from "./common";
import "./CloudflareSetup.css";

export interface CloudflareSetupProps {
  open: boolean;
  target: CloudflareSetupTarget;
  onClose: () => void;
  onComplete: (result: CloudflareSetupResult) => void | Promise<void>;
  initialBucketName?: string;
  prefix?: string;
  reuseSync?: boolean;
}

function sessionNow(): CloudflareSession {
  const { status, securityGate, writesLocked } = useApp.getState();
  return {
    workspaceId: status?.workspaceId ?? null,
    workspacePath: status?.workspacePath ?? null,
    generation: securityGate.generation,
    unlocked: !!status?.unlocked && !securityGate.covered && !writesLocked,
  };
}

function suggestedBucket(target: CloudflareSetupTarget) {
  return `gkm-${target}-${new Date().toISOString().slice(0, 10).replaceAll("-", "")}-${crypto.randomUUID().slice(0, 6)}`;
}

export function CloudflareSetup({ open, target, onClose, onComplete, initialBucketName, prefix, reuseSync = false }: CloudflareSetupProps) {
  const { t } = useTranslation();
  const tr = (key: string) => t(`cloudflare.${key}`);
  const id = useId();
  const sessionKey = useApp(s => `${s.status?.workspaceId ?? ""}|${s.status?.workspacePath ?? ""}|${s.status?.unlocked ?? false}|${s.securityGate.generation}|${s.securityGate.covered}|${s.writesLocked}`);
  const [bucketName, setBucketName] = useState(() => initialBucketName || suggestedBucket(target));
  const [accountId, setAccountId] = useState("");
  const [snapshot, setSnapshot] = useState<CloudflareSetupStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [discovered, setDiscovered] = useState(false);
  const [error, setError] = useState("");
  const [readError, setReadError] = useState("");
  const [foreignTarget, setForeignTarget] = useState<CloudflareSetupTarget | null>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  const callbacks = useRef({ onClose, onComplete });
  callbacks.current = { onClose, onComplete };
  const origin = useRef<CloudflareSession | null>(null);
  const lifecycle = useRef(0);
  const operationEpoch = useRef(0);
  const taskIdRef = useRef<string | null>(null);
  const ignoreLastTask = useRef<string | null>(null);
  const autoApplyTask = useRef<string | null>(null);
  const deliveredTask = useRef<string | null>(null);
  const applyingTask = useRef<string | null>(null);
  const busyRef = useRef(false);
  const refreshRef = useRef<() => Promise<void>>(async () => {});
  const applyRef = useRef<(task: CloudflareSetupStatus) => Promise<void>>(async () => {});
  const mobile = isMobilePlatform();

  function current(life: number): boolean {
    return lifecycle.current === life && !!origin.current && canApplyCloudflareResult(origin.current, sessionNow(), 0, 0);
  }

  function close() {
    operationEpoch.current++;
    autoApplyTask.current = null;
    callbacks.current.onClose();
  }
  useOverlayBack(open, close);

  // A closed dialog only stops observation. The backend retains its resumable task.
  useEffect(() => {
    if (!open) return;
    const life = ++lifecycle.current;
    const source = sessionNow();
    origin.current = source;
    taskIdRef.current = null;
    ignoreLastTask.current = null;
    autoApplyTask.current = null;
    deliveredTask.current = null;
    applyingTask.current = null;
    busyRef.current = false;
    setBusy(false);
    setSnapshot(null);
    setError("");
    setReadError("");
    setForeignTarget(null);
    setDiscovered(false);
    setBucketName(initialBucketName || suggestedBucket(target));
    setAccountId("");
    if (!source.unlocked || !source.workspaceId) {
      callbacks.current.onClose();
      return;
    }
    if (mobile) { setDiscovered(true); return; }
    let stopped = false;
    const taskLifecycle = lifecycle;
    const taskOperationEpoch = operationEpoch;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const read = async () => {
      if (stopped || busyRef.current || !current(life)) return;
      const epoch = operationEpoch.current;
      try {
        const next = await cloudflareApi.status(taskIdRef.current ?? undefined);
        if (stopped || !current(life) || epoch !== operationEpoch.current) return;
        setDiscovered(true);
        setReadError("");
        if (!next) {
          setForeignTarget(null);
          if (taskIdRef.current) setReadError(tr("loadFailed"));
          return;
        }
        if (next.taskId === ignoreLastTask.current) return;
        if (next.target !== target) {
          const blocks = next.phase !== "cancelled" && (next.running || next.canResume || next.phase === "awaiting_r2_activation" || next.phase === "selecting_account");
          setForeignTarget(blocks ? next.target : null);
          return;
        }
        setForeignTarget(null);
        if (taskIdRef.current && next.taskId !== taskIdRef.current) return;
        taskIdRef.current = next.taskId;
        setSnapshot(next);
        setAccountId(selected => selected || next.accountId || "");
      } catch (e) {
        if (!stopped && current(life) && epoch === operationEpoch.current) setReadError(errMessage(e));
      }
    };
    refreshRef.current = read;
    const poll = async () => {
      await read();
      if (!stopped && current(life)) timer = setTimeout(() => void poll(), 1800);
    };
    void poll();
    return () => {
      stopped = true;
      taskLifecycle.current++;
      taskOperationEpoch.current++;
      autoApplyTask.current = null;
      if (timer) clearTimeout(timer);
    };
    // Bucket props are a launch-time suggestion, never permission to overwrite an open form.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, target]);

  useEffect(() => {
    if (!open || !origin.current) return;
    if (!canApplyCloudflareResult(origin.current, sessionNow(), 0, 0)) {
      lifecycle.current++;
      operationEpoch.current++;
      autoApplyTask.current = null;
      setSnapshot(null);
      setError("");
      callbacks.current.onClose();
    }
  }, [open, sessionKey]);

  useEffect(() => {
    if (!open) return;
    const returnFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const frame = requestAnimationFrame(() => {
      const panel = dialogRef.current;
      (panel?.querySelector<HTMLElement>("input:not([disabled]), select:not([disabled])") || panel?.querySelector<HTMLElement>("button:not([disabled])"))?.focus();
    });
    const keydown = (event: KeyboardEvent) => {
      if (event.key === "Escape") { event.preventDefault(); close(); return; }
      if (event.key !== "Tab") return;
      const nodes = [...(dialogRef.current?.querySelectorAll<HTMLElement>("button:not([disabled]), input:not([disabled]), select:not([disabled]), summary, a[href]") ?? [])].filter(node => node.getClientRects().length > 0);
      if (!nodes.length) return;
      const first = nodes[0], last = nodes[nodes.length - 1];
      if (event.shiftKey && (document.activeElement === first || !dialogRef.current?.contains(document.activeElement))) { event.preventDefault(); last.focus(); }
      else if (!event.shiftKey && (document.activeElement === last || !dialogRef.current?.contains(document.activeElement))) { event.preventDefault(); first.focus(); }
    };
    document.addEventListener("keydown", keydown, true);
    return () => {
      cancelAnimationFrame(frame);
      document.removeEventListener("keydown", keydown, true);
      if (returnFocus?.isConnected) returnFocus.focus();
    };
  }, [open]);

  async function perform(action: () => Promise<CloudflareSetupStatus>, applyWhenReady: boolean) {
    if (busyRef.current) return;
    const life = lifecycle.current;
    if (!current(life)) return;
    operationEpoch.current++;
    busyRef.current = true;
    setBusy(true);
    setError("");
    setReadError("");
    try {
      const next = await action();
      if (!current(life)) return;
      if (next.target !== target) throw new Error(tr("sessionChanged"));
      taskIdRef.current = next.taskId;
      ignoreLastTask.current = null;
      autoApplyTask.current = applyWhenReady ? next.taskId : null;
      setSnapshot(next);
      setAccountId(next.accountId || "");
    } catch (e) {
      if (current(life)) setError(errMessage(e));
    } finally {
      if (current(life)) { busyRef.current = false; setBusy(false); }
    }
  }

  async function applyResult(task: CloudflareSetupStatus) {
    if (busyRef.current || applyingTask.current || deliveredTask.current === task.taskId) return;
    const life = lifecycle.current;
    if (!current(life)) return;
    applyingTask.current = task.taskId;
    busyRef.current = true;
    setBusy(true);
    setError("");
    operationEpoch.current++;
    try {
      const result = await cloudflareApi.result(task.taskId);
      if (!current(life)) return;
      if (result.taskId !== task.taskId || result.target !== target) throw new Error(tr("sessionChanged"));
      await callbacks.current.onComplete(result);
      if (!current(life)) return;
      deliveredTask.current = task.taskId;
      autoApplyTask.current = null;
      callbacks.current.onClose();
    } catch (e) {
      if (current(life)) { autoApplyTask.current = null; setError(errMessage(e)); }
    } finally {
      if (current(life)) { applyingTask.current = null; busyRef.current = false; setBusy(false); }
    }
  }
  applyRef.current = applyResult;

  useEffect(() => {
    if (open && snapshot?.phase === "ready" && autoApplyTask.current === snapshot.taskId && !busy) void applyRef.current(snapshot);
  }, [open, snapshot, busy]);

  function start() {
    if (!reuseSync && !validR2BucketName(bucketName)) { setError(tr("bucketInvalid")); return; }
    void perform(() => cloudflareApi.start({ target, storageMode: reuseSync ? "reuseSync" : "new", bucketName: reuseSync ? initialBucketName || "" : bucketName, prefix: prefix ?? (target === "sync" ? "gam-sync/" : "") }), true);
  }

  function fresh() {
    ignoreLastTask.current = snapshot?.taskId ?? null;
    taskIdRef.current = null;
    autoApplyTask.current = null;
    setBucketName(initialBucketName || suggestedBucket(target));
    setSnapshot(null);
    setError("");
    setReadError("");
  }

  if (!open) return null;
  const stage = snapshot ? cloudflareStage(snapshot.phase, target) : 0;
  const stages = target === "locker" ? ["authorize", "resources", "service", "verify"] : ["authorize", "resources", "verify"];
  const awaitingActivation = snapshot?.phase === "awaiting_r2_activation";
  const selectingAccount = snapshot?.phase === "selecting_account";
  const ready = snapshot?.phase === "ready";
  const failed = snapshot?.phase === "failed";
  const cancelled = snapshot?.phase === "cancelled";
  const account = snapshot?.accounts.find(a => a.id === snapshot.accountId);
  const errorCode = snapshot?.errorCode || "";
  const pending = !!snapshot && !ready && !cancelled;
  const showDetails = !!snapshot && !!(snapshot.message || snapshot.accountId || snapshot.errorCode);

  return createPortal(
    <div className="cf-setup-overlay" onMouseDown={event => { if (event.target === event.currentTarget) close(); }}>
      <div className="cf-setup-dialog" ref={dialogRef} role="dialog" aria-modal="true" aria-labelledby={`${id}-title`}>
        <header className="cf-setup-head">
          <h2 id={`${id}-title`}><Cloud size={19} aria-hidden="true" />{tr(target === "sync" ? "syncTitle" : "lockerTitle")}</h2>
          <button type="button" className="btn ghost sm" onClick={close} aria-label={tr(pending ? "later" : "close")}><X size={17} aria-hidden="true" /></button>
        </header>
        <div className="cf-setup-content">
          {mobile && <div className="cf-setup-notice" role="note">{tr("desktopOnly")}</div>}
          {foreignTarget && <div className="cf-setup-notice" role="status">{t("cloudflare.otherTask", { target: tr(foreignTarget === "sync" ? "syncTarget" : "lockerTarget") })}</div>}
          {!discovered && !readError && <div className="cf-setup-loading" role="status"><LoaderCircle className="cf-setup-spinner" size={18} aria-hidden="true" />{tr("readingProgress")}</div>}
          {!snapshot && discovered && !foreignTarget && <form onSubmit={event => { event.preventDefault(); start(); }}>
            {reuseSync ? <div className="cf-setup-reuse"><strong>{tr("reuseStorage")}</strong>{initialBucketName && <code>{initialBucketName}</code>}<p>{tr("reuseHint")}</p></div> : <div className="cf-setup-field">
              <FieldLabel name={tr("bucketName")} tip={tr("bucketHint")} />
              <input id={`${id}-bucket`} className="input mono" aria-label={tr("bucketName")} value={bucketName} onChange={event => setBucketName(event.target.value)} maxLength={63} autoComplete="off" spellCheck={false} disabled={busy || mobile} aria-describedby={`${id}-bucket-hint`} />
              <p className="cf-setup-caption" id={`${id}-bucket-hint`}>{tr("bucketHint")}</p>
            </div>}
            <p className="cf-setup-caption">{tr("startHint")}</p>
            <button type="submit" className="btn primary" disabled={busy || mobile || !!readError}><Cloud size={16} aria-hidden="true" />{tr("start")}</button>
          </form>}
          {snapshot && <>
            <ol className="cf-setup-stages" aria-label={tr(target === "sync" ? "syncTitle" : "lockerTitle")}>
              {stages.map((key, index) => <li key={key} className={index < stage || ready ? "complete" : index === stage ? "current" : ""} aria-current={index === stage ? "step" : undefined}>
                <span>{index < stage || ready ? <Check size={12} aria-hidden="true" /> : index + 1}</span>{tr(`stages.${key}`)}
              </li>)}
            </ol>
            <div className={`cf-setup-phase${failed ? " failed" : ready ? " ready" : ""}`} role="status" aria-live="polite">
              {snapshot.running || busy ? <LoaderCircle className="cf-setup-spinner" size={20} aria-hidden="true" /> : ready ? <Check size={20} aria-hidden="true" /> : (failed || awaitingActivation) ? <CircleAlert size={20} aria-hidden="true" /> : null}
              <h3>{busy && ready ? tr("applying") : tr(`phase.${snapshot.phase}`)}</h3>
            </div>
            {(snapshot.accountId || snapshot.bucketName) && <dl className="cf-setup-summary">
              {target === "locker" && <><dt>{tr("storageMode")}</dt><dd>{tr(snapshot.storageMode === "reuseSync" ? "reuseStorage" : "newStorage")}</dd></>}
              {snapshot.accountId && <><dt>{tr("account")}</dt><dd>{account?.name || snapshot.accountId}</dd></>}
              {snapshot.bucketName && <><dt>{tr("bucket")}</dt><dd><code>{snapshot.bucketName}</code></dd></>}
            </dl>}
            {snapshot.phase === "authorizing" && <p className="cf-setup-notice">{tr("authorizationScopeHint")}</p>}
            {selectingAccount && <div className="cf-setup-field">
              <label className="field-label" htmlFor={`${id}-account`}>{tr("chooseAccount")}</label>
              <select id={`${id}-account`} className="input" value={accountId} onChange={event => setAccountId(event.target.value)} disabled={busy}>
                <option value="">{tr("accountPlaceholder")}</option>
                {snapshot.accounts.map(a => <option key={a.id} value={a.id}>{a.name} · {a.id.slice(0, 8)}</option>)}
              </select>
              <button className="btn primary" type="button" disabled={busy || !accountId} onClick={() => void perform(() => cloudflareApi.continue(snapshot.taskId, accountId), true)}>{tr("continue")}</button>
            </div>}
            {awaitingActivation && <div className="cf-setup-activation">
              <p>{tr("activationHint")}</p>
              <p className="cf-setup-caption">{tr("activationCost")}</p>
              <div className="cf-setup-actions">
                <button type="button" className="btn" onClick={() => void api.openUrl(cloudflareActivationUrl(snapshot.activationUrl)).catch(e => setError(errMessage(e)))}><ExternalLink size={15} aria-hidden="true" />{tr("openActivation")}</button>
                <button type="button" className="btn primary" disabled={busy} onClick={() => void perform(() => cloudflareApi.continue(snapshot.taskId), true)}>{tr("checkActivation")}</button>
              </div>
            </div>}
            {failed && <div className="cf-setup-error" role="alert">
              <p>{snapshot.error || snapshot.message}</p>
              {/PERMISSION|FORBIDDEN|ACCESS_DENIED/i.test(errorCode) && <p>{tr("permissionHint")}</p>}
              {/AUTH_REQUIRED|AUTH_EXPIRED|UNAUTHENTICATED/i.test(errorCode) && <p>{tr("authenticationHint")}</p>}
              {snapshot.canResume && <button type="button" className="btn" disabled={busy} onClick={() => void perform(() => cloudflareApi.continue(snapshot.taskId), true)}>{tr("retry")}</button>}
            </div>}
            {ready && <div className="cf-setup-ready"><p>{tr(target === "sync" ? "syncDraftHint" : "lockerSaveHint")}</p><div className="cf-setup-actions"><button type="button" className="btn primary" disabled={busy || deliveredTask.current === snapshot.taskId} onClick={() => void applyResult(snapshot)}>{tr(target === "sync" ? "applySync" : "applyLocker")}</button><button type="button" className="btn ghost" disabled={busy} onClick={fresh}>{tr("restart")}</button></div></div>}
            {cancelled && <div className="cf-setup-actions">
              {snapshot.canResume && <button type="button" className="btn primary" disabled={busy || snapshot.running} onClick={() => void perform(() => cloudflareApi.continue(snapshot.taskId), true)}>{tr("continue")}</button>}
              <button type="button" className="btn" disabled={busy} onClick={fresh}>{tr("restart")}</button>
            </div>}
            {showDetails && <details className="cf-setup-details"><summary>{tr("details")}</summary><dl className="cf-setup-summary"><dt>{tr("task")}</dt><dd><code>{snapshot.taskId}</code></dd>{snapshot.accountId && <><dt>{tr("account")}</dt><dd><code>{snapshot.accountId}</code></dd></>}</dl>{snapshot.message && <p>{snapshot.message}</p>}{snapshot.errorCode && <code>{snapshot.errorCode}</code>}</details>}
          </>}
          {readError && <div className="cf-setup-error" role="alert"><p>{tr("loadFailed")}</p><p>{readError}</p><button type="button" className="btn sm" disabled={busy} onClick={() => void refreshRef.current()}>{tr("statusRetry")}</button></div>}
          {error && <div className="cf-setup-error" role="alert">{error}</div>}
        </div>
        <footer className="cf-setup-footer">
          {pending ? <div className="cf-setup-cancel"><button type="button" className="btn ghost sm" disabled={busy} onClick={() => void perform(() => cloudflareApi.cancel(snapshot.taskId), false)}>{tr("cancelTask")}</button><InfoTip label={tr("cancelTask")}>{tr("cancelHint")}</InfoTip></div> : <span />}
          <button type="button" className="btn" onClick={close}>{tr(pending ? "later" : "close")}</button>
        </footer>
      </div>
    </div>, document.body,
  );
}
