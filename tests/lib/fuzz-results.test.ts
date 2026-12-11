import assert from "node:assert/strict";
import { afterEach, beforeEach, describe, mock, test } from "node:test";

import {
  createFuzzResultStore,
  FUZZ_RESULT_WRITE_DELAY_MS,
  fuzzResultRow,
  mergeResultRows,
  restoreResultSnapshot,
  resultSnapshot,
  type FuzzResultBackend,
  type FuzzResultEntry,
} from "$lib/fuzz-results";
import type { IntruderResult, IntruderResultBodies } from "$lib/types";

const SCAN = "scan-login";
const OTHER_SCAN = "scan-search";

function row(sequence: number, overrides: Partial<IntruderResult> = {}): IntruderResult {
  return {
    id: `${SCAN}-${sequence}`,
    sequence,
    position: 0,
    payloadIndex: sequence,
    payload: `user${sequence}`,
    payloads: [`user${sequence}`],
    modifiedRanges: [{ from: 16, to: 21 }],
    status: 200,
    length: 512,
    durationMs: 40,
    error: "",
    ...overrides,
  };
}

function bodies(sequence: number): IntruderResultBodies {
  return {
    request: new TextEncoder().encode(`GET /?user=user${sequence} HTTP/1.1\r\n\r\n`),
    response: new TextEncoder().encode("HTTP/1.1 200 OK\r\n\r\n"),
  };
}

function deferred() {
  let resolve!: () => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<void>((done, fail) => {
    resolve = done;
    reject = fail;
  });
  return { promise, resolve, reject };
}

function fakeBackend() {
  const stored = new Map<string, Map<string, FuzzResultEntry>>();
  const scanEntries = (scanId: string) => {
    let entries = stored.get(scanId);
    if (!entries) {
      entries = new Map();
      stored.set(scanId, entries);
    }
    return entries;
  };

  const save = (scanId: string, entries: FuzzResultEntry[]) => {
    for (const entry of entries) scanEntries(scanId).set(entry.row.id, entry);
  };

  const backend = {
    append: mock.fn(async (scanId: string, entries: FuzzResultEntry[]): Promise<unknown> => save(scanId, entries)),
    rows: mock.fn(async (scanId: string) => [...scanEntries(scanId).values()].map((entry) => entry.row)),
    counts: mock.fn(async (scanIds: string[]) => Object.fromEntries(scanIds.map((scanId) => [scanId, scanEntries(scanId).size]))),
    bodies: mock.fn(async (scanId: string, ids: string[]) =>
      ids.flatMap((id) => {
        const entry = scanEntries(scanId).get(id);
        return entry ? [{ id, request: entry.request, response: entry.response }] : [];
      }),
    ),
    deleteResults: mock.fn(async (scanId: string, ids: string[]): Promise<unknown> => {
      for (const id of ids) scanEntries(scanId).delete(id);
      return undefined;
    }),
    deleteScans: mock.fn(async (scanIds: string[]): Promise<unknown> => {
      for (const scanId of scanIds) stored.delete(scanId);
      return undefined;
    }),
    retainScans: mock.fn(async (scanIds: string[]): Promise<unknown> => {
      for (const scanId of [...stored.keys()]) if (!scanIds.includes(scanId)) stored.delete(scanId);
      return undefined;
    }),
  } satisfies FuzzResultBackend;

  return { backend, save, stored: (scanId: string) => [...scanEntries(scanId).keys()] };
}

function storedRow(sequence: number): FuzzResultEntry {
  return { row: row(sequence), ...bodies(sequence) };
}

describe("fuzzResultRow", () => {
  test("replaces missing or malformed fields with safe defaults", () => {
    const restored = fuzzResultRow({ sequence: "3", status: "200", payloads: ["admin", 7], error: null }, "scan-login-3");

    assert.deepEqual(restored, {
      id: "scan-login-3",
      sequence: 0,
      position: null,
      payloadIndex: null,
      payload: "",
      payloads: ["admin"],
      modifiedRanges: [],
      status: null,
      length: 0,
      durationMs: 0,
      error: "",
    });
  });

  test("keeps only ranges that start at or after zero and are not empty", () => {
    const restored = fuzzResultRow({ modifiedRanges: [{ from: 4, to: 9 }, { from: -1, to: 3 }, { from: 5, to: 5 }, "4-9"] });

    assert.deepEqual(restored.modifiedRanges, [{ from: 4, to: 9 }]);
  });
});

