export class BackgroundTaskCancelled extends Error {
  constructor(label: string) {
    super(`Background task cancelled: ${label}`);
    this.name = "BackgroundTaskCancelled";
  }
}

export function isBackgroundCancelled(reason: unknown): boolean {
  return reason instanceof BackgroundTaskCancelled;
}

export type BackgroundPriority = "normal" | "low";

type Task = {
  label: string;
  run: () => unknown;
  resolve: (value: unknown) => void;
  reject: (reason: unknown) => void;
};

export type BackgroundQueueOptions = {
  schedule?: (run: () => void) => void;
};

export function scheduleWhenIdle(run: () => void): void {
  const idle = (globalThis as { requestIdleCallback?: (callback: () => void, options?: { timeout: number }) => number })
    .requestIdleCallback;
  if (typeof idle === "function") idle(run, { timeout: 500 });
  else setTimeout(run, 16);
}

export class BackgroundQueue {
  #normal: Task[] = [];
  #low: Task[] = [];
  #running = false;
  #scheduled = false;
  #schedule: (run: () => void) => void;
  #idleWaiters: Array<() => void> = [];

  constructor(options: BackgroundQueueOptions = {}) {
    this.#schedule = options.schedule ?? scheduleWhenIdle;
  }

  get pending(): number {
    return this.#normal.length + this.#low.length + (this.#running ? 1 : 0);
  }

  enqueue<T>(label: string, run: () => T | Promise<T>, priority: BackgroundPriority = "normal"): Promise<T> {
    return new Promise<T>((resolve, reject) => {
      const task: Task = { label, run, resolve: resolve as (value: unknown) => void, reject };
      (priority === "low" ? this.#low : this.#normal).push(task);
      this.#kick();
    });
  }

  cancelAll(): void {
    const dropped = [...this.#normal, ...this.#low];
    this.#normal = [];
    this.#low = [];
    for (const task of dropped) task.reject(new BackgroundTaskCancelled(task.label));
    this.#settleIdle();
  }

  idle(): Promise<void> {
    if (this.pending === 0) return Promise.resolve();
    return new Promise((resolve) => this.#idleWaiters.push(resolve));
  }

  #kick(): void {
    if (this.#running || this.#scheduled) return;
    if (!this.#normal.length && !this.#low.length) {
      this.#settleIdle();
      return;
    }
    this.#scheduled = true;
    this.#schedule(() => {
      this.#scheduled = false;
      void this.#runNext();
    });
  }

  async #runNext(): Promise<void> {
    const task = this.#normal.shift() ?? this.#low.shift();
    if (!task) {
      this.#settleIdle();
      return;
    }
    this.#running = true;
    try {
      task.resolve(await task.run());
    } catch (reason) {
      task.reject(reason);
    } finally {
      this.#running = false;
      this.#kick();
    }
  }

  #settleIdle(): void {
    if (this.pending !== 0) return;
    const waiters = this.#idleWaiters;
    this.#idleWaiters = [];
    for (const resolve of waiters) resolve();
  }
}
