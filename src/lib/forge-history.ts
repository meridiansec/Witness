import { splitHttpMessage } from "$lib/http-message";
import type { HistoryFilter, HistoryHeaderFilter, HistorySubstringFilter } from "$lib/types";

export const HISTORY_MIME_TYPES = ["text/html", "application/json", "xml", "javascript", "text/css", "image/"] as const;

export const HISTORY_SORT_COLUMNS = ["timestamp", "method", "host", "path", "status", "length", "mimeType", "durationMs"] as const;

export const HISTORY_SEARCH_SURFACES = ["url", "path", "host", "requestHeaders", "responseHeaders", "requestBody", "responseBody"] as const;

export const HISTORY_SLICE_MODES = ["all", "any"] as const;
export const HISTORY_HOST_MODES = ["exact", "domain", "subdomain"] as const;
export const HISTORY_HEADER_SIDES = ["request", "response", "either"] as const;
export const HISTORY_SUBSTRING_SIDES = ["request", "response"] as const;
export const HISTORY_TITLE_SOURCES = ["url", "methodPath", "hostPath"] as const;

export const HISTORY_READ_PARTS = ["headers", "body", "both"] as const;
export const HISTORY_EXTRACTS = ["query", "cookies", "headers"] as const;

const TEXT_DEFAULT = 32_768;
const TEXT_MAX = 200_000;
const DIFF_LINE_CAP = 400;

export type HistoryReadPart = (typeof HISTORY_READ_PARTS)[number];
export type HistoryExtract = (typeof HISTORY_EXTRACTS)[number];

export type HistoryView = {
  part: HistoryReadPart;
  textOffset: number;
  maxBytes: number;
  extract: HistoryExtract[];
  jsonPointers: string[];
};

export function historySearchFilter(args: Record<string, unknown>): HistoryFilter {
  const slices = optionalStringList(args, "slices").map((name) => name.trim()).filter(Boolean);
  if (slices.length > 12) throw new Error("slices accepts at most 12 names");
  return {
    search: optionalText(args, "search"),
    searchIn: optionalEnumList(args, "searchIn", HISTORY_SEARCH_SURFACES),
    host: optionalText(args, "host"),
    exactHost: optionalBoolean(args, "exactHost", false),
    path: optionalText(args, "path"),
    pathPrefix: optionalText(args, "pathPrefix"),
    pathExact: optionalText(args, "pathExact"),
    method: optionalMethod(args, "method"),
    methods: optionalMethods(args),
    extensions: optionalExtensions(args, "extensions"),
    excludeExtensions: optionalExtensions(args, "excludeExtensions"),
    statusMin: optionalBoundedInteger(args, "statusMin", 0, 999),
    statusMax: optionalBoundedInteger(args, "statusMax", 0, 999),
    statuses: optionalIntegerList(args, "statuses", 0, 999),
    mimeType: optionalEnum(args, "mimeType", HISTORY_MIME_TYPES),
    minLength: optionalBoundedInteger(args, "minLength", 0, Number.MAX_SAFE_INTEGER),
    maxLength: optionalBoundedInteger(args, "maxLength", 0, Number.MAX_SAFE_INTEGER),
    minDuration: optionalBoundedInteger(args, "minDuration", 0, Number.MAX_SAFE_INTEGER),
    maxDuration: optionalBoundedInteger(args, "maxDuration", 0, Number.MAX_SAFE_INTEGER),
    since: optionalText(args, "since"),
    until: optionalText(args, "until"),
    inScopeOnly: optionalBoolean(args, "inScopeOnly", false),
    slice: optionalText(args, "slice"),
    slices,
    sliceMode: optionalEnum(args, "sliceMode", HISTORY_SLICE_MODES),
    hostMode: optionalEnum(args, "hostMode", HISTORY_HOST_MODES),
    header: optionalHeader(args),
    substring: optionalSubstring(args),
    sortBy: optionalEnum(args, "sortBy", HISTORY_SORT_COLUMNS) ?? "timestamp",
    sortDescending: optionalBoolean(args, "sortDescending", true),
  };
}

export type HistoryTitleFrom = (typeof HISTORY_TITLE_SOURCES)[number];

export type HistorySaveOverride = {
  historyId: string;
  title: string | null;
  folderId: string | null;
  stageId: string | null;
  tags: string[] | null;
  notes: string | null;
  hasTitle: boolean;
  hasFolder: boolean;
  hasStage: boolean;
  hasTags: boolean;
  hasNotes: boolean;
};

