import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { buildForgeChat } from "$lib/demo/chat";
import { buildFuzz } from "$lib/demo/fuzz";
import { buildIdentityBundle, findImportedAccounts } from "$lib/demo/identities";
import { ORGANIZER_STAGES } from "$lib/demo/organizer";
import { buildReplay } from "$lib/demo/replay";
import { STAGING_API_HOST } from "$lib/demo/story";
import { historyEntry } from "$lib/demo/traffic";
import { STAGING_SET_NAME, buildWorkspace } from "$lib/demo/workspace";
import { restoreEnvironmentState } from "$lib/environment-sets";
import { restoreForgeWorkspace } from "$lib/forge-chat-store";
import { inspectJwt } from "$lib/jwt";
import { buildSiteMap, flattenSiteMap } from "$lib/siteMap";
import type { WorkspaceSnapshot } from "$lib/types";

import { demoStory, demoTraffic } from "../../support/demo";

const story = demoStory();
const traffic = demoTraffic(story);
const accounts = findImportedAccounts(buildIdentityBundle(story), story);
const replay = buildReplay(story, accounts);
const fuzz = await buildFuzz(story);
const chat = buildForgeChat(story, traffic);

describe("buildWorkspace", () => {
  const workspace = buildWorkspace({ story, traffic, replay, fuzz, accounts, forgeChatId: chat.id });
  const finding = traffic.exchange("orderBob");
  const siteMap = buildSiteMap(traffic.exchanges.map(historyEntry));

  test("is a version 1 workspace that opens on Proxy", () => {
    assert.equal(workspace.version, 1);
    assert.equal(workspace.activeTab, "Proxy");
  });

  test("is unchanged by the JSON round trip it is saved through", () => {
    const reloaded: WorkspaceSnapshot = JSON.parse(JSON.stringify(workspace));

    assert.deepEqual(reloaded, workspace);
  });

  test("preselects the finding in History with the inspectors visible", () => {
    assert.equal(workspace.historyDetailId, finding.id);
    assert.equal(workspace.historyInspectorsVisible, true);
  });

  test("shows History unfiltered", () => {
    assert.deepEqual(workspace.historyFilter, { sortBy: "timestamp", sortDescending: true, inScopeOnly: false });
  });

  test("collapses only Site Map rows that History contains", () => {
    const branchKeys = new Set(flattenSiteMap(siteMap, new Set()).filter((row) => row.kind === "branch").map((row) => row.key));

    assert.ok(workspace.siteMap.collapsed.length > 0);
    for (const key of workspace.siteMap.collapsed) assert.ok(branchKeys.has(key), key);
  });

  test("folds the cart, me and orders API folders and leaves products open", () => {
    const rows = flattenSiteMap(siteMap, new Set(workspace.siteMap.collapsed));
    const labels = rows.filter((row) => row.kind === "branch").map((row) => row.label);

    for (const folder of ["v1/cart/", "v1/me/", "v1/orders/"]) {
      assert.ok(labels.includes(folder), folder);
      const path = "/" + folder.slice(0, -1);
      assert.ok(!rows.some((row) => row.kind === "endpoint" && row.entry.path.startsWith(path)), folder);
    }
    assert.ok(labels.includes("v1/products/3107/"));
  });

  test("selects a Site Map row that is visible with those rows collapsed", () => {
    const rows = flattenSiteMap(siteMap, new Set(workspace.siteMap.collapsed));
    const selected = rows.find((row) => row.key === workspace.siteMap.selectedRowKey);

    assert.ok(selected);
    assert.equal(selected.kind === "branch" ? selected.node.path : null, "/v1/orders");
    assert.equal(workspace.siteMap.selectedEntryId, null);
  });

  test("defines the four Organizer stages in workflow order", () => {
    assert.deepEqual(workspace.organizer.stages.map((stage) => stage.name), ["To test", "In progress", "Confirmed", "Reported"]);
    assert.deepEqual(workspace.organizer.stages, ORGANIZER_STAGES);
  });

  test("selects no Organizer folder or item, because import assigns their ids", () => {
    assert.equal(workspace.organizer.selectedFolderId, "all");
    assert.equal(workspace.organizer.selectedItemId, null);
  });

  test("selects Alice in the imported accounts group in ID+", () => {
    assert.equal(workspace.identity.selectedGroupId, accounts.group.id);
    assert.equal(workspace.identity.selectedIdentityId, accounts.alice.id);
  });

  test("loads Decoder with Alice's token and a JWT decode step", () => {
    assert.equal(workspace.decoderInput, story.accounts.alice.token);
    assert.equal(workspace.decoder.input, workspace.decoderInput);
    assert.deepEqual(workspace.decoder.recipe.map((step) => step.operation), ["jwtDecode"]);
    assert.ok(inspectJwt(workspace.decoderInput));
  });

  test("reserves a Decoder step id above the recipe's", () => {
    assert.ok(workspace.decoder.nextStepId > Math.max(...workspace.decoder.recipe.map((step) => step.id)));
  });

  test("compares the two order bodies by line, with Alice's on the left", () => {
    const left = JSON.parse(workspace.comparer.left);
    const right = JSON.parse(workspace.comparer.right);

    assert.equal(workspace.comparer.granularity, "line");
    assert.equal(left.customer.id, story.accounts.alice.id);
    assert.equal(right.customer.id, story.accounts.bob.id);
    assert.ok(workspace.comparer.left.split("\n").length > 10);
  });

  test("keeps one Replay environment set, Staging, and leaves it inactive", () => {
    assert.deepEqual(workspace.environmentSets.map((set) => set.name), [STAGING_SET_NAME]);
    assert.equal(workspace.activeEnvironmentSetId, null);
  });

  test("points the Staging set at the staging API with a host, a header and a placeholder", () => {
    const [staging] = workspace.environmentSets;

    assert.deepEqual(staging.variables.map((variable) => variable.kind), ["host", "header", "placeholder"]);
    assert.equal(staging.variables[0].value, STAGING_API_HOST);
  });

  test("restores its environment sets unchanged", () => {
    const restored = restoreEnvironmentState({
      sets: workspace.environmentSets,
      activeSetId: workspace.activeEnvironmentSetId,
      unassigned: workspace.unassignedEnvironmentVariables,
    });

    assert.deepEqual(restored, { sets: workspace.environmentSets, activeSetId: null, unassigned: [] });
  });

  test("activates a Replay tab that exists and reserves the next id above all tabs", () => {
    const ids = workspace.replayTabs.map((tab) => tab.id);

    assert.ok(ids.includes(workspace.activeReplayId));
    assert.ok(workspace.nextReplayId > Math.max(...ids));
  });

  test("groups Replay tabs only under tab groups it defines", () => {
    const groupIds = new Set(workspace.tabGroups.map((group) => group.id));

    for (const tab of workspace.replayTabs) assert.ok(tab.groupId && groupIds.has(tab.groupId), tab.title);
  });

  test("uses six-digit hex colours for tab groups", () => {
    for (const group of workspace.tabGroups) assert.match(group.color, /^#[0-9a-f]{6}$/i, group.name);
  });

  test("does not send new Replay tabs through identities by default", () => {
    assert.equal(workspace.replayIdentityConfig, null);
  });

  test("activates a Fuzz tab that exists", () => {
    assert.ok(fuzz.workspace.tabs.some((tab) => tab.id === workspace.fuzz.activeTabId));
  });

  test("makes the demo conversation the active Forge chat without legacy inline chats", () => {
    const restored = restoreForgeWorkspace(workspace.forge);

    assert.equal(restored.workspace.activeChatId, chat.id);
    assert.deepEqual(restored.legacyChats, []);
  });
});
