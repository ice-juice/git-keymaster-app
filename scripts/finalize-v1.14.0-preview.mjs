/** One-off, fixed-release guard and verifier. Mutations require the CI-only publish mode. */
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { buildReleaseNotes } from "./build-release-notes.mjs";
import { canonicalManifestPayload } from "./sign-update-manifest.mjs";

export const REPO = "ice-juice/git-keymaster-app";
export const TAG = "v1.14.0";
export const SOURCE = "676cb5a3d765da8f29cc005e7faa41e1c1379cdf";
export const OVERLAY = "b672f7cdab6b3f55f36956d4c1affe0b055f1d6d";
export const STABLE = "v1.13.1";
export const ORIGINAL_RUN = 47091636424;
export const REPAIR_RUN = 47106561298;
export const REPAIR_JOB = 144253818055;
export const MANIFESTS = ["latest.json", "latest-zh-CN.json", "latest-en-US.json"];
export const PROVENANCE = "windows-v1.14.0-packaging-provenance.json";
export const REPORT = "finalize-v1.14.0-preview-verification.json";
export const SLOTS = {
  "android-aarch64": "Git.Keymaster_1.14.0_arm64-v8a.apk",
  "windows-x86_64": "Git.Keymaster_1.14.0_x64-setup.exe",
  "linux-x86_64": "Git.Keymaster_1.14.0_amd64.AppImage",
  "darwin-aarch64": "Git.Keymaster.app.tar.gz",
  "darwin-x86_64": "Git.Keymaster.app.tar.gz",
  "darwin-universal": "Git.Keymaster.app.tar.gz",
};
const MSI = "Git.Keymaster_1.14.0_x64.msi";
const INSTALLERS = [...new Set([...Object.values(SLOTS), MSI])];
const PAYLOAD_FILES = INSTALLERS.flatMap(name => [name, `${name}.sig`]);
const WINDOWS_FILES = [SLOTS["windows-x86_64"], MSI].flatMap(name => [name, `${name}.sig`]);
const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const OUT = path.join(ROOT, ".finalize-v1.14.0");
const DOWNLOADS = path.join(OUT, "downloads");
const BASE = `https://github.com/${REPO}/releases/download/${TAG}/`;
export const sha256 = bytes => createHash("sha256").update(bytes).digest("hex");
export const normalizeNotes = value => `${String(value || "").replace(/\r\n/g, "\n").trimEnd()}\n`;
const json = file => JSON.parse(fs.readFileSync(file, "utf8"));
const writeJson = (file, data) => fs.writeFileSync(file, `${JSON.stringify(data, null, 2)}\n`);

function run(command, args, options = {}) {
  const result = spawnSync(command, args, { cwd: ROOT, encoding: "utf8", maxBuffer: 16 * 1024 * 1024, ...options });
  if (result.error || result.status !== 0) {
    // Never dump child environments or signing output into diagnostics.
    throw new Error(`${command} ${args.slice(0, 3).join(" ")} failed (exit ${result.status ?? "unavailable"})`);
  }
  return String(result.stdout || "").trim();
}
const api = endpoint => JSON.parse(run("gh", ["api", `repos/${REPO}/${endpoint}`]));

export function releaseEndpointFromApiUrl(apiUrl) {
  const prefix = `https://api.github.com/repos/${REPO}/releases/`;
  assert.equal(typeof apiUrl, "string", "Release API URL is missing");
  assert(apiUrl.startsWith(prefix), "Release API URL must belong to the fixed repository");
  const id = apiUrl.slice(prefix.length);
  assert.match(id, /^[1-9]\d*$/, "Release API URL must end with a numeric release ID only");
  assert(Number.isSafeInteger(Number(id)), "Release ID is out of range");
  return `releases/${id}`;
}

function releaseForFixedTag() {
  // The REST by-tag endpoint can return 404 for an authenticated draft. gh view
  // resolves drafts; validate its API URL before using the full REST by-ID record.
  const locator = JSON.parse(run("gh", ["release", "view", TAG, "--repo", REPO, "--json", "apiUrl"]));
  const endpoint = releaseEndpointFromApiUrl(locator.apiUrl);
  const release = api(endpoint);
  assert.equal(release.id, Number(endpoint.slice("releases/".length)));
  assert.equal(release.tag_name, TAG, "Resolved release must retain the fixed tag");
  return release;
}

