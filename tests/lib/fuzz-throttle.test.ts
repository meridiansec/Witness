import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  createRequestPacer,
  createSmartThrottle,
  FUZZ_RTT_DECAY_MS,
  inFlightLimit,
  MAX_FUZZ_IN_FLIGHT,
  MAX_FUZZ_REQUESTS_PER_SECOND,
  nextRttEstimate,
  normalizeRequestsPerSecond,
  parseRateLimitStatuses,
  readRetryAfterMs,
  SMART_THROTTLE_BASE_BACKOFF_MS,
  SMART_THROTTLE_INCREASE_EVERY_MS,
  SMART_THROTTLE_INCREASE_STEP,
  waitForDuration,
} from "$lib/fuzz-throttle";

function fakeClock() {
  const clock = {
    now: 0,
    sleeps: [] as number[],
    read: () => clock.now,
    sleep: async (milliseconds: number) => {
      clock.sleeps.push(milliseconds);
      clock.now += milliseconds;
    },
  };
  return clock;
}

function rateLimitedResponse(headers: string[]): string {
  return ["HTTP/1.1 429 Too Many Requests", ...headers, "", ""].join("\r\n");
}

describe("normalizeRequestsPerSecond", () => {
  const cases = [
    { name: "a whole number", value: 25, expected: 25 },
    { name: "a numeric string", value: " 25 ", expected: 25 },
    { name: "a fraction, rounded down", value: 2.9, expected: 2 },
    { name: "a rate above the cap", value: MAX_FUZZ_REQUESTS_PER_SECOND + 1, expected: MAX_FUZZ_REQUESTS_PER_SECOND },
    { name: "zero, as unlimited", value: 0, expected: 0 },
    { name: "a negative rate, as unlimited", value: -5, expected: 0 },
    { name: "text that is not a number, as unlimited", value: "fast", expected: 0 },
    { name: "an empty string, as unlimited", value: "", expected: 0 },
    { name: "a value that is not a number or string, as unlimited", value: null, expected: 0 },
  ];

  for (const { name, value, expected } of cases) {
    test(`reads ${name}`, () => {
      assert.equal(normalizeRequestsPerSecond(value), expected);
    });
  }
});

describe("inFlightLimit", () => {
  test("allows enough requests in flight to sustain the rate over one round trip", () => {
    assert.equal(inFlightLimit(50, 300), 15);
  });

  test("allows at least one request in flight", () => {
    assert.equal(inFlightLimit(1, 10), 1);
  });

  test(`allows at most ${MAX_FUZZ_IN_FLIGHT} requests in flight`, () => {
    assert.equal(inFlightLimit(MAX_FUZZ_REQUESTS_PER_SECOND, 10_000), MAX_FUZZ_IN_FLIGHT);
  });

  test("allows one request in flight when the rate is unlimited", () => {
    assert.equal(inFlightLimit(0, 300), 1);
  });

  test("assumes the initial round trip when none has been measured", () => {
    assert.equal(inFlightLimit(50, 0), inFlightLimit(50, 200));
  });
});

describe("nextRttEstimate", () => {
  test("adopts a slower sample immediately", () => {
    assert.equal(nextRttEstimate(200, 900), 900);
  });

  test("moves toward a faster sample in proportion to the time elapsed", () => {
    assert.equal(nextRttEstimate(1000, 200, FUZZ_RTT_DECAY_MS / 2), 600);
  });

  test("adopts a faster sample once the decay period has passed", () => {
    assert.equal(nextRttEstimate(1000, 200, FUZZ_RTT_DECAY_MS * 2), 200);
  });

  test("keeps the current estimate when the sample is not a positive duration", () => {
    assert.equal(nextRttEstimate(450, Number.NaN), 450);
  });
});

describe("createRequestPacer", () => {
  test("lets the first request start immediately", async () => {
    const clock = fakeClock();
    const pacer = createRequestPacer(10, clock.read, clock.sleep);

    const allowed = await pacer.beforeRequest(() => false);

    assert.equal(allowed, true);
    assert.deepEqual(clock.sleeps, []);
  });

  test("spaces request starts by the interval for the rate", async () => {
    const clock = fakeClock();
    const pacer = createRequestPacer(10, clock.read, clock.sleep);

    await pacer.beforeRequest(() => false);
    await pacer.beforeRequest(() => false);

    assert.equal(clock.now, 100);
  });

  test("never waits when the rate is unlimited", async () => {
    const clock = fakeClock();
    const pacer = createRequestPacer(0, clock.read, clock.sleep);

    for (let request = 0; request < 3; request += 1) await pacer.beforeRequest(() => false);

    assert.deepEqual(clock.sleeps, []);
  });

  test("returns false when stopped while waiting", async () => {
    const clock = fakeClock();
    const pacer = createRequestPacer(1, clock.read, clock.sleep);
    await pacer.beforeRequest(() => false);

    const allowed = await pacer.beforeRequest(() => clock.now >= 200);

    assert.equal(allowed, false);
    assert.ok(clock.now < 1000);
  });

  test("reads a changing rate before each request", async () => {
    const clock = fakeClock();
    let rate = 10;
    const pacer = createRequestPacer(() => rate, clock.read, clock.sleep);
    await pacer.beforeRequest(() => false);

    rate = 0;
    await pacer.beforeRequest(() => false);

    assert.equal(clock.now, 0);
  });
});

