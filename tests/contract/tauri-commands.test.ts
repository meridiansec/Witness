// The Tauri bridge has no shared schema, so this check compares the commands the
// Rust app registers with the commands the frontend client invokes.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, test } from "node:test";

function read(path: string): string {
  return readFileSync(new URL(`../../${path}`, import.meta.url), "utf8");
}

function registeredCommands(): Set<string> {
  const handler = /generate_handler!\s*\[([\s\S]*?)\]/.exec(read("src-tauri/src/lib.rs"));
  assert.ok(handler, "src-tauri/src/lib.rs has no generate_handler! block");
  const names = handler[1]
    .split(",")
    .map((entry) => entry.trim().split("::").at(-1) ?? "")
    .filter((name) => /^\w+$/.test(name));
  return new Set(names);
}

function invokedCommands(): Set<string> {
  const names = [...read("src/lib/api.ts").matchAll(/\binvoke(?:<[^>]*>)?\(\s*"(\w+)"/g)].map((match) => match[1]);
  return new Set(names);
}

describe("Tauri commands", () => {
  const registered = registeredCommands();
  const invoked = invokedCommands();

  test("every registered command has a frontend client method", () => {
    const missing = [...registered].filter((name) => !invoked.has(name));

    assert.deepEqual(missing, []);
  });

  test("every command the frontend invokes is registered", () => {
    const unknown = [...invoked].filter((name) => !registered.has(name));

    assert.deepEqual(unknown, []);
  });
});
