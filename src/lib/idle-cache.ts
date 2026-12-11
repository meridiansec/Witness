export type IdleCacheOptions<K, V> = {
  maxEntries: number;
  idleMs: number;
  onEvict?: (key: K, value: V) => void;
  now?: () => number;
  autoSweep?: boolean;
};

type Entry<V> = { value: V; usedAt: number };

export class IdleCache<K, V> {
  readonly maxEntries: number;
  readonly idleMs: number;
  #entries = new Map<K, Entry<V>>();
  #pins = new Map<K, number>();
  #loads = new Map<K, Promise<V>>();
  #onEvict?: (key: K, value: V) => void;
  #now: () => number;
  #autoSweep: boolean;
  #timer: ReturnType<typeof setInterval> | undefined;

  constructor(options: IdleCacheOptions<K, V>) {
    this.maxEntries = Math.max(1, Math.floor(options.maxEntries));
    this.idleMs = Math.max(0, options.idleMs);
    this.#onEvict = options.onEvict;
    this.#now = options.now ?? (() => Date.now());
    this.#autoSweep = options.autoSweep ?? true;
  }

  get size(): number {
    return this.#entries.size;
  }

  keys(): K[] {
    return [...this.#entries.keys()];
  }

  has(key: K): boolean {
    return this.#entries.has(key);
  }

  peek(key: K): V | undefined {
    return this.#entries.get(key)?.value;
  }

  get(key: K): V | undefined {
    const entry = this.#entries.get(key);
    if (!entry) return undefined;
    this.#touch(key, entry);
    return entry.value;
  }

  set(key: K, value: V): void {
    this.#entries.delete(key);
    this.#entries.set(key, { value, usedAt: this.#now() });
    this.#enforceLimit();
    this.#syncTimer();
  }

  delete(key: K): boolean {
    this.#loads.delete(key);
    const removed = this.#entries.delete(key);
    this.#syncTimer();
    return removed;
  }

  clear(): void {
    this.#loads.clear();
    this.#entries.clear();
    this.#syncTimer();
  }

  pin(key: K): () => void {
    this.#pins.set(key, (this.#pins.get(key) ?? 0) + 1);
    let released = false;
    return () => {
      if (released) return;
      released = true;
      const count = (this.#pins.get(key) ?? 1) - 1;
      if (count > 0) this.#pins.set(key, count);
      else this.#pins.delete(key);
      const entry = this.#entries.get(key);
      if (entry) entry.usedAt = this.#now();
      this.#enforceLimit();
    };
  }

  isPinned(key: K): boolean {
    return this.#pins.has(key);
  }

  load(key: K, loader: () => Promise<V>): Promise<V> {
    const cached = this.#entries.get(key);
    if (cached) {
      this.#touch(key, cached);
      return Promise.resolve(cached.value);
    }
    const running = this.#loads.get(key);
    if (running) return running;
    const read: { promise?: Promise<V> } = {};
    const current = () => read.promise !== undefined && this.#loads.get(key) === read.promise;
    read.promise = (async () => {
      try {
        const value = await loader();
        if (current()) this.set(key, value);
        return value;
      } finally {
        if (current()) this.#loads.delete(key);
      }
    })();
    this.#loads.set(key, read.promise);
    return read.promise;
  }

  sweep(now = this.#now()): number {
    let dropped = 0;
    for (const [key, entry] of [...this.#entries]) {
      if (this.#pins.has(key) || now - entry.usedAt < this.idleMs) continue;
      this.#entries.delete(key);
      dropped += 1;
      this.#onEvict?.(key, entry.value);
    }
    this.#syncTimer();
    return dropped;
  }

  dispose(): void {
    if (this.#timer !== undefined) clearInterval(this.#timer);
    this.#timer = undefined;
  }

  #touch(key: K, entry: Entry<V>): void {
    entry.usedAt = this.#now();
    this.#entries.delete(key);
    this.#entries.set(key, entry);
  }

  #enforceLimit(): void {
    if (this.#entries.size <= this.maxEntries) return;
    for (const [key, entry] of [...this.#entries]) {
      if (this.#entries.size <= this.maxEntries) break;
      if (this.#pins.has(key)) continue;
      this.#entries.delete(key);
      this.#onEvict?.(key, entry.value);
    }
  }

  #syncTimer(): void {
    if (!this.#autoSweep) return;
    if (this.#entries.size === 0) {
      this.dispose();
      return;
    }
    if (this.#timer !== undefined) return;
    this.#timer = setInterval(() => this.sweep(), Math.max(1000, Math.floor(this.idleMs / 4)));
  }
}
