// Identifiers for demo records. They are derived from a name instead of drawn at
// random so that every module refers to the same record by the same id.

function fnv1a(text: string): number {
  let hash = 0x811c9dc5;
  for (let index = 0; index < text.length; index += 1) {
    hash ^= text.charCodeAt(index);
    hash = Math.imul(hash, 0x01000193);
  }
  return hash >>> 0;
}

function hex(name: string, length: number): string {
  let digits = "";
  for (let round = 0; digits.length < length; round += 1) {
    digits += fnv1a(`harbor-market-demo:${name}:${round}`).toString(16).padStart(8, "0");
  }
  return digits.slice(0, length);
}

/** A version-4-shaped UUID that is always the same for the same name. */
export function demoUuid(name: string): string {
  const digits = hex(name, 32);
  const variant = "89ab"[parseInt(digits[16], 16) % 4];
  return [
    digits.slice(0, 8),
    digits.slice(8, 12),
    `4${digits.slice(13, 16)}`,
    `${variant}${digits.slice(17, 20)}`,
    digits.slice(20, 32),
  ].join("-");
}

/** A short lowercase hexadecimal suffix that is always the same for the same name. */
export function demoSuffix(name: string, length = 8): string {
  return hex(name, length);
}