describe("parseRateLimitStatuses", () => {
  test("reads codes separated by commas or whitespace, sorted and without duplicates", () => {
    assert.deepEqual(parseRateLimitStatuses("503, 403\n503 418").codes, [403, 418, 503]);
  });

  test("leaves out 429 because it always counts as a rate limit", () => {
    assert.deepEqual(parseRateLimitStatuses("429 503").codes, [503]);
  });

  test("reports tokens that are not HTTP status codes", () => {
    assert.deepEqual(parseRateLimitStatuses("503 600 4030 slow 099").invalid, ["600", "4030", "slow", "099"]);
  });
});

describe("readRetryAfterMs", () => {
  const respondedAt = Date.parse("Tue, 07 Jan 2025 12:00:00 GMT");

  test("reads a delay in seconds", () => {
    assert.equal(readRetryAfterMs(rateLimitedResponse(["Retry-After: 120"]), respondedAt), 120_000);
  });

  test("reads a fractional delay in seconds", () => {
    assert.equal(readRetryAfterMs(rateLimitedResponse(["Retry-After: 1.5"]), respondedAt), 1500);
  });

  test("reads an HTTP date as the time remaining until then", () => {
    const response = rateLimitedResponse(["Retry-After: Tue, 07 Jan 2025 12:00:30 GMT"]);

    assert.equal(readRetryAfterMs(response, respondedAt), 30_000);
  });

  test("returns zero for an HTTP date in the past", () => {
    const response = rateLimitedResponse(["Retry-After: Tue, 07 Jan 2025 11:59:00 GMT"]);

    assert.equal(readRetryAfterMs(response, respondedAt), 0);
  });

  test("matches the header name regardless of case", () => {
    assert.equal(readRetryAfterMs(rateLimitedResponse(["retry-after: 5"]), respondedAt), 5000);
  });

  describe("returns null when there is no usable delay", () => {
    const cases = [
      { name: "no Retry-After header", response: rateLimitedResponse(["Content-Type: text/plain"]) },
      { name: "a value that is neither seconds nor a date", response: rateLimitedResponse(["Retry-After: soon"]) },
      { name: "Retry-After text in the body", response: `${rateLimitedResponse([])}Retry-After: 5` },
    ];

    for (const { name, response } of cases) {
      test(name, () => {
        assert.equal(readRetryAfterMs(response, respondedAt), null);
      });
    }
  });
});

