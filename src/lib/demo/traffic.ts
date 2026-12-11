// The captured browsing session: every exchange in History, the scope rules, the
// slices and the JScout findings. This is what the backend seeds in one call.

import { base64FromBytes } from "$lib/base64-bytes";
import type {
  DemoJscoutScan,
  DemoProjectSeed,
  DemoScopeRule,
  DemoSlice,
  HistoryEntry,
  InterceptEntry,
  JscoutFindingKind,
  JscoutSeverity,
  SliceClause,
  SlicePredicate,
} from "$lib/types";

import { demoUuid } from "./ids";
import { bodyOf, bodyTextOf, httpDate, requestBytes, responseBytes, statusOf, textOf, type Header } from "./http";
import {
  apiRequest,
  apiResponse,
  apiUrl,
  errorBody,
  loginRequest,
  loginResponse,
  orderLookup,
  orderRequest,
  profile,
  rateLimited,
  unauthorized,
} from "./server";
import {
  BUNDLE,
  BUNDLE_PATH,
  FONT_STYLESHEET,
  FONT_STYLESHEET_URL,
  LOGO_PATH,
  PIXEL_PNG,
  SOURCE_MAP_NAME,
  STYLESHEET,
  STYLESHEET_PATH,
  accountPage,
  cartPage,
  categoryPage,
  checkoutPage,
  landingPage,
  loginPage,
  ordersPage,
} from "./storefront";
import {
  ALICE_ORDER_ID,
  ANALYTICS_HOST,
  API_HOST,
  BOB_ORDER_ID,
  CURRENCY,
  MAPS_PUBLIC_KEY,
  MOMENTS,
  NEXT_ORDER_ID,
  SESSION_COOKIE,
  STATIC_ORIGIN,
  USER_AGENT,
  WWW_ORIGIN,
  orderLine,
  type Account,
  type Order,
  type Product,
  type Story,
} from "./story";

export const SLICE_API = "API";
export const SLICE_ERRORS = "Errors";
export const SLICE_AUTH = "Auth";

/** Every scan target JScout offers, in the order its own scan summary lists them. */
export const JSCOUT_TARGETS = "endpoints,secrets,keys,forms,fileUploads,sourceMaps,riskySinks";

/** Exchanges other modules look up by name instead of by position. */
export type ExchangeKey =
  | "landing"
  | "bundle"
  | "sessionCheck"
  | "loginPage"
  | "login"
  | "me"
  | "productSearch"
  | "addToCart"
  | "cart"
  | "checkoutFailed"
  | "checkout"
  | "orders"
  | "orderAlice"
  | "orderBob"
  | "orderWithoutToken"
  | "orderRateLimited"
  | "accountPage"
  | "profileUpdate";

export type DemoExchange = {
  key: ExchangeKey | null;
  /** Position in History, starting at 1. */
  sequence: number;
  id: string;
  method: string;
  url: string;
  timestamp: string;
  durationMs: number;
  scoped: boolean;
  request: Uint8Array;
  response: Uint8Array;
  status: number;
  sliceNames: string[];
};

export type DemoTraffic = {
  scope: DemoScopeRule[];
  slices: DemoSlice[];
  exchanges: DemoExchange[];
  jscout: DemoJscoutScan[];
  exchange(key: ExchangeKey): DemoExchange;
};

export const SCOPE_RULES: DemoScopeRule[] = [
  { pattern: "harbormarket.example", isRegex: false, includeSubdomains: true, isInScope: true },
  { pattern: ANALYTICS_HOST, isRegex: false, includeSubdomains: false, isInScope: false },
];

function clause(predicate: SlicePredicate): SliceClause {
  return { negated: false, predicate };
}

export const SLICES: DemoSlice[] = [
  { name: SLICE_API, clauses: [clause({ kind: "host", value: API_HOST, mode: "exact" })] },
  { name: SLICE_ERRORS, clauses: [clause({ kind: "status", codes: [], classes: [4, 5] })] },
  {
    name: SLICE_AUTH,
    clauses: [
      clause({ kind: "host", value: API_HOST, mode: "exact" }),
      clause({ kind: "header", location: "request", name: "Authorization" }),
    ],
  },
];

