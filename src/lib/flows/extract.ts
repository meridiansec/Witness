import type { FlowSource } from "$lib/types";
import {
  headerValues,
  MAX_SEARCH_CHARS,
  type ParsedResponse,
} from "$lib/flows/http-response";

export type ExtractResult =
  | { ok: true; value: string }
  | { ok: false; reason: string };

export function parseJsonPath(path: string): (string | number)[] | null {
  const trimmed = path.trim();
  if (!trimmed) return null;
  if (trimmed.startsWith("/")) {
    const segments = trimmed
      .slice(1)
      .split("/")
      .map((segment) => segment.replaceAll("~1", "/").replaceAll("~0", "~"));
    return segments.some((segment) => segment === "") ? null : segments;
  }
  let rest = trimmed;
  if (rest === "$") return [];
  if (rest.startsWith("$.")) rest = rest.slice(2);
  else if (rest.startsWith("$[")) rest = rest.slice(1);
  const tokens: (string | number)[] = [];
  let index = 0;
  while (index < rest.length) {
    const char = rest[index];
    if (char === ".") {
      index += 1;
      continue;
    }
    if (char === "[") {
      const close = rest.indexOf("]", index);
      if (close < 0) return null;
      const inner = rest.slice(index + 1, close).trim();
      const quoted = /^"(.*)"$|^'(.*)'$/.exec(inner);
      if (quoted) tokens.push(quoted[1] ?? quoted[2] ?? "");
      else if (/^\d+$/.test(inner)) tokens.push(Number(inner));
      else return null;
      index = close + 1;
      continue;
    }
    let end = index;
    while (end < rest.length && rest[end] !== "." && rest[end] !== "[") end += 1;
    tokens.push(rest.slice(index, end));
    index = end;
  }
  return tokens.length ? tokens : null;
}

function lookup(current: unknown, token: string | number): { found: boolean; value: unknown } {
  if (Array.isArray(current)) {
    const position = typeof token === "number" ? token : /^\d+$/.test(token) ? Number(token) : -1;
    return position >= 0 && position < current.length
      ? { found: true, value: current[position] }
      : { found: false, value: undefined };
  }
  if (current && typeof current === "object") {
    const record = current as Record<string, unknown>;
    const key = String(token);
    return Object.prototype.hasOwnProperty.call(record, key)
      ? { found: true, value: record[key] }
      : { found: false, value: undefined };
  }
  return { found: false, value: undefined };
}

export function jsonPathGet(root: unknown, path: string): { found: boolean; value: unknown } {
  const tokens = parseJsonPath(path);
  if (!tokens) return { found: false, value: undefined };
  let current: unknown = root;
  for (const token of tokens) {
    const step = lookup(current, token);
    if (!step.found) return step;
    current = step.value;
  }
  return { found: true, value: current };
}

export function jsonValueToString(value: unknown): string {
  if (typeof value === "string") return value;
  if (value === null) return "null";
  if (typeof value === "object") return JSON.stringify(value);
  return String(value);
}

export function parseJsonBody(response: ParsedResponse): { ok: true; value: unknown } | { ok: false } {
  const text = response.bodyText.trim();
  if (!text || (text[0] !== "{" && text[0] !== "[" && text[0] !== '"')) return { ok: false };
  try {
    return { ok: true, value: JSON.parse(text) };
  } catch {
    return { ok: false };
  }
}

function simpleKey(key: string): boolean {
  return /^[A-Za-z_][A-Za-z0-9_]*$/.test(key);
}