describe("createSmartThrottle", () => {
  function throttle(capPerSecond = 100, extraStatusCodes: number[] = []) {
    return createSmartThrottle({ capPerSecond, extraStatusCodes, now: 0 });
  }

  test("halves the rate and caps future increases at 80 percent on a rate limit", () => {
    const controller = throttle(100);

    controller.observe(429, null, 0);

    assert.deepEqual({ rate: controller.state().rate, ceiling: controller.state().ceiling }, { rate: 50, ceiling: 80 });
  });

  test("waits the base backoff after the first rate limit", () => {
    const decision = throttle().observe(429, null, 0);

    assert.deepEqual(decision, { kind: "backoff", waitMs: SMART_THROTTLE_BASE_BACKOFF_MS, status: 429 });
  });

  test("doubles the backoff on each rate limit before recovering, up to the maximum", () => {
    const controller = throttle();

    const waits = Array.from({ length: 9 }, () => {
      const decision = controller.observe(429, null, 0);
      return decision.kind === "backoff" ? decision.waitMs : 0;
    });

    assert.deepEqual(waits, [5_000, 10_000, 20_000, 40_000, 80_000, 160_000, 320_000, 320_000, 320_000]);
  });

  test("cuts the rate only once for rate limits received before recovering", () => {
    const controller = throttle(100);

    controller.observe(429, null, 0);
    controller.observe(429, null, 0);

    assert.equal(controller.state().rate, 50);
  });

  test("does not cut the rate for a rate limit right after resuming from a pause", () => {
    const controller = throttle(100);
    controller.observe(429, null, 0);
    controller.markResumed(SMART_THROTTLE_BASE_BACKOFF_MS);

    controller.observe(429, null, SMART_THROTTLE_BASE_BACKOFF_MS);

    assert.equal(controller.state().rate, 50);
  });

  test("waits for a Retry-After longer than its own backoff", () => {
    const decision = throttle().observe(429, 60_000, 0);

    assert.equal(decision.kind === "backoff" ? decision.waitMs : 0, 60_000);
  });

  test("keeps doubling its own backoff after honouring Retry-After", () => {
    const controller = throttle();
    controller.observe(429, 60_000, 0);

    assert.equal(controller.state().nextBackoffMs, SMART_THROTTLE_BASE_BACKOFF_MS * 2);
  });

  test("treats configured extra statuses as rate limits", () => {
    assert.equal(throttle(100, [503]).observe(503, null, 0).kind, "backoff");
  });

  test("treats other error statuses and failed requests as healthy", () => {
    const controller = throttle(100, [503]);

    assert.equal(controller.observe(500, null, 0).kind, "ok");
    assert.equal(controller.observe(null, null, 0).kind, "ok");
  });

  test(`raises the rate by ${SMART_THROTTLE_INCREASE_STEP} for every ${SMART_THROTTLE_INCREASE_EVERY_MS} ms of healthy responses after resuming`, () => {
    const controller = throttle(100);
    controller.observe(429, null, 0);
    const resumedAt = SMART_THROTTLE_BASE_BACKOFF_MS;
    controller.markResumed(resumedAt);

    controller.observe(200, null, resumedAt + SMART_THROTTLE_INCREASE_EVERY_MS - 1);
    const beforeFirstStep = controller.state().rate;
    controller.observe(200, null, resumedAt + SMART_THROTTLE_INCREASE_EVERY_MS * 2);

    assert.deepEqual([beforeFirstStep, controller.state().rate], [50, 60]);
  });

  test("never raises the rate above the ceiling set by the last rate limit", () => {
    const controller = throttle(100);
    controller.observe(429, null, 0);
    controller.markResumed(0);

    controller.observe(200, null, SMART_THROTTLE_INCREASE_EVERY_MS * 100);

    assert.equal(controller.state().rate, 80);
  });

  test("resets the backoff after a healthy interval", () => {
    const controller = throttle();
    controller.observe(429, null, 0);
    controller.observe(429, null, 0);
    controller.markResumed(0);

    controller.observe(200, null, SMART_THROTTLE_INCREASE_EVERY_MS);

    assert.equal(controller.state().nextBackoffMs, SMART_THROTTLE_BASE_BACKOFF_MS);
  });

  test("never cuts the rate below one request per second", () => {
    const controller = throttle(1);
    controller.observe(429, null, 0);

    assert.equal(controller.state().rate, 1);
  });

  describe("restores a saved state", () => {
    test("keeps a saved rate, ceiling and backoff that are within bounds", () => {
      const controller = createSmartThrottle({
        capPerSecond: 100,
        extraStatusCodes: [],
        rate: 30,
        ceiling: 40,
        nextBackoffMs: 20_000,
        recovered: false,
        now: 0,
      });

      assert.deepEqual(controller.state(), { rate: 30, ceiling: 40, nextBackoffMs: 20_000, recovered: false });
    });

    test("limits a saved rate to the saved ceiling", () => {
      const controller = createSmartThrottle({ capPerSecond: 100, extraStatusCodes: [], rate: 90, ceiling: 40, now: 0 });

      assert.equal(controller.state().rate, 40);
    });

    test("limits a saved ceiling to the configured cap", () => {
      const controller = createSmartThrottle({ capPerSecond: 20, extraStatusCodes: [], ceiling: 80, now: 0 });

      assert.equal(controller.state().ceiling, 20);
    });

    test("raises a saved backoff below the base backoff to the base", () => {
      const controller = createSmartThrottle({ capPerSecond: 100, extraStatusCodes: [], nextBackoffMs: 100, now: 0 });

      assert.equal(controller.state().nextBackoffMs, SMART_THROTTLE_BASE_BACKOFF_MS);
    });
  });
});

describe("waitForDuration", () => {
  test("returns false after waiting the full duration", async () => {
    const clock = fakeClock();

    const stopped = await waitForDuration(5000, () => false, clock.read, clock.sleep);

    assert.equal(stopped, false);
    assert.equal(clock.now, 5000);
  });

  test("returns true as soon as it is stopped", async () => {
    const clock = fakeClock();

    const stopped = await waitForDuration(5000, () => clock.now >= 1000, clock.read, clock.sleep);

    assert.equal(stopped, true);
    assert.equal(clock.now, 1000);
  });

  test("does not wait for a negative duration", async () => {
    const clock = fakeClock();

    await waitForDuration(-100, () => false, clock.read, clock.sleep);

    assert.deepEqual(clock.sleeps, []);
  });
});