function headerNames(message: Uint8Array): string[] {
  const head = textOf(message).split("\r\n\r\n", 1)[0];
  return head.split("\r\n").slice(1).map((line) => line.slice(0, line.indexOf(":")).toLowerCase());
}

function hostMatches(host: string, value: string, mode: "exact" | "domain" | "subdomain"): boolean {
  if (mode === "exact") return host === value;
  const below = host.endsWith(`.${value}`);
  return mode === "subdomain" ? below : below || host === value;
}

/** Mirrors the backend's slice matching for the predicates the demo slices use. */
export function sliceMatches(clauses: readonly SliceClause[], exchange: Pick<DemoExchange, "method" | "url" | "status" | "request" | "response">): boolean {
  if (!clauses.length) return false;
  return clauses.every(({ negated, predicate }) => {
    let matched: boolean;
    switch (predicate.kind) {
      case "host":
        matched = hostMatches(new URL(exchange.url).hostname, predicate.value, predicate.mode);
        break;
      case "method":
        matched = predicate.methods.some((method) => method.toUpperCase() === exchange.method.toUpperCase());
        break;
      case "status":
        matched = predicate.codes.includes(exchange.status) || predicate.classes.includes(Math.floor(exchange.status / 100));
        break;
      case "substring":
        matched = textOf(predicate.location === "request" ? exchange.request : exchange.response).includes(predicate.value);
        break;
      case "header": {
        const name = predicate.name.toLowerCase();
        const sides = predicate.location === "either" ? [exchange.request, exchange.response] : [predicate.location === "request" ? exchange.request : exchange.response];
        matched = sides.some((side) => headerNames(side).includes(name));
        break;
      }
    }
    return matched !== negated;
  });
}

type Draft = {
  key?: ExchangeKey;
  /** Seconds after the start of the capture. */
  at: number;
  durationMs: number;
  method: string;
  url: string;
  request: Uint8Array;
  response: (sentAt: Date) => Uint8Array;
};

function productSummary(product: Product) {
  return {
    id: product.id,
    name: product.name,
    category: product.category,
    unitPrice: product.unitPrice,
    currency: CURRENCY,
    inStock: product.inStock,
    image: `${STATIC_ORIGIN}${product.image}`,
  };
}

const PRODUCT_DETAILS: Record<number, { description: string; rating: number; reviewCount: number }> = {
  3107: { description: "Steel mug with a speckled enamel finish. Holds 350 ml and is safe on a camp stove.", rating: 4.7, reviewCount: 212 },
  4420: { description: "Brass-trimmed lantern with a wind-resistant chimney. Burns for 20 hours per fill.", rating: 4.5, reviewCount: 88 },
};

function orderSummary(order: Order) {
  return {
    id: order.id,
    status: order.status,
    placedAt: order.placedAt,
    itemCount: order.items.reduce((sum, line) => sum + line.quantity, 0),
    total: order.total,
    currency: order.currency,
  };
}

/** The response to a successful checkout: a summary of the order that was created. */
export function checkoutResponse(order: Order, at: Date): Uint8Array {
  return apiResponse({
    status: 201,
    at,
    json: { order: orderSummary(order), receiptUrl: `${WWW_ORIGIN}/account/orders/${order.id}/receipt` },
    headers: [["Location", `/v1/orders/${order.id}`]],
  });
}

export function checkoutRequest(account: Account): Uint8Array {
  return apiRequest({
    method: "POST",
    path: "/v1/checkout",
    as: account,
    referer: "/checkout",
    json: { addressId: "addr_default", shippingMethod: "standard", paymentMethodId: "pm_demo_saved_card" },
  });
}

export function addToCartRequest(account: Account, productId: number, quantity: number): Uint8Array {
  return apiRequest({
    method: "POST",
    path: "/v1/cart/items",
    as: account,
    referer: `/products/${productId}`,
    json: { productId, quantity },
  });
}

