import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, test } from "node:test";

import {
  applyReplayEnvironment,
  findEnvironmentVariableConflict,
  findPlaceholderNames,
  isReplayEnvironmentVariableValid,
} from "$lib/replay-environments";
import type { EnvironmentVariable, EnvironmentVariableKind } from "$lib/types";

type SharedCase = {
  name: string;
  input: string;
  variables: Array<Omit<EnvironmentVariable, "enabled"> & { enabled?: boolean }>;
  expected?: string;
  error?: boolean;
};

const sharedCases: SharedCase[] = JSON.parse(
  readFileSync(new URL("../fixtures/environment-apply-cases.json", import.meta.url), "utf8"),
).cases;

const encoder = new TextEncoder();
const decoder = new TextDecoder();

function variable(kind: EnvironmentVariableKind, key: string, value: string, id = `${kind}-${key}`): EnvironmentVariable {
  return { id, kind, key, value, enabled: true };
}

describe("applyReplayEnvironment", () => {
  for (const sharedCase of sharedCases) {
    test(sharedCase.name, () => {
      const variables = sharedCase.variables.map((entry) => ({ ...entry, enabled: entry.enabled ?? true }));
      const apply = () => decoder.decode(applyReplayEnvironment(encoder.encode(sharedCase.input), variables));

      if (sharedCase.error) {
        assert.throws(apply);
      } else {
        assert.equal(apply(), sharedCase.expected);
      }
    });
  }

  test("keeps a non-UTF-8 body byte-for-byte when rewriting headers", () => {
    const head = encoder.encode("POST /upload HTTP/1.1\r\nHost: api.example.com\r\nContent-Type: image/png\r\n\r\n");
    // PNG signature: the 0x89 lead byte is not valid UTF-8 on its own.
    const body = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0xff, 0x00]);
    const request = new Uint8Array([...head, ...body]);

    const result = applyReplayEnvironment(request, [variable("header", "X-Api-Key", "k-2b7e1516")]);

    assert.deepEqual(result.subarray(result.length - body.length), body);
  });
});

describe("findPlaceholderNames", () => {
  test("lists each placeholder name once in order of first appearance", () => {
    const request = "GET {{baseUrl}}/orders HTTP/1.1\r\nHost: {{ apiHost }}\r\nReferer: {{baseUrl}}/cart\r\n\r\n";

    assert.deepEqual(findPlaceholderNames(request), ["baseUrl", "apiHost"]);
  });

  test("ignores braces that do not hold a valid placeholder name", () => {
    const template = "{{}} {{1stToken}} {{user name}} {single}";

    assert.deepEqual(findPlaceholderNames(template), []);
  });
});

describe("findEnvironmentVariableConflict", () => {
  const stagingKey = variable("header", "X-Api-Key", "k-staging", "staging-key");
  const productionKey = variable("header", "X-Api-Key", "k-production", "production-key");
  const session = variable("cookie", "session", "9b1deb4d3b7d", "session");

  test("returns null when the selected variables set different targets", () => {
    assert.equal(findEnvironmentVariableConflict(["staging-key", "session"], [stagingKey, productionKey, session]), null);
  });

  test("names both targets when two selected variables conflict", () => {
    const conflict = findEnvironmentVariableConflict(["staging-key", "production-key"], [stagingKey, productionKey]);

    assert.equal(conflict, "Header X-Api-Key and Header X-Api-Key have conflicting values. Select only one.");
  });

  test("treats placeholder names that differ only by case as the same target", () => {
    const lower = variable("placeholder", "apihost", "api.example.com", "lower");
    const upper = variable("placeholder", "apiHost", "staging.example.com", "upper");

    assert.notEqual(findEnvironmentVariableConflict(["lower", "upper"], [lower, upper]), null);
  });
});

describe("isReplayEnvironmentVariableValid", () => {
  describe("accepts a well-formed variable of each kind", () => {
    const cases = [
      variable("host", "Host", "api.example.com:8443"),
      variable("header", "X-Api-Key", "k-2b7e1516"),
      variable("cookie", "session", "9b1deb4d3b7d"),
      variable("jsonField", "/user/role", "admin"),
      variable("queryParam", "page", "2"),
      variable("formField", "username", "alice"),
      variable("placeholder", "user.email", "alice@example.com"),
    ];

    for (const candidate of cases) {
      test(candidate.kind, () => {
        assert.equal(isReplayEnvironmentVariableValid(candidate), true);
      });
    }
  });

  describe("rejects a malformed variable", () => {
    const cases = [
      { name: "a variable without an id", candidate: variable("header", "X-Api-Key", "k-2b7e1516", "") },
      { name: "an unknown kind", candidate: variable("path" as EnvironmentVariableKind, "id", "7") },
      { name: "a host with a path", candidate: variable("host", "Host", "api.example.com/admin") },
      { name: "a host variable whose key is not Host", candidate: variable("host", "Origin", "api.example.com") },
      { name: "a cookie name with a space", candidate: variable("cookie", "session id", "9b1deb4d3b7d") },
      { name: "a query parameter name containing =", candidate: variable("queryParam", "page=1", "2") },
      { name: "a JSON path with an empty segment", candidate: variable("jsonField", "user..role", "admin") },
      { name: "a placeholder value with a line break", candidate: variable("placeholder", "apiHost", "api.example.com\r\nX-Injected: 1") },
    ];

    for (const { name, candidate } of cases) {
      test(name, () => {
        assert.equal(isReplayEnvironmentVariableValid(candidate), false);
      });
    }
  });
});
