import type { SliceClause } from "./types";

export const FORGE_MENTION_KINDS = [
  "replay-group",
  "replay-tab",
  "artifact",
  "organizer-folder",
  "organizer-request",
  "fuzz-tab",
  "fuzz-result",
  "flow",
  "history-slice",
  "forge-chat",
] as const;

export type ForgeMentionKind = (typeof FORGE_MENTION_KINDS)[number];

export type ForgeMentionOption = {
  kind: ForgeMentionKind;
  id: string;
  label: string;
  category: string;
  detail: string;
};

export type ForgeMentionRef = {
  kind: ForgeMentionKind;
  id: string;
  label: string;
};

export type ForgeMentionPart =
  | { type: "text"; text: string }
  | ({ type: "mention" } & ForgeMentionRef);

export const FORGE_MENTION_BODY_CHARS = 48_000;

export const FORGE_MENTION_MESSAGE_CHARS = 96_000;

const MENTION_CATEGORIES = [
  "Replay group",
  "Replay tab",
  "Artifact",
  "Organizer folder",
  "Organizer request",
  "Fuzz tab",
  "Fuzz result",
  "Flow",
  "History slice",
  "Forge chat",
] as const;

const TOKEN_START = "\uE000";
const TOKEN_SEP = "\uE001";
const TOKEN_END = "\uE002";
const KIND_PATTERN = FORGE_MENTION_KINDS.join("|");
const TOKEN_SOURCE = `${TOKEN_START}(${KIND_PATTERN})${TOKEN_SEP}([^${TOKEN_SEP}${TOKEN_END}]*)${TOKEN_SEP}([^${TOKEN_END}]*)${TOKEN_END}`;

export function mentionKey(kind: ForgeMentionKind, id: string): string {
  return `${kind}:${id}`;
}

export function mentionToken(ref: ForgeMentionRef): string {
  const kind = ref.kind;
  const id = encodeURIComponent(cleanTokenPart(ref.id));
  const label = encodeURIComponent(cleanLabel(ref.label));
  return `${TOKEN_START}${kind}${TOKEN_SEP}${id}${TOKEN_SEP}${label}${TOKEN_END}`;
}

export function mentionParts(value: string): ForgeMentionPart[] {
  const pattern = new RegExp(TOKEN_SOURCE, "g");
  const parts: ForgeMentionPart[] = [];
  let cursor = 0;
  for (const match of value.matchAll(pattern)) {
    const index = match.index ?? 0;
    if (index > cursor) parts.push({ type: "text", text: value.slice(cursor, index) });
    const kind = match[1];
    if (!isMentionKind(kind)) {
      parts.push({ type: "text", text: match[0] });
    } else {
      parts.push({
        type: "mention",
        kind,
        id: decodeTokenPart(match[2] ?? ""),
        label: cleanLabel(decodeTokenPart(match[3] ?? "")),
      });
    }
    cursor = index + match[0].length;
  }
  if (cursor < value.length) parts.push({ type: "text", text: value.slice(cursor) });
  return parts;
}

export function mentionDisplayText(value: string): string {
  return mentionParts(value)
    .map((part) => (part.type === "text" ? part.text : `@${part.label}`))
    .join("");
}

export function renderMentionHtml(value: string): string {
  return mentionParts(value)
    .map((part) => {
      if (part.type === "text") return escapeHtml(part.text).replace(/\n/g, "<br>");
      return `<span class="forge-mention">@${escapeHtml(part.label)}</span>`;
    })
    .join("");
}

export function mentionRefs(value: string): ForgeMentionRef[] {
  return mentionParts(value).flatMap((part) =>
    part.type === "mention" ? [{ kind: part.kind, id: part.id, label: part.label }] : [],
  );
}

export function mentionQueryAt(value: string, caret: number): { start: number; query: string } | null {
  const safeCaret = Math.max(0, Math.min(caret, value.length));
  const before = value.slice(0, safeCaret);
  const match = /(^|\s)@([^\n]*)$/.exec(before);
  if (!match) return null;
  const query = match[2] ?? "";
  if (query.includes(TOKEN_START) || query.includes(TOKEN_END)) return null;
  return { start: before.length - query.length - 1, query };
}

export function filterForgeMentions(
  options: readonly ForgeMentionOption[],
  query: string,
): { matches: ForgeMentionOption[]; total: number; truncated: boolean } {
  const needle = query.trim().toLocaleLowerCase();
  if (!needle) {
    const perCategory = new Map<string, ForgeMentionOption[]>();
    for (const option of options) {
      const list = perCategory.get(option.category) ?? [];
      list.push(option);
      perCategory.set(option.category, list);
    }
    const matches: ForgeMentionOption[] = [];
    for (const list of perCategory.values()) matches.push(...list.slice(0, 8));
    return { matches, total: options.length, truncated: matches.length < options.length };
  }
  const matched = options.filter((option) =>
    `${option.label} ${option.detail} ${option.category}`.toLocaleLowerCase().includes(needle),
  );
  return { matches: matched.slice(0, 50), total: matched.length, truncated: matched.length > 50 };
}

