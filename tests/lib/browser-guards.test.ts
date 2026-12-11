import assert from "node:assert/strict";
import { afterEach, beforeEach, describe, mock, test } from "node:test";

import { installBrowserGuards, isBrowserShortcut } from "$lib/browser-guards";
import type { ShortcutPlatform } from "$lib/keyboard-shortcuts";

import { FakeAnchorElement, FakeElement, FakeImageElement, installFakeDom, keyEvent } from "../support/dom";
import type { FakeKeyEvent } from "../support/dom";

type Listener = (event: unknown) => void;
type Registration = { type: string; listener: Listener; capture: boolean };

/** Records listeners the way `window` does, so a test can dispatch fake events to them. */
class FakeWindow {
  registrations: Registration[] = [];

  addEventListener(type: string, listener: Listener, capture = false) {
    this.registrations.push({ type, listener, capture });
  }

  removeEventListener(type: string, listener: Listener, capture = false) {
    this.registrations = this.registrations.filter(
      (entry) => !(entry.type === type && entry.listener === listener && entry.capture === capture),
    );
  }

  dispatch(type: string, event: unknown) {
    for (const entry of this.registrations.filter((candidate) => candidate.type === type)) entry.listener(event);
  }
}

function cancelable<T extends object>(fields: T) {
  return { ...fields, preventDefault: mock.fn<() => void>() };
}

describe("isBrowserShortcut", () => {
  const blocked: { name: string; platform: ShortcutPlatform; event: FakeKeyEvent }[] = [
    { name: "reload with Command+R on macOS", platform: "macos", event: keyEvent("r", { metaKey: true }) },
    { name: "reload with Ctrl+R on Windows", platform: "windows", event: keyEvent("r", { ctrlKey: true }) },
    { name: "hard reload with Ctrl+Shift+R on Linux", platform: "linux", event: keyEvent("R", { ctrlKey: true, shiftKey: true }) },
    { name: "reload with F5", platform: "linux", event: keyEvent("F5") },
    { name: "print with Command+P on macOS", platform: "macos", event: keyEvent("p", { metaKey: true }) },
    { name: "find with Ctrl+F on Windows", platform: "windows", event: keyEvent("f", { ctrlKey: true }) },
    { name: "view source with Ctrl+U on Linux", platform: "linux", event: keyEvent("u", { ctrlKey: true }) },
    { name: "developer tools with F12", platform: "windows", event: keyEvent("F12") },
    { name: "developer tools with Ctrl+Shift+I on Windows", platform: "windows", event: keyEvent("I", { ctrlKey: true, shiftKey: true }) },
    { name: "inspect element with Command+Shift+C on macOS", platform: "macos", event: keyEvent("c", { metaKey: true, shiftKey: true }) },
    { name: "back with Alt+ArrowLeft on Windows", platform: "windows", event: keyEvent("ArrowLeft", { altKey: true }) },
    { name: "back with Command+[ on macOS", platform: "macos", event: keyEvent("[", { code: "BracketLeft", metaKey: true }) },
    { name: "zoom in with Ctrl+= on Windows", platform: "windows", event: keyEvent("=", { code: "Equal", ctrlKey: true }) },
    { name: "reset zoom with Command+0 on macOS", platform: "macos", event: keyEvent("0", { metaKey: true }) },
    { name: "close window with Ctrl+W on Linux", platform: "linux", event: keyEvent("w", { ctrlKey: true }) },
    { name: "browser history with Ctrl+H on Windows", platform: "windows", event: keyEvent("h", { ctrlKey: true }) },
    { name: "the hardware back button", platform: "linux", event: keyEvent("BrowserBack") },
  ];

  for (const { name, platform, event } of blocked) {
    test(`blocks ${name}`, () => {
      assert.equal(isBrowserShortcut(event, platform), true);
    });
  }

  const allowed: { name: string; platform: ShortcutPlatform; event: FakeKeyEvent }[] = [
    { name: "copy with Command+C on macOS", platform: "macos", event: keyEvent("c", { metaKey: true }) },
    { name: "paste with Ctrl+V on Windows", platform: "windows", event: keyEvent("v", { ctrlKey: true }) },
    { name: "select all with Ctrl+A on Linux", platform: "linux", event: keyEvent("a", { ctrlKey: true }) },
    { name: "undo with Command+Z on macOS", platform: "macos", event: keyEvent("z", { metaKey: true }) },
    { name: "Control+F text navigation on macOS", platform: "macos", event: keyEvent("f", { ctrlKey: true }) },
    { name: "Control+N text navigation on macOS", platform: "macos", event: keyEvent("n", { ctrlKey: true }) },
    { name: "close window with Command+W on macOS, which the app menu handles", platform: "macos", event: keyEvent("w", { metaKey: true }) },
    { name: "hide with Command+H on macOS, which the app menu handles", platform: "macos", event: keyEvent("h", { metaKey: true }) },
    { name: "full screen with Command+Control+F on macOS, which the app menu handles", platform: "macos", event: keyEvent("f", { metaKey: true, ctrlKey: true }) },
    { name: "Ctrl+[ on Windows, which is not a browser shortcut there", platform: "windows", event: keyEvent("[", { code: "BracketLeft", ctrlKey: true }) },
    { name: "typing a letter without modifiers", platform: "linux", event: keyEvent("r") },
  ];

  for (const { name, platform, event } of allowed) {
    test(`allows ${name}`, () => {
      assert.equal(isBrowserShortcut(event, platform), false);
    });
  }
});

