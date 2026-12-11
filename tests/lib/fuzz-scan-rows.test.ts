import assert from "node:assert/strict";
import { describe, mock, test } from "node:test";

import { createFuzzScanRows, scanResultCount, scheduleFuzzStartup, type FuzzStartupStore } from "$lib/fuzz-scan-rows";
import type { IntruderResult, IntruderScan } from "$lib/types";

const IDLE_MS = 5 * 60_000;
const STORED_ROW_COUNT = 25;

function row(scanId: string, sequence: number): IntruderResult {
  return {
    id: `${scanId}-${sequence}`,
    sequence,
    position: 0,
    payloadIndex: sequence,
    payload: `user${sequence}`,
    payloads: [`user${sequence}`],
    modifiedRanges: [],
    status: 200,
    length: 512,
    durationMs: 40,
    error: "",
  };
}

function scan(id: string, fields: Partial<IntruderScan> = {}): IntruderScan {
  return {
    name: `Scan ${id}`,
    session: {
      id,
      template: [],
      tls: true,
      mode: "single",
      payloadRows: [],
      totalRequests: null,
      repeatIndefinitely: false,
      requestsPerSecond: 0,
      smartThrottle: false,
      rateLimitStatuses: [],
      effectiveRequestsPerSecond: 0,
      throttleCeilingPerSecond: 0,
      throttleBackoffMs: 0,
      throttleRecovered: true,
      theme: "dark",
    },
    startedAt: "2025-01-01T00:00:00.000Z",
    completedAt: null,
    running: false,
    stopped: false,
    stopRequested: false,
    currentRequestId: null,
    nextPayloadIndex: 0,
    throttle: null,
    results: [],
    resultsLoaded: false,
    resultCount: 0,
    selectedResultId: null,
    error: "",
    persistenceError: "",
    ...fields,
  };
}

function storedRows(table: Record<string, IntruderResult[]>) {
  return mock.fn(async (scanId: string): Promise<IntruderResult[] | null> => table[scanId] ?? []);
}

describe("scanResultCount", () => {
  test("counts the rows in memory once a scan's rows are loaded", () => {
    const loaded = scan("scan-a", { results: [row("scan-a", 1)], resultsLoaded: true, resultCount: 40 });

    assert.equal(scanResultCount(loaded), 1);
  });

  test("uses the stored count while a scan's rows are not loaded", () => {
    const unloaded = scan("scan-a", { results: [row("scan-a", 41)], resultCount: 40 });

    assert.equal(scanResultCount(unloaded), 40);
  });
});

