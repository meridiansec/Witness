import type { FlowGenerator, FlowSource } from "$lib/types";

export type RandomSource = () => number;

const LOWER = "abcdefghijklmnopqrstuvwxyz";
const UPPER = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const DIGITS = "0123456789";
const SYMBOLS = "!@#$%^&*-_=+?";

export function secureRandom(): number {
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    const buffer = new Uint32Array(1);
    crypto.getRandomValues(buffer);
    return buffer[0] / 0x1_0000_0000;
  }
  return Math.random();
}

function pick(random: RandomSource, alphabet: string): string {
  return alphabet[Math.min(alphabet.length - 1, Math.floor(random() * alphabet.length))];
}

export function randomFromCharset(random: RandomSource, charset: string, length: number): string {
  const alphabet = Array.from(charset).length > 0 ? charset : "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
  const size = Math.min(256, Math.max(1, Math.trunc(length) || 1));
  return sample(random, alphabet, size);
}

function sample(random: RandomSource, alphabet: string, length: number): string {
  let value = "";
  for (let index = 0; index < length; index += 1) value += pick(random, alphabet);
  return value;
}

function shuffle(random: RandomSource, characters: string[]): string[] {
  const result = [...characters];
  for (let index = result.length - 1; index > 0; index -= 1) {
    const other = Math.floor(random() * (index + 1));
    [result[index], result[other]] = [result[other], result[index]];
  }
  return result;
}

export function generateValue(
  generator: FlowGenerator,
  length: number,
  random: RandomSource,
  nowMs: number,
): string {
  const size = Math.min(256, Math.max(1, Math.trunc(length) || 12));
  switch (generator) {
    case "email":
      return `witness.${sample(random, LOWER + DIGITS, 10)}@example.test`;
    case "username":
      return `user_${sample(random, LOWER + DIGITS, 8)}`;
    case "password": {
      const total = Math.max(12, size);
      const required = [
        pick(random, UPPER),
        pick(random, LOWER),
        pick(random, DIGITS),
        pick(random, SYMBOLS),
      ];
      const rest = Array.from({ length: total - required.length }, () =>
        pick(random, UPPER + LOWER + DIGITS + SYMBOLS),
      );
      return shuffle(random, [...required, ...rest]).join("");
    }
    case "uuid": {
      const hex = (count: number) => sample(random, "0123456789abcdef", count);
      return `${hex(8)}-${hex(4)}-4${hex(3)}-${pick(random, "89ab")}${hex(3)}-${hex(12)}`;
    }
    case "string":
      return sample(random, LOWER + UPPER + DIGITS, size);
    case "digits":
      return sample(random, DIGITS, size);
    case "timestamp":
      return String(Math.trunc(nowMs));
    case "unixTime":
      return String(Math.floor(nowMs / 1000));
    case "isoDate":
      return new Date(nowMs).toISOString();
  }
}

export function evaluatePreSendSource(
  source: FlowSource,
  random: RandomSource,
  nowMs: number,
): string | null {
  if (source.type === "constant") return source.value;
  if (source.type === "generator") {
    return generateValue(source.generator, source.length, random, nowMs);
  }
  return null;
}

export const GENERATOR_LABELS: Record<FlowGenerator, string> = {
  email: "Email address",
  username: "Username",
  password: "Strong password",
  uuid: "UUID",
  string: "Random string",
  digits: "Random digits",
  timestamp: "Timestamp (ms)",
  unixTime: "Unix time (s)",
  isoDate: "ISO date",
};
