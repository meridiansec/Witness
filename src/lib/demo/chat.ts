// Forge: one finished conversation in which the assistant reads History, compares
// the two order responses and reports the finding. Tool results are built with the
// same helpers the app uses to answer those tools.

import { historySearchFilter, historyView, presentHistoryMessages, unifiedDiff } from "$lib/forge-history";
import type { AiToolCall, ForgeChatInput, ForgeMessageSnapshot } from "$lib/types";

import { demoSuffix } from "./ids";
import { textOf } from "./http";
import { ALICE_ORDER_ID, API_HOST, BOB_ORDER_ID, type Story } from "./story";
import { historyEntry, type DemoExchange, type DemoTraffic } from "./traffic";

export const FORGE_CHAT_TITLE = "Order access review";

const CHAT_STARTED_SECONDS_AGO = 140;

function toolCall(name: string, args: Record<string, unknown>): AiToolCall {
  return {
    id: `call_${demoSuffix(`forge-call:${name}`, 24)}`,
    type: "function",
    function: { name, arguments: JSON.stringify(args) },
  };
}

function readResult(exchange: DemoExchange, args: Record<string, unknown>) {
  return {
    entry: historyEntry(exchange),
    ...presentHistoryMessages({
      url: exchange.url,
      request: textOf(exchange.request),
      response: textOf(exchange.response),
      view: historyView(args, { part: "headers", maxBytes: 8_192 }),
    }),
  };
}

function finalAnswer(story: Story, traffic: DemoTraffic): string {
  const { alice, bob } = story.accounts;
  const own = traffic.exchange("orderAlice");
  const other = traffic.exchange("orderBob");
  const list = traffic.exchange("orders");
  const withoutToken = traffic.exchange("orderWithoutToken");
  return `**Yes. \`GET /v1/orders/{id}\` returns another customer's order.**

Both requests below carry the same bearer token. Its \`sub\` claim is \`${alice.id}\`, which is ${alice.name}.

| History # | Request | Status | \`customer.id\` in the response |
| --- | --- | --- | --- |
| ${own.sequence} | \`GET /v1/orders/${ALICE_ORDER_ID}\` | ${own.status} | ${alice.id}, her own order |
| ${other.sequence} | \`GET /v1/orders/${BOB_ORDER_ID}\` | ${other.status} | ${bob.id}, ${bob.name} |

The second response contains ${bob.name}'s name, email address, phone number and shipping address. The two bodies have the same fields and differ only in the order data, so the API returns the full order and not a reduced view.

What rules out a false positive:

- \`GET /v1/orders\` (History #${list.sequence}) lists only ${alice.name}'s orders, and ${BOB_ORDER_ID} is not among them.
- The same lookup without a token (History #${withoutToken.sequence}) returns ${withoutToken.status}. Authentication is enforced; the ownership check is what is missing.

Suggested next steps:

1. In Replay, send the lookup as both customers through ID+ to confirm it in both directions.
2. In Fuzz, sweep the neighbouring order ids to see how many orders one token can read.
3. File the request in Organizer with this evidence.

I read History only and did not send any requests.`;
}

const SIDEBAR_CHATS: { title: string; message: string; offsetSeconds: number }[] = [
  { title: "Auth header map", message: "List the authentication headers on in-scope API requests.", offsetSeconds: 980 },
  { title: "429 responses", message: "Where does the capture start returning 429?", offsetSeconds: 860 },
  { title: "Cookie inventory", message: "Summarise Set-Cookie names on the storefront.", offsetSeconds: 740 },
  { title: "Hidden parameters", message: "Find query parameters that only appear in JavaScript.", offsetSeconds: 620 },
  { title: "CORS notes", message: "Any Access-Control-Allow-Origin values that look overly broad?", offsetSeconds: 500 },
  { title: "Upload surface", message: "Is there a file upload endpoint in History?", offsetSeconds: 380 },
  { title: "Admin paths", message: "Any /admin or /internal routes that were requested?", offsetSeconds: 90 },
  { title: "Token lifetime", message: "What does the captured JWT claim for expiry?", offsetSeconds: 45 },
];

function stubChat(title: string, message: string, createdAt: number): ForgeChatInput {
  return {
    id: `${createdAt}-${demoSuffix(`forge-chat:${title}`, 7)}`,
    title,
    createdAt,
    messages: [{ role: "user", content: message, uiTimestamp: createdAt }],
  };
}

/** Extra chats that fill the Forge sidebar. They are never opened during the tour. */
export function buildForgeSidebarChats(story: Story): ForgeChatInput[] {
  return SIDEBAR_CHATS.map((entry) => stubChat(entry.title, entry.message, story.ago(entry.offsetSeconds).getTime()));
}

export function buildForgeChat(story: Story, traffic: DemoTraffic): ForgeChatInput {
  const createdAt = story.ago(CHAT_STARTED_SECONDS_AGO).getTime();
  const own = traffic.exchange("orderAlice");
  const other = traffic.exchange("orderBob");
  const { alice, bob } = story.accounts;

  const searchArgs = { host: API_HOST, pathPrefix: "/v1/orders", methods: ["GET"], statusMin: 200, statusMax: 299 };
  const search = toolCall("history_search", searchArgs);
  const matches = traffic.exchanges
    .filter((exchange) => exchange.method === "GET" && exchange.status >= 200 && exchange.status <= 299 && new URL(exchange.url).hostname === API_HOST && new URL(exchange.url).pathname.startsWith("/v1/orders"))
    .reverse()
    .map(historyEntry);

  const readArgs = { historyIds: [own.id, other.id], part: "both" };
  const read = toolCall("history_read_many", readArgs);

  const diffArgs = { leftHistoryId: own.id, rightHistoryId: other.id, part: "response" };
  const diff = toolCall("history_diff", diffArgs);

  const messages: Omit<ForgeMessageSnapshot, "uiTimestamp">[] = [
    {
      role: "user",
      content: `Look through History for order endpoints that return data belonging to a different customer than the one who sent the request. ${alice.name} is customer ${alice.id} and ${bob.name} is customer ${bob.id}.`,
    },
    { role: "assistant", content: "I'll start with the successful order requests in History.", toolCalls: [search] },
    {
      role: "tool",
      toolCallId: search.id,
      content: JSON.stringify({
        filter: historySearchFilter(searchArgs),
        offset: 0,
        limit: 100,
        total: matches.length,
        truncated: false,
        entries: matches,
      }),
    },
    { role: "assistant", content: null, toolCalls: [read] },
    {
      role: "tool",
      toolCallId: read.id,
      content: JSON.stringify({ entries: [readResult(own, readArgs), readResult(other, readArgs)] }),
    },
    { role: "assistant", content: null, toolCalls: [diff] },
    {
      role: "tool",
      toolCallId: diff.id,
      content: JSON.stringify({
        part: diffArgs.part,
        ...unifiedDiff(textOf(own.response), textOf(other.response), own.id, other.id),
      }),
    },
    { role: "assistant", content: finalAnswer(story, traffic) },
  ];

  const secondsIntoChat = [0, 3, 3.4, 6, 6.5, 10, 10.3, 21];
  return {
    id: `${createdAt}-${demoSuffix("forge-chat:order-access-review", 7)}`,
    title: FORGE_CHAT_TITLE,
    createdAt,
    messages: messages.map((message, index) => ({
      ...message,
      uiTimestamp: createdAt + Math.round(secondsIntoChat[index] * 1000),
    })),
  };
}
