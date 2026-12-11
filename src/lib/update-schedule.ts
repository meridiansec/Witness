// When the background update check runs. The first check runs as soon as the app
// starts, so an update can install from the launcher before a project is opened.
// A failed check (offline, update server down) is retried every 30 seconds up to
// 10 times, then after 5 and 15 minutes, then falls back to the regular interval.
// A window left open keeps checking so long sessions still pick up new releases.

export type UpdateCheckOutcome = "checked" | "failed" | "skipped";

export const UPDATE_CHECK_RETRY_DELAYS_MS: readonly number[] = [
  ...Array<number>(10).fill(30_000),
  5 * 60_000,
  15 * 60_000,
];
export const UPDATE_CHECK_INTERVAL_MS = 6 * 60 * 60_000;

export interface UpdateCheckTimers {
  setTimeout: (run: () => void, ms: number) => unknown;
  clearTimeout: (handle: unknown) => void;
}

const defaultTimers: UpdateCheckTimers = {
  setTimeout: (run, ms) => globalThis.setTimeout(run, ms),
  clearTimeout: (handle) => globalThis.clearTimeout(handle as ReturnType<typeof setTimeout>),
};

/** Delay before the next check, given how many checks in a row have failed. */
export function nextUpdateCheckDelay(consecutiveFailures: number): number {
  if (consecutiveFailures <= 0 || consecutiveFailures > UPDATE_CHECK_RETRY_DELAYS_MS.length) {
    return UPDATE_CHECK_INTERVAL_MS;
  }
  return UPDATE_CHECK_RETRY_DELAYS_MS[consecutiveFailures - 1];
}

/**
 * Runs `check` right away, then keeps rescheduling it:
 * after a failure it retries on UPDATE_CHECK_RETRY_DELAYS_MS, otherwise (or once
 * those retries are used up) it waits UPDATE_CHECK_INTERVAL_MS. Returns a
 * function that stops all further checks.
 */
export function startUpdateCheckSchedule(
  check: () => Promise<UpdateCheckOutcome>,
  timers: UpdateCheckTimers = defaultTimers,
): () => void {
  let stopped = false;
  let handle: unknown = null;
  let failures = 0;

  const schedule = (ms: number) => {
    if (stopped) return;
    handle = timers.setTimeout(() => void run(), ms);
  };

  const run = async () => {
    handle = null;
    let outcome: UpdateCheckOutcome;
    try {
      outcome = await check();
    } catch {
      outcome = "failed";
    }
    failures = outcome === "failed" ? failures + 1 : 0;
    schedule(nextUpdateCheckDelay(failures));
  };

  void run();

  return () => {
    stopped = true;
    if (handle !== null) timers.clearTimeout(handle);
    handle = null;
  };
}
