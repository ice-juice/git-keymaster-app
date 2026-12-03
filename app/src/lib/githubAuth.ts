import { invoke } from "@tauri-apps/api/core";
import type { TFunction } from "i18next";
import { errMessage } from "./ipc";

export function githubAuthError(t: TFunction, error: unknown): string {
  const code = error && typeof error === "object" && "code" in error ? String(error.code) : "";
  return t(`githubAuth.errors.${code}`, { defaultValue: errMessage(error) });
}

export interface GitHubAccount { id: string; login: string; name: string | null }
export interface GitHubConnection {
  id: string;
  user: GitHubAccount;
  capabilities: { organizations: boolean; uploadPublicKey: boolean };
  scopes: string[];
  state: "needsVerification" | "connected" | "limited" | "needsReconnect" | "savePending" | "disconnectPending";
  bound: boolean;
  bindingCount: number;
  lastVerifiedAt: number | null;
  expiresAt: number | null;
  matchesBuild: boolean;
}
export interface GitHubAuthError { code: string; message: string; retryAfterSeconds?: number | null }
export type GitHubAttemptPhase = "requestingCode" | "awaitingUser" | "checkingIdentity" | "awaitingConfirmation" | "committing" | "connected" | "cancelled" | "expired" | "denied" | "failed";
export interface GitHubAttempt {
  id: string;
  phase: GitHubAttemptPhase;
  userCode: string | null;
  verificationUri: string | null;
  expiresAt: number | null;
  user: GitHubAccount | null;
  error: GitHubAuthError | null;
  connectionId: string | null;
  version: number;
}
export interface GitHubConnections {
  configured: boolean;
  supported: boolean;
  connections: GitHubConnection[];
  pendingCleanupCount: number;
  recoverableAttempts: number;
}
export interface GitHubOrganizationPage { organizations: { id: string; login: string }[]; nextPage: number | null; complete: boolean }
export interface GitHubKeyOutcome { operationId: string; outcome: "created" | "alreadyPresent" | "unknown"; account: GitHubAccount; fingerprint: string; error: GitHubAuthError | null }

export const githubAuth = {
  list: () => invoke<GitHubConnections>("github_connections_list"),
  start: (requestId: string, targetConnectionId?: string) => invoke<GitHubAttempt>("github_device_start", { requestId, targetConnectionId: targetConnectionId ?? null }),
  status: (attemptId: string) => invoke<GitHubAttempt>("github_device_status", { attemptId }),
  cancel: (attemptId: string) => invoke<GitHubAttempt>("github_device_cancel", { attemptId }),
  confirm: (attemptId: string, expectedGithubUserId: string) => invoke<GitHubConnection>("github_connection_confirm", { attemptId, expectedGithubUserId }),
  verify: (connectionId: string) => invoke<GitHubConnection>("github_connection_verify", { connectionId }),
  bind: (connectionId: string, expectedWorkspaceId: string, expectedGithubUserId: string) => invoke<GitHubConnection>("github_connection_bind", { connectionId, expectedWorkspaceId, expectedGithubUserId }),
  disconnect: (connectionId: string, mode: "workspace" | "device") => invoke<void>("github_connection_disconnect", { connectionId, mode }),
  organizations: (connectionId: string, page = 1) => invoke<GitHubOrganizationPage>("github_orgs_list", { connectionId, page }),
  addPublicKey: (connectionId: string, expectedGithubUserId: string, keyId: string, expectedFingerprint: string, title: string, operationId: string, retryAfterOperationId?: string) =>
    invoke<GitHubKeyOutcome>("github_public_key_add", { connectionId, expectedGithubUserId, keyId, expectedFingerprint, title, operationId, retryAfterOperationId: retryAfterOperationId ?? null }),
  cleanup: (includeOrphans = false) => invoke<number>("github_connections_cleanup", { includeOrphans }),
  recover: () => invoke<{ recovered: number; unavailable: number }>("github_connections_recover"),
};
