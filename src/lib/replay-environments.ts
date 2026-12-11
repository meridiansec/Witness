import type { EnvironmentVariable } from "$lib/types";

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder();

const PLACEHOLDER_PATTERN = /\{\{\s*([A-Za-z_][A-Za-z0-9_.-]*)\s*\}\}/g;
const PLACEHOLDER_PASSES = 5;

export function findPlaceholderNames(text: string): string[] {
  const names = new Set<string>();
  for (const match of text.matchAll(PLACEHOLDER_PATTERN)) names.add(match[1]);
  return [...names];
}

export function applyPlaceholders(raw: Uint8Array, variables: EnvironmentVariable[]): Uint8Array {
  const values = new Map<string, string>();
  for (const variable of variables) {
    if (variable.kind !== "placeholder" || !variable.enabled) continue;
    const key = variable.key.trim().toLowerCase();
    if (key && !values.has(key)) values.set(key, variable.value);
  }
  if (!values.size) return raw;
  const original = textDecoder.decode(raw);
  let current = original;
  for (let pass = 0; pass < PLACEHOLDER_PASSES; pass += 1) {
    const next = current.replace(PLACEHOLDER_PATTERN, (match, name: string) => {
      const value = values.get(name.toLowerCase());
      return value === undefined ? match : value;
    });
    if (next === current) break;
    current = next;
  }
  return current === original ? raw : textEncoder.encode(current);
}

function displayTarget(variable: EnvironmentVariable) {
  if (variable.kind === "placeholder") return `Placeholder {{${variable.key || "(empty name)"}}}`;
  if (variable.kind === "host") return "Host";
  if (variable.kind === "header") return `Header ${variable.key || "(empty key)"}`;
  if (variable.kind === "cookie") return `Cookie ${variable.key || "(empty key)"}`;
  if (variable.kind === "queryParam") return `Query parameter ${variable.key || "(empty key)"}`;
  if (variable.kind === "formField") return `Form field ${variable.key || "(empty key)"}`;
  return `JSON field ${variable.key || "(empty key)"}`;
}

function jsonPath(key: string): string[] {
  const trimmed = key.trim();
  if (!trimmed) return [];
  const parts = trimmed.startsWith("/")
    ? trimmed.slice(1).split("/").map((part) => part.replaceAll("~1", "/").replaceAll("~0", "~"))
    : trimmed.split(".");
  if (parts.some((part) => !part)) return [];
  return parts;
}

function sameOrOverlappingJsonPath(left: string[], right: string[]) {
  const length = Math.min(left.length, right.length);
  for (let index = 0; index < length; index += 1) {
    if (left[index] !== right[index]) return false;
  }
  return true;
}

function variablesConflict(left: EnvironmentVariable, right: EnvironmentVariable) {
  const sameHeader = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase();
  if (left.kind === "jsonField" && right.kind === "jsonField") {
    const leftPath = jsonPath(left.key);
    const rightPath = jsonPath(right.key);
    if (
      leftPath.length > 0 && rightPath.length > 0 &&
      sameOrOverlappingJsonPath(leftPath, rightPath) &&
      (leftPath.length !== rightPath.length || left.value !== right.value)
    ) return true;
    return false;
  }

  if (left.kind === "placeholder" && right.kind === "placeholder") {
    return left.key.trim().toLowerCase() === right.key.trim().toLowerCase() && left.value !== right.value;
  }
  if (left.kind === "host" && right.kind === "header" && sameHeader("Host", right.key)) {
    return left.value !== right.value;
  }
  if (right.kind === "host" && left.kind === "header" && sameHeader("Host", left.key)) {
    return right.value !== left.value;
  }
  if ((left.kind === "cookie" && right.kind === "header" && sameHeader("Cookie", right.key)) ||
      (right.kind === "cookie" && left.kind === "header" && sameHeader("Cookie", left.key))) {
    return true;
  }

  const sameTarget = left.kind === right.kind && (
    left.kind === "host" ||
    (left.kind === "header" && sameHeader(left.key, right.key)) ||
    ((left.kind === "cookie" || left.kind === "jsonField" || left.kind === "queryParam" || left.kind === "formField") &&
      left.key === right.key)
  );
  return sameTarget && left.value !== right.value;
}

