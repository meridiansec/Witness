import assert from "node:assert/strict";
import { afterEach, beforeEach, describe, mock, test } from "node:test";
import { get } from "svelte/store";

import { createToastStore, TOAST_DURATION_MS, TOAST_MAX, toastMessage } from "$lib/toast";
import type { ToastItem } from "$lib/toast";

function messages(store: ReturnType<typeof createToastStore>): string[] {
  return get(store).map((toast) => toast.message);
}

describe("toastMessage", () => {
  const cases = [
    { name: "an Error", reason: new Error("Proxy port is already in use"), expected: "Proxy port is already in use" },
    { name: "an object with a message, as Tauri commands reject with", reason: { kind: "Io", message: "Project file is locked" }, expected: "Project file is locked" },
    { name: "a string", reason: "Connection refused", expected: "Connection refused" },
    { name: "an object whose message is not text", reason: { message: 404 }, expected: "[object Object]" },
    { name: "null", reason: null, expected: "null" },
  ];

  for (const { name, reason, expected } of cases) {
    test(`describes ${name}`, () => {
      assert.equal(toastMessage(reason), expected);
    });
  }
});

describe("createToastStore", () => {
  beforeEach(() => {
    mock.timers.enable({ apis: ["setTimeout"] });
  });

  afterEach(() => {
    mock.timers.reset();
  });

  test("shows a message with surrounding whitespace removed", () => {
    const toasts = createToastStore();

    const shown = toasts.show("  Request saved to Organizer \n");

    assert.equal(shown?.message, "Request saved to Organizer");
    assert.deepEqual(get(toasts), [shown]);
  });

  test("ignores a blank message", () => {
    const toasts = createToastStore();

    const shown = toasts.show("   ");

    assert.equal(shown, undefined);
    assert.deepEqual(get(toasts), []);
  });

  test("returns the visible toast instead of repeating a message", () => {
    const toasts = createToastStore();
    const first = toasts.show("Proxy stopped");

    const second = toasts.show("Proxy stopped");

    assert.equal(second, first);
    assert.deepEqual(messages(toasts), ["Proxy stopped"]);
  });

  test("keeps only the newest toasts up to the default limit", () => {
    const toasts = createToastStore();
    const shown = Array.from({ length: TOAST_MAX + 1 }, (_, index) => `Request ${index + 1} sent`);

    for (const message of shown) toasts.show(message);

    assert.deepEqual(messages(toasts), shown.slice(1));
  });

  test("keeps only the newest toasts up to a configured limit", () => {
    const toasts = createToastStore({ max: 1 });

    toasts.show("Proxy started");
    toasts.show("Scope updated");

    assert.deepEqual(messages(toasts), ["Scope updated"]);
  });

  test("dismisses a toast once its duration has passed", () => {
    const toasts = createToastStore();
    toasts.show("Request sent");

    mock.timers.tick(TOAST_DURATION_MS - 1);
    assert.deepEqual(messages(toasts), ["Request sent"]);

    mock.timers.tick(1);
    assert.deepEqual(messages(toasts), []);
  });

  test("gives each toast its own lifetime", () => {
    const durationMs = 3_000;
    const toasts = createToastStore({ durationMs });
    toasts.show("Proxy started");
    mock.timers.tick(durationMs / 2);
    toasts.show("Scope updated");

    mock.timers.tick(durationMs / 2);

    assert.deepEqual(messages(toasts), ["Scope updated"]);
  });

  test("dismisses one toast by id", () => {
    const toasts = createToastStore();
    const saved = toasts.show("Project saved");
    toasts.show("Proxy started");

    toasts.dismiss(saved?.id);

    assert.deepEqual(messages(toasts), ["Proxy started"]);
  });

  test("dismisses every toast when no id is given", () => {
    const toasts = createToastStore();
    toasts.show("Project saved");
    toasts.show("Proxy started");

    toasts.dismiss();

    assert.deepEqual(get(toasts), []);
  });

  test("clear removes every toast", () => {
    const toasts = createToastStore();
    toasts.show("Project saved");
    toasts.show("Proxy started");

    toasts.clear();

    assert.deepEqual(get(toasts), []);
  });

  test("carries extra fields on the toast", () => {
    const toasts = createToastStore<ToastItem & { tone: "error" | "info" }>();

    const shown = toasts.show("Certificate could not be generated", { tone: "error" });

    assert.equal(shown?.tone, "error");
  });
});
