#!/usr/bin/env node
// Verifies an updater artifact against the public key in src-tauri/tauri.conf.json,
// the same check the installed app runs before it installs an update.
//
//   node scripts/release/verify-updater-signature.mjs <artifact> [<artifact>.sig]
//
// Run in CI after every build so that a signing key that does not match the shipped
// public key fails the release instead of producing updates that no client accepts.
//
// Format (minisign, as written by `tauri signer`):
//   pubkey in tauri.conf.json = base64 of the key file; line 2 = base64("Ed" | key id[8] | key[32])
//   .sig file                 = base64 of the signature file:
//     line 2 = base64(alg[2] | key id[8] | signature[64]), alg "ED" signs BLAKE2b-512(file), "Ed" signs the file
//     line 3 = "trusted comment: ..."; line 4 = base64(global signature over signature | trusted comment)

import { createHash, createPublicKey, verify } from "node:crypto";
import { createReadStream, readFileSync } from "node:fs";
import { join } from "node:path";
import { ROOT } from "./versions.mjs";

const fail = (message) => {
  console.error(`signature check failed: ${message}`);
  process.exit(1);
};

const [artifact, sigPath = `${artifact}.sig`] = process.argv.slice(2);
if (!artifact) fail("usage: verify-updater-signature.mjs <artifact> [<artifact>.sig]");

const decodeFile = (b64) => Buffer.from(b64.trim(), "base64").toString("utf8").split(/\r?\n/);

const conf = JSON.parse(readFileSync(join(ROOT, "src-tauri/tauri.conf.json"), "utf8"));
const pubLines = decodeFile(conf.plugins?.updater?.pubkey ?? "");
const pub = Buffer.from(pubLines[1] ?? "", "base64");
if (pub.length !== 42 || pub.subarray(0, 2).toString() !== "Ed") fail("plugins.updater.pubkey is not a minisign public key");

const sigLines = decodeFile(readFileSync(sigPath, "utf8"));
const sig = Buffer.from(sigLines[1] ?? "", "base64");
const trusted = sigLines[2] ?? "";
const globalSig = Buffer.from(sigLines[3] ?? "", "base64");
if (sig.length !== 74 || !trusted.startsWith("trusted comment: ") || globalSig.length !== 64) {
  fail(`${sigPath} is not a minisign signature`);
}

const keyId = (buf) => Buffer.from(buf.subarray(2, 10)).reverse().toString("hex").toUpperCase();
if (!pub.subarray(2, 10).equals(sig.subarray(2, 10))) {
  fail(
    `the artifact was signed with key ${keyId(sig)}, but tauri.conf.json ships key ${keyId(pub)}.\n` +
      "The TAURI_SIGNING_PRIVATE_KEY secret does not match plugins.updater.pubkey; installed apps would reject this update.",
  );
}

const key = createPublicKey({
  key: { kty: "OKP", crv: "Ed25519", x: pub.subarray(10).toString("base64url") },
  format: "jwk",
});

const alg = sig.subarray(0, 2).toString();
let message;
if (alg === "ED") {
  const hash = createHash("blake2b512");
  for await (const chunk of createReadStream(artifact)) hash.update(chunk);
  message = hash.digest();
} else if (alg === "Ed") {
  message = readFileSync(artifact);
} else {
  fail(`unknown signature algorithm ${JSON.stringify(alg)}`);
}

const signature = sig.subarray(10);
if (!verify(null, message, key, signature)) fail(`${artifact} does not match its signature`);

const trustedComment = Buffer.from(trusted.slice("trusted comment: ".length));
if (!verify(null, Buffer.concat([signature, trustedComment]), key, globalSig)) fail("the trusted comment signature is invalid");

console.log(`OK  ${artifact} is signed by updater key ${keyId(pub)}`);
