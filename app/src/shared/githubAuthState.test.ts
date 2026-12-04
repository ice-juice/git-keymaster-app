import test from "node:test";
import assert from "node:assert/strict";
import { acceptGitHubAttempt, githubConnectionUsable, identityGitAuth, mergeOrganizationNames } from "./githubAuthState.ts";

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

const alice = { id: "alice-connection", user: { id: "alice" }, bound: true, matchesBuild: true, state: "connected" };
const bob = { ...alice, id: "bob-connection", user: { id: "bob" } };

test("identity credentials prefer OAuth; multiple accounts require an explicit choice", () => {
  assert.equal(identityGitAuth([alice], true).connection, alice);
  assert.equal(identityGitAuth([alice], true).source, "oauth");
  assert.equal(identityGitAuth([alice, bob], true).connection, null);
  assert.equal(identityGitAuth([alice, bob], true, bob.id).connection, bob);
  assert.equal(identityGitAuth([bob], true, alice.id).connection, null, "a removed selection must not silently change accounts");
  assert.equal(identityGitAuth([], true).source, "pat");
  assert.equal(identityGitAuth([], false).source, "none");
});

test("unresolved uploads stay on the original account even when it becomes unusable", () => {
  const pending = { connectionId: alice.id, userId: alice.user.id };
  assert.equal(identityGitAuth([alice, bob], true, bob.id, pending).connection, alice);
  for (const unavailable of [{ ...alice, bound: false }, { ...alice, state: "needsReconnect" }, { ...alice, user: bob.user }]) {
    const result = identityGitAuth([unavailable, bob], true, bob.id, pending);
    assert.equal(result.source, "oauth");
    assert.equal(result.connection, null);
  }
});
