// Imported only by the isolated Playwright fixture; no native vault is opened.
import { createRoot } from "react-dom/client";
import { useState } from "react";
import "../lib/i18n";
import { GhCliSettings } from "./GhCliSettings";
import { ConfigMigrationDialog } from "./ConfigMigrationDialog";
import { SecurityGateHost } from "./SecurityGateHost";
import { useApp } from "../store";
import { QrScannerDialog } from "./QrScannerDialog";

function CameraHarness() {
  const [open, setOpen] = useState(true);
  return <QrScannerDialog open={open} onClose={() => { setOpen(false); document.body.dataset.closed = "true"; }} onScan={() => {}} />;
}
export function mountSafetyHarness() {
  (window as unknown as { __safetyStore: typeof useApp }).__safetyStore = useApp;
  const mode = new URLSearchParams(location.search).get("mode");
  createRoot(document.getElementById("root")!).render(mode === "camera"
    ? <CameraHarness />
    : mode === "migration"
    ? <><button type="button" onClick={() => window.dispatchEvent(new Event("open-configuration-recovery"))}>打开恢复测试</button><ConfigMigrationDialog onResolved={() => { document.body.dataset.resolved = "true"; }} /><SecurityGateHost /></>
    : <GhCliSettings />);
}
