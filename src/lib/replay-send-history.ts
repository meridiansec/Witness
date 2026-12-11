import type { ReplayIdentityResponseSnapshot, ReplaySendHistoryRecord } from "./types";

const MAX_HISTORY_KEY_LENGTH = 128;
const BASE64 = /^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/;

export function newReplayHistoryKey(): string {
  const cryptoApi = (globalThis as { crypto?: { randomUUID?: () => string } }).crypto;
  return typeof cryptoApi?.randomUUID === "function"
    ? cryptoApi.randomUUID()
    : `replay-${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
}

export function isReplayHistoryKey(value: unknown): value is string {
  return typeof value === "string" && value.trim().length > 0 && value.length <= MAX_HISTORY_KEY_LENGTH;
}

function base64Text(value: unknown): string {
  return typeof value === "string" && BASE64.test(value) ? value : "";
}

function objectValue(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : null;
}

function nullableNumber(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

export function identityResponseRecords(value: unknown): ReplayIdentityResponseSnapshot[] {
  const source = objectValue(value);
  if (!source) return [];
  return Object.entries(source).flatMap(([key, raw]) => {
    const response = objectValue(raw);
    if (!response) return [];
    return [{
      executionId: typeof response.executionId === "string" && response.executionId ? response.executionId : key,
      identityId: typeof response.identityId === "string" ? response.identityId : "",
      name: typeof response.name === "string" ? response.name : "Identity",
      color: typeof response.color === "string" ? response.color : "#9ca3af",
      raw: base64Text(response.raw),
      status: nullableNumber(response.status),
      durationMs: nullableNumber(response.durationMs),
      size: nullableNumber(response.size),
      error: typeof response.error === "string" ? response.error : null,
    }];
  });
}

function activeIdentityId(value: unknown, responses: ReplayIdentityResponseSnapshot[]): string | null {
  return typeof value === "string" && responses.some((response) => response.executionId === value) ? value : null;
}

export function legacyReplayHistoryRecords(source: Record<string, unknown>): ReplaySendHistoryRecord[] {
  const values = Array.isArray(source.history) ? source.history : [];
  const records = values.map((value): ReplaySendHistoryRecord => {
    if (typeof value === "string") {
      return { request: base64Text(value), response: "", identityResponses: [], activeIdentityResponseId: null };
    }
    const entry = objectValue(value) ?? {};
    const identityResponses = identityResponseRecords(entry.identityResponses);
    return {
      request: base64Text(entry.request),
      response: base64Text(entry.response),
      identityResponses,
      activeIdentityResponseId: activeIdentityId(entry.activeIdentityResponseId, identityResponses),
    };
  });
  const requestOnly = values.length > 0 && values.every((value) => typeof value === "string");
  const index = clampHistoryIndex(source.historyIndex, records.length);
  if (requestOnly && index >= 0) {
    const identityResponses = identityResponseRecords(source.identityResponses);
    records[index] = {
      ...records[index],
      response: base64Text(source.response),
      identityResponses,
      activeIdentityResponseId: activeIdentityId(source.activeIdentityResponseId, identityResponses),
    };
  }
  return records;
}

export function clampHistoryIndex(value: unknown, count: number): number {
  const index = typeof value === "number" && Number.isInteger(value) ? value : -1;
  return Math.max(-1, Math.min(count - 1, index));
}

export type RestoredReplayHistory = {
  key: string;
  count: number;
  index: number;
  legacy: ReplaySendHistoryRecord[] | null;
};

export function restoreReplayHistoryState(source: Record<string, unknown>): RestoredReplayHistory {
  const key = isReplayHistoryKey(source.historyKey) ? source.historyKey : newReplayHistoryKey();
  const legacy = Array.isArray(source.history) && source.history.length ? legacyReplayHistoryRecords(source) : null;
  const stored = typeof source.historyCount === "number" && Number.isInteger(source.historyCount) && source.historyCount > 0
    ? source.historyCount
    : 0;
  const count = legacy ? legacy.length : stored;
  return { key, count, index: clampHistoryIndex(source.historyIndex, count), legacy };
}

export class KeyedTaskQueue {
  #tails = new Map<string, Promise<void>>();

  run<T>(key: string, task: () => Promise<T>): Promise<T> {
    const result = (this.#tails.get(key) ?? Promise.resolve()).then(task);
    const tail = result.then(() => undefined, () => undefined);
    this.#tails.set(key, tail);
    void tail.then(() => {
      if (this.#tails.get(key) === tail) this.#tails.delete(key);
    });
    return result;
  }

  settled(key: string): Promise<void> {
    return this.#tails.get(key) ?? Promise.resolve();
  }

  async settledAll(): Promise<void> {
    await Promise.all([...this.#tails.values()]);
  }

  pending(key: string): boolean {
    return this.#tails.has(key);
  }
}
