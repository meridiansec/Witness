export type ResponseHeader = { name: string; value: string };

export type ParsedResponse = {
  statusLine: string;
  status: number;
  headers: ResponseHeader[];
  bodyText: string;
  bodyBytes: Uint8Array;
  encoding: string;
};

export const MAX_SEARCH_CHARS = 2 * 1024 * 1024;

const textDecoder = new TextDecoder();

function findSeparator(raw: Uint8Array): { headEnd: number; bodyStart: number } {
  for (let index = 0; index < raw.length; index += 1) {
    if (raw[index] === 13 && raw[index + 1] === 10 && raw[index + 2] === 13 && raw[index + 3] === 10) {
      return { headEnd: index, bodyStart: index + 4 };
    }
    if (raw[index] === 10 && raw[index + 1] === 10) {
      return { headEnd: index, bodyStart: index + 2 };
    }
  }
  return { headEnd: raw.length, bodyStart: raw.length };
}

export function decodeChunked(body: Uint8Array): Uint8Array | null {
  const parts: Uint8Array[] = [];
  let total = 0;
  let cursor = 0;
  for (;;) {
    let lineEnd = cursor;
    while (lineEnd < body.length && body[lineEnd] !== 10) lineEnd += 1;
    if (lineEnd >= body.length) return null;
    const sizeText = textDecoder.decode(body.subarray(cursor, lineEnd)).split(";")[0].trim();
    if (!/^[0-9a-fA-F]+$/.test(sizeText)) return null;
    const size = Number.parseInt(sizeText, 16);
    cursor = lineEnd + 1;
    if (size === 0) break;
    if (cursor + size > body.length) return null;
    parts.push(body.subarray(cursor, cursor + size));
    total += size;
    cursor += size;
    if (body[cursor] === 13) cursor += 1;
    if (body[cursor] === 10) cursor += 1;
  }
  const joined = new Uint8Array(total);
  let offset = 0;
  for (const part of parts) {
    joined.set(part, offset);
    offset += part.length;
  }
  return joined;
}

export function parseResponse(raw: Uint8Array): ParsedResponse {
  const { headEnd, bodyStart } = findSeparator(raw);
  const head = textDecoder.decode(raw.subarray(0, headEnd));
  const lines = head.split(/\r\n|\n|\r/);
  const statusLine = (lines[0] ?? "").trim();
  const statusMatch = /^HTTP\/\S+\s+(\d{3})/i.exec(statusLine);
  const headers: ResponseHeader[] = [];
  for (const line of lines.slice(1)) {
    const colon = line.indexOf(":");
    if (colon <= 0) continue;
    headers.push({ name: line.slice(0, colon).trim(), value: line.slice(colon + 1).trim() });
  }

  let bodyBytes = raw.subarray(bodyStart);
  const transfer = headers.find((header) => header.name.toLowerCase() === "transfer-encoding");
  if (transfer && /\bchunked\b/i.test(transfer.value)) {
    const decoded = decodeChunked(bodyBytes);
    if (decoded) bodyBytes = decoded;
  }
  const encodingHeader = headers.find((header) => header.name.toLowerCase() === "content-encoding");
  const encoding = encodingHeader && !/^\s*identity\s*$/i.test(encodingHeader.value)
    ? encodingHeader.value
    : "";
  let bodyText = textDecoder.decode(bodyBytes);
  if (bodyText.charCodeAt(0) === 0xfeff) bodyText = bodyText.slice(1);
  return {
    statusLine,
    status: statusMatch ? Number(statusMatch[1]) : 0,
    headers,
    bodyText,
    bodyBytes,
    encoding,
  };
}

export function headerValues(response: ParsedResponse, name: string): string[] {
  const wanted = name.trim().toLowerCase();
  return response.headers
    .filter((header) => header.name.toLowerCase() === wanted)
    .map((header) => header.value);
}
