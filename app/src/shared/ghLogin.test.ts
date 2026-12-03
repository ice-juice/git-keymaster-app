import assert from "node:assert/strict";
import test from "node:test";
import { acceptGhAttempt, ghDiagnostic, type GhLoginAttempt } from "./ghLogin.ts";
function attempt(overrides: Partial<GhLoginAttempt> = {}): GhLoginAttempt {
  return { attemptId: "a", generation: 1, sequence: 2, host: "github.com", phase: "awaitingAuthorization", terminal: false,
    userCode: "ABCD-1234", verificationUrl: "https://github.com/login/device", startedAt: 1, finishedAt: null,
    errorClass: null, exitCode: null, before: null, currentStatus: null, diagnostics: ["preflight:started"], ...overrides };
}
test("cancel rejects a late success and code resurrection", () => {
  const cancelled = attempt({ phase: "cancelling", sequence: 5, userCode: null });
  assert.equal(acceptGhAttempt(cancelled, attempt({ phase: "succeeded", sequence: 6, terminal: true })), false);
  assert.equal(acceptGhAttempt(cancelled, attempt({ phase: "awaitingAuthorization", sequence: 4 })), false);
  assert.equal(acceptGhAttempt(cancelled, attempt({ phase: "externalStateChanged", sequence: 6, terminal: true })), true);
});
test("retry owns a new generation; stale cancel and old events cannot replace it", () => {
  const retry = attempt({ attemptId: "b", generation: 2 });
  assert.equal(acceptGhAttempt(retry, attempt({ phase: "cancelled", sequence: 99, terminal: true })), false);
  assert.equal(acceptGhAttempt(retry, attempt({ attemptId: "c", generation: 2, sequence: 9 })), false);
  assert.equal(acceptGhAttempt(attempt(), retry), true);
});
test("diagnostics exclude public authorization code and account context", () => {
  const text = ghDiagnostic(attempt());
  assert.equal(text.includes("ABCD-1234"), false);
  assert.equal(text.includes("verificationUrl"), false);
  assert.match(text, /preflight:started/);
});
