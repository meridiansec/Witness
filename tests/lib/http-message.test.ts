import assert from "node:assert/strict";
import { describe, test } from "node:test";

import type { HttpMessageParts } from "$lib/http-message";
import {
  HTTP_METADATA_LIMIT,
  finalizeHttpRequest,
  formatRawPlusMessage,
  isJsonMessage,
  isValidHttpMethod,
  normalizeHttpLineEndingBytes,
  normalizeHttpLineEndings,
  readHttpRequestMethod,
  replaceHttpRequestMethod,
  requestHeaderPrefix,
  splitHttpMessage,
  synchronizeHttpContentLength,
} from "$lib/http-message";

import { httpBytes, httpMessage } from "../support/http";

function jsonMessage(headers: string[]): HttpMessageParts {
  return splitHttpMessage(httpMessage("POST /v1/users HTTP/1.1", headers, '{"name":"alice"}'));
}

describe("requestHeaderPrefix", () => {
  test("returns the head including the blank line that ends it", () => {
    const head = httpMessage("GET / HTTP/1.1", ["Host: api.example.com"]);

    assert.equal(requestHeaderPrefix(`${head}{"ignored":true}`), head);
  });

  test("returns the whole text when the head has not ended", () => {
    const partial = "GET / HTTP/1.1\r\nHost: api.example.com";

    assert.equal(requestHeaderPrefix(partial), partial);
  });

  test("stops at the metadata limit when no blank line is found", () => {
    const oversized = `GET / HTTP/1.1\r\nX-Padding: ${"a".repeat(HTTP_METADATA_LIMIT)}`;

    assert.equal(requestHeaderPrefix(oversized)?.length, HTTP_METADATA_LIMIT);
  });

  test("returns null for an empty message", () => {
    assert.equal(requestHeaderPrefix(""), null);
  });
});

describe("isValidHttpMethod", () => {
  for (const method of ["GET", "PROPFIND", "M-SEARCH", "custom", " POST "]) {
    test(`accepts ${JSON.stringify(method)}`, () => {
      assert.equal(isValidHttpMethod(method), true);
    });
  }

  for (const method of ["", "GET /admin", "GET\r\nX-Injected: 1", "PO(ST"]) {
    test(`rejects ${JSON.stringify(method)}`, () => {
      assert.equal(isValidHttpMethod(method), false);
    });
  }
});

describe("readHttpRequestMethod", () => {
  test("returns the first token of the request line in upper case", () => {
    assert.equal(readHttpRequestMethod("patch /v1/users/42 HTTP/1.1\r\nHost: api.example.com"), "PATCH");
  });

  test("returns an empty string for an empty message", () => {
    assert.equal(readHttpRequestMethod(""), "");
  });
});

describe("replaceHttpRequestMethod", () => {
  for (const lineEnding of ["\r\n", "\n"] as const) {
    test(`changes only the method of a request with ${JSON.stringify(lineEnding)} line endings`, () => {
      const headers = ["Host: api.example.com", "Content-Length: 2"];
      const request = httpMessage("POST /v1/users HTTP/1.1", headers, "{}", lineEnding);

      const replaced = replaceHttpRequestMethod(request, "PUT");

      assert.equal(replaced, httpMessage("PUT /v1/users HTTP/1.1", headers, "{}", lineEnding));
    });
  }

  test("upper-cases the new method", () => {
    const request = httpMessage("GET / HTTP/1.1", ["Host: api.example.com"]);

    assert.equal(readHttpRequestMethod(replaceHttpRequestMethod(request, "delete")), "DELETE");
  });

  test("leaves the request unchanged when the method is not a valid token", () => {
    const request = httpMessage("GET / HTTP/1.1", ["Host: api.example.com"]);

    assert.equal(replaceHttpRequestMethod(request, "GET /admin HTTP/1.1\r\nX-Injected:"), request);
  });

  test("leaves the request unchanged when the request line has no target", () => {
    assert.equal(replaceHttpRequestMethod("GET", "POST"), "GET");
  });
});