/** The response to adding a line to the cart, with the cart totals after the change. */
export function addToCartResponse(itemId: number, productId: number, quantity: number, cart: { itemCount: number; subtotal: number }, at: Date): Uint8Array {
  return apiResponse({
    status: 201,
    at,
    json: { item: { id: itemId, ...orderLine(productId, quantity) }, cart: { ...cart, currency: CURRENCY } },
  });
}

export function productSearchRequest(account: Account | null, category: string, sort = ""): Uint8Array {
  return apiRequest({
    method: "GET",
    path: `/v1/products?category=${category}${sort ? `&sort=${sort}` : ""}`,
    as: account,
    referer: `/products?category=${category}`,
  });
}

export function productSearchResponse(story: Story, category: string, at: Date, sort = ""): Uint8Array {
  const matching = story.products.filter((product) => category === "featured" ? product.inStock : product.category === category);
  const items = sort === "price_asc" ? [...matching].sort((left, right) => left.unitPrice - right.unitPrice) : matching;
  return apiResponse({ status: 200, at, json: { category, total: items.length, items: items.map(productSummary) } });
}

/** What the profile update changes: a new phone number and the marketing opt-in. */
const UPDATED_PROFILE = { phone: "+44 1632 960155", marketingOptIn: true };

export function profileUpdateRequest(account: Account): Uint8Array {
  return apiRequest({
    method: "PATCH",
    path: "/v1/me",
    as: account,
    referer: "/account",
    json: { name: account.name, ...UPDATED_PROFILE },
  });
}

export function profileUpdateResponse(account: Account, at: Date): Uint8Array {
  return apiResponse({
    status: 200,
    at,
    json: profile(account, UPDATED_PROFILE),
  });
}

