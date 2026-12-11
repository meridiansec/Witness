import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  clipMentionText,
  composeMentionMessage,
  describeSliceClauses,
  filterForgeMentions,
  FORGE_MENTION_BODY_CHARS,
  FORGE_MENTION_MESSAGE_CHARS,
  formatHistorySliceMention,
  insertMention,
  mentionDisplayText,
  mentionKey,
  mentionParts,
  mentionQueryAt,
  mentionRefs,
  mentionToken,
  orderForgeMentions,
  renderMentionHtml,
  type ForgeMentionOption,
  type ForgeMentionRef,
} from "$lib/forge-mentions";
import type { SliceClause } from "$lib/types";

// Mention tokens are delimited by these private-use characters inside the draft.
const TOKEN_START = "";
const TOKEN_SEP = "";
const TOKEN_END = "";

const loginTab: ForgeMentionRef = { kind: "replay-tab", id: "4", label: "Login request" };
const findings: ForgeMentionRef = { kind: "artifact", id: "3f2a-91bc", label: "Login findings" };

function option(category: string, label: string, overrides: Partial<ForgeMentionOption> = {}): ForgeMentionOption {
  return { kind: "replay-tab", id: `${category}:${label}`, label, category, detail: "", ...overrides };
}

describe("mentionParts", () => {
  test("splits a draft into text and the mentions written by mentionToken", () => {
    const draft = `Compare ${mentionToken(loginTab)} with ${mentionToken(findings)}`;

    assert.deepEqual(mentionParts(draft), [
      { type: "text", text: "Compare " },
      { type: "mention", ...loginTab },
      { type: "text", text: " with " },
      { type: "mention", ...findings },
    ]);
  });

  test("round-trips ids and labels that contain URL-reserved characters", () => {
    const ref: ForgeMentionRef = { kind: "organizer-request", id: "item/42?x=1", label: "POST /api/users?role=admin 100%" };

    assert.deepEqual(mentionRefs(mentionToken(ref)), [ref]);
  });

  test("strips token delimiters from a label so it cannot forge another mention", () => {
    const forged = `Login${TOKEN_END}${TOKEN_START}artifact${TOKEN_SEP}secret${TOKEN_SEP}Secret${TOKEN_END}`;

    const refs = mentionRefs(mentionToken({ kind: "replay-tab", id: "4", label: forged }));

    assert.deepEqual(refs.map((ref) => ref.kind), ["replay-tab"]);
  });

  test("collapses whitespace in a label and names an empty label Untitled", () => {
    const refs = mentionRefs(mentionToken({ kind: "flow", id: "f1", label: "  Login\n  flow " }) + mentionToken({ kind: "flow", id: "f2", label: "   " }));

    assert.deepEqual(refs.map((ref) => ref.label), ["Login flow", "Untitled"]);
  });

  test("keeps an id with a malformed percent-encoding as written", () => {
    const token = `${TOKEN_START}artifact${TOKEN_SEP}%E0%A4%A${TOKEN_SEP}Notes${TOKEN_END}`;

    assert.equal(mentionRefs(token)[0]?.id, "%E0%A4%A");
  });

  test("leaves a token with an unknown kind as text", () => {
    const token = `${TOKEN_START}secret-store${TOKEN_SEP}1${TOKEN_SEP}Keys${TOKEN_END}`;

    assert.deepEqual(mentionParts(token), [{ type: "text", text: token }]);
  });
});

describe("mentionDisplayText", () => {
  test("shows each mention as its label after an at sign", () => {
    assert.equal(mentionDisplayText(`Check ${mentionToken(loginTab)} now`), "Check @Login request now");
  });
});

describe("renderMentionHtml", () => {
  test("escapes text and labels and keeps line breaks", () => {
    const draft = `<b>Check</b>\n${mentionToken({ kind: "artifact", id: "1", label: "<img src=x>" })}`;

    assert.equal(renderMentionHtml(draft), `&lt;b&gt;Check&lt;/b&gt;<br><span class="forge-mention">@&lt;img src=x&gt;</span>`);
  });
});

