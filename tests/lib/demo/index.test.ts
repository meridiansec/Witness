import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { installDemoProject, type DemoAnchors } from "$lib/demo/index";
import { ARTIFACT_FOLDER, FINDINGS_ARTIFACT } from "$lib/demo/artifacts";
import { buildIdentityBundle } from "$lib/demo/identities";
import { FINDING_FOLDER, FINDING_TITLE } from "$lib/demo/organizer";
import { BOB_ORDER_ID } from "$lib/demo/story";
import type { IntruderTabSnapshot, WorkspaceSnapshot } from "$lib/types";

import { OPENED_AT, demoStory, fakeDemoApi, type FakeDemoApi } from "../../support/demo";

const fake: FakeDemoApi = fakeDemoApi();
const anchors: DemoAnchors = await installDemoProject(fake.api, OPENED_AT);
const [[seed]] = fake.argsOf("createDemoProject");
const [[serialized]] = fake.argsOf("saveWorkspace");
const workspace: WorkspaceSnapshot = JSON.parse(serialized);

function setupTabs(): IntruderTabSnapshot[] {
  return workspace.fuzz.tabs.filter((tab): tab is IntruderTabSnapshot => tab.kind === "setup");
}

describe("installDemoProject", () => {
  test("creates the demo project before any other call", () => {
    assert.equal(fake.callNames[0], "createDemoProject");
    assert.equal(fake.argsOf("createDemoProject").length, 1);
  });

  test("saves the workspace last, and once", () => {
    assert.equal(fake.callNames.at(-1), "saveWorkspace");
    assert.equal(fake.argsOf("saveWorkspace").length, 1);
  });

  test("saves a version 1 workspace", () => {
    assert.equal(workspace.version, 1);
  });

  test("dates the workspace and the capture from the given moment", () => {
    assert.equal(workspace.savedAt, OPENED_AT.toISOString());
    assert.ok(seed.exchanges.every((exchange) => exchange.timestamp < OPENED_AT.toISOString()));
  });

  test("reads identities back only after importing them", () => {
    assert.ok(fake.callNames.indexOf("importIdentities") < fake.callNames.indexOf("getIdentityGroups"));
  });

  test("refers to identities by the ids the database assigned", () => {
    const [group] = buildIdentityBundle(demoStory()).groups;
    const orderTab = workspace.replayTabs.find((tab) => tab.id === anchors.replayOrderTabId);

    assert.equal(anchors.identityGroupId, fake.storedId(group.id));
    assert.equal(orderTab?.identityConfig?.groupId, anchors.identityGroupId);
    assert.deepEqual(orderTab?.identityConfig?.identityIds, [anchors.aliceIdentityId, anchors.bobIdentityId]);
    assert.equal(workspace.identity.selectedGroupId, anchors.identityGroupId);
  });

  test("stores identity responses under the assigned identity ids", () => {
    const [[contents]] = fake.argsOf("replayTabContentImport");
    const orderTab = workspace.replayTabs.find((tab) => tab.id === anchors.replayOrderTabId);
    const content = contents.find((entry) => entry.tabKey === orderTab?.historyKey)?.content;

    assert.deepEqual(content?.identityResponses.map((response) => response.identityId), [anchors.aliceIdentityId, anchors.bobIdentityId]);
  });

  test("stores content for every Replay tab the workspace lists", () => {
    const [[contents]] = fake.argsOf("replayTabContentImport");
    const stored = new Set(contents.map((entry) => entry.tabKey));

    for (const tab of workspace.replayTabs) assert.ok(tab.historyKey && stored.has(tab.historyKey), tab.title);
  });

  test("stores as many sends for each Replay tab as the workspace counts", () => {
    const histories = new Map(fake.argsOf("replayHistoryImport").map(([key, entries]) => [key, entries.length]));

    for (const tab of workspace.replayTabs) assert.equal(histories.get(tab.historyKey ?? ""), tab.historyCount, tab.title);
  });

  test("stores no Replay rows for tabs the workspace does not list, which the app would prune", () => {
    const listed = new Set(workspace.replayTabs.map((tab) => tab.historyKey));
    const [[contents]] = fake.argsOf("replayTabContentImport");

    for (const { tabKey } of contents) assert.ok(listed.has(tabKey), tabKey);
  });

  test("creates the Fuzz scan, appends its results, then completes it", () => {
    const names = fake.callNames.filter((name) => name.includes("Fuzz"));

    assert.deepEqual(names, ["createFuzzScan", "appendFuzzResults", "completeFuzzScan"]);
  });

  test("stores Fuzz results under the scan the setup tab lists", () => {
    const [[scanId, results]] = fake.argsOf("appendFuzzResults");
    const [setup] = setupTabs();

    assert.equal(scanId, anchors.fuzzScanId);
    assert.deepEqual(setup.scans.map((scan) => scan.session.id), [scanId]);
    assert.equal(setup.scans[0].resultCount, results.length);
  });

  test("registers the Fuzz scan under its setup tab and name", () => {
    const [[scanId, sourceTabId, name]] = fake.argsOf("createFuzzScan");

    assert.equal(scanId, anchors.fuzzScanId);
    assert.equal(sourceTabId, anchors.fuzzSetupTabId);
    assert.equal(name, setupTabs()[0].scans[0].name);
  });

  test("saves the flow before the run that belongs to it", () => {
    const names = fake.callNames;
    const [[flowId, , , doc]] = fake.argsOf("flowsSave");
    const [[runId, runFlowId, , , status]] = fake.argsOf("flowsSaveRun");

    assert.ok(names.indexOf("flowsSave") < names.indexOf("flowsSaveRun"));
    assert.equal(flowId, anchors.flowId);
    assert.equal(doc.id, anchors.flowId);
    assert.equal(runFlowId, anchors.flowId);
    assert.equal(runId, anchors.flowRunId);
    assert.equal(status, "passed");
  });

  test("creates both artifacts as the user inside the Reports folder", () => {
    const [[folderName, parentId, folderActor]] = fake.argsOf("createArtifactFolder");
    const created = fake.argsOf("createArtifact");

    assert.equal(folderName, ARTIFACT_FOLDER);
    assert.equal(parentId, null);
    assert.deepEqual(folderActor, { kind: "user" });
    assert.equal(created.length, 2);
    for (const [name, folderId, , , actor] of created) {
      assert.equal(folderId, anchors.artifactFolderId, name);
      assert.deepEqual(actor, { kind: "user" }, name);
    }
  });

  test("returns the id the library gave the findings summary", () => {
    const position = fake.argsOf("createArtifact").findIndex(([name]) => name === FINDINGS_ARTIFACT);

    assert.equal(anchors.findingsArtifactId, `stored-artifact-${position + 1}`);
  });

  test("saves the Forge chat the workspace makes active", () => {
    const [[chat]] = fake.argsOf("saveForgeChat");

    assert.equal(chat.id, anchors.forgeChatId);
    assert.equal(workspace.forge.activeChatId, anchors.forgeChatId);
  });

  test("saves extra Forge chats so the sidebar is populated", () => {
    assert.ok(fake.argsOf("saveForgeChat").length > 1);
  });

  test("returns paused proxy messages taken from History", () => {
    const ids = new Set(seed.exchanges.map((exchange) => exchange.url));

    assert.ok(anchors.interceptQueue.length >= 4);
    for (const entry of anchors.interceptQueue) {
      assert.ok(ids.has(entry.url), entry.url);
      assert.ok(entry.raw.length > 0);
    }
  });

  test("returns History anchors that are in the seed", () => {
    const ids = new Set(seed.exchanges.map((exchange) => exchange.id));

    for (const id of [anchors.findingHistoryId, anchors.baselineHistoryId, anchors.loginHistoryId, anchors.bundleHistoryId]) {
      assert.ok(ids.has(id), id);
    }
  });

  test("anchors the finding on the request for Bob's order", () => {
    const finding = seed.exchanges.find((exchange) => exchange.id === anchors.findingHistoryId);

    assert.equal(finding?.url, `https://api.harbormarket.example/v1/orders/${BOB_ORDER_ID}`);
    assert.equal(workspace.historyDetailId, anchors.findingHistoryId);
  });

  test("returns slice names that are in the seed", () => {
    const names = seed.slices.map((slice) => slice.name);

    assert.deepEqual(Object.values(anchors.sliceNames).sort(), [...names].sort());
  });

  test("returns Replay and Fuzz tab anchors that are in the workspace", () => {
    assert.equal(workspace.activeReplayId, anchors.replayOrderTabId);
    assert.ok(workspace.fuzz.tabs.some((tab) => tab.kind === "setup" && tab.id === anchors.fuzzSetupTabId));
    assert.ok(workspace.fuzz.tabs.some((tab) => tab.kind === "result" && tab.id === anchors.fuzzResultTabId && tab.scanId === anchors.fuzzScanId));
  });

  test("names the Organizer folder and title of the imported finding", () => {
    const [[bundle]] = fake.argsOf("importOrganizer");
    const item = bundle.items.find((candidate) => candidate.title === anchors.organizerFindingTitle);
    const folder = bundle.folders.find((candidate) => candidate.id === item?.folderId);

    assert.equal(anchors.organizerFindingTitle, FINDING_TITLE);
    assert.equal(anchors.organizerFindingFolder, FINDING_FOLDER);
    assert.equal(folder?.name, anchors.organizerFindingFolder);
  });

  test("imports about eight Organizer items", () => {
    const [[bundle]] = fake.argsOf("importOrganizer");

    assert.ok(bundle.items.length >= 8 && bundle.items.length <= 10, `${bundle.items.length} items`);
  });

  test("stops before saving a workspace when identities cannot be read back", async () => {
    const broken = fakeDemoApi();
    broken.api.getIdentityGroups = async () => ({ version: 1, groups: [], identities: [] });

    await assert.rejects(installDemoProject(broken.api, OPENED_AT), /identity group/);
    assert.equal(broken.argsOf("saveWorkspace").length, 0);
  });
});
