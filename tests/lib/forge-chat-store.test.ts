import assert from "node:assert/strict";
import { describe, mock, test } from "node:test";

import {
  forgeChatCreatedAt,
  forgeChatReleasable,
  importLegacyForgeChats,
  legacyForgeChatInputs,
  restoreForgeWorkspace,
  sanitizeForgeMessages,
} from "$lib/forge-chat-store";
import type { ForgeChatInput, ForgeChatSnapshot } from "$lib/types";

const restoredAt = Date.UTC(2026, 0, 5, 12);
const chatCreatedAt = Date.UTC(2026, 0, 2, 9);

function legacyChat(id: string, title = "Login review"): ForgeChatSnapshot {
  return { id, title, messages: [] };
}

describe("sanitizeForgeMessages", () => {
  test("returns no messages for a value that is not an array", () => {
    assert.deepEqual(sanitizeForgeMessages({ role: "user", content: "Summarize History" }), []);
  });

  test("drops entries that are not objects or have an unknown role", () => {
    const messages = sanitizeForgeMessages([null, "Summarize History", { role: "developer", content: "x" }, { role: "user", content: "Summarize History" }]);

    assert.deepEqual(messages.map((message) => message.content), ["Summarize History"]);
  });

  test("stamps a message without a finite timestamp with the restore time", () => {
    const [message] = sanitizeForgeMessages([{ role: "user", content: "Summarize History", uiTimestamp: Number.NaN }], restoredAt);

    assert.equal(message?.uiTimestamp, restoredAt);
  });

  test("keeps model content only on user messages", () => {
    const messages = sanitizeForgeMessages([
      { role: "user", content: "@Login", modelContent: "Login request body" },
      { role: "assistant", content: "Done", modelContent: "injected" },
    ]);

    assert.deepEqual(messages.map((message) => message.modelContent), ["Login request body", undefined]);
  });

  test("keeps an approval marker only on tool messages with a known event", () => {
    const messages = sanitizeForgeMessages([
      { role: "tool", content: "ok", uiEvent: "approved", uiToolName: "replay_send" },
      { role: "tool", content: "ok", uiEvent: "auto-approved", uiToolName: "replay_send" },
      { role: "assistant", content: "ok", uiEvent: "approved", uiToolName: "replay_send" },
    ]);

    assert.deepEqual(messages.map((message) => message.uiEvent), ["approved", undefined, undefined]);
  });

  test("drops tool calls without an id, a name, or string arguments", () => {
    const [message] = sanitizeForgeMessages([{
      role: "assistant",
      content: null,
      toolCalls: [
        { id: "call-1", type: "function", function: { name: "history_search", arguments: "{}" } },
        { id: "", function: { name: "history_search", arguments: "{}" } },
        { id: "call-3", function: { name: "", arguments: "{}" } },
        { id: "call-4", function: { name: "history_search", arguments: { search: "login" } } },
      ],
    }]);

    assert.deepEqual(message?.toolCalls?.map((call) => call.id), ["call-1"]);
  });

  test("leaves out the tool call list when no call is valid", () => {
    const [message] = sanitizeForgeMessages([{ role: "assistant", content: null, toolCalls: [{ id: "call-1" }] }]);

    assert.equal(message?.toolCalls, undefined);
  });

  test("treats a tool call without a type as a function call", () => {
    const [message] = sanitizeForgeMessages([{ role: "assistant", toolCalls: [{ id: "call-1", function: { name: "scope_read", arguments: "{}" } }] }]);

    assert.equal(message?.toolCalls?.[0]?.type, "function");
  });
});

