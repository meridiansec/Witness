export const HISTORY_PAGE_SIZE = 500;

export const HISTORY_HIDDEN_TRIM_MS = 2 * 60_000;

export const SITE_MAP_HIDDEN_TRIM_MS = 60_000;

export function hiddenHistoryTrimDelay(lastShown: "History" | "Site Map"): number {
  return lastShown === "Site Map" ? SITE_MAP_HIDDEN_TRIM_MS : HISTORY_HIDDEN_TRIM_MS;
}

export function showsHistoryRows(tab: string): boolean {
  return tab === "History" || tab === "Site Map";
}

export type TrimmedHistoryRows<T> = {
  rows: T[];
  selectedIds: string[];
  hasMore: boolean;
};

export function trimHistoryRows<T extends { id: string }>(
  rows: readonly T[],
  selectedIds: readonly string[],
  pageSize = HISTORY_PAGE_SIZE,
): TrimmedHistoryRows<T> | null {
  if (rows.length <= pageSize) return null;
  const kept = rows.slice(0, pageSize);
  const keptIds = new Set(kept.map((row) => row.id));
  return {
    rows: kept,
    selectedIds: selectedIds.filter((id) => keptIds.has(id)),
    hasMore: true,
  };
}

export type HistoryRefresh = "merge" | "reload";

export const HISTORY_MERGE_DELAY_MS = 200;

export const HISTORY_RELOAD_DELAY_MS = 1_000;

export const HISTORY_MERGE_PAGE_SIZE = 200;

export const HISTORY_MERGE_MAX_ROWS = 2_000;

export const HISTORY_RELOAD_CHUNK = 2_500;

export function combineHistoryRefresh(current: HistoryRefresh | null, next: HistoryRefresh): HistoryRefresh {
  return current === "reload" || next === "reload" ? "reload" : "merge";
}

export function historyRefreshDelay(kind: HistoryRefresh): number {
  return kind === "reload" ? HISTORY_RELOAD_DELAY_MS : HISTORY_MERGE_DELAY_MS;
}

export function historyOrderIsNewestFirst(filter: { sortBy?: string | null; sortDescending: boolean }): boolean {
  return filter.sortDescending && (!filter.sortBy || filter.sortBy === "timestamp");
}

export function dedupeHistoryRows<T extends { id: string }>(rows: readonly T[]): T[] {
  const seen = new Set<string>();
  const kept: T[] = [];
  for (const row of rows) {
    if (seen.has(row.id)) continue;
    seen.add(row.id);
    kept.push(row);
  }
  return kept;
}

export function mergeHistoryPrefix<T extends { id: string }>(
  loaded: readonly T[],
  prefix: readonly T[],
  prefixComplete: boolean,
): T[] | null {
  if (prefixComplete) return dedupeHistoryRows(prefix);
  const prefixIds = new Set(prefix.map((row) => row.id));
  let last = -1;
  for (let index = loaded.length - 1; index >= 0; index -= 1) {
    if (prefixIds.has(loaded[index].id)) {
      last = index;
      break;
    }
  }
  if (last < 0) return loaded.length ? null : dedupeHistoryRows(prefix);
  const rest = loaded.slice(last + 1).filter((row) => !prefixIds.has(row.id));
  return dedupeHistoryRows([...prefix, ...rest]);
}

export function historyReloadChunks(count: number, chunk = HISTORY_RELOAD_CHUNK): Array<{ offset: number; limit: number }> {
  const total = Math.max(count, HISTORY_PAGE_SIZE);
  const chunks: Array<{ offset: number; limit: number }> = [];
  for (let offset = 0; offset < total; offset += chunk) chunks.push({ offset, limit: Math.min(chunk, total - offset) });
  return chunks;
}

export function keepLoadedHistorySelection(rows: readonly { id: string }[], selectedIds: readonly string[]): string[] {
  if (!selectedIds.length) return [];
  const ids = new Set(rows.map((row) => row.id));
  return selectedIds.filter((id) => ids.has(id));
}

export type HistoryScrollAnchor = { id: string; offset: number };

export function historyScrollAnchor(
  rows: readonly { id: string }[],
  scrollTop: number,
  rowHeight: number,
): HistoryScrollAnchor | null {
  if (scrollTop <= 0 || !rows.length || rowHeight <= 0) return null;
  const index = Math.min(rows.length - 1, Math.floor(scrollTop / rowHeight));
  return { id: rows[index].id, offset: scrollTop - index * rowHeight };
}

export function historyAnchorScrollTop(
  rows: readonly { id: string }[],
  anchor: HistoryScrollAnchor,
  rowHeight: number,
): number | null {
  const index = rows.findIndex((row) => row.id === anchor.id);
  if (index < 0) return null;
  return index * rowHeight + Math.min(Math.max(0, anchor.offset), rowHeight - 1);
}
