// Builders and readers for raw HTTP/1.1 messages used across test files.

export type LineEnding = "\r\n" | "\n";

export type ParsedHttpMessage = {
  startLine: string;
  headers: { name: string; value: string }[];
  body: string;
};

const encoder = new TextEncoder();
const decoder = new TextDecoder();

/** Joins a start line, header lines and a body into a raw HTTP message. */
export function httpMessage(
  startLine: string,
  headers: string[] = [],
  body = "",
  lineEnding: LineEnding = "\r\n",
): string {
  return [startLine, ...headers].join(lineEnding) + lineEnding + lineEnding + body;
}

export function httpBytes(text: string): Uint8Array {
  return encoder.encode(text);
}

export function httpText(bytes: Uint8Array): string {
  return decoder.decode(bytes);
}

/** Splits a CRLF-delimited message produced by Witness into its parts. */
export function readHttpMessage(raw: string | Uint8Array): ParsedHttpMessage {
  const text = typeof raw === "string" ? raw : httpText(raw);
  const separator = text.indexOf("\r\n\r\n");
  if (separator < 0) throw new Error("The message has no blank line after its headers");
  const [startLine = "", ...headerLines] = text.slice(0, separator).split("\r\n");
  const headers = headerLines.map((line) => {
    const colon = line.indexOf(":");
    if (colon <= 0) throw new Error(`Malformed header line: ${line}`);
    return { name: line.slice(0, colon), value: line.slice(colon + 1).trim() };
  });
  return { startLine, headers, body: text.slice(separator + 4) };
}

/** Returns the values of every header with the given name, compared case-insensitively. */
export function headerValues(message: ParsedHttpMessage, name: string): string[] {
  const key = name.toLowerCase();
  return message.headers.filter((header) => header.name.toLowerCase() === key).map((header) => header.value);
}

/** Returns the value of a header that must appear at most once. */
export function headerValue(message: ParsedHttpMessage, name: string): string | undefined {
  const values = headerValues(message, name);
  if (values.length > 1) throw new Error(`Expected one ${name} header, found ${values.length}`);
  return values[0];
}
