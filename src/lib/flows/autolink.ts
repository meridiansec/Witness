import type { EnvironmentVariableKind, FlowFilter, FlowSource, FlowStep } from "$lib/types";
import { wrapPathValue } from "$lib/flows/apply";
import { parseJsonPath, suggestSource } from "$lib/flows/extract";
import { parseResponse, type ParsedResponse } from "$lib/flows/http-response";
import {
  base64ToBytes,
  bytesToBase64,
  bytesToText,
  createBinding,
  createPlug,
} from "$lib/flows/model";

const MIN_VALUE_LENGTH = 4;
const MIN_SEGMENT_LENGTH = 6;
const MAX_CANDIDATES_PER_STEP = 200;

const IGNORED_HEADERS = new Set([
  "host",
  "content-length",
  "content-type",
  "content-encoding",
  "accept",
  "accept-encoding",
  "accept-language",
  "connection",
  "user-agent",
  "origin",
  "referer",
  "cache-control",
  "pragma",
  "te",
  "upgrade-insecure-requests",
  "sec-fetch-site",
  "sec-fetch-mode",
  "sec-fetch-dest",
  "sec-fetch-user",
  "sec-ch-ua",
  "sec-ch-ua-mobile",
  "sec-ch-ua-platform",
  "dnt",
  "cookie",
]);

export type LinkUse =
  | { type: "binding"; kind: EnvironmentVariableKind; key: string; template: string; filter: FlowFilter }
  | { type: "region" };

export type LinkSuggestion = {
  id: string;
  fromStepId: string;
  fromStepName: string;
  toStepId: string;
  toStepName: string;
  variable: string;
  source: FlowSource;
  value: string;
  location: string;
  newPlug: boolean;
  use: LinkUse;
};

export type LinkOptions = {
  cookieJar: boolean;
};

type Candidate = {
  location: string;
  value: string;
  use: LinkUse;
};

type RequestParts = {
  target: string;
  path: string;
  query: string;
  headers: { name: string; value: string }[];
  contentType: string;
  body: string;
};

