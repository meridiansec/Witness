import assert from "node:assert/strict";
import { describe, test } from "node:test";

import type { HexViewport } from "$lib/hex-view";
import {
  formatHexRange,
  hexByte,
  hexOffset,
  hexRow,
  hexRowCount,
  hexRows,
  hexScrollTopForTopRow,
  hexScrollTopToReveal,
  hexSelectionRange,
  hexTopRow,
  hexWindow,
  moveHexCursor,
} from "$lib/hex-view";

const ROW_HEIGHT = 20;
const VISIBLE_ROWS = 20;

function viewport(rowCount: number, scrollTop = 0, maxHeight?: number): HexViewport {
  return { scrollTop, viewportHeight: VISIBLE_ROWS * ROW_HEIGHT, rowHeight: ROW_HEIGHT, rowCount, maxHeight };
}

describe("hexByte", () => {
  test("formats a byte as two lowercase hex digits", () => {
    assert.deepEqual([0x00, 0x0a, 0x7f, 0xff].map(hexByte), ["00", "0a", "7f", "ff"]);
  });
});

describe("hexOffset", () => {
  test("pads the offset to eight hex digits", () => {
    assert.equal(hexOffset(0x1f0), "000001f0");
  });
});

describe("hexRowCount", () => {
  const cases = [
    { length: 0, rows: 0 },
    { length: 1, rows: 1 },
    { length: 16, rows: 1 },
    { length: 17, rows: 2 },
    { length: -1, rows: 0 },
  ];

  for (const { length, rows } of cases) {
    test(`needs ${rows} rows for ${length} bytes`, () => {
      assert.equal(hexRowCount(length), rows);
    });
  }
});

describe("hexRow", () => {
  test("shows printable ASCII as text and every other byte as a dot", () => {
    const bytes = new TextEncoder().encode("GET /\r\n\x00\x7f~");

    assert.equal(hexRow(bytes, 0).ascii, "GET /....~");
  });

  test("lists the hex of the sixteen bytes that start at the row offset", () => {
    const bytes = Uint8Array.from({ length: 32 }, (_, index) => index);

    const row = hexRow(bytes, 1);

    assert.equal(row.offset, 16);
    assert.deepEqual(row.hex, ["10", "11", "12", "13", "14", "15", "16", "17", "18", "19", "1a", "1b", "1c", "1d", "1e", "1f"]);
  });

  test("returns a short final row when the length is not a multiple of sixteen", () => {
    const bytes = new Uint8Array(20);

    assert.equal(hexRow(bytes, 1).hex.length, 4);
  });
});

describe("hexRows", () => {
  test("clamps the requested range to the rows that exist", () => {
    const bytes = new Uint8Array(40);

    const rows = hexRows(bytes, -2, 10);

    assert.deepEqual(rows.map((row) => row.index), [0, 1, 2]);
  });
});

describe("hexWindow", () => {
  test("renders the visible rows plus overscan on each side", () => {
    const window = hexWindow({ ...viewport(1000, 100 * ROW_HEIGHT), overscan: 5 });

    assert.equal(window.start, 95);
    assert.equal(window.end, 125);
    assert.equal(window.offsetY, 95 * ROW_HEIGHT);
  });

  test("starts at the first row when scrolled to the top", () => {
    const window = hexWindow({ ...viewport(1000, 0), overscan: 5 });

    assert.equal(window.start, 0);
    assert.equal(window.end, VISIBLE_ROWS + 5);
  });

  test("stops at the last row when scrolled past the end", () => {
    const window = hexWindow({ ...viewport(1000, 2000 * ROW_HEIGHT), overscan: 5 });

    assert.equal(window.end, 1000);
  });

  test("uses the full content height when it fits within the maximum", () => {
    const window = hexWindow(viewport(1000));

    assert.equal(window.scaled, false);
    assert.equal(window.spacerHeight, 1000 * ROW_HEIGHT);
  });

  test("caps the scroll height of very large bodies and still reaches the last row", () => {
    const maxHeight = 10_000;
    const rowCount = 5000;
    const bottom = maxHeight - VISIBLE_ROWS * ROW_HEIGHT;

    const window = hexWindow(viewport(rowCount, bottom, maxHeight));

    assert.equal(window.scaled, true);
    assert.equal(window.spacerHeight, maxHeight);
    assert.equal(window.end, rowCount);
  });
});

describe("hexTopRow", () => {
  test("is the scroll position divided by the row height", () => {
    assert.equal(hexTopRow(viewport(1000, 250 * ROW_HEIGHT)), 250);
  });

  test("never passes the row that shows the last page", () => {
    assert.equal(hexTopRow(viewport(1000, 5000 * ROW_HEIGHT)), 1000 - VISIBLE_ROWS);
  });
});

