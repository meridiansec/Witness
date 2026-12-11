import assert from "node:assert/strict";
import { afterEach, beforeEach, describe, test } from "node:test";

import {
  assertValidShortcutRegistry,
  defaultShortcutModifier,
  detectShortcutPlatform,
  formatShortcut,
  matchesShortcut,
  normalizeEventKey,
  normalizeShortcutModifier,
  resolveShortcut,
  validateShortcutRegistry,
} from "$lib/keyboard-shortcuts";
import type { ShortcutDefinition, ShortcutModifier, ShortcutPlatform } from "$lib/keyboard-shortcuts";

import { FakeElement, installFakeDom, keyEvent } from "../support/dom";
import type { FakeKeyEvent } from "../support/dom";

function shortcut(fields: Pick<ShortcutDefinition, "id" | "key"> & Partial<ShortcutDefinition>): ShortcutDefinition {
  return { action: fields.id, scope: "global", label: fields.id, description: "", availability: "", ...fields };
}

const save = shortcut({ id: "project.save", key: "s", primary: true });

function asKeyboardEvent(event: FakeKeyEvent): KeyboardEvent {
  return event as unknown as KeyboardEvent;
}

describe("validateShortcutRegistry", () => {
  test("finds no problems in the built-in shortcuts", () => {
    assert.deepEqual(validateShortcutRegistry(), []);
  });

  test("reports a duplicate id", () => {
    const errors = validateShortcutRegistry([save, { ...save, key: "o" }]);

    assert.equal(errors.length, 1);
    assert.match(errors[0], /project\.save/);
  });

  test("reports two shortcuts with the same keys in one scope", () => {
    const errors = validateShortcutRegistry([save, shortcut({ id: "project.saveAs", key: "s", primary: true })]);

    assert.equal(errors.length, 1);
    assert.match(errors[0], /project\.save and project\.saveAs/);
  });

  test("compares letter keys without regard to case", () => {
    const errors = validateShortcutRegistry([save, shortcut({ id: "project.saveAs", key: "S", primary: true })]);

    assert.equal(errors.length, 1);
  });

  test("allows the same keys in different scopes", () => {
    const replaySend = shortcut({ id: "replay.send", scope: "Replay", key: "Enter", primary: true });
    const fuzzStart = shortcut({ id: "fuzz.start", scope: "Fuzz", key: "Enter", primary: true });

    assert.deepEqual(validateShortcutRegistry([replaySend, fuzzStart]), []);
  });

  test("allows the same keys in one scope at different priorities", () => {
    const closeMenu = shortcut({ id: "menu.close", key: "Escape", priority: 10 });
    const closeDialog = shortcut({ id: "dialog.close", key: "Escape" });

    assert.deepEqual(validateShortcutRegistry([closeMenu, closeDialog]), []);
  });

  test("reports a shortcut that combines the primary modifier with an explicit one", () => {
    for (const modifier of [{ meta: true }, { ctrl: true }]) {
      assert.equal(validateShortcutRegistry([{ ...save, ...modifier }]).length, 1, JSON.stringify(modifier));
    }
  });

  describe("reports a shortcut without", () => {
    const cases = [
      { name: "an id", definition: { ...save, id: " " } },
      { name: "an action", definition: { ...save, action: "" } },
      { name: "a label", definition: { ...save, label: "" } },
      { name: "a key", definition: { ...save, key: "" } },
    ];

    for (const { name, definition } of cases) {
      test(name, () => {
        assert.notDeepEqual(validateShortcutRegistry([definition]), []);
      });
    }
  });
});

describe("assertValidShortcutRegistry", () => {
  test("throws when the registry has problems", () => {
    assert.throws(() => assertValidShortcutRegistry([save, save]));
  });
});

