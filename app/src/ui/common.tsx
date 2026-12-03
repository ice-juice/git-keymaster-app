import { useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { Info, Trash2, AlertTriangle } from "lucide-react";
import { useIsCompact } from "../lib/platform";

function placeTooltip(icon: HTMLElement, pop: HTMLElement) {
  const r = icon.getBoundingClientRect();
  const pw = pop.offsetWidth;
  const ph = pop.offsetHeight;
  const gap = 8;
  const pad = 10;
  const vw = window.innerWidth;
  const vh = window.innerHeight;

  let left = r.left;
  let top = r.top - ph - gap;

  if (left + pw > vw - pad) left = r.right - pw;
  if (left < pad) left = pad;
  if (left + pw > vw - pad) left = Math.max(pad, vw - pad - pw);

  if (top < pad) top = r.bottom + gap;
  if (top < pad) top = pad;
  if (top + ph > vh - pad) top = Math.max(pad, vh - pad - ph);

  pop.style.top = `${Math.round(top)}px`;
  pop.style.left = `${Math.round(left)}px`;
}

/** Shared help for mouse, keyboard and touch. Explanations stay closed by default. */
export function InfoTip({ children, label, className = "" }: { children: ReactNode; label?: string; className?: string }) {
  const { t } = useTranslation();
  const id = useId();
  const [open, setOpen] = useState(false);
  const iconRef = useRef<HTMLButtonElement>(null);
  const popRef = useRef<HTMLDivElement>(null);
  const pinned = useRef(false);
  const closeTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  function cancelClose() {
    if (closeTimer.current !== null) clearTimeout(closeTimer.current);
    closeTimer.current = null;
  }
  function close() {
    cancelClose();
    pinned.current = false;
    setOpen(false);
  }
  function show() {
    cancelClose();
    window.dispatchEvent(new CustomEvent("gam:info-open", { detail: id }));
    setOpen(true);
  }
  function leave() {
    cancelClose();
    if (!pinned.current && document.activeElement !== iconRef.current) {
      closeTimer.current = setTimeout(close, 140);
    }
  }

  useEffect(() => {
    const onOther = (event: Event) => {
      if ((event as CustomEvent<string>).detail !== id) close();
    };
    window.addEventListener("gam:info-open", onOther);
    return () => {
      cancelClose();
      window.removeEventListener("gam:info-open", onOther);
    };
  }, [id]);

  useEffect(() => {
    if (!open) return;
    const onPointer = (event: PointerEvent) => {
      const target = event.target;
      if (target instanceof Node && !iconRef.current?.contains(target) && !popRef.current?.contains(target)) close();
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopPropagation();
        close();
      }
    };
    window.addEventListener("pointerdown", onPointer);
    window.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("pointerdown", onPointer);
      window.removeEventListener("keydown", onKey, true);
    };
  }, [open]);

  useLayoutEffect(() => {
    if (!open) return;
    const icon = iconRef.current;
    const pop = popRef.current;
    if (!icon || !pop) return;
    const theme = icon.closest<HTMLElement>("[data-theme]")?.dataset.theme;
    if (theme) pop.dataset.theme = theme;
    placeTooltip(icon, pop);
    pop.dataset.visible = "1";

    const onMove = () => {
      if (iconRef.current && popRef.current) placeTooltip(iconRef.current, popRef.current);
    };
    window.addEventListener("resize", onMove);
    window.addEventListener("scroll", onMove, true);
    return () => {
      window.removeEventListener("resize", onMove);
      window.removeEventListener("scroll", onMove, true);
    };
  }, [open, children]);

  return (
    <span className={`info-tip ${className}`}>
      <button
        ref={iconRef}
        type="button"
        className="field-help"
        aria-label={label ? t("common.infoFor", { name: label }) : t("common.info")}
        aria-describedby={open ? id : undefined}
        aria-expanded={open}
        onPointerEnter={(event) => { if (event.pointerType === "mouse") show(); }}
        onPointerLeave={leave}
        onFocus={(event) => { if (event.currentTarget.matches(":focus-visible")) show(); }}
        onBlur={(event) => { if (!popRef.current?.contains(event.relatedTarget)) close(); }}
        onClick={(event) => {
          event.preventDefault();
          event.stopPropagation();
          if (pinned.current) close();
          else { pinned.current = true; show(); }
        }}
      >
        <Info size={14} strokeWidth={2} aria-hidden="true" />
      </button>
      {open &&
        createPortal(
          <div id={id} ref={popRef} className="field-help-pop" role="tooltip" onPointerEnter={cancelClose} onPointerLeave={leave}>
            {children}
          </div>,
          document.body,
        )}
    </span>
  );
}