export function historySaveOverrides(value: unknown): HistorySaveOverride[] {
  if (value === undefined || value === null) return [];
  if (!Array.isArray(value)) throw new Error("items must be an array");
  if (value.length > 500) throw new Error("items accepts at most 500 entries");
  return value.map((item, index) => {
    if (!item || typeof item !== "object" || Array.isArray(item)) throw new Error(`items[${index}] must be an object`);
    const record = item as Record<string, unknown>;
    const historyId = typeof record.historyId === "string" ? record.historyId.trim() : "";
    if (!historyId) throw new Error(`items[${index}].historyId is required`);
    const tags = Object.prototype.hasOwnProperty.call(record, "tags") ? stringList(record.tags, `items[${index}].tags`) : null;
    return {
      historyId,
      title: optionalOverrideText(record, "title"),
      folderId: optionalOverrideText(record, "folderId"),
      stageId: optionalOverrideText(record, "stageId"),
      tags,
      notes: Object.prototype.hasOwnProperty.call(record, "notes") && record.notes !== undefined ? requiredOverrideText(record.notes, `items[${index}].notes`) : null,
      hasTitle: Object.prototype.hasOwnProperty.call(record, "title") && record.title !== undefined && record.title !== null,
      hasFolder: Object.prototype.hasOwnProperty.call(record, "folderId") && record.folderId !== undefined,
      hasStage: Object.prototype.hasOwnProperty.call(record, "stageId") && record.stageId !== undefined,
      hasTags: tags !== null,
      hasNotes: Object.prototype.hasOwnProperty.call(record, "notes") && record.notes !== undefined,
    };
  });
}

export function explicitHistoryIds(historyIds: string[] | null, historyId: string | null, overrideIds: string[]): string[] | null {
  const source = historyIds ?? (historyId ? [historyId] : overrideIds.length ? overrideIds : null);
  if (!source) return null;
  const ids: string[] = [];
  const seen = new Set<string>();
  for (const id of source) {
    const trimmed = id.trim();
    if (!trimmed || seen.has(trimmed)) continue;
    seen.add(trimmed);
    ids.push(trimmed);
  }
  if (!ids.length || ids.length > 500) throw new Error("history ids must contain 1 to 500 values");
  return ids;
}

export function historyTitleFrom(value: unknown): HistoryTitleFrom {
  if (value === undefined || value === null || value === "") return "url";
  if (value === "url" || value === "methodPath" || value === "hostPath") return value;
  throw new Error("titleFrom must be url, methodPath, or hostPath");
}

export function historyOrganizerTitle(entry: { url: string; method: string; host: string; path: string }, titleFrom: HistoryTitleFrom): string {
  if (titleFrom === "methodPath") return `${entry.method} ${entry.path}`;
  if (titleFrom === "hostPath") return `${entry.host}${entry.path.startsWith("/") ? entry.path : `/${entry.path}`}`;
  return entry.url;
}

export function historyOrganizerTags(
  shared: string[],
  overrideTags: string[] | null,
  entryTags: string[],
  selectorSlices: string[],
  sliceMode: "all" | "any" | null,
  tagWithSlice: boolean,
): string[] {
  const tags = [...(overrideTags ?? shared)];
  if (tagWithSlice) {
    const extra = selectorSlices.length
      ? sliceMode === "any"
        ? entryTags.filter((tag) => selectorSlices.some((name) => name.toLocaleLowerCase() === tag.toLocaleLowerCase()))
        : selectorSlices
      : entryTags;
    tags.push(...extra);
  }
  const result: string[] = [];
  for (const tag of tags) {
    const trimmed = tag.trim();
    if (trimmed && !result.some((existing) => existing.toLocaleLowerCase() === trimmed.toLocaleLowerCase())) result.push(trimmed);
  }
  return result.slice(0, 32);
}

export function historyView(args: Record<string, unknown>, defaults?: Partial<HistoryView>): HistoryView {
  const part = optionalEnum(args, "part", HISTORY_READ_PARTS) ?? defaults?.part ?? "both";
  const textOffset = optionalBoundedInteger(args, "textOffset", 0, Number.MAX_SAFE_INTEGER) ?? defaults?.textOffset ?? 0;
  const maxBytes = optionalBoundedInteger(args, "maxBytes", 0, TEXT_MAX) ?? defaults?.maxBytes ?? TEXT_DEFAULT;
  return {
    part,
    textOffset,
    maxBytes,
    extract: optionalEnumList(args, "extract", HISTORY_EXTRACTS),
    jsonPointers: optionalStringList(args, "jsonPointers").map((pointer) => pointer.trim()).filter(Boolean),
  };
}

