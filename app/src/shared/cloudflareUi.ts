export interface CloudflareSession {
  workspaceId: string | null;
  workspacePath: string | null;
  generation: number;
  unlocked: boolean;
}

/** Never apply an automated result to a reopened vault session or changed draft. */
export function canApplyCloudflareResult(
  origin: CloudflareSession,
  current: CloudflareSession,
  originalRevision: number,
  currentRevision: number,
): boolean {
  return origin.unlocked && current.unlocked && !!origin.workspaceId &&
    origin.workspaceId === current.workspaceId &&
    origin.workspacePath === current.workspacePath &&
    origin.generation === current.generation &&
    originalRevision === currentRevision;
}

export function validR2BucketName(name: string): boolean {
  return name.length >= 3 && name.length <= 63 && /^[a-z0-9][a-z0-9-]*[a-z0-9]$/.test(name);
}

/** An activation link must never turn backend text into an arbitrary navigation. */
export function cloudflareActivationUrl(raw?: string | null): string {
  if (raw) {
    try {
      const url = new URL(raw);
      if (url.protocol === "https:" && url.hostname === "dash.cloudflare.com" && !url.username && !url.password && (!url.port || url.port === "443")) {
        return url.toString();
      }
    } catch { /* Use the documented account chooser below. */ }
  }
  return "https://dash.cloudflare.com/?to=/:account/r2/overview";
}

export function cloudflareStage(phase: string, target: "sync" | "locker"): number {
  if (phase === "failed" || phase === "cancelled") return -1;
  if (["preparing_tools", "authorizing", "selecting_account"].includes(phase)) return 0;
  if (["checking_r2", "awaiting_r2_activation", "creating_bucket", "creating_credentials"].includes(phase)) return 1;
  if (phase === "deploying_service") return 2;
  return target === "locker" ? 3 : 2;
}
