// Only loaded by the isolated synthetic-IPC browser regression.
import { createElement } from "react";
import { createRoot } from "react-dom/client";
import "../lib/i18n";
import { SyncView } from "../pages/Sync.shared";
import { useApp } from "../store";

useApp.setState({ loading: false, writesLocked: false });
createRoot(document.getElementById("root")!).render(createElement(SyncView, {
  variant: window.innerWidth < 600 ? "mobile" : "desktop",
}));
