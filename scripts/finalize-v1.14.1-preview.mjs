// This release only: verify signed assets before publishing, preserving stable Latest.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { buildReleaseNotes } from "./build-release-notes.mjs";
import { canonicalManifestPayload } from "./sign-update-manifest.mjs";
import { fingerprint, normalizeNotes, requireAliases, releaseEndpointFromApiUrl, sha256 } from "./finalize-v1.14.0-preview.mjs";

export const TAG = "v1.14.1";
const REPO = "ice-juice/git-keymaster-app";
const STABLE = "v1.13.1";
const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const OUT = path.join(ROOT, ".finalize-v1.14.1");
const manifests = ["latest.json", "latest-zh-CN.json", "latest-en-US.json"];
export const slots = {
  "windows-x86_64": "Git.Keymaster_1.14.1_x64-setup.exe",
  "darwin-aarch64": "Git.Keymaster.app.tar.gz",
  "darwin-x86_64": "Git.Keymaster.app.tar.gz",
  "darwin-universal": "Git.Keymaster.app.tar.gz",
  "linux-x86_64": "Git.Keymaster_1.14.1_amd64.AppImage",
  "android-aarch64": "Git.Keymaster_1.14.1_arm64-v8a.apk",
};
const signed = [...new Set(Object.values(slots)), "Git.Keymaster_1.14.1_x64.msi"];
const installers = [...signed, "Git.Keymaster_1.14.1_universal.dmg", "Git.Keymaster_1.14.1_amd64.deb", "Git.Keymaster_1.14.1-1.x86_64.rpm"];
const run = (command, args) => {
  const result = spawnSync(command, args, { cwd: ROOT, encoding: "utf8", maxBuffer: 16 * 1024 * 1024 });
  if (result.error || result.status !== 0) throw Error(`${command} ${args[0]} failed (${result.status})`);
  return result.stdout.trim();
};
const api = endpoint => JSON.parse(run("gh", ["api", `repos/${REPO}/${endpoint}`]));
const json = name => JSON.parse(fs.readFileSync(path.join(OUT, name), "utf8"));
const save = (name, value) => fs.writeFileSync(path.join(OUT, name), JSON.stringify(value, null, 2) + "\n");

export function verifyManifest(doc, notes, signatures) {
  assert.equal(doc.version, "1.14.1");
  assert.deepEqual(doc.minimumSystemVersions, { darwin: "14.0" });
  assert.deepEqual(Object.keys(doc.platforms).sort(), Object.keys(slots).sort());
  assert.equal(normalizeNotes(doc.notes), normalizeNotes(notes));
  assert.equal(typeof doc.manifestSignature, "string");
  assert(doc.manifestSignature.trim());
  for (const [key, name] of Object.entries(slots)) {
    assert.equal(doc.platforms[key].url, `https://github.com/${REPO}/releases/download/${TAG}/${name}`);
    assert.equal(doc.platforms[key].signature.trim(), signatures[`${name}.sig`].trim());
    assert(doc.platforms[key].signature.trim());
  }
}

async function main() {
  assert.equal(process.env.GITHUB_ACTIONS, "true");
  assert.equal(process.env.GITHUB_REPOSITORY, REPO);
  assert.equal(process.env.GITHUB_REF, `refs/tags/${TAG}`);
  assert.equal(run("git", ["rev-parse", "HEAD"]), process.env.GITHUB_SHA);
  assert.equal(run("git", ["rev-parse", `${TAG}^{commit}`]), process.env.GITHUB_SHA);
  assert.equal(JSON.parse(fs.readFileSync(path.join(ROOT, "app/src-tauri/tauri.conf.json"))).version, "1.14.1");
  const endpoint = releaseEndpointFromApiUrl(JSON.parse(run("gh", ["release", "view", TAG, "--repo", REPO, "--json", "apiUrl"])).apiUrl);
  const release = api(endpoint);
  assert.equal(release.tag_name, TAG);
  assert.equal(release.draft, true, "Already published or ambiguous prior attempt; inspect before rerunning");
  const stable = api("releases/latest");
  assert.equal(stable.tag_name, STABLE);
  assert.equal(stable.draft, false);
  assert.equal(stable.prerelease, false);
  const notes = normalizeNotes(buildReleaseNotes("1.14.1", {
    changelog: fs.readFileSync(path.join(ROOT, "CHANGELOG.md"), "utf8"),
    guide: fs.readFileSync(path.join(ROOT, "docs/release-download-guide.md"), "utf8"),
  }));
  assert.equal(normalizeNotes(release.body), notes);
  fs.mkdirSync(OUT, { recursive: true });
  const assets = new Map(api(`${endpoint}/assets?per_page=100`).map(a => [a.name, a]));
  const required = [...new Set([...installers, ...signed.map(n => `${n}.sig`), ...manifests])];
  const verified = {};
  for (const name of required) {
    const expected = fingerprint(assets.get(name));
    run("gh", ["release", "download", TAG, "--repo", REPO, "--pattern", name, "--dir", OUT, "--clobber"]);
    const bytes = fs.readFileSync(path.join(OUT, name));
    assert.equal(bytes.length, expected.bytes);
    assert.equal(sha256(bytes), expected.sha256);
    verified[name] = expected;
  }
  const verifier = path.join(ROOT, "scripts/preview-release-verifier/target/debug/preview-release-verifier");
  for (const name of signed) run(verifier, [path.join(OUT, name), path.join(OUT, `${name}.sig`)]);
  requireAliases(manifests.map(name => fs.readFileSync(path.join(OUT, name))));
  const doc = json("latest.json");
  verifyManifest(doc, notes, Object.fromEntries(signed.map(name => [`${name}.sig`, fs.readFileSync(path.join(OUT, `${name}.sig`), "utf8")])));
  fs.writeFileSync(path.join(OUT, "manifest-payload.txt"), canonicalManifestPayload(doc));
  fs.writeFileSync(path.join(OUT, "manifest-signature.txt"), doc.manifestSignature);
  run(verifier, [path.join(OUT, "manifest-payload.txt"), path.join(OUT, "manifest-signature.txt")]);
  const report = { tag: TAG, sourceCommit: process.env.GITHUB_SHA, runId: process.env.GITHUB_RUN_ID,
    releaseId: release.id, stableTag: STABLE, assets: verified, signedPayloadsVerified: signed,
    manifestVerified: true, aliasesIdentical: true, installationTested: false, publication: "validated-draft" };
  save("release-verification.json", report);
  run("gh", ["release", "upload", TAG, path.join(OUT, "release-verification.json"), "--repo", REPO, "--clobber"]);
  const before = api(endpoint);
  assert.equal(before.draft, true);
  assert.equal(normalizeNotes(before.body), notes);
  assert.equal(api("releases/latest").id, stable.id);
  const current = new Map(api(`${endpoint}/assets?per_page=100`).map(a => [a.name, a]));
  for (const name of required) assert.deepEqual(fingerprint(current.get(name)), verified[name]);
  report.publication = "requested";
  save("release-verification.json", report);
  // No retries for an ambiguous publication. A rerun fails the initial draft guard.
  run("gh", ["release", "edit", TAG, "--repo", REPO, "--draft=false", "--prerelease", "--latest=false"]);
  const published = api(endpoint);
  assert.equal(published.draft, false);
  assert.equal(published.prerelease, true);
  assert.equal(api("releases/latest").id, stable.id);
  report.publication = "published-preview";
  report.publishedAt = published.published_at;
  save("release-verification.json", report);
  console.log("v1.14.1 preview published after real package and manifest verification; stable remains v1.13.1");
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) await main();
