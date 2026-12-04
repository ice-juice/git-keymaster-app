import { invoke } from "@tauri-apps/api/core";
import type { S3Config } from "./ipc";

export type CloudflareSetupTarget = "sync" | "locker";
export type CloudflareSetupPhase =
  | "preparing_tools" | "authorizing" | "selecting_account" | "checking_r2"
  | "awaiting_r2_activation" | "creating_bucket" | "creating_credentials"
  | "deploying_service" | "verifying" | "ready" | "failed" | "cancelled";

export interface CloudflareSetupRequest {
  target: CloudflareSetupTarget;
  storageMode: "new" | "reuseSync";
  bucketName: string;
  prefix: string;
  accountId?: string;
}

export interface CloudflareAccount { id: string; name: string }

/** Progress is deliberately free of storage credentials and OAuth tokens. */
export interface CloudflareSetupStatus {
  taskId: string;
  target: CloudflareSetupTarget;
  storageMode: "new" | "reuseSync";
  phase: CloudflareSetupPhase;
  running: boolean;
  accounts: CloudflareAccount[];
  accountId: string | null;
  bucketName: string;
  message: string;
  errorCode: string | null;
  error: string | null;
  activationUrl: string | null;
  canResume: boolean;
}

export interface CloudflareSetupResult {
  taskId: string;
  target: CloudflareSetupTarget;
  storageMode: "new" | "reuseSync";
  config: S3Config;
  worker: { baseUrl: string; sharedSecret: string } | null;
}

export const cloudflareApi = {
  start: (request: CloudflareSetupRequest) =>
    invoke<CloudflareSetupStatus>("cloudflare_setup_start", { request }),
  status: (taskId?: string) =>
    invoke<CloudflareSetupStatus | null>("cloudflare_setup_status", { taskId: taskId ?? null }),
  continue: (taskId: string, accountId?: string) =>
    invoke<CloudflareSetupStatus>("cloudflare_setup_continue", { taskId, accountId: accountId ?? null }),
  cancel: (taskId: string) =>
    invoke<CloudflareSetupStatus>("cloudflare_setup_cancel", { taskId }),
  result: (taskId: string) =>
    invoke<CloudflareSetupResult>("cloudflare_setup_result", { taskId }),
};
