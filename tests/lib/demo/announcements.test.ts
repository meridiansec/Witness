import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { parseAnnouncementDate } from "$lib/announcements";
import { buildDemoAnnouncements } from "$lib/demo/announcements";

describe("tour sample announcement", () => {
  test("is dated the day the tour runs", () => {
    const now = new Date(2026, 11, 10, 9, 30);
    const [post] = buildDemoAnnouncements(now);
    assert.equal(post.dateLabel, "10 December 2026");
    assert.deepEqual(post.date, parseAnnouncementDate(post.dateLabel));
  });

  test("has a title, type and Markdown body", () => {
    const items = buildDemoAnnouncements(new Date());
    assert.equal(items.length, 1);
    assert.ok(items[0].title);
    assert.equal(items[0].type, "Tip");
    assert.match(items[0].body, /^## How it works$/m);
  });
});
