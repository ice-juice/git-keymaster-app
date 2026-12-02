import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { SyncConflictChoice, SyncConflictResolution, TotpSyncConflict } from "../lib/ipc";
import "./SyncConflictPanel.css";

export function SyncConflictPanel({ conflicts, busy, onResolve }: {
  conflicts: TotpSyncConflict[];
  busy: boolean;
  onResolve: (resolutions: SyncConflictResolution[]) => void;
}) {
  const { t } = useTranslation();
  const [choices, setChoices] = useState<Record<string, SyncConflictChoice>>({});
  const remaining = conflicts.filter(c => !choices[c.id]).length;
  const fields = ["issuer", "account", "updatedAt", "algorithm", "digits", "period", "group", "url", "note"] as const;
  const formatValue = (key: string, value: unknown) => {
    if (key === "updatedAt" && typeof value === "string" && Number.isFinite(Date.parse(value))) {
      return new Date(value).toLocaleString();
    }
    return value == null || value === "" ? "—" : String(value);
  };

  return <section className="sync-conflicts" aria-label={t("syncConflict.title")}>
    <h3>{t("syncConflict.title")} · {conflicts.length}</h3>
    <p>{t("syncConflict.hint")}</p>
    <div className="sync-conflict-actions">
      <button type="button" className="btn sm" disabled={busy} onClick={() => setChoices(previous => {
        const next = { ...previous };
        for (const conflict of conflicts) if (conflict.newer) next[conflict.id] = conflict.newer;
        return next;
      })}>{t("syncConflict.chooseNewer")}</button>
      <button type="button" className="btn sm" disabled={busy} onClick={() => setChoices(Object.fromEntries(conflicts.map(c => [c.id, "both"])))}>
        {t("syncConflict.keepAll")}
      </button>
    </div>
    {conflicts.map((conflict, index) => <fieldset key={conflict.id} className="sync-conflict-item" disabled={busy}>
      <legend>{index + 1}. {conflict.local.entry.issuer || conflict.remote.entry.issuer || "2FA"} · {conflict.local.entry.account}</legend>
      <div className="sync-conflict-reason">{t("syncConflict.seedDiff")}</div>
      <div className="sync-conflict-versions">
        {(["local", "remote"] as const).map(side => <div className="sync-conflict-version" key={side}>
          <strong>{t(`syncConflict.${side}`)}{conflict.newer === side && <span className="sync-conflict-newer">{t("syncConflict.newer")}</span>}</strong>
          <dl>{fields.filter(key => ["issuer", "account", "updatedAt", "algorithm", "digits", "period"].includes(key) || conflict.local.entry[key] || conflict.remote.entry[key]).map(key => <div key={key} className={conflict.local.entry[key] !== conflict.remote.entry[key] ? "sync-conflict-diff" : ""}>
            <dt>{t(`syncConflict.fields.${key}`)}</dt><dd>{formatValue(key, conflict[side].entry[key])}</dd>
          </div>)}</dl>
        </div>)}
      </div>
      {!conflict.newer && <p className="sync-conflict-reason">{t("syncConflict.noNewer")}</p>}
      <div className="sync-conflict-choices">
        {(["local", "remote", "both"] as const).map(choice => <label key={choice}>
          <input type="radio" name={`conflict-${conflict.id}`} value={choice} checked={choices[conflict.id] === choice}
            onChange={() => setChoices(previous => ({ ...previous, [conflict.id]: choice }))} />
          {t(`syncConflict.choose.${choice}`)}
        </label>)}
      </div>
    </fieldset>)}
    <p>{t("syncConflict.backupHint")}</p>
    <div className="sync-conflict-actions">
      <span role="status">{remaining ? t("syncConflict.remaining", { count: remaining }) : t("syncConflict.ready")}</span>
      <button type="button" className="btn primary sm" disabled={busy || remaining > 0} onClick={() => onResolve(conflicts.map(c => ({
        id: c.id, localVersion: c.local.version, remoteVersion: c.remote.version, choice: choices[c.id],
      })))}>{t(busy ? "syncConflict.applying" : "syncConflict.apply")}</button>
    </div>
  </section>;
}
