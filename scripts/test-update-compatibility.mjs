import assert from "node:assert/strict";
import { test } from "node:test";
import { canonicalManifestPayload, attachManifestSignature } from "./sign-update-manifest.mjs";
import { prepareMacosCompatibility } from "./prepare-update-compatibility.mjs";
import { injectAndroidAarch64, mergeLatestJson } from "./rename-release-assets.mjs";

const doc = {
  version: "1.14.0",
  minimumSystemVersions: { darwin: "14.0" },
  platforms: { "darwin-aarch64": { url: "https://example.invalid/update.tar.gz", signature: "PACKAGE_SIG" } },
};
test("minimum system version is authenticated and survives serialization", () => {
  let signedPayload;
  const result = JSON.parse(attachManifestSignature(JSON.stringify(doc), bytes => {
    signedPayload = bytes.toString("utf8");
    return "TEST_SIGNATURE";
  }));
  assert.equal(signedPayload, "git-keymaster-update-manifest-v2\nversion:1.14.0\nminimumSystemVersion:darwin\t14.0\ndarwin-aarch64\thttps://example.invalid/update.tar.gz\tPACKAGE_SIG");
  assert.equal(result.minimumSystemVersions.darwin, "14.0");
  assert.notEqual(signedPayload, canonicalManifestPayload({ ...doc, minimumSystemVersions: { darwin: "12.0" } }));
});
test("legacy clients cannot accept the new manifest with their old canonical payload", () => {
  const { minimumSystemVersions, ...legacyView } = doc;
  assert.ok(minimumSystemVersions);
  assert.notEqual(canonicalManifestPayload(doc), canonicalManifestPayload(legacyView));
  assert.match(canonicalManifestPayload(legacyView), /^git-keymaster-update-manifest-v1\n/);
});
test("OS policy rejects malformed versions and delimiter injection", () => {
  for (const value of ["", "14.beta", "14.0\nversion:99", "14.0.0.1"]) {
    assert.throws(() => canonicalManifestPayload({ ...doc, minimumSystemVersions: { darwin: value } }));
  }
  assert.throws(() => canonicalManifestPayload({ ...doc, minimumSystemVersions: { "darwin\nplatform": "14.0" } }));
});
test("preparation invalidates old signatures and platform merges preserve the policy", () => {
  const prepared = JSON.parse(prepareMacosCompatibility(JSON.stringify({ ...doc, manifestSignature: "OLD" })));
  assert.equal(prepared.manifestSignature, undefined);
  assert.equal(prepared.minimumSystemVersions.darwin, "14.0");
  const android = injectAndroidAarch64(JSON.stringify(prepared), "v1.14.0", "1.14.0", "APK_SIG");
  assert.equal(JSON.parse(android).minimumSystemVersions.darwin, "14.0");
  const merged = JSON.parse(mergeLatestJson(android, JSON.stringify({ version: "1.14.0", platforms: { "windows-x86_64": { url: "https://example.invalid/a.exe", signature: "WIN" } } })));
  assert.equal(merged.minimumSystemVersions.darwin, "14.0");
  assert.throws(() => prepareMacosCompatibility(JSON.stringify(doc), "13.0"));
});
