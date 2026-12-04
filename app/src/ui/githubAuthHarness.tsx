// Loaded only by scripts/test-github-oauth-ui.cjs with synthetic IPC.
import { createElement } from "react";
import { createRoot } from "react-dom/client";
import { MemoryRouter, Route, Routes, useNavigate } from "react-router-dom";
import "../lib/i18n";
import { useTranslation } from "react-i18next";
import { useApp } from "../store";
import { GitHubConnectionsPanel } from "./GitHubConnections";
import { NewIdentity } from "../pages/NewIdentity";
import { SettingsView } from "../pages/Settings.shared";
import { SettingsMobile } from "../pages/Settings.mobile";
import { isMobilePlatform } from "../lib/platform";
import { LocaleProvider } from "../lib/locale";

useApp.setState({ loading: false, writesLocked: false, status: {
  initialized: true, unlocked: true, workspaceId: "10000000-0000-4000-8000-000000000001", workspacePath: "<测试工作空间>",
  autoLockMinutes: 15, launchAtLogin: false, graceDays: 0, graceActive: false, graceExpiresAt: null, closeAction: "tray",
} });
export function HarnessHome() {
  const navigate = useNavigate(); const { t } = useTranslation();
  return createElement("button", { onClick: () => navigate("/identities/new") }, t("pages.newIdentity"));
}
const mode = new URLSearchParams(window.location.search).get("mode");
const wizard = mode === "upload" || mode === "organizations";
createRoot(document.getElementById("root")!).render(
  createElement(MemoryRouter, { initialEntries: [wizard ? "/identities/new" : mode === "settings" ? "/settings?connect=github" : "/"] },
    createElement(LocaleProvider, null, createElement(Routes, null,
      createElement(Route, { path: "/", element: createElement(wizard ? HarnessHome : GitHubConnectionsPanel) }),
      createElement(Route, { path: "/identities/new", element: createElement(NewIdentity) }),
      createElement(Route, { path: "/settings", element: createElement(isMobilePlatform() ? SettingsMobile : SettingsView) }),
    )),
  ),
);