export function requireReleaseState(release, latest, published = false) {
  assert.equal(release.tag_name, TAG, "Unexpected release tag");
  assert.equal(release.draft, !published, "Unexpected draft state; do not retry publication blindly");
  if (published) assert.equal(release.prerelease, true, "Release must remain a prerelease");
  assert.equal(latest.tag_name, STABLE, "Stable Latest must remain v1.13.1");
  assert.equal(latest.draft, false);
  assert.equal(latest.prerelease, false);
}

function requireContext() {
  assert.equal(process.env.GITHUB_ACTIONS, "true", "Finalization can run only in GitHub Actions");
  assert.equal(process.env.GITHUB_REPOSITORY, REPO);
  assert.equal(process.env.GITHUB_REF, "refs/heads/release");
  assert.match(process.env.GITHUB_SHA || "", /^[0-9a-f]{40}$/);
  assert.equal(run("git", ["rev-parse", "HEAD"]), process.env.GITHUB_SHA);
  assert.equal(run("git", ["rev-parse", `${TAG}^{commit}`]), SOURCE);
  run("git", ["merge-base", "--is-ancestor", SOURCE, OVERLAY]);
  run("git", ["merge-base", "--is-ancestor", OVERLAY, "HEAD"]);
  const original = JSON.parse(run("git", ["show", `${SOURCE}:app/src-tauri/tauri.conf.json`]));
  const current = json(path.join(ROOT, "app/src-tauri/tauri.conf.json"));
  assert.equal(current.version, "1.14.0");
  assert.equal(current.identifier, original.identifier);
  assert.equal(current.plugins.updater.pubkey, original.plugins.updater.pubkey);
  assert.equal(current.bundle.macOS.minimumSystemVersion, "14.0");
  assert.equal(run("git", ["show", `${SOURCE}:app/src-tauri/src/update/minisign.rs`]),
    fs.readFileSync(path.join(ROOT, "app/src-tauri/src/update/minisign.rs"), "utf8").replace(/\r\n/g, "\n").trim());
}

function requireCompletedWriters() {
  const original = api(`actions/runs/${ORIGINAL_RUN}`);
  const repair = api(`actions/runs/${REPAIR_RUN}`);
  assert.equal(original.status, "completed", "Original release run is still writing assets");
  assert.equal(original.head_sha, SOURCE);
  assert.equal(repair.status, "completed", "Windows repair is still writing assets");
  assert.equal(repair.conclusion, "success");
  assert.equal(repair.head_sha, OVERLAY);
  const job = api(`actions/jobs/${REPAIR_JOB}`);
  assert.equal(job.run_id, REPAIR_RUN);
  assert.equal(job.status, "completed");
  assert.equal(job.conclusion, "success");
  // Also reject queued/in-progress reruns, including manually started release writers.
  for (const workflow of ["release.yml", "repair-windows-1.14.0.yml"]) {
    const runs = api(`actions/workflows/${workflow}/runs?per_page=100`).workflow_runs;
    assert(!runs.some(item => item.status !== "completed" &&
      (item.head_sha === SOURCE || item.head_sha === OVERLAY || item.head_branch === "release" || item.head_branch === TAG)),
    `Another ${workflow} writer is active`);
  }
}

function guard() {
  requireContext();
  requireCompletedWriters();
  const release = releaseForFixedTag();
  const latest = api("releases/latest");
  requireReleaseState(release, latest);
  return { release, latest };
}

function assetsFor(release) {
  const pages = JSON.parse(run("gh", ["api", "--paginate", "--slurp", `repos/${REPO}/releases/${release.id}/assets?per_page=100`]));
  const entries = pages.flat();
  assert.equal(new Set(entries.map(item => item.name)).size, entries.length, "Duplicate release assets");
  return new Map(entries.map(item => [item.name, item]));
}

export function fingerprint(asset) {
  assert(asset && asset.state === "uploaded", "Required asset is missing or incomplete");
  assert.match(asset.digest || "", /^sha256:[0-9a-f]{64}$/, "Missing GitHub asset SHA-256");
  return { id: asset.id, bytes: asset.size, sha256: asset.digest.slice(7), updatedAt: asset.updated_at };
}

function download(name, assets) {
  const expected = fingerprint(assets.get(name));
  run("gh", ["release", "download", TAG, "--repo", REPO, "--pattern", name, "--dir", DOWNLOADS, "--clobber"]);
  const bytes = fs.readFileSync(path.join(DOWNLOADS, name));
  assert.equal(bytes.length, expected.bytes, `Asset size changed: ${name}`);
  assert.equal(sha256(bytes), expected.sha256, `GitHub asset digest mismatch: ${name}`);
  return bytes;
}

