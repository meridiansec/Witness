import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { BackgroundQueue, isBackgroundCancelled } from "$lib/background-queue";

function manualScheduler() {
  const scheduled: (() => void)[] = [];
  return {
    schedule: (run: () => void) => {
      scheduled.push(run);
    },
    async runAll() {
      while (scheduled.length) {
        scheduled.shift()?.();
        for (let turn = 0; turn < 5; turn += 1) await Promise.resolve();
      }
    },
  };
}

function deferred<T = void>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

describe("BackgroundQueue", () => {
  test("waits for the scheduler before running a task", () => {
    const scheduler = manualScheduler();
    const queue = new BackgroundQueue({ schedule: scheduler.schedule });
    let ran = false;

    void queue.enqueue("Count results", () => {
      ran = true;
    });

    assert.equal(ran, false);
  });

  test("runs one task at a time in the order they were queued", async () => {
    const scheduler = manualScheduler();
    const queue = new BackgroundQueue({ schedule: scheduler.schedule });
    const first = deferred();
    const events: string[] = [];

    const writing = queue.enqueue("Write results", async () => {
      events.push("write started");
      await first.promise;
      events.push("write finished");
    });
    const counting = queue.enqueue("Count results", () => {
      events.push("count started");
    });
    await scheduler.runAll();
    first.resolve();
    await writing;
    await scheduler.runAll();
    await counting;

    assert.deepEqual(events, ["write started", "write finished", "count started"]);
  });

  test("runs normal-priority tasks before low-priority ones", async () => {
    const scheduler = manualScheduler();
    const queue = new BackgroundQueue({ schedule: scheduler.schedule });
    const order: string[] = [];

    void queue.enqueue("Count results", () => order.push("low"), "low");
    void queue.enqueue("Write results", () => order.push("normal"));
    await scheduler.runAll();

    assert.deepEqual(order, ["normal", "low"]);
  });

  test("resolves with the task's result", async () => {
    const scheduler = manualScheduler();
    const queue = new BackgroundQueue({ schedule: scheduler.schedule });

    const result = queue.enqueue("Count results", async () => 42);
    await scheduler.runAll();

    assert.equal(await result, 42);
  });

  test("rejects with a task's error and keeps running later tasks", async () => {
    const scheduler = manualScheduler();
    const queue = new BackgroundQueue({ schedule: scheduler.schedule });

    const failing = queue.enqueue("Write results", () => {
      throw new Error("database is locked");
    });
    const later = queue.enqueue("Count results", () => "counted");
    await scheduler.runAll();

    await assert.rejects(failing, /database is locked/);
    assert.equal(await later, "counted");
  });

  test("cancels queued tasks with a cancellation error", async () => {
    const scheduler = manualScheduler();
    const queue = new BackgroundQueue({ schedule: scheduler.schedule });
    const queued = queue.enqueue("Count results", () => "counted");

    queue.cancelAll();

    await assert.rejects(queued, (reason: unknown) => isBackgroundCancelled(reason));
  });

  test("lets the running task finish when queued tasks are cancelled", async () => {
    const scheduler = manualScheduler();
    const queue = new BackgroundQueue({ schedule: scheduler.schedule });
    const release = deferred();
    const running = queue.enqueue("Write results", async () => {
      await release.promise;
      return "written";
    });
    await scheduler.runAll();

    queue.cancelAll();
    release.resolve();

    assert.equal(await running, "written");
  });

  test("counts the running task as pending", async () => {
    const scheduler = manualScheduler();
    const queue = new BackgroundQueue({ schedule: scheduler.schedule });
    const release = deferred();
    void queue.enqueue("Write results", () => release.promise);
    void queue.enqueue("Count results", () => undefined);
    await scheduler.runAll();

    assert.equal(queue.pending, 2);
  });

  describe("idle", () => {
    test("resolves immediately when nothing is queued", async () => {
      const queue = new BackgroundQueue({ schedule: manualScheduler().schedule });

      await queue.idle();
    });

    test("resolves once every queued task has finished", async () => {
      const scheduler = manualScheduler();
      const queue = new BackgroundQueue({ schedule: scheduler.schedule });
      let finished = 0;
      void queue.enqueue("Write results", () => {
        finished += 1;
      });
      void queue.enqueue("Count results", () => {
        finished += 1;
      });

      const idle = queue.idle();
      await scheduler.runAll();
      await idle;

      assert.equal(finished, 2);
    });

    test("resolves when the queued tasks are cancelled", async () => {
      const queue = new BackgroundQueue({ schedule: manualScheduler().schedule });
      queue.enqueue("Count results", () => undefined).catch(() => undefined);

      const idle = queue.idle();
      queue.cancelAll();

      await idle;
      assert.equal(queue.pending, 0);
    });
  });
});

describe("isBackgroundCancelled", () => {
  test("does not treat other errors as cancellation", () => {
    assert.equal(isBackgroundCancelled(new Error("Background task cancelled: Count results")), false);
  });
});
