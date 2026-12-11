import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  combineHistoryRefresh,
  dedupeHistoryRows,
  HISTORY_PAGE_SIZE,
  historyAnchorScrollTop,
  historyOrderIsNewestFirst,
  historyReloadChunks,
  historyScrollAnchor,
  keepLoadedHistorySelection,
  mergeHistoryPrefix,
  trimHistoryRows,
} from "$lib/history-rows";

const rowHeight = 24;

function rows(...ids: string[]): { id: string }[] {
  return ids.map((id) => ({ id }));
}

describe("trimHistoryRows", () => {
  const pageSize = 3;

  test("leaves rows alone while they fit in one page", () => {
    assert.equal(trimHistoryRows(rows("r1", "r2", "r3"), [], pageSize), null);
  });

  test("keeps the first page and reports that more rows can be loaded", () => {
    const trimmed = trimHistoryRows(rows("r1", "r2", "r3", "r4"), [], pageSize);

    assert.deepEqual(trimmed?.rows, rows("r1", "r2", "r3"));
    assert.equal(trimmed?.hasMore, true);
  });

  test("unselects rows that were dropped", () => {
    const trimmed = trimHistoryRows(rows("r1", "r2", "r3", "r4"), ["r2", "r4"], pageSize);

    assert.deepEqual(trimmed?.selectedIds, ["r2"]);
  });

  test("uses the History page size by default", () => {
    const loaded = rows(...Array.from({ length: HISTORY_PAGE_SIZE + 1 }, (_, index) => `r${index}`));

    assert.equal(trimHistoryRows(loaded, [])?.rows.length, HISTORY_PAGE_SIZE);
  });
});

describe("combineHistoryRefresh", () => {
  test("keeps a merge when only merges are requested", () => {
    assert.equal(combineHistoryRefresh(null, "merge"), "merge");
    assert.equal(combineHistoryRefresh("merge", "merge"), "merge");
  });

  test("upgrades to a reload when either request is a reload", () => {
    assert.equal(combineHistoryRefresh("merge", "reload"), "reload");
    assert.equal(combineHistoryRefresh("reload", "merge"), "reload");
  });
});

describe("historyOrderIsNewestFirst", () => {
  const cases = [
    { name: "the default sort, descending", filter: { sortDescending: true }, expected: true },
    { name: "timestamp, descending", filter: { sortBy: "timestamp", sortDescending: true }, expected: true },
    { name: "timestamp, ascending", filter: { sortBy: "timestamp", sortDescending: false }, expected: false },
    { name: "another column, descending", filter: { sortBy: "status", sortDescending: true }, expected: false },
  ];

  for (const { name, filter, expected } of cases) {
    test(`is ${expected} for ${name}`, () => {
      assert.equal(historyOrderIsNewestFirst(filter), expected);
    });
  }
});

describe("dedupeHistoryRows", () => {
  test("keeps the first row for each id", () => {
    const loaded = [
      { id: "r1", status: 200 },
      { id: "r2", status: 200 },
      { id: "r1", status: 500 },
    ];

    assert.deepEqual(dedupeHistoryRows(loaded), [loaded[0], loaded[1]]);
  });
});

describe("mergeHistoryPrefix", () => {
  test("puts new captures in front of the loaded rows", () => {
    const merged = mergeHistoryPrefix(rows("r3", "r2", "r1"), rows("r5", "r4", "r3"), false);

    assert.deepEqual(merged, rows("r5", "r4", "r3", "r2", "r1"));
  });

  test("lists a loaded row once when it moved within the prefix", () => {
    // r2 was updated and now sorts above r3, so the prefix reaches past where it was loaded.
    const merged = mergeHistoryPrefix(rows("r3", "r2", "r1"), rows("r4", "r2", "r3"), false);

    assert.deepEqual(merged, rows("r4", "r2", "r3", "r1"));
  });

  test("returns null when the prefix does not reach the loaded rows", () => {
    assert.equal(mergeHistoryPrefix(rows("r3", "r2", "r1"), rows("r6", "r5"), false), null);
  });

  test("returns the prefix when no rows are loaded", () => {
    assert.deepEqual(mergeHistoryPrefix([], rows("r2", "r1"), false), rows("r2", "r1"));
  });

  test("replaces the loaded rows with a complete prefix", () => {
    const merged = mergeHistoryPrefix(rows("r3", "r2", "r1"), rows("r4", "r3"), true);

    assert.deepEqual(merged, rows("r4", "r3"));
  });
});

describe("historyReloadChunks", () => {
  test("covers the loaded rows in chunks no larger than the chunk size", () => {
    assert.deepEqual(historyReloadChunks(2_400, 1_000), [
      { offset: 0, limit: 1_000 },
      { offset: 1_000, limit: 1_000 },
      { offset: 2_000, limit: 400 },
    ]);
  });

  test("reads at least one History page", () => {
    assert.deepEqual(historyReloadChunks(0), [{ offset: 0, limit: HISTORY_PAGE_SIZE }]);
  });
});

describe("keepLoadedHistorySelection", () => {
  test("drops selected rows that are no longer loaded", () => {
    assert.deepEqual(keepLoadedHistorySelection(rows("r1", "r2"), ["r2", "r3"]), ["r2"]);
  });
});

describe("historyScrollAnchor", () => {
  test("anchors to the row at the top of the viewport and the distance into it", () => {
    const anchor = historyScrollAnchor(rows("r1", "r2", "r3"), rowHeight + 10, rowHeight);

    assert.deepEqual(anchor, { id: "r2", offset: 10 });
  });

  test("has no anchor at the top of the list, so new rows scroll into view", () => {
    assert.equal(historyScrollAnchor(rows("r1", "r2", "r3"), 0, rowHeight), null);
  });
});

describe("historyAnchorScrollTop", () => {
  test("keeps the anchored row in place when rows are added above it", () => {
    const scrollTop = historyAnchorScrollTop(rows("r5", "r4", "r1", "r2", "r3"), { id: "r2", offset: 10 }, rowHeight);

    assert.equal(scrollTop, 3 * rowHeight + 10);
  });

  test("returns null when the anchored row is gone", () => {
    assert.equal(historyAnchorScrollTop(rows("r1", "r3"), { id: "r2", offset: 10 }, rowHeight), null);
  });

  test("keeps the position within the anchored row", () => {
    const anchored = rows("r1", "r2");

    assert.equal(historyAnchorScrollTop(anchored, { id: "r2", offset: rowHeight * 2 }, rowHeight), 2 * rowHeight - 1);
    assert.equal(historyAnchorScrollTop(anchored, { id: "r2", offset: -5 }, rowHeight), rowHeight);
  });
});
