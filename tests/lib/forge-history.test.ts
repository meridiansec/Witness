import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  explicitHistoryIds,
  historyCurl,
  historyOrganizerTags,
  historyOrganizerTitle,
  historySaveOverrides,
  historySearchFilter,
  historyTitleFrom,
  historyView,
  presentHistoryMessages,
  unifiedDiff,
  type HistoryView,
} from "$lib/forge-history";

import { httpMessage } from "../support/http";

const loginRequest = httpMessage(
  "POST /login?next=%2Fadmin&debug HTTP/1.1",
  ["Host: example.com", "Cookie: session=abc123; theme=dark", "Content-Type: application/json", "Content-Length: 41"],
  `{"user":{"name":"alice","roles":["admin"]}}`,
);
const loginResponse = httpMessage(
  "HTTP/1.1 302 Found",
  ["Location: /admin", "Set-Cookie: session=def456; HttpOnly", "Set-Cookie: csrf=789; Secure"],
  `{"redirect":"/admin"}`,
);
const loginUrl = "https://example.com/login?next=%2Fadmin&debug";

function view(overrides: Partial<HistoryView> = {}): HistoryView {
  return { ...historyView({}), ...overrides };
}

describe("historySearchFilter", () => {
  test("leaves every filter unset when no arguments are given", () => {
    const filter = historySearchFilter({});
    const { sortBy, sortDescending, exactHost, inScopeOnly, ...filters } = filter;

    assert.deepEqual({ sortBy, sortDescending, exactHost, inScopeOnly }, { sortBy: "timestamp", sortDescending: true, exactHost: false, inScopeOnly: false });
    for (const [name, value] of Object.entries(filters)) {
      assert.ok(value === null || (Array.isArray(value) && value.length === 0), `${name} is unset`);
    }
  });

  test("trims text filters and treats blank text as unset", () => {
    const filter = historySearchFilter({ search: "  password  ", host: "   " });

    assert.deepEqual({ search: filter.search, host: filter.host }, { search: "password", host: null });
  });

  test("upper-cases HTTP methods", () => {
    const filter = historySearchFilter({ method: "post", methods: [" get ", "Put"] });

    assert.deepEqual({ method: filter.method, methods: filter.methods }, { method: "POST", methods: ["GET", "PUT"] });
  });

  test("normalizes file extensions to lower case without the dot", () => {
    const filter = historySearchFilter({ extensions: [".JS", "json"], excludeExtensions: [".png"] });

    assert.deepEqual({ extensions: filter.extensions, excludeExtensions: filter.excludeExtensions }, { extensions: ["js", "json"], excludeExtensions: ["png"] });
  });

  test("ignores blank slice names", () => {
    const filter = historySearchFilter({ slices: ["Auth traffic", "  "] });

    assert.deepEqual(filter.slices, ["Auth traffic"]);
  });

  test("accepts header and substring filters", () => {
    const filter = historySearchFilter({
      header: { name: "X-Debug", value: "1", side: "request" },
      substring: { value: "password", side: "response" },
    });

    assert.deepEqual({ header: filter.header, substring: filter.substring }, {
      header: { name: "X-Debug", value: "1", side: "request" },
      substring: { value: "password", side: "response" },
    });
  });

  describe("rejects malformed arguments", () => {
    const thirteenSlices = Array.from({ length: 13 }, (_, index) => `Slice ${index + 1}`);
    const thirtyThreeMethods = Array.from({ length: 33 }, () => "GET");
    const cases: { name: string; args: Record<string, unknown> }[] = [
      { name: "a method with non-letters", args: { method: "GET /" } },
      { name: "an extension with a path", args: { extensions: ["../js"] } },
      { name: "a status above 999", args: { statusMin: 1_000 } },
      { name: "a negative status", args: { statuses: [-1] } },
      { name: "a fractional status", args: { statusMax: 200.5 } },
      { name: "a status given as text", args: { statuses: ["200"] } },
      { name: "an unknown MIME type", args: { mimeType: "application/pdf" } },
      { name: "an unknown sort column", args: { sortBy: "random" } },
      { name: "an unknown search surface", args: { searchIn: ["cookies"] } },
      { name: "more than twelve slices", args: { slices: thirteenSlices } },
      { name: "a list of more than 32 values", args: { methods: thirtyThreeMethods } },
      { name: "a boolean given as text", args: { inScopeOnly: "true" } },
      { name: "text given as a number", args: { search: 42 } },
      { name: "a header filter without a name", args: { header: { value: "1" } } },
      { name: "a substring filter without a side", args: { substring: { value: "password" } } },
    ];

    for (const { name, args } of cases) {
      test(name, () => {
        assert.throws(() => historySearchFilter(args));
      });
    }
  });
});

