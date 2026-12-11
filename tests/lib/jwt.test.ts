import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { inspectJwt } from "$lib/jwt";

function base64Url(text: string): string {
  return Buffer.from(text, "utf8").toString("base64url");
}

function token(payload: unknown, header: unknown = { alg: "HS256", typ: "JWT" }, signature = "c2lnbmF0dXJl"): string {
  return [base64Url(JSON.stringify(header)), base64Url(JSON.stringify(payload)), signature].join(".");
}

describe("inspectJwt", () => {
  test("lists each payload claim as a key and value", () => {
    const claims = inspectJwt(token({ sub: "user-42", admin: false, exp: 1767225600 }));

    assert.deepEqual(claims, [
      { key: "sub", value: "user-42" },
      { key: "admin", value: "false" },
      { key: "exp", value: "1767225600" },
    ]);
  });

  test("accepts a token copied from an Authorization header or a quoted string", () => {
    const raw = token({ sub: "user-42" });
    const expected = [{ key: "sub", value: "user-42" }];

    for (const selection of [`Bearer ${raw}`, `bearer   ${raw}`, `"${raw}"`, `'Bearer ${raw}'`, `  ${raw}\n`]) {
      assert.deepEqual(inspectJwt(selection), expected, selection);
    }
  });

  test("accepts an unsigned token with an empty signature", () => {
    const claims = inspectJwt(token({ sub: "user-42" }, { alg: "none" }, ""));

    assert.deepEqual(claims, [{ key: "sub", value: "user-42" }]);
  });

  test("flattens nested objects into dotted keys", () => {
    const claims = inspectJwt(token({ org: { id: "acme", plan: { tier: "pro" } }, meta: {} }));

    assert.deepEqual(claims, [
      { key: "org.id", value: "acme" },
      { key: "org.plan.tier", value: "pro" },
      { key: "meta", value: "{}" },
    ]);
  });

  test("joins arrays of primitives and indexes arrays of objects", () => {
    const claims = inspectJwt(token({ scope: ["read", "write"], roles: [{ name: "owner" }], groups: [] }));

    assert.deepEqual(claims, [
      { key: "scope", value: "read, write" },
      { key: "roles.0.name", value: "owner" },
      { key: "groups", value: "[]" },
    ]);
  });

  test("renders null claims as null", () => {
    assert.deepEqual(inspectJwt(token({ nonce: null })), [{ key: "nonce", value: "null" }]);
  });

  describe("returns null for text that is not a JWT", () => {
    const header = base64Url(JSON.stringify({ alg: "HS256" }));
    const payload = base64Url(JSON.stringify({ sub: "user-42" }));
    const cases = [
      { name: "two segments", selection: `${header}.${payload}` },
      { name: "four segments", selection: `${header}.${payload}.sig.extra` },
      { name: "an empty payload segment", selection: `${header}..sig` },
      { name: "characters outside base64url", selection: `${header}.${payload}+/=.sig` },
      { name: "a header without an algorithm", selection: token({ sub: "user-42" }, { typ: "JWT" }) },
      { name: "a payload that is an array", selection: token(["user-42"]) },
      { name: "a payload that is not JSON", selection: `${header}.${base64Url("not json")}.sig` },
      { name: "a payload that is not UTF-8", selection: `${header}.${Buffer.from([0xff, 0xfe]).toString("base64url")}.sig` },
    ];

    for (const { name, selection } of cases) {
      test(name, () => {
        assert.equal(inspectJwt(selection), null);
      });
    }
  });
});
