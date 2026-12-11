#!/usr/bin/env node
// Prepares a release: sets the version everywhere, commits, and creates the tag.
//
//   npm run release -- 1.0.1
//
// It does not push. Pushing the tag is what starts the release workflow.

import { execFileSync } from "node:child_process";
import { ROOT, SEMVER, readVersions, writeVersion } from "./versions.mjs";

const git = (...args) => execFileSync("git", args, { cwd: ROOT, encoding: "utf8" }).trim();
const fail = (message) => {
  console.error(`release: ${message}`);
  process.exit(1);
};

const version = process.argv[2]?.replace(/^v/, "");
if (!version || !SEMVER.test(version)) fail("usage: npm run release -- <version>   (for example 1.0.1)");

const tag = `v${version}`;
const current = readVersions()[0].version;
if (version === current) fail(`the version is already ${version}`);

const branch = git("rev-parse", "--abbrev-ref", "HEAD");
if (branch !== "main") fail(`releases are cut from main, but you are on ${branch}`);
if (git("status", "--porcelain")) fail("commit or stash your changes first; the working tree is not clean");
if (git("tag", "--list", tag)) fail(`the tag ${tag} already exists`);

const files = writeVersion(version);
git("add", ...files);
git("commit", "-m", `chore(release): v${version}`);
git("tag", "-a", tag, "-m", `Witness ${version}`);

console.log(`Version ${current} -> ${version}, committed and tagged ${tag}.\n`);
console.log("Push to start the release build:");
console.log("  git push origin main --follow-tags\n");
console.log("To undo before pushing:");
console.log(`  git tag -d ${tag} && git reset --hard HEAD~1`);