function drafts(story: Story): Draft[] {
  const { alice } = story.accounts;
  const list: Draft[] = [];
  const wwwCookies = (signedIn: boolean) => signedIn ? `${story.csrfCookie}; ${SESSION_COOKIE}=${alice.session}` : "";

  const page = (at: number, durationMs: number, path: string, html: string, options: { key?: ExchangeKey; referer?: string; signedIn?: boolean; setCookie?: string } = {}) => {
    const headers: Header[] = [
      ["User-Agent", USER_AGENT],
      ["Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8"],
      ["Accept-Language", "en-GB,en;q=0.9"],
      ["Accept-Encoding", "gzip, deflate, br"],
      ["Upgrade-Insecure-Requests", "1"],
    ];
    if (options.referer) headers.push(["Referer", `${WWW_ORIGIN}${options.referer}`]);
    const cookie = options.signedIn === undefined ? "" : options.signedIn ? wwwCookies(true) : story.csrfCookie;
    if (cookie) headers.push(["Cookie", cookie]);
    const url = `${WWW_ORIGIN}${path}`;
    list.push({
      key: options.key,
      at,
      durationMs,
      method: "GET",
      url,
      request: requestBytes({ method: "GET", url, headers }),
      response: (sentAt) => responseBytes({
        status: 200,
        headers: [
          ["Date", httpDate(sentAt)],
          ["Content-Type", "text/html; charset=utf-8"],
          ["Cache-Control", options.signedIn ? "private, no-store" : "no-cache"],
          ...(options.setCookie ? [["Set-Cookie", options.setCookie] as const] : []),
          ["Strict-Transport-Security", "max-age=31536000; includeSubDomains"],
          ["X-Content-Type-Options", "nosniff"],
          ["X-Frame-Options", "DENY"],
          ["Referrer-Policy", "strict-origin-when-cross-origin"],
        ],
        body: html,
      }),
    });
  };

  const asset = (at: number, durationMs: number, url: string, accept: string, contentType: string, body: string | Uint8Array, options: { key?: ExchangeKey; referer?: string; etag: string }) => {
    list.push({
      key: options.key,
      at,
      durationMs,
      method: "GET",
      url,
      request: requestBytes({
        method: "GET",
        url,
        headers: [
          ["User-Agent", USER_AGENT],
          ["Accept", accept],
          ["Accept-Language", "en-GB,en;q=0.9"],
          ["Accept-Encoding", "gzip, deflate, br"],
          ["Referer", `${WWW_ORIGIN}${options.referer ?? "/"}`],
        ],
      }),
      response: (sentAt) => responseBytes({
        status: 200,
        headers: [
          ["Date", httpDate(sentAt)],
          ["Content-Type", contentType],
          ["Cache-Control", "public, max-age=31536000, immutable"],
          ["ETag", `"${options.etag}"`],
          ["Access-Control-Allow-Origin", "*"],
          ["X-Content-Type-Options", "nosniff"],
        ],
        body,
      }),
    });
  };

  const beacon = (at: number, event: string, pagePath: string, extra: Record<string, string | number> = {}) => {
    const url = `https://${ANALYTICS_HOST}/collect`;
    list.push({
      at,
      durationMs: 38,
      method: "POST",
      url,
      request: requestBytes({
        method: "POST",
        url,
        headers: [
          ["User-Agent", USER_AGENT],
          ["Accept", "*/*"],
          ["Accept-Language", "en-GB,en;q=0.9"],
          ["Accept-Encoding", "gzip, deflate, br"],
          ["Content-Type", "text/plain;charset=UTF-8"],
          ["Origin", WWW_ORIGIN],
          ["Referer", `${WWW_ORIGIN}/`],
        ],
        body: JSON.stringify({ event, page: pagePath, ...extra }),
      }),
      response: (sentAt) => responseBytes({
        status: 204,
        headers: [
          ["Date", httpDate(sentAt)],
          ["Access-Control-Allow-Origin", WWW_ORIGIN],
          ["Access-Control-Allow-Credentials", "true"],
          ["Cache-Control", "no-store"],
        ],
      }),
    });
  };

  const api = (at: number, durationMs: number, method: string, path: string, request: Uint8Array, response: (sentAt: Date) => Uint8Array, key?: ExchangeKey) => {
    list.push({ key, at, durationMs, method, url: apiUrl(path), request, response });
  };

  const get = (at: number, durationMs: number, path: string, referer: string, as: Account | null, response: (sentAt: Date) => Uint8Array, key?: ExchangeKey) => {
    api(at, durationMs, "GET", path, apiRequest({ method: "GET", path, as, referer }), response, key);
  };

  const json = (status: number, body: unknown) => (sentAt: Date) => apiResponse({ status, at: sentAt, json: body });

  // Landing page and its assets.
  page(0, 142, "/", landingPage(), { key: "landing" });
  asset(0.4, 24, FONT_STYLESHEET_URL, "text/css,*/*;q=0.1", "text/css; charset=utf-8", FONT_STYLESHEET, { etag: "inter-v13-400-600" });
  asset(0.5, 31, `${STATIC_ORIGIN}${STYLESHEET_PATH}`, "text/css,*/*;q=0.1", "text/css; charset=utf-8", STYLESHEET, { etag: "4f2a1c-css" });
  asset(0.6, 46, `${STATIC_ORIGIN}${BUNDLE_PATH}`, "*/*", "application/javascript; charset=utf-8", BUNDLE, { key: "bundle", etag: "4f2a1c-js" });
  asset(0.9, 19, `${STATIC_ORIGIN}${LOGO_PATH}`, "image/avif,image/webp,image/apng,image/*,*/*;q=0.8", "image/png", PIXEL_PNG, { etag: "logo-2f81" });
  beacon(1.4, "pageview", "/");
  get(1.5, 88, "/v1/products?category=featured", "/", null, (sentAt) => productSearchResponse(story, "featured", sentAt));
  get(1.6, 41, "/v1/me", "/", null, unauthorized, "sessionCheck");

  // Sign in.
  page(118, 96, "/login", loginPage(story), {
    key: "loginPage",
    referer: "/",
    setCookie: `${story.csrfCookie}; Path=/; Secure; SameSite=Strict`,
  });
  beacon(118.9, "pageview", "/login");
  api(MOMENTS.aliceLogin, 187, "POST", "/v1/auth/login", loginRequest(story, alice), (sentAt) => loginResponse(alice, sentAt), "login");
  page(151, 104, "/", landingPage(), { referer: "/login", signedIn: true });
  beacon(151.8, "pageview", "/", { signedIn: 1 });
  get(151.9, 52, "/v1/me", "/", alice, json(200, profile(alice)), "me");
  get(152.1, 79, "/v1/products?category=featured", "/", alice, (sentAt) => productSearchResponse(story, "featured", sentAt));

  // Browse the catalogue.
  page(214, 91, "/products?category=kitchen", categoryPage("kitchen"), { referer: "/", signedIn: true });
  beacon(214.8, "pageview", "/products");
  api(214.9, 74, "GET", "/v1/products?category=kitchen", productSearchRequest(alice, "kitchen"), (sentAt) => productSearchResponse(story, "kitchen", sentAt), "productSearch");
  asset(215.3, 17, `${STATIC_ORIGIN}/img/products/3107.png`, "image/avif,image/webp,image/apng,image/*,*/*;q=0.8", "image/png", PIXEL_PNG, { referer: "/products?category=kitchen", etag: "product-3107" });
  get(262, 58, "/v1/products/3107", "/products/3107", alice, json(200, { ...productSummary(story.product(3107)), ...PRODUCT_DETAILS[3107] }));
  get(262.1, 66, "/v1/products/3107/reviews", "/products/3107", alice, json(200, {
    productId: 3107,
    total: 212,
    items: [
      { id: 90412, rating: 5, title: "Sturdy and well finished", author: "Verified buyer", createdAt: story.ago(9 * 24 * 60 * 60).toISOString() },
      { id: 90377, rating: 4, title: "Good size for coffee", author: "Verified buyer", createdAt: story.ago(15 * 24 * 60 * 60).toISOString() },
    ],
  }));
  api(301, 112, "POST", "/v1/cart/items", addToCartRequest(alice, 3107, 1), (sentAt) => addToCartResponse(88121, 3107, 1, { itemCount: 1, subtotal: 1400 }, sentAt), "addToCart");
  beacon(301.3, "add_to_cart", "/products/3107", { productId: 3107 });
  get(340, 63, "/v1/search/suggest?q=lantern", "/products/3107", alice, json(200, { query: "lantern", suggestions: [{ id: 4420, name: "Storm Lantern" }] }));
  page(352, 89, "/products?category=outdoor", categoryPage("outdoor"), { referer: "/products?category=kitchen", signedIn: true });
  api(352.7, 71, "GET", "/v1/products?category=outdoor", productSearchRequest(alice, "outdoor"), (sentAt) => productSearchResponse(story, "outdoor", sentAt));
  api(371, 77, "GET", "/v1/products?category=outdoor&sort=price_asc", productSearchRequest(alice, "outdoor", "price_asc"), (sentAt) => productSearchResponse(story, "outdoor", sentAt, "price_asc"));
  get(398, 55, "/v1/products/4420", "/products/4420", alice, json(200, { ...productSummary(story.product(4420)), ...PRODUCT_DETAILS[4420] }));
  get(426, 47, "/v1/products/9999", "/products/9999", alice, json(404, errorBody("product_not_found", "Product 9999 was not found.")));
  api(452, 108, "POST", "/v1/cart/items", addToCartRequest(alice, 4420, 2), (sentAt) => addToCartResponse(88122, 4420, 2, { itemCount: 3, subtotal: 8600 }, sentAt));
  beacon(452.3, "add_to_cart", "/products/4420", { productId: 4420 });

  // Cart and checkout.
  page(488, 93, "/cart", cartPage(), { referer: "/products?category=outdoor", signedIn: true });
  beacon(488.8, "pageview", "/cart");
  get(488.9, 69, "/v1/cart", "/cart", alice, json(200, {
    items: [{ id: 88121, ...orderLine(3107, 1) }, { id: 88122, ...orderLine(4420, 2) }],
    itemCount: 3,
    subtotal: story.orders.alice.subtotal,
    currency: CURRENCY,
  }), "cart");
  api(521, 84, "POST", "/v1/cart/coupon", apiRequest({ method: "POST", path: "/v1/cart/coupon", as: alice, referer: "/cart", json: { code: "WELCOME10" } }), json(422, errorBody("coupon_not_applicable", "This code is only valid on a first order.")));
  page(556, 97, "/checkout", checkoutPage(), { referer: "/cart", signedIn: true });
  beacon(556.8, "pageview", "/checkout");
  get(556.9, 61, "/v1/me/addresses", "/checkout", alice, json(200, { items: [{ id: "addr_default", isDefault: true, ...alice.address }] }));
  get(557.1, 92, "/v1/shipping/rates?postalCode=PH1%204QS", "/checkout", alice, json(200, {
    postalCode: "PH1 4QS",
    rates: [
      { method: "standard", label: "Standard, 2 to 4 working days", amount: story.orders.alice.shipping, currency: CURRENCY },
      { method: "express", label: "Express, next working day", amount: 895, currency: CURRENCY },
    ],
  }));
  api(612, 5_043, "POST", "/v1/checkout", checkoutRequest(alice), (sentAt) => apiResponse({
    status: 500,
    at: sentAt,
    json: errorBody("internal_error", "The order could not be placed. No payment was taken."),
  }), "checkoutFailed");
  api(MOMENTS.aliceCheckout, 934, "POST", "/v1/checkout", checkoutRequest(alice), (sentAt) => checkoutResponse(story.orders.alice, sentAt), "checkout");
  beacon(641.4, "purchase", "/checkout", { orderId: ALICE_ORDER_ID, value: story.orders.alice.total });

  // Order history, then the finding: Alice's token reads Bob's order.
  page(668, 101, "/account/orders", ordersPage(), { referer: "/checkout", signedIn: true });
  beacon(668.8, "pageview", "/account/orders");
  get(668.9, 83, "/v1/orders", "/account/orders", alice, json(200, {
    total: 2,
    items: [orderSummary(story.orders.alice), orderSummary(story.orders.aliceEarlier)],
  }), "orders");
  const lookup = (at: number, durationMs: number, orderId: number, as: Account | null, key?: ExchangeKey) => {
    api(at, durationMs, "GET", `/v1/orders/${orderId}`, orderRequest(orderId, as), (sentAt) => orderLookup(story, orderId, as, sentAt), key);
  };
  lookup(684, 72, ALICE_ORDER_ID, alice, "orderAlice");
  lookup(803, 68, BOB_ORDER_ID, alice, "orderBob");
  lookup(861, 39, BOB_ORDER_ID, null, "orderWithoutToken");
  lookup(902, 51, NEXT_ORDER_ID, alice);
  lookup(903.6, 49, ALICE_ORDER_ID - 1, alice);
  lookup(904.9, 47, ALICE_ORDER_ID - 2, alice);
  lookup(906.1, 52, ALICE_ORDER_ID - 3, alice);
  api(907.2, 22, "GET", `/v1/orders/${ALICE_ORDER_ID - 4}`, orderRequest(ALICE_ORDER_ID - 4, alice), rateLimited, "orderRateLimited");

  // Account page and a profile update.
  page(962, 99, "/account", accountPage(story), { key: "accountPage", referer: "/account/orders", signedIn: true });
  beacon(962.8, "pageview", "/account");
  get(962.9, 57, "/v1/me", "/account", alice, json(200, profile(alice)));
  api(1_004, 131, "PATCH", "/v1/me", profileUpdateRequest(alice), (sentAt) => profileUpdateResponse(alice, sentAt), "profileUpdate");
  get(1_004.4, 54, "/v1/me", "/account", alice, json(200, profile(alice, UPDATED_PROFILE)));
  beacon(1_004.6, "profile_updated", "/account");

  return list;
}