describe("splitHttpMessage", () => {
  const separators = [
    { name: "CRLF", separator: "\r\n\r\n", lineEnding: "\r\n" },
    { name: "LF", separator: "\n\n", lineEnding: "\n" },
    { name: "CR", separator: "\r\r", lineEnding: "\r" },
    { name: "CRLF then LF", separator: "\r\n\n", lineEnding: "\r\n" },
  ];

  for (const { name, separator, lineEnding } of separators) {
    test(`splits head and body at a ${name} blank line`, () => {
      const head = `GET / HTTP/1.1${lineEnding}Host: api.example.com`;

      const parts = splitHttpMessage(`${head}${separator}body`);

      assert.deepEqual(parts, { head, body: "body", separator, lineEnding, complete: true });
    });
  }

  test("splits at the first blank line and keeps later ones in the body", () => {
    const body = "line one\r\n\r\nline two";

    const parts = splitHttpMessage(httpMessage("POST / HTTP/1.1", ["Host: api.example.com"], body));

    assert.equal(parts.body, body);
  });

  test("marks a message without a blank line as incomplete", () => {
    const partial = "GET / HTTP/1.1\nHost: api.example.com";

    const parts = splitHttpMessage(partial);

    assert.deepEqual(parts, { head: partial, body: "", separator: "", lineEnding: "\n", complete: false });
  });
});

describe("normalizeHttpLineEndings", () => {
  test("converts CRLF and bare CR to LF", () => {
    assert.equal(normalizeHttpLineEndings("GET / HTTP/1.1\r\nHost: api.example.com\rAccept: */*\n\n"), "GET / HTTP/1.1\nHost: api.example.com\nAccept: */*\n\n");
  });
});

describe("normalizeHttpLineEndingBytes", () => {
  test("returns a request that already uses LF unchanged, including a binary body", () => {
    const head = httpBytes(httpMessage("POST /upload HTTP/1.1", ["Host: api.example.com", "Content-Length: 4"], "", "\n"));
    const pngSignature = [0x89, 0x50, 0x4e, 0x47];
    const request = Uint8Array.from([...head, ...pngSignature]);

    assert.deepEqual(normalizeHttpLineEndingBytes(request), request);
  });
});

describe("finalizeHttpRequest", () => {
  const unterminated = [
    { name: "ends after the last header", request: "GET / HTTP/1.1\nHost: api.example.com" },
    { name: "ends with a single line break", request: "GET / HTTP/1.1\nHost: api.example.com\n" },
  ];

  for (const { name, request } of unterminated) {
    test(`adds the blank line when the request ${name}`, () => {
      assert.equal(finalizeHttpRequest(request), "GET / HTTP/1.1\nHost: api.example.com\n\n");
    });
  }

  test("converts CRLF line endings to LF", () => {
    const request = httpMessage("GET / HTTP/1.1", ["Host: api.example.com"]);

    assert.equal(finalizeHttpRequest(request), httpMessage("GET / HTTP/1.1", ["Host: api.example.com"], "", "\n"));
  });

  test("sets Content-Length to the length of the edited body", () => {
    const body = '{"name":"alice"}';
    const request = httpMessage("POST /v1/users HTTP/1.1", ["Host: api.example.com", "Content-Length: 2"], body, "\n");

    const finalized = finalizeHttpRequest(request);

    assert.ok(finalized.includes(`\nContent-Length: ${body.length}\n`));
  });

  test("leaves an empty request empty", () => {
    assert.equal(finalizeHttpRequest(""), "");
  });
});

describe("synchronizeHttpContentLength", () => {
  test("sets Content-Length to the UTF-8 byte length of the body", () => {
    const body = "name=Zoë";
    const request = httpMessage("POST /v1/users HTTP/1.1", ["Host: api.example.com", "Content-Length: 0"], body);

    assert.equal(
      synchronizeHttpContentLength(request),
      httpMessage("POST /v1/users HTTP/1.1", ["Host: api.example.com", "Content-Length: 9"], body),
    );
  });

  test("keeps the header name casing and spacing", () => {
    const request = httpMessage("POST / HTTP/1.1", ["content-length:\t1"], "abc", "\n");

    assert.equal(synchronizeHttpContentLength(request), httpMessage("POST / HTTP/1.1", ["content-length:\t3"], "abc", "\n"));
  });

  const unchanged = [
    {
      name: "a request without Content-Length",
      request: httpMessage("POST / HTTP/1.1", ["Host: api.example.com"], "abc"),
    },
    {
      name: "a chunked request",
      request: httpMessage("POST / HTTP/1.1", ["Transfer-Encoding: gzip, chunked", "Content-Length: 1"], "3\r\nabc\r\n0\r\n\r\n"),
    },
    {
      name: "a request whose head has not ended",
      request: "POST / HTTP/1.1\r\nContent-Length: 1",
    },
  ];

  for (const { name, request } of unchanged) {
    test(`leaves ${name} unchanged`, () => {
      assert.equal(synchronizeHttpContentLength(request), request);
    });
  }
});

