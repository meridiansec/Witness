import assert from "node:assert/strict";
import { describe, mock, test } from "node:test";

import {
  collectForgeMentionOptions,
  formatFlowDocument,
  listForgeMentionOptions,
  resolveForgeMentionContent,
  type ForgeMentionContext,
  type ForgeReplayMentionTab,
} from "$lib/forge-mention-content";
import { FORGE_MENTION_BODY_CHARS, mentionKey, mentionToken, type ForgeMentionRef } from "$lib/forge-mentions";
import { createIntruderTab } from "$lib/intruder";
import { createFlowStep } from "$lib/flows/model";
import type {
  HistoryDetail,
  HistoryFilter,
  IntruderResult,
  IntruderResultTab,
  IntruderScan,
  OrganizerBundle,
  OrganizerFolder,
  OrganizerItem,
} from "$lib/types";

import { flowOf, rawRequest, rawResponse, requestStep } from "../support/flows";
import { historyEntry } from "../support/history";
import { httpBytes, httpMessage } from "../support/http";

const SAVED_AT = "2026-01-05T12:00:00.000Z";

const loginRequest = httpMessage("POST /login HTTP/1.1", ["Host: example.com"], "user=demo");
const loginResponse = httpMessage("HTTP/1.1 302 Found", ["Location: /profile"]);

function emptyOrganizer(): OrganizerBundle {
  return { version: 1, folders: [], items: [] };
}

function mentionContext(overrides: Partial<ForgeMentionContext> = {}): ForgeMentionContext {
  return {
    groups: [],
    replayTabs: [],
    replayDraft: null,
    fuzzTabs: [],
    fuzzDraft: null,
    artifacts: [],
    flows: [],
    slices: [],
    chats: [],
    getOrganizerSummary: async () => emptyOrganizer(),
    readOrganizerItem: async (id) => {
      throw new Error(`Organizer entry ${id} was not found`);
    },
    readArtifact: async () => null,
    readFlow: async () => null,
    queryHistory: async () => [],
    readHistory: async () => null,
    ...overrides,
  };
}

function replayTab(id: number, title: string, overrides: Partial<ForgeReplayMentionTab> = {}): ForgeReplayMentionTab {
  return { id, title, groupId: null, tls: true, request: httpBytes(loginRequest), response: httpBytes(loginResponse), ...overrides };
}

function folder(id: string, name: string, parentId: string | null = null): OrganizerFolder {
  return { id, name, parentId, createdAt: SAVED_AT, updatedAt: SAVED_AT };
}

function organizerItem(id: string, title: string, folderId: string | null, overrides: Partial<OrganizerItem> = {}): OrganizerItem {
  return {
    id,
    title,
    folderId,
    stageId: null,
    request: httpBytes(loginRequest),
    response: httpBytes(loginResponse),
    tls: true,
    source: "history",
    method: "POST",
    host: "example.com",
    path: "/login",
    status: 302,
    notes: "",
    tags: [],
    createdAt: SAVED_AT,
    updatedAt: SAVED_AT,
    ...overrides,
  };
}

function fuzzRow(sequence: number, payload: string): IntruderResult {
  return {
    id: `result-${sequence}`,
    sequence,
    position: 0,
    payloadIndex: sequence - 1,
    payload,
    payloads: [payload],
    modifiedRanges: [],
    status: 401,
    length: 120,
    durationMs: 35,
    error: "",
  };
}

function fuzzScan(results: IntruderResult[], overrides: Partial<IntruderScan> = {}): IntruderScan {
  return {
    name: "Password spray",
    session: {
      id: "scan-1",
      template: [...httpBytes(loginRequest)],
      tls: true,
      mode: "single",
      payloadRows: results.map((row) => row.payloads),
      totalRequests: results.length,
      repeatIndefinitely: false,
      requestsPerSecond: 0,
      smartThrottle: false,
      rateLimitStatuses: [],
      effectiveRequestsPerSecond: 0,
      throttleCeilingPerSecond: 0,
      throttleBackoffMs: 0,
      throttleRecovered: false,
      theme: "dark",
    },
    startedAt: SAVED_AT,
    completedAt: SAVED_AT,
    running: false,
    stopped: false,
    stopRequested: false,
    currentRequestId: null,
    nextPayloadIndex: results.length,
    throttle: null,
    results,
    resultsLoaded: true,
    resultCount: results.length,
    selectedResultId: null,
    error: "",
    persistenceError: "",
    ...overrides,
  };
}

