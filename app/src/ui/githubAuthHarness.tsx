// Loaded only by scripts/test-github-oauth-ui.cjs with synthetic IPC.
import { createElement } from "react";
import { createRoot } from "react-dom/client";
import { MemoryRouter } from "react-router-dom";
import "../lib/i18n";
import { useApp } from "../store";
import { GitHubConnectionsPanel } from "./GitHubConnections";
import { NewIdentity } from "../pages/NewIdentity";

useApp.setState({ loading: false, writesLocked: false, status: {
  initialized: true, unlocked: true, workspaceId: "10000000-0000-4000-8000-000000000001", workspacePath: "<测试工作空间>",
  autoLockMinutes: 15, launchAtLogin: false, graceDays: 0, graceActive: false, graceExpiresAt: null, closeAction: "tray",
} });
const mode = new URLSearchParams(window.location.search).get("mode");
const content = mode === "upload" || mode === "organizations" ? createElement(NewIdentity) : createElement(GitHubConnectionsPanel);
createRoot(document.getElementById("root")!).render(createElement(MemoryRouter, null, content));