const CONTEXT_BEFORE = 60;
const CONTEXT_AFTER = 90;

/** Where JScout would report `needle`: its line and the surrounding text on one line. */
function located(body: string, needle: string): { line: number; context: string } {
  const start = body.indexOf(needle);
  if (start < 0) throw new Error(`The demo response does not contain ${JSON.stringify(needle)}`);
  const end = start + needle.length;
  const context = body
    .slice(Math.max(0, start - CONTEXT_BEFORE), Math.min(body.length, end + CONTEXT_AFTER))
    .split(/\s+/)
    .filter(Boolean)
    .join(" ");
  return { line: body.slice(0, start).split("\n").length, context };
}

type FindingDraft = {
  kind: JscoutFindingKind;
  label: string;
  value: string;
  severity: JscoutSeverity;
  /** Text to locate when it differs from the reported value. */
  needle?: string;
  /** Form findings describe their fields instead of quoting the page. */
  context?: string;
};

function scan(exchange: DemoExchange, findings: FindingDraft[]): DemoJscoutScan {
  const body = bodyTextOf(exchange.response);
  return {
    requestId: exchange.id,
    targets: JSCOUT_TARGETS,
    findings: findings.map((finding) => {
      const place = located(body, finding.needle ?? finding.value);
      return {
        kind: finding.kind,
        label: finding.label,
        value: finding.value,
        context: finding.context ?? place.context,
        line: place.line,
        severity: finding.severity,
      };
    }),
  };
}