describe("createFuzzScanRows", () => {
  test("loads a scan's stored rows when it is shown", async () => {
    const shown = scan("scan-a");
    const rows = createFuzzScanRows(storedRows({ "scan-a": [row("scan-a", 1), row("scan-a", 2)] }), { autoSweep: false });

    await rows.ensure(shown);

    assert.deepEqual(shown.results.map((result) => result.id), ["scan-a-1", "scan-a-2"]);
    assert.equal(shown.resultsLoaded, true);
  });

  test("reads storage once when a scan is shown again", async () => {
    const shown = scan("scan-a");
    const source = storedRows({ "scan-a": [row("scan-a", 1)] });
    const rows = createFuzzScanRows(source, { autoSweep: false });

    await Promise.all([rows.ensure(shown), rows.ensure(shown)]);
    await rows.ensure(shown);

    assert.equal(source.mock.callCount(), 1);
  });

  test("keeps rows a running scan added that are not stored yet", async () => {
    const running = scan("scan-a", { running: true, results: [row("scan-a", 3)] });
    const rows = createFuzzScanRows(storedRows({ "scan-a": [row("scan-a", 1), row("scan-a", 2)] }), { autoSweep: false });

    await rows.ensure(running);

    assert.deepEqual(running.results.map((result) => result.sequence), [1, 2, 3]);
  });

  test("keeps the selected row when it is among the loaded rows", async () => {
    const shown = scan("scan-a", { selectedResultId: "scan-a-2" });
    const rows = createFuzzScanRows(storedRows({ "scan-a": [row("scan-a", 1), row("scan-a", 2)] }), { autoSweep: false });

    await rows.ensure(shown);

    assert.equal(shown.selectedResultId, "scan-a-2");
  });

  test("selects the first row when the selected row no longer exists", async () => {
    const shown = scan("scan-a", { selectedResultId: "scan-a-9" });
    const rows = createFuzzScanRows(storedRows({ "scan-a": [row("scan-a", 1), row("scan-a", 2)] }), { autoSweep: false });

    await rows.ensure(shown);

    assert.equal(shown.selectedResultId, "scan-a-1");
  });

  test("unloads the rows of the least recently shown scan beyond the limit", async () => {
    const [first, second, third] = ["scan-a", "scan-b", "scan-c"].map((id) => scan(id));
    const rows = createFuzzScanRows(
      storedRows({ "scan-a": [row("scan-a", 1)], "scan-b": [row("scan-b", 1)], "scan-c": [row("scan-c", 1)] }),
      { maxScans: 2, autoSweep: false },
    );

    for (const shown of [first, second, third]) await rows.ensure(shown);

    assert.deepEqual(rows.loadedScanIds(), ["scan-b", "scan-c"]);
    assert.deepEqual({ loaded: first.resultsLoaded, results: first.results.length, count: first.resultCount }, {
      loaded: false,
      results: 0,
      count: 1,
    });
  });

  test("keeps the rows of a running scan when it leaves the cache", async () => {
    const running = scan("scan-a", { running: true });
    const rows = createFuzzScanRows(
      storedRows({ "scan-a": [row("scan-a", 1)], "scan-b": [row("scan-b", 1)] }),
      { maxScans: 1, autoSweep: false },
    );

    await rows.ensure(running);
    await rows.ensure(scan("scan-b"));

    assert.equal(running.results.length, 1);
  });

  test("keeps a pinned scan's rows loaded", async () => {
    const pinned = scan("scan-a");
    const rows = createFuzzScanRows(
      storedRows({ "scan-a": [row("scan-a", 1)], "scan-b": [row("scan-b", 1)] }),
      { maxScans: 1, autoSweep: false },
    );
    await rows.ensure(pinned);
    rows.pin("scan-a");

    await rows.ensure(scan("scan-b"));

    assert.equal(pinned.resultsLoaded, true);
  });

  test("unloads a scan's rows after it has been idle for the idle period", async () => {
    let now = 0;
    const shown = scan("scan-a");
    const rows = createFuzzScanRows(storedRows({ "scan-a": [row("scan-a", 1)] }), {
      idleMs: IDLE_MS,
      now: () => now,
      autoSweep: false,
    });
    await rows.ensure(shown);

    now = IDLE_MS;
    rows.sweep();

    assert.equal(shown.resultsLoaded, false);
  });

  test("leaves a scan unloaded when its rows were read for a project that is no longer open", async () => {
    const shown = scan("scan-a");
    const rows = createFuzzScanRows(async () => null, { autoSweep: false });

    await rows.ensure(shown);

    assert.equal(shown.resultsLoaded, false);
    assert.equal(rows.isLoaded("scan-a"), false);
  });

  test("reads rows for a tool without loading them into the scan", async () => {
    const unloaded = scan("scan-a", { results: [row("scan-a", 2)] });
    const rows = createFuzzScanRows(storedRows({ "scan-a": [row("scan-a", 1)] }), { autoSweep: false });

    const results = await rows.read(unloaded);

    assert.deepEqual(results.map((result) => result.sequence), [1, 2]);
    assert.equal(unloaded.resultsLoaded, false);
  });
});

