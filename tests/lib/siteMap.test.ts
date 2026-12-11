import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { buildSiteMap, endpointLabel, flattenSiteMap, isHostInScope } from "$lib/siteMap";
import type { SiteMapBranch, SiteMapRow } from "$lib/siteMap";
import type { ScopeEntry } from "$lib/types";

import { historyEntry } from "../support/history";

type Outline = { label: string; endpoints: string[]; children: Outline[] };

function outline(branch: SiteMapBranch): Outline {
  return {
    label: branch.label,
    endpoints: branch.endpoints.map((entry) => `${entry.method} ${entry.path}`),
    children: branch.children.map(outline),
  };
}

function rowSummary(row: SiteMapRow): string {
  return `${"  ".repeat(row.depth)}${row.label}`;
}

function scopeRule(pattern: string, overrides: Partial<ScopeEntry> = {}): ScopeEntry {
  return { id: 1, pattern, isRegex: false, includeSubdomains: false, isInScope: true, ...overrides };
}

describe("buildSiteMap", () => {
  test("creates one branch per host, sorted by host name", () => {
    const hosts = buildSiteMap([historyEntry("https://www.example.com/"), historyEntry("https://api.example.com/health")]);

    assert.deepEqual(hosts.map((host) => host.label), ["api.example.com", "www.example.com"]);
  });

  test("keeps a path without siblings on one endpoint line under its host", () => {
    const [host] = buildSiteMap([historyEntry("https://example.com/api/v1/users")]);

    assert.deepEqual(outline(host), { label: "example.com", endpoints: ["GET /api/v1/users"], children: [] });
  });

  test("creates a directory where paths diverge, named after their shared path", () => {
    const [host] = buildSiteMap([historyEntry("https://example.com/api/v1/users"), historyEntry("https://example.com/api/v1/orders")]);

    assert.deepEqual(outline(host).children, [
      { label: "api/v1/", endpoints: ["GET /api/v1/orders", "GET /api/v1/users"], children: [] },
    ]);
  });

  test("lists a request to a directory among that directory's endpoints", () => {
    const [host] = buildSiteMap([
      historyEntry("https://example.com/api"),
      historyEntry("https://example.com/api/users"),
      historyEntry("https://example.com/api/orders"),
    ]);

    assert.deepEqual(outline(host).children, [
      { label: "api/", endpoints: ["GET /api", "GET /api/orders", "GET /api/users"], children: [] },
    ]);
  });

  test("nests directories at each further divergence", () => {
    const [host] = buildSiteMap([
      historyEntry("https://example.com/api/v1/users"),
      historyEntry("https://example.com/api/v1/orders"),
      historyEntry("https://example.com/api/v2/users"),
      historyEntry("https://example.com/api/v2/orders"),
    ]);

    assert.deepEqual(outline(host).children, [
      {
        label: "api/",
        endpoints: [],
        children: [
          { label: "api/v1/", endpoints: ["GET /api/v1/orders", "GET /api/v1/users"], children: [] },
          { label: "api/v2/", endpoints: ["GET /api/v2/orders", "GET /api/v2/users"], children: [] },
        ],
      },
    ]);
  });

  test("counts every entry beneath a branch", () => {
    const [host] = buildSiteMap([
      historyEntry("https://example.com/"),
      historyEntry("https://example.com/api/users"),
      historyEntry("https://example.com/api/orders"),
    ]);

    assert.equal(host.entries.length, 3);
    assert.equal(host.children[0].entries.length, 2);
  });

  test("gives each branch the URL of its directory on the entry's origin", () => {
    const [host] = buildSiteMap([historyEntry("http://example.com:8080/api/users"), historyEntry("http://example.com:8080/api/orders")]);

    assert.equal(host.url, "http://example.com:8080/");
    assert.equal(host.children[0].url, "http://example.com:8080/api");
  });

  test("orders endpoints by path with numbers in numeric order, then by method", () => {
    const [host] = buildSiteMap([
      historyEntry("https://example.com/items/10"),
      historyEntry("https://example.com/items/2", { method: "POST" }),
      historyEntry("https://example.com/items/2"),
    ]);

    assert.deepEqual(host.children[0].endpoints.map((entry) => `${entry.method} ${entry.path}`), [
      "GET /items/2",
      "POST /items/2",
      "GET /items/10",
    ]);
  });

  test("places an entry recorded with an absolute-form path under its path", () => {
    const entry = historyEntry("http://example.com/api/users", { path: "http://example.com/api/users?page=2" });

    const [host] = buildSiteMap([entry, historyEntry("http://example.com/api/orders")]);

    assert.equal(host.children[0].label, "api/");
    assert.ok(host.children[0].endpoints.includes(entry));
  });

  test("keeps only entries whose host or path contains the search text, in any case", () => {
    const hosts = buildSiteMap(
      [
        historyEntry("https://example.com/api/users"),
        historyEntry("https://example.com/api/orders"),
        historyEntry("https://api.example.com/users/me"),
        historyEntry("https://other.example.com/health"),
      ],
      " USERS ",
    );

    assert.deepEqual(hosts.map(outline), [
      { label: "api.example.com", endpoints: ["GET /users/me"], children: [] },
      { label: "example.com", endpoints: ["GET /api/users"], children: [] },
    ]);
  });

  test("keeps only in-scope entries when requested", () => {
    const hosts = buildSiteMap(
      [historyEntry("https://example.com/login"), historyEntry("https://other.example.com/login", { scoped: false })],
      "",
      true,
    );

    assert.deepEqual(hosts.map((host) => host.label), ["example.com"]);
  });
});

