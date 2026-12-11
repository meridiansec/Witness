export const ORGANIZER_REPLAY_PAGE_MAX = 100;

export type OrganizerReplayGroup =
  | { kind: "none" }
  | { kind: "new"; name: string; color?: string; collapsed: boolean }
  | { kind: "existing"; groupId: string };

export type OrganizerReplayOpen =
  | { mode: "ids"; ids: string[]; group: OrganizerReplayGroup }
  | { mode: "filter"; offset: number; limit: number; group: OrganizerReplayGroup };

const FILTER_KEYS = ["search", "folderId", "stageId", "tag"] as const;

export function resolveOrganizerReplayOpen(input: Record<string, unknown>): OrganizerReplayOpen {
  const group = resolveOrganizerReplayGroup(input);
  if (hasOwn(input, "itemIds")) {
    const raw = stringList(input.itemIds, "itemIds");
    const ids = uniqueIds(raw);
    if (!raw.length || raw.length > ORGANIZER_REPLAY_PAGE_MAX || !ids.length) {
      throw new Error(`itemIds must contain 1 to ${ORGANIZER_REPLAY_PAGE_MAX} ids`);
    }
    return { mode: "ids", ids, group };
  }
  if (FILTER_KEYS.some((key) => hasOwn(input, key))) {
    const offset = optionalInteger(input, "offset") ?? 0;
    if (offset < 0) throw new Error("offset must be at least 0");
    const limit = optionalInteger(input, "limit") ?? ORGANIZER_REPLAY_PAGE_MAX;
    if (limit < 1 || limit > ORGANIZER_REPLAY_PAGE_MAX) {
      throw new Error(`limit must be from 1 to ${ORGANIZER_REPLAY_PAGE_MAX}`);
    }
    return { mode: "filter", offset, limit, group };
  }
  const itemId = optionalString(input, "itemId")?.trim() ?? "";
  if (!itemId) throw new Error("Pass itemId, itemIds, or an Organizer filter such as folderId, stageId, tag, or search");
  return { mode: "ids", ids: [itemId], group };
}

export function pageOrganizerReplay<T>(items: readonly T[], offset: number, limit: number): {
  page: T[];
  matched: number;
  nextOffset: number;
  remaining: number;
} {
  const page = items.slice(offset, offset + limit);
  const nextOffset = offset + page.length;
  return {
    page,
    matched: items.length,
    nextOffset,
    remaining: Math.max(0, items.length - nextOffset),
  };
}

function resolveOrganizerReplayGroup(input: Record<string, unknown>): OrganizerReplayGroup {
  const hasName = hasOwn(input, "groupName");
  const hasId = hasOwn(input, "groupId");
  if (hasName && hasId) throw new Error("Pass groupName or groupId, not both");
  if (hasId) {
    const groupId = optionalString(input, "groupId")?.trim() ?? "";
    if (!groupId) throw new Error("groupId must be a non-empty string");
    return { kind: "existing", groupId };
  }
  if (hasName) {
    const name = optionalString(input, "groupName")?.trim() ?? "";
    if (!name) throw new Error("Enter a name for this tab group");
    const color = hasOwn(input, "groupColor") ? optionalString(input, "groupColor") : undefined;
    return { kind: "new", name, color, collapsed: optionalBoolean(input, "groupCollapsed") ?? false };
  }
  if (hasOwn(input, "groupColor") || hasOwn(input, "groupCollapsed")) {
    throw new Error("groupColor and groupCollapsed require groupName");
  }
  return { kind: "none" };
}

function hasOwn(input: Record<string, unknown>, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(input, key);
}

function optionalString(input: Record<string, unknown>, key: string): string | undefined {
  if (!hasOwn(input, key) || input[key] === undefined || input[key] === null) return undefined;
  if (typeof input[key] !== "string") throw new Error(`${key} must be a string`);
  return input[key] as string;
}

function optionalInteger(input: Record<string, unknown>, key: string): number | undefined {
  if (!hasOwn(input, key) || input[key] === undefined || input[key] === null) return undefined;
  const value = input[key];
  if (typeof value !== "number" || !Number.isSafeInteger(value)) throw new Error(`${key} must be an integer`);
  return value;
}

function optionalBoolean(input: Record<string, unknown>, key: string): boolean | undefined {
  if (!hasOwn(input, key) || input[key] === undefined || input[key] === null) return undefined;
  if (typeof input[key] !== "boolean") throw new Error(`${key} must be a boolean`);
  return input[key] as boolean;
}

function stringList(value: unknown, key: string): string[] {
  if (!Array.isArray(value) || value.some((item) => typeof item !== "string")) {
    throw new Error(`${key} must be an array of strings`);
  }
  return value;
}

function uniqueIds(ids: string[]): string[] {
  const seen = new Set<string>();
  const unique: string[] = [];
  for (const id of ids) {
    const trimmed = id.trim();
    if (!trimmed || seen.has(trimmed)) continue;
    seen.add(trimmed);
    unique.push(trimmed);
  }
  return unique;
}