describe("installBrowserGuards", () => {
  let fakeWindow: FakeWindow;
  let restoreDom: () => void;
  let uninstall: () => void;

  beforeEach(() => {
    fakeWindow = new FakeWindow();
    Object.defineProperty(globalThis, "window", { value: fakeWindow, configurable: true, writable: true });
    restoreDom = installFakeDom();
    uninstall = installBrowserGuards("macos");
  });

  afterEach(() => {
    uninstall();
    restoreDom();
    delete (globalThis as Record<string, unknown>).window;
  });

  test("blocks a browser shortcut", () => {
    const event = keyEvent("r", { metaKey: true });

    fakeWindow.dispatch("keydown", event);

    assert.equal(event.preventDefault.mock.callCount(), 1);
  });

  test("leaves other key presses alone", () => {
    const event = keyEvent("c", { metaKey: true });

    fakeWindow.dispatch("keydown", event);

    assert.equal(event.preventDefault.mock.callCount(), 0);
  });

  test("blocks middle and extra mouse buttons, which would open links or navigate", () => {
    for (const type of ["auxclick", "mousedown", "mouseup"]) {
      for (const button of [1, 3, 4]) {
        const event = cancelable({ button });

        fakeWindow.dispatch(type, event);

        assert.equal(event.preventDefault.mock.callCount(), 1, `${type} with button ${button}`);
      }
    }
  });

  test("leaves the primary and secondary mouse buttons alone", () => {
    for (const type of ["mousedown", "mouseup"]) {
      for (const button of [0, 2]) {
        const event = cancelable({ button });

        fakeWindow.dispatch(type, event);

        assert.equal(event.preventDefault.mock.callCount(), 0, `${type} with button ${button}`);
      }
    }
  });

  test("prevents dragging images and links out of the window", () => {
    for (const target of [new FakeImageElement(), new FakeAnchorElement()]) {
      const event = cancelable({ target });

      fakeWindow.dispatch("dragstart", event);

      assert.equal(event.preventDefault.mock.callCount(), 1, target.constructor.name);
    }
  });

  test("allows dragging an image inside an element the app made draggable", () => {
    const event = cancelable({ target: new FakeImageElement("[draggable='true']") });

    fakeWindow.dispatch("dragstart", event);

    assert.equal(event.preventDefault.mock.callCount(), 0);
  });

  test("allows dragging other content such as selected text", () => {
    const event = cancelable({ target: new FakeElement() });

    fakeWindow.dispatch("dragstart", event);

    assert.equal(event.preventDefault.mock.callCount(), 0);
  });

  test("removes every listener when uninstalled", () => {
    uninstall();

    assert.deepEqual(fakeWindow.registrations, []);
  });
});
