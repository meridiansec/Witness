import { splitHttpMessage } from "$lib/http-message";

export const MAX_FUZZ_REQUESTS_PER_SECOND = 1_000;

export const MAX_FUZZ_IN_FLIGHT = 200;

export const INITIAL_FUZZ_RTT_MS = 200;

export const FUZZ_RTT_DECAY_MS = 5_000;

export const RATE_LIMIT_STATUS = 429;

export const FUZZ_RATE_LIMIT_RETRY_LIMIT = 5;

export const SMART_THROTTLE_BASE_BACKOFF_MS = 5_000;

export const SMART_THROTTLE_MAX_BACKOFF_MS = 320_000;

export const SMART_THROTTLE_INCREASE_EVERY_MS = 5_000;

export const SMART_THROTTLE_INCREASE_STEP = 5;

const SMART_THROTTLE_MIN_RATE = 1;
const PACE_POLL_MS = 50;

export function normalizeRequestsPerSecond(value: unknown): number {
  const numeric = typeof value === "number"
    ? value
    : typeof value === "string" && value.trim()
      ? Number(value)
      : 0;
  if (!Number.isFinite(numeric) || numeric <= 0) return 0;
  return Math.min(MAX_FUZZ_REQUESTS_PER_SECOND, Math.floor(numeric));
}

export function requestIntervalMs(requestsPerSecond: number): number {
  if (!Number.isFinite(requestsPerSecond) || requestsPerSecond <= 0) return 0;
  return 1000 / requestsPerSecond;
}

export function inFlightLimit(requestsPerSecond: number, rttMs: number): number {
  if (!Number.isFinite(requestsPerSecond) || requestsPerSecond <= 0) return 1;
  const rtt = Number.isFinite(rttMs) && rttMs > 0 ? rttMs : INITIAL_FUZZ_RTT_MS;
  return Math.min(MAX_FUZZ_IN_FLIGHT, Math.max(1, Math.ceil((requestsPerSecond * rtt) / 1000)));
}

export function nextRttEstimate(currentMs: number, sampleMs: number, elapsedMs = 0): number {
  if (!Number.isFinite(sampleMs) || sampleMs <= 0) {
    return Number.isFinite(currentMs) && currentMs > 0 ? currentMs : INITIAL_FUZZ_RTT_MS;
  }
  if (!Number.isFinite(currentMs) || currentMs <= 0) return sampleMs;
  if (sampleMs >= currentMs) return sampleMs;
  const step = Number.isFinite(elapsedMs) && elapsedMs > 0
    ? Math.min(1, elapsedMs / FUZZ_RTT_DECAY_MS)
    : 0;
  return currentMs + (sampleMs - currentMs) * step;
}

export type RequestPacer = {
  intervalMs: number;
  beforeRequest: (shouldStop: () => boolean) => Promise<boolean>;
};

export function createRequestPacer(
  requestsPerSecond: number | (() => number),
  now: () => number = () => performance.now(),
  sleep: (milliseconds: number) => Promise<void> = delay,
): RequestPacer {
  const readRate = typeof requestsPerSecond === "function" ? requestsPerSecond : () => requestsPerSecond;
  let nextStart = 0;
  return {
    get intervalMs() {
      return requestIntervalMs(readRate());
    },
    async beforeRequest(shouldStop: () => boolean): Promise<boolean> {
      if (shouldStop()) return false;
      const intervalMs = requestIntervalMs(readRate());
      if (intervalMs <= 0) return true;
      while (!shouldStop()) {
        const remaining = nextStart - now();
        if (remaining <= 0) {
          nextStart = now() + intervalMs;
          return true;
        }
        await sleep(Math.min(remaining, PACE_POLL_MS));
      }
      return false;
    },
  };
}

function delay(milliseconds: number): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, milliseconds);
  });
}

export type ParsedRateLimitStatuses = {
  codes: number[];
  invalid: string[];
};

export function parseRateLimitStatuses(value: string): ParsedRateLimitStatuses {
  const codes = new Set<number>();
  const invalid: string[] = [];
  for (const token of value.split(/[\s,]+/)) {
    if (!token) continue;
    if (!/^[1-5]\d{2}$/.test(token)) {
      invalid.push(token);
      continue;
    }
    const code = Number(token);
    if (code === RATE_LIMIT_STATUS) continue;
    codes.add(code);
  }
  return {
    codes: [...codes].sort((left, right) => left - right),
    invalid,
  };
}

export function readRetryAfterMs(responseText: string, nowMs: number): number | null {
  const value = headerValue(responseText, "retry-after");
  if (!value) return null;
  if (/^\d+(?:\.\d+)?$/.test(value)) {
    const seconds = Number(value);
    if (!Number.isFinite(seconds) || seconds < 0) return null;
    return Math.round(seconds * 1000);
  }
  const parsed = Date.parse(value);
  if (Number.isNaN(parsed)) return null;
  return Math.max(0, parsed - nowMs);
}

