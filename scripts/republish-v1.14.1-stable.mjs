/**
 * 用已验证的 v1.14.1 构建产物重新建立 GitHub Release，并标为稳定 Latest。
 * 安装包必须与 2026-12-05 的验收哈希一致。更新清单用同一把应用公钥对应的私钥重签。
 * 用法：node scripts/republish-v1.14.1-stable.mjs <artifact-dir> <output-dir>
 */
import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { buildReleaseNotes } from "./build-release-notes.mjs";
import { canonicalManifestPayload, serializeLatestJson, signFileWithTauri, signLatestJsonText } from "./sign-update-manifest.mjs";

const TAG = "v1.14.1";
const COMMIT = "4ba6e34faa9a62d5c74a24935d2e69a8770fbfee";
const REPO = "ice-juice/git-keymaster-app";
const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const expected = {
  "Git.Keymaster_1.14.1_x64-setup.exe": ["b57c23f0239c9b7bccdc71e4e0ad6ab2c202bafc549f43baa5a0af644f49f3f9", 8247755],
  "Git.Keymaster_1.14.1_x64-setup.exe.sig": ["4ce424136fd5c22b1f54eb4c439a6c4d07fdb3233a9ea4fe8d253bfdffd60819", 420],
  "Git.Keymaster.app.tar.gz": ["bcd57a49ac75ad765db734f61564632a093c41488a46a1bc99a196cd3ddd343a", 23525836],
  "Git.Keymaster.app.tar.gz.sig": ["e1417580b5216d410ff2085604b7b2c9ac5f7af363a22fbcb44a3058875f3070", 408],
  "Git.Keymaster_1.14.1_amd64.AppImage": ["22b9ec9063cea1290b0c9af2961775b2294f5cd00d73c183e6ae32d746099d85", 89713144],
  "Git.Keymaster_1.14.1_amd64.AppImage.sig": ["9c5ff0105471df84a34d17b7274b2932e20db3db48dd6d4747aa62d8c248ebb2", 424],
  "Git.Keymaster_1.14.1_arm64-v8a.apk": ["5ca37fa2df0965459a8b974a82cfbec999a1038438b919a61ed9316b183fe22e", 35280381],
  "Git.Keymaster_1.14.1_x64.msi": ["c935405a166f66fb7937af6200c4f16d2faeec11237daf47c46c128c5ab59ff8", 11653120],
  "Git.Keymaster_1.14.1_x64.msi.sig": ["f7e523384eba58de6e53fcdaf994329b97635d3e13a437d63e3447caefa06c77", 420],
  "Git.Keymaster_1.14.1_universal.dmg": ["ae1764b5388208a563714476ca27d98a7a6fb7814fece9b8e89ad593924e5db8", 23721625],
  "Git.Keymaster_1.14.1_amd64.deb": ["17a6e945f81a321a6b2bece6af9de89a2e0c9ce5267ec04b43468f5c478e9b0c", 12549004],
  "Git.Keymaster_1.14.1-1.x86_64.rpm": ["3b3cdbf4b0c15489cd08718b1aadf51907b34bca966a495e7ff8a8a83dc1de9b", 12549126],
};
const slots = {
  "windows-x86_64": "Git.Keymaster_1.14.1_x64-setup.exe",
  "darwin-aarch64": "Git.Keymaster.app.tar.gz",
  "darwin-x86_64": "Git.Keymaster.app.tar.gz",
  "darwin-universal": "Git.Keymaster.app.tar.gz",
  "linux-x86_64": "Git.Keymaster_1.14.1_amd64.AppImage",
  "android-aarch64": "Git.Keymaster_1.14.1_arm64-v8a.apk",
};

function run(command, args) {
  const result = spawnSync(command, args, { encoding: "utf8", maxBuffer: 32 * 1024 * 1024 });
  if (result.error || result.status !== 0) {
    throw new Error(`${command} ${args[0]} failed (${result.status}): ${(result.stderr || result.stdout || result.error?.message || "").trim()}`);
  }
  return result.stdout.trim();
}

function walk(dir, out = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walk(full, out);
    else out.push(full);
  }
  return out;
}

function sha256(file) {
  return crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");
}

const artifactDir = process.argv[2];
const outputDir = process.argv[3];
if (!artifactDir || !outputDir) {
  throw new Error("usage: node scripts/republish-v1.14.1-stable.mjs <artifact-dir> <output-dir>");
}
try {
  run("gh", ["release", "view", TAG, "--repo", REPO, "--json", "isDraft"]);
  throw new Error(`${TAG} release already exists`);
} catch (error) {
  if (!/release not found|HTTP 404|Not Found/i.test(String(error.message))) throw error;
}