export function FieldLabel({ name, tip }: { name: string; tip?: string }) {
  return <div className="field-label"><span>{name}</span>{tip && <InfoTip label={name}>{tip}</InfoTip>}</div>;
}

export function PageHead({
  title,
  actions,
  note,
}: {
  title: string;
  actions?: ReactNode;
  note?: ReactNode;
}) {
  const compact = useIsCompact();
  if (compact && !actions) return null;
  return (
    <div className={"page-head" + (compact ? " is-compact" : "")}>
      {!compact && (
        <div className="page-head-main">
          <div className="page-head-title-row">
            <div className="title-lg">{title}</div>
            {note}
          </div>
        </div>
      )}
      {actions && <div className={compact ? "page-head-actions" : "row"}>{actions}</div>}
    </div>
  );
}

export function SecurityNote({ children }: { children: ReactNode }) {
  const { t } = useTranslation();
  return <InfoTip label={t("common.securityNote")} className="security-note">{children}</InfoTip>;
}

export function Card({ title, help, actions, children }: { title?: string; help?: ReactNode; actions?: ReactNode; children: ReactNode }) {
  return (
    <div className="card">
      {(title || actions) && (
        <div className="card-head">
          <div className="card-title">{title}{help && <InfoTip label={title}>{help}</InfoTip>}</div>
          {actions && <div className="row">{actions}</div>}
        </div>
      )}
      <div className="card-body">{children}</div>
    </div>
  );
}

export function Empty({ icon = "📭", text, action }: { icon?: string; text: string; action?: ReactNode }) {
  return (
    <div className="empty">
      <div className="empty-ic">{icon}</div>
      <div>{text}</div>
      {action && <div className="empty-action">{action}</div>}
    </div>
  );
}

export function Badge({ kind = "muted", children }: { kind?: string; children: ReactNode }) {
  return <span className={"badge " + kind}>{children}</span>;
}

