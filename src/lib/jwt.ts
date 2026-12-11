export type JwtClaim = { key: string; value: string };

export function inspectJwt(selection: string): JwtClaim[] | null {
  const token = jwtToken(selection);
  const parts = token.split(".");
  if (parts.length !== 3) return null;
  const [encodedHeader, encodedPayload, signature] = parts;
  if (!encodedHeader || !encodedPayload || signature === undefined) return null;
  if (!isBase64Url(encodedHeader) || !isBase64Url(encodedPayload) || !isBase64Url(signature)) return null;
  const header = decodeJsonSegment(encodedHeader);
  const payload = decodeJsonSegment(encodedPayload);
  if (!isJsonObject(header) || typeof header.alg !== "string" || !isJsonObject(payload)) return null;
  const rows: JwtClaim[] = [];
  for (const [key, value] of Object.entries(payload)) appendClaim(rows, key, value);
  return rows;
}

function jwtToken(selection: string): string {
  const unquoted = stripOnePair(selection.trim());
  const bearer = /^Bearer\s+/i.exec(unquoted);
  if (!bearer) return unquoted;
  return stripOnePair(unquoted.slice(bearer[0].length).trim());
}

function stripOnePair(value: string): string {
  if (value.length < 2) return value;
  const first = value[0];
  const last = value.at(-1);
  if ((first === "\"" && last === "\"") || (first === "'" && last === "'")) {
    return value.slice(1, -1).trim();
  }
  return value;
}

function isBase64Url(value: string): boolean {
  return /^[A-Za-z0-9_-]*$/.test(value);
}

function appendClaim(rows: JwtClaim[], key: string, value: unknown): void {
  if (isJsonObject(value)) {
    const entries = Object.entries(value);
    if (!entries.length) {
      rows.push({ key, value: "{}" });
      return;
    }
    for (const [child, item] of entries) appendClaim(rows, `${key}.${child}`, item);
    return;
  }
  if (Array.isArray(value)) {
    if (!value.length) {
      rows.push({ key, value: "[]" });
      return;
    }
    if (value.every((item) => !isJsonObject(item) && !Array.isArray(item))) {
      rows.push({ key, value: value.map((item) => formatPrimitive(item)).join(", ") });
      return;
    }
    value.forEach((item, index) => appendClaim(rows, `${key}.${index}`, item));
    return;
  }
  rows.push({ key, value: formatPrimitive(value) });
}

function formatPrimitive(value: unknown): string {
  if (value === null) return "null";
  if (typeof value === "string" || typeof value === "number" || typeof value === "boolean") return String(value);
  return "";
}

function isJsonObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function decodeJsonSegment(segment: string): unknown {
  try {
    const padded = segment + "=".repeat((4 - (segment.length % 4)) % 4);
    const binary = atob(padded.replaceAll("-", "+").replaceAll("_", "/"));
    const bytes = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
    const text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
    return JSON.parse(text) as unknown;
  } catch {
    return undefined;
  }
}
