import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { FORGE_CHAT_TITLE, buildForgeChat, buildForgeSidebarChats } from "$lib/demo/chat";
import { ALICE_ORDER_ID, BOB_ORDER_ID } from "$lib/demo/story";
import { sanitizeForgeMessages } from "$lib/forge-chat-store";
import { forgeReadToolNames } from "$lib/forge-tools";

import { demoStory, demoTraffic } from "../../support/demo";

describe("buildForgeChat", () => {
  const story = demoStory();
  const traffic = demoTraffic(story);
  const chat = buildForgeChat(story, traffic);
  const calls = chat.messages.flatMap((message) => message.toolCalls ?? []);
  const results = chat.messages.filter((message) => message.role === "tool");

  test("titles the conversation and dates it before the project was opened", () => {
    assert.equal(chat.title, FORGE_CHAT_TITLE);
    assert.ok(chat.createdAt < story.now.getTime());
  });

  test("uses the id shape of a chat created in the app", () => {
    assert.match(chat.id, new RegExp(`^${chat.createdAt}-[a-z0-9]{7}$`));
  });

  test("starts with the user's question", () => {
    assert.equal(chat.messages[0].role, "user");
  });

  test("answers every tool call with one tool message", () => {
    assert.deepEqual(results.map((message) => message.toolCallId), calls.map((call) => call.id));
  });

  test("calls only read tools, which run without the user's approval", () => {
    for (const call of calls) assert.ok(forgeReadToolNames.has(call.function.name), call.function.name);
  });

  test("passes tool arguments and results as JSON text", () => {
    for (const call of calls) assert.doesNotThrow(() => JSON.parse(call.function.arguments), call.function.name);
    for (const message of results) assert.doesNotThrow(() => JSON.parse(message.content ?? ""), message.toolCallId);
  });

  test("refers only to History ids that exist", () => {
    const ids = new Set(traffic.exchanges.map((exchange) => exchange.id));
    const named = calls.flatMap((call) => Object.values(JSON.parse(call.function.arguments) as Record<string, unknown>).flat())
      .filter((value): value is string => typeof value === "string" && /^[0-9a-f-]{36}$/.test(value));

    assert.ok(named.length > 0);
    for (const id of named) assert.ok(ids.has(id), id);
  });

  test("is stored unchanged by the message sanitizer the app loads chats through", () => {
    assert.deepEqual(sanitizeForgeMessages(JSON.parse(JSON.stringify(chat.messages))), chat.messages);
  });

  test("orders messages by time", () => {
    for (let index = 1; index < chat.messages.length; index += 1) {
      assert.ok(chat.messages[index].uiTimestamp > chat.messages[index - 1].uiTimestamp, `message ${index}`);
    }
  });

  test("ends with an answer that names both orders and makes no tool call", () => {
    const answer = chat.messages.at(-1);

    assert.equal(answer?.role, "assistant");
    assert.equal(answer?.toolCalls, undefined);
    assert.ok(answer?.content?.includes(String(ALICE_ORDER_ID)));
    assert.ok(answer?.content?.includes(String(BOB_ORDER_ID)));
  });

  test("cites the finding by its position in History", () => {
    const answer = chat.messages.at(-1)?.content ?? "";

    assert.ok(answer.includes(`| ${traffic.exchange("orderBob").sequence} | \`GET /v1/orders/${BOB_ORDER_ID}\` |`));
  });
});

describe("buildForgeSidebarChats", () => {
  test("fills the sidebar with single-message chats that are never the active one", () => {
    const story = demoStory();
    const extras = buildForgeSidebarChats(story);
    const main = buildForgeChat(story, demoTraffic(story));

    assert.ok(extras.length >= 6);
    for (const extra of extras) {
      assert.notEqual(extra.id, main.id);
      assert.equal(extra.messages.length, 1);
      assert.equal(extra.messages[0].role, "user");
    }
  });
});
