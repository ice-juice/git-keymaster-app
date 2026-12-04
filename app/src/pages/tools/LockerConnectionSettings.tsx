import { useCallback, useEffect, useRef, useState } from "react";
import { ArrowLeft, Check, Cloud, FolderPlus, RefreshCw, Settings2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { api, errMessage, type LockerWorkerConfig, type S3Config } from "../../lib/ipc";
import { lockerApi, lockerStorageApi, type LockerStorageState } from "../../lib/locker";
import type { CloudflareSetupResult } from "../../lib/cloudflare";
import { CloudflareSetup } from "../../ui/CloudflareSetup";
import { FieldLabel, InfoTip } from "../../ui/common";
import { useApp } from "../../store";

const EMPTY_STORAGE: S3Config = {
  endpoint: "", bucket: "", region: "auto", prefix: "gam-sync/", accessKeyId: "", secretAccessKey: "",
};

export function LockerConnectionSettings({ onClose, onChanged, disabled, initialMode = "choose" }: {
  onClose: () => void; onChanged: () => void; disabled: boolean; initialMode?: "choose" | "manual";
}) {
  const { t } = useTranslation();
  const tr = useCallback((key: string) => t(`locker.${key}`), [t]);
  const [storage, setStorage] = useState<LockerStorageState | null>(null);
  const [worker, setWorker] = useState<LockerWorkerConfig | null>(null);
  const [draft, setDraft] = useState<S3Config>(EMPTY_STORAGE);
  const [workerUrl, setWorkerUrl] = useState("");
  const [workerSecret, setWorkerSecret] = useState("");
  const [mode, setMode] = useState<"choose" | "manual">(initialMode);
  const [reuseSync, setReuseSync] = useState(false);
  const [setupOpen, setSetupOpen] = useState(false);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const alive = useRef(true);
  const draftVersion = useRef(0);
  const setupContext = useRef<{ revision: string; version: number; reuse: boolean } | null>(null);
  const owner = useRef({ workspace: useApp.getState().status?.workspaceId, generation: useApp.getState().securityGate.generation });
  const onChangedRef = useRef(onChanged);
  useEffect(() => { onChangedRef.current = onChanged; }, [onChanged]);
  const current = useCallback(() => {
    const state = useApp.getState();
    return alive.current && state.status?.unlocked !== false && state.status?.workspaceId === owner.current.workspace &&
      state.securityGate.generation === owner.current.generation && !state.securityGate.covered && !state.securityGate.locking;
  }, []);
  useEffect(() => {
    alive.current = true;
    const initialVersion = draftVersion.current;
    void Promise.all([lockerStorageApi.get(), api.lockerGetWorkerConfig()]).then(([s, w]) => {
      if (!current()) return;
      setStorage(s); setWorker(w);
      if (draftVersion.current === initialVersion) {
        setDraft(s.config ? { ...s.config, secretAccessKey: "" } : EMPTY_STORAGE);
        setWorkerUrl(w.baseUrl); setReuseSync(Boolean(s.reusableSync));
      }
    }).catch(e => { if (current()) setError(errMessage(e)); })
      .finally(() => { if (current()) setLoading(false); });
    return () => { alive.current = false; setupContext.current = null; };
  }, [current]);

  function edit<K extends keyof S3Config>(key: K, value: S3Config[K]) {
    draftVersion.current++; setDraft(prev => ({ ...prev, [key]: value })); setNotice(""); setError("");
  }
  function safeError(e: unknown) {
    let text = errMessage(e);
    for (const secret of [draft.secretAccessKey, workerSecret]) if (secret.length > 3) text = text.split(secret).join("••••");
    return text;
  }
  async function run(action: string, fn: () => Promise<void>) {
    if (busy || disabled || !current()) return;
    setBusy(action); setError(""); setNotice("");
    try { await fn(); } catch (e) { if (current()) setError(safeError(e)); }
    finally { if (current()) setBusy(""); }
  }
  async function saveStorage() {
    if (!storage) return;
    const version = draftVersion.current;
    await run("saveStorage", async () => {
      const result = await lockerStorageApi.save({ config: draft, mode: "independent", expectedRevision: storage.revision });
      if (!current()) return;
      setStorage(result);
      if (version === draftVersion.current) setDraft(result.config ? { ...result.config, secretAccessKey: "" } : EMPTY_STORAGE);
      setNotice(tr("storageSaved")); onChangedRef.current();
    });
  }
  async function saveWorker() {
    const version = draftVersion.current;
    await run("saveWorker", async () => {
      const result = await api.lockerSaveWorkerConfig(workerUrl, workerSecret || null);
      if (!current()) return;
      setWorker(result);
      if (version === draftVersion.current) { setWorkerUrl(result.baseUrl); setWorkerSecret(""); }
      const next = await lockerStorageApi.get();
      if (!current()) return;
      setStorage(next); setNotice(tr("serviceSaved")); onChangedRef.current();
    });
  }
  async function completeSetup(result: CloudflareSetupResult) {
    const context = setupContext.current;
    if (!context || !current() || context.version !== draftVersion.current || result.target !== "locker") throw new Error(tr("configurationChanged"));
    const next = await lockerStorageApi.save({ config: result.config, mode: result.storageMode === "reuseSync" ? "reuseSync" : "independent", expectedRevision: context.revision, worker: result.worker });
    if (!current()) return;
    setStorage(next); setDraft(next.config ? { ...next.config, secretAccessKey: "" } : EMPTY_STORAGE);
    const w = await api.lockerGetWorkerConfig();
    if (!current()) return;
    setWorker(w); setWorkerUrl(w.baseUrl); setWorkerSecret(""); setSetupOpen(false);
    setNotice(tr("connectionSaved")); onChangedRef.current();
  }
  const locked = disabled || Boolean(busy) || loading || setupOpen;
  const configFields: { key: keyof S3Config; label: string; placeholder: string; secret?: boolean }[] = [
    { key: "endpoint", label: tr("storageEndpoint"), placeholder: "https://<account_id>.r2.cloudflarestorage.com" },
    { key: "bucket", label: tr("storageBucket"), placeholder: "my-file-locker" },
    { key: "region", label: tr("storageRegion"), placeholder: "auto" },
    { key: "prefix", label: tr("storagePrefix"), placeholder: "gam-sync/" },
    { key: "accessKeyId", label: "Access Key ID", placeholder: "Access Key ID", secret: true },
    { key: "secretAccessKey", label: "Secret Access Key", placeholder: storage?.hasSecret ? tr("keepExistingSecret") : "Secret Access Key", secret: true },
  ];

  return <section className="locker-connection">
    <div className="locker-v2-heading"><h2>{tr(mode === "manual" ? "manualConfiguration" : "connectionSettings")}</h2>
      <button type="button" className="btn ghost sm" onClick={onClose}><ArrowLeft size={15} />{tr("back")}</button></div>
    {loading && <p role="status">{tr("checking")}</p>}
    {error && <div className="locker-v2-alert warning" role="alert">{error}</div>}
    {notice && <div className="locker-v2-alert" role="status"><Check size={17} />{notice}</div>}
    {mode === "choose" ? <div className="locker-v2-panel locker-connection-choice">
      <h3>{tr("storageLocation")}</h3>
      {storage?.config && <div className="locker-v2-small">{tr("currentStorage")}: {storage.config.bucket}</div>}
      {storage?.reusableSync && <label className={`locker-storage-option ${reuseSync ? "selected" : ""}`}>
        <input type="radio" name="locker-storage-source" checked={reuseSync} disabled={locked} onChange={() => setReuseSync(true)} />
        <span><strong>{tr("reuseSyncStorage")}</strong><span className="locker-v2-small">Cloudflare R2 · {storage.reusableSync.bucket}</span></span><Cloud size={20} /></label>}
      <label className={`locker-storage-option ${!reuseSync ? "selected" : ""}`}>
        <input type="radio" name="locker-storage-source" checked={!reuseSync} disabled={locked} onChange={() => setReuseSync(false)} />
        <span><strong>{tr("newLockerBucket")}</strong><span className="locker-v2-small">{tr("independentStorageHint")}</span></span><FolderPlus size={20} /></label>
      {storage?.blockedReason && <p className="locker-v2-small">{storage.blockedReason}</p>}
      <div className="locker-v2-row locker-connection-actions">
        <button type="button" className="btn primary" disabled={locked || !storage || !storage.canSwitch} onClick={() => {
          if (!storage) return;
          setupContext.current = { revision: storage.revision, version: draftVersion.current, reuse: reuseSync }; setSetupOpen(true);
        }}><Cloud size={17} />{tr("connectCloudflare")}</button>
        <button type="button" className="btn ghost" disabled={locked} onClick={() => setMode("manual")}><Settings2 size={16} />{tr("manualConfiguration")}</button>
      </div>
    </div> : <div className="locker-connection-manual">
      <div className="locker-v2-row"><button type="button" className="btn ghost sm" disabled={locked} onClick={() => setMode("choose")}><Cloud size={15} />{tr("useAutomaticSetup")}</button></div>
      <section className="locker-v2-panel locker-v2-form">
        <h3>{tr("cloudStorage")} <InfoTip label={tr("cloudStorage")}>{tr("independentStorageHint")}</InfoTip></h3>
        <div className="locker-connection-fields">{configFields.map(field => <label key={field.key} className="locker-connection-field">
          <FieldLabel name={field.label} />
          <input className="input mono" type={field.secret ? "password" : "text"} autoComplete="off" spellCheck={false}
            value={draft[field.key]} placeholder={field.placeholder} disabled={locked} onChange={e => edit(field.key, e.target.value)} />
        </label>)}</div>
        {storage?.blockedReason && <p className="locker-v2-small">{storage.blockedReason}</p>}
        <div className="locker-v2-row">
          <button type="button" className="btn primary" disabled={locked || !storage} onClick={() => void saveStorage()}>{tr("saveStorageConfiguration")}</button>
          <button type="button" className="btn" disabled={locked || !storage} onClick={() => void run("testStorage", async () => {
            await lockerStorageApi.test({ config: draft, mode: "independent", expectedRevision: storage?.revision });
            if (current()) setNotice(tr("storageTestPassed"));
          })}><RefreshCw size={15} />{tr("testStorage")}</button></div>
      </section>
      <section className="locker-v2-panel locker-v2-form"><h3>{tr("pickupService")}</h3>
        <div className="locker-connection-fields">
          <label className="locker-connection-field"><FieldLabel name={tr("serviceUrl")} /><input className="input mono" value={workerUrl} disabled={locked} placeholder="https://file-locker.example.workers.dev" onChange={e => { draftVersion.current++; setWorkerUrl(e.target.value); setNotice(""); }} /></label>
          <label className="locker-connection-field"><FieldLabel name={tr("serviceSecret")} /><input className="input mono" value={workerSecret} disabled={locked} type="password" autoComplete="off" placeholder={worker?.hasSecret ? tr("keepExistingSecret") : tr("serviceSecret")} onChange={e => { draftVersion.current++; setWorkerSecret(e.target.value); setNotice(""); }} /></label>
        </div>
        <div className="locker-v2-row"><button type="button" className="btn" disabled={locked} onClick={() => void saveWorker()}>{tr("saveServiceConfiguration")}</button>
          <button type="button" className="btn" disabled={locked || !workerUrl.trim()} onClick={() => void run("testService", async () => {
            const result = await api.lockerProbeWorker(workerUrl);
            if (!result.ok) throw new Error(result.hint || tr("serviceTestFailed"));
            if (current()) setNotice(tr("serviceProtocolPassed"));
          })}>{tr("testServiceProtocol")}</button></div>
      </section>
    </div>}
    {storage?.config && <div className="locker-connection-verify"><button type="button" className="btn" disabled={locked} onClick={() => void run("verify", async () => {
      const status = await lockerApi.connectionStatus(true);
      if (status.error) throw new Error(status.error);
      if (!status.storageVerified || !status.serviceVerified) throw new Error(tr("connectionIncomplete"));
      if (current()) { setNotice(tr("connectionVerified")); onChangedRef.current(); }
    })}><RefreshCw size={15} />{tr("testConnection")}</button></div>}
    <CloudflareSetup open={setupOpen} target="locker" onClose={() => setSetupOpen(false)} onComplete={completeSetup}
      reuseSync={reuseSync} initialBucketName={reuseSync ? storage?.reusableSync?.bucket : undefined}
      prefix={reuseSync ? storage?.reusableSync?.prefix : "gam-sync/"} />
  </section>;
}
