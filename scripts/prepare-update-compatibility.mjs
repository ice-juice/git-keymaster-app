/** Offline preparation only. No signing, credentials or network operations. */
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { canonicalManifestPayload, serializeLatestJson } from "./sign-update-manifest.mjs";

/** Bind every partial CI manifest to the version and OS floor being built. */
export function prepareReleaseCompatibility(text, tag, config) {
  const data = JSON.parse(text);
  if (tag !== `v${config.version}` || data.version !== config.version) {
    throw new Error("Release tag, manifest and build versions must match");
  }
  const minimum = config.bundle?.macOS?.minimumSystemVersion;
  if (typeof minimum !== "string" || !/^\d+(?:\.\d+){0,2}$/.test(minimum) || Number(minimum.split(".")[0]) < 14) {
    throw new Error("Release configuration must declare macOS 14.0 or later");
  }
  canonicalManifestPayload(data);
  const previous = data.minimumSystemVersions?.darwin;
  const parts = value => value.split(".").map(Number).concat([0, 0]).slice(0, 3);
  const higher = previous && parts(previous).reduce((order, part, i) => order || part - parts(minimum)[i], 0) > 0;
  data.minimumSystemVersions = { ...data.minimumSystemVersions, darwin: higher ? previous : minimum };
  delete data.manifestSignature;
  canonicalManifestPayload(data);
  return serializeLatestJson(data);
}

export function prepareMacosCompatibility(text, minimum = "14.0") {
  const data = JSON.parse(text);
  if (!Object.keys(data.platforms || {}).some(key => key.startsWith("darwin-"))) {
    throw new Error("Manifest has no macOS package");
  }
  if (!/^\d+(?:\.\d+){0,2}$/.test(minimum) || Number(minimum.split(".")[0]) < 14) {
    throw new Error("This support line requires macOS 14.0 or later");
  }
  data.minimumSystemVersions = { ...data.minimumSystemVersions, darwin: minimum };
  canonicalManifestPayload(data); // validate the complete policy before writing
  delete data.manifestSignature; // any previous signature no longer authenticates it
  return serializeLatestJson(data);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [file, minimum = "14.0"] = process.argv.slice(2);
  if (!file) throw new Error("Usage: node scripts/prepare-update-compatibility.mjs <local-manifest.json> [14.0]");
  const original = fs.readFileSync(file, "utf8");
  const result = prepareMacosCompatibility(original, minimum);
  // Caller chooses an isolated candidate manifest; preserve its unsigned predecessor.
  fs.writeFileSync(`${file}.before-os-policy`, original, { flag: "wx", mode: 0o600 });
  fs.writeFileSync(file, result);
  console.log("Minimum macOS policy prepared. Manifest must be signed again before release; no publication performed.");
}
