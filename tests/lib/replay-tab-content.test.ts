import assert from "node:assert/strict";
import { afterEach, beforeEach, describe, mock, test } from "node:test";

import {
  inlineReplayContent,
  REPLAY_CONTENT_WRITE_DELAY_MS,
  ReplayTabContentStore,
  replayTabSnapshot,
  restoreReplayTabSummary,
  sameReplayContent,
} from "$lib/replay-tab-content";
import type { ReplayContentLike, ReplayTabContentStoreOptions } from "$lib/replay-tab-content";

const idleMs = 60_000;
const loginRequest = "POST /login HTTP/1.1\r\nHost: example.com\r\n\r\n";
const profileRequest = "GET /profile HTTP/1.1\r\nHost: example.com\r\n\r\n";

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

/** A store over an in-memory map of saved tab bodies, holding at most two tabs in memory. */
function contentStore(saved: Record<string, string> = {}, options: Partial<ReplayTabContentStoreOptions<string>> = {}) {
  const storage = new Map(Object.entries(saved));
  const clock = { now: 0 };
  const read = mock.fn(async (key: string) => storage.get(key) ?? null);
  const write = mock.fn(async (key: string, value: string) => {
    storage.set(key, value);
  });
  const remove = mock.fn(async (keys: string[]) => {
    for (const key of keys) storage.delete(key);
  });
  const onEvict = mock.fn((_key: string, _value: string) => {});
  const store = new ReplayTabContentStore<string>({
    read,
    write,
    remove,
    empty: () => "",
    onEvict,
    maxEntries: 2,
    idleMs,
    now: () => clock.now,
    autoSweep: false,
    ...options,
  });
  return { store, storage, clock, read, write, remove, onEvict };
}