describe("restoreResultSnapshot", () => {
  test("restores the row and bodies saved by resultSnapshot", () => {
    const entry = storedRow(1);

    const restored = restoreResultSnapshot(resultSnapshot(entry), SCAN);

    assert.deepEqual(restored, { row: entry.row, bodies: { request: entry.request, response: entry.response } });
  });

  test("names a row without an id after its scan and sequence", () => {
    const restored = restoreResultSnapshot({ sequence: 4 }, SCAN);

    assert.equal(restored?.row.id, `${SCAN}-4`);
  });

  test("restores a row without bodies when the snapshot has no request", () => {
    const restored = restoreResultSnapshot({ id: "scan-login-1", sequence: 1 }, SCAN);

    assert.equal(restored?.bodies, null);
  });

  test("returns null for a snapshot whose request is not base64", () => {
    assert.equal(restoreResultSnapshot({ id: "scan-login-1", request: "not base64!" }, SCAN), null);
  });

  test("returns null for a value that is not an object", () => {
    assert.equal(restoreResultSnapshot(["scan-login-1"], SCAN), null);
  });
});

describe("mergeResultRows", () => {
  test("keeps the stored copy of a row that exists in both", () => {
    const merged = mergeResultRows([row(1, { status: 500 })], [row(1, { status: null })]);

    assert.deepEqual(merged.map((result) => result.status), [500]);
  });

  test("adds local rows missing from storage in sequence order", () => {
    const merged = mergeResultRows([row(1), row(3)], [row(4), row(2)]);

    assert.deepEqual(merged.map((result) => result.sequence), [1, 2, 3, 4]);
  });
});