const BUNDLE_PATHS = [
  "/auth/login",
  "/me",
  "/me/addresses",
  "/me/avatar",
  "/products?category=",
  "/products/",
  "/search/suggest?q=",
  "/cart/items",
  "/cart",
  "/cart/coupon",
  "/shipping/rates?postalCode=",
  "/checkout",
  "/orders",
  "/orders/",
];

function jscoutScans(exchange: (key: ExchangeKey) => DemoExchange): DemoJscoutScan[] {
  const path = (value: string): FindingDraft => ({ kind: "endpoint", label: "path", value, severity: "info", needle: `"${value}"` });
  const query = (value: string, needle: string): FindingDraft => ({ kind: "parameter", label: "query", value, severity: "info", needle });
  return [
    scan(exchange("bundle"), [
      { kind: "endpoint", label: "URL", value: `https://${API_HOST}/v1`, severity: "info" },
      { kind: "endpoint", label: "URL", value: `https://${ANALYTICS_HOST}/collect`, severity: "info" },
      ...BUNDLE_PATHS.map(path),
      query("category", "?category="),
      query("q", "?q="),
      query("postalCode", "?postalCode="),
      { kind: "key", label: "Configured API key", value: MAPS_PUBLIC_KEY, severity: "low" },
      { kind: "fileUpload", label: "FormData file field", value: "avatar", severity: "low", needle: 't.append("avatar"' },
      { kind: "sourceMap", label: "source map", value: SOURCE_MAP_NAME, severity: "low", needle: `sourceMappingURL=${SOURCE_MAP_NAME}` },
    ]),
    scan(exchange("loginPage"), [
      {
        kind: "form",
        label: "POST",
        value: "POST /login",
        severity: "low",
        needle: '<form id="login-form"',
        context: "fields: csrf_token(hidden), email(email), password(password)",
      },
      { kind: "endpoint", label: "link", value: "/password/reset", severity: "info" },
    ]),
    scan(exchange("accountPage"), [
      {
        kind: "form",
        label: "POST",
        value: "POST /account",
        severity: "info",
        needle: '<form id="profile-form"',
        context: "fields: csrf_token(hidden), name(text), phone(tel), marketing_opt_in(checkbox)",
      },
      {
        kind: "form",
        label: "POST",
        value: "POST /account/avatar",
        severity: "info",
        needle: '<form id="avatar-form"',
        context: "fields: csrf_token(hidden), avatar(file) | enctype=multipart/form-data",
      },
      {
        kind: "fileUpload",
        label: "upload form",
        value: "POST /account/avatar",
        severity: "low",
        needle: '<form id="avatar-form"',
        context: "form with file upload | fields: csrf_token(hidden), avatar(file) | enctype=multipart/form-data",
      },
      { kind: "fileUpload", label: "file input", value: "avatar", severity: "low", needle: '<input type="file" name="avatar"' },
    ]),
  ];
}