const found = new Map();
for (const file of walk(artifactDir)) {
  const name = path.basename(file);
  if (!expected[name] || found.has(name)) continue;
  const [hash, bytes] = expected[name];
  const stat = fs.statSync(file);
  if (stat.size !== bytes || sha256(file) !== hash) {
    throw new Error(`${name} does not match the verified 1.14.1 artifact`);
  }
  found.set(name, file);
}
for (const name of Object.keys(expected)) {
  if (!found.has(name)) throw new Error(`missing verified artifact ${name}`);
}

fs.mkdirSync(outputDir, { recursive: true });
for (const [name, file] of found) fs.copyFileSync(file, path.join(outputDir, name));
const apk = path.join(outputDir, "Git.Keymaster_1.14.1_arm64-v8a.apk");
const apkSignature = signFileWithTauri(apk);
if (!fs.existsSync(`${apk}.sig`)) throw new Error("APK signature was not written");

const notes = buildReleaseNotes("1.14.1", {
  changelog: fs.readFileSync(path.join(ROOT, "CHANGELOG.md"), "utf8"),
  guide: fs.readFileSync(path.join(ROOT, "docs/release-download-guide.md"), "utf8"),
});
const signatureFor = name => fs.readFileSync(path.join(outputDir, `${name}.sig`), "utf8").trim();
const urlFor = name => `https://github.com/${REPO}/releases/download/${TAG}/${name}`;
const platforms = {};
for (const [key, name] of Object.entries(slots)) {
  platforms[key] = { signature: signatureFor(name), url: urlFor(name) };
}
if (platforms["android-aarch64"].signature !== apkSignature.trim()) {
  throw new Error("APK signature embedded in the manifest does not match the signature file");
}
const signed = signLatestJsonText(serializeLatestJson({
  version: "1.14.1",
  notes,
  pub_date: "2026-12-05T20:11:33Z",
  platforms,
  minimumSystemVersions: { darwin: "14.0" },
}));
const manifest = JSON.parse(signed);
if (manifest.version !== "1.14.1" || manifest.minimumSystemVersions?.darwin !== "14.0") {
  throw new Error("manifest version or macOS floor changed");
}
for (const name of ["latest.json", "latest-zh-CN.json", "latest-en-US.json"]) {
  fs.writeFileSync(path.join(outputDir, name), signed);
}
fs.writeFileSync(path.join(outputDir, "release-notes.md"), notes);

const verifier = process.env.PREVIEW_VERIFIER;
if (!verifier) throw new Error("PREVIEW_VERIFIER is required");
for (const name of [...new Set(Object.values(slots)), "Git.Keymaster_1.14.1_x64.msi"]) {
  run(verifier, [path.join(outputDir, name), path.join(outputDir, `${name}.sig`)]);
}
const payload = path.join(outputDir, "manifest-payload.txt");
const payloadSignature = path.join(outputDir, "manifest-signature.txt");
fs.writeFileSync(payload, canonicalManifestPayload(manifest));
fs.writeFileSync(payloadSignature, manifest.manifestSignature);
run(verifier, [payload, payloadSignature]);

const uploads = [...Object.keys(expected), "Git.Keymaster_1.14.1_arm64-v8a.apk.sig", "latest.json", "latest-zh-CN.json", "latest-en-US.json"];
run("gh", [
  "release", "create", TAG,
  "--repo", REPO,
  "--title", "Git Keymaster v1.14.1",
  "--notes-file", path.join(outputDir, "release-notes.md"),
  "--verify-tag",
  "--latest",
  ...uploads.map(name => path.join(outputDir, name)),
]);
const release = JSON.parse(run("gh", ["release", "view", TAG, "--repo", REPO, "--json", "isDraft,isPrerelease,tagName"]));
const taggedCommit = run("gh", ["api", `repos/${REPO}/commits/${TAG}`, "--jq", ".sha"]);
if (release.isDraft || release.isPrerelease || release.tagName !== TAG || taggedCommit !== COMMIT) {
  throw new Error(`release was not published on the verified commit: ${JSON.stringify(release)} ${taggedCommit}`);
}
const latest = JSON.parse(run("gh", ["api", `repos/${REPO}/releases/latest`]));
if (latest.tag_name !== TAG) throw new Error(`stable Latest is ${latest.tag_name}`);
console.log("v1.14.1 republished as stable Latest from the verified packages");
