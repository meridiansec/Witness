import { derived, get, writable } from "svelte/store";
import { commands, isTauri } from "$lib/api";

/** Keep in sync with `ANNOUNCEMENTS_URL` in `src-tauri/src/ui_bridge/mod.rs`. */
export const ANNOUNCEMENTS_URL =
  "https://meridiansecuritylabs.com/witness/public/in-app-announcements";
export const ANNOUNCEMENTS_LOOKBACK_MS = 48 * 60 * 60 * 1000;
export const ANNOUNCEMENTS_READ_KEY = "witness.announcements.read";

const MONTHS: Record<string, number> = {
  january: 0,
  february: 1,
  march: 2,
  april: 3,
  may: 4,
  june: 5,
  july: 6,
  august: 7,
  september: 8,
  october: 9,
  november: 10,
  december: 11,
};

export type Announcement = {
  /** Stable key: the `id` field when given, otherwise derived from date and title. */
  id: string;
  title: string;
  date: Date | null;
  dateLabel: string;
  type: string;
  priority: string;
  /** Markdown body, rendered with `renderForgeMarkdown`. */
  body: string;
};

type AnnouncementCache = {
  fetchedAt: number;
  items: Announcement[];
};

let cache: AnnouncementCache | null = null;
let inflight: Promise<Announcement[]> | null = null;
const CACHE_MS = 60_000;

/**
 * Parse an announcement date as local noon.
 * @description Accepts `12 December 2026` or `2026-12-12`. Used as the
 * announcement timestamp for recency checks.
 * @param label - Date field from the announcement document
 * @returns Date at local noon, or null when the label is not a recognised date
 * @example
 * ```typescript
 * parseAnnouncementDate("10 December 2026");
 * ```
 * @since 1.0.0
 * @author Witness Team
 */
export function parseAnnouncementDate(label: string): Date | null {
  const text = label.trim();
  let year: number;
  let month: number | undefined;
  let day: number;
  const iso = /^(\d{4})-(\d{2})-(\d{2})$/.exec(text);
  const long = /^(\d{1,2})\s+([A-Za-z]+)\s+(\d{4})$/.exec(text);
  if (iso) {
    year = Number(iso[1]);
    month = Number(iso[2]) - 1;
    day = Number(iso[3]);
  } else if (long) {
    day = Number(long[1]);
    month = MONTHS[long[2].toLowerCase()];
    year = Number(long[3]);
  } else {
    return null;
  }
  if (month === undefined || month < 0 || month > 11 || day < 1 || day > 31) return null;
  const date = new Date(year, month, day, 12, 0, 0, 0);
  if (date.getFullYear() !== year || date.getMonth() !== month || date.getDate() !== day) {
    return null;
  }
  return date;
}

