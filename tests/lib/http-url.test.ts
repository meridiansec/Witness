import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  HTTP_METADATA_LIMIT,
  parseHostname,
  parseRequestDetails,
  parseRequestMetadata,
  parseRequestMetadataText,
  requestHost,
  requestHostText,
} from "$lib/http-url";

import { httpBytes, httpMessage } from "../support/http";

describe("parseHostname", () => {
  const cases = [
    { name: "a bare host", value: "example.com", expected: "example.com" },
    { name: "a host with a port", value: "example.com:8080", expected: "example.com" },
    { name: "an absolute URL", value: "https://api.example.com:8443/v1/users?page=2", expected: "api.example.com" },
    { name: "a URL with credentials", value: "https://admin:secret@api.example.com/", expected: "api.example.com" },
    { name: "a mixed-case host", value: "API.Example.com", expected: "api.example.com" },
    { name: "an IPv4 address with a port", value: "192.0.2.1:3000", expected: "192.0.2.1" },
    { name: "a bracketed IPv6 address with a port", value: "[2001:db8::1]:8080", expected: "[2001:db8::1]" },
    { name: "an empty value", value: "", expected: "" },
  ];

  for (const { name, value, expected } of cases) {
    test(`returns the hostname of ${name}`, () => {
      assert.equal(parseHostname(value), expected);
    });
  }

  test("strips the port from a value that is not a valid URL host", () => {
    assert.equal(parseHostname("bad host.example.com:8080"), "bad host.example.com");
  });
});

describe("requestHostText", () => {
  test("reads the Host header", () => {
    const request = httpMessage("GET /status HTTP/1.1", ["Host: api.example.com:8443"]);

    assert.equal(requestHostText(request), "api.example.com");
  });

  test("matches the Host header name case-insensitively", () => {
    const request = httpMessage("GET / HTTP/1.1", ["HOST: api.example.com"]);

    assert.equal(requestHostText(request), "api.example.com");
  });

  test("falls back to the host in an absolute-form target", () => {
    const request = httpMessage("GET http://api.example.com/status HTTP/1.1", ["Accept: */*"]);

    assert.equal(requestHostText(request), "api.example.com");
  });

  test("accepts LF line endings", () => {
    const request = httpMessage("GET / HTTP/1.1", ["Host: api.example.com"], "", "\n");

    assert.equal(requestHostText(request), "api.example.com");
  });

  test("ignores a Host line in the body", () => {
    const request = httpMessage("POST http://api.example.com/notes HTTP/1.1", ["Content-Type: text/plain"], "Host: other.example.com");

    assert.equal(requestHostText(request), "api.example.com");
  });

  test("ignores a Host header that starts after the metadata limit", () => {
    const padding = `X-Padding: ${"a".repeat(HTTP_METADATA_LIMIT)}`;
    const request = httpMessage("GET http://api.example.com/ HTTP/1.1", [padding, "Host: other.example.com"]);

    assert.equal(requestHostText(request), "api.example.com");
  });

  test("returns an empty string when there is no request line", () => {
    assert.equal(requestHostText(""), "");
  });
});

describe("requestHost", () => {
  test("reads the Host header from raw bytes", () => {
    const request = httpBytes(httpMessage("GET / HTTP/1.1", ["Host: api.example.com"]));

    assert.equal(requestHost(request), "api.example.com");
  });
});

describe("parseRequestMetadataText", () => {
  test("builds an https URL from the Host header and an origin-form target", () => {
    const request = httpMessage("DELETE /v1/users/42?soft=true HTTP/1.1", ["Host: api.example.com"]);

    assert.deepEqual(parseRequestMetadataText(request), {
      method: "DELETE",
      url: "https://api.example.com/v1/users/42?soft=true",
      host: "api.example.com",
    });
  });

  test("keeps an absolute-form target as the URL", () => {
    const request = httpMessage("GET http://api.example.com:8080/status HTTP/1.1", ["Host: api.example.com:8080"]);

    assert.equal(parseRequestMetadataText(request).url, "http://api.example.com:8080/status");
  });

  test("prefers a supplied URL over the request line", () => {
    const request = httpMessage("GET /status HTTP/1.1", ["Host: api.example.com"]);

    assert.equal(parseRequestMetadataText(request, "http://api.example.com/status").url, "http://api.example.com/status");
  });

  test("takes the host from the supplied URL when there is no Host header", () => {
    const request = httpMessage("GET /status HTTP/1.1");

    assert.equal(parseRequestMetadataText(request, "https://api.example.com/status").host, "api.example.com");
  });
});

describe("parseRequestMetadata", () => {
  test("reads metadata from raw bytes", () => {
    const request = httpBytes(httpMessage("PATCH /v1/users/42 HTTP/1.1", ["Host: api.example.com"]));

    assert.equal(parseRequestMetadata(request).method, "PATCH");
  });
});

describe("parseRequestDetails", () => {
  test("splits a request into method, URL, header lines and body", () => {
    const request = httpMessage(
      "POST /v1/sessions HTTP/1.1",
      ["Host: api.example.com", "Content-Type: application/json"],
      '{"user":"alice"}',
    );

    assert.deepEqual(parseRequestDetails(request), {
      method: "POST",
      url: "https://api.example.com/v1/sessions",
      headers: ["Host: api.example.com", "Content-Type: application/json"],
      body: '{"user":"alice"}',
    });
  });

  test("uses http when X-Forwarded-Proto says so", () => {
    const request = httpMessage("GET /status HTTP/1.1", ["Host: api.example.com", "X-Forwarded-Proto: http"]);

    assert.equal(parseRequestDetails(request)?.url, "http://api.example.com/status");
  });

  test("normalises an absolute-form target", () => {
    const request = httpMessage("GET http://API.EXAMPLE.COM:80/status HTTP/1.1");

    assert.equal(parseRequestDetails(request)?.url, "http://api.example.com/status");
  });

  test("keeps blank lines inside the body", () => {
    const body = "first paragraph\r\n\r\nsecond paragraph";
    const request = httpMessage("POST /notes HTTP/1.1", ["Host: api.example.com"], body);

    assert.equal(parseRequestDetails(request)?.body, body);
  });

  test("leaves the URL empty for an origin-form target without a Host header", () => {
    const request = httpMessage("GET /status HTTP/1.1");

    assert.equal(parseRequestDetails(request)?.url, "");
  });

  const invalid = [
    { name: "a lowercase method", request: httpMessage("get /status HTTP/1.1", ["Host: api.example.com"]) },
    { name: "a request line without a target", request: httpMessage("GET", ["Host: api.example.com"]) },
    { name: "an absolute target that is not a valid URL", request: httpMessage("GET http://api.example.com:99999/ HTTP/1.1") },
    { name: "a response", request: httpMessage("HTTP/1.1 200 OK", ["Content-Length: 0"]) },
  ];

  for (const { name, request } of invalid) {
    test(`returns null for ${name}`, () => {
      assert.equal(parseRequestDetails(request), null);
    });
  }
});
