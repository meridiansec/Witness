import type { HistoryEntry } from "$lib/types";

const CAPTURED_AT = "2026-01-05T12:00:00.000Z";

let nextSequence = 1;

/**
 * A captured GET request with a 200 response. Host and path are derived from `url`;
 * pass `overrides` for the fields a test is about.
 */
export function historyEntry(url: string, overrides: Partial<HistoryEntry> = {}): HistoryEntry {
  const parsed = new URL(url);
  const sequence = nextSequence++;
  return {
    sequence,
    id: `entry-${sequence}`,
    url,
    method: "GET",
    host: parsed.host,
    path: parsed.pathname + parsed.search,
    status: 200,
    length: 0,
    mimeType: "text/html",
    durationMs: 0,
    timestamp: CAPTURED_AT,
    scoped: true,
    ...overrides,
  };
}
