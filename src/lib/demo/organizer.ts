// Organizer: the requests worth keeping from the session, filed by test area, with
// the confirmed finding written up in full.

import type {
  OrganizerBundle,
  OrganizerFolder,
  OrganizerItem,
  OrganizerStage,
  OrganizerTagDefinition,
} from "$lib/types";

import { demoUuid } from "./ids";
import { statusOf } from "./http";
import {
  ALICE_ORDER_ID,
  BOB_ORDER_ID,
  FUZZ_FIRST_ORDER_ID,
  FUZZ_LAST_ORDER_ID,
  MAPS_PUBLIC_KEY,
  type Story,
} from "./story";
import type { DemoExchange, DemoTraffic, ExchangeKey } from "./traffic";

export const FINDING_TITLE = "Order details readable by another customer";
export const FINDING_FOLDER = "Authorization";

export const STAGE_TO_TEST = "stage-to-test";
export const STAGE_IN_PROGRESS = "stage-in-progress";
export const STAGE_CONFIRMED = "stage-confirmed";
export const STAGE_REPORTED = "stage-reported";

export const ORGANIZER_STAGES: OrganizerStage[] = [
  { id: STAGE_TO_TEST, name: "To test", color: "#5794ef" },
  { id: STAGE_IN_PROGRESS, name: "In progress", color: "#f59e0b" },
  { id: STAGE_CONFIRMED, name: "Confirmed", color: "#e66a8a" },
  { id: STAGE_REPORTED, name: "Reported", color: "#23b889" },
];

export const ORGANIZER_TAGS: OrganizerTagDefinition[] = [
  { name: "access-control", color: "#e66a8a" },
  { name: "high", color: "#f97316" },
  { name: "personal-data", color: "#a78bfa" },
  { name: "baseline", color: "#5794ef" },
  { name: "session", color: "#14b8a6" },
  { name: "rate-limit", color: "#f59e0b" },
  { name: "payments", color: "#23b889" },
  { name: "low", color: "#5794ef" },
];

function findingNotes(story: Story): string {
  const { alice, bob } = story.accounts;
  return `SUMMARY
GET /v1/orders/{id} returns any existing order to any signed-in customer. The API checks that the token is valid but not that the order belongs to the caller. Signed in as ${alice.name} (customer ${alice.id}), requesting order ${BOB_ORDER_ID} returns ${bob.name}'s order with status 200.

STEPS TO REPRODUCE
1. Sign in as ${alice.name} and place an order. It is created as order ${ALICE_ORDER_ID}.
2. Request GET /v1/orders/${ALICE_ORDER_ID} with ${alice.name}'s token. 200, her own order (baseline).
3. Change the id to ${BOB_ORDER_ID}, an order placed by ${bob.name} (customer ${bob.id}), and send again with the same token.
4. The response is 200 and contains customer.id ${bob.id}, his name, email address, phone number and full shipping address. Expected: 403 or 404.

WHAT WAS RULED OUT
- Without a token the same request returns 401, so authentication is enforced.
- Ids with no order return 404, so the 200 is not a generic reply.
- GET /v1/orders lists only the caller's orders. The check is missing on the single-order route only.

IMPACT
Order ids are sequential, so a customer can walk the id range and collect the name, email address, phone number, home address, basket and card brand with last four digits for every order. The Fuzz sweep of ${FUZZ_FIRST_ORDER_ID} to ${FUZZ_LAST_ORDER_ID} needed ${FUZZ_LAST_ORDER_ID - FUZZ_FIRST_ORDER_ID + 1} requests and one customer token.

RECOMMENDATION
Load orders through the authenticated customer (for example, WHERE id = :id AND customer_id = :caller) and return 404 when no row matches. Apply the same ownership check to every route that takes an order id, and add a regression test that requests another customer's order. Non-sequential order references would slow enumeration but do not replace the check.

EVIDENCE
History entry for GET /v1/orders/${BOB_ORDER_ID} (this item), Replay tab "Order ${BOB_ORDER_ID}" sent as both customers, Fuzz scan "Order ID sweep".`;
}

type ItemDraft = {
  title: string;
  folder: string | null;
  stageId: string | null;
  exchange: ExchangeKey;
  tags: string[];
  notes: string;
};

