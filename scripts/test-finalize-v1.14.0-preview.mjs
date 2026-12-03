import assert from "node:assert/strict";
import test from "node:test";
import {
  REPO, TAG, SOURCE, OVERLAY, STABLE, REPAIR_RUN, SLOTS, sha256,
  requireReleaseState, requireManifest, requireAliases, requireProvenance, fingerprint, normalizeNotes, releaseEndpointFromApiUrl,
} from "./finalize-v1.14.0-preview.mjs";

const notes = "### 修复问题\n- 预览版本\n";
test("draft locator accepts only the fixed repository API and a numeric release ID", () => {
  const valid = `https://api.github.com/repos/${REPO}/releases/467630222`;
  assert.equal(releaseEndpointFromApiUrl(valid), "releases/467630222");
  for (const value of [
    undefined, "", valid.replace("api.github.com", "github.com"), valid.replace("https:", "http:"),
    valid.replace(REPO, "other/repository"), `${valid}?x=1`, `${valid}#fragment`, `${valid}/assets`,
    valid.replace("467630222", TAG), valid.replace("467630222", "0"),
    valid.replace("467630222", "9007199254740993"), valid.replace("api.github.com", "api.github.com.evil.invalid"),
  ]) assert.throws(() => releaseEndpointFromApiUrl(value));
});

const sig = name => `synthetic-signature:${name}`;
const manifest = () => ({
  version: "1.14.0", notes, minimumSystemVersions: { darwin: "14.0" }, manifestSignature: "synthetic-manifest-signature",
  platforms: Object.fromEntries(Object.entries(SLOTS).map(([key, name]) => [key, {
    url: `https://github.com/${REPO}/releases/download/${TAG}/${name}`, signature: sig(`${name}.sig`),
  }])),
});

test("web body without trailing newline, CRLF and trailing spaces normalize equally", () => {
  for (const value of [notes, notes.trimEnd(), notes.replaceAll("\n", "\r\n"), `${notes}  \n\t`]) {
    assert.equal(normalizeNotes(value), notes);
  }
});

test("accept six canonical slots; fail closed on URL, signature, floor, notes or slot changes", () => {
  requireManifest(manifest(), notes.trimEnd(), sig);
  for (const mutate of [
    data => { data.platforms["windows-x86_64"].url = data.platforms["windows-x86_64"].url.replace(TAG, STABLE); },
    data => { data.platforms["darwin-aarch64"].signature = "different"; },
    data => { data.minimumSystemVersions.darwin = "13.0"; },
    data => { data.notes = "unreviewed notes"; },
    data => { delete data.platforms["darwin-universal"]; },
    data => { data.platforms["extra-slot"] = data.platforms["linux-x86_64"]; },
    data => { data.manifestSignature = ""; },
  ]) {
    const data = manifest(); mutate(data);
    assert.throws(() => requireManifest(data, notes, sig));
  }
});

test("aliases require byte identity, including whitespace", () => {
  requireAliases([Buffer.from("same"), Buffer.from("same"), Buffer.from("same")]);
  assert.throws(() => requireAliases([Buffer.from("same"), Buffer.from("same\n"), Buffer.from("same")]));
});

test("publication state requires prerelease and unchanged stable Latest", () => {
  const release = { tag_name: TAG, draft: true, prerelease: true };
  const latest = { tag_name: STABLE, draft: false, prerelease: false };
  requireReleaseState(release, latest);
  requireReleaseState({ ...release, draft: false }, latest, true);
  assert.throws(() => requireReleaseState({ ...release, draft: false, prerelease: false }, latest, true));
  assert.throws(() => requireReleaseState(release, { ...latest, tag_name: TAG }));
  assert.throws(() => requireReleaseState({ ...release, draft: false }, latest));
});

test("Windows provenance binds fixed source, overlay, run and four actual asset hashes", () => {
  const read = name => Buffer.from(`synthetic:${name}`);
  const files = [SLOTS["windows-x86_64"], "Git.Keymaster_1.14.0_x64.msi"].flatMap(name => [name, `${name}.sig`]);
  const provenance = {
    tag: TAG, sourceCommit: SOURCE, packagingOverlayCommit: OVERLAY, oauthClientId: "",
    runUrl: `https://github.com/${REPO}/actions/runs/${REPAIR_RUN}`, installedOrExecuted: false,
    msi: { productName: "御钥师", language: 1033, codepage: 936, summaryCodepage: 936 },
    payloads: { nsis: { bundleType: "NSS", normalizedSha256: "a".repeat(64) }, msi: { bundleType: "MSI", normalizedSha256: "a".repeat(64) } },
    assets: files.map(name => ({ name, bytes: read(name).length, sha256: sha256(read(name)) })),
  };
  requireProvenance(provenance, read);
  assert.throws(() => requireProvenance({ ...provenance, packagingOverlayCommit: SOURCE }, read));
  assert.throws(() => requireProvenance(provenance, name => Buffer.concat([read(name), Buffer.from("tamper")])));
});

test("asset fingerprint requires uploaded state and a real SHA-256 field", () => {
  const asset = { id: 1, state: "uploaded", size: 8, digest: `sha256:${"b".repeat(64)}`, updated_at: "2026-12-03" };
  assert.equal(fingerprint(asset).sha256, "b".repeat(64));
  assert.throws(() => fingerprint({ ...asset, digest: null }));
  assert.throws(() => fingerprint({ ...asset, state: "new" }));
});