describe("historySaveOverrides", () => {
  test("returns no overrides when none are given", () => {
    assert.deepEqual(historySaveOverrides(undefined), []);
  });

  test("tells an omitted field apart from one set to clear it", () => {
    const [cleared, untouched] = historySaveOverrides([
      { historyId: "entry-1", folderId: "", tags: [], notes: "" },
      { historyId: "entry-2" },
    ]);

    assert.deepEqual(
      [cleared, untouched].map((override) => ({ folderId: override?.folderId, hasFolder: override?.hasFolder, hasTags: override?.hasTags, hasNotes: override?.hasNotes })),
      [
        { folderId: null, hasFolder: true, hasTags: true, hasNotes: true },
        { folderId: null, hasFolder: false, hasTags: false, hasNotes: false },
      ],
    );
  });

  test("trims the history id and the override text", () => {
    const [override] = historySaveOverrides([{ historyId: " entry-1 ", title: "  Admin login  " }]);

    assert.deepEqual({ historyId: override?.historyId, title: override?.title }, { historyId: "entry-1", title: "Admin login" });
  });

  describe("rejects malformed overrides", () => {
    const cases: { name: string; value: unknown }[] = [
      { name: "a value that is not an array", value: { historyId: "entry-1" } },
      { name: "more than 500 entries", value: Array.from({ length: 501 }, (_, index) => ({ historyId: `entry-${index}` })) },
      { name: "an entry that is not an object", value: ["entry-1"] },
      { name: "an entry without a history id", value: [{ title: "Admin login" }] },
      { name: "tags that are not strings", value: [{ historyId: "entry-1", tags: [1] }] },
      { name: "a title that is not a string", value: [{ historyId: "entry-1", title: 1 }] },
    ];

    for (const { name, value } of cases) {
      test(name, () => {
        assert.throws(() => historySaveOverrides(value));
      });
    }
  });
});

describe("explicitHistoryIds", () => {
  test("prefers the id list over a single id and the override ids", () => {
    assert.deepEqual(explicitHistoryIds(["entry-1"], "entry-2", ["entry-3"]), ["entry-1"]);
  });

  test("uses the single id when no list is given", () => {
    assert.deepEqual(explicitHistoryIds(null, "entry-2", ["entry-3"]), ["entry-2"]);
  });

  test("uses the override ids when no other ids are given", () => {
    assert.deepEqual(explicitHistoryIds(null, null, ["entry-3"]), ["entry-3"]);
  });

  test("returns null when no ids are given", () => {
    assert.equal(explicitHistoryIds(null, null, []), null);
  });

  test("trims ids and drops duplicates and blanks", () => {
    assert.deepEqual(explicitHistoryIds([" entry-1 ", "entry-1", "", "entry-2"], null, []), ["entry-1", "entry-2"]);
  });

  describe("rejects a list without 1 to 500 usable ids", () => {
    const cases = [
      { name: "only blank ids", ids: ["  "] },
      { name: "501 ids", ids: Array.from({ length: 501 }, (_, index) => `entry-${index}`) },
    ];

    for (const { name, ids } of cases) {
      test(name, () => {
        assert.throws(() => explicitHistoryIds(ids, null, []));
      });
    }
  });
});

describe("historyTitleFrom", () => {
  test("defaults to the URL", () => {
    assert.equal(historyTitleFrom(undefined), "url");
  });

  test("rejects an unknown title source", () => {
    assert.throws(() => historyTitleFrom("title"));
  });
});

describe("historyOrganizerTitle", () => {
  const entry = { url: "https://example.com/login?next=%2F", method: "POST", host: "example.com", path: "/login?next=%2F" };
  const cases = [
    { titleFrom: "url" as const, expected: "https://example.com/login?next=%2F" },
    { titleFrom: "methodPath" as const, expected: "POST /login?next=%2F" },
    { titleFrom: "hostPath" as const, expected: "example.com/login?next=%2F" },
  ];

  for (const { titleFrom, expected } of cases) {
    test(`builds the title from ${titleFrom}`, () => {
      assert.equal(historyOrganizerTitle(entry, titleFrom), expected);
    });
  }

  test("adds the slash between host and a path without one", () => {
    assert.equal(historyOrganizerTitle({ ...entry, path: "*" }, "hostPath"), "example.com/*");
  });
});