function parseRequestParts(raw: Uint8Array): RequestParts {
  const text = bytesToText(raw);
  const separator = /\r\n\r\n|\n\n/.exec(text);
  const head = separator ? text.slice(0, separator.index) : text;
  const body = separator ? text.slice(separator.index + separator[0].length) : "";
  const lines = head.split(/\r\n|\n|\r/);
  const target = (lines[0] ?? "").trim().split(/\s+/)[1] ?? "";
  const withoutOrigin = target.replace(/^[a-z][a-z0-9+.-]*:\/\/[^/?#]+/i, "") || "/";
  const queryStart = withoutOrigin.indexOf("?");
  const path = queryStart < 0 ? withoutOrigin : withoutOrigin.slice(0, queryStart);
  const query = queryStart < 0 ? "" : withoutOrigin.slice(queryStart + 1).split("#")[0];
  const headers: { name: string; value: string }[] = [];
  for (const line of lines.slice(1)) {
    const colon = line.indexOf(":");
    if (colon > 0) headers.push({ name: line.slice(0, colon).trim(), value: line.slice(colon + 1).trim() });
  }
  const contentType =
    headers.find((header) => header.name.toLowerCase() === "content-type")?.value.toLowerCase() ?? "";
  return { target, path, query, headers, contentType, body };
}

function safeParams(source: string): [string, string][] {
  try {
    return [...new URLSearchParams(source).entries()];
  } catch {
    return [];
  }
}

function jsonLeaves(
  value: unknown,
  path: string[],
  depth: number,
  into: { path: string[]; value: string; isString: boolean }[],
): void {
  if (depth > 12 || into.length >= MAX_CANDIDATES_PER_STEP) return;
  if (Array.isArray(value)) return;
  if (value && typeof value === "object") {
    for (const [key, child] of Object.entries(value as Record<string, unknown>)) {
      jsonLeaves(child, [...path, key], depth + 1, into);
    }
    return;
  }
  if (path.length && (typeof value === "string" || typeof value === "number")) {
    into.push({ path, value: String(value), isString: typeof value === "string" });
  }
}

function jsonFieldKey(path: string[]): string {
  return path.some((segment) => segment.includes(".") || segment.includes("/"))
    ? `/${path.map((segment) => segment.replaceAll("~", "~0").replaceAll("/", "~1")).join("/")}`
    : path.join(".");
}

function candidatesOf(raw: Uint8Array): Candidate[] {
  const request = parseRequestParts(raw);
  const found: Candidate[] = [];
  const add = (candidate: Candidate): void => {
    if (found.length < MAX_CANDIDATES_PER_STEP && candidate.value.length >= MIN_VALUE_LENGTH) {
      found.push(candidate);
    }
  };

  for (const [key, value] of safeParams(request.query)) {
    add({
      location: `query ${key}`,
      value,
      use: { type: "binding", kind: "queryParam", key, template: "{value}", filter: "none" },
    });
  }

  for (const header of request.headers) {
    const name = header.name.toLowerCase();
    if (name === "cookie") {
      for (const pair of header.value.split(";")) {
        const equals = pair.indexOf("=");
        if (equals <= 0) continue;
        const key = pair.slice(0, equals).trim();
        add({
          location: `cookie ${key}`,
          value: pair.slice(equals + 1).trim(),
          use: { type: "binding", kind: "cookie", key, template: "{value}", filter: "none" },
        });
      }
      continue;
    }
    if (IGNORED_HEADERS.has(name)) continue;
    add({
      location: `header ${header.name}`,
      value: header.value,
      use: { type: "binding", kind: "header", key: header.name, template: "{value}", filter: "none" },
    });
    const prefixed = /^(Bearer|Token|JWT|Basic)\s+(\S.*)$/i.exec(header.value);
    if (prefixed) {
      add({
        location: `header ${header.name}`,
        value: prefixed[2],
        use: {
          type: "binding",
          kind: "header",
          key: header.name,
          template: `${prefixed[1]} {value}`,
          filter: "none",
        },
      });
    }
  }

  if (request.contentType.includes("application/x-www-form-urlencoded")) {
    for (const [key, value] of safeParams(request.body)) {
      add({
        location: `form field ${key}`,
        value,
        use: { type: "binding", kind: "formField", key, template: "{value}", filter: "none" },
      });
    }
  } else if (request.contentType.includes("json") || request.body.trimStart().startsWith("{")) {
    try {
      const leaves: { path: string[]; value: string; isString: boolean }[] = [];
      jsonLeaves(JSON.parse(request.body), [], 0, leaves);
      for (const leaf of leaves) {
        const key = jsonFieldKey(leaf.path);
        add({
          location: `JSON field ${key}`,
          value: leaf.value,
          use: {
            type: "binding",
            kind: "jsonField",
            key,
            template: "{value}",
            filter: leaf.isString ? "json" : "none",
          },
        });
      }
    } catch {
    }
  }

  for (const segment of request.path.split("/")) {
    if (segment.length < MIN_SEGMENT_LENGTH) continue;
    let decoded = segment;
    try {
      decoded = decodeURIComponent(segment);
    } catch {
    }
    add({ location: `path segment ${segment}`, value: decoded, use: { type: "region" } });
  }
  return found;
}

function sanitizeName(raw: string): string {
  let name = raw.replace(/[^A-Za-z0-9_]/g, "_").replace(/^_+|_+$/g, "");
  if (!name) name = "value";
  if (/^\d/.test(name)) name = `v_${name}`;
  return name.slice(0, 56);
}

export function variableBase(source: FlowSource): string {
  switch (source.type) {
    case "json": {
      const tokens = parseJsonPath(source.path) ?? [];
      const last = [...tokens].reverse().find((token): token is string => typeof token === "string");
      return sanitizeName(last ?? "value");
    }
    case "setCookie":
    case "header":
      return sanitizeName(source.name);
    case "html":
      return sanitizeName(source.field);
    default:
      return "value";
  }
}

function sameSource(left: FlowSource, right: FlowSource): boolean {
  return JSON.stringify(left) === JSON.stringify(right);
}

function sameTarget(
  binding: { target: { kind: EnvironmentVariableKind; key: string } },
  use: Extract<LinkUse, { type: "binding" }>,
): boolean {
  if (binding.target.kind !== use.kind) return false;
  return use.kind === "header"
    ? binding.target.key.toLowerCase() === use.key.toLowerCase()
    : binding.target.key === use.key;
}

export function suggestLinks(steps: FlowStep[], options: LinkOptions): LinkSuggestion[] {
  const responses = new Map<string, ParsedResponse>();
  for (const step of steps) {
    if (step.kind === "request" && step.sampleResponseB64) {
      responses.set(step.id, parseResponse(base64ToBytes(step.sampleResponseB64)));
    }
  }

  const taken = new Map<string, FlowSource>();
  for (const step of steps) {
    for (const plug of step.plugs) taken.set(plug.variable, plug.source);
  }

  const suggestions: LinkSuggestion[] = [];
  const seen = new Set<string>();

  steps.forEach((step, index) => {
    if (step.kind !== "request" || !step.enabled || !step.requestB64) return;
    const earlier = steps
      .slice(0, index)
      .filter((candidate) => candidate.kind === "request" && candidate.enabled && responses.has(candidate.id))
      .reverse();
    if (!earlier.length) return;

    for (const candidate of candidatesOf(base64ToBytes(step.requestB64))) {
      if (candidate.use.type === "binding") {
        const use = candidate.use;
        if (step.bindings.some((binding) => sameTarget(binding, use))) continue;
      }
      const key = `${step.id}|${candidate.location}|${candidate.value}`;
      if (seen.has(key)) continue;

      for (const from of earlier) {
        const response = responses.get(from.id);
        if (!response) continue;
        const source = suggestSource(response, candidate.value);
        if (!source) continue;
        if (options.cookieJar && source.type === "setCookie" && candidate.use.type === "binding" && candidate.use.kind === "cookie") {
          break;
        }

        const existing = from.plugs.find((plug) => sameSource(plug.source, source));
        let variable = existing?.variable ?? "";
        if (!variable) {
          const base = variableBase(source);
          variable = base;
          let counter = 2;
          for (;;) {
            const current = taken.get(variable);
            if (!current || sameSource(current, source)) break;
            variable = `${base}_${counter}`;
            counter += 1;
          }
          taken.set(variable, source);
        }

        seen.add(key);
        suggestions.push({
          id: `${from.id}:${step.id}:${candidate.location}`,
          fromStepId: from.id,
          fromStepName: from.name,
          toStepId: step.id,
          toStepName: step.name,
          variable,
          source,
          value: candidate.value,
          location: candidate.location,
          newPlug: !existing,
          use: candidate.use,
        });
        break;
      }
    }
  });
  return suggestions;
}

export function applySuggestions(
  steps: FlowStep[],
  accepted: LinkSuggestion[],
): { steps: FlowStep[]; skipped: string[] } {
  const next = steps.map((step) => ({
    ...step,
    plugs: [...step.plugs],
    bindings: [...step.bindings],
  }));
  const skipped: string[] = [];

  for (const suggestion of accepted) {
    const from = next.find((step) => step.id === suggestion.fromStepId);
    const to = next.find((step) => step.id === suggestion.toStepId);
    if (!from || !to) {
      skipped.push(`${suggestion.location}: a step was removed`);
      continue;
    }
    if (suggestion.use.type === "region") {
      const wrapped = wrapPathValue(base64ToBytes(to.requestB64), suggestion.value, suggestion.variable);
      if (!wrapped) {
        skipped.push(`${suggestion.location}: the value is no longer in the path`);
        continue;
      }
      to.requestB64 = bytesToBase64(wrapped);
    } else {
      const use = suggestion.use;
      if (to.bindings.some((binding) => sameTarget(binding, use))) {
        skipped.push(`${suggestion.location}: already linked`);
        continue;
      }
      const binding = createBinding(suggestion.variable, use.kind, use.key);
      binding.template = use.template;
      binding.filter = use.filter;
      to.bindings.push(binding);
    }
    if (!from.plugs.some((plug) => plug.variable === suggestion.variable)) {
      from.plugs.push(createPlug(suggestion.variable, suggestion.source));
    }
  }
  return { steps: next, skipped };
}
