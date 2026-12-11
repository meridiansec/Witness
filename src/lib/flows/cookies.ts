import type { EnvironmentVariable } from "$lib/types";
import {
  applyReplayEnvironment,
  isReplayEnvironmentVariableValid,
} from "$lib/replay-environments";
import { describeRequest, hostWithoutPort } from "$lib/flows/model";

export type JarCookie = {
  name: string;
  value: string;
  domain: string;
  hostOnly: boolean;
  path: string;
  secure: boolean;
  expiresAt: number | null;
};

export type CookieJar = { cookies: JarCookie[] };

export function createJar(): CookieJar {
  return { cookies: [] };
}

function defaultPath(requestPath: string): string {
  const path = requestPath.split(/[?#]/)[0] ?? "";
  if (!path.startsWith("/")) return "/";
  const last = path.lastIndexOf("/");
  return last <= 0 ? "/" : path.slice(0, last);
}

function domainMatches(host: string, domain: string): boolean {
  return host === domain || host.endsWith(`.${domain}`);
}

function pathMatches(requestPath: string, cookiePath: string): boolean {
  if (requestPath === cookiePath) return true;
  if (!requestPath.startsWith(cookiePath)) return false;
  return cookiePath.endsWith("/") || requestPath[cookiePath.length] === "/";
}

function parseSetCookie(
  header: string,
  host: string,
  requestPath: string,
  nowMs: number,
): JarCookie | null {
  const parts = header.split(";");
  const first = parts[0] ?? "";
  const equals = first.indexOf("=");
  if (equals <= 0) return null;
  const name = first.slice(0, equals).trim();
  const value = first.slice(equals + 1).trim();
  if (!name) return null;

  let domain = host;
  let hostOnly = true;
  let path = defaultPath(requestPath);
  let secure = false;
  let expiresAt: number | null = null;
  let maxAge: number | null = null;

  for (const attribute of parts.slice(1)) {
    const separator = attribute.indexOf("=");
    const key = (separator < 0 ? attribute : attribute.slice(0, separator)).trim().toLowerCase();
    const attributeValue = separator < 0 ? "" : attribute.slice(separator + 1).trim();
    if (key === "domain" && attributeValue) {
      const requested = attributeValue.replace(/^\./, "").toLowerCase();
      if (!domainMatches(host, requested)) return null;
      domain = requested;
      hostOnly = false;
    } else if (key === "path" && attributeValue.startsWith("/")) {
      path = attributeValue;
    } else if (key === "secure") {
      secure = true;
    } else if (key === "max-age" && /^-?\d+$/.test(attributeValue)) {
      maxAge = Number(attributeValue);
    } else if (key === "expires") {
      const parsed = Date.parse(attributeValue);
      if (!Number.isNaN(parsed)) expiresAt = parsed;
    }
  }
  if (maxAge !== null) expiresAt = maxAge <= 0 ? 0 : nowMs + maxAge * 1000;
  return { name, value, domain, hostOnly, path, secure, expiresAt };
}

function expired(cookie: JarCookie, nowMs: number): boolean {
  return cookie.expiresAt !== null && cookie.expiresAt <= nowMs;
}

export function storeSetCookies(
  jar: CookieJar,
  headers: string[],
  requestHost: string,
  requestPath: string,
  nowMs: number,
): number {
  const host = hostWithoutPort(requestHost);
  let changes = 0;
  for (const header of headers) {
    const cookie = parseSetCookie(header, host, requestPath, nowMs);
    if (!cookie) continue;
    const index = jar.cookies.findIndex(
      (existing) =>
        existing.name === cookie.name &&
        existing.domain === cookie.domain &&
        existing.path === cookie.path,
    );
    if (expired(cookie, nowMs)) {
      if (index >= 0) {
        jar.cookies.splice(index, 1);
        changes += 1;
      }
      continue;
    }
    if (index >= 0) jar.cookies[index] = cookie;
    else jar.cookies.push(cookie);
    changes += 1;
  }
  return changes;
}

export function cookiesForRequest(
  jar: CookieJar,
  host: string,
  requestPath: string,
  secureTransport: boolean,
  nowMs: number,
): JarCookie[] {
  const bareHost = hostWithoutPort(host);
  const path = requestPath.split(/[?#]/)[0] || "/";
  const matching = jar.cookies
    .filter((cookie) => !expired(cookie, nowMs))
    .filter((cookie) => (cookie.hostOnly ? bareHost === cookie.domain : domainMatches(bareHost, cookie.domain)))
    .filter((cookie) => pathMatches(path, cookie.path))
    .filter((cookie) => !cookie.secure || secureTransport);
  const ordered = matching
    .map((cookie, index) => ({ cookie, index }))
    .sort((left, right) => right.cookie.path.length - left.cookie.path.length || left.index - right.index)
    .map((entry) => entry.cookie);
  const seen = new Set<string>();
  return ordered.filter((cookie) => {
    if (seen.has(cookie.name)) return false;
    seen.add(cookie.name);
    return true;
  });
}

export function applyJarToRequest(
  jar: CookieJar,
  raw: Uint8Array,
  secureTransport: boolean,
  nowMs: number,
  skipNames: ReadonlySet<string> = new Set(),
): { raw: Uint8Array; applied: string[] } {
  const description = describeRequest(raw);
  const cookies = cookiesForRequest(
    jar,
    description.host,
    description.path,
    secureTransport,
    nowMs,
  ).filter((cookie) => !skipNames.has(cookie.name));
  const variables: EnvironmentVariable[] = cookies
    .map((cookie, index) => ({
      id: `jar-${index}`,
      kind: "cookie" as const,
      key: cookie.name,
      value: cookie.value,
      enabled: true,
    }))
    .filter(isReplayEnvironmentVariableValid);
  if (!variables.length) return { raw, applied: [] };
  return {
    raw: applyReplayEnvironment(raw, variables),
    applied: variables.map((variable) => variable.key),
  };
}