describe("formatRawPlusMessage", () => {
  test("pretty-prints a JSON body and updates Content-Length", () => {
    const request = httpMessage(
      "POST /v1/users HTTP/1.1",
      ["Content-Type: application/json", "Content-Length: 34"],
      '{"name":"alice","roles":["admin"]}',
    );
    const formattedBody = '{\r\n  "name": "alice",\r\n  "roles": [\r\n    "admin"\r\n  ]\r\n}';

    assert.equal(
      formatRawPlusMessage(request),
      httpMessage("POST /v1/users HTTP/1.1", ["Content-Type: application/json", `Content-Length: ${formattedBody.length}`], formattedBody),
    );
  });

  test("indents with the message's own line ending", () => {
    const request = httpMessage("POST / HTTP/1.1", ["Content-Type: application/json"], '{"id":1}', "\n");

    assert.equal(formatRawPlusMessage(request), httpMessage("POST / HTTP/1.1", ["Content-Type: application/json"], '{\n  "id": 1\n}', "\n"));
  });

  test("leaves punctuation inside strings untouched", () => {
    const request = httpMessage("POST / HTTP/1.1", ["Content-Type: application/json"], '{"query":"{a: [1, 2]} \\"quoted\\""}', "\n");

    const formatted = formatRawPlusMessage(request);

    assert.equal(splitHttpMessage(formatted).body, '{\n  "query": "{a: [1, 2]} \\"quoted\\""\n}');
  });

  test("keeps empty objects and arrays on one line", () => {
    const request = httpMessage("POST / HTTP/1.1", ["Content-Type: application/json"], '{"tags":[],"meta":{}}', "\n");

    assert.equal(splitHttpMessage(formatRawPlusMessage(request)).body, '{\n  "tags": [],\n  "meta": {}\n}');
  });

  test("keeps whitespace around the body", () => {
    const request = httpMessage("POST / HTTP/1.1", ["Content-Type: application/json"], '\n{"id":1}\n', "\n");

    assert.equal(splitHttpMessage(formatRawPlusMessage(request)).body, '\n{\n  "id": 1\n}\n');
  });

  const unchanged = [
    {
      name: "a form body",
      request: httpMessage("POST / HTTP/1.1", ["Content-Type: application/x-www-form-urlencoded"], "name=alice&role=admin"),
    },
    {
      name: "malformed JSON",
      request: httpMessage("POST / HTTP/1.1", ["Content-Type: application/json"], '{"name":'),
    },
    {
      name: "JSON that is already formatted",
      request: httpMessage("POST / HTTP/1.1", ["Content-Type: application/json"], '{\r\n  "id": 1\r\n}'),
    },
    {
      name: "a message whose head has not ended",
      request: 'POST / HTTP/1.1\r\nContent-Type: application/json',
    },
  ];

  for (const { name, request } of unchanged) {
    test(`leaves ${name} unchanged`, () => {
      assert.equal(formatRawPlusMessage(request), request);
    });
  }
});

describe("isJsonMessage", () => {
  const json = [
    { name: "application/json", headers: ["Content-Type: application/json"] },
    { name: "a structured +json type", headers: ["Content-Type: application/problem+json"] },
    { name: "text/json", headers: ["Content-Type: text/json"] },
    { name: "a UTF-8 charset", headers: ["Content-Type: application/json; charset=UTF-8"] },
    { name: "a quoted charset", headers: ['Content-Type: application/json; charset="utf-8"'] },
    { name: "identity content encoding", headers: ["Content-Type: application/json", "Content-Encoding: identity"] },
    { name: "a lowercase header name", headers: ["content-type: Application/JSON"] },
  ];

  for (const { name, headers } of json) {
    test(`accepts ${name}`, () => {
      assert.equal(isJsonMessage(jsonMessage(headers)), true);
    });
  }

  const notJson = [
    { name: "no Content-Type", headers: ["Content-Length: 16"] },
    { name: "a non-JSON media type", headers: ["Content-Type: text/plain"] },
    { name: "a non-UTF-8 charset", headers: ["Content-Type: application/json; charset=iso-8859-1"] },
    { name: "a compressed body", headers: ["Content-Type: application/json", "Content-Encoding: gzip"] },
    { name: "a chunked body", headers: ["Content-Type: application/json", "Transfer-Encoding: chunked"] },
  ];

  for (const { name, headers } of notJson) {
    test(`rejects ${name}`, () => {
      assert.equal(isJsonMessage(jsonMessage(headers)), false);
    });
  }
});
