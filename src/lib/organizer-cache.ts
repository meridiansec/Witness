import type { OrganizerBundle, OrganizerItem } from "./types";

export const ORGANIZER_BODY_CACHE_SIZE = 12;
export const ORGANIZER_BODY_IDLE_MS = 5 * 60 * 1000;

export type OrganizerEntryStamp = { id: string; updatedAt: string; folderId: string | null };

export function organizerNeighbourIds(items: readonly { id: string }[], id: string): string[] {
  const index = items.findIndex((item) => item.id === id);
  if (index < 0) return [];
  const ids: string[] = [];
  const next = items[index + 1];
  const previous = items[index - 1];
  if (next) ids.push(next.id);
  if (previous && previous.id !== next?.id) ids.push(previous.id);
  return ids;
}

export function isCachedOrganizerEntryCurrent(
  cached: OrganizerEntryStamp,
  listed: OrganizerEntryStamp | undefined,
  dirty: boolean,
): boolean {
  if (dirty || !listed) return false;
  return listed.updatedAt === cached.updatedAt && listed.folderId === cached.folderId;
}

export function staleOrganizerEntryIds(
  cached: Iterable<OrganizerEntryStamp>,
  listed: readonly OrganizerEntryStamp[],
): string[] {
  const byId = new Map(listed.map((item) => [item.id, item]));
  const stale: string[] = [];
  for (const entry of cached) {
    if (!isCachedOrganizerEntryCurrent(entry, byId.get(entry.id), false)) stale.push(entry.id);
  }
  return stale;
}

export type OrganizerWarmup = { revision: number; bundle: OrganizerBundle; item: OrganizerItem | null };

export function usableOrganizerWarmup(warmup: OrganizerWarmup | null | undefined, revision: number): OrganizerWarmup | null {
  return warmup && warmup.revision === revision ? warmup : null;
}

export function organizerWarmupEntryId(selectedItemId: string | null | undefined, items: readonly { id: string }[]): string | null {
  if (!selectedItemId) return null;
  return items.some((item) => item.id === selectedItemId) ? selectedItemId : null;
}
