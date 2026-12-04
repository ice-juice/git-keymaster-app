import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ExternalLink, RefreshCw, Link2, ShieldCheck } from "lucide-react";
import { githubAuth, githubAuthError, type GitHubAttempt, type GitHubConnection, type GitHubConnections } from "../lib/githubAuth";
import { api } from "../lib/ipc";
import { writeClipboard } from "../lib/clipboard";
import { useApp } from "../store";
import { acceptGitHubAttempt, githubConnectionUsable, terminalGitHubPhases } from "../shared/githubAuthState";
import { ConfirmDialog, InfoTip } from "./common";

export function GitHubConnectionsPanel({ onSelect, selectedId, disabled: externallyBusy = false, onBusyChange }: { onSelect?: (connection: GitHubConnection | null) => void; selectedId?: string; disabled?: boolean; onBusyChange?: (busy: boolean) => void }) {
  const { t } = useTranslation();
  const { status } = useApp();
  const workspace = status?.unlocked ? status.workspaceId : null;
  const [view, setView] = useState<GitHubConnections | null>(null);
  const [attempt, setAttempt] = useState<GitHubAttempt | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [now, setNow] = useState(() => Date.now());
  const [disconnect, setDisconnect] = useState<{ connection: GitHubConnection; mode: "workspace" | "device" } | null>(null);
  const [orphanCleanup, setOrphanCleanup] = useState(false);
  const generation = useRef(0);
  const activeAttempt = useRef<string | null>(null);
  const acting = useRef(false);

  const message = useCallback((e: unknown) => githubAuthError(t, e), [t]);
  const messageRef = useRef(message);
  useEffect(() => { messageRef.current = message; }, [message]);

  const refresh = useCallback(async () => {
    const epoch = generation.current;
    const snapshot = await githubAuth.list();
    if (epoch === generation.current) setView(snapshot);
    return snapshot;
  }, []);

  useEffect(() => {
    generation.current += 1;
    const epoch = generation.current;
    // Session changes must clear the old account UI before accepting new IPC.
    // eslint-disable-next-line react/set-state-in-effect
    setView(null); setAttempt(null); setError(""); setNotice(""); setDisconnect(null); setOrphanCleanup(false); setBusy(false);
    activeAttempt.current = null; acting.current = false;
    if (workspace) refresh().catch((e) => { if (epoch === generation.current) setError(messageRef.current(e)); });
    return () => {
      generation.current += 1;
      if (activeAttempt.current) void githubAuth.cancel(activeAttempt.current).catch(() => undefined);
      activeAttempt.current = null;
    };
  }, [workspace, refresh]);

  useEffect(() => {
    if (!view || !selectedId) return;
    const selected = view.connections.find((c) => c.id === selectedId);
    if (!selected || !githubConnectionUsable(selected)) onSelect?.(null);
  }, [view, selectedId, onSelect]);

  const attemptId = attempt?.id;
  useEffect(() => {
    if (!attemptId || !workspace) return;
    const epoch = generation.current;
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const poll = async () => {
      try {
        const incoming = await githubAuth.status(attemptId);
        if (stopped || epoch !== generation.current) return;
        setAttempt((current) => acceptGitHubAttempt(current, incoming, attemptId));
        if (terminalGitHubPhases.has(incoming.phase)) {
          activeAttempt.current = null;
          if (incoming.phase === "connected") await refresh();
          return;
        }
      } catch (e) {
        if (!stopped && epoch === generation.current) setError(messageRef.current(e));
      }
      if (!stopped && epoch === generation.current) timer = setTimeout(poll, 750);
    };
    void poll();
    return () => { stopped = true; if (timer) clearTimeout(timer); };
  }, [attemptId, workspace, refresh]);

  useEffect(() => {
    if (!attempt?.expiresAt || terminalGitHubPhases.has(attempt.phase)) return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [attempt?.expiresAt, attempt?.phase]);

  async function perform(action: () => Promise<void>) {
    if (acting.current || externallyBusy) return;
    acting.current = true; setBusy(true); setError(""); setNotice("");
    const epoch = generation.current;
    try { await action(); }
    catch (e) {
      if (epoch === generation.current) {
        setError(message(e));
        await refresh().catch(() => undefined);
      }
    }
    finally { if (epoch === generation.current) { acting.current = false; setBusy(false); } }
  }

  async function start(connection?: GitHubConnection) {
    await perform(async () => {
      const epoch = generation.current;
      const next = await githubAuth.start(crypto.randomUUID(), connection?.id);
      if (epoch !== generation.current) { void githubAuth.cancel(next.id).catch(() => undefined); return; }
      activeAttempt.current = next.id; setAttempt(next);
    });
  }

  const inProgress = !!attempt && !terminalGitHubPhases.has(attempt.phase);
  const disabled = busy || inProgress || externallyBusy;
  useEffect(() => { onBusyChange?.(busy || inProgress); return () => onBusyChange?.(false); }, [busy, inProgress, onBusyChange]);
  const remaining = Math.max(0, Math.ceil((attempt?.expiresAt ?? 0) - now / 1000));

  if (!workspace) return <div className="callout info sm">{t("githubAuth.unlockFirst")}</div>;

  return <section className="stack" aria-label={t("githubAuth.title")}>
    {view && !view.configured && <div className="callout info sm">{t("githubAuth.notConfigured")}</div>}
    <div className="row" style={{ flexWrap: "wrap" }}>
      <button type="button" className="btn primary" disabled={disabled || !view?.configured || !view.supported} onClick={() => void start()}>
        <Link2 size={16} aria-hidden="true" />{t(view?.connections.length ? "githubAuth.addAccount" : "githubAuth.connect")}
      </button>
      <InfoTip label={t("githubAuth.title")}>{t("githubAuth.intro")}</InfoTip>
      <button type="button" className="btn ghost" disabled={busy} onClick={() => void perform(async () => { await refresh(); })}>
        <RefreshCw size={15} aria-hidden="true" />{t("common.refresh")}
      </button>
    </div>
    {attempt && attempt.phase !== "connected" && <div className="callout info stack" aria-live="polite" style={{ gap: 10 }}>
      <div style={{ fontWeight: 600 }}>{t(`githubAuth.phases.${attempt.phase}`)}</div>
      {attempt.userCode && <>
        <div className="mono" style={{ fontSize: 26, letterSpacing: ".1em", overflowWrap: "anywhere" }}>{attempt.userCode}</div>
        <div className="muted sm">{t("githubAuth.expires", { minutes: Math.floor(remaining / 60), seconds: String(remaining % 60).padStart(2, "0") })}</div>
        <div className="row" style={{ flexWrap: "wrap" }}>
          <button type="button" className="btn sm" onClick={() => void perform(async () => { await writeClipboard(attempt.userCode!); setNotice(t("githubAuth.copied")); })}>{t("githubAuth.copyCode")}</button>
          <button type="button" className="btn primary sm" onClick={() => void perform(async () => { await api.openUrl("https://github.com/login/device"); })}><ExternalLink size={14} aria-hidden="true" />{t("githubAuth.openGitHub")}</button>
        </div>
      </>}
      {attempt.phase === "awaitingConfirmation" && attempt.user && <>
        <div><strong>@{attempt.user.login}</strong>{attempt.user.name ? ` · ${attempt.user.name}` : ""}</div>
        <div>{t("githubAuth.confirmAccountHint")}</div>
        <button type="button" className="btn primary" disabled={busy} onClick={() => void perform(async () => {
          const epoch = generation.current;
          const connection = await githubAuth.confirm(attempt.id, attempt.user!.id);
          if (epoch !== generation.current) return;
          activeAttempt.current = null;
          setAttempt((old) => old ? { ...old, phase: "connected", userCode: null, version: old.version + 1, connectionId: connection.id } : old);
          await refresh();
          if (epoch !== generation.current) return;
          onSelect?.(connection); setNotice(t("githubAuth.saved", { login: connection.user.login }));
        })}><ShieldCheck size={16} aria-hidden="true" />{t("githubAuth.confirmAccount")}</button>
      </>}
      {attempt.error && <div className="callout danger sm">{message(attempt.error)}</div>}
      {inProgress && <button type="button" className="btn ghost sm" disabled={busy || attempt.phase === "committing"} onClick={() => void perform(async () => {
        const epoch = generation.current; const cancelled = await githubAuth.cancel(attempt.id);
        if (epoch === generation.current) { setAttempt(cancelled); activeAttempt.current = null; }
      })}>{t("githubAuth.cancelAttempt")}</button>}
    </div>}
    {error && <div className="callout danger sm" role="alert">{error}</div>}
    {notice && <div className="callout good sm" role="status">{notice}</div>}
    {view?.connections.map((connection) => {
      const canManage = connection.bound && connection.matchesBuild;
      const needsVerify = connection.state === "savePending" || connection.state === "needsVerification";
      const needsReconnect = connection.state === "needsReconnect" || connection.state === "limited";
      const verify = <button type="button" className={`btn sm ${needsVerify ? "primary" : ""}`} disabled={disabled || connection.state === "disconnectPending"} onClick={() => void perform(async () => { await githubAuth.verify(connection.id); await refresh(); })}>{t("githubAuth.verify")}</button>;
      const reconnect = <button type="button" className={`btn sm ${needsReconnect ? "primary" : "ghost"}`} disabled={disabled || connection.state === "disconnectPending" || !view.configured} onClick={() => void start(connection)}>{t("githubAuth.reconnect")}</button>;
      return <div key={connection.id} className="callout stack" data-testid="github-connection-card" style={{ gap: 10 }}>
        <div className="row" style={{ justifyContent: "space-between", flexWrap: "wrap" }}>
          <strong style={{ overflowWrap: "anywhere" }}>@{connection.user.login}</strong>
          <span className="muted sm">{t(`githubAuth.states.${connection.state}`)}</span>
        </div>
        {!connection.bound && <div className="muted sm">{t("githubAuth.unbound")}</div>}
        {!connection.matchesBuild && <div className="callout info sm">{t("githubAuth.otherBuild")}</div>}
        {(onSelect || (!connection.bound && connection.matchesBuild && connection.state !== "disconnectPending") || (canManage && (needsVerify || needsReconnect))) && <div className="row" style={{ flexWrap: "wrap", gap: 6 }}>
          {onSelect && <button type="button" className={`btn sm ${selectedId === connection.id ? "primary" : ""}`} disabled={disabled || !githubConnectionUsable(connection)} onClick={() => onSelect(connection)}>
            {selectedId === connection.id ? t("githubAuth.selected") : t("githubAuth.useAccount")}
          </button>}
          {!connection.bound && connection.matchesBuild && connection.state !== "disconnectPending" && <button type="button" className="btn primary sm" disabled={disabled} onClick={() => void perform(async () => {
            const epoch = generation.current; const bound = await githubAuth.bind(connection.id, workspace, connection.user.id);
            if (epoch === generation.current) { await refresh(); if (epoch === generation.current) onSelect?.(bound); }
          })}>{t("githubAuth.bind")}</button>}
          {canManage && needsVerify && verify}
          {canManage && needsReconnect && reconnect}
        </div>}
        <details>
          <summary>{t("githubAuth.connectionDetails")}</summary>
          <div className="stack" style={{ marginTop: 10 }}>
            {connection.bound && <div className="muted sm">{t("githubAuth.bound")}</div>}
            <div className="muted sm" style={{ overflowWrap: "anywhere" }}>{t("githubAuth.grantedScopes", { scopes: connection.scopes.join(", ") || t("githubAuth.noScopes") })}</div>
            {canManage && !needsVerify && <div>{verify}</div>}
          </div>
        </details>
        <details>
          <summary>{t("githubAuth.moreActions")}</summary>
          <div className="row" style={{ flexWrap: "wrap", gap: 6, marginTop: 10 }}>
            {canManage && !needsReconnect && reconnect}
            {canManage && <button type="button" className="btn ghost sm" disabled={disabled} onClick={() => { setError(""); setDisconnect({ connection, mode: "workspace" }); }}>{t("githubAuth.unbind")}</button>}
            <button type="button" className="btn ghost sm" disabled={disabled} onClick={() => { setError(""); setDisconnect({ connection, mode: "device" }); }}>{t("githubAuth.disconnect")}</button>
          </div>
        </details>
      </div>;
    })}
    {!!view?.pendingCleanupCount && <div className="callout info sm stack">
      <div>{t("githubAuth.cleanupPending", { count: view.pendingCleanupCount })}</div>
      <button type="button" className="btn sm" disabled={disabled} onClick={() => void perform(async () => { await githubAuth.cleanup(); await refresh(); })}>{t("githubAuth.retryCleanup")}</button>
    </div>}
    <details>
      <summary>{t("githubAuth.recoveryOptions")}</summary>
      <div className="stack" style={{ marginTop: 10 }}>
        <div className="muted sm">{t("githubAuth.recoveryHint")}</div>
        <div className="row" style={{ flexWrap: "wrap" }}>
          <button type="button" className="btn sm" disabled={disabled || !view?.configured} onClick={() => void perform(async () => {
            const epoch = generation.current; const result = await githubAuth.recover();
            if (epoch === generation.current) { await refresh(); if (epoch === generation.current) setNotice(t("githubAuth.recovered", result)); }
          })}>{t("githubAuth.recover")}</button>
          <button type="button" className="btn ghost sm" disabled={disabled} onClick={() => { setError(""); setOrphanCleanup(true); }}>{t("githubAuth.cleanupUnused")}</button>
        </div>
        <button type="button" className="btn ghost sm" style={{ alignSelf: "flex-start" }} onClick={() => void perform(async () => { await api.openUrl("https://github.com/settings/applications"); })}>
          <ExternalLink size={14} aria-hidden="true" />{t("githubAuth.manageAuthorization")}
        </button>
        <div className="muted sm">{t("githubAuth.authorizationHint")}</div>
      </div>
    </details>
    {disconnect && <ConfirmDialog title={t(disconnect.mode === "device" ? "githubAuth.disconnect" : "githubAuth.unbind")}
      confirmLabel={t(disconnect.mode === "device" ? "githubAuth.disconnect" : "githubAuth.unbind")}
      message={t(disconnect.mode === "device" ? "githubAuth.disconnectConfirm" : "githubAuth.unbindConfirm", { login: disconnect.connection.user.login, count: disconnect.connection.bindingCount })}
      detail={error || t("githubAuth.disconnectDetail")} busy={busy} tone="danger" onCancel={() => { if (!busy) setDisconnect(null); }}
      onConfirm={() => void perform(async () => {
        const epoch = generation.current; await githubAuth.disconnect(disconnect.connection.id, disconnect.mode);
        if (epoch === generation.current) { setDisconnect(null); await refresh(); }
      })} />}
    {orphanCleanup && <ConfirmDialog title={t("githubAuth.cleanupUnused")} message={t("githubAuth.cleanupUnusedConfirm")}
      detail={error || t("githubAuth.disconnectDetail")} confirmLabel={t("githubAuth.cleanupUnused")} busy={busy} tone="danger"
      onCancel={() => { if (!busy) setOrphanCleanup(false); }} onConfirm={() => void perform(async () => {
        const epoch = generation.current; await githubAuth.cleanup(true);
        if (epoch === generation.current) { setOrphanCleanup(false); await refresh(); }
      })} />}
  </section>;
}
