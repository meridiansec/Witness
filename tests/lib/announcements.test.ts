import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  ANNOUNCEMENTS_URL,
  loadAnnouncements,
  parseAnnouncementDate,
  parseAnnouncements,
  peekAnnouncements,
  reconcileReadIds,
  resetAnnouncementCache,
  soleUnreadId,
  unreadIds,
} from "$lib/announcements";

const SAMPLE = `+++
title: System Maintenance Scheduled
date: 12 December 2026
type: Maintenance
priority: High
+++

We will be performing scheduled maintenance on the platform.

## What changes

- Sync pauses for an hour
- **Nothing** to do on your side

---

That rule above is body text, not a separator.

+++
title: New Feature: Security Reports
date: 2026-12-10
type: Feature
+++

You can now export security reports in PDF format.

+++
title: Welcome to Meridian
date: 8 December 2026
type: General
id: welcome
+++

Welcome to the latest version of Meridian Security Labs.
`;

describe("parseAnnouncements", () => {
  test("reads header fields and keeps the markdown body intact", () => {
    const items = parseAnnouncements(SAMPLE);

    assert.equal(items.length, 3);
    assert.equal(items[0]?.title, "System Maintenance Scheduled");
    assert.equal(items[0]?.type, "Maintenance");
    assert.equal(items[0]?.priority, "High");
    assert.equal(items[0]?.dateLabel, "12 December 2026");
    assert.equal(items[0]?.date?.getFullYear(), 2026);
    assert.equal(items[0]?.date?.getMonth(), 11);
    assert.equal(items[0]?.date?.getDate(), 12);
    assert.match(items[0]?.body ?? "", /^We will be performing/);
    assert.match(items[0]?.body ?? "", /## What changes/);
    assert.match(items[0]?.body ?? "", /\n---\n\nThat rule above is body text/);
    assert.equal(items[1]?.title, "New Feature: Security Reports");
    assert.equal(items[1]?.date?.getDate(), 10);
    assert.equal(items[1]?.priority, "");
    assert.equal(items[2]?.title, "Welcome to Meridian");
  });

  test("uses the id field when given and derives one otherwise", () => {
    const items = parseAnnouncements(SAMPLE);
    assert.equal(items[0]?.id, "12-december-2026-system-maintenance-scheduled");
    assert.equal(items[2]?.id, "welcome");
  });

  test("keeps +++ inside a code fence as body text", () => {
    const items = parseAnnouncements("+++\ntitle: Code\n+++\n\n```\n+++\n```\n\nAfter\n");
    assert.equal(items.length, 1);
    assert.equal(items[0]?.body, "```\n+++\n```\n\nAfter");
  });

  test("skips entries without a title and makes ids unique", () => {
    const items = parseAnnouncements(
      "+++\ntype: Feature\n+++\nNo title\n+++\ntitle: Same\n+++\n+++\ntitle: Same\n+++\n",
    );
    assert.deepEqual(
      items.map((item) => item.id),
      ["same", "same-2"],
    );
    assert.equal(items[0]?.body, "");
  });
});

describe("parseAnnouncementDate", () => {
  test("rejects impossible calendar days", () => {
    assert.equal(parseAnnouncementDate("32 December 2026"), null);
    assert.equal(parseAnnouncementDate("not a date"), null);
    assert.equal(parseAnnouncementDate("2026-02-30"), null);
  });
});

describe("read state", () => {
  const now = new Date(2026, 11, 10, 13, 50, 0);
  const items = parseAnnouncements(SAMPLE);
  const [maintenance, feature, welcome] = items.map((item) => item.id);

  test("on first run marks undated and older-than-48-hour posts as read", () => {
    assert.deepEqual(reconcileReadIds(items, null, now), [welcome]);
  });

  test("drops ids that left the feed and keeps the rest", () => {
    assert.deepEqual(reconcileReadIds(items, [feature, "gone"], now), [feature]);
  });

  test("keeps stored ids when the feed is empty", () => {
    assert.deepEqual(reconcileReadIds([], [feature], now), [feature]);
  });

  test("lists posts that have not been opened", () => {
    assert.deepEqual(unreadIds(items, [welcome]), [maintenance, feature]);
    assert.deepEqual(unreadIds(items, [maintenance, feature, welcome]), []);
  });

  test("shows nothing as unread before read state exists", () => {
    assert.deepEqual(unreadIds(items, null), []);
  });

  test("picks the sole unread post only when exactly one is unread", () => {
    assert.equal(soleUnreadId(items, [maintenance, welcome]), feature);
    assert.equal(soleUnreadId(items, [welcome]), null);
    assert.equal(soleUnreadId(items, [maintenance, feature, welcome]), null);
    assert.equal(soleUnreadId(items, null), null);
    assert.equal(soleUnreadId([], []), null);
  });
});

describe("loadAnnouncements", () => {
  test("fetches the published URL and caches the parsed document", async () => {
    resetAnnouncementCache();
    let calls = 0;
    const fetchImpl: typeof fetch = async (input) => {
      calls += 1;
      assert.equal(String(input), ANNOUNCEMENTS_URL);
      return new Response(SAMPLE, { status: 200 });
    };

    const first = await loadAnnouncements({ fetchImpl, force: true });
    const second = await loadAnnouncements({ fetchImpl });

    assert.equal(first.length, 3);
    assert.equal(second.length, 3);
    assert.equal(calls, 1);
    resetAnnouncementCache();
  });

  test("shares one in-flight request between concurrent callers", async () => {
    resetAnnouncementCache();
    let calls = 0;
    const fetchImpl: typeof fetch = async () => {
      calls += 1;
      await new Promise((resolve) => setTimeout(resolve, 5));
      return new Response(SAMPLE, { status: 200 });
    };

    const [first, second] = await Promise.all([
      loadAnnouncements({ fetchImpl }),
      loadAnnouncements({ fetchImpl }),
    ]);

    assert.equal(calls, 1);
    assert.equal(first, second);
    resetAnnouncementCache();
  });

  test("peek returns nothing before a load and the parsed items after", async () => {
    resetAnnouncementCache();
    assert.equal(peekAnnouncements(), null);
    const fetchImpl: typeof fetch = async () => new Response(SAMPLE, { status: 200 });
    await loadAnnouncements({ fetchImpl, force: true });
    assert.equal(peekAnnouncements()?.length, 3);
    resetAnnouncementCache();
  });

  test("throws when the document cannot be retrieved", async () => {
    resetAnnouncementCache();
    const fetchImpl: typeof fetch = async () => new Response("nope", { status: 404 });
    await assert.rejects(
      () => loadAnnouncements({ fetchImpl, force: true }),
      /could not be loaded \(404\)/,
    );
    resetAnnouncementCache();
  });
});
