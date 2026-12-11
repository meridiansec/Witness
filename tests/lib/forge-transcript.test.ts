import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  clipToolResultForTranscript,
  FORGE_TOOL_RESULT_MODEL_BYTES,
  FORGE_TOOL_RESULT_UI_BYTES,
  FORGE_TURN_BUDGET_MS,
  forgeTurnBudgetMessage,
  messagesForProvider,
  trimStoredMessages,
  turnBudgetReason,
  type TranscriptMessage,
} from "$lib/forge-transcript";

const turnStartedAt = Date.UTC(2026, 0, 5, 12);
const encoder = new TextEncoder();

function byteLength(text: string): number {
  return encoder.encode(text).byteLength;
}

function toolCall(id: string, name: string): TranscriptMessage {
  return { role: "assistant", content: null, toolCalls: [{ id, function: { name } }] };
}

function toolResult(toolCallId: string, content: string, uiToolName?: string): TranscriptMessage {
  return { role: "tool", toolCallId, content, ...(uiToolName ? { uiToolName } : {}) };
}

describe("turnBudgetReason", () => {
  test("returns null while the turn is within its time and step limits", () => {
    const reason = turnBudgetReason({ startedAt: turnStartedAt, steps: 4, stepLimit: 25, now: turnStartedAt + FORGE_TURN_BUDGET_MS - 1 });

    assert.equal(reason, null);
  });

  test("stops the turn once thirty minutes have passed", () => {
    const reason = turnBudgetReason({ startedAt: turnStartedAt, steps: 4, stepLimit: 25, now: turnStartedAt + FORGE_TURN_BUDGET_MS });

    assert.equal(reason, "time");
  });

  test("stops the turn when it reaches the step limit", () => {
    const reason = turnBudgetReason({ startedAt: turnStartedAt, steps: 25, stepLimit: 25, now: turnStartedAt });

    assert.equal(reason, "steps");
  });

  test("reports the time limit when both limits are reached", () => {
    const reason = turnBudgetReason({ startedAt: turnStartedAt, steps: 25, stepLimit: 25, now: turnStartedAt + FORGE_TURN_BUDGET_MS });

    assert.equal(reason, "time");
  });

  describe("allows at least one step for an unusable step limit", () => {
    for (const stepLimit of [0, -3, Number.NaN]) {
      test(`step limit ${stepLimit}`, () => {
        assert.equal(turnBudgetReason({ startedAt: turnStartedAt, steps: 0, stepLimit, now: turnStartedAt }), null);
        assert.equal(turnBudgetReason({ startedAt: turnStartedAt, steps: 1, stepLimit, now: turnStartedAt }), "steps");
      });
    }
  });
});

describe("forgeTurnBudgetMessage", () => {
  test("tells the user how many model steps the turn used", () => {
    assert.equal(forgeTurnBudgetMessage("steps", 25), "Forge paused after 25 model steps. Send another message to continue from here.");
  });

  test("tells the user the turn ran out of time", () => {
    assert.equal(forgeTurnBudgetMessage("time", 25), "Forge paused after 30 minutes. Send another message to continue from here.");
  });
});

describe("clipToolResultForTranscript", () => {
  test("keeps a result that fits the transcript limit", () => {
    const content = "a".repeat(FORGE_TOOL_RESULT_UI_BYTES);

    assert.equal(clipToolResultForTranscript(content), content);
  });

  test("clips a larger result to the limit and marks it as truncated", () => {
    const clipped = clipToolResultForTranscript("a".repeat(FORGE_TOOL_RESULT_UI_BYTES + 1));

    assert.ok(byteLength(clipped) <= FORGE_TOOL_RESULT_UI_BYTES);
    assert.match(clipped, /\[tool result truncated\]$/);
  });

  test("does not split a multi-byte character at the cut", () => {
    // Three-byte characters make the byte budget fall inside a character.
    const clipped = clipToolResultForTranscript("€".repeat(FORGE_TOOL_RESULT_UI_BYTES));

    assert.equal(clipped.includes("�"), false);
  });
});