describe("hexScrollTopForTopRow", () => {
  const cases = [
    { name: "unscaled content", rowCount: 1000, maxHeight: undefined },
    { name: "scaled content", rowCount: 50_000, maxHeight: 100_000 },
  ];

  for (const { name, rowCount, maxHeight } of cases) {
    test(`is the inverse of hexTopRow for ${name}`, () => {
      const topRow = 400;

      const scrollTop = hexScrollTopForTopRow(topRow, viewport(rowCount, 0, maxHeight));

      assert.equal(Math.round(hexTopRow(viewport(rowCount, scrollTop, maxHeight))), topRow);
    });
  }

  test("clamps rows before the first one to the top", () => {
    assert.equal(hexScrollTopForTopRow(-10, viewport(1000)), 0);
  });
});

describe("hexScrollTopToReveal", () => {
  const scrolledTo = viewport(1000, 100 * ROW_HEIGHT);

  test("returns null for a row that is already visible", () => {
    assert.equal(hexScrollTopToReveal(110, scrolledTo), null);
  });

  test("scrolls up so a row above the viewport becomes the top row", () => {
    assert.equal(hexScrollTopToReveal(90, scrolledTo), 90 * ROW_HEIGHT);
  });

  test("scrolls down so a row below the viewport becomes the bottom row", () => {
    const row = 150;

    assert.equal(hexScrollTopToReveal(row, scrolledTo), (row + 1 - VISIBLE_ROWS) * ROW_HEIGHT);
  });
});

describe("hexSelectionRange", () => {
  test("orders the anchor and focus into an inclusive range", () => {
    assert.deepEqual(hexSelectionRange(12, 4, 64), { start: 4, end: 12 });
  });

  test("clamps the range to the bytes that exist", () => {
    assert.deepEqual(hexSelectionRange(-3, 100, 64), { start: 0, end: 63 });
  });

  const empty = [
    { name: "there is no anchor", anchor: null, focus: 4, length: 64 },
    { name: "there is no focus", anchor: 4, focus: null, length: 64 },
    { name: "the body is empty", anchor: 0, focus: 0, length: 0 },
  ];

  for (const { name, anchor, focus, length } of empty) {
    test(`returns null when ${name}`, () => {
      assert.equal(hexSelectionRange(anchor, focus, length), null);
    });
  }
});

describe("formatHexRange", () => {
  test("joins the selected bytes with single spaces", () => {
    const bytes = new TextEncoder().encode("HTTP/1.1");

    assert.equal(formatHexRange(bytes, { start: 0, end: 3 }), "48 54 54 50");
  });

  test("formats a selection larger than 64 KiB without gaps or doubled spaces", () => {
    const bytes = Uint8Array.from({ length: 70_000 }, (_, index) => index % 256);
    const expected = Array.from(bytes, (value) => value.toString(16).padStart(2, "0")).join(" ");

    assert.equal(formatHexRange(bytes, { start: 0, end: bytes.length - 1 }), expected);
  });
});

describe("moveHexCursor", () => {
  const length = 100;
  const pageRows = 4;

  const cases = [
    { key: "ArrowLeft", cursor: 20, expected: 19 },
    { key: "ArrowRight", cursor: 20, expected: 21 },
    { key: "ArrowUp", cursor: 20, expected: 4 },
    { key: "ArrowDown", cursor: 20, expected: 36 },
    { key: "PageUp", cursor: 90, expected: 26 },
    { key: "PageDown", cursor: 20, expected: 84 },
    { key: "Home", cursor: 20, expected: 16 },
    { key: "End", cursor: 20, expected: 31 },
  ];

  for (const { key, cursor, expected } of cases) {
    test(`${key} moves from byte ${cursor} to byte ${expected}`, () => {
      assert.equal(moveHexCursor(cursor, key, length, pageRows), expected);
    });
  }

  test("Home and End jump to the first and last byte when moving to the edge", () => {
    assert.equal(moveHexCursor(50, "Home", length, pageRows, true), 0);
    assert.equal(moveHexCursor(50, "End", length, pageRows, true), length - 1);
  });

  test("stays in the same column when moving up from the first row", () => {
    assert.equal(moveHexCursor(5, "ArrowUp", length, pageRows), 5);
  });

  test("moves to the last byte when the column below is past the end", () => {
    assert.equal(moveHexCursor(90, "ArrowDown", length, pageRows), length - 1);
  });

  test("does not move past the first or last byte", () => {
    assert.equal(moveHexCursor(0, "ArrowLeft", length, pageRows), 0);
    assert.equal(moveHexCursor(length - 1, "ArrowRight", length, pageRows), length - 1);
  });

  test("returns null for keys that do not move the cursor", () => {
    assert.equal(moveHexCursor(20, "Enter", length, pageRows), null);
  });

  test("returns null when the body is empty", () => {
    assert.equal(moveHexCursor(0, "ArrowRight", 0, pageRows), null);
  });
});