export function formatJsonPath(segments: (string | number)[]): string {
  if (segments.some((segment) => typeof segment === "string" && /["'\\\]]/.test(segment))) {
    return `/${segments
      .map((segment) => String(segment).replaceAll("~", "~0").replaceAll("/", "~1"))
      .join("/")}`;
  }
  return segments
    .map((segment, index) => {
      if (typeof segment === "number") return `[${segment}]`;
      if (simpleKey(segment)) return index === 0 ? segment : `.${segment}`;
      return `["${segment}"]`;
    })
    .join("");
}

export function findJsonPathForValue(root: unknown, target: string): (string | number)[] | null {
  const walk = (node: unknown, path: (string | number)[], depth: number): (string | number)[] | null => {
    if (depth > 40) return null;
    if (Array.isArray(node)) {
      for (let index = 0; index < node.length; index += 1) {
        const found = walk(node[index], [...path, index], depth + 1);
        if (found) return found;
      }
      return null;
    }
    if (node && typeof node === "object") {
      for (const [key, child] of Object.entries(node as Record<string, unknown>)) {
        const found = walk(child, [...path, key], depth + 1);
        if (found) return found;
      }
      return null;
    }
    return path.length && jsonValueToString(node) === target ? path : null;
  };
  return walk(root, [], 0);
}

function decodeHtmlEntities(value: string): string {
  return value
    .replaceAll("&quot;", '"')
    .replaceAll("&#39;", "'")
    .replaceAll("&#x27;", "'")
    .replaceAll("&lt;", "<")
    .replaceAll("&gt;", ">")
    .replaceAll("&amp;", "&");
}

export function parseHtmlAttributes(source: string): Record<string, string> {
  const attributes: Record<string, string> = {};
  const pattern = /([a-zA-Z_:][-a-zA-Z0-9_:.]*)\s*(?:=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+)))?/g;
  for (const match of source.matchAll(pattern)) {
    const name = match[1].toLowerCase();
    if (!(name in attributes)) {
      attributes[name] = decodeHtmlEntities(match[2] ?? match[3] ?? match[4] ?? "");
    }
  }
  return attributes;
}

type HtmlField = { name: string; value: string };

export function htmlFields(html: string): HtmlField[] {
  const fields: HtmlField[] = [];
  const tags = /<(input|meta|textarea|select)\b([^>]*)>/gi;
  for (const match of html.slice(0, MAX_SEARCH_CHARS).matchAll(tags)) {
    const attributes = parseHtmlAttributes(match[2]);
    const name = attributes.name || attributes.id || "";
    const value = match[1].toLowerCase() === "meta" ? attributes.content : attributes.value;
    if (name && value !== undefined) fields.push({ name, value });
  }
  return fields;
}

export function parseSetCookiePair(header: string): { name: string; value: string } | null {
  const first = header.split(";")[0] ?? "";
  const equals = first.indexOf("=");
  if (equals <= 0) return null;
  return { name: first.slice(0, equals).trim(), value: first.slice(equals + 1).trim() };
}

export function extractValue(source: FlowSource, response: ParsedResponse): ExtractResult {
  switch (source.type) {
    case "status":
      return response.status
        ? { ok: true, value: String(response.status) }
        : { ok: false, reason: "the response has no readable status line" };

    case "header": {
      const values = headerValues(response, source.name);
      if (!source.name.trim()) return { ok: false, reason: "no header name is set" };
      return values.length
        ? { ok: true, value: values[0] }
        : { ok: false, reason: `the response has no ${source.name} header` };
    }

    case "setCookie": {
      if (!source.name.trim()) return { ok: false, reason: "no cookie name is set" };
      for (const header of headerValues(response, "set-cookie")) {
        const pair = parseSetCookiePair(header);
        if (pair && pair.name === source.name) return { ok: true, value: pair.value };
      }
      return { ok: false, reason: `the response does not set a cookie named ${source.name}` };
    }

    case "json": {
      if (!source.path.trim()) return { ok: false, reason: "no JSON path is set" };
      const parsed = parseJsonBody(response);
      if (!parsed.ok) return { ok: false, reason: compressedHint(response, "the body is not JSON") };
      const result = jsonPathGet(parsed.value, source.path);
      return result.found
        ? { ok: true, value: jsonValueToString(result.value) }
        : { ok: false, reason: `the JSON has nothing at ${source.path}` };
    }

    case "regex": {
      if (!source.pattern) return { ok: false, reason: "no pattern is set" };
      let expression: RegExp;
      try {
        expression = new RegExp(source.pattern, source.flags.replace(/[^imsu]/g, ""));
      } catch (reason) {
        return { ok: false, reason: `the pattern is invalid: ${reason instanceof Error ? reason.message : String(reason)}` };
      }
      const match = expression.exec(response.bodyText.slice(0, MAX_SEARCH_CHARS));
      if (!match) return { ok: false, reason: compressedHint(response, "the pattern did not match") };
      const captured = match[source.group];
      return captured === undefined
        ? { ok: false, reason: `the pattern matched but has no group ${source.group}` }
        : { ok: true, value: captured };
    }

    case "html": {
      if (!source.field.trim()) return { ok: false, reason: "no field name is set" };
      const wanted = source.field.trim();
      const field = htmlFields(response.bodyText).find((candidate) => candidate.name === wanted);
      return field
        ? { ok: true, value: field.value }
        : { ok: false, reason: compressedHint(response, `no form field or meta tag named ${wanted}`) };
    }

    case "generator":
    case "constant":
      return { ok: false, reason: "this source does not read a response" };
  }
}

