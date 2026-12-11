import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { forgeReadToolNames, forgeTools } from "$lib/forge-tools";
import type { SettingsPatch, SettingsState } from "$lib/types";
import {
  claudeCodeCommand,
  createSerialRunner,
  mcpArtifactWriteTools,
  mcpJsonConfig,
  mcpToolCatalog,
  settingsForTools,
  settingsPatchForTools,
} from "$lib/witness-mcp";

const endpoint = "http://127.0.0.1:47700/mcp";
const token = "wtn_0f8e2c4b9a7d";

function catalogEntry(name: string) {
  const entry = mcpToolCatalog().find((tool) => tool.name === name);
  assert.ok(entry, `${name} is in the catalog`);
  return entry;
}

describe("mcpToolCatalog", () => {
  test("publishes every Forge tool with its argument schema", () => {
    const catalog = mcpToolCatalog();

    assert.deepEqual(
      catalog.map((tool) => [tool.name, tool.inputSchema]),
      forgeTools.map((tool) => [tool.function.name, tool.function.parameters]),
    );
  });

  test("marks read tools as read-only and never destructive", () => {
    const entry = catalogEntry("history_search");

    assert.deepEqual({ readOnly: entry.readOnly, destructive: entry.destructive }, { readOnly: true, destructive: false });
  });

  describe("marks actions that discard data as destructive", () => {
    for (const name of ["history_clear", "replay_tab_delete", "workspace_reset", "artifact_replace", "tab_group_ungroup", "tab_group_close_tabs", "replay_request_history_restore"]) {
      test(name, () => {
        assert.equal(catalogEntry(name).destructive, true);
      });
    }
  });

  test("does not mark an action that only adds data as destructive", () => {
    assert.equal(catalogEntry("replay_tab_create").destructive, false);
  });

  describe("marks tools that send traffic to targets as open-world", () => {
    for (const name of ["replay_send", "fuzz_start", "fuzz_resume", "flow_run", "intercept_entry_resolve", "fuzz_payload_url_import", "organizer_spec_import"]) {
      test(name, () => {
        assert.equal(catalogEntry(name).openWorld, true);
      });
    }
  });

  test("titles an action with its approval label", () => {
    assert.equal(catalogEntry("history_clear").title, "Clear project History");
  });
});

describe("settingsForTools", () => {
  test("returns null when settings are not loaded", () => {
    assert.equal(settingsForTools(null), null);
  });

  test("leaves out the MCP token and the saved API key fragments", () => {
    const settings: Partial<SettingsState> = {
      theme: "dark",
      mcpToken: token,
      aiApiKeyPrefix: "sk-pr",
      aiApiKeySuffix: "4f2a",
      aiApiKeyConfigured: true,
    };

    const visible = settingsForTools(settings);

    assert.deepEqual(visible, { theme: "dark", aiApiKeyConfigured: true });
  });

  test("reports whether the upstream proxy has credentials without revealing them", () => {
    const settings: Partial<SettingsState> = {
      upstreamProxy: { enabled: true, kind: "http", host: "proxy.example.com", port: 3128, username: "tester", password: "correct-horse" },
    };

    const visible = settingsForTools(settings);

    assert.deepEqual(visible?.upstreamProxy, { enabled: true, kind: "http", host: "proxy.example.com", port: 3128, credentialsConfigured: true });
  });

  test("shows which plugins are enabled without their configuration", () => {
    const settings: Partial<SettingsState> = {
      plugins: { enabled: { jscout: true, flows: false }, config: { jscout: { maxBodyKb: 512 } } },
    };

    const visible = settingsForTools(settings);

    assert.deepEqual(visible?.plugins, { enabled: { jscout: true, flows: false } });
  });
});

describe("settingsPatchForTools", () => {
  test("accepts a patch of settings tools may change", () => {
    const patch: SettingsPatch = { theme: "light", proxyPort: 8081 };

    assert.deepEqual(settingsPatchForTools(patch), patch);
  });

  describe("rejects a patch that would widen what tools can reach", () => {
    const cases: { name: string; patch: SettingsPatch }[] = [
      { name: "the proxy bind address", patch: { proxyBindAddress: "0.0.0.0" } },
      { name: "upstream certificate checks", patch: { ignoreUpstreamCertificateErrors: true } },
      { name: "the AI base URL", patch: { aiBaseUrl: "https://other.example.com/v1" } },
      { name: "MCP read-only mode", patch: { mcpReadOnly: false } },
      { name: "the AI step limit", patch: { aiTurnStepLimit: 1_000 } },
    ];

    for (const { name, patch } of cases) {
      test(name, () => {
        assert.throws(() => settingsPatchForTools({ theme: "light", ...patch }));
      });
    }
  });
});

describe("claudeCodeCommand", () => {
  test("registers the endpoint with the token as a bearer header", () => {
    assert.equal(
      claudeCodeCommand(endpoint, token),
      `claude mcp add --transport http witness ${endpoint} --header "Authorization: Bearer ${token}"`,
    );
  });
});

describe("mcpJsonConfig", () => {
  test("describes an HTTP server with the endpoint and the token as a bearer header", () => {
    const config = JSON.parse(mcpJsonConfig(endpoint, token));

    assert.deepEqual(config, { mcpServers: { witness: { type: "http", url: endpoint, headers: { Authorization: `Bearer ${token}` } } } });
  });
});

describe("createSerialRunner", () => {
  test("starts each task only after the previous one has finished", async () => {
    const run = createSerialRunner();
    const events: string[] = [];
    let releaseFirst = () => {};
    const firstGate = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });

    const first = run(async () => {
      events.push("first started");
      await firstGate;
      events.push("first finished");
    });
    const second = run(async () => {
      events.push("second started");
    });
    await Promise.resolve();
    releaseFirst();
    await Promise.all([first, second]);

    assert.deepEqual(events, ["first started", "first finished", "second started"]);
  });

  test("keeps running later tasks after one fails", async () => {
    const run = createSerialRunner();

    const failed = run(async () => {
      throw new Error("Replay tab 4 was not found");
    });
    const next = run(async () => "sent");

    await assert.rejects(failed, /Replay tab 4 was not found/);
    assert.equal(await next, "sent");
  });
});

describe("mcpArtifactWriteTools", () => {
  describe("holds the tools that change an artifact", () => {
    for (const name of ["artifact_create", "artifact_patch", "artifact_replace", "artifact_delete"]) {
      test(name, () => {
        assert.equal(mcpArtifactWriteTools.has(name), true);
      });
    }
  });

  test("leaves out the artifact read tools", () => {
    assert.deepEqual([...mcpArtifactWriteTools].filter((name) => forgeReadToolNames.has(name)), []);
  });

  test("holds only artifact tools", () => {
    assert.deepEqual([...mcpArtifactWriteTools].filter((name) => !name.startsWith("artifact_")), []);
  });
});
