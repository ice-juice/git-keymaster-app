import { test } from "node:test";
import assert from "node:assert/strict";
import { slots, verifyManifest } from "./finalize-v1.14.1-preview.mjs";

const signatures = Object.fromEntries(Object.values(slots).map(n => [`${n}.sig`, `signature-${n}`]));
const valid = () => ({ version: "1.14.1", minimumSystemVersions: { darwin: "14.0" }, notes: "release notes",
  manifestSignature: "signature", platforms: Object.fromEntries(Object.entries(slots).map(([key, name]) => [key, {
    url: `https://github.com/ice-juice/git-keymaster-app/releases/download/v1.14.1/${name}`,
    signature: signatures[`${name}.sig`],
  }])) });
test("complete preview manifest passes", () => verifyManifest(valid(), "release notes", signatures));
test("reject mismatched versions, missing slots, OS floor, signatures and cross-tag URLs", () => {
  for (const edit of [
    d => { d.version = "1.14.0"; },
    d => { delete d.platforms["android-aarch64"]; },
    d => { d.minimumSystemVersions.darwin = "13.0"; },
    d => { d.manifestSignature = ""; },
    d => { d.notes = "different"; },
    d => { d.platforms["windows-x86_64"].signature = "wrong"; },
    d => { d.platforms["windows-x86_64"].url = d.platforms["windows-x86_64"].url.replace("v1.14.1", "v1.14.0"); },
  ]) {
    const d = valid(); edit(d);
    assert.throws(() => verifyManifest(d, "release notes", signatures));
  }
});
