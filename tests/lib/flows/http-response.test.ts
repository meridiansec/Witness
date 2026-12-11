import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { decodeChunked, headerValues, parseResponse } from "$lib/flows/http-response";
import { bytesToText, textToBytes } from "$lib/flows/model";

import { rawResponse, response } from "../../support/flows";

describe("parseResponse", () => {
  test("reads the status code, headers and body", () => {
    const parsed = parseResponse(rawResponse(201, ["Content-Type: application/json", "Location: /users/42"], '{"id":42}'));

    assert.equal(parsed.status, 201);
    assert.deepEqual(parsed.headers, [
      { name: "Content-Type", value: "application/json" },
      { name: "Location", value: "/users/42" },
    ]);
    assert.equal(parsed.bodyText, '{"id":42}');
  });

  test("accepts a response that separates head and body with bare line feeds", () => {
    const parsed = parseResponse(textToBytes("HTTP/1.1 200 OK\nContent-Type: text/plain\n\nready"));

    assert.equal(parsed.bodyText, "ready");
  });

  test("decodes a chunked body", () => {
    const chunked = "5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";

    const parsed = parseResponse(rawResponse(200, ["Transfer-Encoding: chunked"], chunked));

    assert.equal(parsed.bodyText, "hello world");
  });

  test("drops a leading byte order mark from the body text", () => {
    const parsed = parseResponse(rawResponse(200, [], '﻿{"ok":true}'));

    assert.equal(parsed.bodyText, '{"ok":true}');
  });

  test("reports a content encoding other than identity", () => {
    assert.equal(parseResponse(rawResponse(200, ["Content-Encoding: gzip"])).encoding, "gzip");
    assert.equal(parseResponse(rawResponse(200, ["Content-Encoding: identity"])).encoding, "");
  });

  test("returns status 0 when the status line is unreadable", () => {
    const parsed = parseResponse(textToBytes("not an http response"));

    assert.equal(parsed.status, 0);
  });
});

describe("decodeChunked", () => {
  test("ignores chunk extensions", () => {
    const decoded = decodeChunked(textToBytes("4;name=value\r\nwiki\r\n0\r\n\r\n"));

    assert.equal(decoded && bytesToText(decoded), "wiki");
  });

  describe("returns null for a malformed body", () => {
    const cases = [
      { name: "a size that is not hexadecimal", body: "zz\r\nwiki\r\n0\r\n\r\n" },
      { name: "a chunk shorter than its declared size", body: "10\r\nwiki" },
      { name: "a missing terminating chunk", body: "4\r\nwiki\r\n" },
    ];

    for (const { name, body } of cases) {
      test(name, () => {
        assert.equal(decodeChunked(textToBytes(body)), null);
      });
    }
  });
});

describe("headerValues", () => {
  test("returns every value of a header regardless of name case", () => {
    const parsed = response(200, ["Set-Cookie: session=abc", "set-cookie: theme=dark"]);

    assert.deepEqual(headerValues(parsed, "SET-COOKIE"), ["session=abc", "theme=dark"]);
  });
});
