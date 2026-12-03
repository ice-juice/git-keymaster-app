/** Public view reconciliation only. OAuth secrets and polling remain native. */
export const terminalGitHubPhases = new Set(["connected", "cancelled", "expired", "denied", "failed"]);

export function acceptGitHubAttempt<T extends { id: string; version: number; phase: string }>(current: T | null, incoming: T, expectedId: string): T | null {
  if (incoming.id !== expectedId) return current;
  if (current?.id === expectedId) {
    if (incoming.version <= current.version) return current;
    if (terminalGitHubPhases.has(current.phase) && incoming.phase !== current.phase) return current;
  }
  return incoming;
}

export function githubConnectionUsable(connection: { bound: boolean; matchesBuild: boolean; state: string }): boolean {
  return connection.bound && connection.matchesBuild && !["needsReconnect", "savePending", "disconnectPending"].includes(connection.state);
}

export function mergeOrganizationNames(existing: string, organizations: readonly { login: string }[]): string {
  const present = new Set(existing.split(/\r?\n/).map((s) => s.trim().toLowerCase()).filter(Boolean));
  const append: string[] = [];
  for (const org of organizations) {
    const key = org.login.trim().toLowerCase();
    if (key && !present.has(key)) { append.push(org.login); present.add(key); }
  }
  return append.length ? [existing.trim(), ...append].filter(Boolean).join("\n") : existing;
}