function fuzzTabsFor(scan: IntruderScan): [ReturnType<typeof createIntruderTab>, IntruderResultTab] {
  const setup = { ...createIntruderTab(1, httpBytes(loginRequest)), title: "Login brute force", scans: [scan] };
  const result: IntruderResultTab = { kind: "result", id: 2, title: scan.name, groupId: null, sourceTabId: 1, scanId: scan.session.id };
  return [setup, result];
}

async function resolveOne(ref: ForgeMentionRef, context: ForgeMentionContext): Promise<string> {
  const bodies = await resolveForgeMentionContent([ref], context);
  return bodies[mentionKey(ref.kind, ref.id)] ?? "";
}

describe("listForgeMentionOptions", () => {
  test("still lists other items when the Organizer cannot be read", async () => {
    const context = mentionContext({
      artifacts: [{ id: "3f2a", name: "Login findings", tags: [] }],
      getOrganizerSummary: async () => {
        throw new Error("project is closed");
      },
    });

    const options = await listForgeMentionOptions(context);

    assert.deepEqual(options.map((option) => option.label), ["Login findings"]);
  });
});

describe("collectForgeMentionOptions", () => {
  test("offers a Replay group only when it contains tabs", () => {
    const context = mentionContext({
      groups: [{ id: "group-auth", name: "Auth" }, { id: "group-empty", name: "Uploads" }],
      replayTabs: [replayTab(1, "Login", { groupId: "group-auth" })],
    });

    const groups = collectForgeMentionOptions(context, null).filter((option) => option.kind === "replay-group");

    assert.deepEqual(groups.map((option) => [option.label, option.detail]), [["Auth", "1 tab"]]);
  });

  test("describes an Organizer entry by its folder path and target", () => {
    const organizer = { ...emptyOrganizer(), folders: [folder("api", "API"), folder("auth", "Auth", "api")], items: [organizerItem("item-1", "Admin login", "auth")] };

    const [entry] = collectForgeMentionOptions(mentionContext(), organizer).filter((option) => option.kind === "organizer-request");

    assert.equal(entry?.detail, "API / Auth · POST example.com /login");
  });

  test("leaves out new chats that have no messages", () => {
    const context = mentionContext({
      chats: [
        { id: "chat-1", title: "New chat", messageCount: 0 },
        { id: "chat-2", title: "New chat", messages: [{ role: "user", content: "Summarize History" }] },
        { id: "chat-3", title: "Login review", messageCount: 0 },
      ],
    });

    const chats = collectForgeMentionOptions(context, null).filter((option) => option.kind === "forge-chat");

    assert.deepEqual(chats.map((option) => option.id).sort(), ["chat-2", "chat-3"]);
  });

  test("names the setup tab a Fuzz result came from", () => {
    const context = mentionContext({ fuzzTabs: fuzzTabsFor(fuzzScan([])) });

    const [option] = collectForgeMentionOptions(context, null).filter((entry) => entry.kind === "fuzz-result");

    assert.equal(option?.detail, "From Login brute force");
  });
});

