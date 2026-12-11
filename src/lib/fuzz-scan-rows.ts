import { IdleCache } from "$lib/idle-cache";
import { mergeResultRows } from "$lib/fuzz-results";
import type { IntruderResult, IntruderScan } from "$lib/types";

export const FUZZ_SCAN_ROWS_CACHE = 3;
export const FUZZ_SCAN_ROWS_IDLE_MS = 5 * 60_000;

export type FuzzScanRowSource = (scanId: string) => Promise<IntruderResult[] | null>;

export type FuzzScanRowsOptions = {
  maxScans?: number;
  idleMs?: number;
  now?: () => number;
  autoSweep?: boolean;
};

export function scanResultCount(scan: Pick<IntruderScan, "results" | "resultsLoaded" | "resultCount">): number {
  return scan.resultsLoaded ? scan.results.length : Math.max(scan.resultCount ?? 0, scan.results.length);
}

function applyRows(scan: IntruderScan, rows: IntruderResult[]) {
  scan.results = mergeResultRows(rows, scan.results);
  if (!scan.results.some((result) => result.id === scan.selectedResultId)) {
    scan.selectedResultId = scan.results[0]?.id ?? null;
  }
  scan.resultCount = scan.results.length;
  scan.resultsLoaded = true;
}

function unloadRows(scan: IntruderScan) {
  if (scan.running) return;
  scan.resultCount = scan.results.length;
  scan.results = [];
  scan.resultsLoaded = false;
}

export function createFuzzScanRows(source: FuzzScanRowSource, options: FuzzScanRowsOptions = {}) {
  const cache = new IdleCache<string, IntruderScan>({
    maxEntries: options.maxScans ?? FUZZ_SCAN_ROWS_CACHE,
    idleMs: options.idleMs ?? FUZZ_SCAN_ROWS_IDLE_MS,
    now: options.now,
    autoSweep: options.autoSweep,
    onEvict: (_scanId, scan) => unloadRows(scan),
  });

  async function ensure(scan: IntruderScan): Promise<void> {
    const scanId = scan.session.id;
    const cached = cache.peek(scanId);
    if (cached !== undefined && cached !== scan) cache.delete(scanId);
    if (scan.resultsLoaded) {
      if (cache.peek(scanId) === scan) cache.get(scanId);
      else cache.set(scanId, scan);
      return;
    }
    if (cached === scan) cache.delete(scanId);
    await cache.load(scanId, async () => {
      const rows = await source(scanId);
      if (rows !== null && !scan.resultsLoaded) applyRows(scan, rows);
      return scan;
    });
    if (!scan.resultsLoaded && cache.peek(scanId) === scan) cache.delete(scanId);
  }

  return {
    ensure,

    pin(scanId: string): () => void {
      return cache.pin(scanId);
    },

    async read(scan: IntruderScan): Promise<IntruderResult[]> {
      if (scan.resultsLoaded) {
        if (cache.peek(scan.session.id) === scan) cache.get(scan.session.id);
        return scan.results;
      }
      const rows = await source(scan.session.id);
      return mergeResultRows(rows ?? [], scan.results);
    },

    isLoaded(scanId: string): boolean {
      return cache.has(scanId);
    },

    loadedScanIds(): string[] {
      return cache.keys();
    },

    sweep(): number {
      return cache.sweep();
    },

    forget(scanIds: readonly string[]) {
      for (const scanId of scanIds) cache.delete(scanId);
    },

    clear() {
      cache.clear();
    },

    dispose() {
      cache.dispose();
    },
  };
}

export type FuzzScanRows = ReturnType<typeof createFuzzScanRows>;

export type FuzzStartupStore = {
  retainScans(scanIds: () => readonly string[]): Promise<unknown>;
  unwritten(scanId: string): readonly unknown[];
  flush(): Promise<boolean>;
  counts(scanIds: readonly string[]): Promise<Record<string, number> | null>;
};

export type FuzzStartupOptions = {
  scans: readonly IntruderScan[];
  keepScanIds: () => readonly string[];
  prune: boolean;
  visibleLoad?: Promise<unknown> | null;
  store: FuzzStartupStore;
  runInBackground: (label: string, task: () => unknown, priority?: "normal" | "low") => void;
  isCurrent: () => boolean;
  onImported: () => void;
};

export async function scheduleFuzzStartup(options: FuzzStartupOptions): Promise<void> {
  const { store, scans, isCurrent } = options;
  await options.visibleLoad?.catch(() => undefined);
  if (!isCurrent()) return;
  if (options.prune) {
    options.runInBackground("Prune closed Fuzz scans", () => (isCurrent() ? store.retainScans(options.keepScanIds) : undefined));
  }
  const hasInline = () => scans.some((scan) => store.unwritten(scan.session.id).length > 0);
  if (hasInline()) {
    options.runInBackground("Write Fuzz results saved in the workspace", async () => {
      if (!isCurrent() || !hasInline()) return;
      if ((await store.flush()) && isCurrent()) options.onImported();
    });
  }
  const unloaded = scans.filter((scan) => !scan.resultsLoaded);
  if (unloaded.length) {
    options.runInBackground("Count Fuzz results", async () => {
      if (!isCurrent()) return;
      const counts = await store.counts(unloaded.map((scan) => scan.session.id));
      if (!counts || !isCurrent()) return;
      for (const scan of unloaded) {
        const count = counts[scan.session.id] ?? 0;
        if (!scan.resultsLoaded && scan.resultCount !== count) scan.resultCount = count;
      }
    }, "low");
  }
}