function verifySignature(file, signatureFile) {
  const executable = path.join(ROOT, "scripts/preview-release-verifier/target/debug", process.platform === "win32" ? "preview-release-verifier.exe" : "preview-release-verifier");
  run(executable, [file, signatureFile]);
}

export function requireProvenance(provenance, readFile) {
  assert.equal(provenance.tag, TAG);
  assert.equal(provenance.sourceCommit, SOURCE);
  assert.equal(provenance.packagingOverlayCommit, OVERLAY);
  assert.equal(provenance.oauthClientId, "");
  assert.equal(provenance.runUrl, `https://github.com/${REPO}/actions/runs/${REPAIR_RUN}`);
  assert.equal(provenance.installedOrExecuted, false);
  assert.deepEqual(provenance.msi, { productName: "御钥师", language: 1033, codepage: 936, summaryCodepage: 936 });
  assert.equal(provenance.payloads.nsis.bundleType, "NSS");
  assert.equal(provenance.payloads.msi.bundleType, "MSI");
  assert.match(provenance.payloads.nsis.normalizedSha256, /^[0-9a-f]{64}$/);
  assert.equal(provenance.payloads.nsis.normalizedSha256, provenance.payloads.msi.normalizedSha256);
  assert.deepEqual(provenance.assets.map(item => item.name).sort(), [...WINDOWS_FILES].sort());
  for (const item of provenance.assets) {
    const bytes = readFile(item.name);
    assert.equal(bytes.length, item.bytes, `Windows provenance size mismatch: ${item.name}`);
    assert.equal(sha256(bytes), item.sha256, `Windows provenance hash mismatch: ${item.name}`);
  }
}

export function requireManifest(manifest, notes, readSignature) {
  assert.equal(manifest.version, "1.14.0");
  assert.deepEqual(Object.keys(manifest.platforms).sort(), Object.keys(SLOTS).sort(), "Exactly six platform slots are required");
  assert.deepEqual(manifest.minimumSystemVersions, { darwin: "14.0" });
  assert.equal(normalizeNotes(manifest.notes), normalizeNotes(notes), "Manifest notes differ from canonical notes");
  assert.equal(typeof manifest.manifestSignature, "string");
  assert(manifest.manifestSignature.trim(), "Missing manifest signature");
  for (const [platform, name] of Object.entries(SLOTS)) {
    const entry = manifest.platforms[platform];
    assert.equal(entry.url, BASE + name, `Noncanonical or cross-tag URL for ${platform}`);
    assert.equal(entry.signature.trim(), readSignature(`${name}.sig`).trim(), `Package signature mismatch for ${platform}`);
    assert(entry.signature.trim(), `Empty signature for ${platform}`);
  }
}

export function requireAliases(buffers) {
  assert.equal(buffers.length, 3);
  assert(buffers.slice(1).every(bytes => bytes.equals(buffers[0])), "All three manifests must be byte-identical");
}

function notesFromSource() {
  return normalizeNotes(buildReleaseNotes("1.14.0", {
    changelog: fs.readFileSync(path.join(ROOT, "CHANGELOG.md"), "utf8"),
    guide: fs.readFileSync(path.join(ROOT, "docs/release-download-guide.md"), "utf8"),
  }));
}

function prepare() {
  const { release, latest } = guard();
  fs.mkdirSync(DOWNLOADS, { recursive: true });
  const notes = notesFromSource();
  assert.equal(normalizeNotes(release.body), notes, "Draft web notes differ; review before signing");
  fs.writeFileSync(path.join(OUT, "release-notes.md"), notes);
  const assets = assetsFor(release);
  for (const name of [...PAYLOAD_FILES, PROVENANCE, ...MANIFESTS]) download(name, assets);
  requireProvenance(json(path.join(DOWNLOADS, PROVENANCE)), name => fs.readFileSync(path.join(DOWNLOADS, name)));
  for (const name of INSTALLERS) verifySignature(path.join(DOWNLOADS, name), path.join(DOWNLOADS, `${name}.sig`));
  for (const name of MANIFESTS) {
    const manifest = json(path.join(DOWNLOADS, name));
    assert.equal(manifest.version, "1.14.0");
    assert.equal(normalizeNotes(manifest.notes), notes, `Existing ${name} notes differ; pin preserves them`);
  }
  writeJson(path.join(OUT, "preflight.json"), {
    releaseId: release.id, stableReleaseId: latest.id, finalizerSha: process.env.GITHUB_SHA,
    originalRun: ORIGINAL_RUN, repairRun: REPAIR_RUN, repairJob: REPAIR_JOB,
    notesSha256: sha256(notes),
    immutableAssets: Object.fromEntries([...PAYLOAD_FILES, PROVENANCE].map(name => [name, fingerprint(assets.get(name))])),
    packageSignaturesVerified: INSTALLERS,
  });
  console.log("Preflight passed: fixed sources, completed writers, Windows provenance, five signed payloads and canonical notes");
}