describe("createFuzzResultStore", () => {
  beforeEach(() => {
    mock.timers.enable({ apis: ["setTimeout"] });
  });

  afterEach(() => {
    mock.timers.reset();
  });

  async function settle() {
    for (let turn = 0; turn < 10; turn += 1) await Promise.resolve();
  }

  describe("writing", () => {
    test("writes added results together once the write delay has passed", async () => {
      const { backend } = fakeBackend();
      const store = createFuzzResultStore(backend);
      store.add(SCAN, row(1), bodies(1));
      store.add(SCAN, row(2), bodies(2));

      mock.timers.tick(FUZZ_RESULT_WRITE_DELAY_MS - 1);
      await settle();
      const callsBeforeDelay = backend.append.mock.callCount();
      mock.timers.tick(1);
      await settle();

      assert.equal(callsBeforeDelay, 0);
      assert.deepEqual(backend.append.mock.calls.map((call) => call.arguments[1].length), [2]);
    });

    test("splits a backlog into batches of the configured size", async () => {
      const { backend } = fakeBackend();
      const store = createFuzzResultStore(backend, { batchSize: 2 });
      for (let sequence = 1; sequence <= 5; sequence += 1) store.add(SCAN, row(sequence), bodies(sequence));

      await store.flush();

      assert.deepEqual(backend.append.mock.calls.map((call) => call.arguments[1].length), [2, 2, 1]);
    });

    test("keeps results unwritten when a write fails", async () => {
      const { backend } = fakeBackend();
      backend.append.mock.mockImplementationOnce(async () => {
        throw new Error("database is locked");
      });
      const store = createFuzzResultStore(backend, { onError: () => {} });
      store.add(SCAN, row(1), bodies(1));

      const written = await store.flush();

      assert.equal(written, false);
      assert.deepEqual(store.unwritten(SCAN).map((entry) => entry.row.id), [row(1).id]);
    });

    test("writes results that failed earlier on the next flush", async () => {
      const { backend, stored } = fakeBackend();
      backend.append.mock.mockImplementationOnce(async () => {
        throw new Error("database is locked");
      });
      const store = createFuzzResultStore(backend, { onError: () => {} });
      store.add(SCAN, row(1), bodies(1));
      await store.flush();

      const written = await store.flush();

      assert.equal(written, true);
      assert.deepEqual(stored(SCAN), [row(1).id]);
    });

    test("reports a repeated write error once", async () => {
      const { backend } = fakeBackend();
      backend.append.mock.mockImplementation(async () => {
        throw new Error("disk is full");
      });
      const onError = mock.fn();
      const store = createFuzzResultStore(backend, { onError });
      store.add(SCAN, row(1), bodies(1));

      await store.flush();
      await store.flush();

      assert.equal(onError.mock.callCount(), 1);
    });

    test("keeps a result replaced during a write unwritten", async () => {
      const { backend } = fakeBackend();
      const write = deferred();
      backend.append.mock.mockImplementationOnce(async () => write.promise);
      const store = createFuzzResultStore(backend);
      store.add(SCAN, row(1, { status: null }), bodies(1));

      const flushing = store.flush();
      store.add(SCAN, row(1, { status: 200 }), bodies(1));
      write.resolve();
      await flushing;

      assert.deepEqual(store.unwritten(SCAN).map((entry) => entry.row.status), [200]);
    });
  });

  describe("reading", () => {
    test("lists stored rows together with unwritten ones", async () => {
      const { backend, save } = fakeBackend();
      save(SCAN, [storedRow(1)]);
      const store = createFuzzResultStore(backend);
      store.add(SCAN, row(2), bodies(2));

      const rows = await store.rows(SCAN);

      assert.deepEqual(rows?.map((result) => result.id), [row(1).id, row(2).id]);
    });

    test("counts stored and unwritten rows for each scan", async () => {
      const { backend, save } = fakeBackend();
      save(SCAN, [storedRow(1)]);
      const store = createFuzzResultStore(backend);
      store.add(SCAN, row(2), bodies(2));

      const counts = await store.counts([SCAN, OTHER_SCAN]);

      assert.deepEqual(counts, { [SCAN]: 2, [OTHER_SCAN]: 0 });
    });

    test("serves the bodies of an unwritten result without reading storage", async () => {
      const { backend } = fakeBackend();
      const store = createFuzzResultStore(backend);
      store.add(SCAN, row(1), bodies(1));

      const found = await store.bodies(SCAN, row(1).id);

      assert.deepEqual(found, bodies(1));
      assert.equal(backend.bodies.mock.callCount(), 0);
    });

    test("reads the bodies of a stored result once and then serves them from memory", async () => {
      const { backend, save } = fakeBackend();
      save(SCAN, [storedRow(1)]);
      const store = createFuzzResultStore(backend);

      await store.bodies(SCAN, row(1).id);
      await store.bodies(SCAN, row(1).id);

      assert.equal(backend.bodies.mock.callCount(), 1);
    });

    test("keeps only the most recently read bodies in memory", async () => {
      const { backend, save } = fakeBackend();
      save(SCAN, [storedRow(1), storedRow(2)]);
      const store = createFuzzResultStore(backend, { cacheSize: 1 });

      await store.bodies(SCAN, row(1).id);
      await store.bodies(SCAN, row(2).id);
      await store.bodies(SCAN, row(1).id);

      assert.equal(backend.bodies.mock.callCount(), 3);
    });
  });

  describe("deleting", () => {
    test("removes deleted results from unwritten and stored rows", async () => {
      const { backend, save, stored } = fakeBackend();
      save(SCAN, [storedRow(1)]);
      const store = createFuzzResultStore(backend);
      store.add(SCAN, row(2), bodies(2));

      await store.deleteResults(SCAN, [row(1).id, row(2).id]);

      assert.deepEqual(store.unwritten(SCAN), []);
      assert.deepEqual(stored(SCAN), []);
    });

    test("waits for a write in flight before deleting stored rows", async () => {
      const { backend, save, stored } = fakeBackend();
      const write = deferred();
      backend.append.mock.mockImplementationOnce(async (scanId: string, entries: FuzzResultEntry[]) => {
        await write.promise;
        save(scanId, entries);
      });
      const store = createFuzzResultStore(backend);
      store.add(SCAN, row(1), bodies(1));
      const flushing = store.flush();

      const deleting = store.deleteResults(SCAN, [row(1).id]);
      write.resolve();
      await Promise.all([flushing, deleting]);

      assert.deepEqual(stored(SCAN), []);
    });

    test("forgets cached bodies of deleted scans", async () => {
      const { backend, save } = fakeBackend();
      save(SCAN, [storedRow(1)]);
      const store = createFuzzResultStore(backend);
      await store.bodies(SCAN, row(1).id);

      await store.deleteScans([SCAN]);

      assert.equal(await store.bodies(SCAN, row(1).id), null);
    });

    test("drops unwritten results of scans that are not kept", async () => {
      const { backend } = fakeBackend();
      const store = createFuzzResultStore(backend);
      store.add(SCAN, row(1), bodies(1));
      store.add(OTHER_SCAN, row(1, { id: `${OTHER_SCAN}-1` }), bodies(1));

      await store.retainScans([SCAN]);

      assert.deepEqual(store.unwritten(OTHER_SCAN), []);
      assert.equal(store.unwritten(SCAN).length, 1);
    });

    test("reads the scans to keep only after a write in flight has landed", async () => {
      const { backend } = fakeBackend();
      const write = deferred();
      backend.append.mock.mockImplementationOnce(async () => write.promise);
      const store = createFuzzResultStore(backend);
      store.add(SCAN, row(1), bodies(1));
      const flushing = store.flush();
      let openScans = [OTHER_SCAN];

      const retaining = store.retainScans(() => openScans);
      openScans = [SCAN];
      write.resolve();
      await Promise.all([flushing, retaining]);

      assert.deepEqual(backend.retainScans.mock.calls.map((call) => call.arguments[0]), [[SCAN]]);
    });
  });

  describe("switching projects", () => {
    test("discards row lists that were being read for the previous project", async () => {
      const { backend } = fakeBackend();
      const read = deferred();
      backend.rows.mock.mockImplementationOnce(async () => {
        await read.promise;
        return [row(1)];
      });
      const store = createFuzzResultStore(backend);

      const reading = store.rows(SCAN);
      store.reset();
      read.resolve();

      assert.equal(await reading, null);
    });

    test("discards counts that were being read for the previous project", async () => {
      const { backend } = fakeBackend();
      const read = deferred();
      backend.counts.mock.mockImplementationOnce(async () => {
        await read.promise;
        return { [SCAN]: 1 };
      });
      const store = createFuzzResultStore(backend);

      const counting = store.counts([SCAN]);
      store.reset();
      read.resolve();

      assert.equal(await counting, null);
    });

    test("stops writing the previous project's results after a reset", async () => {
      const { backend } = fakeBackend();
      const write = deferred();
      backend.append.mock.mockImplementationOnce(async () => write.promise);
      const store = createFuzzResultStore(backend, { batchSize: 1 });
      store.add(SCAN, row(1), bodies(1));
      store.add(SCAN, row(2), bodies(2));
      const flushing = store.flush();

      store.reset();
      write.resolve();
      await flushing;

      assert.equal(backend.append.mock.callCount(), 1);
    });

    test("drops results that were not yet written", () => {
      const { backend } = fakeBackend();
      const store = createFuzzResultStore(backend);
      store.add(SCAN, row(1), bodies(1));

      store.reset();

      assert.deepEqual(store.unwritten(SCAN), []);
    });
  });

  describe("without a project database", () => {
    test("keeps results readable in memory", async () => {
      const store = createFuzzResultStore(null);
      store.add(SCAN, row(1), bodies(1));

      const rows = await store.rows(SCAN);

      assert.deepEqual(rows?.map((result) => result.id), [row(1).id]);
    });

    test("reports that results could not be written", async () => {
      const store = createFuzzResultStore(null);
      store.add(SCAN, row(1), bodies(1));

      assert.equal(await store.flush(), false);
    });
  });
});
