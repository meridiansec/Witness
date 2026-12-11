import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  createEnvironmentSet,
  createEnvironmentVariable,
  migrateLegacyEnvironment,
  parsePostmanEnvironment,
  restoreEnvironmentSets,
  restoreEnvironmentState,
  restoreEnvironmentVariables,
} from "$lib/environment-sets";
import type { EnvironmentSet, EnvironmentVariable } from "$lib/types";

const apiHost: EnvironmentVariable = { id: "api-host", kind: "placeholder", key: "apiHost", value: "api.example.com", enabled: true };
const apiKey: EnvironmentVariable = { id: "api-key", kind: "header", key: "X-Api-Key", value: "k-2b7e1516", enabled: false };
const staging: EnvironmentSet = { id: "staging", name: "Staging", variables: [apiHost, apiKey] };

function postmanExport(values: unknown[], name: unknown = "Staging"): string {
  return JSON.stringify({ name, values, _postman_variable_scope: "environment" });
}

describe("createEnvironmentSet", () => {
  test("creates an empty set with the given name", () => {
    const { name, variables } = createEnvironmentSet("Staging");

    assert.deepEqual({ name, variables }, { name: "Staging", variables: [] });
  });

  test("gives each set a new id", () => {
    assert.notEqual(createEnvironmentSet("Staging").id, createEnvironmentSet("Staging").id);
  });
});

describe("createEnvironmentVariable", () => {
  test("creates an enabled placeholder with an empty key and value by default", () => {
    const { id, ...rest } = createEnvironmentVariable();

    assert.ok(id);
    assert.deepEqual(rest, { kind: "placeholder", key: "", value: "", enabled: true });
  });
});

describe("restoreEnvironmentSets", () => {
  test("restores well-formed sets unchanged", () => {
    assert.deepEqual(restoreEnvironmentSets([staging]), [staging]);
  });

  test("returns no sets when the stored value is not a list", () => {
    assert.deepEqual(restoreEnvironmentSets({ staging }), []);
  });

  test("drops sets without an id and later sets that repeat an id", () => {
    const duplicate = { ...staging, name: "Staging copy" };

    const restored = restoreEnvironmentSets([{ name: "No id", variables: [] }, staging, duplicate]);

    assert.deepEqual(restored.map((set) => set.name), ["Staging"]);
  });

  test("drops variables with an unknown kind, no id or a repeated id", () => {
    const variables = [
      apiHost,
      { ...apiHost, kind: "pathSegment", id: "path" },
      { ...apiHost, id: "" },
      { ...apiHost, value: "staging.example.com" },
    ];

    const [restored] = restoreEnvironmentSets([{ ...staging, variables }]);

    assert.deepEqual(restored.variables, [apiHost]);
  });

  test("treats a variable without an enabled flag as enabled", () => {
    const { enabled: _omitted, ...stored } = apiKey;

    const [restored] = restoreEnvironmentSets([{ ...staging, variables: [stored] }]);

    assert.equal(restored.variables[0].enabled, true);
  });

  test("stores numeric and boolean values as text", () => {
    const stored = [
      { id: "port", kind: "placeholder", key: "port", value: 8443 },
      { id: "debug", kind: "queryParam", key: "debug", value: true },
    ];

    const [restored] = restoreEnvironmentSets([{ ...staging, variables: stored }]);

    assert.deepEqual(restored.variables.map((variable) => variable.value), ["8443", "true"]);
  });

  test("names a set without a name Untitled set", () => {
    const [restored] = restoreEnvironmentSets([{ id: "staging", name: "  ", variables: [] }]);

    assert.equal(restored.name, "Untitled set");
  });
});

describe("restoreEnvironmentVariables", () => {
  test("applies the same rules as a set's variables", () => {
    const restored = restoreEnvironmentVariables([apiHost, { ...apiHost, kind: "pathSegment", id: "path" }]);

    assert.deepEqual(restored, [apiHost]);
  });
});

describe("restoreEnvironmentState", () => {
  test("keeps the active set when it was restored", () => {
    const state = restoreEnvironmentState({ sets: [staging], activeSetId: "staging", unassigned: [apiKey] });

    assert.deepEqual(state, { sets: [staging], activeSetId: "staging", unassigned: [apiKey] });
  });

  test("clears an active set id that does not match a restored set", () => {
    const state = restoreEnvironmentState({ sets: [staging], activeSetId: "production", unassigned: [] });

    assert.equal(state.activeSetId, null);
  });

  test("returns an empty state when nothing valid is stored", () => {
    assert.deepEqual(restoreEnvironmentState("staging"), { sets: [], activeSetId: null, unassigned: [] });
  });
});

describe("migrateLegacyEnvironment", () => {
  test("enables only the variables listed as active", () => {
    const migrated = migrateLegacyEnvironment([apiHost, apiKey], ["api-key"]);

    assert.deepEqual(
      migrated?.variables.map(({ id, enabled }) => ({ id, enabled })),
      [{ id: "api-host", enabled: false }, { id: "api-key", enabled: true }],
    );
  });

  test("returns null when there are no valid legacy variables", () => {
    assert.equal(migrateLegacyEnvironment([{ key: "apiHost", value: "api.example.com" }], []), null);
  });
});

describe("parsePostmanEnvironment", () => {
  test("imports each entry as an enabled placeholder", () => {
    const source = postmanExport([{ key: "baseUrl", value: "https://api.example.com", type: "default", enabled: true }]);

    const imported = parsePostmanEnvironment(source);

    assert.equal(imported.name, "Staging");
    assert.deepEqual(
      imported.variables.map(({ kind, key, value, enabled }) => ({ kind, key, value, enabled })),
      [{ kind: "placeholder", key: "baseUrl", value: "https://api.example.com", enabled: true }],
    );
  });

  test("skips disabled entries and reports how many were left out", () => {
    const source = postmanExport([
      { key: "baseUrl", value: "https://api.example.com", enabled: true },
      { key: "legacyUrl", value: "https://old.example.com", enabled: false },
    ]);

    const imported = parsePostmanEnvironment(source);

    assert.deepEqual(imported.variables.map((variable) => variable.key), ["baseUrl"]);
    assert.deepEqual(imported.warnings, ["1 disabled entry was not imported."]);
  });

  test("skips keys that cannot be placeholder names", () => {
    const source = postmanExport([{ key: "api key", value: "k-2b7e1516" }]);

    const imported = parsePostmanEnvironment(source);

    assert.deepEqual(imported.variables, []);
    assert.deepEqual(imported.warnings, ["“api key” cannot be used as a placeholder name and was skipped."]);
  });

  test("keeps the first of two keys that differ only by case", () => {
    const source = postmanExport([
      { key: "apiHost", value: "api.example.com" },
      { key: "APIHOST", value: "staging.example.com" },
    ]);

    const imported = parsePostmanEnvironment(source);

    assert.deepEqual(imported.variables.map((variable) => variable.value), ["api.example.com"]);
  });

  test("uses the fallback name when the export has none", () => {
    const imported = parsePostmanEnvironment(postmanExport([], ""), "staging.postman_environment");

    assert.equal(imported.name, "staging.postman_environment");
  });

  test("rejects text that is not JSON", () => {
    assert.throws(() => parsePostmanEnvironment("name=Staging"), { message: "The file is not valid JSON." });
  });

  test("rejects JSON that has no values list", () => {
    const collection = JSON.stringify({ info: { name: "Staging" }, item: [] });

    assert.throws(() => parsePostmanEnvironment(collection), /Expected a top-level "values" array/);
  });
});
