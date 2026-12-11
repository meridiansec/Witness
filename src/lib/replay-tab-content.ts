import { IdleCache } from "$lib/idle-cache";
import { KeyedTaskQueue } from "$lib/replay-send-history";

export const REPLAY_CONTENT_CACHE_TABS = 8;
export const REPLAY_CONTENT_IDLE_MS = 5 * 60_000;
export const REPLAY_CONTENT_WRITE_DELAY_MS = 400;

export type ReplayTabContentStoreOptions<V> = {
  read: (key: string) => Promise<V | null>;
  write: (key: string, value: V) => Promise<void>;
  remove: (keys: string[]) => Promise<unknown>;
  empty: () => V;
  onEvict: (key: string, value: V) => void;
  onWriteError?: (key: string, reason: unknown) => void;
  maxEntries?: number;
  idleMs?: number;
  writeDelayMs?: number;
  now?: () => number;
  autoSweep?: boolean;
};

type Dirty<V> = { value: V; release: () => void };

export class ReplayTabContentStore<V> {
  #cache: IdleCache<string, V>;
  #dirty = new Map<string, Dirty<V>>();
  #queue = new KeyedTaskQueue();
  #options: ReplayTabContentStoreOptions<V>;
  #timer: ReturnType<typeof setTimeout> | undefined;
  #generation = 0;

