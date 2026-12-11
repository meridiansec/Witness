#!/usr/bin/env node
// Checks that every file records the same version.
//
//   node scripts/release/check-version.mjs          # all files agree
//   node scripts/release/check-version.mjs v1.2.0   # all files agree and match this release tag

import { readVersions } from "./versions.mjs";

const expected = process.argv[2]?.replace(/^v/, "");
const versions = readVersions();
const first = versions[0].version;

for (const { file, version } of versions) console.log(`${version.padEnd(16)} ${file}`);

const mismatched = versions.filter((v) => v.version !== (expected ?? first));
if (mismatched.length > 0) {
  const want = expected ? `the tag version ${expected}` : `${versions[0].file} (${first})`;
  console.error(`\nVersion mismatch: ${mismatched.map((m) => m.file).join(", ")} differ from ${want}.`);
  console.error("Run `npm run release -- <version>` to set every file at once.");
  process.exit(1);
}

console.log(`\nAll versions match: ${first}`);