export function buildTraffic(story: Story): DemoTraffic {
  const exchanges = drafts(story).map((draft, index): DemoExchange => {
    const sentAt = story.at(draft.at);
    const response = draft.response(new Date(sentAt.getTime() + draft.durationMs));
    const exchange = {
      key: draft.key ?? null,
      sequence: index + 1,
      id: demoUuid(`exchange:${index + 1}`),
      method: draft.method,
      url: draft.url,
      timestamp: sentAt.toISOString(),
      durationMs: draft.durationMs,
      scoped: new URL(draft.url).hostname.endsWith(".harbormarket.example"),
      request: draft.request,
      response,
      status: statusOf(response),
    };
    return {
      ...exchange,
      sliceNames: SLICES.filter((slice) => sliceMatches(slice.clauses, exchange)).map((slice) => slice.name),
    };
  });
  const exchange = (key: ExchangeKey) => {
    const found = exchanges.find((candidate) => candidate.key === key);
    if (!found) throw new Error(`The demo History has no ${key} exchange`);
    return found;
  };
  return { scope: SCOPE_RULES, slices: SLICES, exchanges, jscout: jscoutScans(exchange), exchange };
}

/** The History row the app shows for an exchange, as the backend derives it. */
export function historyEntry(exchange: DemoExchange): HistoryEntry {
  const url = new URL(exchange.url);
  const head = textOf(exchange.response).split("\r\n\r\n", 1)[0];
  const contentType = head.split("\r\n").find((line) => line.toLowerCase().startsWith("content-type:"));
  return {
    sequence: exchange.sequence,
    id: exchange.id,
    url: exchange.url,
    method: exchange.method,
    host: url.hostname,
    path: `${url.pathname}${url.search}`,
    status: exchange.status,
    length: bodyOf(exchange.response).length,
    mimeType: contentType?.slice(contentType.indexOf(":") + 1).split(";")[0].trim() || "application/octet-stream",
    durationMs: exchange.durationMs,
    timestamp: exchange.timestamp,
    scoped: exchange.scoped,
  };
}

