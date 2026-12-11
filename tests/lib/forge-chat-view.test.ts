import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { countUserMessages, forgeTranscriptLayout, forgeWindowStart } from "$lib/forge-chat-view";

type Row = { role: string; uiEvent?: string; uiToolName?: string };

const user: Row = { role: "user" };
const assistant: Row = { role: "assistant" };
const toolResult: Row = { role: "tool" };

function approval(uiEvent: string, uiToolName: string): Row {
  return { role: "tool", uiEvent, uiToolName };
}

describe("forgeTranscriptLayout", () => {
  test("finds the last assistant message", () => {
    const layout = forgeTranscriptLayout([user, assistant, toolResult, assistant, user]);

    assert.equal(layout.lastAssistantIndex, 3);
  });

  test("reports no assistant message in a transcript without one", () => {
    const layout = forgeTranscriptLayout([user, user]);

    assert.equal(layout.lastAssistantIndex, -1);
  });

  test("groups consecutive approvals of the same tool under the first one", () => {
    const send = approval("approved", "replay_send");

    const layout = forgeTranscriptLayout([user, assistant, send, send, send]);

    assert.deepEqual([...layout.approvalRunHead], [-1, -1, -1, 2, 2]);
    assert.equal(layout.approvalCount[2], 3);
  });

  describe("starts a new approval run", () => {
    const cases = [
      { name: "when the tool changes", second: approval("approved", "fuzz_start") },
      { name: "when the approval kind changes", second: approval("trusted", "replay_send") },
    ];

    for (const { name, second } of cases) {
      test(name, () => {
        const layout = forgeTranscriptLayout([approval("approved", "replay_send"), second]);

        assert.equal(layout.approvalRunHead[1], -1);
      });
    }
  });

  test("does not group rejections or plain tool results", () => {
    const rejected = approval("rejected", "replay_send");

    const layout = forgeTranscriptLayout([rejected, rejected, toolResult, toolResult]);

    assert.deepEqual([...layout.approvalRunHead], [-1, -1, -1, -1]);
  });

  test("ends an approval run at any other message", () => {
    const send = approval("approved", "replay_send");

    const layout = forgeTranscriptLayout([send, assistant, send]);

    assert.equal(layout.approvalRunHead[2], -1);
  });
});

describe("countUserMessages", () => {
  test("counts only messages written by the user", () => {
    assert.equal(countUserMessages([user, assistant, toolResult, user, { role: "system" }]), 2);
  });
});

describe("forgeWindowStart", () => {
  test("starts at the first message when the transcript fits the window", () => {
    const messages = [user, assistant, user];

    assert.equal(forgeWindowStart(forgeTranscriptLayout(messages), messages.length, 10), 0);
  });

  test("shows the most recent messages that fit the window", () => {
    const messages = [user, assistant, user, assistant, user];

    assert.equal(forgeWindowStart(forgeTranscriptLayout(messages), messages.length, 2), 3);
  });

  test("moves back to the start of an approval run the window would split", () => {
    const send = approval("approved", "replay_send");
    const messages = [user, assistant, send, send, send, assistant];

    assert.equal(forgeWindowStart(forgeTranscriptLayout(messages), messages.length, 2), 2);
  });

  test("shows at least one message for a window size below one", () => {
    const messages = [user, assistant, user];

    assert.equal(forgeWindowStart(forgeTranscriptLayout(messages), messages.length, 0), 2);
  });
});
