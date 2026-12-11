import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { ORGANIZER_REPLAY_PAGE_MAX, pageOrganizerReplay, resolveOrganizerReplayOpen } from "$lib/organizer-replay";

function itemIds(count: number): string[] {
  return Array.from({ length: count }, (_, index) => `item-${index + 1}`);
}

describe("resolveOrganizerReplayOpen", () => {
  test("opens a single entry by itemId", () => {
    assert.deepEqual(resolveOrganizerReplayOpen({ itemId: " item-1 " }), { mode: "ids", ids: ["item-1"], group: { kind: "none" } });
  });

  test("opens the listed itemIds in order without blanks or repeats", () => {
    const open = resolveOrganizerReplayOpen({ itemIds: ["item-2", " item-1", "", "item-2"] });

    assert.deepEqual(open, { mode: "ids", ids: ["item-2", "item-1"], group: { kind: "none" } });
  });

  test("prefers itemIds over an Organizer filter", () => {
    const open = resolveOrganizerReplayOpen({ itemIds: ["item-1"], folderId: "folder-auth" });

    assert.equal(open.mode, "ids");
  });

  test("accepts itemIds up to the page limit", () => {
    const ids = itemIds(ORGANIZER_REPLAY_PAGE_MAX);

    const open = resolveOrganizerReplayOpen({ itemIds: ids });

    assert.deepEqual(open, { mode: "ids", ids, group: { kind: "none" } });
  });

  describe("rejects itemIds", () => {
    const cases = [
      { name: "when the list is empty", value: [] },
      { name: "when every id is blank", value: ["", "  "] },
      { name: "when the list is longer than the page limit", value: itemIds(ORGANIZER_REPLAY_PAGE_MAX + 1) },
      { name: "when an id is not a string", value: ["item-1", 2] },
      { name: "when it is not a list", value: "item-1" },
    ];

    for (const { name, value } of cases) {
      test(name, () => {
        assert.throws(() => resolveOrganizerReplayOpen({ itemIds: value }));
      });
    }
  });

  test("opens the first page of an Organizer filter by default", () => {
    const open = resolveOrganizerReplayOpen({ tag: "idor" });

    assert.deepEqual(open, { mode: "filter", offset: 0, limit: ORGANIZER_REPLAY_PAGE_MAX, group: { kind: "none" } });
  });

  test("opens the requested page of an Organizer filter", () => {
    const open = resolveOrganizerReplayOpen({ folderId: "folder-auth", offset: 100, limit: 50 });

    assert.deepEqual(open, { mode: "filter", offset: 100, limit: 50, group: { kind: "none" } });
  });

  describe("rejects a filter page", () => {
    const cases = [
      { name: "with a negative offset", page: { offset: -1 } },
      { name: "with a limit of zero", page: { limit: 0 } },
      { name: "with a limit above the page limit", page: { limit: ORGANIZER_REPLAY_PAGE_MAX + 1 } },
      { name: "with a fractional limit", page: { limit: 2.5 } },
      { name: "with a limit given as text", page: { limit: "50" } },
    ];

    for (const { name, page } of cases) {
      test(name, () => {
        assert.throws(() => resolveOrganizerReplayOpen({ search: "login", ...page }));
      });
    }
  });

  test("rejects input that names no entry and no filter", () => {
    for (const input of [{}, { itemId: "  " }]) {
      assert.throws(() => resolveOrganizerReplayOpen(input), JSON.stringify(input));
    }
  });

  test("creates a new expanded tab group when groupName is given", () => {
    const open = resolveOrganizerReplayOpen({ itemId: "item-1", groupName: " Auth checks ", groupColor: "#2563eb" });

    assert.deepEqual(open.group, { kind: "new", name: "Auth checks", color: "#2563eb", collapsed: false });
  });

  test("creates a collapsed tab group when requested", () => {
    const open = resolveOrganizerReplayOpen({ itemId: "item-1", groupName: "Auth checks", groupCollapsed: true });

    assert.ok(open.group.kind === "new");
    assert.equal(open.group.collapsed, true);
  });

  test("adds the tabs to an existing tab group when groupId is given", () => {
    const open = resolveOrganizerReplayOpen({ itemId: "item-1", groupId: "group-auth" });

    assert.deepEqual(open.group, { kind: "existing", groupId: "group-auth" });
  });

  describe("rejects group options", () => {
    const cases = [
      { name: "with both groupName and groupId", group: { groupName: "Auth checks", groupId: "group-auth" } },
      { name: "with a blank groupName", group: { groupName: "  " } },
      { name: "with a blank groupId", group: { groupId: "" } },
      { name: "with groupColor but no groupName", group: { groupColor: "#2563eb" } },
      { name: "with groupCollapsed but no groupName", group: { groupCollapsed: true } },
      { name: "with a groupCollapsed that is not a boolean", group: { groupName: "Auth checks", groupCollapsed: "yes" } },
    ];

    for (const { name, group } of cases) {
      test(name, () => {
        assert.throws(() => resolveOrganizerReplayOpen({ itemId: "item-1", ...group }));
      });
    }
  });
});

describe("pageOrganizerReplay", () => {
  const matches = itemIds(5);

  test("reports where the next page starts and how many entries remain", () => {
    assert.deepEqual(pageOrganizerReplay(matches, 0, 2), { page: ["item-1", "item-2"], matched: 5, nextOffset: 2, remaining: 3 });
  });

  test("returns a short final page with nothing remaining", () => {
    assert.deepEqual(pageOrganizerReplay(matches, 4, 2), { page: ["item-5"], matched: 5, nextOffset: 5, remaining: 0 });
  });

  test("returns an empty page for an offset past the end", () => {
    assert.deepEqual(pageOrganizerReplay(matches, 10, 2), { page: [], matched: 5, nextOffset: 10, remaining: 0 });
  });
});
