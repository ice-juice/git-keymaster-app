export type GhVerification = "notInstalled" | "unsupportedVersion" | "noCredential" | "verifying" | "verified" | "invalidCredential" | "unknownNetwork" | "configError" | "identityConflict" | "unknown";
export type GhAccount = { host: string; login: string | null; active: boolean; source: "environment" | "keyring" | "plaintextFile" | "unknown"; sourceName: string; verification: GhVerification; errorClass: string | null };
export type GhCliStatus = { installed: boolean; loggedIn: boolean; login: string | null; host: string; version: string | null; compatible: boolean; supportedVersions: string[]; verification: GhVerification; accounts: GhAccount[]; savedAccounts: GhAccount[]; savedVerification: GhVerification | null; environmentSource: string | null; configRoot: string | null; errorClass: string | null; checkedAt: number; identityAssurance: "savedIdentity" | "verifiedIdentity" };
export type GhPhase = "preflight" | "starting" | "awaitingAuthorization" | "persisting" | "verifying" | "cancelling" | "cleanupPending" | "succeeded" | "failed" | "expired" | "cancelled" | "externalStateChanged";
export type GhLoginAttempt = { attemptId: string; generation: number; sequence: number; host: string; phase: GhPhase; terminal: boolean; userCode: string | null; verificationUrl: string; startedAt: number; finishedAt: number | null; errorClass: string | null; exitCode: number | null; before: GhCliStatus | null; currentStatus: GhCliStatus | null; diagnostics: string[] };

/** A previous attempt or an out-of-order snapshot cannot resurrect its code or successful result. */
export function acceptGhAttempt(current: GhLoginAttempt | null, incoming: GhLoginAttempt): boolean {
  if (!current) return true;
  if (incoming.generation < current.generation) return false;
  if (incoming.generation > current.generation) return true;
  if (incoming.attemptId !== current.attemptId || incoming.sequence <= current.sequence) return false;
  if (current.phase === "cancelling" && !["cancelling", "cancelled", "externalStateChanged"].includes(incoming.phase)) return false;
  if (current.terminal && !incoming.terminal) return false;
  return true;
}

export function ghDiagnostic(attempt: GhLoginAttempt): string {
  // Deliberately omit account names, configuration paths, code and raw child output.
  return JSON.stringify({ attemptId: attempt.attemptId, generation: attempt.generation, phase: attempt.phase,
    version: attempt.currentStatus?.version ?? attempt.before?.version ?? null,
    errorClass: attempt.errorClass, exitCode: attempt.exitCode, diagnostics: attempt.diagnostics }, null, 2);
}
