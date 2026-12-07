/**
 * 把已公开的 v1.14.1 稳定清单改签为 v1。
 * 1.13.1 只验 `git-keymaster-update-manifest-v1`，v2 文本会被拒绝。
 * 不替换安装包，只覆盖三份清单。
 */
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { buildReleaseNotes } from "./build-release-notes.mjs";
import { canonicalManifestPayload, serializeLatestJson, signLatestJsonText } from "./sign-update-manifest.mjs";
import { fileURLToPath } from "node:url";

const TAG = "v1.14.1";
const REPO = "ice-juice/git-keymaster-app";
const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

function run(command, args) {
  const result = spawnSync(command, args, { encoding: "utf8", maxBuffer: 16 * 1024 * 1024 });
  if (result.error || result.status !== 0) {
    throw new Error(`${command} ${args[0]} failed (${result.status}): ${(result.stderr || result.stdout || result.error?.message || "").trim()}`);
  }
  return result.stdout.trim();
}

const out = fs.mkdtempSync(path.join(os.tmpdir(), "gkm-v1-manifest-"));
run("gh", ["release", "download", TAG, "--repo", REPO, "--pattern", "latest.json", "--dir", out, "--clobber"]);
const current = JSON.parse(fs.readFileSync(path.join(out, "latest.json"), "utf8"));
if (current.version !== "1.14.1") throw new Error(`unexpected manifest version ${current.version}`);
delete current.minimumSystemVersions;
delete current.manifestSignature;
current.notes = buildReleaseNotes("1.14.1", {
  changelog: fs.readFileSync(path.join(ROOT, "CHANGELOG.md"), "utf8"),
  guide: fs.readFileSync(path.join(ROOT, "docs/release-download-guide.md"), "utf8"),
});
const signed = signLatestJsonText(serializeLatestJson(current));
const manifest = JSON.parse(signed);
const payload = canonicalManifestPayload(manifest);
if (!payload.startsWith("git-keymaster-update-manifest-v1\n") || payload.includes("minimumSystemVersion")) {
  throw new Error("stable manifest must stay on the v1 payload 1.13.1 verifies");
}
if (manifest.minimumSystemVersions) throw new Error("minimumSystemVersions must not be published on this stable manifest");
const verifier = process.env.PREVIEW_VERIFIER;
if (!verifier) throw new Error("PREVIEW_VERIFIER is required");
const payloadFile = path.join(out, "manifest-payload.txt");
const signatureFile = path.join(out, "manifest-signature.txt");
fs.writeFileSync(payloadFile, payload);
fs.writeFileSync(signatureFile, manifest.manifestSignature);
run(verifier, [payloadFile, signatureFile]);
for (const name of ["latest.json", "latest-zh-CN.json", "latest-en-US.json"]) {
  fs.writeFileSync(path.join(out, name), signed);
}
run("gh", [
  "release", "upload", TAG, "--repo", REPO, "--clobber",
  path.join(out, "latest.json"),
  path.join(out, "latest-zh-CN.json"),
  path.join(out, "latest-en-US.json"),
]);
console.log("v1.14.1 stable manifest re-signed for v1 clients");
