import assert from "node:assert/strict";
import { after, afterEach, before, beforeEach, describe, mock, test } from "node:test";

import { displayAiKey, saveAiApiKey, waitForAiKeyOperation } from "$lib/ai-credentials";
import { commands } from "$lib/api";
import type { AiKeyStatus } from "$lib/types";

const POLL_INTERVAL_MS = 500;
const OPERATION_TIMEOUT_MS = 180_000;

function keyStatus(overrides: Partial<AiKeyStatus> = {}): AiKeyStatus {
  return { configured: true, prefix: "sk-pr", suffix: "4f2a", pending: false, ...overrides };
}

function flushMicrotasks(): Promise<void> {
  return new Promise((resolve) => setImmediate(resolve));
}

describe("displayAiKey", () => {
  test("shows only the saved prefix and suffix around a fixed-width mask", () => {
    assert.equal(displayAiKey("sk-pr", "4f2a"), "sk-pr••••••4f2a");
  });
});

describe("saveAiApiKey", () => {
  afterEach(() => mock.restoreAll());

  test("rejects an empty key without contacting the backend", async () => {
    const setAiApiKey = mock.method(commands, "setAiApiKey", async () => keyStatus());

    await assert.rejects(saveAiApiKey(""));

    assert.equal(setAiApiKey.mock.callCount(), 0);
  });
});

describe("waitForAiKeyOperation", () => {
  let restoreWindow: () => void;

  before(() => {
    const descriptor = Object.getOwnPropertyDescriptor(globalThis, "window");
    Object.defineProperty(globalThis, "window", { value: globalThis, configurable: true, writable: true });
    restoreWindow = () => {
      if (descriptor) Object.defineProperty(globalThis, "window", descriptor);
      else Reflect.deleteProperty(globalThis, "window");
    };
  });

  after(() => restoreWindow());

  beforeEach(() => mock.timers.enable({ apis: ["setTimeout", "Date"], now: 0 }));

  afterEach(() => {
    mock.timers.reset();
    mock.restoreAll();
  });

  test("returns a settled status without polling", async () => {
    const getStatus = mock.method(commands, "getAiApiKeyStatus", async () => keyStatus());
    const settled = keyStatus();

    const status = await waitForAiKeyOperation(settled);

    assert.equal(status, settled);
    assert.equal(getStatus.mock.callCount(), 0);
  });

  test("polls until the backend reports the operation finished", async () => {
    const replies = [keyStatus({ pending: true, operation: "save" }), keyStatus({ suffix: "9c1d" })];
    const getStatus = mock.method(commands, "getAiApiKeyStatus", async () => replies.shift() ?? keyStatus());

    const waiting = waitForAiKeyOperation(keyStatus({ pending: true, operation: "save" }));
    for (let poll = 0; poll < 2; poll += 1) {
      await flushMicrotasks();
      mock.timers.tick(POLL_INTERVAL_MS);
    }
    const status = await waiting;

    assert.equal(status.suffix, "9c1d");
    assert.equal(getStatus.mock.callCount(), 2);
  });

  test("rejects with the error the backend reports for the operation", async () => {
    const backendError = "The system keychain denied access";
    mock.method(commands, "getAiApiKeyStatus", async () => keyStatus({ error: backendError }));

    const waiting = waitForAiKeyOperation(keyStatus({ pending: true, operation: "delete" }));
    await flushMicrotasks();
    mock.timers.tick(POLL_INTERVAL_MS);

    await assert.rejects(waiting, { message: backendError });
  });

  test("gives up when the operation is still pending after three minutes", async () => {
    mock.method(commands, "getAiApiKeyStatus", async () => keyStatus({ pending: true, operation: "save" }));

    const rejection = assert.rejects(waitForAiKeyOperation(keyStatus({ pending: true, operation: "save" })), /taking too long/);
    for (let elapsed = 0; elapsed <= OPERATION_TIMEOUT_MS; elapsed += POLL_INTERVAL_MS) {
      await flushMicrotasks();
      mock.timers.tick(POLL_INTERVAL_MS);
    }

    await rejection;
  });
});