/** Paused messages shown on the Proxy tab during the tour. */
export function buildInterceptQueue(traffic: DemoTraffic): InterceptEntry[] {
  const now = Date.parse(traffic.exchanges.at(-1)?.timestamp ?? "") || Date.now();
  const queued: { key: ExchangeKey; kind: InterceptEntry["kind"] }[] = [
    { key: "login", kind: "request" },
    { key: "productSearch", kind: "request" },
    { key: "addToCart", kind: "response" },
    { key: "checkout", kind: "request" },
    { key: "orderBob", kind: "response" },
  ];
  return queued.map((item, index) => {
    const exchange = traffic.exchange(item.key);
    const raw = item.kind === "response" ? exchange.response : exchange.request;
    return {
      id: demoUuid(`intercept:${item.key}`),
      kind: item.kind,
      raw,
      requestRaw: item.kind === "response" ? exchange.request : undefined,
      url: exchange.url,
      host: new URL(exchange.url).host,
      method: exchange.method,
      status: item.kind === "response" ? exchange.status : null,
      length: raw.length,
      receivedAt: now - (queued.length - index) * 1400,
    };
  });
}

export function toSeed(traffic: DemoTraffic): DemoProjectSeed {
  return {
    scope: traffic.scope,
    slices: traffic.slices,
    exchanges: traffic.exchanges.map((exchange) => ({
      id: exchange.id,
      method: exchange.method,
      url: exchange.url,
      timestamp: exchange.timestamp,
      durationMs: exchange.durationMs,
      scoped: exchange.scoped,
      request: base64FromBytes(exchange.request),
      response: base64FromBytes(exchange.response),
      sliceNames: exchange.sliceNames,
    })),
    jscout: traffic.jscout,
  };
}