describe("ReplayTabContentStore", () => {
  beforeEach(() => {
    mock.timers.enable({ apis: ["setTimeout"] });
  });

  afterEach(() => {
    mock.timers.reset();
  });

  test("reads a tab from storage once and serves later loads from memory", async () => {
    const { store, read } = contentStore({ "tab-1": loginRequest });

    await store.load("tab-1");
    const content = await store.load("tab-1");

    assert.equal(content, loginRequest);
    assert.equal(read.mock.callCount(), 1);
  });

  test("loads an empty tab when nothing is stored for it", async () => {
    const { store } = contentStore();

    assert.equal(await store.load("tab-1"), "");
  });

  test("evicts the least recently used tab when the limit is exceeded", async () => {
    const { store, onEvict } = contentStore({ "tab-1": loginRequest, "tab-2": profileRequest, "tab-3": loginRequest });
    await store.load("tab-1");
    await store.load("tab-2");
    store.touch("tab-1");

    await store.load("tab-3");

    assert.deepEqual(store.keys().sort(), ["tab-1", "tab-3"]);
    assert.deepEqual(onEvict.mock.calls.map((call) => call.arguments), [["tab-2", profileRequest]]);
  });

  test("never evicts a pinned tab", async () => {
    const { store } = contentStore({ "tab-1": loginRequest, "tab-2": profileRequest, "tab-3": loginRequest });
    store.pin("tab-1");
    await store.load("tab-1");

    await store.load("tab-2");
    await store.load("tab-3");

    assert.equal(store.has("tab-1"), true);
  });

  test("never evicts a tab with unsaved changes", async () => {
    const { store, onEvict } = contentStore({ "tab-2": profileRequest, "tab-3": loginRequest });
    store.changed("tab-1", loginRequest);

    await store.load("tab-2");
    await store.load("tab-3");
    store.sweep(idleMs * 2);

    assert.equal(store.peek("tab-1"), loginRequest);
    assert.equal(onEvict.mock.calls.some((call) => call.arguments[0] === "tab-1"), false);
  });

  test("drops tabs that have been idle for the idle time", async () => {
    const { store, clock } = contentStore({ "tab-1": loginRequest, "tab-2": profileRequest });
    await store.load("tab-1");
    clock.now = idleMs / 2;
    await store.load("tab-2");

    const dropped = store.sweep(idleMs);

    assert.equal(dropped, 1);
    assert.deepEqual(store.keys(), ["tab-2"]);
  });

  test("returns unsaved content from load without reading storage", async () => {
    const { store, read } = contentStore({ "tab-1": loginRequest });
    store.changed("tab-1", profileRequest);

    const content = await store.load("tab-1");

    assert.equal(content, profileRequest);
    assert.equal(read.mock.callCount(), 0);
  });

  test("writes a change once the write delay has passed", async () => {
    const { store, write } = contentStore();
    store.changed("tab-1", loginRequest);

    mock.timers.tick(REPLAY_CONTENT_WRITE_DELAY_MS - 1);
    assert.equal(write.mock.callCount(), 0);

    mock.timers.tick(1);
    await store.settled("tab-1");
    assert.deepEqual(write.mock.calls.map((call) => call.arguments), [["tab-1", loginRequest]]);
    assert.equal(store.isDirty("tab-1"), false);
  });

  test("writes several quick changes once with the latest content", async () => {
    const { store, write } = contentStore();
    store.changed("tab-1", loginRequest);
    mock.timers.tick(REPLAY_CONTENT_WRITE_DELAY_MS / 2);
    store.changed("tab-1", profileRequest);

    mock.timers.tick(REPLAY_CONTENT_WRITE_DELAY_MS);
    await store.settled("tab-1");

    assert.deepEqual(write.mock.calls.map((call) => call.arguments), [["tab-1", profileRequest]]);
  });

  test("flush writes unsaved tabs without waiting for the delay", async () => {
    const { store, storage } = contentStore();
    store.changed("tab-1", loginRequest);
    store.changed("tab-2", profileRequest);

    await store.flush();

    assert.deepEqual(Object.fromEntries(storage), { "tab-1": loginRequest, "tab-2": profileRequest });
    assert.equal(store.dirtyCount, 0);
  });

  test("keeps a tab unsaved and reports the error when its write fails", async () => {
    const onWriteError = mock.fn((_key: string, _reason: unknown) => {});
    const { store, write } = contentStore({}, { onWriteError });
    write.mock.mockImplementationOnce(async () => {
      throw new Error("database is locked");
    });
    store.changed("tab-1", loginRequest);

    await store.flush();

    assert.equal(store.isDirty("tab-1"), true);
    assert.equal(onWriteError.mock.calls[0]?.arguments[0], "tab-1");
  });

  test("retries a failed write on the next flush", async () => {
    const { store, storage, write } = contentStore({}, { onWriteError: () => {} });
    write.mock.mockImplementationOnce(async () => {
      throw new Error("database is locked");
    });
    store.changed("tab-1", loginRequest);
    await store.flush();

    await store.flush();

    assert.equal(storage.get("tab-1"), loginRequest);
    assert.equal(store.isDirty("tab-1"), false);
  });

  test("updates a tab that is not in memory in storage without keeping it", async () => {
    const { store, storage } = contentStore({ "tab-1": loginRequest });

    await store.update("tab-1", (request) => request.replace("/login", "/logout"));

    assert.equal(storage.get("tab-1"), loginRequest.replace("/login", "/logout"));
    assert.equal(store.has("tab-1"), false);
  });

  test("updates a tab in memory as an unsaved change", async () => {
    const { store } = contentStore({ "tab-1": loginRequest });
    await store.load("tab-1");

    await store.update("tab-1", (request) => request.replace("/login", "/logout"));

    assert.equal(store.peek("tab-1"), loginRequest.replace("/login", "/logout"));
    assert.equal(store.isDirty("tab-1"), true);
  });

  test("a load waits for a pending update of the same tab", async () => {
    const { store } = contentStore({ "tab-1": loginRequest });

    const update = store.update("tab-1", (request) => request.replace("/login", "/logout"));
    const content = await store.load("tab-1");
    await update;

    assert.equal(content, loginRequest.replace("/login", "/logout"));
  });

  test("imports entries in batches and keeps only accepted ones in memory", async () => {
    const { store } = contentStore();
    const writeBatch = mock.fn(async (_batch: { key: string; value: string }[]) => {});
    const entries = [
      { key: "tab-1", value: loginRequest },
      { key: "tab-2", value: profileRequest },
      { key: "tab-3", value: loginRequest },
    ];

    const written = await store.import(entries, writeBatch, (key) => key === "tab-3", 2);

    assert.equal(written, 3);
    assert.deepEqual(writeBatch.mock.calls.map((call) => call.arguments[0].length), [2, 1]);
    assert.deepEqual(store.keys(), ["tab-3"]);
  });

  test("clear discards unsaved changes without writing them", async () => {
    const { store, write } = contentStore();
    store.changed("tab-1", loginRequest);

    store.clear();
    mock.timers.tick(REPLAY_CONTENT_WRITE_DELAY_MS);
    await store.settled("tab-1");

    assert.equal(write.mock.callCount(), 0);
    assert.equal(store.has("tab-1"), false);
  });

  test("clear cancels updates that are still queued", async () => {
    const { store, write } = contentStore({ "tab-1": loginRequest });
    const update = store.update("tab-1", (request) => request.replace("/login", "/logout"));

    store.clear();
    await update;

    assert.equal(write.mock.callCount(), 0);
  });

  test("delete removes tabs from storage after their pending writes finish", async () => {
    const { store, write, remove } = contentStore();
    const writeStarted = deferred();
    const writeDone = deferred();
    write.mock.mockImplementationOnce(async () => {
      writeStarted.resolve();
      await writeDone.promise;
    });
    store.changed("tab-1", loginRequest);
    void store.flush();
    await writeStarted.promise;

    const deletion = store.delete(["tab-1"]);
    assert.equal(remove.mock.callCount(), 0);

    writeDone.resolve();
    await deletion;
    assert.deepEqual(remove.mock.calls.map((call) => call.arguments), [[["tab-1"]]]);
    assert.equal(store.has("tab-1"), false);
  });
});