describe("detectShortcutPlatform", () => {
  let original: PropertyDescriptor | undefined;

  beforeEach(() => {
    original = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  });

  afterEach(() => {
    if (original) Object.defineProperty(globalThis, "navigator", original);
  });

  const cases: { name: string; navigator: { platform: string; userAgent: string }; expected: ShortcutPlatform }[] = [
    { name: "a Mac platform", navigator: { platform: "MacIntel", userAgent: "" }, expected: "macos" },
    { name: "a Windows platform", navigator: { platform: "Win32", userAgent: "" }, expected: "windows" },
    { name: "a Linux platform", navigator: { platform: "Linux x86_64", userAgent: "" }, expected: "linux" },
    {
      name: "a Mac user agent when the platform is empty",
      navigator: { platform: "", userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_5) AppleWebKit/605.1.15" },
      expected: "macos",
    },
  ];

  for (const { name, navigator, expected } of cases) {
    test(`detects ${expected} from ${name}`, () => {
      Object.defineProperty(globalThis, "navigator", { value: navigator, configurable: true });

      assert.equal(detectShortcutPlatform(), expected);
    });
  }
});

describe("defaultShortcutModifier", () => {
  test("uses Command on macOS and Control elsewhere", () => {
    assert.equal(defaultShortcutModifier("macos"), "command");
    assert.equal(defaultShortcutModifier("windows"), "control");
    assert.equal(defaultShortcutModifier("linux"), "control");
  });
});

describe("normalizeShortcutModifier", () => {
  test("keeps a Control preference on macOS", () => {
    assert.equal(normalizeShortcutModifier("control", "macos"), "control");
  });

  test("uses Command on macOS for any other stored value", () => {
    for (const value of ["command", "alt", undefined]) {
      assert.equal(normalizeShortcutModifier(value, "macos"), "command", String(value));
    }
  });

  test("always uses Control on Windows and Linux", () => {
    assert.equal(normalizeShortcutModifier("command", "windows"), "control");
    assert.equal(normalizeShortcutModifier("command", "linux"), "control");
  });
});

describe("normalizeEventKey", () => {
  const cases = [
    { name: "shifted punctuation as its unshifted key", event: { key: "?", code: "Slash" }, expected: "/" },
    { name: "a shifted letter in lower case", event: { key: "K", code: "KeyK" }, expected: "k" },
    { name: "the legacy Esc name as Escape", event: { key: "Esc", code: "Escape" }, expected: "Escape" },
    { name: "the legacy Spacebar name as a space", event: { key: "Spacebar", code: "Space" }, expected: " " },
    { name: "a named key unchanged", event: { key: "ArrowDown", code: "ArrowDown" }, expected: "ArrowDown" },
  ];

  for (const { name, event, expected } of cases) {
    test(`returns ${name}`, () => {
      assert.equal(normalizeEventKey(event), expected);
    });
  }
});

describe("formatShortcut", () => {
  const send = shortcut({ id: "replay.send", key: "Enter", primary: true, alt: true, shift: true });
  const cases: { name: string; definition: ShortcutDefinition; platform: ShortcutPlatform; modifier?: ShortcutModifier; expected: string }[] = [
    { name: "the primary modifier as Command on macOS", definition: save, platform: "macos", expected: "⌘S" },
    { name: "the primary modifier as Control on macOS when preferred", definition: save, platform: "macos", modifier: "control", expected: "⌃S" },
    { name: "the primary modifier as Ctrl on Windows", definition: save, platform: "windows", expected: "Ctrl+S" },
    { name: "modifiers in platform order with symbols on macOS", definition: send, platform: "macos", expected: "⌘⌥⇧↵" },
    { name: "modifiers in platform order with names on Linux", definition: send, platform: "linux", expected: "Ctrl+Alt+Shift+Enter" },
    { name: "an explicit Control shortcut as Control on macOS", definition: shortcut({ id: "tabs.next", key: "Tab", ctrl: true }), platform: "macos", expected: "⌃⇥" },
    { name: "a key without modifiers", definition: shortcut({ id: "transient.close", key: "Escape" }), platform: "windows", expected: "Esc" },
  ];

  for (const { name, definition, platform, modifier, expected } of cases) {
    test(`shows ${name}`, () => {
      assert.equal(formatShortcut(definition, platform, modifier), expected);
    });
  }
});

