import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { aiBaseUrlOrigin, aiKeyHostMismatch } from "$lib/ai-key-host";

describe("aiBaseUrlOrigin", () => {
  describe("returns the origin of an HTTP or HTTPS base URL", () => {
    const cases = [
      { name: "an HTTPS URL with a path", baseUrl: "https://api.example.com/v1/", origin: "https://api.example.com" },
      { name: "a local HTTP server with a port", baseUrl: "http://127.0.0.1:11434/v1", origin: "http://127.0.0.1:11434" },
      { name: "a URL with the default HTTPS port", baseUrl: "https://api.example.com:443/v1", origin: "https://api.example.com" },
      { name: "a URL surrounded by whitespace", baseUrl: "  https://api.example.com/v1\n", origin: "https://api.example.com" },
    ];

    for (const { name, baseUrl, origin } of cases) {
      test(name, () => {
        assert.equal(aiBaseUrlOrigin(baseUrl), origin);
      });
    }
  });

  describe("returns null for a base URL a key cannot be sent to", () => {
    const cases = [
      { name: "a file URL", baseUrl: "file:///etc/hosts" },
      { name: "a javascript URL", baseUrl: "javascript:alert(1)" },
      { name: "a host without a scheme", baseUrl: "api.example.com/v1" },
      { name: "an empty value", baseUrl: "" },
    ];

    for (const { name, baseUrl } of cases) {
      test(name, () => {
        assert.equal(aiBaseUrlOrigin(baseUrl), null);
      });
    }
  });
});

describe("aiKeyHostMismatch", () => {
  const savedOrigin = "https://api.example.com";

  test("returns null when no key is saved", () => {
    const mismatch = aiKeyHostMismatch({ aiApiKeyConfigured: false, aiApiKeyOrigin: "", aiBaseUrl: "https://other.example.com/v1" });

    assert.equal(mismatch, null);
  });

  test("returns null when the base URL is on the host the key was saved for", () => {
    const mismatch = aiKeyHostMismatch({ aiApiKeyConfigured: true, aiApiKeyOrigin: savedOrigin, aiBaseUrl: "https://api.example.com/v2/" });

    assert.equal(mismatch, null);
  });

  describe("reports the saved and current origins when the base URL moves elsewhere", () => {
    const cases = [
      { name: "another host", baseUrl: "https://other.example.com/v1", current: "https://other.example.com" },
      { name: "the same host over plain HTTP", baseUrl: "http://api.example.com/v1", current: "http://api.example.com" },
      { name: "the same host on another port", baseUrl: "https://api.example.com:8443/v1", current: "https://api.example.com:8443" },
    ];

    for (const { name, baseUrl, current } of cases) {
      test(name, () => {
        const mismatch = aiKeyHostMismatch({ aiApiKeyConfigured: true, aiApiKeyOrigin: savedOrigin, aiBaseUrl: baseUrl });

        assert.deepEqual(mismatch, { saved: savedOrigin, current });
      });
    }
  });

  test("returns null while the base URL cannot be parsed", () => {
    const mismatch = aiKeyHostMismatch({ aiApiKeyConfigured: true, aiApiKeyOrigin: savedOrigin, aiBaseUrl: "https://" });

    assert.equal(mismatch, null);
  });
});
