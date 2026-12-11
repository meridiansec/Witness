import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { highlightSearchText } from "$lib/text-search";

describe("highlightSearchText", () => {
  test("marks every occurrence of the query and keeps the text between them", () => {
    const parts = highlightSearchText("/api/users/42/users", "users");

    assert.deepEqual(parts, [
      { text: "/api/", match: false },
      { text: "users", match: true },
      { text: "/42/", match: false },
      { text: "users", match: true },
    ]);
  });

  test("matches regardless of case and keeps the original casing", () => {
    const parts = highlightSearchText("Content-Type: application/json", "content-type");

    assert.deepEqual(parts, [
      { text: "Content-Type", match: true },
      { text: ": application/json", match: false },
    ]);
  });

  test("ignores whitespace around the query", () => {
    const parts = highlightSearchText("Authorization: Bearer", "  bearer ");

    assert.deepEqual(parts, [
      { text: "Authorization: ", match: false },
      { text: "Bearer", match: true },
    ]);
  });

  test("returns the whole value unmatched when the query is blank", () => {
    for (const query of ["", "   "]) {
      assert.deepEqual(highlightSearchText("Host: example.com", query), [{ text: "Host: example.com", match: false }], JSON.stringify(query));
    }
  });

  test("returns the whole value unmatched when the query does not occur", () => {
    assert.deepEqual(highlightSearchText("Host: example.com", "cookie"), [{ text: "Host: example.com", match: false }]);
  });
});
