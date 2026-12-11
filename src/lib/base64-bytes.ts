type NativeBase64 = {
  fromBase64?: (value: string) => Uint8Array;
};

const DECODE_CHUNK = 1 << 16;
const ENCODE_CHUNK = 3 << 14;

export function bytesFromBase64(value: string): Uint8Array {
  const native = Uint8Array as unknown as NativeBase64;
  if (typeof native.fromBase64 === "function") return native.fromBase64(value);
  const padding = value.endsWith("==") ? 2 : value.endsWith("=") ? 1 : 0;
  const bytes = new Uint8Array(Math.floor(value.length / 4) * 3 - padding);
  let offset = 0;
  for (let start = 0; start < value.length; start += DECODE_CHUNK) {
    const binary = atob(value.slice(start, start + DECODE_CHUNK));
    for (let index = 0; index < binary.length; index += 1) bytes[offset++] = binary.charCodeAt(index);
  }
  return bytes;
}

export function base64FromBytes(bytes: Uint8Array): string {
  const native = bytes as Uint8Array & { toBase64?: () => string };
  if (typeof native.toBase64 === "function") return native.toBase64();
  const parts: string[] = [];
  for (let start = 0; start < bytes.length; start += ENCODE_CHUNK) {
    const chunk = bytes.subarray(start, start + ENCODE_CHUNK) as unknown as number[];
    parts.push(btoa(String.fromCharCode.apply(null, chunk)));
  }
  return parts.join("");
}