function requireUnchanged(snapshot, assets) {
  for (const [name, expected] of Object.entries(snapshot)) {
    assert.deepEqual(fingerprint(assets.get(name)), expected, `Asset changed after verification: ${name}`);
  }
}

function validate() {
  const { release, latest } = guard();
  const preflight = json(path.join(OUT, "preflight.json"));
  assert.equal(preflight.releaseId, release.id);
  assert.equal(preflight.stableReleaseId, latest.id);
  assert.equal(preflight.finalizerSha, process.env.GITHUB_SHA);
  const assets = assetsFor(release);
  requireUnchanged(preflight.immutableAssets, assets);
  const notes = notesFromSource();
  assert.equal(sha256(notes), preflight.notesSha256);
  assert.equal(normalizeNotes(release.body), notes);
  const buffers = MANIFESTS.map(name => download(name, assets));
  requireAliases(buffers);
  const manifest = JSON.parse(buffers[0].toString("utf8"));
  requireManifest(manifest, notes, name => fs.readFileSync(path.join(DOWNLOADS, name), "utf8"));
  const payloadFile = path.join(OUT, "manifest-payload.txt");
  const signatureFile = path.join(OUT, "manifest-signature.txt");
  fs.writeFileSync(payloadFile, canonicalManifestPayload(manifest));
  fs.writeFileSync(signatureFile, manifest.manifestSignature);
  verifySignature(payloadFile, signatureFile);
  const report = {
    tag: TAG, sourceCommit: SOURCE, windowsOverlayCommit: OVERLAY, finalizerSha: process.env.GITHUB_SHA,
    runUrl: `https://github.com/${REPO}/actions/runs/${process.env.GITHUB_RUN_ID}`,
    originalRun: ORIGINAL_RUN, repairRun: REPAIR_RUN, repairJob: REPAIR_JOB,
    checkedAt: new Date().toISOString(), releaseId: release.id, stableReleaseId: latest.id,
    notesSha256: sha256(notes), aliasesByteIdentical: true, manifestSignatureVerified: true,
    minimumSystemVersions: manifest.minimumSystemVersions,
    platformSlots: Object.entries(SLOTS).map(([platform, name]) => ({
      platform, asset: name, url: manifest.platforms[platform].url,
      sha256: preflight.immutableAssets[name].sha256,
      signatureAssetSha256: preflight.immutableAssets[`${name}.sig`].sha256, signatureVerified: true,
    })),
    verifiedInstallerCount: INSTALLERS.length,
    assets: { ...preflight.immutableAssets, ...Object.fromEntries(MANIFESTS.map(name => [name, fingerprint(assets.get(name))])) },
    publication: { status: "validated-draft", draft: true, stableLatest: latest.tag_name },
    installedOrExecuted: false,
  };
  writeJson(path.join(OUT, REPORT), report);
  console.log("All publication gates passed: six slots, signed manifest/payloads, darwin 14.0, fixed URLs, notes and aliases");
}

async function readPublicState() {
  // No Authorization header: verify the published prerelease is publicly visible.
  for (let attempt = 0; attempt < 6; attempt++) {
    const get = async endpoint => {
      const response = await fetch(`https://api.github.com/repos/${REPO}/${endpoint}`, {
        headers: { Accept: "application/vnd.github+json", "Cache-Control": "no-cache", "User-Agent": "git-keymaster-preview-verifier" },
        signal: AbortSignal.timeout(15000),
      });
      if (!response.ok) throw Object.assign(new Error(`Public GitHub state returned ${response.status}`), { status: response.status });
      return response.json();
    };
    try {
      const [release, latest] = await Promise.all([get(`releases/tags/${TAG}`), get("releases/latest")]);
      requireReleaseState(release, latest, true);
      return { release, latest, mode: "anonymous-rest" };
    } catch (error) {
      if ([403, 429].includes(error.status)) {
        // Shared runner IPs can exhaust anonymous REST quota. Authenticated state was
        // already checked; public HTML proves visibility and the stable redirect only.
        const base = `https://github.com/${REPO}/releases`;
        const [tagPage, latestPage] = await Promise.all([
          fetch(`${base}/tag/${TAG}`, { signal: AbortSignal.timeout(15000) }),
          fetch(`${base}/latest`, { signal: AbortSignal.timeout(15000) }),
        ]);
        assert.equal(tagPage.status, 200, "Published tag page must be publicly readable");
        assert.equal(tagPage.url, `${base}/tag/${TAG}`);
        assert.equal(latestPage.status, 200);
        assert.equal(latestPage.url, `${base}/tag/${STABLE}`, "Public Latest redirect changed");
        return { mode: "anonymous-html-after-rest-403-or-429", restStatus: error.status };
      }
      if (attempt === 5) throw error;
      await new Promise(resolve => setTimeout(resolve, 5000));
    }
  }
}

