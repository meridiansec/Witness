// Reads and writes the Witness version in every file that records it.
// Used by check-version.mjs (CI and `npm run check:versions`) and bump-version.mjs (`npm run release`).

import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { join } from "node:path";

export const ROOT = fileURLToPath(new URL("../../", import.meta.url));

// Semantic version without a leading "v", for example 1.0.0 or 1.1.0-beta.1.
export const SEMVER = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;

const read = (rel) => readFileSync(join(ROOT, rel), "utf8");
const write = (rel, text) => writeFileSync(join(ROOT, rel), text);

// Each entry knows how to find the version in one file and how to replace it
// without reformatting the rest of the file.
const FILES = [
  {
    file: "package.json",
    get: (t) => JSON.parse(t).version,
    set: (t, v) => t.replace(/^(\s*"version":\s*")[^"]*(")/m, `$1${v}$2`),
  },
  {
    file: "package-lock.json",
    get: (t) => {
      const lock = JSON.parse(t);
      const root = lock.packages?.[""]?.version;
      return root === lock.version ? lock.version : `${lock.version} / ${root}`;
    },
    set: (t, v) => {
      const lock = JSON.parse(t);
      lock.version = v;
      if (lock.packages?.[""]) lock.packages[""].version = v;
      return `${JSON.stringify(lock, null, 2)}\n`;
    },
  },
  {
    file: "src-tauri/tauri.conf.json",
    get: (t) => JSON.parse(t).version,
    set: (t, v) => t.replace(/^(\s*"version":\s*")[^"]*(")/m, `$1${v}$2`),
  },
  {
    file: "src-tauri/Cargo.toml",
    // The first `version = "..."` line belongs to [package].
    get: (t) => t.match(/^version\s*=\s*"([^"]*)"/m)?.[1],
    set: (t, v) => t.replace(/^(version\s*=\s*")[^"]*(")/m, `$1${v}$2`),
  },
  {
    file: "src-tauri/Cargo.lock",
    get: (t) => t.match(/^name = "witness"\nversion = "([^"]*)"/m)?.[1],
    set: (t, v) => t.replace(/^(name = "witness"\nversion = ")[^"]*(")/m, `$1${v}$2`),
  },
];

export function readVersions() {
  return FILES.map(({ file, get }) => ({ file, version: get(read(file)) ?? "(not found)" }));
}

export function writeVersion(version) {
  for (const { file, set, get } of FILES) {
    const next = set(read(file), version);
    if (get(next) !== version) throw new Error(`Could not update the version in ${file}`);
    write(file, next);
  }
  return FILES.map((f) => f.file);
}
