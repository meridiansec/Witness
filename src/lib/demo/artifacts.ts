// Artifacts: the two documents a tester would keep beside the project.

import {
  ALICE_ORDER_ID,
  API_HOST,
  ANALYTICS_HOST,
  BOB_ORDER_ID,
  FONTS_HOST,
  FUZZ_FIRST_ORDER_ID,
  FUZZ_LAST_ORDER_ID,
  STATIC_HOST,
  WWW_HOST,
  type Story,
} from "./story";

export const ARTIFACT_FOLDER = "Reports";
export const FINDINGS_ARTIFACT = "Harbor Market: findings summary";
export const TEST_PLAN_ARTIFACT = "Test plan";

export type DemoArtifact = { name: string; tags: string[]; body: string };

function findingsSummary(story: Story): string {
  const { alice, bob } = story.accounts;
  const day = story.now.toISOString().slice(0, 10);
  return `# Harbor Market: findings summary

Status: draft, ${day}. One finding confirmed, two notes reported.

## Scope

| Host | In scope | Notes |
| --- | --- | --- |
| \`${WWW_HOST}\` | Yes | Storefront pages |
| \`${API_HOST}\` | Yes | JSON API, all \`/v1\` routes |
| \`${STATIC_HOST}\` | Yes | Static assets, read only |
| \`${ANALYTICS_HOST}\` | No | Third-party analytics |
| \`${FONTS_HOST}\` | No | Third-party font delivery |

Testing used two customer accounts supplied by the client, ${alice.name} (customer ${alice.id}) and ${bob.name} (customer ${bob.id}), plus a read-only support account.

## Finding 1: order details readable by another customer

**Severity:** High. **Category:** broken object-level authorization. **Status:** confirmed.

\`GET /v1/orders/{id}\` returns any existing order to any signed-in customer. The API verifies the token but does not check that the order belongs to the caller.

### Evidence

| Request | Sent as | Status | Result |
| --- | --- | --- | --- |
| \`GET /v1/orders/${ALICE_ORDER_ID}\` | ${alice.name} | 200 | Her own order (baseline) |
| \`GET /v1/orders/${BOB_ORDER_ID}\` | ${alice.name} | 200 | ${bob.name}'s order, including his name, email address, phone number and shipping address |
| \`GET /v1/orders/${BOB_ORDER_ID}\` | No token | 401 | Authentication is enforced |
| \`GET /v1/orders\` | ${alice.name} | 200 | Lists only her own orders |

A Fuzz sweep of ids ${FUZZ_FIRST_ORDER_ID} to ${FUZZ_LAST_ORDER_ID} with ${alice.name}'s token returned 200 for ${ALICE_ORDER_ID} and ${BOB_ORDER_ID}, 404 for ids with no order, and one 429.

Where to find it in this project:

- History: the \`GET /v1/orders/${BOB_ORDER_ID}\` entry that answers 200.
- Replay: tab "Order ${BOB_ORDER_ID}", sent as both customers through ID+.
- Fuzz: scan "Order ID sweep".
- Comparer: the two order responses side by side.
- Organizer: "Order details readable by another customer" in the Authorization folder.

### Impact

Order ids are sequential. Any customer can read every other customer's name, email address, phone number, home address, basket contents and card brand with last four digits by counting through the id range. The rate limit on order lookups slows this down but does not stop it.

### Recommendation

1. Load an order through the authenticated customer and return 404 when it is not theirs.
2. Apply the same ownership check to every route that takes an order id, including receipts.
3. Add a regression test that requests another customer's order. The flow "Checkout as a customer" already asserts that an order read back belongs to the customer who placed it.

## Notes reported

- **Checkout returned 500 on the first attempt.** The retry succeeded and no payment was taken. Reported as a reliability note with the request id.
- **Public maps key in the storefront bundle.** Expected for a browser key. Confirm that it is restricted to the storefront's origins. The bundle also references a source map.

## Still open

See the test plan for the checks that have not been run yet.
`;
}

function testPlan(story: Story): string {
  const { alice, bob } = story.accounts;
  return `# Test plan

Target: Harbor Market storefront and API. Accounts: ${alice.name}, ${bob.name} and the support role, all stored in ID+.

## Authorization

| Check | Status | Result |
| --- | --- | --- |
| Read another customer's order by id | Done | **Confirmed.** See the findings summary |
| Order lookup without a token | Done | Returns 401 |
| Order list with \`customerId\` and \`email\` query parameters | Open | |
| Receipt URL returned by checkout, requested as the other customer | Open | |
| Remove or change another customer's cart line by id | Open | |
| Support role: which customer data it can read, and whether customer tokens reach support routes | Open | |

## Authentication and session

| Check | Status | Result |
| --- | --- | --- |
| Token and cookie issued at login | Done | Two-hour token, HttpOnly session cookie |
| Signing out revokes the token | Open | |
| Lockout or delay after repeated failed logins | Open | |
| Profile update with \`role\`, \`id\` and \`email\` in the body | Open | |

## Checkout

| Check | Status | Result |
| --- | --- | --- |
| Replay the checkout request: is a second order created? | Open | |
| Another customer's address id | Open | |
| Quantity of zero, a negative quantity and a very large quantity | Open | |
| Coupon codes: repeated attempts and codes meant for a first order | Open | |

## Client side

| Check | Status | Result |
| --- | --- | --- |
| JScout review of the storefront bundle | Done | Endpoints listed, public maps key and source map noted |
| Avatar upload: file type and size checks, and where uploads are served from | Open | |

## Rate limiting

| Check | Status | Result |
| --- | --- | --- |
| Burst of order lookups | Done | 429 with \`Retry-After\` after a short burst |
| Is the limit per token, per session or per address? | Open | |
`;
}

export function buildArtifacts(story: Story): DemoArtifact[] {
  return [
    { name: FINDINGS_ARTIFACT, tags: ["report", "draft"], body: findingsSummary(story) },
    { name: TEST_PLAN_ARTIFACT, tags: ["plan"], body: testPlan(story) },
  ];
}