export type SmartThrottleSnapshot = {
  rate: number;
  ceiling: number;
  nextBackoffMs: number;
  recovered: boolean;
};

export type SmartThrottleDecision =
  | { kind: "ok" }
  | { kind: "backoff"; waitMs: number; status: number };

export type SmartThrottleController = {
  state: () => SmartThrottleSnapshot;
  advance: (now: number) => void;
  observe: (status: number | null, retryAfterMs: number | null, now: number) => SmartThrottleDecision;
  markResumed: (now: number) => void;
};

export type SmartThrottleOptions = {
  capPerSecond: number;
  extraStatusCodes: readonly number[];
  rate?: number;
  ceiling?: number;
  nextBackoffMs?: number;
  recovered?: boolean;
  now: number;
};

export function createSmartThrottle(options: SmartThrottleOptions): SmartThrottleController {
  const cap = Math.max(SMART_THROTTLE_MIN_RATE, normalizeRequestsPerSecond(options.capPerSecond));
  const statuses = new Set(options.extraStatusCodes.filter((code) => code !== RATE_LIMIT_STATUS));
  let ceiling = clampRate(options.ceiling ?? cap, cap);
  let rate = Math.min(ceiling, clampRate(options.rate ?? cap, cap));
  let nextBackoffMs = normalizeBackoff(options.nextBackoffMs);
  let recovered = options.recovered !== false;
  let healthySince = options.now;

  function snapshot(): SmartThrottleSnapshot {
    return { rate, ceiling, nextBackoffMs, recovered };
  }

  function advance(now: number): void {
    recovered = true;
    if (now < healthySince) return;
    const steps = Math.floor((now - healthySince) / SMART_THROTTLE_INCREASE_EVERY_MS);
    if (steps <= 0) return;
    healthySince += steps * SMART_THROTTLE_INCREASE_EVERY_MS;
    nextBackoffMs = SMART_THROTTLE_BASE_BACKOFF_MS;
    if (rate < ceiling) {
      rate = Math.min(ceiling, rate + steps * SMART_THROTTLE_INCREASE_STEP);
    }
  }

  function observe(status: number | null, retryAfterMs: number | null, now: number): SmartThrottleDecision {
    if (!isRateLimited(status, statuses)) {
      advance(now);
      return { kind: "ok" };
    }
    if (recovered) {
      const limitedRate = rate;
      ceiling = Math.min(cap, Math.max(SMART_THROTTLE_MIN_RATE, Math.floor(limitedRate * 0.8)));
      rate = Math.min(ceiling, Math.max(SMART_THROTTLE_MIN_RATE, Math.floor(limitedRate / 2)));
    }
    recovered = false;
    const scheduled = nextBackoffMs;
    const headerWait = retryAfterMs !== null && Number.isFinite(retryAfterMs) && retryAfterMs > 0
      ? retryAfterMs
      : 0;
    const waitMs = Math.max(scheduled, headerWait);
    nextBackoffMs = Math.min(scheduled * 2, SMART_THROTTLE_MAX_BACKOFF_MS);
    return { kind: "backoff", waitMs, status };
  }

  return {
    state: snapshot,
    advance,
    observe,
    markResumed(now: number) {
      healthySince = now;
      recovered = false;
    },
  };
}

export async function waitForDuration(
  milliseconds: number,
  shouldStop: () => boolean,
  now: () => number = () => performance.now(),
  sleep: (duration: number) => Promise<void> = delay,
): Promise<boolean> {
  const deadline = now() + Math.max(0, milliseconds);
  while (!shouldStop()) {
    const remaining = deadline - now();
    if (remaining <= 0) return false;
    await sleep(Math.min(remaining, PACE_POLL_MS));
  }
  return true;
}

function isRateLimited(status: number | null, extra: ReadonlySet<number>): status is number {
  return status !== null && (status === RATE_LIMIT_STATUS || extra.has(status));
}

function clampRate(value: number, cap: number): number {
  if (!Number.isFinite(value) || value < SMART_THROTTLE_MIN_RATE) return SMART_THROTTLE_MIN_RATE;
  return Math.min(cap, Math.floor(value));
}

function normalizeBackoff(value: number | undefined): number {
  if (value === undefined || !Number.isFinite(value) || value < SMART_THROTTLE_BASE_BACKOFF_MS) {
    return SMART_THROTTLE_BASE_BACKOFF_MS;
  }
  return Math.min(SMART_THROTTLE_MAX_BACKOFF_MS, Math.floor(value));
}

function headerValue(message: string, name: string): string | null {
  const lines = splitHttpMessage(message).head.split(/\r\n|\n|\r/).slice(1);
  const target = name.toLowerCase();
  for (const line of lines) {
    if (!line || /^[ \t]/.test(line)) continue;
    const separator = line.indexOf(":");
    if (separator <= 0) continue;
    if (line.slice(0, separator).trim().toLowerCase() === target) {
      return line.slice(separator + 1).trim();
    }
  }
  return null;
}
