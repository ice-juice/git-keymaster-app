export interface SecurityGate {
  generation: number;
  covered: boolean;
  locking: boolean;
}

export const OPEN_SECURITY_GATE: SecurityGate = { generation: 0, covered: false, locking: false };

/** The backend emits locking -> covered -> open for one generation. Ignore
 * older generations and backwards transitions from delayed queries/events. */
export function acceptSecurityGate(current: SecurityGate, incoming: SecurityGate): SecurityGate {
  if (current.generation === incoming.generation && current.covered === incoming.covered && current.locking === incoming.locking) return current;
  if (!Number.isSafeInteger(incoming.generation) || incoming.generation < current.generation) return current;
  if (incoming.generation === current.generation) {
    const phase = (s: SecurityGate) => s.locking ? 0 : s.covered ? 1 : 2;
    if (phase(incoming) < phase(current)) return current;
  }
  return incoming;
}
