import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { applyJarToRequest, cookiesForRequest, createJar, storeSetCookies } from "$lib/flows/cookies";
import { bytesToText } from "$lib/flows/model";

import { FIXED_NOW, header, rawRequest } from "../../support/flows";

const HOUR_MS = 60 * 60 * 1000;

function jarWith(setCookies: string[], host = "example.com", path = "/") {
  const jar = createJar();
  storeSetCookies(jar, setCookies, host, path, FIXED_NOW);
  return jar;
}

function namesFor(jar: ReturnType<typeof createJar>, host: string, path = "/", secure = true, now = FIXED_NOW) {
  return cookiesForRequest(jar, host, path, secure, now).map((cookie) => cookie.name);
}

describe("storeSetCookies", () => {
  test("replaces a cookie with the same name, domain and path", () => {
    const jar = jarWith(["session=first"]);

    storeSetCookies(jar, ["session=second"], "example.com", "/", FIXED_NOW);

    assert.deepEqual(jar.cookies.map((cookie) => cookie.value), ["second"]);
  });

  test("rejects a Domain attribute that does not cover the responding host", () => {
    const jar = jarWith(["session=abc; Domain=other.example.com"], "api.example.com");

    assert.equal(jar.cookies.length, 0);
  });

  test("ignores headers without a cookie name", () => {
    const jar = jarWith(["=abc", "flag"]);

    assert.equal(jar.cookies.length, 0);
  });

  describe("deletes a stored cookie when the new one has already expired", () => {
    const cases = [
      { name: "Max-Age=0", attribute: "Max-Age=0" },
      { name: "a negative Max-Age", attribute: "Max-Age=-1" },
      { name: "an Expires date in the past", attribute: `Expires=${new Date(FIXED_NOW - HOUR_MS).toUTCString()}` },
    ];

    for (const { name, attribute } of cases) {
      test(name, () => {
        const jar = jarWith(["session=abc"]);

        storeSetCookies(jar, [`session=; ${attribute}`], "example.com", "/", FIXED_NOW);

        assert.equal(jar.cookies.length, 0);
      });
    }
  });

  test("lets Max-Age take precedence over Expires", () => {
    const pastDate = new Date(FIXED_NOW - HOUR_MS).toUTCString();

    const jar = jarWith([`session=abc; Expires=${pastDate}; Max-Age=3600`]);

    assert.equal(jar.cookies[0]?.expiresAt, FIXED_NOW + HOUR_MS);
  });
});

describe("cookiesForRequest", () => {
  test("sends a cookie without a Domain attribute only to the host that set it", () => {
    const jar = jarWith(["session=abc"], "example.com");

    assert.deepEqual(namesFor(jar, "example.com"), ["session"]);
    assert.deepEqual(namesFor(jar, "api.example.com"), []);
  });

  test("sends a cookie with a Domain attribute to that domain and its subdomains", () => {
    const jar = jarWith(["session=abc; Domain=.example.com"], "login.example.com");

    for (const host of ["example.com", "api.example.com"]) {
      assert.deepEqual(namesFor(jar, host), ["session"], host);
    }
    assert.deepEqual(namesFor(jar, "example.org"), []);
  });

  test("ignores the port when matching hosts", () => {
    const jar = jarWith(["session=abc"], "example.com:8443");

    assert.deepEqual(namesFor(jar, "example.com:443"), ["session"]);
  });

  test("defaults the cookie path to the directory of the request path", () => {
    const jar = jarWith(["session=abc"], "example.com", "/account/login?next=/");

    assert.deepEqual(namesFor(jar, "example.com", "/account/settings"), ["session"]);
    assert.deepEqual(namesFor(jar, "example.com", "/admin"), []);
  });

  test("matches a cookie path only at a segment boundary", () => {
    const jar = jarWith(["session=abc; Path=/account"]);

    assert.deepEqual(namesFor(jar, "example.com", "/account/profile"), ["session"]);
    assert.deepEqual(namesFor(jar, "example.com", "/accounts"), []);
  });

  test("withholds Secure cookies from plain HTTP requests", () => {
    const jar = jarWith(["session=abc; Secure", "theme=dark"]);

    assert.deepEqual(namesFor(jar, "example.com", "/", false), ["theme"]);
  });

  test("stops sending a cookie once its Max-Age has elapsed", () => {
    const jar = jarWith(["session=abc; Max-Age=3600"]);
    const expiresAt = FIXED_NOW + HOUR_MS;

    assert.deepEqual(namesFor(jar, "example.com", "/", true, expiresAt - 1), ["session"]);
    assert.deepEqual(namesFor(jar, "example.com", "/", true, expiresAt), []);
  });

  test("sends one cookie per name, preferring the most specific path", () => {
    const jar = jarWith(["session=site; Path=/", "session=account; Path=/account"]);

    const cookies = cookiesForRequest(jar, "example.com", "/account/profile", true, FIXED_NOW);

    assert.deepEqual(cookies.map((cookie) => cookie.value), ["account"]);
  });
});

describe("applyJarToRequest", () => {
  const request = rawRequest(["GET /account HTTP/1.1", "Host: example.com", "Cookie: theme=dark"]);

  test("adds stored cookies to the request's existing Cookie header", () => {
    const jar = jarWith(["session=abc"]);

    const applied = applyJarToRequest(jar, request, true, FIXED_NOW);

    assert.equal(header(bytesToText(applied.raw), "Cookie"), "theme=dark; session=abc");
  });

  test("leaves out cookies the step sets itself", () => {
    const jar = jarWith(["session=abc", "csrf=123"]);

    const applied = applyJarToRequest(jar, request, true, FIXED_NOW, new Set(["session"]));

    assert.deepEqual(applied.applied, ["csrf"]);
  });

  test("leaves out cookies whose names cannot appear in a Cookie header", () => {
    const jar = jarWith(["bad name=abc", "session=abc"]);

    const applied = applyJarToRequest(jar, request, true, FIXED_NOW);

    assert.deepEqual(applied.applied, ["session"]);
  });

  test("returns the request unchanged when no cookie matches", () => {
    const jar = jarWith(["session=abc"], "other.example.com");

    const applied = applyJarToRequest(jar, request, true, FIXED_NOW);

    assert.equal(applied.raw, request);
  });
});
