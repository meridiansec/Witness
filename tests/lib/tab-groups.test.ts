import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { buildTabBarEntries } from "$lib/tab-groups";
import type { TabGroup } from "$lib/types";

const authGroup: TabGroup = { id: "group-auth", name: "Authentication", color: "#2563eb", collapsed: false };

describe("buildTabBarEntries", () => {
  test("shows ungrouped tabs individually in their order", () => {
    const tabs = [
      { id: 1, groupId: null },
      { id: 2, groupId: null },
    ];

    const entries = buildTabBarEntries(tabs, [authGroup]);

    assert.deepEqual(entries, [
      { kind: "tab", tab: tabs[0] },
      { kind: "tab", tab: tabs[1] },
    ]);
  });

  test("gathers a group's tabs into one entry at the position of its first tab", () => {
    const tabs = [
      { id: 1, groupId: null },
      { id: 2, groupId: authGroup.id },
      { id: 3, groupId: null },
      { id: 4, groupId: authGroup.id },
    ];

    const entries = buildTabBarEntries(tabs, [authGroup]);

    assert.deepEqual(entries, [
      { kind: "tab", tab: tabs[0] },
      { kind: "group", group: authGroup, tabs: [tabs[1], tabs[3]] },
      { kind: "tab", tab: tabs[2] },
    ]);
  });

  test("shows a tab individually when its group no longer exists", () => {
    const tabs = [{ id: 1, groupId: "group-deleted" }];

    const entries = buildTabBarEntries(tabs, [authGroup]);

    assert.deepEqual(entries, [{ kind: "tab", tab: tabs[0] }]);
  });
});
