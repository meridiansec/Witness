import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  clampHistoryIndex,
  identityResponseRecords,
  isReplayHistoryKey,
  KeyedTaskQueue,
  legacyReplayHistoryRecords,
  newReplayHistoryKey,
  restoreReplayHistoryState,
} from "$lib/replay-send-history";

const MAX_KEY_LENGTH = 128;
const storedKey = "5f0c2a1e-8d4b-4c3f-9a7e-2b6d1e0f3c9a";

function base64(text: string): string {
  return Buffer.from(text, "utf8").toString("base64");
}

const loginRequest = base64("POST /login HTTP/1.1\r\nHost: example.com\r\n\r\n");
const profileRequest = base64("GET /profile HTTP/1.1\r\nHost: example.com\r\n\r\n");
const okResponse = base64("HTTP/1.1 200 OK\r\n\r\n");
const forbiddenResponse = base64("HTTP/1.1 403 Forbidden\r\n\r\n");

function identityResponse(name: string, raw: string) {
  return { identityId: `identity-${name}`, name, color: "#2563eb", raw, status: 200, durationMs: 120, size: 19, error: null };
}

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

describe("isReplayHistoryKey", () => {
  test("accepts a stored history key", () => {
    assert.equal(isReplayHistoryKey(storedKey), true);
  });

  test("accepts a key at the length limit and rejects one past it", () => {
    assert.equal(isReplayHistoryKey("k".repeat(MAX_KEY_LENGTH)), true);
    assert.equal(isReplayHistoryKey("k".repeat(MAX_KEY_LENGTH + 1)), false);
  });

  test("rejects a blank or non-string key", () => {
    for (const value of ["", "   ", 42, null, undefined]) {
      assert.equal(isReplayHistoryKey(value), false, String(value));
    }
  });
});

describe("newReplayHistoryKey", () => {
  test("returns a valid key that differs on each call", () => {
    const first = newReplayHistoryKey();
    const second = newReplayHistoryKey();

    assert.equal(isReplayHistoryKey(first), true);
    assert.notEqual(first, second);
  });
});

describe("identityResponseRecords", () => {
  test("converts each stored identity response to a record", () => {
    const records = identityResponseRecords({ "exec-admin": { executionId: "exec-admin", ...identityResponse("admin", okResponse) } });

    assert.deepEqual(records, [{ executionId: "exec-admin", ...identityResponse("admin", okResponse) }]);
  });

  test("uses the object key as the execution id when the response has none", () => {
    const [record] = identityResponseRecords({ "exec-admin": identityResponse("admin", okResponse) });

    assert.equal(record.executionId, "exec-admin");
  });

  test("fills a damaged response with empty values", () => {
    const [record] = identityResponseRecords({ "exec-admin": { raw: "not base64!", status: "200", durationMs: Number.NaN } });

    assert.deepEqual(record, {
      executionId: "exec-admin",
      identityId: "",
      name: "Identity",
      color: "#9ca3af",
      raw: "",
      status: null,
      durationMs: null,
      size: null,
      error: null,
    });
  });

  test("skips entries that are not objects", () => {
    assert.deepEqual(identityResponseRecords({ "exec-admin": "HTTP/1.1 200 OK", "exec-user": null }), []);
  });

  test("returns no records for a value that is not an object", () => {
    for (const value of [null, "exec-admin", [identityResponse("admin", okResponse)]]) {
      assert.deepEqual(identityResponseRecords(value), [], JSON.stringify(value));
    }
  });
});

describe("legacyReplayHistoryRecords", () => {
  test("imports full history entries in order", () => {
    const records = legacyReplayHistoryRecords({
      history: [
        { request: loginRequest, response: okResponse },
        { request: profileRequest, response: forbiddenResponse },
      ],
    });

    assert.deepEqual(records, [
      { request: loginRequest, response: okResponse, identityResponses: [], activeIdentityResponseId: null },
      { request: profileRequest, response: forbiddenResponse, identityResponses: [], activeIdentityResponseId: null },
    ]);
  });

  test("keeps the active identity response when it is one of the entry's responses", () => {
    const [record] = legacyReplayHistoryRecords({
      history: [{ request: loginRequest, identityResponses: { "exec-admin": identityResponse("admin", okResponse) }, activeIdentityResponseId: "exec-admin" }],
    });

    assert.equal(record.activeIdentityResponseId, "exec-admin");
  });

  test("drops an active identity response that the entry does not have", () => {
    const [record] = legacyReplayHistoryRecords({
      history: [{ request: loginRequest, identityResponses: {}, activeIdentityResponseId: "exec-admin" }],
    });

    assert.equal(record.activeIdentityResponseId, null);
  });

  test("pairs request-only history with the on-screen response at the selected index", () => {
    const records = legacyReplayHistoryRecords({
      history: [loginRequest, profileRequest],
      historyIndex: 1,
      response: forbiddenResponse,
      identityResponses: { "exec-admin": identityResponse("admin", okResponse) },
      activeIdentityResponseId: "exec-admin",
    });

    assert.equal(records[0].response, "");
    assert.deepEqual(records[1], {
      request: profileRequest,
      response: forbiddenResponse,
      identityResponses: [{ executionId: "exec-admin", ...identityResponse("admin", okResponse) }],
      activeIdentityResponseId: "exec-admin",
    });
  });

  test("imports damaged entries as empty ones so later indexes still line up", () => {
    const records = legacyReplayHistoryRecords({ history: [null, { request: "not base64!" }, { request: profileRequest }] });

    assert.deepEqual(records.map((record) => record.request), ["", "", profileRequest]);
  });

  test("returns no records when there is no history list", () => {
    assert.deepEqual(legacyReplayHistoryRecords({ history: loginRequest }), []);
  });
});