describe("mentionQueryAt", () => {
  test("returns the query typed after an at sign at the start of the draft", () => {
    assert.deepEqual(mentionQueryAt("@log", 4), { start: 0, query: "log" });
  });

  test("returns a query that continues past spaces up to the caret", () => {
    const draft = "Compare @login req";

    assert.deepEqual(mentionQueryAt(draft, draft.length), { start: 8, query: "login req" });
  });

  test("ignores an at sign inside a word such as an email address", () => {
    const draft = "Mail admin@example.com";

    assert.equal(mentionQueryAt(draft, draft.length), null);
  });

  test("ends the query at a line break", () => {
    const draft = "@login\nnext line";

    assert.equal(mentionQueryAt(draft, draft.length), null);
  });

  test("does not reach back across an existing mention", () => {
    const draft = `@${mentionToken(loginTab)} and`;

    assert.equal(mentionQueryAt(draft, draft.length), null);
  });

  test("clamps a caret beyond the end of the draft", () => {
    assert.deepEqual(mentionQueryAt("@log", 99), { start: 0, query: "log" });
  });
});

describe("filterForgeMentions", () => {
  test("shows up to eight items per category when nothing is typed", () => {
    const tabs = Array.from({ length: 10 }, (_, index) => option("Replay tab", `Tab ${index + 1}`));
    const flows = [option("Flow", "Login flow", { kind: "flow" })];

    const result = filterForgeMentions([...tabs, ...flows], "");

    assert.deepEqual(
      { shown: result.matches.length, total: result.total, truncated: result.truncated },
      { shown: 9, total: 11, truncated: true },
    );
  });

  describe("matches the query regardless of case", () => {
    const options = [
      option("Replay tab", "Login request"),
      option("Replay tab", "Profile", { detail: "Auth group · HTTPS" }),
      option("Flow", "Checkout", { kind: "flow" }),
    ];
    const cases = [
      { name: "against the label", query: "LOGIN", expected: ["Login request"] },
      { name: "against the detail", query: "auth", expected: ["Profile"] },
      { name: "against the category", query: "flow", expected: ["Checkout"] },
    ];

    for (const { name, query, expected } of cases) {
      test(name, () => {
        const labels = filterForgeMentions(options, query).matches.map((match) => match.label);

        assert.deepEqual(labels, expected);
      });
    }
  });

  test("returns at most fifty matches and reports the full count", () => {
    const options = Array.from({ length: 60 }, (_, index) => option("Replay tab", `Login ${index + 1}`));

    const result = filterForgeMentions(options, "login");

    assert.deepEqual(
      { shown: result.matches.length, total: result.total, truncated: result.truncated },
      { shown: 50, total: 60, truncated: true },
    );
  });
});

describe("insertMention", () => {
  const choice = option("Replay tab", "Login request", { id: "4" });

  test("replaces the typed query with a mention and a space, and moves the caret after them", () => {
    const result = insertMention("Compare @log", 8, 12, choice);

    assert.equal(mentionDisplayText(result.draft), "Compare @Login request ");
    assert.equal(result.caret, result.draft.length);
  });

  test("does not add a space before existing whitespace", () => {
    const result = insertMention("@log now", 0, 4, choice);

    assert.equal(mentionDisplayText(result.draft), "@Login request now");
  });

  test("clamps positions outside the draft", () => {
    const result = insertMention("@log", -5, 50, choice);

    assert.equal(mentionDisplayText(result.draft), "@Login request ");
  });
});

describe("composeMentionMessage", () => {
  test("returns the visible text when the draft has no mentions", () => {
    assert.equal(composeMentionMessage("  Summarize History  ", {}), "Summarize History");
  });

  test("attaches the body of each mentioned item once", () => {
    const draft = `Compare ${mentionToken(loginTab)} and ${mentionToken(loginTab)}`;
    const bodies = { [mentionKey("replay-tab", "4")]: "GET /login HTTP/1.1" };

    const message = composeMentionMessage(draft, bodies);

    assert.equal(
      message,
      "Compare @Login request and @Login request\n\n<forge-attachments>\n[@Login request]\nGET /login HTTP/1.1\n</forge-attachments>",
    );
  });

  test("marks a mentioned item without a body as unavailable", () => {
    const message = composeMentionMessage(mentionToken(findings), {});

    assert.match(message, /\[@Login findings\]\nUnavailable:/);
  });

  test("truncates attachments longer than the message limit", () => {
    const bodies = { [mentionKey("artifact", findings.id)]: "a".repeat(FORGE_MENTION_MESSAGE_CHARS) };

    const message = composeMentionMessage(mentionToken(findings), bodies);

    assert.match(message, /\n\[attachments truncated\]\n<\/forge-attachments>$/);
  });
});

