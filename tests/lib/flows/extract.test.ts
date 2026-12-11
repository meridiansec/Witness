import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  extractValue,
  findJsonPathForValue,
  formatJsonPath,
  htmlFields,
  jsonPathGet,
  parseJsonPath,
  suggestSource,
} from "$lib/flows/extract";
import type { FlowSource } from "$lib/types";

import { response } from "../../support/flows";

describe("parseJsonPath", () => {
  const cases = [
    { name: "a dotted path", path: "data.user.id", expected: ["data", "user", "id"] },
    { name: "a path with a leading $", path: "$.data.id", expected: ["data", "id"] },
    { name: "array indexes", path: "items[0].id", expected: ["items", 0, "id"] },
    { name: "a quoted key containing a dot", path: `headers["x.trace"]`, expected: ["headers", "x.trace"] },
    { name: "the document root", path: "$", expected: [] },
    { name: "a JSON Pointer with escapes", path: "/links/self~1href/a~0b", expected: ["links", "self/href", "a~b"] },
  ];

  for (const { name, path, expected } of cases) {
    test(`parses ${name}`, () => {
      assert.deepEqual(parseJsonPath(path), expected);
    });
  }

  test("returns null for paths it cannot read", () => {
    for (const path of ["", "items[first]", "items[0", "/links//self"]) {
      assert.equal(parseJsonPath(path), null, path);
    }
  });
});

describe("jsonPathGet", () => {
  test("finds values that are falsy", () => {
    const document = { count: 0, next: null, active: false };

    for (const path of ["count", "next", "active"]) {
      assert.equal(jsonPathGet(document, path).found, true, path);
    }
  });

  test("does not find an index past the end of an array", () => {
    assert.equal(jsonPathGet({ items: ["a"] }, "items[1]").found, false);
  });

  test("does not read properties inherited from the object prototype", () => {
    assert.equal(jsonPathGet({ user: {} }, "user.constructor").found, false);
  });
});

describe("formatJsonPath", () => {
  const cases: { name: string; segments: (string | number)[] }[] = [
    { name: "simple keys and indexes", segments: ["data", "items", 0, "id"] },
    { name: "a key with a hyphen", segments: ["data", "x-request-id"] },
    { name: "a key with a quote", segments: ["notes", `say "hi"`] },
    { name: "a key with a slash", segments: ["links", "self/href"] },
  ];

  for (const { name, segments } of cases) {
    test(`writes a path that parses back to ${name}`, () => {
      const parsed = parseJsonPath(formatJsonPath(segments));

      assert.deepEqual(parsed?.map(String), segments.map(String));
    });
  }
});

describe("findJsonPathForValue", () => {
  test("returns the path of the first leaf whose text matches", () => {
    const document = { data: { items: [{ id: 7 }, { id: 42 }] } };

    assert.deepEqual(findJsonPathForValue(document, "42"), ["data", "items", 1, "id"]);
  });

  test("returns null when no leaf matches", () => {
    assert.equal(findJsonPathForValue({ id: 7 }, "42"), null);
  });
});

describe("htmlFields", () => {
  test("reads input values and meta content by name", () => {
    const html = `<form><input type="hidden" name="csrf_token" value="f3a9c1"></form>
      <meta name="csrf-param" content="authenticity_token">`;

    assert.deepEqual(htmlFields(html), [
      { name: "csrf_token", value: "f3a9c1" },
      { name: "csrf-param", value: "authenticity_token" },
    ]);
  });

  test("decodes entities in attribute values", () => {
    const fields = htmlFields(`<input name="redirect" value="/home?a=1&amp;b=&quot;2&quot;">`);

    assert.equal(fields[0]?.value, '/home?a=1&b="2"');
  });

  test("falls back to the id when a field has no name", () => {
    const fields = htmlFields(`<input id='nonce' value='b7e2'>`);

    assert.deepEqual(fields, [{ name: "nonce", value: "b7e2" }]);
  });
});