describe("clampHistoryIndex", () => {
  const cases = [
    { name: "an index inside the history", value: 2, count: 5, expected: 2 },
    { name: "an index past the end", value: 9, count: 5, expected: 4 },
    { name: "an index below the first entry", value: -3, count: 5, expected: -1 },
    { name: "an index into an empty history", value: 0, count: 0, expected: -1 },
    { name: "a fractional index", value: 1.5, count: 5, expected: -1 },
    { name: "a missing index", value: undefined, count: 5, expected: -1 },
  ];

  for (const { name, value, count, expected } of cases) {
    test(`returns ${expected} for ${name}`, () => {
      assert.equal(clampHistoryIndex(value, count), expected);
    });
  }
});

describe("restoreReplayHistoryState", () => {
  test("keeps the key, count and index of a current workspace tab", () => {
    const restored = restoreReplayHistoryState({ historyKey: storedKey, historyCount: 3, historyIndex: 1 });

    assert.deepEqual(restored, { key: storedKey, count: 3, index: 1, legacy: null });
  });

  test("assigns a fresh key to a tab without a valid one", () => {
    const restored = restoreReplayHistoryState({ historyKey: "", historyCount: 3, historyIndex: 1 });

    assert.equal(isReplayHistoryKey(restored.key), true);
    assert.notEqual(restored.key, "");
  });

  test("clamps the index to the stored count", () => {
    assert.equal(restoreReplayHistoryState({ historyKey: storedKey, historyCount: 3, historyIndex: 7 }).index, 2);
  });

  test("treats an invalid stored count as an empty history", () => {
    for (const historyCount of [-2, 1.5, "3"]) {
      const restored = restoreReplayHistoryState({ historyKey: storedKey, historyCount, historyIndex: 0 });

      assert.equal(restored.count, 0, String(historyCount));
    }
  });

  test("returns inline history from an older workspace for import and counts it", () => {
    const restored = restoreReplayHistoryState({ historyKey: storedKey, historyCount: 9, history: [loginRequest, profileRequest] });

    assert.equal(restored.count, 2);
    assert.deepEqual(restored.legacy?.map((record) => record.request), [loginRequest, profileRequest]);
  });
});

describe("KeyedTaskQueue", () => {
  test("runs tasks for the same key one after another", async () => {
    const queue = new KeyedTaskQueue();
    const firstWrite = deferred();
    const order: string[] = [];

    const first = queue.run("tab-1", async () => {
      await firstWrite.promise;
      order.push("first");
    });
    const second = queue.run("tab-1", async () => {
      order.push("second");
    });
    firstWrite.resolve();
    await Promise.all([first, second]);

    assert.deepEqual(order, ["first", "second"]);
  });

  test("runs tasks for different keys independently", async () => {
    const queue = new KeyedTaskQueue();
    const blocked = deferred();
    void queue.run("tab-1", () => blocked.promise);

    const result = await queue.run("tab-2", async () => "sent");

    assert.equal(result, "sent");
    blocked.resolve();
  });

  test("continues with the next task after one fails", async () => {
    const queue = new KeyedTaskQueue();
    const failed = queue.run("tab-1", async () => {
      throw new Error("disk full");
    });

    const next = queue.run("tab-1", async () => "written");

    await assert.rejects(failed, /disk full/);
    assert.equal(await next, "written");
  });

  test("settled waits for every queued task of a key", async () => {
    const queue = new KeyedTaskQueue();
    const write = deferred();
    let written = false;
    void queue.run("tab-1", async () => {
      await write.promise;
      written = true;
    });

    const settled = queue.settled("tab-1");
    write.resolve();
    await settled;

    assert.equal(written, true);
  });

  test("reports a key as pending until its tasks settle", async () => {
    const queue = new KeyedTaskQueue();
    const write = deferred();
    void queue.run("tab-1", () => write.promise);

    assert.equal(queue.pending("tab-1"), true);

    write.resolve();
    await queue.settled("tab-1");
    assert.equal(queue.pending("tab-1"), false);
  });
});