describe("orderForgeMentions", () => {
  test("keeps one option per kind and id", () => {
    const ordered = orderForgeMentions([option("Flow", "Login", { id: "f1" }), option("Flow", "Login copy", { id: "f1" })]);

    assert.deepEqual(ordered.map((entry) => entry.label), ["Login"]);
  });

  test("orders by category, then by label with numbers compared by value", () => {
    const ordered = orderForgeMentions([
      option("Flow", "Checkout", { kind: "flow" }),
      option("Replay tab", "Tab 10"),
      option("Replay tab", "Tab 2"),
      option("Replay group", "Auth", { kind: "replay-group" }),
    ]);

    assert.deepEqual(ordered.map((entry) => entry.label), ["Auth", "Tab 2", "Tab 10", "Checkout"]);
  });

  test("puts unknown categories last", () => {
    const ordered = orderForgeMentions([option("Plugin", "JScout finding"), option("Forge chat", "Login review", { kind: "forge-chat" })]);

    assert.deepEqual(ordered.map((entry) => entry.label), ["Login review", "JScout finding"]);
  });
});

describe("clipMentionText", () => {
  test("keeps text at the limit", () => {
    const text = "a".repeat(FORGE_MENTION_BODY_CHARS);

    assert.equal(clipMentionText(text), text);
  });

  test("cuts longer text at the limit and marks it as truncated", () => {
    const clipped = clipMentionText("abcdef", 4);

    assert.equal(clipped, "abcd\n[truncated]");
  });
});

describe("describeSliceClauses", () => {
  test("describes a slice without clauses as none", () => {
    assert.equal(describeSliceClauses([]), "(none)");
  });

  describe("describes each predicate on its own line", () => {
    const cases: { name: string; clause: SliceClause; expected: string }[] = [
      { name: "host", clause: { negated: false, predicate: { kind: "host", mode: "subdomain", value: "example.com" } }, expected: "is subdomain host example.com" },
      { name: "method", clause: { negated: false, predicate: { kind: "method", methods: ["POST", "PUT"] } }, expected: "is method POST/PUT" },
      { name: "status", clause: { negated: false, predicate: { kind: "status", codes: [401], classes: [5] } }, expected: "is status 401, 5xx" },
      { name: "substring", clause: { negated: false, predicate: { kind: "substring", location: "response", value: "password" } }, expected: "is response containing password" },
      { name: "header with value", clause: { negated: false, predicate: { kind: "header", location: "request", name: "X-Debug", value: "1" } }, expected: "is request header X-Debug=1" },
      { name: "negated header", clause: { negated: true, predicate: { kind: "header", location: "response", name: "Set-Cookie", value: null } }, expected: "is not response header Set-Cookie" },
    ];

    for (const { name, clause, expected } of cases) {
      test(name, () => {
        assert.equal(describeSliceClauses([clause]), expected);
      });
    }
  });
});

describe("formatHistorySliceMention", () => {
  const slice = { name: "Auth traffic", paused: false, matchCount: 0, clauses: [] };

  test("explains that a slice only tags traffic captured after it starts", () => {
    const text = formatHistorySliceMention({ ...slice, entries: [], exchanges: [] });

    assert.match(text, /A slice tags traffic captured after it starts\./);
  });

  test("lists each tagged entry and the request and response of each exchange", () => {
    const text = formatHistorySliceMention({
      ...slice,
      matchCount: 1,
      entries: [{ method: "POST", url: "https://example.com/login", status: 302, length: 0, mimeType: "text/html", durationMs: 41, timestamp: "2026-01-05T12:00:00Z" }],
      exchanges: [{ title: "POST https://example.com/login", request: "POST /login HTTP/1.1", response: "" }],
    });

    assert.ok(text.includes("POST https://example.com/login 302 0B 41ms text/html 2026-01-05T12:00:00Z"), text);
    assert.ok(text.includes("Request:\nPOST /login HTTP/1.1\nResponse:\n(empty)"), text);
  });
});
