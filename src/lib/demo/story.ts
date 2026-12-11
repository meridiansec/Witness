// The facts every demo module agrees on: who the customers are, what they bought,
// which credentials they hold and when each thing happened relative to "now".

import { demoSuffix } from "./ids";

export const WWW_HOST = "www.harbormarket.example";
export const API_HOST = "api.harbormarket.example";
export const STATIC_HOST = "static.harbormarket.example";
export const STAGING_API_HOST = "api.staging.harbormarket.example";
export const ANALYTICS_HOST = "metrics.analytics.example";
export const FONTS_HOST = "fonts.cdn.example";

export const WWW_ORIGIN = `https://${WWW_HOST}`;
export const API_ORIGIN = `https://${API_HOST}`;
export const STATIC_ORIGIN = `https://${STATIC_HOST}`;

export const USER_AGENT =
  "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

export const SESSION_COOKIE = "hm_session";
export const JWT_SIGNATURE = "demo-signature-not-valid";
export const MAPS_PUBLIC_KEY = "hm-maps-public-demo-key-0001";
export const CURRENCY = "GBP";

/** The capture starts this long before the moment the demo project is opened. */
export const CAPTURE_WINDOW_SECONDS = 25 * 60;

export const ALICE_ORDER_ID = 50217;
export const BOB_ORDER_ID = 50218;
/** The id after Bob's order. No order has it until the saved flow run places one. */
export const NEXT_ORDER_ID = 50219;
/** The order the saved flow run creates, after Replay and Fuzz had found that id missing. */
export const FLOW_ORDER_ID = NEXT_ORDER_ID;
export const FUZZ_FIRST_ORDER_ID = 50210;
export const FUZZ_LAST_ORDER_ID = 50225;

export type AccountKey = "alice" | "bob" | "support";

export type Address = {
  name: string;
  line1: string;
  line2?: string;
  city: string;
  postalCode: string;
  country: string;
  phone: string;
};

export type Account = {
  key: AccountKey;
  id: number;
  name: string;
  email: string;
  role: "customer" | "support_admin";
  password: string;
  /** A syntactically valid JWT with demo claims and a signature that verifies nowhere. */
  token: string;
  bearer: string;
  session: string;
  color: string;
  address: Address | null;
};

export type Product = {
  id: number;
  name: string;
  category: "kitchen" | "outdoor";
  unitPrice: number;
  inStock: boolean;
  image: string;
};

export type OrderLine = {
  productId: number;
  name: string;
  quantity: number;
  unitPrice: number;
  lineTotal: number;
};

export type Order = {
  id: number;
  status: "processing" | "delivered";
  placedAt: string;
  customer: { id: number; name: string; email: string };
  items: OrderLine[];
  subtotal: number;
  shipping: number;
  total: number;
  currency: string;
  shippingAddress: Address;
  payment: { method: "card"; brand: string; last4: string };
};

export type Story = {
  now: Date;
  /** The instant the given number of seconds after the start of the capture. */
  at(seconds: number): Date;
  /** The instant the given number of seconds before the project was opened. */
  ago(seconds: number): Date;
  accounts: Record<AccountKey, Account>;
  csrfToken: string;
  csrfCookie: string;
  products: Product[];
  product(id: number): Product;
  orders: { alice: Order; bob: Order; aliceEarlier: Order };
};

function base64Url(text: string): string {
  return btoa(text).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
}

/** Builds an unsigned demo token. Claims are ASCII, so `btoa` sees no multi-byte text. */
export function demoJwt(claims: Record<string, string | number>): string {
  return [
    base64Url(JSON.stringify({ alg: "HS256", typ: "JWT" })),
    base64Url(JSON.stringify(claims)),
    JWT_SIGNATURE,
  ].join(".");
}

export const TOKEN_LIFETIME_SECONDS = 2 * 60 * 60;

/** The token the store issues to an account that signs in at `issuedAt`. */
export function issueToken(account: Pick<Account, "id" | "name" | "role">, issuedAt: Date): string {
  const iat = Math.floor(issuedAt.getTime() / 1000);
  return demoJwt({
    iss: "harbor-market-demo",
    sub: String(account.id),
    name: account.name,
    role: account.role,
    iat,
    exp: iat + TOKEN_LIFETIME_SECONDS,
  });
}

const PRODUCTS: Product[] = [
  { id: 3107, name: "Enamel Camp Mug", category: "kitchen", unitPrice: 1400, inStock: true, image: "/img/products/3107.png" },
  { id: 3112, name: "Cast Iron Skillet 26 cm", category: "kitchen", unitPrice: 4200, inStock: true, image: "/img/products/3112.png" },
  { id: 3120, name: "Linen Tea Towel Set", category: "kitchen", unitPrice: 1850, inStock: false, image: "/img/products/3120.png" },
  { id: 4405, name: "Wool Picnic Blanket", category: "outdoor", unitPrice: 6400, inStock: true, image: "/img/products/4405.png" },
  { id: 4420, name: "Storm Lantern", category: "outdoor", unitPrice: 3600, inStock: true, image: "/img/products/4420.png" },
  { id: 4431, name: "Waxed Canvas Tote", category: "outdoor", unitPrice: 5800, inStock: true, image: "/img/products/4431.png" },
];

