import test from "node:test";
import assert from "node:assert/strict";
import { canApplyCloudflareResult, cloudflareActivationUrl, validR2BucketName } from "./cloudflareUi.ts";

const origin = { workspaceId: "vault-a", workspacePath: "workspace/a", generation: 3, unlocked: true };

test("an automated configuration cannot overwrite edits or cross a vault lock/switch", () => {
  assert.equal(canApplyCloudflareResult(origin, origin, 7, 7), true);
  assert.equal(canApplyCloudflareResult(origin, origin, 7, 8), false, "edited form wins over late provisioning");
  assert.equal(canApplyCloudflareResult(origin, { ...origin, generation: 4 }, 7, 7), false, "reopening the same workspace is a new session");
  assert.equal(canApplyCloudflareResult(origin, { ...origin, unlocked: false }, 7, 7), false);
  assert.equal(canApplyCloudflareResult(origin, { ...origin, workspaceId: "vault-b" }, 7, 7), false);
  assert.equal(canApplyCloudflareResult(origin, { ...origin, workspacePath: "workspace/restored-copy" }, 7, 7), false);
});

test("R2 names reject silent normalization and invalid boundary characters", () => {
  for (const name of ["gkm-sync-20261204", "a-b", "a".repeat(63)]) assert.equal(validR2BucketName(name), true);
  for (const name of ["", "ab", "MyBucket", "bucket_name", "bucket.name", "-bucket", "bucket-", " bucket", "a".repeat(64)]) {
    assert.equal(validR2BucketName(name), false, name);
  }
});

test("R2 activation opens only the Cloudflare dashboard", () => {
  const safe = "https://dash.cloudflare.com/known-account/r2/overview";
  assert.equal(cloudflareActivationUrl(safe), safe);
  const fallback = cloudflareActivationUrl(null);
  for (const raw of ["javascript:alert(1)", "https://dash.cloudflare.com.evil.test/", "https://dash.cloudflare.com@evil.test/", "http://dash.cloudflare.com/", "https://user:secret@dash.cloudflare.com/", "https://dash.cloudflare.com:444/", "not a url"]) {
    assert.equal(cloudflareActivationUrl(raw), fallback);
  }
});
