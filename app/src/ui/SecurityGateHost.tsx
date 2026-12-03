import { useEffect, useLayoutEffect } from "react";
import { createPortal } from "react-dom";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useApp } from "../store";
import type { SecurityGate } from "../shared/securityGate";

/** Lives outside onboarding so a system lock covers every application route. */
export function SecurityGateHost() {
  const gate = useApp(s => s.securityGate);
  useLayoutEffect(() => {
    if (!gate.covered) return;
    const previous = new Map<HTMLElement, boolean>();
    const block = () => {
      for (const element of document.body.children) {
        if (!(element instanceof HTMLElement) || element.dataset.securityGateCover === "true") continue;
        if (!previous.has(element)) previous.set(element, element.inert);
        element.inert = true;
      }
      if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
    };
    block();
    const observer = new MutationObserver(block);
    observer.observe(document.body, { childList: true });
    const stopKeys = (event: KeyboardEvent) => { event.preventDefault(); event.stopImmediatePropagation(); };
    document.addEventListener("keydown", stopKeys, true);
    document.addEventListener("keyup", stopKeys, true);
    return () => {
      observer.disconnect();
      for (const [element, wasInert] of previous) element.inert = wasInert;
      document.removeEventListener("keydown", stopKeys, true);
      document.removeEventListener("keyup", stopKeys, true);
    };
  }, [gate.covered]);
  useEffect(() => {
    if (!isTauri()) return;
    let disposed = false;
    let off: (() => void) | undefined;
    const apply = (next: SecurityGate) => { if (!disposed) useApp.getState().applySecurityGate(next); };
    void listen<SecurityGate>("vault-security-gate", ev => apply(ev.payload)).then(fn => {
      if (disposed) fn(); else off = fn;
      return invoke<SecurityGate>("security_gate_state");
    }).then(apply).catch(() => {});
    const recheck = () => { void invoke<SecurityGate>("security_gate_state").then(apply).catch(() => {}); };
    window.addEventListener("focus", recheck);
    window.addEventListener("pageshow", recheck);
    return () => { disposed = true; off?.(); window.removeEventListener("focus", recheck); window.removeEventListener("pageshow", recheck); };
  }, []);
  useEffect(() => {
    if (!gate.covered || gate.locking) return;
    let disposed = false;
    let retry: ReturnType<typeof setTimeout> | undefined;
    const acknowledge = async () => {
      if (disposed) return;
      await useApp.getState().refresh();
      const status = useApp.getState().status;
      if (disposed) return;
      if (!status || useApp.getState().statusError || status.unlocked) {
        retry = setTimeout(() => void acknowledge().catch(scheduleRetry), 500);
        return;
      }
      // Give React a paint to remove the old secret-bearing route. Native cover
      // stays in place until the backend validates this exact generation.
      await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
      if (disposed) return;
      await invoke<boolean>("security_resume_ready", { generation: gate.generation });
      const authoritative = await invoke<SecurityGate>("security_gate_state");
      if (disposed) return;
      useApp.getState().applySecurityGate(authoritative);
      if (authoritative.covered && !authoritative.locking && authoritative.generation === gate.generation) scheduleRetry();
    };
    const scheduleRetry = () => { if (!disposed) retry = setTimeout(() => void acknowledge().catch(scheduleRetry), 500); };
    void acknowledge().catch(scheduleRetry);
    return () => { disposed = true; clearTimeout(retry); };
  }, [gate]);
  return gate.covered ? createPortal(<div className="privacy-cover security-gate-cover" data-security-gate-cover="true" role="status" aria-label="保险库正在安全锁定" />, document.body) : null;
}
