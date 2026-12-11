import assert from "node:assert/strict";
import { afterEach, describe, mock, test } from "node:test";

import { IdleCache } from "$lib/idle-cache";

const IDLE_MS = 60_000;

function cache(options: { maxEntries?: number; onEvict?: (key: string, value: string) => void } = {}) {
  const clock = { now: 0 };
  const instance = new IdleCache<string, string>({
    maxEntries: options.maxEntries ?? 10,
    idleMs: IDLE_MS,
    onEvict: options.onEvict,
    now: () => clock.now,
    autoSweep: false,
  });
  return { cache: instance, clock };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((done, fail) => {
    resolve = done;
    reject = fail;
  });
  return { promise, resolve, reject };
}

describe("IdleCache", () => {
  describe("size limit", () => {
    test("evicts the least recently used entry beyond the limit", () => {
      const onEvict = mock.fn();
      const { cache: scans } = cache({ maxEntries: 2, onEvict });
      scans.set("scan-1", "rows 1");
      scans.set("scan-2", "rows 2");

      scans.set("scan-3", "rows 3");

      assert.deepEqual(scans.keys(), ["scan-2", "scan-3"]);
      assert.deepEqual(onEvict.mock.calls.map((call) => call.arguments), [["scan-1", "rows 1"]]);
    });

    test("counts a read with get as a use", () => {
      const { cache: scans } = cache({ maxEntries: 2 });
      scans.set("scan-1", "rows 1");
      scans.set("scan-2", "rows 2");

      scans.get("scan-1");
      scans.set("scan-3", "rows 3");

      assert.deepEqual(scans.keys(), ["scan-1", "scan-3"]);
    });

    test("does not count a read with peek as a use", () => {
      const { cache: scans } = cache({ maxEntries: 2 });
      scans.set("scan-1", "rows 1");
      scans.set("scan-2", "rows 2");

      scans.peek("scan-1");
      scans.set("scan-3", "rows 3");

      assert.deepEqual(scans.keys(), ["scan-2", "scan-3"]);
    });

    test("evicts an unpinned entry rather than a pinned one", () => {
      const { cache: scans } = cache({ maxEntries: 1 });
      scans.set("scan-1", "rows 1");
      scans.pin("scan-1");

      scans.set("scan-2", "rows 2");

      assert.deepEqual(scans.keys(), ["scan-1"]);
    });

    test("keeps an entry over the limit until each of its pins is released", () => {
      const { cache: scans } = cache({ maxEntries: 1 });
      const releaseFirst = scans.pin("scan-1");
      const releaseSecond = scans.pin("scan-1");
      scans.pin("scan-2");
      scans.set("scan-1", "rows 1");
      scans.set("scan-2", "rows 2");

      releaseFirst();
      releaseFirst();
      const keysWhilePinned = scans.keys();
      releaseSecond();

      assert.deepEqual(keysWhilePinned, ["scan-1", "scan-2"]);
      assert.deepEqual(scans.keys(), ["scan-2"]);
    });
  });

  describe("sweep", () => {
    test("drops entries unused for the idle period", () => {
      const onEvict = mock.fn();
      const { cache: scans, clock } = cache({ onEvict });
      scans.set("scan-1", "rows 1");
      clock.now = 30_000;
      scans.set("scan-2", "rows 2");

      clock.now = IDLE_MS;
      const dropped = scans.sweep();

      assert.equal(dropped, 1);
      assert.deepEqual(scans.keys(), ["scan-2"]);
      assert.equal(onEvict.mock.callCount(), 1);
    });

    test("keeps entries used within the idle period", () => {
      const { cache: scans, clock } = cache();
      scans.set("scan-1", "rows 1");

      clock.now = IDLE_MS - 1;

      assert.equal(scans.sweep(), 0);
    });

    test("keeps pinned entries however long they are idle", () => {
      const { cache: scans, clock } = cache();
      scans.set("scan-1", "rows 1");
      scans.pin("scan-1");

      clock.now = IDLE_MS * 10;

      assert.equal(scans.sweep(), 0);
    });

    test("restarts the idle period when a pin is released", () => {
      const { cache: scans, clock } = cache();
      scans.set("scan-1", "rows 1");
      const release = scans.pin("scan-1");
      clock.now = IDLE_MS * 2;

      release();
      clock.now += IDLE_MS - 1;

      assert.equal(scans.sweep(), 0);
    });
  });

  describe("delete", () => {
    test("removes an entry without reporting it as evicted", () => {
      const onEvict = mock.fn();
      const { cache: scans } = cache({ onEvict });
      scans.set("scan-1", "rows 1");

      scans.delete("scan-1");

      assert.equal(scans.has("scan-1"), false);
      assert.equal(onEvict.mock.callCount(), 0);
    });
  });

  describe("load", () => {
    test("returns a cached value without calling the loader", async () => {
      const { cache: scans } = cache();
      scans.set("scan-1", "rows 1");
      const loader = mock.fn(async () => "fresh rows");

      const value = await scans.load("scan-1", loader);

      assert.equal(value, "rows 1");
      assert.equal(loader.mock.callCount(), 0);
    });

    test("shares one loader call between concurrent loads of the same key", async () => {
      const { cache: scans } = cache();
      const loader = mock.fn(async () => "rows 1");

      const values = await Promise.all([scans.load("scan-1", loader), scans.load("scan-1", loader)]);

      assert.deepEqual(values, ["rows 1", "rows 1"]);
      assert.equal(loader.mock.callCount(), 1);
    });

    test("stores the loaded value", async () => {
      const { cache: scans } = cache();

      await scans.load("scan-1", async () => "rows 1");

      assert.equal(scans.peek("scan-1"), "rows 1");
    });

    test("does not store a value whose key was deleted while it loaded", async () => {
      const { cache: scans } = cache();
      const read = deferred<string>();

      const loading = scans.load("scan-1", () => read.promise);
      scans.delete("scan-1");
      read.resolve("rows from the previous project");
      await loading;

      assert.equal(scans.has("scan-1"), false);
    });

    test("calls the loader again after a failed load", async () => {
      const { cache: scans } = cache();
      await assert.rejects(scans.load("scan-1", async () => {
        throw new Error("database is locked");
      }));

      const value = await scans.load("scan-1", async () => "rows 1");

      assert.equal(value, "rows 1");
    });
  });

  describe("automatic sweeping", () => {
    afterEach(() => {
      mock.timers.reset();
    });

    test("drops idle entries on a timer while it holds entries", () => {
      mock.timers.enable({ apis: ["setInterval", "Date"] });
      const scans = new IdleCache<string, string>({ maxEntries: 10, idleMs: IDLE_MS });
      scans.set("scan-1", "rows 1");

      mock.timers.tick(IDLE_MS);

      assert.equal(scans.has("scan-1"), false);
      scans.dispose();
    });
  });
});