describe("restoreForgeWorkspace", () => {
  test("returns an empty workspace for a value that is not an object", () => {
    assert.deepEqual(restoreForgeWorkspace(null), { workspace: { activeChatId: "", draft: "" }, legacyChats: [] });
  });

  test("keeps the open chat and the unsent draft", () => {
    const restored = restoreForgeWorkspace({ activeChatId: "chat-1", draft: "Check the login flow" });

    assert.deepEqual(restored.workspace, { activeChatId: "chat-1", draft: "Check the login flow" });
  });

  test("hands over chats from an older workspace, keeping the first copy of each id", () => {
    const restored = restoreForgeWorkspace({
      chats: [
        { id: "chat-1", title: "Login review", messages: [] },
        { id: "chat-1", title: "Duplicate", messages: [] },
        { title: "Chat without an id", messages: [] },
        { id: "chat-2", title: "Upload checks", messages: [] },
      ],
    });

    assert.deepEqual(restored.legacyChats.map((chat) => chat.title), ["Login review", "Upload checks"]);
  });

  test("titles an older chat without a title as a new chat", () => {
    const restored = restoreForgeWorkspace({ chats: [{ id: "chat-1", messages: [] }] });

    assert.equal(restored.legacyChats[0]?.title, "New chat");
  });
});

describe("forgeChatCreatedAt", () => {
  const fallback = restoredAt;

  const cases = [
    {
      name: "reads the creation time from a millisecond timestamp prefix in the id",
      chat: { id: `${chatCreatedAt}-a1b2`, messages: [] },
      expected: chatCreatedAt,
    },
    {
      name: "falls back to the first message's timestamp",
      chat: { id: "chat-1", messages: [{ uiTimestamp: chatCreatedAt + 0.5 }] },
      expected: chatCreatedAt,
    },
    {
      name: "ignores a numeric prefix too short to be a timestamp",
      chat: { id: "1234-a1b2", messages: [{ uiTimestamp: chatCreatedAt }] },
      expected: chatCreatedAt,
    },
    {
      name: "uses the fallback when neither the id nor the messages carry a time",
      chat: { id: "chat-1", messages: [] },
      expected: fallback,
    },
  ];

  for (const { name, chat, expected } of cases) {
    test(name, () => {
      assert.equal(forgeChatCreatedAt(chat, fallback), expected);
    });
  }
});

describe("legacyForgeChatInputs", () => {
  test("keeps the workspace order by making each chat older than the one before it", () => {
    const chats = [legacyChat(`${chatCreatedAt}-a`), legacyChat(`${chatCreatedAt}-b`), legacyChat("chat-c")];

    const inputs = legacyForgeChatInputs(chats, restoredAt);

    assert.deepEqual(inputs.map((input) => input.createdAt), [chatCreatedAt, chatCreatedAt - 1, chatCreatedAt - 2]);
  });
});

describe("importLegacyForgeChats", () => {
  test("does not call the importer when there are no chats", async () => {
    const importChats = mock.fn(async (_inputs: ForgeChatInput[]) => 0);

    const imported = await importLegacyForgeChats([], importChats, restoredAt);

    assert.equal(imported, 0);
    assert.equal(importChats.mock.callCount(), 0);
  });

  test("sends every chat in one call and returns the importer's count", async () => {
    const importChats = mock.fn(async (inputs: ForgeChatInput[]) => inputs.length);

    const imported = await importLegacyForgeChats([legacyChat("chat-1"), legacyChat("chat-2")], importChats, restoredAt);

    assert.equal(imported, 2);
    assert.deepEqual(importChats.mock.calls[0]?.arguments[0].map((input) => input.id), ["chat-1", "chat-2"]);
  });

  test("rejects when the import fails so the caller can keep the chats", async () => {
    const importChats = async () => {
      throw new Error("database is locked");
    };

    await assert.rejects(importLegacyForgeChats([legacyChat("chat-1")], importChats, restoredAt), /database is locked/);
  });
});

describe("forgeChatReleasable", () => {
  const idleAndHidden = { visible: false, busy: false, turnChatId: null, pendingChatId: null };

  test("releases the open chat while Forge is hidden and idle", () => {
    assert.equal(forgeChatReleasable(idleAndHidden), true);
  });

  describe("keeps the open chat", () => {
    const cases = [
      { name: "while Forge is visible", state: { ...idleAndHidden, visible: true } },
      { name: "while a request is in flight", state: { ...idleAndHidden, busy: true } },
      { name: "while a turn is running", state: { ...idleAndHidden, turnChatId: "chat-1" } },
      { name: "while an approval is pending", state: { ...idleAndHidden, pendingChatId: "chat-1" } },
    ];

    for (const { name, state } of cases) {
      test(name, () => {
        assert.equal(forgeChatReleasable(state), false);
      });
    }
  });
});