  constructor(options: ReplayTabContentStoreOptions<V>) {
    this.#options = options;
    this.#cache = new IdleCache<string, V>({
      maxEntries: options.maxEntries ?? REPLAY_CONTENT_CACHE_TABS,
      idleMs: options.idleMs ?? REPLAY_CONTENT_IDLE_MS,
      now: options.now,
      autoSweep: options.autoSweep,
      onEvict: (key, value) => {
        if (!this.#dirty.has(key)) options.onEvict(key, value);
      },
    });
  }

  keys(): string[] {
    return [...new Set([...this.#cache.keys(), ...this.#dirty.keys()])];
  }

  has(key: string): boolean {
    return this.#dirty.has(key) || this.#cache.has(key);
  }

  peek(key: string): V | undefined {
    return this.#dirty.get(key)?.value ?? this.#cache.peek(key);
  }

  touch(key: string): void {
    this.#cache.get(key);
  }

  isDirty(key: string): boolean {
    return this.#dirty.has(key);
  }

  get dirtyCount(): number {
    return this.#dirty.size;
  }

  pin(key: string): () => void {
    return this.#cache.pin(key);
  }

  isPinned(key: string): boolean {
    return this.#cache.isPinned(key);
  }

  load(key: string): Promise<V> {
    const dirty = this.#dirty.get(key);
    if (dirty) return Promise.resolve(dirty.value);
    return this.#cache.load(key, async () => {
      await this.#queue.settled(key);
      return (await this.#options.read(key)) ?? this.#options.empty();
    });
  }

  remember(key: string, value: V): void {
    if (this.#dirty.has(key)) return;
    this.#cache.set(key, value);
  }

  async import(
    entries: { key: string; value: V }[],
    writeBatch: (batch: { key: string; value: V }[]) => Promise<unknown>,
    accept: (key: string) => boolean = () => true,
    batchSize = 20,
  ): Promise<number> {
    const generation = this.#generation;
    let written = 0;
    for (let start = 0; start < entries.length; start += batchSize) {
      const batch = entries.slice(start, start + batchSize);
      await writeBatch(batch);
      if (generation !== this.#generation) return written;
      written += batch.length;
      for (const { key, value } of batch) {
        if (accept(key)) this.remember(key, value);
      }
    }
    return written;
  }

  changed(key: string, value: V): void {
    const existing = this.#dirty.get(key);
    if (existing) existing.value = value;
    else this.#dirty.set(key, { value, release: this.#cache.pin(key) });
    this.#cache.set(key, value);
    this.#scheduleWrite();
  }

  update(key: string, change: (value: V) => V): Promise<void> {
    const dirty = this.#dirty.get(key);
    if (dirty || this.#cache.has(key)) {
      this.changed(key, change(this.peek(key) as V));
      return Promise.resolve();
    }
    const generation = this.#generation;
    return this.#queue.run(key, async () => {
      if (generation !== this.#generation) return;
      const current = (await this.#options.read(key)) ?? this.#options.empty();
      if (generation !== this.#generation) return;
      await this.#options.write(key, change(current));
    });
  }

  async flush(): Promise<void> {
    if (this.#timer !== undefined) clearTimeout(this.#timer);
    this.#timer = undefined;
    const generation = this.#generation;
    for (const [key, dirty] of [...this.#dirty]) {
      const value = dirty.value;
      void this.#queue.run(key, async () => {
        if (generation !== this.#generation) return;
        if (this.#dirty.get(key)?.value !== value) return;
        try {
          await this.#options.write(key, value);
        } catch (reason) {
          if (generation === this.#generation) this.#options.onWriteError?.(key, reason);
          return;
        }
        const current = this.#dirty.get(key);
        if (generation !== this.#generation || current?.value !== value) return;
        this.#dirty.delete(key);
        current.release();
      });
    }
    await this.#queue.settledAll();
  }

  async delete(keys: string[]): Promise<void> {
    if (!keys.length) return;
    for (const key of keys) this.forget(key);
    const generation = this.#generation;
    await Promise.all(keys.map((key) => this.#queue.settled(key)));
    if (generation === this.#generation) await this.#options.remove(keys);
  }

  forget(key: string): void {
    const dirty = this.#dirty.get(key);
    if (dirty) {
      this.#dirty.delete(key);
      dirty.release();
    }
    this.#cache.delete(key);
  }

  settled(key: string): Promise<void> {
    return this.#queue.settled(key);
  }

  clear(): void {
    this.#generation += 1;
    if (this.#timer !== undefined) clearTimeout(this.#timer);
    this.#timer = undefined;
    for (const dirty of this.#dirty.values()) dirty.release();
    this.#dirty.clear();
    this.#cache.clear();
  }

  sweep(now?: number): number {
    return this.#cache.sweep(now);
  }

  dispose(): void {
    this.clear();
    this.#cache.dispose();
  }

  #scheduleWrite(): void {
    if (this.#timer !== undefined) clearTimeout(this.#timer);
    this.#timer = setTimeout(() => {
      this.#timer = undefined;
      void this.flush();
    }, this.#options.writeDelayMs ?? REPLAY_CONTENT_WRITE_DELAY_MS);
  }
}

export type InlineReplayContent<I = unknown> = {
  request: string;
  response: string;
  identityResponses: Record<string, I>;
  activeIdentityResponseId: string | null;
};

export type ReplayTabSummary = { host: string; requestLength: number; responseLength: number };

export function inlineReplayContent(source: Record<string, unknown>): InlineReplayContent | null {
  const identityResponses = source.identityResponses && typeof source.identityResponses === "object" && !Array.isArray(source.identityResponses)
    ? source.identityResponses as Record<string, unknown>
    : {};
  if (typeof source.request !== "string" && typeof source.response !== "string" && !Object.keys(identityResponses).length) {
    return null;
  }
  return {
    request: typeof source.request === "string" ? source.request : "",
    response: typeof source.response === "string" ? source.response : "",
    identityResponses,
    activeIdentityResponseId: typeof source.activeIdentityResponseId === "string" ? source.activeIdentityResponseId : null,
  };
}

export function replayTabSnapshot<M extends object, I>(meta: M, pendingImport: InlineReplayContent<I> | null): M & Partial<InlineReplayContent<I>> {
  return pendingImport ? { ...meta, ...pendingImport } : { ...meta };
}

export function restoreReplayTabSummary(value: unknown): ReplayTabSummary {
  const source = value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {};
  const length = (field: unknown) => typeof field === "number" && Number.isInteger(field) && field >= 0 ? field : 0;
  return {
    host: typeof source.host === "string" ? source.host : "",
    requestLength: length(source.requestLength),
    responseLength: length(source.responseLength),
  };
}

type IdentityLike = {
  raw: Uint8Array;
  status: number | null;
  durationMs: number | null;
  size: number | null;
  error: string | null;
  sending: boolean;
  name: string;
  identityId: string;
  color: string;
};

export type ReplayContentLike = {
  request: Uint8Array;
  response: Uint8Array;
  identityResponses: Record<string, IdentityLike>;
  activeIdentityResponseId: string | null;
};

export function sameReplayContent(left: ReplayContentLike, right: ReplayContentLike): boolean {
  if (left.request !== right.request || left.response !== right.response) return false;
  if (left.activeIdentityResponseId !== right.activeIdentityResponseId) return false;
  const leftIds = Object.keys(left.identityResponses);
  const rightIds = Object.keys(right.identityResponses);
  if (leftIds.length !== rightIds.length) return false;
  for (const id of leftIds) {
    const a = left.identityResponses[id];
    const b = right.identityResponses[id];
    if (!b || a.raw !== b.raw || a.status !== b.status || a.durationMs !== b.durationMs || a.size !== b.size
      || a.error !== b.error || a.sending !== b.sending || a.name !== b.name || a.identityId !== b.identityId
      || a.color !== b.color) {
      return false;
    }
  }
  return true;
}
