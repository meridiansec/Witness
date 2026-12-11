import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { base64FromBytes, bytesFromBase64 } from "$lib/base64-bytes";

// Test vectors from RFC 4648, section 10.
const rfc4648Vectors = [
  { text: "", encoded: "" },
  { text: "f", encoded: "Zg==" },
  { text: "fo", encoded: "Zm8=" },
  { text: "foo", encoded: "Zm9v" },
  { text: "foob", encoded: "Zm9vYg==" },
  { text: "fooba", encoded: "Zm9vYmE=" },
  { text: "foobar", encoded: "Zm9vYmFy" },
];

const everyByteValue = Uint8Array.from({ length: 256 }, (_, value) => value);

// One byte past 1 MiB, so the encoded form ends in padding.
const largeBody = Uint8Array.from({ length: 1024 * 1024 + 1 }, (_, index) => index % 256);

describe("base64FromBytes", () => {
  for (const { text, encoded } of rfc4648Vectors) {
    test(`encodes "${text}" as "${encoded}"`, () => {
      assert.equal(base64FromBytes(new TextEncoder().encode(text)), encoded);
    });
  }

  test("encodes a body larger than one megabyte", () => {
    assert.equal(base64FromBytes(largeBody), Buffer.from(largeBody).toString("base64"));
  });
});

describe("bytesFromBase64", () => {
  for (const { text, encoded } of rfc4648Vectors) {
    test(`decodes "${encoded}" as "${text}"`, () => {
      assert.deepEqual(bytesFromBase64(encoded), new TextEncoder().encode(text));
    });
  }

  test("restores every byte value, including those that are not valid UTF-8", () => {
    assert.deepEqual(bytesFromBase64(base64FromBytes(everyByteValue)), everyByteValue);
  });

  test("decodes a body larger than one megabyte", () => {
    assert.deepEqual(bytesFromBase64(Buffer.from(largeBody).toString("base64")), largeBody);
  });

  test("throws on characters outside the base64 alphabet", () => {
    assert.throws(() => bytesFromBase64("Zm9v$mFy"));
  });
});