const FREE_SHIPPING_FROM = 10_000;
const STANDARD_SHIPPING = 450;

function product(id: number): Product {
  const found = PRODUCTS.find((candidate) => candidate.id === id);
  if (!found) throw new Error(`The demo catalogue has no product ${id}`);
  return found;
}

export function orderLine(productId: number, quantity: number): OrderLine {
  const { name, unitPrice } = product(productId);
  return { productId, name, quantity, unitPrice, lineTotal: unitPrice * quantity };
}

export type OrderInput = {
  id: number;
  status: Order["status"];
  placedAt: Date;
  account: Account;
  items: OrderLine[];
  payment: Order["payment"];
};

export function buildOrder(input: OrderInput): Order {
  const { account } = input;
  if (!account.address) throw new Error(`${account.name} has no shipping address`);
  const subtotal = input.items.reduce((sum, line) => sum + line.lineTotal, 0);
  const shipping = subtotal >= FREE_SHIPPING_FROM ? 0 : STANDARD_SHIPPING;
  return {
    id: input.id,
    status: input.status,
    placedAt: input.placedAt.toISOString(),
    customer: { id: account.id, name: account.name, email: account.email },
    items: input.items,
    subtotal,
    shipping,
    total: subtotal + shipping,
    currency: CURRENCY,
    shippingAddress: account.address,
    payment: input.payment,
  };
}

/** Seconds after the start of the capture at which the story's fixed points happen. */
export const MOMENTS = {
  aliceLogin: 150,
  aliceCheckout: 640,
  bobCheckout: 715,
} as const;

export const ALICE_CARD: Order["payment"] = { method: "card", brand: "visa", last4: "4242" };
export const BOB_CARD: Order["payment"] = { method: "card", brand: "mastercard", last4: "4444" };

export function createStory(now: Date): Story {
  const startMs = now.getTime() - CAPTURE_WINDOW_SECONDS * 1000;
  const at = (seconds: number) => new Date(startMs + seconds * 1000);
  const ago = (seconds: number) => new Date(now.getTime() - seconds * 1000);

  const account = (
    key: AccountKey,
    id: number,
    name: string,
    email: string,
    role: Account["role"],
    color: string,
    issuedAt: Date,
    address: Address | null,
  ): Account => {
    const token = issueToken({ id, name, role }, issuedAt);
    return {
      key,
      id,
      name,
      email,
      role,
      password: `demo-password-${key}`,
      token,
      bearer: `Bearer ${token}`,
      session: `demo-session-${key}-${demoSuffix(`session:${key}`, 16)}`,
      color,
      address,
    };
  };

  const accounts: Record<AccountKey, Account> = {
    alice: account("alice", 1041, "Alice Nguyen", "alice.nguyen@mail.example", "customer", "#5794ef", at(MOMENTS.aliceLogin), {
      name: "Alice Nguyen",
      line1: "18 Quay Street",
      line2: "Flat 4",
      city: "Port Haven",
      postalCode: "PH1 4QS",
      country: "GB",
      phone: "+44 1632 960104",
    }),
    bob: account("bob", 1042, "Bob Okafor", "bob.okafor@mail.example", "customer", "#f59e0b", at(-12 * 60), {
      name: "Bob Okafor",
      line1: "7 Lighthouse Lane",
      city: "Port Haven",
      postalCode: "PH3 2LD",
      country: "GB",
      phone: "+44 1632 960187",
    }),
    support: account("support", 9001, "Support admin", "support@harbormarket.example", "support_admin", "#e66a8a", at(-30 * 60), null),
  };

  const orders = {
    alice: buildOrder({
      id: ALICE_ORDER_ID,
      status: "processing",
      placedAt: at(MOMENTS.aliceCheckout),
      account: accounts.alice,
      items: [orderLine(3107, 1), orderLine(4420, 2)],
      payment: ALICE_CARD,
    }),
    bob: buildOrder({
      id: BOB_ORDER_ID,
      status: "processing",
      placedAt: at(MOMENTS.bobCheckout),
      account: accounts.bob,
      items: [orderLine(3112, 1), orderLine(4431, 1)],
      payment: BOB_CARD,
    }),
    aliceEarlier: buildOrder({
      id: 49873,
      status: "delivered",
      placedAt: new Date(now.getTime() - 21 * 24 * 60 * 60 * 1000),
      account: accounts.alice,
      items: [orderLine(4405, 1)],
      payment: ALICE_CARD,
    }),
  };

  return {
    now,
    at,
    ago,
    accounts,
    csrfToken: `demo-csrf-${demoSuffix("csrf", 24)}`,
    csrfCookie: `hm_csrf=demo-csrf-${demoSuffix("csrf", 24)}`,
    products: PRODUCTS,
    product,
    orders,
  };
}

/** The order the given customer may legitimately read, if the id is one the store knows. */
export function knownOrder(story: Story, id: number): Order | null {
  return Object.values(story.orders).find((order) => order.id === id) ?? null;
}