export function presentHistoryMessages(input: {
  url: string;
  request: string;
  response: string;
  view: HistoryView;
}): Record<string, unknown> {
  const requestText = messagePart(input.request, input.view.part);
  const responseText = messagePart(input.response, input.view.part);
  const request = sliceText(requestText, input.view.textOffset, input.view.maxBytes);
  const response = sliceText(responseText, input.view.textOffset, input.view.maxBytes);
  const presented: Record<string, unknown> = {
    request: request.text,
    response: response.text,
    requestTruncated: request.truncated,
    responseTruncated: response.truncated,
    requestLength: request.length,
    responseLength: response.length,
    part: input.view.part,
  };
  if (input.view.extract.includes("query")) presented.query = queryPairs(input.url);
  if (input.view.extract.includes("cookies")) {
    presented.cookies = {
      request: headerValues(input.request, "cookie").flatMap(splitCookie),
      response: headerValues(input.response, "set-cookie"),
    };
  }
  if (input.view.extract.includes("headers")) {
    presented.headers = {
      request: headerList(input.request),
      response: headerList(input.response),
    };
  }
  if (input.view.jsonPointers.length) {
    presented.json = {
      request: jsonValues(input.request, input.view.jsonPointers),
      response: jsonValues(input.response, input.view.jsonPointers),
    };
  }
  return presented;
}

export function historyCurl(url: string, method: string, request: string, maxBodyBytes = 65_536): { command: string; truncated: boolean } {
  const message = splitHttpMessage(request);
  const lines = message.head.split(/\r?\n/);
  const requestMethod = lines.shift()?.split(/\s+/)[0] || method || "GET";
  const quote = (value: string) => `'${value.replaceAll("'", `'\\''`)}'`;
  const parts = ["curl", "-X", quote(requestMethod), quote(url)];
  for (const header of lines) {
    if (header && !header.toLowerCase().startsWith("content-length:")) parts.push("-H", quote(header));
  }
  const body = message.body.length > maxBodyBytes ? message.body.slice(0, maxBodyBytes) : message.body;
  if (body) parts.push("--data-binary", quote(body));
  return { command: parts.join(" "), truncated: message.body.length > maxBodyBytes };
}

export function unifiedDiff(left: string, right: string, leftLabel: string, rightLabel: string): { diff: string; additions: number; deletions: number; truncated: boolean } {
  const leftLines = left.split(/\r?\n/);
  const rightLines = right.split(/\r?\n/);
  const truncated = leftLines.length > DIFF_LINE_CAP || rightLines.length > DIFF_LINE_CAP;
  const a = leftLines.slice(0, DIFF_LINE_CAP);
  const b = rightLines.slice(0, DIFF_LINE_CAP);
  const table = lcs(a, b);
  const lines = [`--- ${leftLabel}`, `+++ ${rightLabel}`];
  let additions = 0;
  let deletions = 0;
  let i = 0;
  let j = 0;
  while (i < a.length && j < b.length) {
    if (a[i] === b[j]) {
      lines.push(` ${a[i]}`);
      i += 1;
      j += 1;
    } else if (table[i + 1][j] >= table[i][j + 1]) {
      lines.push(`-${a[i]}`);
      deletions += 1;
      i += 1;
    } else {
      lines.push(`+${b[j]}`);
      additions += 1;
      j += 1;
    }
  }
  while (i < a.length) {
    lines.push(`-${a[i]}`);
    deletions += 1;
    i += 1;
  }
  while (j < b.length) {
    lines.push(`+${b[j]}`);
    additions += 1;
    j += 1;
  }
  if (truncated) lines.push(`# truncated after ${DIFF_LINE_CAP} lines on a side`);
  return { diff: lines.join("\n"), additions, deletions, truncated };
}

function lcs(a: string[], b: string[]): number[][] {
  const table = Array.from({ length: a.length + 1 }, () => new Array<number>(b.length + 1).fill(0));
  for (let i = a.length - 1; i >= 0; i -= 1) {
    for (let j = b.length - 1; j >= 0; j -= 1) {
      table[i][j] = a[i] === b[j] ? table[i + 1][j + 1] + 1 : Math.max(table[i + 1][j], table[i][j + 1]);
    }
  }
  return table;
}

