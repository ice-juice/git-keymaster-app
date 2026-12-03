import { test } from "node:test";
import assert from "node:assert/strict";
import { acceptSecurityGate, OPEN_SECURITY_GATE } from "./securityGate.ts";

test("new lock immediately closes a previously open gate", () => {
  assert.deepEqual(acceptSecurityGate(OPEN_SECURITY_GATE, { generation: 1, covered: true, locking: true }), { generation: 1, covered: true, locking: true });
});
test("late query or acknowledgement cannot reopen a newer lock", () => {
  const lock = { generation: 3, covered: true, locking: true };
  assert.equal(acceptSecurityGate(lock, { generation: 2, covered: false, locking: false }), lock);
});
test("same-generation late events cannot regress the native gate", () => {
  const covered = { generation: 3, covered: true, locking: false };
  assert.equal(acceptSecurityGate(covered, { generation: 3, covered: true, locking: true }), covered);
  const open = { generation: 3, covered: false, locking: false };
  assert.equal(acceptSecurityGate(open, covered), open);
  assert.equal(acceptSecurityGate(covered, { ...covered }), covered);
});