export function insertMention(
  draft: string,
  start: number,
  end: number,
  option: ForgeMentionOption,
): { draft: string; caret: number } {
  const boundedStart = Math.max(0, Math.min(start, draft.length));
  const boundedEnd = Math.max(boundedStart, Math.min(end, draft.length));
  const token = mentionToken(option);
  const after = draft.slice(boundedEnd);
  const spacer = after.startsWith(" ") || after.startsWith("\n") ? "" : " ";
  const next = `${draft.slice(0, boundedStart)}${token}${spacer}${after}`;
  return { draft: next, caret: boundedStart + token.length + spacer.length };
}

export function composeMentionMessage(draft: string, bodies: Readonly<Record<string, string>>): string {
  const visible = mentionDisplayText(draft).trim();
  const refs = uniqueMentionRefs(mentionRefs(draft));
  if (!refs.length) return visible;
  const blocks = refs.map((ref) => {
    const body = bodies[mentionKey(ref.kind, ref.id)] ?? "Unavailable: this item could not be read.";
    return `[@${ref.label}]\n${body}`;
  });
  let attachments = blocks.join("\n\n");
  if (attachments.length > FORGE_MENTION_MESSAGE_CHARS) {
    attachments = `${attachments.slice(0, FORGE_MENTION_MESSAGE_CHARS)}\n[attachments truncated]`;
  }
  return `${visible}\n\n<forge-attachments>\n${attachments}\n</forge-attachments>`;
}

export function orderForgeMentions(options: readonly ForgeMentionOption[]): ForgeMentionOption[] {
  const seen = new Set<string>();
  const unique = options.filter((option) => {
    const key = mentionKey(option.kind, option.id);
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
  return unique.sort((left, right) => {
    const category = categoryOrder(left.category) - categoryOrder(right.category);
    if (category !== 0) return category;
    const label = left.label.localeCompare(right.label, undefined, { sensitivity: "base", numeric: true });
    if (label !== 0) return label;
    return left.detail.localeCompare(right.detail, undefined, { sensitivity: "base", numeric: true });
  });
}

export function clipMentionText(value: string, limit = FORGE_MENTION_BODY_CHARS): string {
  if (value.length <= limit) return value;
  return `${value.slice(0, limit)}\n[truncated]`;
}

export function describeSliceClauses(clauses: readonly SliceClause[]): string {
  if (!clauses.length) return "(none)";
  return clauses
    .map((clause) => {
      const sense = clause.negated ? "is not" : "is";
      switch (clause.predicate.kind) {
        case "host":
          return `${sense} ${clause.predicate.mode} host ${clause.predicate.value}`;
        case "method":
          return `${sense} method ${clause.predicate.methods.join("/")}`;
        case "status":
          return `${sense} status ${[...clause.predicate.codes, ...clause.predicate.classes.map((klass) => `${klass}xx`)].join(", ")}`;
        case "substring":
          return `${sense} ${clause.predicate.location} containing ${clause.predicate.value}`;
        case "header":
          return `${sense} ${clause.predicate.location} header ${clause.predicate.name}${clause.predicate.value ? `=${clause.predicate.value}` : ""}`;
        default:
          return sense;
      }
    })
    .join("\n");
}

export function formatHistorySliceMention(input: {
  name: string;
  paused: boolean;
  matchCount: number;
  clauses: readonly SliceClause[];
  entries: readonly { method: string; url: string; status: number; length: number; mimeType: string; durationMs: number; timestamp: string }[];
  exchanges: readonly { title: string; request: string; response: string }[];
}): string {
  const lines = [
    `History slice: ${input.name}`,
    `State: ${input.paused ? "paused" : "running"}`,
    `Tagged entries: ${input.matchCount}`,
    "Clauses:",
    describeSliceClauses(input.clauses),
    "",
    input.entries.length
      ? `Latest tagged entries (${input.entries.length} shown):`
      : "No tagged history entries were found. A slice tags traffic captured after it starts.",
  ];
  for (const entry of input.entries) {
    lines.push(
      `${entry.method} ${entry.url} ${entry.status} ${entry.length}B ${entry.durationMs}ms ${entry.mimeType} ${entry.timestamp}`,
    );
  }
  for (const exchange of input.exchanges) {
    lines.push("", exchange.title, "Request:", clipMentionText(exchange.request.trim() || "(empty)", 8_000), "Response:", clipMentionText(exchange.response.trim() || "(empty)", 8_000));
  }
  return clipMentionText(lines.join("\n"));
}

function uniqueMentionRefs(refs: readonly ForgeMentionRef[]): ForgeMentionRef[] {
  const seen = new Set<string>();
  const unique: ForgeMentionRef[] = [];
  for (const ref of refs) {
    const key = mentionKey(ref.kind, ref.id);
    if (seen.has(key)) continue;
    seen.add(key);
    unique.push(ref);
  }
  return unique;
}

function categoryOrder(category: string): number {
  const index = MENTION_CATEGORIES.indexOf(category as (typeof MENTION_CATEGORIES)[number]);
  return index === -1 ? MENTION_CATEGORIES.length : index;
}

function isMentionKind(value: string): value is ForgeMentionKind {
  return (FORGE_MENTION_KINDS as readonly string[]).includes(value);
}

function cleanTokenPart(value: string): string {
  return value.replace(/[\uE000-\uE002]/g, "");
}

export function cleanMentionLabel(value: string): string {
  return cleanLabel(value);
}

function cleanLabel(value: string): string {
  const cleaned = cleanTokenPart(value).replace(/\s+/g, " ").trim();
  return cleaned || "Untitled";
}

function decodeTokenPart(value: string): string {
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}

function escapeHtml(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}