export function findEnvironmentVariableConflict(
  ids: string[],
  variables: EnvironmentVariable[],
): string | null {
  const selected = variables.filter((variable) => ids.includes(variable.id));
  for (let leftIndex = 0; leftIndex < selected.length; leftIndex += 1) {
    for (let rightIndex = leftIndex + 1; rightIndex < selected.length; rightIndex += 1) {
      const left = selected[leftIndex];
      const right = selected[rightIndex];
      if (variablesConflict(left, right)) {
        return `${displayTarget(left)} and ${displayTarget(right)} have conflicting values. Select only one.`;
      }
    }
  }
  return null;
}

function validateActiveVariable(variable: EnvironmentVariable) {
  if (!variable.id || !["host", "header", "cookie", "jsonField", "queryParam", "formField", "placeholder"].includes(variable.kind)) {
    throw new Error("An active environment variable has an invalid type or ID");
  }
  if (variable.kind === "placeholder") {
    if (!/^[A-Za-z_][A-Za-z0-9_.-]*$/.test(variable.key)) {
      throw new Error("Placeholder names must start with a letter or underscore and contain only letters, digits, _, . or -");
    }
    if (/[\r\n\0]/.test(variable.value)) {
      throw new Error("Placeholder values cannot contain line breaks");
    }
  } else if (variable.kind === "host") {
    if (variable.key !== "Host" || !variable.value.trim() || /[\s/?#\0]/.test(variable.value)) {
      throw new Error("A Host environment variable needs a valid host name");
    }
  } else if (variable.kind === "header" || variable.kind === "cookie") {
    if (!variable.key || !/^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/.test(variable.key)) {
      throw new Error(`${variable.kind === "header" ? "Header" : "Cookie"} environment keys must be valid token names`);
    }
    if (/[\r\n\0]/.test(variable.value)) {
      throw new Error("Header and cookie environment values cannot contain line breaks");
    }
  } else if (variable.kind === "queryParam" || variable.kind === "formField") {
    if (!variable.key.trim() || /[\r\n\0&=#]/.test(variable.key)) {
      throw new Error("Query parameter and form field names cannot be empty or contain &, =, # or line breaks");
    }
    if (/[\r\n\0]/.test(variable.value)) {
      throw new Error("Query parameter and form field values cannot contain line breaks");
    }
  } else if (!jsonPath(variable.key).length) {
    throw new Error("JSON field keys must be a field name, dotted path, or JSON Pointer");
  }
}

export function isReplayEnvironmentVariableValid(variable: EnvironmentVariable) {
  try {
    validateActiveVariable(variable);
    return true;
  } catch {
    return false;
  }
}

function findHeaderSeparator(raw: Uint8Array) {
  for (let index = 0; index < raw.length - 1; index += 1) {
    if (raw[index] === 13 && raw[index + 1] === 10 && raw[index + 2] === 13 && raw[index + 3] === 10) {
      return { headerEnd: index, separatorLength: 4 };
    }
    if (raw[index] === 10 && raw[index + 1] === 10) {
      return { headerEnd: index, separatorLength: 2 };
    }
  }
  return { headerEnd: raw.length, separatorLength: 0 };
}

function setHeader(lines: string[], key: string, value: string) {
  if (!key || /[\r\n\0:]/.test(key) || /[\r\n\0]/.test(value)) {
    throw new Error("Replay environment header names and values cannot contain invalid characters");
  }
  const matches: number[] = [];
  for (let index = 1; index < lines.length; index += 1) {
    const colon = lines[index].indexOf(":");
    if (colon >= 0 && lines[index].slice(0, colon).trim().toLowerCase() === key.trim().toLowerCase()) {
      matches.push(index);
    }
  }
  if (matches.length === 0) {
    lines.push(`${key}: ${value}`);
    return;
  }
  const first = matches[0];
  const originalName = lines[first].slice(0, lines[first].indexOf(":"));
  lines[first] = `${originalName}: ${value}`;
  for (const index of matches.slice(1).reverse()) lines.splice(index, 1);
}

function setCookie(lines: string[], name: string, value: string) {
  if (!name || !/^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/.test(name) || /[;\r\n\0]/.test(value)) {
    throw new Error("Cookie environment names and values cannot contain invalid characters");
  }
  const cookieLines: number[] = [];
  const cookies: string[] = [];
  for (let index = 1; index < lines.length; index += 1) {
    const colon = lines[index].indexOf(":");
    if (colon < 0 || lines[index].slice(0, colon).trim().toLowerCase() !== "cookie") continue;
    cookieLines.push(index);
    for (const item of lines[index].slice(colon + 1).split(";")) {
      const trimmed = item.trim();
      if (!trimmed) continue;
      const equals = trimmed.indexOf("=");
      if ((equals < 0 ? trimmed : trimmed.slice(0, equals).trim()) !== name) cookies.push(trimmed);
    }
  }
  cookies.push(`${name}=${value}`);
  const insertAt = cookieLines.length
    ? lines.slice(0, cookieLines[0]).filter((line) => !/^\s*cookie\s*:/i.test(line)).length
    : lines.length;
  for (const index of cookieLines.reverse()) lines.splice(index, 1);
  lines.splice(insertAt, 0, `Cookie: ${cookies.join("; ")}`);
}

function updateAbsoluteTarget(requestLine: string, host: string) {
  const match = requestLine.match(/^(\S+)(\s+)(\S+)(\s+)(\S+)(.*)$/);
  if (!match) return requestLine;
  const target = match[3].replace(/^(https?:\/\/)[^/?#]+/i, (_authority, scheme: string) => `${scheme}${host}`);
  return `${match[1]}${match[2]}${target}${match[4]}${match[5]}${match[6]}`;
}

function setJsonPath(root: Record<string, unknown>, key: string, value: unknown) {
  const path = jsonPath(key);
  if (!path.length) throw new Error("JSON field key is empty or malformed");
  let current = root;
  for (const segment of path.slice(0, -1)) {
    const existing = current[segment];
    if (existing === undefined) {
      current[segment] = {};
    } else if (!existing || typeof existing !== "object" || Array.isArray(existing)) {
      throw new Error(`Cannot apply JSON field '${key}' because its parent is not an object`);
    }
    current = current[segment] as Record<string, unknown>;
  }
  current[path[path.length - 1]] = value;
}

function decodeFormComponent(value: string) {
  try {
    return decodeURIComponent(value.replace(/\+/g, " "));
  } catch {
    return value;
  }
}

function setUrlEncodedPair(pairs: string, name: string, value: string) {
  const entry = `${encodeURIComponent(name)}=${encodeURIComponent(value)}`;
  const next: string[] = [];
  let replaced = false;
  for (const pair of pairs ? pairs.split("&") : []) {
    if (decodeFormComponent(pair.split("=")[0] ?? "") === name) {
      if (!replaced) {
        next.push(entry);
        replaced = true;
      }
      continue;
    }
    next.push(pair);
  }
  if (!replaced) next.push(entry);
  return next.join("&");
}

function setQueryParam(requestLine: string, name: string, value: string) {
  const match = requestLine.match(/^(\S+)(\s+)(\S+)(\s+)(\S+)(.*)$/);
  if (!match) throw new Error("Cannot set a query parameter because the request line is malformed");
  const target = match[3];
  const hashIndex = target.indexOf("#");
  const fragment = hashIndex >= 0 ? target.slice(hashIndex) : "";
  const withoutFragment = hashIndex >= 0 ? target.slice(0, hashIndex) : target;
  const queryIndex = withoutFragment.indexOf("?");
  const base = queryIndex >= 0 ? withoutFragment.slice(0, queryIndex) : withoutFragment;
  const query = queryIndex >= 0 ? withoutFragment.slice(queryIndex + 1) : "";
  return `${match[1]}${match[2]}${base}?${setUrlEncodedPair(query, name, value)}${fragment}${match[4]}${match[5]}${match[6]}`;
}

function parseEnvironmentJsonValue(value: string): unknown {
  try {
    return JSON.parse(value);
  } catch {
    return value;
  }
}

export function applyReplayEnvironment(
  input: Uint8Array,
  candidates: EnvironmentVariable[],
): Uint8Array {
  const variables = candidates.filter((variable) => variable.enabled);
  if (!variables.length) return input;
  for (const variable of variables) validateActiveVariable(variable);
  const conflict = findEnvironmentVariableConflict(variables.map((variable) => variable.id), variables);
  if (conflict) throw new Error(conflict);

  const raw = applyPlaceholders(input, variables);
  const { headerEnd, separatorLength } = findHeaderSeparator(raw);
  const headerText = textDecoder.decode(raw.subarray(0, headerEnd));
  const lineEnding = headerText.includes("\r\n") ? "\r\n" : "\n";
  const lines = headerText.split(/\r\n|\n|\r/);
  let body = raw.subarray(headerEnd + separatorLength);

  for (const variable of variables) {
    if (variable.kind === "host") {
      lines[0] = updateAbsoluteTarget(lines[0] ?? "", variable.value);
      setHeader(lines, "Host", variable.value);
    } else if (variable.kind === "header") {
      setHeader(lines, variable.key, variable.value);
    } else if (variable.kind === "cookie") {
      setCookie(lines, variable.key, variable.value);
    } else if (variable.kind === "queryParam") {
      lines[0] = setQueryParam(lines[0] ?? "", variable.key, variable.value);
    }
  }

  const formVariables = variables.filter((variable) => variable.kind === "formField");
  if (formVariables.length) {
    if (variables.some((variable) => variable.kind === "jsonField")) {
      throw new Error("Form field and JSON field variables cannot be applied to the same request");
    }
    const contentType = lines.find((line) => /^\s*content-type\s*:/i.test(line)) ?? "";
    if (/multipart\/form-data|json/i.test(contentType)) {
      throw new Error("Form field variables need an application/x-www-form-urlencoded body");
    }
    const transferEncoding = lines.find((line) => /^\s*transfer-encoding\s*:/i.test(line)) ?? "";
    if (/\bchunked\b/i.test(transferEncoding)) {
      throw new Error("Form field variables cannot be applied to a chunked request body");
    }
    let formBody = textDecoder.decode(body);
    for (const variable of formVariables) {
      formBody = setUrlEncodedPair(formBody, variable.key, variable.value);
    }
    body = textEncoder.encode(formBody);
  }

  const jsonVariables = variables.filter((variable) => variable.kind === "jsonField");
  if (jsonVariables.length) {
    if (!body.length) {
      throw new Error("JSON environment fields require a JSON request body");
    }
    const transferEncoding = lines.find((line) => /^\s*transfer-encoding\s*:/i.test(line)) ?? "";
    if (/\bchunked\b/i.test(transferEncoding)) {
      throw new Error("JSON environment values cannot be applied to a chunked request body");
    }
    const bodyText = textDecoder.decode(body);
    let parsed: unknown;
    try {
      parsed = JSON.parse(bodyText);
    } catch (reason) {
      throw new Error(`Cannot apply JSON environment values: ${reason instanceof Error ? reason.message : String(reason)}`);
    }
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      throw new Error("JSON environment fields require an object request body");
    }
    for (const variable of jsonVariables) {
      setJsonPath(parsed as Record<string, unknown>, variable.key, parseEnvironmentJsonValue(variable.value));
    }
    body = textEncoder.encode(JSON.stringify(parsed));
  }

  const headers = textEncoder.encode(lines.join(lineEnding));
  const separator = separatorLength === 4
    ? new Uint8Array([13, 10, 13, 10])
    : separatorLength === 2
      ? new Uint8Array([10, 10])
      : body.length > 0
        ? textEncoder.encode(`${lineEnding}${lineEnding}`)
        : new Uint8Array();
  const combined = new Uint8Array(headers.length + separator.length + body.length);
  combined.set(headers, 0);
  combined.set(separator, headers.length);
  combined.set(body, headers.length + separator.length);
  return combined;
}
