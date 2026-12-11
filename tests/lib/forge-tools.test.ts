import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { forgeActionPresentation, forgeActionToolNames, forgeReadToolNames, forgeTools } from "$lib/forge-tools";

type JsonSchema = {
  type?: string;
  properties?: Record<string, JsonSchema>;
  required?: string[];
  additionalProperties?: unknown;
  items?: JsonSchema;
};

function objectSchemas(schema: JsonSchema, path: string): { path: string; schema: JsonSchema }[] {
  const found = schema.type === "object" && schema.properties ? [{ path, schema }] : [];
  for (const [name, property] of Object.entries(schema.properties ?? {})) found.push(...objectSchemas(property, `${path}.${name}`));
  if (schema.items) found.push(...objectSchemas(schema.items, `${path}[]`));
  return found;
}

describe("forgeTools", () => {
  test("gives every tool a unique name that model providers accept", () => {
    const names = forgeTools.map((tool) => tool.function.name);

    assert.equal(new Set(names).size, names.length);
    for (const name of names) assert.match(name, /^[a-z][a-z0-9_]{0,63}$/);
  });

  test("describes every tool's arguments as an object schema", () => {
    for (const tool of forgeTools) {
      assert.equal(tool.function.parameters.type, "object", tool.function.name);
      assert.ok(tool.function.description, tool.function.name);
    }
  });

  test("rejects unknown arguments at every level of a schema", () => {
    for (const tool of forgeTools) {
      for (const { path, schema } of objectSchemas(tool.function.parameters, tool.function.name)) {
        assert.equal(schema.additionalProperties, false, path);
      }
    }
  });

  test("only requires arguments that the schema defines", () => {
    for (const tool of forgeTools) {
      for (const { path, schema } of objectSchemas(tool.function.parameters, tool.function.name)) {
        for (const name of schema.required ?? []) assert.ok(name in (schema.properties ?? {}), `${path} requires ${name}`);
      }
    }
  });
});

describe("forgeReadToolNames", () => {
  test("names only tools that exist", () => {
    const names = new Set(forgeTools.map((tool) => tool.function.name));

    assert.deepEqual([...forgeReadToolNames].filter((name) => !names.has(name)), []);
  });
});

describe("forgeActionToolNames", () => {
  test("holds every tool that is not a read tool", () => {
    for (const tool of forgeTools) {
      const name = tool.function.name;
      assert.notEqual(forgeActionToolNames.has(name), forgeReadToolNames.has(name), name);
    }
  });
});

describe("forgeActionPresentation", () => {
  test("titles an action with its label and the tab it targets", () => {
    assert.equal(forgeActionPresentation("replay_send", { tabId: 4 }).title, "Send Replay request #4");
  });

  test("falls back to the tool name for a tool without a label", () => {
    assert.equal(forgeActionPresentation("plugin_custom_action", {}).title, "plugin_custom_action");
  });

  test("ignores a tab id that is not a number", () => {
    assert.equal(forgeActionPresentation("replay_send", { tabId: "4" }).title, "Send Replay request");
  });

  test("shows the arguments as JSON limited to 500 characters", () => {
    const presentation = forgeActionPresentation("artifact_replace", { body: "a".repeat(1_000) });

    assert.equal(presentation.detail.length, 500);
    assert.ok(presentation.detail.startsWith(`{"body":"aaa`));
  });
});
