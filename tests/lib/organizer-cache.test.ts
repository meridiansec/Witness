import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  isCachedOrganizerEntryCurrent,
  organizerNeighbourIds,
  organizerWarmupEntryId,
  staleOrganizerEntryIds,
  usableOrganizerWarmup,
} from "$lib/organizer-cache";
import type { OrganizerEntryStamp, OrganizerWarmup } from "$lib/organizer-cache";

const savedAt = "2026-02-10T09:00:00.000Z";
const resavedAt = "2026-02-10T09:05:00.000Z";

function stamp(id: string, overrides: Partial<OrganizerEntryStamp> = {}): OrganizerEntryStamp {
  return { id, updatedAt: savedAt, folderId: "folder-auth", ...overrides };
}

function entries(...ids: string[]): { id: string }[] {
  return ids.map((id) => ({ id }));
}

describe("organizerNeighbourIds", () => {
  test("lists the next entry before the previous one", () => {
    assert.deepEqual(organizerNeighbourIds(entries("login", "logout", "refresh"), "logout"), ["refresh", "login"]);
  });

  test("lists one neighbour for the first and the last entry", () => {
    const list = entries("login", "logout", "refresh");

    assert.deepEqual(organizerNeighbourIds(list, "login"), ["logout"]);
    assert.deepEqual(organizerNeighbourIds(list, "refresh"), ["logout"]);
  });

  test("lists no neighbours for an entry that is alone or not listed", () => {
    assert.deepEqual(organizerNeighbourIds(entries("login"), "login"), []);
    assert.deepEqual(organizerNeighbourIds(entries("login", "logout"), "refresh"), []);
  });
});

describe("isCachedOrganizerEntryCurrent", () => {
  test("is current while the list shows the same save time and folder", () => {
    assert.equal(isCachedOrganizerEntryCurrent(stamp("login"), stamp("login"), false), true);
  });

  describe("is stale", () => {
    const cases = [
      { name: "after the entry is saved again", listed: stamp("login", { updatedAt: resavedAt }) },
      { name: "after the entry moves to another folder", listed: stamp("login", { folderId: "folder-admin" }) },
      { name: "after the entry moves out of every folder", listed: stamp("login", { folderId: null }) },
      { name: "after the entry is removed from the list", listed: undefined },
    ];

    for (const { name, listed } of cases) {
      test(name, () => {
        assert.equal(isCachedOrganizerEntryCurrent(stamp("login"), listed, false), false);
      });
    }
  });

  test("is never current while the entry has unsaved edits", () => {
    assert.equal(isCachedOrganizerEntryCurrent(stamp("login"), stamp("login"), true), false);
  });
});

describe("staleOrganizerEntryIds", () => {
  test("lists cached entries that were changed or removed since they were read", () => {
    const cached = [stamp("login"), stamp("logout"), stamp("refresh")];
    const listed = [stamp("login"), stamp("logout", { updatedAt: resavedAt })];

    assert.deepEqual(staleOrganizerEntryIds(cached, listed), ["logout", "refresh"]);
  });
});

describe("usableOrganizerWarmup", () => {
  const warmup: OrganizerWarmup = { revision: 4, bundle: { version: 1, folders: [], items: [] }, item: null };

  test("returns a warm-up read at the current revision", () => {
    assert.equal(usableOrganizerWarmup(warmup, 4), warmup);
  });

  test("discards a warm-up read at an earlier revision", () => {
    assert.equal(usableOrganizerWarmup(warmup, 5), null);
  });

  test("returns null when there is no warm-up", () => {
    assert.equal(usableOrganizerWarmup(undefined, 4), null);
  });
});

describe("organizerWarmupEntryId", () => {
  test("returns the restored selection while the list still contains it", () => {
    assert.equal(organizerWarmupEntryId("logout", entries("login", "logout")), "logout");
  });

  test("returns null when the restored selection is no longer listed", () => {
    assert.equal(organizerWarmupEntryId("refresh", entries("login", "logout")), null);
  });

  test("returns null when nothing was selected", () => {
    assert.equal(organizerWarmupEntryId(null, entries("login", "logout")), null);
  });
});
