import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { bytesFromBase64 } from "$lib/base64-bytes";
import { buildIdentityBundle, findImportedAccounts } from "$lib/demo/identities";
import {
  REPLAY_GROUP_ACCOUNT,
  REPLAY_GROUP_ORDERS,
  REPLAY_ORDER_TAB_ID,
  buildReplay,
} from "$lib/demo/replay";
import { BOB_ORDER_ID } from "$lib/demo/story";
import { restoreReplayHistoryState } from "$lib/replay-send-history";
import { inlineReplayContent } from "$lib/replay-tab-content";

import { demoStory } from "../../support/demo";
import { httpText } from "../../support/http";

function body(raw: string): unknown {
  const text = httpText(bytesFromBase64(raw));
  return JSON.parse(text.slice(text.indexOf("\r\n\r\n") + 4));
}

describe("buildReplay", () => {
  const story = demoStory();
  const accounts = findImportedAccounts(buildIdentityBundle(story), story);
  const replay = buildReplay(story, accounts);
  const orderTab = replay.tabs.find((tab) => tab.id === REPLAY_ORDER_TAB_ID);
  const orderContent = replay.contents.find((entry) => entry.tabKey === orderTab?.historyKey)?.content;

  test("opens four tabs with the order lookup active", () => {
    assert.equal(replay.tabs.length, 4);
    assert.equal(replay.activeTabId, REPLAY_ORDER_TAB_ID);
  });

  test("gives every tab a unique id and history key", () => {
    assert.equal(new Set(replay.tabs.map((tab) => tab.id)).size, replay.tabs.length);
    assert.equal(new Set(replay.tabs.map((tab) => tab.historyKey)).size, replay.tabs.length);
  });

  test("reserves an id for the next tab above every existing one", () => {
    assert.ok(replay.nextTabId > Math.max(...replay.tabs.map((tab) => tab.id)));
  });

  test("places every tab in the Orders or Account group", () => {
    const names = new Map(replay.groups.map((group) => [group.id, group.name]));

    for (const tab of replay.tabs) {
      assert.ok([REPLAY_GROUP_ORDERS, REPLAY_GROUP_ACCOUNT].includes(names.get(tab.groupId ?? "") ?? ""), tab.title);
    }
  });

  test("stores content for every tab under its history key", () => {
    const stored = new Set(replay.contents.map((entry) => entry.tabKey));

    for (const tab of replay.tabs) assert.ok(tab.historyKey && stored.has(tab.historyKey), tab.title);
  });

  test("stores as many sends for a tab as the tab says it has", () => {
    for (const tab of replay.tabs) {
      const history = replay.histories.find((entry) => entry.tabKey === tab.historyKey);

      assert.equal(history?.entries.length, tab.historyCount, tab.title);
    }
  });

  test("shows in each tab the send its history index points at", () => {
    for (const tab of replay.tabs) {
      const history = replay.histories.find((entry) => entry.tabKey === tab.historyKey);
      const content = replay.contents.find((entry) => entry.tabKey === tab.historyKey);

      assert.deepEqual(content?.content, history?.entries[tab.historyIndex], tab.title);
    }
  });

  test("keeps request and response bytes out of the workspace tabs", () => {
    for (const tab of replay.tabs) assert.equal(inlineReplayContent({ ...tab }), null, tab.title);
  });

  test("restores each tab's history position from the workspace as stored", () => {
    for (const tab of replay.tabs) {
      const restored = restoreReplayHistoryState({ ...tab });

      assert.deepEqual(restored, { key: tab.historyKey, count: tab.historyCount, index: tab.historyIndex, legacy: null }, tab.title);
    }
  });

  test("summarises each tab with the host and sizes of what it shows", () => {
    for (const tab of replay.tabs) {
      const content = replay.contents.find((entry) => entry.tabKey === tab.historyKey)?.content;
      assert.ok(content);
      const shown = content.identityResponses[0]?.raw ?? content.response;

      assert.equal(tab.summary?.host, "api.harbormarket.example", tab.title);
      assert.equal(tab.summary?.requestLength, bytesFromBase64(content.request).length, tab.title);
      assert.equal(tab.summary?.responseLength, bytesFromBase64(shown).length, tab.title);
    }
  });

  test("stores requests with the line endings Replay's editor uses", () => {
    for (const { tabKey, content } of replay.contents) {
      assert.ok(!httpText(bytesFromBase64(content.request)).includes("\r"), tabKey);
    }
  });

  test("sends the order lookup as Alice and Bob under their imported identity ids", () => {
    assert.deepEqual(orderTab?.identityConfig, {
      groupId: accounts.group.id,
      groupName: accounts.group.name,
      identityIds: [accounts.alice.id, accounts.bob.id],
    });
  });

  test("requests Bob's order in the order tab", () => {
    assert.ok(httpText(bytesFromBase64(orderContent?.request ?? "")).startsWith(`GET /v1/orders/${BOB_ORDER_ID} HTTP/1.1\n`));
  });

  test("returns Bob's order to both identities in the order tab", () => {
    const customers = orderContent?.identityResponses.map((response) => (body(response.raw) as { customer: { id: number } }).customer.id);

    assert.deepEqual(orderContent?.identityResponses.map((response) => response.status), [200, 200]);
    assert.deepEqual(customers, [story.accounts.bob.id, story.accounts.bob.id]);
  });

  test("selects Alice's response, the one that should have been refused", () => {
    const active = orderContent?.identityResponses.find((response) => response.executionId === orderContent.activeIdentityResponseId);

    assert.equal(active?.identityId, accounts.alice.id);
  });

  test("gives every identity response of a tab its own execution id", () => {
    for (const { tabKey, entries } of replay.histories) {
      const ids = entries.flatMap((entry) => entry.identityResponses.map((response) => response.executionId));

      assert.equal(new Set(ids).size, ids.length, tabKey);
    }
  });

  test("reports the size of each identity response as the length of its bytes", () => {
    for (const response of orderContent?.identityResponses ?? []) {
      assert.equal(response.size, bytesFromBase64(response.raw).length, response.name);
    }
  });

  test("leaves tabs without identities with a single response of their own", () => {
    for (const tab of replay.tabs.filter((candidate) => candidate.identityConfig === null)) {
      const content = replay.contents.find((entry) => entry.tabKey === tab.historyKey)?.content;

      assert.deepEqual(content?.identityResponses, [], tab.title);
      assert.ok(content?.response, tab.title);
    }
  });
});