function messagePart(raw: string, part: HistoryReadPart): string {
  if (part === "both") return raw;
  const message = splitHttpMessage(raw);
  return part === "headers" ? message.head : message.body;
}

function sliceText(value: string, offset: number, maxBytes: number): { text: string; truncated: boolean; length: number } {
  const start = Math.min(offset, value.length);
  const end = Math.min(value.length, start + maxBytes);
  return { text: value.slice(start, end), truncated: start > 0 || end < value.length, length: value.length };
}

function queryPairs(url: string): { name: string; value: string }[] {
  const query = url.split("?")[1];
  if (!query) return [];
  return query.split("&").filter(Boolean).map((pair) => {
    const index = pair.indexOf("=");
    const name = index < 0 ? pair : pair.slice(0, index);
    const value = index < 0 ? "" : pair.slice(index + 1);
    return { name: decodePiece(name), value: decodePiece(value) };
  });
}

function decodePiece(value: string): string {
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}

function headerValues(raw: string, name: string): string[] {
  const prefix = `${name.toLowerCase()}:`;
  return splitHttpMessage(raw).head.split(/\r?\n/).flatMap((line) => (
    line.toLowerCase().startsWith(prefix) ? [line.slice(prefix.length).trim()] : []
  ));
}

function headerList(raw: string): { name: string; value: string }[] {
  return splitHttpMessage(raw).head.split(/\r?\n/).slice(1).flatMap((line) => {
    const index = line.indexOf(":");
    if (index <= 0) return [];
    return [{ name: line.slice(0, index).trim(), value: line.slice(index + 1).trim().slice(0, 4_000) }];
  }).slice(0, 200);
}

function splitCookie(value: string): string[] {
  return value.split(";").map((part) => part.trim()).filter(Boolean);
}

function jsonValues(raw: string, pointers: string[]): Record<string, unknown>[] {
  const body = splitHttpMessage(raw).body;
  let parsed: unknown;
  let error: string | null = null;
  try {
    parsed = JSON.parse(body);
  } catch {
    error = "message body is not JSON";
  }
  return pointers.map((pointer) => {
    if (error) return { pointer, error };
    try {
      return { pointer, value: readJsonPointer(parsed, pointer) };
    } catch (reason) {
      return { pointer, error: reason instanceof Error ? reason.message : String(reason) };
    }
  });
}

function readJsonPointer(root: unknown, pointer: string): unknown {
  if (pointer === "") return root;
  if (!pointer.startsWith("/")) throw new Error("JSON path must be a JSON Pointer beginning with '/'");
  let current = root;
  for (const segment of pointer.slice(1).split("/").map((part) => part.replaceAll("~1", "/").replaceAll("~0", "~"))) {
    if (Array.isArray(current)) {
      if (!/^(0|[1-9]\d*)$/.test(segment)) throw new Error(`JSON path segment '${segment}' is not an array index`);
      const index = Number(segment);
      if (index >= current.length) throw new Error(`JSON path index '${segment}' does not exist`);
      current = current[index];
    } else if (current && typeof current === "object" && segment in (current as Record<string, unknown>)) {
      current = (current as Record<string, unknown>)[segment];
    } else {
      throw new Error(`JSON path segment '${segment}' does not exist`);
    }
  }
  return current;
}

function optionalHeader(args: Record<string, unknown>): HistoryHeaderFilter | null {
  if (!has(args, "header") || args.header === null) return null;
  if (!args.header || typeof args.header !== "object" || Array.isArray(args.header)) throw new Error("header must be an object");
  const header = args.header as Record<string, unknown>;
  const name = optionalText(header, "name");
  if (!name) throw new Error("header.name is required");
  return {
    name,
    value: optionalText(header, "value"),
    side: optionalEnum(header, "side", HISTORY_HEADER_SIDES),
  };
}

function optionalSubstring(args: Record<string, unknown>): HistorySubstringFilter | null {
  if (!has(args, "substring") || args.substring === null) return null;
  if (!args.substring || typeof args.substring !== "object" || Array.isArray(args.substring)) throw new Error("substring must be an object");
  const substring = args.substring as Record<string, unknown>;
  const value = optionalText(substring, "value");
  const side = optionalEnum(substring, "side", HISTORY_SUBSTRING_SIDES);
  if (!value || !side) throw new Error("substring needs a value and a side of request or response");
  return { value, side };
}

