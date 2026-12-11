import assert from "node:assert/strict";
import { afterEach, beforeEach, describe, mock, test } from "node:test";

import {
  UPDATE_CHECK_INTERVAL_MS,
  UPDATE_CHECK_RETRY_DELAYS_MS,
  nextUpdateCheckDelay,
  startUpdateCheckSchedule,
  type UpdateCheckOutcome,
} from "$lib/update-schedule";

async function settle() {
  for (let turn = 0; turn < 5; turn += 1) await Promise.resolve();
}

async function advance(ms: number) {
  mock.timers.tick(ms);
  await settle();
}

function scriptedCheck(outcomes: (UpdateCheckOutcome | Error)[]) {
  return mock.fn(async (): Promise<UpdateCheckOutcome> => {
    const next = outcomes.shift() ?? "checked";
    if (next instanceof Error) throw next;
    return next;
  });
}

describe("nextUpdateCheckDelay", () => {
  test("waits the regular interval when the last check did not fail", () => {
    assert.equal(nextUpdateCheckDelay(0), UPDATE_CHECK_INTERVAL_MS);
  });

  test("retries every 30 seconds for the first 10 failures", () => {
    for (let failures = 1; failures <= 10; failures += 1) {
      assert.equal(nextUpdateCheckDelay(failures), 30_000);
    }
  });

  test("then retries after 5 and 15 minutes, then falls back to the regular interval", () => {
    assert.equal(nextUpdateCheckDelay(11), 5 * 60_000);
    assert.equal(nextUpdateCheckDelay(12), 15 * 60_000);
    assert.equal(nextUpdateCheckDelay(13), UPDATE_CHECK_INTERVAL_MS);
    assert.equal(nextUpdateCheckDelay(50), UPDATE_CHECK_INTERVAL_MS);
  });
});

describe("startUpdateCheckSchedule", () => {
  beforeEach(() => {
    mock.timers.enable({ apis: ["setTimeout"] });
  });

  afterEach(() => {
    mock.timers.reset();
  });

  test("runs the first check as soon as it starts, without waiting for a timer", () => {
    const check = scriptedCheck([]);
    const stop = startUpdateCheckSchedule(check);

    assert.equal(check.mock.callCount(), 1);
    stop();
  });

  test("does not schedule another check when stopped during the first one", async () => {
    const check = scriptedCheck([]);
    const stop = startUpdateCheckSchedule(check);
    stop();

    await settle();
    await advance(UPDATE_CHECK_INTERVAL_MS * 2);
    assert.equal(check.mock.callCount(), 1);
  });

  test("retries a failed check instead of waiting for the next launch", async () => {
    const check = scriptedCheck(["failed", "failed", "checked"]);
    const stop = startUpdateCheckSchedule(check);

    await settle();
    assert.equal(check.mock.callCount(), 1);
    await advance(UPDATE_CHECK_RETRY_DELAYS_MS[0]);
    assert.equal(check.mock.callCount(), 2);
    await advance(UPDATE_CHECK_RETRY_DELAYS_MS[1]);
    assert.equal(check.mock.callCount(), 3);

    // Succeeded: back to the regular interval.
    await advance(UPDATE_CHECK_RETRY_DELAYS_MS[2]);
    assert.equal(check.mock.callCount(), 3);
    await advance(UPDATE_CHECK_INTERVAL_MS - UPDATE_CHECK_RETRY_DELAYS_MS[2]);
    assert.equal(check.mock.callCount(), 4);
    stop();
  });

  test("walks the whole retry schedule while the update server stays down", async () => {
    const check = scriptedCheck(Array(20).fill("failed"));
    const stop = startUpdateCheckSchedule(check);

    await settle();
    assert.equal(check.mock.callCount(), 1);
    for (const [index, delay] of UPDATE_CHECK_RETRY_DELAYS_MS.entries()) {
      await advance(delay - 1);
      assert.equal(check.mock.callCount(), index + 1);
      await advance(1);
      assert.equal(check.mock.callCount(), index + 2);
    }
    // 1 launch check + 10 quick retries + 5 and 15 minute retries; then every 6 hours.
    assert.equal(check.mock.callCount(), 13);
    await advance(UPDATE_CHECK_INTERVAL_MS - 1);
    assert.equal(check.mock.callCount(), 13);
    await advance(1);
    assert.equal(check.mock.callCount(), 14);
    stop();
  });

  test("treats a thrown error as a failed check", async () => {
    const check = scriptedCheck([new Error("offline"), "checked"]);
    const stop = startUpdateCheckSchedule(check);

    await settle();
    await advance(UPDATE_CHECK_RETRY_DELAYS_MS[0]);
    assert.equal(check.mock.callCount(), 2);
    stop();
  });

  test("keeps checking periodically while the app stays open", async () => {
    const check = scriptedCheck(["checked", "skipped", "checked"]);
    const stop = startUpdateCheckSchedule(check);

    await settle();
    await advance(UPDATE_CHECK_INTERVAL_MS);
    await advance(UPDATE_CHECK_INTERVAL_MS);
    assert.equal(check.mock.callCount(), 3);
    stop();
  });

  test("stops checking once stopped", async () => {
    const check = scriptedCheck([]);
    const stop = startUpdateCheckSchedule(check);

    await settle();
    stop();
    await advance(UPDATE_CHECK_INTERVAL_MS * 2);
    assert.equal(check.mock.callCount(), 1);
  });
});