describe("resolveForgeMentionContent", () => {
  test("reads an item mentioned more than once a single time", async () => {
    const readArtifact = mock.fn(async () => ({ name: "Login findings", body: "Session cookie lacks HttpOnly.", tags: [] }));
    const ref: ForgeMentionRef = { kind: "artifact", id: "3f2a", label: "Login findings" };

    const bodies = await resolveForgeMentionContent([ref, ref], mentionContext({ readArtifact }));

    assert.deepEqual(Object.keys(bodies), [mentionKey("artifact", "3f2a")]);
    assert.equal(readArtifact.mock.callCount(), 1);
  });

  test("tells the model when a mentioned item no longer exists", async () => {
    const body = await resolveOne({ kind: "replay-tab", id: "9", label: "Deleted tab" }, mentionContext());

    assert.equal(body, "Replay tab @Deleted tab is no longer available.");
  });

  test("reports a failed read as unavailable without failing the other mentions", async () => {
    const context = mentionContext({
      readArtifact: async () => {
        throw new Error("artifact store is locked");
      },
      readFlow: async (id) => ({ id, name: "Login flow", doc: flowOf([], {}, id) }),
    });

    const bodies = await resolveForgeMentionContent(
      [{ kind: "artifact", id: "3f2a", label: "Login findings" }, { kind: "flow", id: "flow-login", label: "Login flow" }],
      context,
    );

    assert.equal(bodies[mentionKey("artifact", "3f2a")], "Unavailable: artifact store is locked");
    assert.match(bodies[mentionKey("flow", "flow-login")] ?? "", /^Flow: /);
  });

  test("marks only Organizer mentions unavailable when the Organizer cannot be read", async () => {
    const context = mentionContext({
      getOrganizerSummary: async () => {
        throw new Error("project is closed");
      },
      readArtifact: async () => ({ name: "Login findings", body: "Session cookie lacks HttpOnly.", tags: [] }),
    });

    const bodies = await resolveForgeMentionContent(
      [{ kind: "organizer-request", id: "item-1", label: "Admin login" }, { kind: "artifact", id: "3f2a", label: "Login findings" }],
      context,
    );

    assert.equal(bodies[mentionKey("organizer-request", "item-1")], "Unavailable: project is closed");
    assert.match(bodies[mentionKey("artifact", "3f2a")] ?? "", /Session cookie lacks HttpOnly\./);
  });

  test("does not read the Organizer when no Organizer item is mentioned", async () => {
    const getOrganizerSummary = mock.fn(async () => emptyOrganizer());

    await resolveForgeMentionContent([{ kind: "artifact", id: "3f2a", label: "Login findings" }], mentionContext({ getOrganizerSummary }));

    assert.equal(getOrganizerSummary.mock.callCount(), 0);
  });

  test("sends the unsaved Replay editor text in place of the stored request", async () => {
    const draft = httpMessage("POST /login HTTP/1.1", ["Host: example.com"], "user=admin");
    const context = mentionContext({ replayTabs: [replayTab(4, "Login")], replayDraft: { tabId: 4, value: draft } });

    const body = await resolveOne({ kind: "replay-tab", id: "4", label: "Login" }, context);

    assert.ok(body.includes("user=admin"), body);
    assert.equal(body.includes("user=demo"), false);
  });

  test("reads a Replay tab's messages when they are not held in memory", async () => {
    const readReplayTab = mock.fn(async () => ({ request: httpBytes(loginRequest), response: httpBytes(loginResponse) }));
    const context = mentionContext({ replayTabs: [replayTab(4, "Login", { request: undefined, response: undefined })], readReplayTab });

    const body = await resolveOne({ kind: "replay-tab", id: "4", label: "Login" }, context);

    assert.ok(body.includes("Location: /profile"), body);
    assert.deepEqual(readReplayTab.mock.calls[0]?.arguments, [4]);
  });

  test("includes the requests in a mentioned folder and its sub-folders only", async () => {
    const organizer = {
      ...emptyOrganizer(),
      folders: [folder("api", "API"), folder("auth", "Auth", "api"), folder("billing", "Billing")],
      items: [organizerItem("item-1", "List users", "api"), organizerItem("item-2", "Admin login", "auth"), organizerItem("item-3", "Invoices", "billing")],
    };
    const readOrganizerItem = mock.fn(async (id: string) => organizer.items.find((item) => item.id === id) ?? organizer.items[0]!);
    const context = mentionContext({ getOrganizerSummary: async () => organizer, readOrganizerItem });

    await resolveOne({ kind: "organizer-folder", id: "api", label: "API" }, context);

    assert.deepEqual(readOrganizerItem.mock.calls.map((call) => call.arguments[0]), ["item-1", "item-2"]);
  });

  test("includes only the user and Forge messages of a mentioned chat, with mentions shown as labels", async () => {
    const context = mentionContext({
      chats: [{
        id: "chat-1",
        title: "Login review",
        messages: [
          { role: "user", content: `Review ${mentionToken({ kind: "replay-tab", id: "4", label: "Login" })}` },
          { role: "tool", content: "{\"status\":302}" },
          { role: "assistant", content: "The login redirects to /profile." },
        ],
      }],
    });

    const body = await resolveOne({ kind: "forge-chat", id: "chat-1", label: "Login review" }, context);

    assert.ok(body.endsWith("User: Review @Login\n\nForge: The login redirects to /profile."), body);
    assert.equal(body.includes("status"), false);
  });

  test("counts the marked payload positions in a Fuzz tab's request", async () => {
    const template = httpMessage("POST /login HTTP/1.1", ["Host: example.com"], "user=§admin§&pass=§secret§");
    const tab = { ...createIntruderTab(1, httpBytes(template)), title: "Login brute force" };

    const body = await resolveOne({ kind: "fuzz-tab", id: "1", label: "Login brute force" }, mentionContext({ fuzzTabs: [tab] }));

    assert.match(body, /^Marked positions: 2$/m);
  });

  test("lists at most 60 Fuzz result rows and says how many were left out", async () => {
    const rows = Array.from({ length: 65 }, (_, index) => fuzzRow(index + 1, `password${index + 1}`));
    const context = mentionContext({ fuzzTabs: fuzzTabsFor(fuzzScan(rows)) });

    const body = await resolveOne({ kind: "fuzz-result", id: "2", label: "Password spray" }, context);

    assert.equal(body.match(/^#\d+ status/gm)?.length, 60);
    assert.match(body, /^\[5 more results omitted\]$/m);
  });

  test("includes the request and response of the selected Fuzz result", async () => {
    const rows = [fuzzRow(1, "password1"), fuzzRow(2, "letmein")];
    const selectedRequest = httpMessage("POST /login HTTP/1.1", ["Host: example.com"], "user=admin&pass=letmein");
    const readFuzzResult = mock.fn(async (_scanId: string, _resultId: string) => ({
      request: httpBytes(selectedRequest),
      response: httpBytes(httpMessage("HTTP/1.1 302 Found", ["Location: /admin"])),
    }));
    const context = mentionContext({ fuzzTabs: fuzzTabsFor(fuzzScan(rows, { selectedResultId: "result-2" })), readFuzzResult });

    const body = await resolveOne({ kind: "fuzz-result", id: "2", label: "Password spray" }, context);

    assert.deepEqual(readFuzzResult.mock.calls[0]?.arguments, ["scan-1", "result-2"]);
    assert.ok(body.includes(`Selected result:\nRequest:\n${selectedRequest}`), body);
  });

  test("shows the latest entries tagged by a mentioned History slice", async () => {
    const entry = historyEntry("https://example.com/login", { method: "POST", status: 302 });
    const detail: HistoryDetail = { entry, request: httpBytes(loginRequest), response: httpBytes(loginResponse) };
    const queryHistory = mock.fn(async (_filter: HistoryFilter, _offset: number, _limit: number) => [entry]);
    const context = mentionContext({
      slices: [{ id: "slice-1", name: "Auth traffic", paused: false, clauses: [], createdAt: SAVED_AT, matchCount: 1 }],
      queryHistory,
      readHistory: async () => detail,
    });

    const body = await resolveOne({ kind: "history-slice", id: "slice-1", label: "Auth traffic" }, context);

    assert.equal(queryHistory.mock.calls[0]?.arguments[0].slice, "Auth traffic");
    assert.ok(body.includes("Request:\nPOST /login HTTP/1.1"), body);
  });

  test("clips a long item to the mention body limit", async () => {
    const readArtifact = async () => ({ name: "Crawl notes", body: "a".repeat(FORGE_MENTION_BODY_CHARS * 2), tags: [] });

    const body = await resolveOne({ kind: "artifact", id: "3f2a", label: "Crawl notes" }, mentionContext({ readArtifact }));

    assert.ok(body.endsWith("\n[truncated]"));
    assert.equal(body.length, FORGE_MENTION_BODY_CHARS + "\n[truncated]".length);
  });
});

describe("formatFlowDocument", () => {
  test("lists each request step with its request and marks disabled steps", () => {
    const login = requestStep(rawRequest(["POST /login HTTP/1.1", "Host: example.com"], "user=demo"), { name: "Log in" });
    const profile = requestStep(rawRequest(["GET /profile HTTP/1.1", "Host: example.com"]), { name: "Read profile", enabled: false, response: rawResponse(200) });

    const text = formatFlowDocument(flowOf([login, profile]));

    assert.ok(text.includes("Step 1: Log in (request)\nPOST /login HTTP/1.1\r\nHost: example.com\r\n\r\nuser=demo"), text);
    assert.ok(text.includes("Step 2: Read profile (request, disabled)"), text);
  });

  test("names the flow a nested step runs and the variables it exports", () => {
    const nested = { ...createFlowStep("flow-login", "Log in first"), exports: ["sessionToken"] };

    const text = formatFlowDocument(flowOf([nested]));

    assert.ok(text.endsWith("Step 1: Log in first (flow)\nRuns flow flow-login\nExports: sessionToken"), text);
  });
});