function compressedHint(response: ParsedResponse, reason: string): string {
  return response.encoding
    ? `${reason} (the body is still ${response.encoding}-compressed; allow Witness to decompress responses)`
    : reason;
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

export function suggestSource(response: ParsedResponse, selected: string): FlowSource | null {
  const target = selected.trim();
  if (!target) return null;
  const candidates: FlowSource[] = [];

  const parsed = parseJsonBody(response);
  if (parsed.ok) {
    const path = findJsonPathForValue(parsed.value, target);
    if (path) candidates.push({ type: "json", path: formatJsonPath(path) });
  }

  for (const header of headerValues(response, "set-cookie")) {
    const pair = parseSetCookiePair(header);
    if (pair && pair.value === target) candidates.push({ type: "setCookie", name: pair.name });
  }

  for (const header of response.headers) {
    if (header.name.toLowerCase() !== "set-cookie" && header.value === target) {
      candidates.push({ type: "header", name: header.name });
    }
  }

  const field = htmlFields(response.bodyText).find((candidate) => candidate.value === target);
  if (field) candidates.push({ type: "html", field: field.name });

  const text = response.bodyText.slice(0, MAX_SEARCH_CHARS);
  const position = text.indexOf(target);
  if (position >= 0) {
    const before = text.slice(Math.max(0, position - 24), position);
    const after = text.slice(position + target.length, position + target.length + 8);
    const tokenLike = /^[\w\-.~+/=]+$/.test(target);
    const capture = tokenLike ? "([\\w\\-.~+/=]+)" : "(.+?)";
    if (before) {
      candidates.push({
        type: "regex",
        pattern: `${escapeRegExp(before)}${capture}${tokenLike ? "" : escapeRegExp(after)}`,
        group: 1,
        flags: "",
      });
    } else if (after) {
      candidates.push({
        type: "regex",
        pattern: `^${capture}${escapeRegExp(after)}`,
        group: 1,
        flags: "",
      });
    }
  }

  for (const candidate of candidates) {
    const result = extractValue(candidate, response);
    if (result.ok && result.value === target) return candidate;
  }
  return null;
}

export function describeSource(source: FlowSource): string {
  switch (source.type) {
    case "json":
      return `JSON ${source.path || "(path)"}`;
    case "regex":
      return `regex ${source.pattern || "(pattern)"}`;
    case "header":
      return `header ${source.name || "(name)"}`;
    case "setCookie":
      return `Set-Cookie ${source.name || "(name)"}`;
    case "html":
      return `form field ${source.field || "(name)"}`;
    case "status":
      return "status code";
    case "generator":
      return `generate ${source.generator}`;
    case "constant":
      return `constant ${source.value || "(empty)"}`;
  }
}
