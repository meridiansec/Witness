import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { evaluatePreSendSource, generateValue, randomFromCharset, type RandomSource } from "$lib/flows/generators";
import type { FlowGenerator } from "$lib/types";

import { FIXED_NOW } from "../../support/flows";

function cycle(values: number[]): RandomSource {
  let index = 0;
  return () => values[index++ % values.length];
}

const spread = cycle([0, 0.13, 0.27, 0.41, 0.58, 0.72, 0.86, 0.999]);

describe("randomFromCharset", () => {
  test("draws only from the given characters", () => {
    const value = randomFromCharset(spread, "AB", 16);

    assert.match(value, /^[AB]{16}$/);
  });

  test("clamps the length to between 1 and 256 characters", () => {
    assert.equal(randomFromCharset(spread, "AB", 0).length, 1);
    assert.equal(randomFromCharset(spread, "AB", 257).length, 256);
  });

  test("falls back to letters and digits when the charset is empty", () => {
    assert.match(randomFromCharset(spread, "", 12), /^[A-Za-z0-9]{12}$/);
  });
});

describe("generateValue", () => {
  const shapes: { generator: FlowGenerator; pattern: RegExp }[] = [
    { generator: "email", pattern: /^witness\.[a-z0-9]{10}@example\.test$/ },
    { generator: "username", pattern: /^user_[a-z0-9]{8}$/ },
    { generator: "uuid", pattern: /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/ },
    { generator: "string", pattern: /^[A-Za-z0-9]{20}$/ },
    { generator: "digits", pattern: /^[0-9]{20}$/ },
  ];

  for (const { generator, pattern } of shapes) {
    test(`produces a well-formed ${generator}`, () => {
      assert.match(generateValue(generator, 20, spread, FIXED_NOW), pattern);
    });
  }

  test("produces a password of at least 12 characters with every character class", () => {
    for (const random of [() => 0, () => 0.999, spread]) {
      const password = generateValue("password", 4, random, FIXED_NOW);

      assert.ok(password.length >= 12, password);
      for (const characterClass of [/[A-Z]/, /[a-z]/, /[0-9]/, /[^A-Za-z0-9]/]) {
        assert.match(password, characterClass);
      }
    }
  });

  test("derives time values from the supplied clock", () => {
    assert.equal(generateValue("timestamp", 0, spread, FIXED_NOW), String(FIXED_NOW));
    assert.equal(generateValue("unixTime", 0, spread, FIXED_NOW), String(FIXED_NOW / 1000));
    assert.equal(generateValue("isoDate", 0, spread, FIXED_NOW), new Date(FIXED_NOW).toISOString());
  });
});

describe("evaluatePreSendSource", () => {
  test("returns a constant's value", () => {
    assert.equal(evaluatePreSendSource({ type: "constant", value: "admin" }, spread, FIXED_NOW), "admin");
  });

  test("generates a value for a generator source", () => {
    const value = evaluatePreSendSource({ type: "generator", generator: "digits", length: 6 }, spread, FIXED_NOW);

    assert.match(value ?? "", /^[0-9]{6}$/);
  });

  test("returns null for a source that reads a response", () => {
    assert.equal(evaluatePreSendSource({ type: "header", name: "X-Request-Id" }, spread, FIXED_NOW), null);
  });
});
