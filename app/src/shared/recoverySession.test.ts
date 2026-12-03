import { test } from "node:test";
import assert from "node:assert/strict";
import { RecoverySessionGuard, invalidateRecoverySession, subscribeRecoveryInvalidation } from "./recoverySession.ts";

const open = { unlocked: true, workspaceId: "A", workspacePath: "/synthetic/A" };

test("manual lock revokes a pending recovery even if the vault was already locked", () => {
  const guard = new RecoverySessionGuard();
  const stop = subscribeRecoveryInvalidation(() => guard.invalidate());
  const pending = guard.capture();
  invalidateRecoverySession("manualLock");
  assert.equal(guard.isCurrent(pending), false);
  stop();
});

test("idle lock and workspace replacement invalidate pending plaintext results", () => {
  const guard = new RecoverySessionGuard();
  let pending = guard.capture();
  assert.equal(guard.observe(open, { ...open, unlocked: false }, false), "autoLock");
  assert.equal(guard.isCurrent(pending), false);
  pending = guard.capture();
  assert.equal(guard.observe({ ...open, unlocked: false }, { ...open, unlocked: false, workspaceId: "B" }, false), "workspaceChanged");
  assert.equal(guard.isCurrent(pending), false);
});

test("owned StatePause status refresh is allowed but explicit lock still wins", () => {
  const guard = new RecoverySessionGuard();
  const finish = guard.beginOwnedPause();
  const pending = guard.capture();
  assert.equal(guard.observe(open, { ...open, unlocked: false }, false), null);
  assert.equal(guard.isCurrent(pending), true);
  guard.invalidate();
  assert.equal(guard.isCurrent(pending), false);
  finish(); finish();
  const after = guard.capture();
  guard.observe(open, { ...open, unlocked: false }, false);
  assert.equal(guard.isCurrent(after), false);
});

test("workspace changes and unavailable status are never excused by an owned pause", () => {
  const guard = new RecoverySessionGuard();
  const finish = guard.beginOwnedPause();
  let pending = guard.capture();
  guard.observe(open, { ...open, workspacePath: "/synthetic/B" }, false);
  assert.equal(guard.isCurrent(pending), false);
  pending = guard.capture();
  guard.observe(open, open, true);
  assert.equal(guard.isCurrent(pending), false);
  finish();
});

test("unmount rejects an old callback even after StrictMode remount", () => {
  const guard = new RecoverySessionGuard();
  const pending = guard.capture();
  guard.dispose();
  assert.equal(guard.isCurrent(pending), false);
  guard.mount();
  assert.equal(guard.isCurrent(pending), false);
  assert.equal(guard.isCurrent(guard.capture()), true);
});

test("an old pause completion cannot release the new mount's lease", () => {
  const guard = new RecoverySessionGuard();
  const oldFinish = guard.beginOwnedPause();
  guard.dispose(); guard.mount();
  const newFinish = guard.beginOwnedPause();
  oldFinish();
  const pending = guard.capture();
  assert.equal(guard.observe(open, { ...open, unlocked: false }, false), null);
  assert.equal(guard.isCurrent(pending), true);
  newFinish();
});

test("delayed status refresh of a successful owned pause preserves its recovery code", () => {
  const guard = new RecoverySessionGuard();
  const finish = guard.beginOwnedPause(true);
  const pending = guard.capture();
  finish(true);
  assert.equal(guard.observe(open, { ...open, unlocked: false }, false), null);
  assert.equal(guard.isCurrent(pending), true);
  guard.observe({ ...open, unlocked: false }, open, false);
  guard.observe(open, { ...open, unlocked: false }, false);
  assert.equal(guard.isCurrent(pending), false, "the allowance is not reusable for a later lock");
});

test("explicit lock or failed pause cancels any delayed owned-lock allowance", () => {
  const guard = new RecoverySessionGuard();
  const finish = guard.beginOwnedPause(true); finish(true);
  guard.invalidate();
  const next = guard.capture();
  assert.equal(guard.observe(open, { ...open, unlocked: false }, false), "autoLock");
  assert.equal(guard.isCurrent(next), false);
  const fail = guard.beginOwnedPause(true); fail(false);
  assert.equal(guard.observe(open, { ...open, unlocked: false }, false), "autoLock");
});
