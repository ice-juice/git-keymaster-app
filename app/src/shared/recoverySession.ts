/** Recovery UI outlives App routes. Explicit lock intent must revoke it even
 * when the vault was already locked and a status refresh has no visible delta. */
export type RecoveryInvalidationReason = "manualLock" | "autoLock" | "workspaceChanged" | "statusUnavailable";
type Listener = (reason: RecoveryInvalidationReason) => void;
const listeners = new Set<Listener>();

export function invalidateRecoverySession(reason: RecoveryInvalidationReason): void {
  for (const listener of [...listeners]) listener(reason);
}

export function subscribeRecoveryInvalidation(listener: Listener): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export interface RecoveryVaultSnapshot {
  unlocked: boolean;
  workspaceId: string | null;
  workspacePath: string | null;
}

/** A guard for one mounted recovery surface. Owned StatePause only excuses
 * its own status transition to locked; explicit lock events always revoke. */
export class RecoverySessionGuard {
  private revision = 0;
  private active = true;
  private ownedPauses = new Set<symbol>();
  private expectedOwnedLock = false;

  mount(): void { this.active = true; this.revision += 1; }
  dispose(): void { this.active = false; this.revision += 1; this.ownedPauses.clear(); this.expectedOwnedLock = false; }
  invalidate(): void { this.revision += 1; this.expectedOwnedLock = false; }
  capture(): number { return this.revision; }
  isCurrent(revision: number): boolean { return this.active && revision === this.revision; }
  isMounted(): boolean { return this.active; }

  beginOwnedPause(wasUnlocked = true): (succeeded?: boolean) => void {
    const lease = Symbol("ownedStatePause");
    const revision = this.revision;
    this.ownedPauses.add(lease);
    return (succeeded = false) => {
      if (!this.ownedPauses.delete(lease)) return;
      // A successful native pause may be observed by a later status refresh.
      if (succeeded && wasUnlocked && this.isCurrent(revision)) this.expectedOwnedLock = true;
    };
  }

  observe(previous: RecoveryVaultSnapshot | null, next: RecoveryVaultSnapshot | null, statusUnavailable: boolean): RecoveryInvalidationReason | null {
    if (statusUnavailable) { this.invalidate(); return "statusUnavailable"; }
    if (previous && (!next || previous.workspaceId !== next.workspaceId || previous.workspacePath !== next.workspacePath)) {
      this.invalidate(); return "workspaceChanged";
    }
    if (previous?.unlocked && !next?.unlocked) {
      if (this.ownedPauses.size > 0 || this.expectedOwnedLock) { this.expectedOwnedLock = false; return null; }
      this.invalidate(); return "autoLock";
    }
    if (!previous?.unlocked && next?.unlocked) this.expectedOwnedLock = false;
    return null;
  }
}