describe("inlineReplayContent", () => {
  test("returns null for a snapshot that carries no bodies", () => {
    assert.equal(inlineReplayContent({ id: 1, title: "Login", historyKey: "tab-1" }), null);
  });

  test("returns the bodies of an older snapshot, filling missing fields", () => {
    const content = inlineReplayContent({ id: 1, title: "Login", request: loginRequest });

    assert.deepEqual(content, { request: loginRequest, response: "", identityResponses: {}, activeIdentityResponseId: null });
  });

  test("treats identity responses alone as inline content", () => {
    const identityResponses = { "exec-admin": { status: 200 } };

    const content = inlineReplayContent({ identityResponses, activeIdentityResponseId: "exec-admin" });

    assert.deepEqual(content, { request: "", response: "", identityResponses, activeIdentityResponseId: "exec-admin" });
  });
});

describe("replayTabSnapshot", () => {
  const meta = { id: 1, title: "Login", tls: true };

  test("carries tab metadata only when no bodies wait for import", () => {
    assert.deepEqual(replayTabSnapshot(meta, null), meta);
  });

  test("carries the bodies that still wait for import", () => {
    const pending = { request: loginRequest, response: "", identityResponses: {}, activeIdentityResponseId: null };

    assert.deepEqual(replayTabSnapshot(meta, pending), { ...meta, ...pending });
  });
});

describe("restoreReplayTabSummary", () => {
  test("restores a stored summary", () => {
    const summary = { host: "example.com", requestLength: 52, responseLength: 1_024 };

    assert.deepEqual(restoreReplayTabSummary(summary), summary);
  });

  test("replaces invalid lengths with zero", () => {
    const summary = restoreReplayTabSummary({ host: "example.com", requestLength: -1, responseLength: "1024" });

    assert.deepEqual(summary, { host: "example.com", requestLength: 0, responseLength: 0 });
  });

  test("returns an empty summary for a value that is not an object", () => {
    for (const value of [null, "example.com", [52, 1_024]]) {
      assert.deepEqual(restoreReplayTabSummary(value), { host: "", requestLength: 0, responseLength: 0 }, JSON.stringify(value));
    }
  });
});

describe("sameReplayContent", () => {
  const request = new TextEncoder().encode(loginRequest);
  const response = new TextEncoder().encode("HTTP/1.1 200 OK\r\n\r\n");
  const adminResponse = {
    raw: response,
    status: 200,
    durationMs: 120,
    size: 19,
    error: null,
    sending: false,
    name: "admin",
    identityId: "identity-admin",
    color: "#2563eb",
  };
  const content: ReplayContentLike = {
    request,
    response,
    identityResponses: { "exec-admin": adminResponse },
    activeIdentityResponseId: "exec-admin",
  };

  test("treats content with the same bodies and identity responses as unchanged", () => {
    const copy: ReplayContentLike = { ...content, identityResponses: { "exec-admin": { ...adminResponse } } };

    assert.equal(sameReplayContent(content, copy), true);
  });

  describe("reports a change", () => {
    const cases: { name: string; changed: ReplayContentLike }[] = [
      { name: "when a body is replaced", changed: { ...content, request: new TextEncoder().encode(loginRequest) } },
      { name: "when the active identity response changes", changed: { ...content, activeIdentityResponseId: null } },
      { name: "when an identity response is added", changed: { ...content, identityResponses: { ...content.identityResponses, "exec-user": adminResponse } } },
      { name: "when an identity response starts sending", changed: { ...content, identityResponses: { "exec-admin": { ...adminResponse, sending: true } } } },
      { name: "when an identity response status changes", changed: { ...content, identityResponses: { "exec-admin": { ...adminResponse, status: 403 } } } },
    ];

    for (const { name, changed } of cases) {
      test(name, () => {
        assert.equal(sameReplayContent(content, changed), false);
      });
    }
  });
});