describe("extractValue", () => {
  const login = response(
    200,
    ["Content-Type: application/json", "X-Request-Id: req-8812", "Set-Cookie: session=s3ss10n; Path=/; HttpOnly"],
    '{"data":{"token":"eyJhbGciOiJIUzI1NiJ9","user":{"id":42}}}',
  );

  const cases: { name: string; source: FlowSource; expected: string }[] = [
    { name: "the status code", source: { type: "status" }, expected: "200" },
    { name: "a header, ignoring name case", source: { type: "header", name: "x-request-id" }, expected: "req-8812" },
    { name: "a cookie value from Set-Cookie", source: { type: "setCookie", name: "session" }, expected: "s3ss10n" },
    { name: "a JSON string", source: { type: "json", path: "data.token" }, expected: "eyJhbGciOiJIUzI1NiJ9" },
    { name: "a JSON number as text", source: { type: "json", path: "$.data.user.id" }, expected: "42" },
    { name: "a regex capture group", source: { type: "regex", pattern: '"token":"([^"]+)"', group: 1, flags: "" }, expected: "eyJhbGciOiJIUzI1NiJ9" },
  ];

  for (const { name, source, expected } of cases) {
    test(`reads ${name}`, () => {
      assert.deepEqual(extractValue(source, login), { ok: true, value: expected });
    });
  }

  test("reads a hidden form field", () => {
    const page = response(200, ["Content-Type: text/html"], `<input type="hidden" name="csrf" value="9f86d0">`);

    assert.deepEqual(extractValue({ type: "html", field: "csrf" }, page), { ok: true, value: "9f86d0" });
  });

  test("fails without throwing when the regex is invalid", () => {
    const result = extractValue({ type: "regex", pattern: "(unclosed", group: 1, flags: "" }, login);

    assert.equal(result.ok, false);
  });

  test("fails when the pattern matches but has no such group", () => {
    const result = extractValue({ type: "regex", pattern: '"token"', group: 1, flags: "" }, login);

    assert.equal(result.ok, false);
  });

  test("fails when the body is not JSON", () => {
    const page = response(200, ["Content-Type: text/html"], "<html></html>");

    assert.equal(extractValue({ type: "json", path: "data.token" }, page).ok, false);
  });

  test("explains that a compressed body must be decompressed first", () => {
    const gzipMagicBytes = "\u001f\u008b";
    const compressed = response(200, ["Content-Encoding: gzip"], gzipMagicBytes);

    const result = extractValue({ type: "json", path: "data.token" }, compressed);

    assert.equal(result.ok, false);
    assert.match(result.ok ? "" : result.reason, /gzip-compressed/);
  });
});

describe("suggestSource", () => {
  test("prefers a JSON path over a regex for a value in a JSON body", () => {
    const parsed = response(200, ["Content-Type: application/json"], '{"auth":{"accessToken":"tok_51Hx"}}');

    assert.deepEqual(suggestSource(parsed, "tok_51Hx"), { type: "json", path: "auth.accessToken" });
  });

  test("names the cookie when the value comes from Set-Cookie", () => {
    const parsed = response(302, ["Location: /home", "Set-Cookie: sid=a81f0c; HttpOnly"]);

    assert.deepEqual(suggestSource(parsed, "a81f0c"), { type: "setCookie", name: "sid" });
  });

  test("names the header when the value is a header value", () => {
    const parsed = response(200, ["X-CSRF-Token: 5d41402a"]);

    assert.deepEqual(suggestSource(parsed, "5d41402a"), { type: "header", name: "X-CSRF-Token" });
  });

  test("names the form field when the value is in an HTML input", () => {
    const parsed = response(200, ["Content-Type: text/html"], `<input name="authenticity_token" value="Zm9vYmFy">`);

    assert.deepEqual(suggestSource(parsed, "Zm9vYmFy"), { type: "html", field: "authenticity_token" });
  });

  test("falls back to a regex that extracts the selected value from plain text", () => {
    const parsed = response(200, ["Content-Type: text/plain"], "order created: ord_7731 (pending)");

    const source = suggestSource(parsed, "ord_7731");

    assert.equal(source?.type, "regex");
    assert.deepEqual(source && extractValue(source, parsed), { ok: true, value: "ord_7731" });
  });

  test("returns null when the value is not in the response", () => {
    assert.equal(suggestSource(response(200, [], "nothing here"), "ord_7731"), null);
  });
});