async function publish() {
  const reportFile = path.join(OUT, REPORT);
  const report = json(reportFile);
  assert.equal(report.finalizerSha, process.env.GITHUB_SHA);
  assert.equal(report.publication.status, "validated-draft");
  const before = guard();
  assert.equal(before.release.id, report.releaseId);
  assert.equal(before.latest.id, report.stableReleaseId);
  requireUnchanged(report.assets, assetsFor(before.release));
  const notes = fs.readFileSync(path.join(OUT, "release-notes.md"), "utf8");
  assert.equal(sha256(notes), report.notesSha256);
  assert.equal(notesFromSource(), notes);
  assert.equal(normalizeNotes(before.release.body), notes);
  // Leave the successful prepublication evidence on the draft before changing its state.
  run("gh", ["release", "upload", TAG, reportFile, "--repo", REPO, "--clobber"]);
  const finalGuard = guard();
  assert.equal(finalGuard.release.id, report.releaseId);
  requireUnchanged(report.assets, assetsFor(finalGuard.release));
  report.publication = { status: "requested", stableLatest: STABLE };
  writeJson(reportFile, report);
  try {
    // The only publication command. Never retry an ambiguous response automatically.
    run("gh", ["release", "edit", TAG, "--repo", REPO, "--draft=false", "--prerelease", "--latest=false", "--notes-file", path.join(OUT, "release-notes.md")]);
    const release = releaseForFixedTag();
    const latest = api("releases/latest");
    requireReleaseState(release, latest, true);
    assert.equal(release.id, report.releaseId);
    assert.equal(latest.id, report.stableReleaseId);
    assert.equal(normalizeNotes(release.body), notes);
    requireUnchanged(report.assets, assetsFor(release));
    report.publication = { status: "published-preview", draft: false, prerelease: true, stableLatest: STABLE,
      publishedAt: release.published_at, authenticatedReadVerified: true, publicReadVerified: false };
    writeJson(reportFile, report);
    const publicState = await readPublicState();
    if (publicState.mode === "anonymous-rest") {
      assert.equal(publicState.release.id, report.releaseId);
      assert.equal(publicState.latest.id, report.stableReleaseId);
      assert.equal(normalizeNotes(publicState.release.body), notes);
    }
    report.publication = { ...report.publication, publicReadVerified: true, publicReadMode: publicState.mode,
      ...(publicState.restStatus ? { anonymousRestStatus: publicState.restStatus } : {}), checkedAt: new Date().toISOString() };
    report.evidenceAttachment = { status: "final-upload-planned" };
    writeJson(reportFile, report);
    if (release.immutable) {
      report.evidenceAttachment = { status: "prepublication-report-retained", reason: "immutable-release", finalStateInCiArtifact: true };
      writeJson(reportFile, report);
    } else {
      try {
        run("gh", ["release", "upload", TAG, reportFile, "--repo", REPO, "--clobber"]);
        const uploaded = fingerprint(assetsFor(release).get(REPORT));
        assert.equal(uploaded.sha256, sha256(fs.readFileSync(reportFile)));
        writeJson(path.join(OUT, "evidence-upload.json"), { name: REPORT, status: "uploaded-final-state", ...uploaded });
      } catch (error) {
        if (!releaseForFixedTag().immutable) throw error;
        report.evidenceAttachment = { status: "prepublication-report-retained", reason: "immutable-release", finalStateInCiArtifact: true };
        writeJson(reportFile, report);
      }
    }
    console.log("Published v1.14.0 as prerelease; public state verified; stable Latest remains v1.13.1");
  } catch (error) {
    report.publication = { ...report.publication, verificationError: String(error.message), manualInspectionRequired: true };
    writeJson(reportFile, report);
    throw error;
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const mode = process.argv[2];
  if (mode === "guard") guard();
  else if (mode === "prepare") prepare();
  else if (mode === "validate") validate();
  else if (mode === "publish") await publish();
  else throw new Error("Expected guard, prepare, validate or publish; no tag or target inputs are accepted");
}