const DELIMITER = /^\s*\+\+\+\s*$/;
const FENCE = /^\s{0,3}(`{3,}|~{3,})/;

/**
 * Split the announcements document into entries.
 * @description Each entry opens with a `+++` header holding `key: value`
 * lines (`title` is required; `date`, `type`, `priority` and `id` are
 * optional), closed by another `+++`. Everything after it, up to the next
 * header, is the Markdown body, so bodies may use headings, `---` rules,
 * lists, tables and code blocks freely. A `+++` line inside a code fence is
 * treated as body text.
 * @param document - Raw document from the announcements URL
 * @returns Parsed announcements in document order
 * @example
 * ```typescript
 * parseAnnouncements("+++\\ntitle: Hello\\ndate: 10 December 2026\\n+++\\n\\nBody");
 * ```
 * @since 1.0.0
 * @author Witness Team
 */
export function parseAnnouncements(document: string): Announcement[] {
  const lines = document.replace(/\r\n?/g, "\n").split("\n");
  const items: Announcement[] = [];
  const seen = new Set<string>();
  let index = 0;
  while (index < lines.length && !DELIMITER.test(lines[index])) index += 1;
  while (index < lines.length) {
    // `lines[index]` is an opening `+++`.
    index += 1;
    const fields: Record<string, string> = {};
    while (index < lines.length && !DELIMITER.test(lines[index])) {
      const field = /^\s*([A-Za-z][\w-]*)\s*:\s*(.*)$/.exec(lines[index]);
      if (field) fields[field[1].toLowerCase()] = field[2].trim();
      index += 1;
    }
    if (index >= lines.length) break; // Unclosed header.
    index += 1;
    const bodyLines: string[] = [];
    let fence: string | null = null;
    while (index < lines.length) {
      const line = lines[index];
      const marker = FENCE.exec(line)?.[1];
      if (fence) {
        if (marker && marker[0] === fence[0] && marker.length >= fence.length) fence = null;
      } else if (marker) {
        fence = marker;
      } else if (DELIMITER.test(line)) {
        break;
      }
      bodyLines.push(line);
      index += 1;
    }
    const title = fields.title ?? "";
    if (!title) continue;
    const dateLabel = fields.date ?? "";
    const baseId = fields.id || slugify(`${dateLabel} ${title}`);
    let id = baseId;
    for (let suffix = 2; seen.has(id); suffix += 1) id = `${baseId}-${suffix}`;
    seen.add(id);
    items.push({
      id,
      title,
      date: dateLabel ? parseAnnouncementDate(dateLabel) : null,
      dateLabel,
      type: fields.type ?? "",
      priority: fields.priority ?? "",
      body: bodyLines.join("\n").trim(),
    });
  }
  return items;
}

function slugify(value: string): string {
  return (
    value
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      .replace(/^-+|-+$/g, "") || "announcement"
  );
}

/**
 * Reconcile stored read ids with the current feed.
 * @description With no stored state (first run, or storage cleared), posts
 * that are undated or dated before the lookback window count as already read,
 * so only recent posts show as unread. Otherwise ids no longer in the feed are
 * dropped so the list stays bounded; an empty feed leaves the list alone.
 * @param items - Parsed announcements
 * @param stored - Previously stored read ids, or null when none are stored
 * @param now - Instant to compare against
 * @param windowMs - How far back a post still counts as new on first run
 * @returns Read ids to keep
 * @example
 * ```typescript
 * reconcileReadIds(items, null, new Date());
 * ```
 * @since 1.0.0
 * @author Witness Team
 */
export function reconcileReadIds(
  items: Announcement[],
  stored: readonly string[] | null,
  now: Date = new Date(),
  windowMs: number = ANNOUNCEMENTS_LOOKBACK_MS,
): string[] {
  if (stored === null) {
    const cutoff = now.getTime() - windowMs;
    return items
      .filter((item) => item.date === null || item.date.getTime() < cutoff)
      .map((item) => item.id);
  }
  if (items.length === 0) return [...stored];
  const present = new Set(items.map((item) => item.id));
  return stored.filter((id) => present.has(id));
}

/**
 * Ids of the announcements the user has not opened.
 * @description Nothing is unread until read state exists, which happens on
 * the first successful load.
 * @param items - Parsed announcements
 * @param readIds - Read ids, or null when read state is not set up yet
 * @returns Unread announcement ids, in feed order
 * @example
 * ```typescript
 * unreadIds(items, ["welcome"]);
 * ```
 * @since 1.0.0
 * @author Witness Team
 */
export function unreadIds(items: Announcement[], readIds: readonly string[] | null): string[] {
  if (readIds === null) return [];
  const read = new Set(readIds);
  return items.filter((item) => !read.has(item.id)).map((item) => item.id);
}

/**
 * The one unread announcement, when exactly one is unread.
 * @description Used to decide whether a project opens straight on a post
 * rather than on the Announcements list.
 * @param items - Parsed announcements
 * @param readIds - Read ids, or null when read state is not set up yet
 * @returns The sole unread id, or null when none or several are unread
 * @example
 * ```typescript
 * soleUnreadId(items, ["welcome"]);
 * ```
 * @since 1.0.0
 * @author Witness Team
 */
export function soleUnreadId(items: Announcement[], readIds: readonly string[] | null): string | null {
  const unread = unreadIds(items, readIds);
  return unread.length === 1 ? unread[0] : null;
}

/** Last loaded announcements, for components that show unread dots. */
export const announcementItems = writable<Announcement[]>([]);
/** Ids of opened announcements; null until the first successful load sets it up. */
export const readAnnouncementIds = writable<string[] | null>(readStoredIds());
/** Ids of announcements the user has not opened yet. */
export const unreadAnnouncementIds = derived(
  [announcementItems, readAnnouncementIds],
  ([items, readIds]) => unreadIds(items, readIds),
);

function readStoredIds(): string[] | null {
  try {
    if (typeof localStorage === "undefined") return null;
    const raw = localStorage.getItem(ANNOUNCEMENTS_READ_KEY);
    if (raw === null) return null;
    const parsed: unknown = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.filter((id): id is string => typeof id === "string") : null;
  } catch {
    return null;
  }
}

function storeReadIds(ids: string[]): void {
  readAnnouncementIds.set(ids);
  try {
    localStorage.setItem(ANNOUNCEMENTS_READ_KEY, JSON.stringify(ids));
  } catch {
  }
}

// Keep other windows in step when one marks a post as read.
if (typeof window !== "undefined") {
  window.addEventListener("storage", (event) => {
    if (event.key === ANNOUNCEMENTS_READ_KEY) readAnnouncementIds.set(readStoredIds());
  });
}

function syncReadState(items: Announcement[]): void {
  const current = get(readAnnouncementIds);
  const next = reconcileReadIds(items, current);
  if (current === null || next.length !== current.length) storeReadIds(next);
}

/**
 * Record that the user opened an announcement.
 * @description Persists on this machine and clears its unread dot.
 * @param id - Announcement id
 * @returns void
 * @example
 * ```typescript
 * markAnnouncementRead("welcome");
 * ```
 * @since 1.0.0
 * @author Witness Team
 */
export function markAnnouncementRead(id: string): void {
  const current = get(readAnnouncementIds) ?? [];
  if (current.includes(id)) return;
  storeReadIds([...current, id]);
}

/**
 * Whether any of the given announcements is unread.
 * @description Used to decide whether a project opens on Announcements.
 * @param items - Parsed announcements
 * @returns True when at least one post has not been opened
 * @example
 * ```typescript
 * hasUnreadAnnouncements(items);
 * ```
 * @since 1.0.0
 * @author Witness Team
 */
export function hasUnreadAnnouncements(items: Announcement[]): boolean {
  return unreadIds(items, get(readAnnouncementIds)).length > 0;
}

/**
 * The one unread announcement among the given posts, using stored read state.
 * @description Used to open a project straight on that post.
 * @param items - Parsed announcements
 * @returns The sole unread id, or null when none or several are unread
 * @example
 * ```typescript
 * soleUnreadAnnouncementId(items);
 * ```
 * @since 1.0.0
 * @author Witness Team
 */
export function soleUnreadAnnouncementId(items: Announcement[]): string | null {
  return soleUnreadId(items, get(readAnnouncementIds));
}

/**
 * Fetch and parse the in-app announcements document.
 * @description Results are cached briefly, and concurrent callers share one
 * in-flight request, so the launcher preload, the project-open check and
 * Settings never fetch twice.
 * @param options - Optional force refresh and fetch implementation
 * @returns Parsed announcements
 * @throws {Error} When the document cannot be retrieved
 * @example
 * ```typescript
 * const items = await loadAnnouncements();
 * ```
 * @since 1.0.0
 * @author Witness Team
 */
export async function loadAnnouncements(options?: {
  force?: boolean;
  fetchImpl?: typeof fetch;
}): Promise<Announcement[]> {
  if (!options?.force && cache && Date.now() - cache.fetchedAt < CACHE_MS) {
    return cache.items;
  }
  if (!options?.force && inflight) return inflight;
  const fetchImpl = options?.fetchImpl;
  const request = (async () => {
    const text = fetchImpl || !isTauri()
      ? await fetchDocument(fetchImpl ?? fetch)
      : await fetchDocumentNatively();
    const items = parseAnnouncements(text);
    cache = { fetchedAt: Date.now(), items };
    syncReadState(items);
    announcementItems.set(items);
    return items;
  })();
  inflight = request;
  try {
    return await request;
  } finally {
    if (inflight === request) inflight = null;
  }
}

async function fetchDocument(fetchFn: typeof fetch): Promise<string> {
  const response = await fetchFn(ANNOUNCEMENTS_URL, { cache: "no-store" });
  if (!response.ok) {
    throw new Error(`Announcements could not be loaded (${response.status})`);
  }
  return response.text();
}

// The site sends no CORS headers, so the webview's fetch is blocked
// ("Load failed"). The Rust side fetches it instead.
async function fetchDocumentNatively(): Promise<string> {
  try {
    return await commands.fetchAnnouncements();
  } catch (reason) {
    throw reason instanceof Error ? reason : new Error(String(reason));
  }
}

/**
 * Start fetching announcements in the background.
 * @description Called from the launcher so the data is ready by the time a
 * project opens. Failures are ignored; later loads retry.
 * @returns void
 * @example
 * ```typescript
 * preloadAnnouncements();
 * ```
 * @since 1.0.0
 * @author Witness Team
 */
export function preloadAnnouncements(): void {
  void loadAnnouncements().catch(() => undefined);
}

/**
 * Last successfully fetched announcements, regardless of age.
 * @description Lets callers render or decide instantly without waiting on the network.
 * @returns Cached announcements, or null when nothing has loaded yet
 * @example
 * ```typescript
 * const items = peekAnnouncements() ?? [];
 * ```
 * @since 1.0.0
 * @author Witness Team
 */
export function peekAnnouncements(): Announcement[] | null {
  return cache?.items ?? null;
}

/**
 * Drop the in-memory announcements cache. Used by tests.
 * @description Clears the last successful fetch so the next load hits the network.
 * @returns void
 * @example
 * ```typescript
 * resetAnnouncementCache();
 * ```
 * @since 1.0.0
 * @author Witness Team
 */
export function resetAnnouncementCache(): void {
  cache = null;
  inflight = null;
  announcementItems.set([]);
}
