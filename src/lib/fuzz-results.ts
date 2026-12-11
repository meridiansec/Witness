import { base64FromBytes, bytesFromBase64 } from "$lib/base64-bytes";
import type { IntruderRange, IntruderResult, IntruderResultBodies, IntruderResultSnapshot } from "$lib/types";

export type FuzzResultEntry = IntruderResultBodies & { row: IntruderResult };

export type FuzzResultBackend = {
  append(scanId: string, entries: FuzzResultEntry[]): Promise<unknown>;
  rows(scanId: string): Promise<IntruderResult[]>;
  counts(scanIds: string[]): Promise<Record<string, number>>;
  bodies(scanId: string, ids: string[]): Promise<Array<IntruderResultBodies & { id: string }>>;
  deleteResults(scanId: string, ids: string[]): Promise<unknown>;
  deleteScans(scanIds: string[]): Promise<unknown>;
  retainScans(scanIds: string[]): Promise<unknown>;
};

export type FuzzResultStoreOptions = {
  batchSize?: number;
  delayMs?: number;
  cacheSize?: number;
  onError?: (reason: unknown) => void;
};

export const FUZZ_RESULT_WRITE_BATCH = 200;
export const FUZZ_RESULT_WRITE_DELAY_MS = 250;
export const FUZZ_RESULT_BODY_CACHE = 16;

function integer(value: unknown, fallback: number) {
  return typeof value === "number" && Number.isFinite(value) ? Math.round(value) : fallback;
}

function nullableInteger(value: unknown) {
  return typeof value === "number" && Number.isFinite(value) ? Math.round(value) : null;
}

function ranges(value: unknown): IntruderRange[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap((raw) => {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return [];
    const range = raw as Record<string, unknown>;
    const from = integer(range.from, -1);
    const to = integer(range.to, -1);
    return from >= 0 && to > from ? [{ from, to }] : [];
  });
}

export function fuzzResultRow(source: Record<string, unknown>, fallbackId = ""): IntruderResult {
  return {
    id: typeof source.id === "string" && source.id ? source.id : fallbackId,
    sequence: integer(source.sequence, 0),
    position: nullableInteger(source.position),
    payloadIndex: nullableInteger(source.payloadIndex),
    payload: typeof source.payload === "string" ? source.payload : "",
    payloads: Array.isArray(source.payloads) ? source.payloads.filter((item): item is string => typeof item === "string") : [],
    modifiedRanges: ranges(source.modifiedRanges),
    status: nullableInteger(source.status),
    length: integer(source.length, 0),
    durationMs: integer(source.durationMs, 0),
    error: typeof source.error === "string" ? source.error : "",
  };
}

export function restoreResultSnapshot(value: unknown, scanId: string): { row: IntruderResult; bodies: IntruderResultBodies | null } | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const source = value as Record<string, unknown>;
  const row = fuzzResultRow(source, `${scanId}-${integer(source.sequence, 0)}`);
  if (typeof source.request !== "string") return { row, bodies: null };
  try {
    return {
      row,
      bodies: {
        request: bytesFromBase64(source.request),
        response: typeof source.response === "string" ? bytesFromBase64(source.response) : new Uint8Array(),
      },
    };
  } catch {
    return null;
  }
}

export function resultSnapshot(entry: FuzzResultEntry): IntruderResultSnapshot {
  return {
    ...fuzzResultRow(entry.row),
    request: base64FromBytes(entry.request),
    response: base64FromBytes(entry.response),
  };
}

export function mergeResultRows(stored: readonly IntruderResult[], local: readonly IntruderResult[]): IntruderResult[] {
  const ids = new Set(stored.map((row) => row.id));
  const extra = local.filter((row) => !ids.has(row.id));
  if (!extra.length) return [...stored];
  return [...stored, ...extra].sort((left, right) => left.sequence - right.sequence);
}

