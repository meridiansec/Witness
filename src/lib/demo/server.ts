// How Harbor Market's API answers. History, Replay, Fuzz and the saved flow run all
// build their messages here, so the same request always gets the same kind of reply.

import { demoSuffix } from "./ids";
import { httpDate, requestBytes, responseBytes, type Header } from "./http";
import {
  API_ORIGIN,
  SESSION_COOKIE,
  TOKEN_LIFETIME_SECONDS,
  USER_AGENT,
  WWW_ORIGIN,
  knownOrder,
  type Account,
  type Order,
  type Story,
} from "./story";

export type ApiRequestInput = {
  method: string;
  /** Path and query below the API origin, such as `/v1/orders/50218`. */
  path: string;
  /** The signed-in customer, or null for a request without credentials. */
  as: Account | null;
  /** Storefront page the browser was on. */
  referer?: string;
  json?: unknown;
};

export function apiUrl(path: string): string {
  return `${API_ORIGIN}${path}`;
}

export function apiRequest(input: ApiRequestInput): Uint8Array {
  const headers: Header[] = [
    ["User-Agent", USER_AGENT],
    ["Accept", "application/json"],
    ["Accept-Language", "en-GB,en;q=0.9"],
    ["Accept-Encoding", "gzip, deflate, br"],
    ["Origin", WWW_ORIGIN],
    ["Referer", `${WWW_ORIGIN}${input.referer ?? "/"}`],
  ];
  if (input.as) {
    headers.push(["Authorization", input.as.bearer]);
    headers.push(["Cookie", `${SESSION_COOKIE}=${input.as.session}`]);
  }
  if (input.json !== undefined) headers.push(["Content-Type", "application/json"]);
  return requestBytes({
    method: input.method,
    url: apiUrl(input.path),
    headers,
    body: input.json === undefined ? undefined : JSON.stringify(input.json),
  });
}

export type ApiResponseInput = {
  status: number;
  /** When the response was sent; also seeds the request id. */
  at: Date;
  json?: unknown;
  headers?: readonly Header[];
};

export function requestId(at: Date, status: number): string {
  return `req_${demoSuffix(`request:${at.toISOString()}:${status}`, 16)}`;
}

export function apiResponse(input: ApiResponseInput): Uint8Array {
  const headers: Header[] = [["Date", httpDate(input.at)]];
  if (input.json !== undefined) headers.push(["Content-Type", "application/json; charset=utf-8"]);
  headers.push(
    ["Cache-Control", "no-store"],
    ["X-Request-Id", requestId(input.at, input.status)],
    ["Access-Control-Allow-Origin", WWW_ORIGIN],
    ["Access-Control-Allow-Credentials", "true"],
    ["Vary", "Origin"],
    ...(input.headers ?? []),
  );
  return responseBytes({
    status: input.status,
    headers,
    body: input.json === undefined ? undefined : JSON.stringify(input.json),
  });
}

export function errorBody(code: string, message: string, extra: Record<string, string> = {}) {
  return { error: { code, message, ...extra } };
}

export function unauthorized(at: Date): Uint8Array {
  return apiResponse({
    status: 401,
    at,
    json: errorBody("unauthorized", "Authentication is required."),
    headers: [["WWW-Authenticate", 'Bearer realm="harbormarket"']],
  });
}

export const RETRY_AFTER_SECONDS = 30;

export function rateLimited(at: Date): Uint8Array {
  return apiResponse({
    status: 429,
    at,
    json: errorBody("rate_limited", `Too many requests. Try again in ${RETRY_AFTER_SECONDS} seconds.`),
    headers: [["Retry-After", String(RETRY_AFTER_SECONDS)]],
  });
}

export function orderNotFound(orderId: number | string, at: Date): Uint8Array {
  return apiResponse({
    status: 404,
    at,
    json: errorBody("order_not_found", `Order ${orderId} was not found.`),
  });
}

export function orderFound(order: Order, at: Date): Uint8Array {
  return apiResponse({ status: 200, at, json: order });
}

/**
 * `GET /v1/orders/{id}` as the store answers it today: any signed-in customer receives
 * any existing order. That missing ownership check is the finding the demo follows.
 */
export function orderLookup(story: Story, orderId: number, as: Account | null, at: Date): Uint8Array {
  if (!as) return unauthorized(at);
  const order = knownOrder(story, orderId);
  return order ? orderFound(order, at) : orderNotFound(orderId, at);
}

export function orderRequest(orderId: number | string, as: Account | null): Uint8Array {
  return apiRequest({ method: "GET", path: `/v1/orders/${orderId}`, as, referer: "/account/orders" });
}

/** The public profile of an account, as `/v1/me` and the login response return it. */
export function profile(account: Account, overrides: { phone?: string; marketingOptIn?: boolean } = {}) {
  return {
    id: account.id,
    name: account.name,
    email: account.email,
    role: account.role,
    phone: account.address?.phone ?? null,
    marketingOptIn: false,
    ...overrides,
  };
}

export function sessionSetCookie(account: Account): Header {
  return [
    "Set-Cookie",
    `${SESSION_COOKIE}=${account.session}; Domain=harbormarket.example; Path=/; Max-Age=${TOKEN_LIFETIME_SECONDS}; HttpOnly; Secure; SameSite=Lax`,
  ];
}

export function loginRequest(story: Story, account: Account): Uint8Array {
  return apiRequest({
    method: "POST",
    path: "/v1/auth/login",
    as: null,
    referer: "/login",
    json: { email: account.email, password: account.password, csrfToken: story.csrfToken },
  });
}

export function loginResponse(account: Account, at: Date, token = account.token): Uint8Array {
  return apiResponse({
    status: 200,
    at,
    json: { token, tokenType: "Bearer", expiresIn: TOKEN_LIFETIME_SECONDS, user: profile(account) },
    headers: [sessionSetCookie(account)],
  });
}