describe("historyOrganizerTags", () => {
  test("uses the entry's override tags in place of the shared tags", () => {
    assert.deepEqual(historyOrganizerTags(["triage"], ["auth"], [], [], null, false), ["auth"]);
  });

  test("adds every selected slice when entries must match all slices", () => {
    const tags = historyOrganizerTags(["triage"], null, ["Auth traffic"], ["Auth traffic", "Admin"], "all", true);

    assert.deepEqual(tags, ["triage", "Auth traffic", "Admin"]);
  });

  test("adds only the selected slices the entry carries when entries may match any slice", () => {
    const tags = historyOrganizerTags([], null, ["auth traffic", "Uploads"], ["Auth traffic", "Admin"], "any", true);

    assert.deepEqual(tags, ["auth traffic"]);
  });

  test("adds the entry's own slice tags when no slices were selected", () => {
    assert.deepEqual(historyOrganizerTags([], null, ["Uploads"], [], null, true), ["Uploads"]);
  });

  test("adds no slice tags unless asked to", () => {
    assert.deepEqual(historyOrganizerTags(["triage"], null, ["Uploads"], [], null, false), ["triage"]);
  });

  test("drops blank tags and case-insensitive duplicates, keeping the first spelling", () => {
    assert.deepEqual(historyOrganizerTags(["Auth", " auth ", "  ", "IDOR"], null, [], [], null, false), ["Auth", "IDOR"]);
  });

  test("keeps at most 32 tags", () => {
    const shared = Array.from({ length: 40 }, (_, index) => `tag-${index + 1}`);

    assert.equal(historyOrganizerTags(shared, null, [], [], null, false).length, 32);
  });
});

describe("historyView", () => {
  test("reads both parts from the start when no arguments are given", () => {
    const { part, textOffset } = historyView({});

    assert.deepEqual({ part, textOffset }, { part: "both", textOffset: 0 });
  });

  test("uses the caller's defaults for arguments that are not given", () => {
    const result = historyView({ part: "body" }, { part: "headers", maxBytes: 4_096 });

    assert.deepEqual({ part: result.part, maxBytes: result.maxBytes }, { part: "body", maxBytes: 4_096 });
  });

  test("accepts the largest page size", () => {
    assert.equal(historyView({ maxBytes: 200_000 }).maxBytes, 200_000);
  });

  test("rejects a page size above the largest", () => {
    assert.throws(() => historyView({ maxBytes: 200_001 }));
  });
});