describe("trimStoredMessages", () => {
  test("returns every message when the transcript is within the limit", () => {
    const messages = [{ role: "user" }, { role: "assistant" }];

    assert.deepEqual(trimStoredMessages(messages, 2), messages);
  });

  test("keeps the newest messages up to the limit", () => {
    const messages = [{ role: "user", id: 1 }, { role: "assistant", id: 2 }, { role: "user", id: 3 }, { role: "assistant", id: 4 }];

    assert.deepEqual(trimStoredMessages(messages, 2).map((message) => message.id), [3, 4]);
  });

  test("does not start on tool results whose call was trimmed away", () => {
    const messages = [{ role: "user", id: 1 }, { role: "assistant", id: 2 }, { role: "tool", id: 3 }, { role: "tool", id: 4 }, { role: "assistant", id: 5 }];

    assert.deepEqual(trimStoredMessages(messages, 3).map((message) => message.id), [5]);
  });
});

describe("messagesForProvider", () => {
  test("sends a tagged user message's attachment text in place of the visible text", () => {
    const messages: TranscriptMessage[] = [{ role: "user", content: "Review @Login", modelContent: "Review @Login\n\n<forge-attachments>…</forge-attachments>" }];

    const [sent] = messagesForProvider(messages);

    assert.equal(sent?.content, "Review @Login\n\n<forge-attachments>…</forge-attachments>");
  });

  test("replaces an older tool result with a one-line summary naming the tool", () => {
    const messages: TranscriptMessage[] = [
      { role: "user", content: "Find login requests" },
      toolCall("call-1", "history_search"),
      toolResult("call-1", "{\n  \"total\": 3\n}"),
      { role: "assistant", content: "Found 3 requests." },
      { role: "user", content: "Open the first one" },
    ];

    const sent = messagesForProvider(messages, 2);

    assert.equal(sent[2]?.content, "[history_search succeeded] { \"total\": 3 }");
  });

  test("marks an older tool result that reports an error as failed", () => {
    const messages: TranscriptMessage[] = [
      toolCall("call-1", "replay_send"),
      toolResult("call-1", "Tool failed: Replay tab 4 was not found"),
      { role: "assistant", content: "That tab is gone." },
      { role: "user", content: "Try tab 2" },
    ];

    const sent = messagesForProvider(messages, 2);

    assert.equal(sent[1]?.content, "[replay_send failed] Tool failed: Replay tab 4 was not found");
  });

  test("names an older tool result after the tool recorded on it", () => {
    const messages: TranscriptMessage[] = [
      toolResult("call-unknown", "Approved", "history_clear"),
      { role: "assistant", content: "History is clear." },
      { role: "user", content: "Thanks" },
    ];

    const sent = messagesForProvider(messages, 2);

    assert.equal(sent[0]?.content, "[history_clear succeeded] Approved");
  });

  test("keeps every result of a recent tool call in full", () => {
    const messages: TranscriptMessage[] = [
      { role: "user", content: "Read both tabs" },
      { role: "assistant", content: null, toolCalls: [{ id: "call-1", function: { name: "replay_tab_read" } }, { id: "call-2", function: { name: "replay_tab_read" } }] },
      toolResult("call-1", "GET /login HTTP/1.1"),
      toolResult("call-2", "GET /logout HTTP/1.1"),
    ];

    const sent = messagesForProvider(messages, 1);

    assert.deepEqual(sent.slice(2).map((message) => message.content), ["GET /login HTTP/1.1", "GET /logout HTTP/1.1"]);
  });

  test("clips a recent tool result to the model limit", () => {
    const messages: TranscriptMessage[] = [toolCall("call-1", "history_read"), toolResult("call-1", "a".repeat(FORGE_TOOL_RESULT_MODEL_BYTES + 1))];

    const sent = messagesForProvider(messages);

    assert.ok(byteLength(sent[1]?.content ?? "") <= FORGE_TOOL_RESULT_MODEL_BYTES);
  });
});