describe("isHostInScope", () => {
  test("treats every host as in scope when there are no rules", () => {
    assert.equal(isHostInScope("example.com", []), true);
  });

  const cases = [
    { name: "a host named by an include rule", host: "example.com", rules: [scopeRule("example.com")], expected: true },
    { name: "a host that differs only in case or a trailing dot", host: "Example.COM.", rules: [scopeRule("example.com")], expected: true },
    { name: "a host not named by any include rule", host: "other.example.net", rules: [scopeRule("example.com")], expected: false },
    { name: "a subdomain when subdomains are not included", host: "api.example.com", rules: [scopeRule("example.com")], expected: false },
    { name: "a subdomain when subdomains are included", host: "api.example.com", rules: [scopeRule("example.com", { includeSubdomains: true })], expected: true },
    { name: "a look-alike host that only ends with the domain", host: "attackerexample.com", rules: [scopeRule("example.com", { includeSubdomains: true })], expected: false },
    { name: "a host that starts with the domain", host: "example.com.attacker.test", rules: [scopeRule("example.com", { includeSubdomains: true })], expected: false },
    {
      name: "an included host that an exclude rule also names",
      host: "admin.example.com",
      rules: [scopeRule("example.com", { includeSubdomains: true }), scopeRule("admin.example.com", { isInScope: false })],
      expected: false,
    },
    { name: "a host outside the only exclude rule", host: "example.com", rules: [scopeRule("cdn.example.com", { isInScope: false })], expected: true },
    { name: "a host matching a regex rule", host: "api-2.example.com", rules: [scopeRule("^api-[0-9]+\\.example\\.com$", { isRegex: true })], expected: true },
    { name: "a host when the regex rule is invalid", host: "example.com", rules: [scopeRule("(example.com", { isRegex: true })], expected: false },
  ];

  for (const { name, host, rules, expected } of cases) {
    test(`${expected ? "includes" : "excludes"} ${name}`, () => {
      assert.equal(isHostInScope(host, rules), expected);
    });
  }
});

describe("endpointLabel", () => {
  const cases = [
    { name: "the full path at the host root", url: "https://example.com/api/users", directory: "/", expected: "/api/users" },
    { name: "the path relative to its directory", url: "https://example.com/api/v1/users", directory: "/api", expected: "v1/users" },
    { name: "a slash for a request to the directory itself", url: "https://example.com/api", directory: "/api", expected: "/" },
    { name: "the relative path of an absolute-form request target", url: "http://example.com/api/users", path: "http://example.com/api/users?page=2", directory: "/api", expected: "users?page=2" },
    { name: "the full path when it is outside the directory", url: "https://example.com/apiv2/users", directory: "/api", expected: "/apiv2/users" },
  ];

  for (const { name, url, path, directory, expected } of cases) {
    test(`returns ${name}`, () => {
      const entry = historyEntry(url, path === undefined ? {} : { path });

      assert.equal(endpointLabel(entry, directory), expected);
    });
  }
});

describe("flattenSiteMap", () => {
  const hosts = buildSiteMap([
    historyEntry("https://example.com/"),
    historyEntry("https://example.com/api/users"),
    historyEntry("https://example.com/api/orders"),
  ]);
  const apiKey = hosts[0].children[0].key;

  test("lists each branch before its child branches and then its endpoints, indented by depth", () => {
    const rows = flattenSiteMap(hosts, new Set());

    assert.deepEqual(rows.map(rowSummary), ["example.com", "  api/", "    orders", "    users", "  /"]);
  });

  test("hides the contents of a collapsed branch but keeps its row", () => {
    const rows = flattenSiteMap(hosts, new Set([apiKey]));

    assert.deepEqual(rows.map(rowSummary), ["example.com", "  api/", "  /"]);
  });

  test("expands collapsed branches when forced", () => {
    const rows = flattenSiteMap(hosts, new Set([apiKey]), true);

    assert.equal(rows.length, 5);
  });
});
