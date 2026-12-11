// Flows: the purchase as a four-step chain, and one saved run of it. The run is
// produced by the real flow engine against canned responses, so its extractions,
// notes and assertion results are exactly what a live run records.

import type { FlowDeps, SendResult } from "$lib/flows/engine";
import { runFlow, summarizeRun } from "$lib/flows/engine";
import { formatRegion } from "$lib/flows/apply";
import {
  createBinding,
  createFlow,
  createPlug,
  createRequestStep,
  describeRequest,
  newId,
} from "$lib/flows/model";
import type { FlowAssertion, FlowBinding, FlowDoc, FlowRunDoc, FlowStep } from "$lib/types";

import { demoUuid } from "./ids";
import { statusOf, textOf, utf8 } from "./http";
import { loginResponse, orderFound, orderNotFound, unauthorized } from "./server";
import {
  ALICE_CARD,
  ALICE_ORDER_ID,
  FLOW_ORDER_ID,
  SESSION_COOKIE,
  buildOrder,
  issueToken,
  orderLine,
  type Story,
} from "./story";
import { addToCartResponse, checkoutResponse, type DemoExchange, type DemoTraffic } from "./traffic";

export const FLOW_NAME = "Checkout as a customer";
export const FLOW_ID = `flow-${demoUuid("flow:checkout-as-a-customer")}`;
export const FLOW_RUN_ID = `run-${demoUuid("flow-run:checkout-as-a-customer")}`;

const FLOW_DESCRIPTION =
  "Signs in, adds an item to the cart, places the order and reads it back. The last step checks that the order belongs to the customer who signed in.";

const RUN_STARTED_SECONDS_AGO = 200;
const FLOW_CART_ITEM_ID = 88140;

export type DemoFlow = {
  doc: FlowDoc;
  run: FlowRunDoc;
  runSummary: string;
};

function statusIs(expect: string): FlowAssertion {
  return { id: newId("assert"), type: "status", expect };
}

function jsonEquals(path: string, value: string): FlowAssertion {
  return { id: newId("assert"), type: "jsonEquals", path, value };
}

function bearer(): FlowBinding {
  return { ...createBinding("token", "header", "Authorization"), template: "Bearer {value}" };
}

function step(exchange: DemoExchange, name: string, request = exchange.request): FlowStep {
  return createRequestStep({
    raw: request,
    tls: true,
    response: exchange.response,
    name,
    origin: `History #${exchange.sequence}`,
  });
}

export function buildFlowDoc(story: Story, traffic: DemoTraffic): FlowDoc {
  const logIn = step(traffic.exchange("login"), "Log in");
  logIn.plugs = [
    createPlug("token", { type: "json", path: "token" }),
    createPlug("session", { type: "setCookie", name: SESSION_COOKIE }),
  ];
  logIn.assertions = [statusIs("200")];

  const addToCart = step(traffic.exchange("addToCart"), "Add to cart");
  addToCart.bindings = [bearer()];
  addToCart.plugs = [createPlug("cart_item_id", { type: "json", path: "item.id" })];
  addToCart.assertions = [statusIs("201")];
  addToCart.delayMs = 250;
  addToCart.repeat = 1;

  const checkout = step(traffic.exchange("checkout"), "Checkout");
  checkout.bindings = [bearer()];
  checkout.plugs = [createPlug("order_id", { type: "json", path: "order.id" })];
  checkout.assertions = [statusIs("201")];

  // The order id sits in the path, so it is bound as a region that keeps the
  // recorded id as its fallback.
  const recordedOrder = traffic.exchange("orderAlice");
  const readOrder = step(
    recordedOrder,
    "Read order",
    utf8(textOf(recordedOrder.request).replace(
      `/v1/orders/${ALICE_ORDER_ID} `,
      `/v1/orders/${formatRegion("order_id", String(ALICE_ORDER_ID))} `,
    )),
  );
  readOrder.bindings = [bearer()];
  readOrder.assertions = [
    statusIs("200"),
    jsonEquals("customer.id", String(story.accounts.alice.id)),
    jsonEquals("status", "processing"),
  ];

  const flow = createFlow(FLOW_NAME, FLOW_ID);
  flow.description = FLOW_DESCRIPTION;
  flow.steps = [logIn, addToCart, checkout, readOrder];
  return flow;
}

/** The engine sends requests with the editor's line endings, so accept either form. */
function requestLines(raw: Uint8Array): string[] {
  return textOf(raw).split(/\r?\n/);
}

/**
 * Answers the flow's requests the way the store would during a fresh run: a new
 * token at login, a new cart line, a new order, and that order when it is read back.
 */
function cannedStore(story: Story, clock: { now: number }) {
  const { alice } = story.accounts;
  let token = "";
  const order = () => buildOrder({
    id: FLOW_ORDER_ID,
    status: "processing",
    placedAt: new Date(clock.now),
    account: alice,
    items: [orderLine(3107, 1)],
    payment: ALICE_CARD,
  });
  let placed: ReturnType<typeof order> | null = null;

  return (raw: Uint8Array): Uint8Array => {
    const { method, path } = describeRequest(raw);
    const at = new Date(clock.now);
    if (method === "POST" && path === "/v1/auth/login") {
      token = issueToken(alice, at);
      return loginResponse(alice, at, token);
    }
    if (!token || !requestLines(raw).includes(`Authorization: Bearer ${token}`)) return unauthorized(at);
    if (method === "POST" && path === "/v1/cart/items") {
      return addToCartResponse(FLOW_CART_ITEM_ID, 3107, 1, { itemCount: 1, subtotal: story.product(3107).unitPrice }, at);
    }
    if (method === "POST" && path === "/v1/checkout") {
      placed = order();
      return checkoutResponse(placed, at);
    }
    if (method === "GET" && placed && path === `/v1/orders/${placed.id}`) return orderFound(placed, at);
    return orderNotFound(path.split("/").at(-1) ?? "", at);
  };
}

const STEP_DURATIONS_MS = [183, 109, 912, 67];

export async function buildFlow(story: Story, traffic: DemoTraffic): Promise<DemoFlow> {
  const doc = buildFlowDoc(story, traffic);
  const clock = { now: story.ago(RUN_STARTED_SECONDS_AGO).getTime() };
  const respond = cannedStore(story, clock);
  let sent = 0;
  let ids = 0;
  const deps: FlowDeps = {
    async send(_requestId, raw): Promise<SendResult> {
      const durationMs = STEP_DURATIONS_MS[sent % STEP_DURATIONS_MS.length];
      sent += 1;
      clock.now += durationMs;
      const response = respond(raw);
      return { raw: response, status: statusOf(response), durationMs, size: response.length };
    },
    cancel: async () => false,
    resolveInjection: async () => {
      throw new Error("The demo flow does not run through ID+ identities");
    },
    loadFlow: async () => null,
    outOfScopeHosts: async () => [],
    saveIdentityValue: async () => undefined,
    now: () => clock.now,
    random: () => 0,
    sleep: async () => undefined,
    newId: (prefix) => prefix === "run" ? FLOW_RUN_ID : `${prefix}-${demoUuid(`flow-request:${(ids += 1)}`)}`,
  };
  const run = await runFlow(doc, deps, { environment: [] });
  return { doc, run, runSummary: summarizeRun(run) };
}