function optionalOverrideText(record: Record<string, unknown>, key: string): string | null {
  if (!Object.prototype.hasOwnProperty.call(record, key) || record[key] === undefined || record[key] === null) return null;
  return requiredOverrideText(record[key], key);
}

function requiredOverrideText(value: unknown, label: string): string | null {
  if (typeof value !== "string") throw new Error(`${label} must be a string`);
  const text = value.trim();
  return text || null;
}

function stringList(value: unknown, label: string): string[] {
  if (!Array.isArray(value) || value.some((item) => typeof item !== "string")) throw new Error(`${label} must be an array of strings`);
  return value;
}

function optionalMethod(args: Record<string, unknown>, key: string): string | null {
  const value = optionalText(args, key);
  if (!value) return null;
  const method = value.toUpperCase();
  if (!/^[A-Z]+$/.test(method)) throw new Error(`${key} must be an HTTP method`);
  return method;
}

function optionalMethods(args: Record<string, unknown>): string[] {
  return optionalStringList(args, "methods").map((value) => {
    const method = value.trim().toUpperCase();
    if (!/^[A-Z]+$/.test(method)) throw new Error("methods must be HTTP methods");
    return method;
  });
}

function optionalExtensions(args: Record<string, unknown>, key: string): string[] {
  return optionalStringList(args, key).map((value) => {
    const extension = value.trim().replace(/^\./, "").toLowerCase();
    if (!/^[a-z0-9]{1,16}$/.test(extension)) throw new Error(`${key} entries must be file extensions such as js or json`);
    return extension;
  });
}

function optionalEnumList<T extends string>(args: Record<string, unknown>, key: string, values: readonly T[]): T[] {
  return optionalStringList(args, key).map((value) => enumValue(value, key, values));
}

function optionalStringList(args: Record<string, unknown>, key: string): string[] {
  if (!has(args, key) || args[key] === null) return [];
  if (!Array.isArray(args[key]) || (args[key] as unknown[]).some((item) => typeof item !== "string")) {
    throw new Error(`${key} must be an array of strings`);
  }
  if ((args[key] as unknown[]).length > 32) throw new Error(`${key} accepts at most 32 values`);
  return args[key] as string[];
}

function optionalIntegerList(args: Record<string, unknown>, key: string, minimum: number, maximum: number): number[] {
  if (!has(args, key) || args[key] === null) return [];
  if (!Array.isArray(args[key])) throw new Error(`${key} must be an array of integers`);
  if ((args[key] as unknown[]).length > 32) throw new Error(`${key} accepts at most 32 values`);
  return (args[key] as unknown[]).map((item, index) => boundedInteger(item, `${key}[${index}]`, minimum, maximum));
}

function optionalBoundedInteger(args: Record<string, unknown>, key: string, minimum: number, maximum: number): number | null {
  if (!has(args, key) || args[key] === null) return null;
  return boundedInteger(args[key], key, minimum, maximum);
}

function boundedInteger(value: unknown, label: string, minimum: number, maximum: number): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < minimum || value > maximum) {
    throw new Error(`${label} must be an integer from ${minimum} to ${maximum}`);
  }
  return value;
}

function optionalText(args: Record<string, unknown>, key: string): string | null {
  if (!has(args, key) || args[key] === null) return null;
  if (typeof args[key] !== "string") throw new Error(`${key} must be a string`);
  const text = (args[key] as string).trim();
  return text || null;
}

function optionalBoolean(args: Record<string, unknown>, key: string, fallback: boolean): boolean {
  if (!has(args, key) || args[key] === null) return fallback;
  if (typeof args[key] !== "boolean") throw new Error(`${key} must be a boolean`);
  return args[key] as boolean;
}

function optionalEnum<T extends string>(args: Record<string, unknown>, key: string, values: readonly T[]): T | null {
  if (!has(args, key) || args[key] === null || args[key] === "") return null;
  return enumValue(args[key], key, values);
}

function enumValue<T extends string>(value: unknown, label: string, values: readonly T[]): T {
  if (typeof value !== "string" || !values.includes(value as T)) {
    throw new Error(`${label} must be one of: ${values.join(", ")}`);
  }
  return value as T;
}

function has(source: Record<string, unknown>, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(source, key) && source[key] !== undefined;
}