/** 设置等页面的错误提示：居中弹窗，避免顶部一行红字被忽略。 */
export function ErrorDialog({
  title,
  message,
  onClose,
}: {
  title?: string;
  message: string;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const heading = title || t("common.errorTitle");
  useEffect(() => {
    if (!message) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [message, onClose]);

  if (!message) return null;
  return createPortal(
    <div
      className="close-overlay"
      role="alertdialog"
      aria-modal="true"
      aria-labelledby="error-dialog-title"
      onClick={onClose}
    >
      <div className="close-dialog settings-error-dialog" onClick={(e) => e.stopPropagation()}>
        <div className="close-dialog-titlebar">
          <span id="error-dialog-title">{heading}</span>
          <button type="button" className="close-dialog-x" onClick={onClose} aria-label={t("common.close")}>
            ×
          </button>
        </div>
        <div className="close-dialog-body">
          <div className="close-dialog-content">
            <div className="settings-error-text">{message}</div>
          </div>
        </div>
        <div className="close-dialog-footer settings-error-actions">
          <button type="button" className="btn primary sm" onClick={onClose} autoFocus>
            {t("common.gotIt")}
          </button>
        </div>
      </div>
    </div>,
    document.body,
  );
}

/** 破坏性操作的应用内二次确认。不用 window.confirm，避免手机 WebView 弹不出来。 */
export function ConfirmDangerDialog({
  title,
  message,
  detail,
  confirmLabel,
  busy,
  onCancel,
  onConfirm,
}: {
  title: string;
  message: ReactNode;
  detail?: ReactNode;
  confirmLabel?: string;
  busy?: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const { t } = useTranslation();
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !busy) onCancel();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [busy, onCancel]);

  return createPortal(
    <div
      className="close-overlay"
      role="alertdialog"
      aria-modal="true"
      aria-labelledby="confirm-danger-title"
    >
      <div className="card" style={{ width: 400, maxWidth: "95%", border: "1px solid var(--red)" }}>
        <div className="card-head" style={{ background: "var(--red-soft)" }}>
          <div className="row" style={{ gap: 6, color: "var(--red)" }}>
            <Trash2 size={16} />
            <div id="confirm-danger-title" className="card-title" style={{ color: "var(--red)", fontWeight: 700 }}>
              {title}
            </div>
          </div>
        </div>
        <div className="card-body stack" style={{ gap: 10, padding: "14px 16px" }}>
          <div>{message}</div>
          {detail && <div className="callout danger sm">{detail}</div>}
        </div>
        <div
          className="card-head"
          style={{ justifyContent: "flex-end", gap: 8, borderTop: "1px solid var(--border)", borderBottom: "none" }}
        >
          <button type="button" className="btn ghost sm" disabled={busy} onClick={onCancel}>
            {t("common.cancel")}
          </button>
          <button type="button" className="btn danger sm" disabled={busy} onClick={onConfirm} autoFocus>
            {busy ? t("common.deleting") : confirmLabel || t("common.confirmDelete")}
          </button>
        </div>
      </div>
    </div>,
    document.body,
  );
}

/** 应用内二次确认，替代 WebView 的 window.confirm（避免弹出「tauri.localhost」系统框）。 */
export function ConfirmDialog({
  title,
  message,
  detail,
  confirmLabel,
  cancelLabel,
  tone = "default",
  busy,
  busyLabel,
  onCancel,
  onConfirm,
}: {
  title: string;
  message: ReactNode;
  detail?: ReactNode;
  confirmLabel?: string;
  cancelLabel?: string;
  tone?: "default" | "danger";
  busy?: boolean;
  busyLabel?: string;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const { t } = useTranslation();
  const danger = tone === "danger";
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !busy) onCancel();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [busy, onCancel]);

  return createPortal(
    <div
      className="close-overlay"
      role="alertdialog"
      aria-modal="true"
      aria-labelledby="confirm-dialog-title"
    >
      <div
        className="card"
        style={{
          width: 400,
          maxWidth: "95%",
          border: danger ? "1px solid var(--red)" : "1px solid var(--border-strong)",
        }}
      >
        <div className="card-head" style={danger ? { background: "var(--red-soft)" } : undefined}>
          <div className="row" style={{ gap: 6, color: danger ? "var(--red)" : "var(--text)" }}>
            <AlertTriangle size={16} />
            <div
              id="confirm-dialog-title"
              className="card-title"
              style={{ color: danger ? "var(--red)" : undefined, fontWeight: 700 }}
            >
              {title}
            </div>
          </div>
        </div>
        <div className="card-body stack" style={{ gap: 10, padding: "14px 16px" }}>
          <div>{message}</div>
          {detail && <div className={"callout sm " + (danger ? "danger" : "info")}>{detail}</div>}
        </div>
        <div
          className="card-head"
          style={{ justifyContent: "flex-end", gap: 8, borderTop: "1px solid var(--border)", borderBottom: "none" }}
        >
          <button type="button" className="btn ghost sm" disabled={busy} onClick={onCancel}>
            {cancelLabel || t("common.cancel")}
          </button>
          <button
            type="button"
            className={"btn sm " + (danger ? "danger" : "primary")}
            disabled={busy}
            onClick={onConfirm}
            autoFocus
          >
            {busy ? busyLabel || t("common.busy") : confirmLabel || t("common.ok")}
          </button>
        </div>
      </div>
    </div>,
    document.body,
  );
}
