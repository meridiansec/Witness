import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { catalogOrganizerTags, entriesCarryingTag, findOrganizerTags } from "$lib/organizer-tags";
import type { OrganizerTagUsage } from "$lib/organizer-tags";

function item(id: string, tags: string[]) {
  return { id, title: `GET /api/${id}`, method: "GET", host: "api.example.com", path: `/api/${id}`, tags };
}

function usage(name: string, overrides: Partial<OrganizerTagUsage> = {}): OrganizerTagUsage {
  return { name, color: null, defined: false, itemCount: 0, ...overrides };
}

describe("catalogOrganizerTags", () => {
  test("lists defined tags with their colour and the number of entries carrying them", () => {
    const catalog = catalogOrganizerTags([{ name: "idor", color: "#dc2626" }], [item("users", ["idor"]), item("orders", ["idor"])]);

    assert.deepEqual(catalog, [usage("idor", { color: "#dc2626", defined: true, itemCount: 2 })]);
  });

  test("lists a defined tag that no entry carries", () => {
    const catalog = catalogOrganizerTags([{ name: "xss", color: "#f59e0b" }], []);

    assert.deepEqual(catalog, [usage("xss", { color: "#f59e0b", defined: true })]);
  });

  test("lists tags found only on entries as undefined and without a colour", () => {
    const catalog = catalogOrganizerTags([], [item("users", ["needs-retest"])]);

    assert.deepEqual(catalog, [usage("needs-retest", { itemCount: 1 })]);
  });

  test("treats names that differ only in case as one tag under its defined spelling", () => {
    const catalog = catalogOrganizerTags([{ name: "IDOR", color: "#dc2626" }], [item("users", ["idor"]), item("orders", ["Idor"])]);

    assert.deepEqual(catalog, [usage("IDOR", { color: "#dc2626", defined: true, itemCount: 2 })]);
  });

  test("counts an entry once when it carries the same tag twice", () => {
    const catalog = catalogOrganizerTags([], [item("users", ["idor", " IDOR "])]);

    assert.equal(catalog[0].itemCount, 1);
  });

  test("ignores blank tag names", () => {
    const catalog = catalogOrganizerTags([{ name: "  ", color: "#dc2626" }], [item("users", ["", " "])]);

    assert.deepEqual(catalog, []);
  });

  test("sorts tags by name", () => {
    const catalog = catalogOrganizerTags([{ name: "xss", color: "#f59e0b" }], [item("users", ["idor", "auth-bypass"])]);

    assert.deepEqual(catalog.map((tag) => tag.name), ["auth-bypass", "idor", "xss"]);
  });
});

describe("findOrganizerTags", () => {
  const catalog = [usage("auth-bypass"), usage("idor"), usage("IDOR-confirmed")];

  test("returns tags whose name contains the query in any case", () => {
    assert.deepEqual(findOrganizerTags(catalog, " idor ").map((tag) => tag.name), ["idor", "IDOR-confirmed"]);
  });

  test("returns nothing for a blank query", () => {
    assert.deepEqual(findOrganizerTags(catalog, "  "), []);
  });
});

describe("entriesCarryingTag", () => {
  test("returns the entries that carry the tag in any case or spacing", () => {
    const items = [item("users", ["IDOR"]), item("orders", ["xss"]), item("invoices", [" idor "])];

    assert.deepEqual(entriesCarryingTag(items, "idor").map((entry) => entry.id), ["users", "invoices"]);
  });

  test("does not match tags that only contain the name", () => {
    const items = [item("users", ["idor-confirmed"])];

    assert.deepEqual(entriesCarryingTag(items, "idor"), []);
  });

  test("returns nothing for a blank name", () => {
    assert.deepEqual(entriesCarryingTag([item("users", [""])], " "), []);
  });
});
