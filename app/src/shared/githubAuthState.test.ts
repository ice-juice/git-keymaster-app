import test from "node:test";
import assert from "node:assert/strict";
import { acceptGitHubAttempt, githubConnectionUsable, mergeOrganizationNames } from "./githubAuthState.ts";

test("late responses cannot revive cancelled or superseded attempts", () => {
  const cancelled = { id: "current", version: 7, phase: "cancelled" };
  assert.equal(acceptGitHubAttempt(cancelled, { id: "old", version: 99, phase: "connected" }, "current"), cancelled);
  assert.equal(acceptGitHubAttempt(cancelled, { id: "current", version: 6, phase: "awaitingUser" }, "current"), cancelled);
  assert.equal(acceptGitHubAttempt(cancelled, { id: "current", version: 8, phase: "connected" }, "current"), cancelled);
});

test("connections from another workspace or OAuth App are never selected implicitly", () => {
  assert.equal(githubConnectionUsable({ bound: false, matchesBuild: true, state: "connected" }), false);
  assert.equal(githubConnectionUsable({ bound: true, matchesBuild: false, state: "connected" }), false);
  assert.equal(githubConnectionUsable({ bound: true, matchesBuild: true, state: "disconnectPending" }), false);
  assert.equal(githubConnectionUsable({ bound: true, matchesBuild: true, state: "savePending" }), false);
  assert.equal(githubConnectionUsable({ bound: true, matchesBuild: true, state: "needsVerification" }), true);
});

test("organization paging preserves manual input and deduplicates across pages", () => {
  const first = mergeOrganizationNames("my-team-*\nExisting", [{ login: "existing" }, { login: "NewOrg" }]);
  const second = mergeOrganizationNames(first, [{ login: "neworg" }, { login: "Other" }]);
  assert.equal(second, "my-team-*\nExisting\nNewOrg\nOther");
});