function itemDrafts(story: Story): ItemDraft[] {
  const { alice, bob } = story.accounts;
  return [
    {
      title: FINDING_TITLE,
      folder: FINDING_FOLDER,
      stageId: STAGE_CONFIRMED,
      exchange: "orderBob",
      tags: ["access-control", "high", "personal-data"],
      notes: findingNotes(story),
    },
    {
      title: "Own order returns 200 (baseline)",
      folder: FINDING_FOLDER,
      stageId: STAGE_CONFIRMED,
      exchange: "orderAlice",
      tags: ["access-control", "baseline"],
      notes: `${alice.name} reading her own order ${ALICE_ORDER_ID}. Keep as the reference response when comparing against order ${BOB_ORDER_ID}: same shape, different customer block.`,
    },
    {
      title: "Order lookup without a token returns 401",
      folder: FINDING_FOLDER,
      stageId: STAGE_CONFIRMED,
      exchange: "orderWithoutToken",
      tags: ["access-control", "baseline"],
      notes: "Control for the finding. Authentication is enforced on this route; only the ownership check is missing.",
    },
    {
      title: "Order list is limited to the caller",
      folder: FINDING_FOLDER,
      stageId: STAGE_IN_PROGRESS,
      exchange: "orders",
      tags: ["access-control"],
      notes: `Lists only ${alice.name}'s orders. Still to try: customerId and email query parameters, and whether the support role sees every order here.`,
    },
    {
      title: "Order lookups are rate limited (429)",
      folder: FINDING_FOLDER,
      stageId: STAGE_IN_PROGRESS,
      exchange: "orderRateLimited",
      tags: ["rate-limit"],
      notes: "The fifth lookup in about five seconds returned 429 with Retry-After: 30. The limit slows enumeration of order ids but does not prevent it. Work out whether it is per token or per address.",
    },
    {
      title: "Login issues a bearer token and a session cookie",
      folder: "Authentication",
      stageId: STAGE_IN_PROGRESS,
      exchange: "login",
      tags: ["session"],
      notes: "The token lives for two hours. The cookie is HttpOnly, Secure and SameSite=Lax, scoped to the parent domain. Still to check: whether logging out revokes the token, and lockout after repeated failed logins.",
    },
    {
      title: "Profile update: test for extra fields",
      folder: "Authentication",
      stageId: STAGE_TO_TEST,
      exchange: "profileUpdate",
      tags: ["access-control"],
      notes: `The response echoes role and id. Try sending role, id and email in the PATCH body to see whether the API accepts fields the form does not offer. Compare the result as ${alice.name} and ${bob.name}.`,
    },
    {
      title: "Place order",
      folder: "Checkout",
      stageId: STAGE_TO_TEST,
      exchange: "checkout",
      tags: ["payments"],
      notes: "Candidate checks: replaying the request (is a second order created?), another customer's addressId, and a shippingMethod the rates call did not offer.",
    },
    {
      title: "Checkout fails with 500 on the first attempt",
      folder: "Checkout",
      stageId: STAGE_REPORTED,
      exchange: "checkoutFailed",
      tags: ["payments", "low"],
      notes: "The first attempt took five seconds and returned 500; the retry succeeded. The error body is generic and no payment was taken. Reported to the client as a reliability note with the X-Request-Id from this response.",
    },
    {
      title: "Public maps key in the storefront bundle",
      folder: null,
      stageId: STAGE_REPORTED,
      exchange: "bundle",
      tags: ["low"],
      notes: `JScout flagged mapsApiKey (${MAPS_PUBLIC_KEY}) in the bundle. It is a browser key and is expected to be public. Reported as informational: confirm it is restricted to the storefront's origins. The bundle also references a source map.`,
    },
  ];
}

function folder(name: string, at: string): OrganizerFolder {
  return { id: demoUuid(`organizer-folder:${name}`), name, parentId: null, createdAt: at, updatedAt: at };
}

function requestTarget(exchange: DemoExchange) {
  const url = new URL(exchange.url);
  return { host: url.host, path: `${url.pathname}${url.search}` };
}

export function buildOrganizerBundle(story: Story, traffic: DemoTraffic): OrganizerBundle {
  const savedAt = story.ago(9 * 60).toISOString();
  const folders = [folder("Authorization", savedAt), folder("Authentication", savedAt), folder("Checkout", savedAt)];
  const folderId = (name: string | null) => {
    if (name === null) return null;
    const found = folders.find((candidate) => candidate.name === name);
    if (!found) throw new Error(`The demo Organizer has no folder named ${name}`);
    return found.id;
  };
  const items = itemDrafts(story).map((draft, index): OrganizerItem => {
    const exchange = traffic.exchange(draft.exchange);
    const at = story.ago(9 * 60 - index * 20).toISOString();
    return {
      id: demoUuid(`organizer-item:${draft.title}`),
      title: draft.title,
      folderId: folderId(draft.folder),
      stageId: draft.stageId,
      request: exchange.request,
      response: exchange.response,
      tls: true,
      source: "History",
      method: exchange.method,
      ...requestTarget(exchange),
      status: statusOf(exchange.response),
      notes: draft.notes,
      tags: [...draft.tags].sort(),
      historyId: exchange.id,
      createdAt: at,
      updatedAt: at,
    };
  });
  return { version: 1, folders, items };
}
