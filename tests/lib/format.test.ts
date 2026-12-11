import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { formatByteSize, formatClock, formatDate, formatDurationMs, formatRelativeTime, formatSentAt, formatTime } from "$lib/format";

const HOUR = 3_600_000;
const DAY = 24 * HOUR;

// Local-time constructors keep these values independent of the machine's time zone.
const now = new Date(2026, 5, 15, 12, 0, 0).getTime();
const afternoon = new Date(2026, 5, 15, 14, 5, 9);

describe("formatRelativeTime", () => {
  const cases = [
    { name: "a moment ago", value: now - 1000, expected: "Today" },
    { name: "23 hours ago", value: now - 23 * HOUR, expected: "Today" },
    { name: "exactly one day ago", value: now - DAY, expected: "Yesterday" },
    { name: "two days ago", value: now - 2 * DAY, expected: "2 days ago" },
    { name: "six days ago", value: now - 6 * DAY - HOUR, expected: "6 days ago" },
    { name: "a time in the future", value: now + HOUR, expected: "Today" },
  ];

  for (const { name, value, expected } of cases) {
    test(`describes ${name} as ${expected}`, () => {
      assert.equal(formatRelativeTime(value, now), expected);
    });
  }

  test("shows the calendar date from seven days ago onwards", () => {
    const lastWeek = now - 7 * DAY;

    assert.equal(formatRelativeTime(lastWeek, now), formatDate(lastWeek));
  });

  test("accepts an ISO string or a Date", () => {
    const yesterday = new Date(now - DAY);

    assert.equal(formatRelativeTime(yesterday.toISOString(), now), "Yesterday");
    assert.equal(formatRelativeTime(yesterday, now), "Yesterday");
  });

  test("returns an empty string for an unparseable timestamp", () => {
    assert.equal(formatRelativeTime("not a date", now), "");
  });
});

describe("formatClock", () => {
  test("uses a 24-hour clock when requested", () => {
    assert.match(formatClock(afternoon, true), /14/);
  });

  test("uses a 12-hour clock by default", () => {
    const text = formatClock(afternoon);

    assert.match(text, /02/);
    assert.doesNotMatch(text, /14/);
  });
});

describe("formatDate", () => {
  test("returns an empty string for an unparseable date", () => {
    assert.equal(formatDate("not a date"), "");
  });
});

describe("formatTime", () => {
  test("formats a timestamp as a 12-hour time with seconds", () => {
    assert.equal(formatTime(afternoon.getTime()), "2:05:09 PM");
  });

  test("accepts an ISO string", () => {
    assert.equal(formatTime(afternoon.toISOString()), "2:05:09 PM");
  });

  test("returns an empty string for an unparseable timestamp", () => {
    assert.equal(formatTime("not a date"), "");
  });
});

describe("formatByteSize", () => {
  test("uses B, KB and MB", () => {
    assert.equal(formatByteSize(940), "940B");
    assert.equal(formatByteSize(1500), "1.5KB");
    assert.equal(formatByteSize(12_000), "12KB");
    assert.equal(formatByteSize(2_000_000), "2MB");
  });
});

describe("formatDurationMs", () => {
  test("uses milliseconds under a second", () => {
    assert.equal(formatDurationMs(20), "20ms");
    assert.equal(formatDurationMs(1500), "1.50s");
  });
});

describe("formatSentAt", () => {
  test("omits the date when the send was today", () => {
    const sent = new Date(now).toISOString();
    assert.match(formatSentAt(sent, now), /\d/);
    assert.doesNotMatch(formatSentAt(sent, now), /\//);
  });
});
