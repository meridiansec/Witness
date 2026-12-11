// Builders for the raw HTTP/1.1 messages the demo project stores.

export type Header = readonly [name: string, value: string];

const encoder = new TextEncoder();
const decoder = new TextDecoder();

const REASONS: Record<number, string> = {
  200: "OK",
  201: "Created",
  204: "No Content",
  401: "Unauthorized",
  403: "Forbidden",
  404: "Not Found",
  422: "Unprocessable Content",
  429: "Too Many Requests",
  500: "Internal Server Error",
};

export function utf8(text: string): Uint8Array {
  return encoder.encode(text);
}

export function textOf(bytes: Uint8Array): string {
  return decoder.decode(bytes);
}

function assemble(startLine: string, headers: readonly Header[], body: Uint8Array): Uint8Array {
  const head = utf8(`${[startLine, ...headers.map(([name, value]) => `${name}: ${value}`)].join("\r\n")}\r\n\r\n`);
  const message = new Uint8Array(head.length + body.length);
  message.set(head);
  message.set(body, head.length);
  return message;
}

function bodyBytes(body: string | Uint8Array | undefined): Uint8Array {
  if (body === undefined) return new Uint8Array();
  return typeof body === "string" ? utf8(body) : body;
}

export type RequestParts = {
  method: string;
  url: string;
  headers: readonly Header[];
  body?: string | Uint8Array;
};

/** An origin-form request with `Host` first and a `Content-Length` that matches the body. */
export function requestBytes(parts: RequestParts): Uint8Array {
  const url = new URL(parts.url);
  const body = bodyBytes(parts.body);
  const headers: Header[] = [["Host", url.host], ...parts.headers];
  if (parts.body !== undefined) headers.push(["Content-Length", String(body.length)]);
  return assemble(`${parts.method} ${url.pathname}${url.search} HTTP/1.1`, headers, body);
}

export type ResponseParts = {
  status: number;
  headers: readonly Header[];
  body?: string | Uint8Array;
};

/** A response whose `Content-Length` matches the body. A 204 carries neither. */
export function responseBytes(parts: ResponseParts): Uint8Array {
  const body = bodyBytes(parts.body);
  const headers: Header[] = [...parts.headers];
  if (parts.status !== 204) headers.push(["Content-Length", String(body.length)]);
  return assemble(`HTTP/1.1 ${parts.status} ${REASONS[parts.status] ?? ""}`.trimEnd(), headers, body);
}

/** The bytes after the blank line that ends the headers. */
export function bodyOf(message: Uint8Array): Uint8Array {
  for (let index = 0; index + 3 < message.length; index += 1) {
    if (message[index] === 13 && message[index + 1] === 10 && message[index + 2] === 13 && message[index + 3] === 10) {
      return message.subarray(index + 4);
    }
  }
  return new Uint8Array();
}

export function bodyTextOf(message: Uint8Array): string {
  return textOf(bodyOf(message));
}

export function statusOf(response: Uint8Array): number {
  return Number(textOf(response.subarray(0, 16)).split(" ")[1]);
}

/** The IMF-fixdate form used by the `Date` header. */
export function httpDate(date: Date): string {
  return date.toUTCString();
}