describe("matchesShortcut", () => {
  test("matches the primary modifier with Command on macOS", () => {
    assert.equal(matchesShortcut(keyEvent("s", { metaKey: true }), save, "macos", "command"), true);
    assert.equal(matchesShortcut(keyEvent("s", { ctrlKey: true }), save, "macos", "command"), false);
  });

  test("matches the primary modifier with Control on macOS when Control is preferred", () => {
    assert.equal(matchesShortcut(keyEvent("s", { ctrlKey: true }), save, "macos", "control"), true);
    assert.equal(matchesShortcut(keyEvent("s", { metaKey: true }), save, "macos", "control"), false);
  });

  test("matches the primary modifier with Control on Windows and Linux", () => {
    for (const platform of ["windows", "linux"] as const) {
      assert.equal(matchesShortcut(keyEvent("s", { ctrlKey: true }), save, platform), true, platform);
      assert.equal(matchesShortcut(keyEvent("s", { metaKey: true }), save, platform), false, platform);
    }
  });

  test("matches an explicit Control shortcut whatever the modifier preference", () => {
    const nextTab = shortcut({ id: "tabs.next", key: "Tab", ctrl: true });

    assert.equal(matchesShortcut(keyEvent("Tab", { ctrlKey: true }), nextTab, "macos", "command"), true);
  });

  test("rejects a key press with an extra modifier", () => {
    assert.equal(matchesShortcut(keyEvent("s", { metaKey: true, shiftKey: true }), save, "macos"), false);
  });

  test("matches shifted punctuation by its physical key", () => {
    const help = shortcut({ id: "shortcuts.toggle", key: "/", shift: true });

    assert.equal(matchesShortcut(keyEvent("?", { code: "Slash", shiftKey: true }), help, "linux"), true);
  });

  test("ignores auto-repeat unless the shortcut is repeatable", () => {
    const nextRow = shortcut({ id: "rows.next", key: "ArrowDown" });
    const held = keyEvent("ArrowDown", { repeat: true });

    assert.equal(matchesShortcut(held, nextRow, "linux"), false);
    assert.equal(matchesShortcut(held, { ...nextRow, repeatable: true }, "linux"), true);
  });

  test("ignores key presses while an input method is composing", () => {
    assert.equal(matchesShortcut(keyEvent("s", { metaKey: true, isComposing: true }), save, "macos"), false);
  });
});

describe("resolveShortcut", () => {
  let restoreDom: () => void;

  beforeEach(() => {
    restoreDom = installFakeDom();
  });

  afterEach(() => {
    restoreDom();
  });

  const replaySave = shortcut({ id: "replay.saveToOrganizer", scope: "Replay", key: "s", primary: true });
  const nextRow = shortcut({ id: "history.nextRow", scope: "History", key: "j" });
  const closeTransient = shortcut({ id: "transient.close", key: "Escape", allowInEditable: true });
  const definitions = [save, replaySave, nextRow, closeTransient];
  const editor = new FakeElement("textarea");

  function resolve(event: FakeKeyEvent, scopes: ShortcutDefinition["scope"][]) {
    return resolveShortcut(asKeyboardEvent(event), scopes, "macos", "command", definitions)?.id ?? null;
  }

  test("prefers the shortcut of the earliest active scope", () => {
    assert.equal(resolve(keyEvent("s", { metaKey: true }), ["Replay", "global"]), "replay.saveToOrganizer");
  });

  test("falls back to later scopes when the earlier ones have no match", () => {
    assert.equal(resolve(keyEvent("s", { metaKey: true }), ["History", "global"]), "project.save");
  });

  test("ignores shortcuts of scopes that are not active", () => {
    assert.equal(resolve(keyEvent("j"), ["Replay", "global"]), null);
  });

  test("prefers the higher priority shortcut within a scope", () => {
    const closeMenu = shortcut({ id: "menu.close", key: "Escape", priority: 10 });

    const resolved = resolveShortcut(asKeyboardEvent(keyEvent("Escape")), ["global"], "macos", "command", [closeTransient, closeMenu]);

    assert.equal(resolved?.id, "menu.close");
  });

  test("skips plain-key shortcuts while typing in an editable field", () => {
    assert.equal(resolve(keyEvent("j", { target: editor }), ["History"]), null);
  });

  test("runs plain-key shortcuts that are allowed in editable fields", () => {
    assert.equal(resolve(keyEvent("Escape", { target: editor }), ["global"]), "transient.close");
  });

  test("runs primary-modifier shortcuts while typing in an editable field", () => {
    assert.equal(resolve(keyEvent("s", { metaKey: true, target: editor }), ["global"]), "project.save");
  });
});