describe("scheduleFuzzStartup", () => {
  function startup(fields: { scans?: IntruderScan[]; prune?: boolean; isCurrent?: () => boolean; visibleLoad?: Promise<unknown> } = {}) {
    const tasks: { label: string; task: () => unknown; priority?: "normal" | "low" }[] = [];
    const store = {
      retainScans: mock.fn(async (_scanIds: () => readonly string[]): Promise<unknown> => undefined),
      unwritten: mock.fn((_scanId: string): readonly unknown[] => []),
      flush: mock.fn(async (): Promise<boolean> => true),
      counts: mock.fn(async (scanIds: readonly string[]): Promise<Record<string, number> | null> =>
        Object.fromEntries(scanIds.map((scanId) => [scanId, STORED_ROW_COUNT]))),
    } satisfies FuzzStartupStore;
    const onImported = mock.fn();
    const options = {
      scans: fields.scans ?? [],
      keepScanIds: () => ["scan-a"],
      prune: fields.prune ?? false,
      visibleLoad: fields.visibleLoad,
      store,
      runInBackground: (label: string, task: () => unknown, priority?: "normal" | "low") => {
        tasks.push({ label, task, priority });
      },
      isCurrent: fields.isCurrent ?? (() => true),
      onImported,
    };
    return { options, store, tasks, onImported };
  }

  test("schedules nothing until the shown scan has loaded", async () => {
    let finishVisibleLoad!: () => void;
    const visibleLoad = new Promise<void>((resolve) => {
      finishVisibleLoad = resolve;
    });
    const { options, tasks } = startup({ prune: true, visibleLoad });

    const scheduling = scheduleFuzzStartup(options);
    await Promise.resolve();
    const scheduledEarly = tasks.length;
    finishVisibleLoad();
    await scheduling;

    assert.equal(scheduledEarly, 0);
    assert.equal(tasks.length, 1);
  });

  test("schedules nothing when the project changed while the shown scan loaded", async () => {
    const { options, tasks } = startup({ prune: true, scans: [scan("scan-a")], isCurrent: () => false });

    await scheduleFuzzStartup(options);

    assert.equal(tasks.length, 0);
  });

  for (const prune of [true, false]) {
    test(prune ? "prunes closed scans when asked to" : "keeps closed scans when not asked to prune", async () => {
      const { options, store, tasks } = startup({ prune });

      await scheduleFuzzStartup(options);
      for (const { task } of tasks) await task();

      assert.equal(store.retainScans.mock.callCount(), prune ? 1 : 0);
    });
  }

  test("reports the import once results saved in the workspace are stored", async () => {
    const { options, store, tasks, onImported } = startup({ scans: [scan("scan-a", { resultsLoaded: true })] });
    store.unwritten.mock.mockImplementation(() => [{}]);

    await scheduleFuzzStartup(options);
    for (const { task } of tasks) await task();

    assert.equal(onImported.mock.callCount(), 1);
  });

  test("does not report the import when the results could not be stored", async () => {
    const { options, store, tasks, onImported } = startup({ scans: [scan("scan-a", { resultsLoaded: true })] });
    store.unwritten.mock.mockImplementation(() => [{}]);
    store.flush.mock.mockImplementation(async () => false);

    await scheduleFuzzStartup(options);
    for (const { task } of tasks) await task();

    assert.equal(onImported.mock.callCount(), 0);
  });

  test("counts only the scans whose rows are not loaded, at low priority", async () => {
    const { options, store, tasks } = startup({ scans: [scan("scan-a"), scan("scan-b", { resultsLoaded: true })] });

    await scheduleFuzzStartup(options);
    for (const { task } of tasks) await task();

    assert.deepEqual(tasks.map((task) => task.priority), ["low"]);
    assert.deepEqual(store.counts.mock.calls.map((call) => call.arguments[0]), [["scan-a"]]);
  });

  test("updates the result count of unloaded scans from storage", async () => {
    const unloaded = scan("scan-a", { resultCount: 3 });
    const { options, tasks } = startup({ scans: [unloaded] });

    await scheduleFuzzStartup(options);
    for (const { task } of tasks) await task();

    assert.equal(unloaded.resultCount, STORED_ROW_COUNT);
  });
});