describe("presentHistoryMessages", () => {
  test("returns only the headers when asked for the head", () => {
    const presented = presentHistoryMessages({ url: loginUrl, request: loginRequest, response: loginResponse, view: view({ part: "headers" }) });

    assert.equal(presented.response, "HTTP/1.1 302 Found\r\nLocation: /admin\r\nSet-Cookie: session=def456; HttpOnly\r\nSet-Cookie: csrf=789; Secure");
  });

  test("returns only the body when asked for the body", () => {
    const presented = presentHistoryMessages({ url: loginUrl, request: loginRequest, response: loginResponse, view: view({ part: "body" }) });

    assert.equal(presented.response, `{"redirect":"/admin"}`);
  });

  test("returns one page of a long message and reports that it was cut", () => {
    const presented = presentHistoryMessages({ url: loginUrl, request: loginRequest, response: loginResponse, view: view({ part: "body", textOffset: 2, maxBytes: 8 }) });

    assert.deepEqual(
      { response: presented.response, responseTruncated: presented.responseTruncated, responseLength: presented.responseLength },
      { response: "redirect", responseTruncated: true, responseLength: 21 },
    );
  });

  test("extracts decoded query parameters from the URL", () => {
    const presented = presentHistoryMessages({ url: loginUrl, request: loginRequest, response: loginResponse, view: view({ extract: ["query"] }) });

    assert.deepEqual(presented.query, [{ name: "next", value: "/admin" }, { name: "debug", value: "" }]);
  });

  test("extracts request cookies one by one and each Set-Cookie header", () => {
    const presented = presentHistoryMessages({ url: loginUrl, request: loginRequest, response: loginResponse, view: view({ extract: ["cookies"] }) });

    assert.deepEqual(presented.cookies, {
      request: ["session=abc123", "theme=dark"],
      response: ["session=def456; HttpOnly", "csrf=789; Secure"],
    });
  });

  test("reads a JSON Pointer value from a message body", () => {
    const presented = presentHistoryMessages({ url: loginUrl, request: loginRequest, response: loginResponse, view: view({ jsonPointers: ["/user/roles/0"] }) });

    assert.deepEqual((presented.json as { request: unknown }).request, [{ pointer: "/user/roles/0", value: "admin" }]);
  });

  test("unescapes ~1 and ~0 in JSON Pointer segments", () => {
    const request = httpMessage("POST /config HTTP/1.1", ["Host: example.com"], `{"a/b":{"c~d":true}}`);

    const presented = presentHistoryMessages({ url: "https://example.com/config", request, response: "", view: view({ jsonPointers: ["/a~1b/c~0d"] }) });

    assert.deepEqual((presented.json as { request: unknown }).request, [{ pointer: "/a~1b/c~0d", value: true }]);
  });

  describe("reports a JSON Pointer that cannot be read", () => {
    const cases = [
      { name: "a pointer without a leading slash", pointer: "user" },
      { name: "an index past the end of an array", pointer: "/user/roles/1" },
      { name: "a non-numeric array index", pointer: "/user/roles/first" },
      { name: "a missing property", pointer: "/user/email" },
    ];

    for (const { name, pointer } of cases) {
      test(name, () => {
        const presented = presentHistoryMessages({ url: loginUrl, request: loginRequest, response: "", view: view({ jsonPointers: [pointer] }) });

        const [result] = (presented.json as { request: Record<string, unknown>[] }).request;
        assert.equal(typeof result?.error, "string");
      });
    }
  });

  test("reports a body that is not JSON once per pointer", () => {
    const presented = presentHistoryMessages({ url: loginUrl, request: loginRequest, response: loginResponse.replace(`{"redirect":"/admin"}`, "<html>"), view: view({ jsonPointers: ["/a", "/b"] }) });

    assert.deepEqual((presented.json as { response: unknown }).response, [
      { pointer: "/a", error: "message body is not JSON" },
      { pointer: "/b", error: "message body is not JSON" },
    ]);
  });
});

describe("historyCurl", () => {
  test("builds a command with the method, URL, headers, and body", () => {
    const request = httpMessage("POST /login HTTP/1.1", ["Host: example.com", "Content-Length: 9"], "user=demo");

    const { command } = historyCurl("https://example.com/login", "POST", request);

    assert.equal(command, "curl -X 'POST' 'https://example.com/login' -H 'Host: example.com' --data-binary 'user=demo'");
  });

  test("quotes single quotes so captured values stay one shell argument", () => {
    const request = httpMessage("GET / HTTP/1.1", ["X-Note: it's'; rm -rf ~; echo '"]);

    const { command } = historyCurl("https://example.com/", "GET", request);

    assert.ok(command.endsWith(`-H 'X-Note: it'\\''s'\\''; rm -rf ~; echo '\\'''`), command);
  });

  test("cuts a body longer than the limit and reports it", () => {
    const request = httpMessage("POST /upload HTTP/1.1", ["Host: example.com"], "abcdefgh");

    const result = historyCurl("https://example.com/upload", "POST", request, 4);

    assert.deepEqual(result, {
      command: "curl -X 'POST' 'https://example.com/upload' -H 'Host: example.com' --data-binary 'abcd'",
      truncated: true,
    });
  });
});

describe("unifiedDiff", () => {
  test("marks removed and added lines and counts them", () => {
    const result = unifiedDiff("HTTP/1.1 200 OK\nX-Role: user\n", "HTTP/1.1 200 OK\nX-Role: admin\n", "entry-1", "entry-2");

    assert.deepEqual(result, {
      diff: "--- entry-1\n+++ entry-2\n HTTP/1.1 200 OK\n-X-Role: user\n+X-Role: admin\n ",
      additions: 1,
      deletions: 1,
      truncated: false,
    });
  });

  test("reports no changes for identical text", () => {
    const { additions, deletions } = unifiedDiff("HTTP/1.1 200 OK", "HTTP/1.1 200 OK", "entry-1", "entry-2");

    assert.deepEqual({ additions, deletions }, { additions: 0, deletions: 0 });
  });

  test("compares at most 400 lines per side and says so", () => {
    const longBody = Array.from({ length: 401 }, (_, index) => `line ${index + 1}`).join("\n");

    const result = unifiedDiff(longBody, longBody, "entry-1", "entry-2");

    assert.equal(result.truncated, true);
    assert.match(result.diff, /# truncated after 400 lines on a side$/);
  });
});