export function createFuzzResultStore(backend: FuzzResultBackend | null, options: FuzzResultStoreOptions = {}) {
  const batchSize = options.batchSize ?? FUZZ_RESULT_WRITE_BATCH;
  const delayMs = options.delayMs ?? FUZZ_RESULT_WRITE_DELAY_MS;
  const cacheSize = options.cacheSize ?? FUZZ_RESULT_BODY_CACHE;
  const pending = new Map<string, Map<string, FuzzResultEntry>>();
  const cache = new Map<string, IntruderResultBodies>();
  let generation = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let flushing: Promise<boolean> | null = null;
  let lastError = "";

  const key = (scanId: string, id: string) => `${scanId}\u0000${id}`;

  function pendingEntry(scanId: string, id: string) {
    return pending.get(scanId)?.get(id) ?? null;
  }

  function pendingCount() {
    let count = 0;
    for (const entries of pending.values()) count += entries.size;
    return count;
  }

  function schedule() {
    if (!backend || timer !== undefined) return;
    timer = setTimeout(() => {
      timer = undefined;
      void flush();
    }, pendingCount() >= batchSize ? 0 : delayMs);
  }

  async function writeAll(): Promise<boolean> {
    if (!backend) return pendingCount() === 0;
    const startGeneration = generation;
    for (const [scanId, entries] of [...pending]) {
      const batch = [...entries.values()];
      for (let start = 0; start < batch.length; start += batchSize) {
        const chunk = batch.slice(start, start + batchSize);
        try {
          await backend.append(scanId, chunk);
          lastError = "";
        } catch (reason) {
          reportError(reason);
          return false;
        }
        if (generation !== startGeneration) return false;
        const current = pending.get(scanId);
        if (!current) continue;
        for (const entry of chunk) if (current.get(entry.row.id) === entry) current.delete(entry.row.id);
        if (!current.size) pending.delete(scanId);
      }
    }
    return true;
  }

  function flush(): Promise<boolean> {
    if (timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
    }
    if (flushing) {
      return flushing.then(() => (pendingCount() ? flush() : true));
    }
    const run = writeAll().finally(() => {
      if (flushing === run) flushing = null;
    });
    flushing = run;
    return run;
  }

  async function settled() {
    await flushing?.catch(() => false);
  }

  function remember(scanId: string, id: string, bodies: IntruderResultBodies) {
    const cacheKey = key(scanId, id);
    cache.delete(cacheKey);
    cache.set(cacheKey, bodies);
    while (cache.size > cacheSize) {
      const oldest = cache.keys().next().value;
      if (oldest === undefined) break;
      cache.delete(oldest);
    }
  }

  async function bodiesMany(scanId: string, ids: readonly string[]): Promise<Map<string, IntruderResultBodies>> {
    const found = new Map<string, IntruderResultBodies>();
    const missing: string[] = [];
    for (const id of ids) {
      const entry = pendingEntry(scanId, id) ?? cache.get(key(scanId, id));
      if (entry) found.set(id, { request: entry.request, response: entry.response });
      else missing.push(id);
    }
    if (!missing.length || !backend) return found;
    const startGeneration = generation;
    const rows = await backend.bodies(scanId, missing);
    if (generation !== startGeneration) return found;
    for (const row of rows) {
      const bodies = { request: row.request, response: row.response };
      found.set(row.id, bodies);
      if (missing.length === 1) remember(scanId, row.id, bodies);
    }
    return found;
  }

  function reportError(reason: unknown) {
    const message = reason instanceof Error ? reason.message : String(reason);
    if (message === lastError) return;
    lastError = message;
    options.onError?.(reason);
  }

  return {
    add(scanId: string, row: IntruderResult, bodies: IntruderResultBodies) {
      let entries = pending.get(scanId);
      if (!entries) {
        entries = new Map();
        pending.set(scanId, entries);
      }
      entries.set(row.id, { row: fuzzResultRow(row), request: bodies.request, response: bodies.response });
      schedule();
    },

    flush,

    unwritten(scanId: string): FuzzResultEntry[] {
      return [...(pending.get(scanId)?.values() ?? [])];
    },

    async bodies(scanId: string, id: string): Promise<IntruderResultBodies | null> {
      return (await bodiesMany(scanId, [id])).get(id) ?? null;
    },

    bodiesMany,

    async rows(scanId: string): Promise<IntruderResult[] | null> {
      const startGeneration = generation;
      const stored = backend ? await backend.rows(scanId) : [];
      if (generation !== startGeneration) return null;
      return mergeResultRows(stored, [...(pending.get(scanId)?.values() ?? [])].map((entry) => entry.row));
    },

    async counts(scanIds: readonly string[]): Promise<Record<string, number> | null> {
      const startGeneration = generation;
      const stored = backend && scanIds.length ? await backend.counts([...scanIds]) : {};
      if (generation !== startGeneration) return null;
      return Object.fromEntries(scanIds.map((scanId) => [scanId, (stored[scanId] ?? 0) + (pending.get(scanId)?.size ?? 0)]));
    },

    async deleteResults(scanId: string, ids: readonly string[]) {
      if (!ids.length) return;
      const entries = pending.get(scanId);
      for (const id of ids) {
        entries?.delete(id);
        cache.delete(key(scanId, id));
      }
      if (entries && !entries.size) pending.delete(scanId);
      if (!backend) return;
      await settled();
      await backend.deleteResults(scanId, [...ids]);
    },

    async deleteScans(scanIds: readonly string[]) {
      if (!scanIds.length) return;
      for (const scanId of scanIds) {
        pending.delete(scanId);
        for (const cacheKey of [...cache.keys()]) if (cacheKey.startsWith(`${scanId}\u0000`)) cache.delete(cacheKey);
      }
      if (!backend) return;
      await settled();
      await backend.deleteScans([...scanIds]);
    },

    async retainScans(scanIds: readonly string[] | (() => readonly string[])) {
      const startGeneration = generation;
      await settled();
      if (generation !== startGeneration) return;
      const keep = new Set(typeof scanIds === "function" ? scanIds() : scanIds);
      for (const scanId of [...pending.keys()]) if (!keep.has(scanId)) pending.delete(scanId);
      if (!backend) return;
      await backend.retainScans([...keep]);
    },

    reset() {
      generation += 1;
      if (timer !== undefined) clearTimeout(timer);
      timer = undefined;
      flushing = null;
      lastError = "";
      pending.clear();
      cache.clear();
    },
  };
}

export type FuzzResultStore = ReturnType<typeof createFuzzResultStore>;
