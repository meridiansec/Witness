// The saved workspace: which tab is open, what each tool shows, and the tabs whose
// content lives in the project database.

import { emptyEnvironmentState } from "$lib/environment-sets";
import type { EnvironmentSet, WorkspaceSnapshot } from "$lib/types";

import type { DemoFuzz } from "./fuzz";
import { demoUuid } from "./ids";
import { bodyTextOf } from "./http";
import type { ImportedAccounts } from "./identities";
import { ORGANIZER_STAGES, ORGANIZER_TAGS } from "./organizer";
import type { DemoReplay } from "./replay";
import { ANALYTICS_HOST, API_HOST, FONTS_HOST, STAGING_API_HOST, STATIC_HOST, type Story } from "./story";
import type { DemoTraffic } from "./traffic";

export const STAGING_SET_NAME = "Staging";

/** Site Map keys its host rows this way; these are the hosts the demo leaves folded. */
export const COLLAPSED_SITE_MAP_HOSTS = [STATIC_HOST, ANALYTICS_HOST, FONTS_HOST];
/** API folders the demo leaves folded, so the tree opens short with only products expanded. */
export const COLLAPSED_SITE_MAP_API_PATHS = ["/v1/cart", "/v1/me", "/v1/orders"];

export function siteMapHostKey(host: string): string {
  return `host:${JSON.stringify(host)}`;
}

/** Site Map keys a folder row this way. */
export function siteMapFolderKey(host: string, path: string): string {
  return `directory:${JSON.stringify([host, path])}`;
}

function prettyJson(text: string): string {
  return JSON.stringify(JSON.parse(text), null, 2);
}

export function stagingEnvironment(): EnvironmentSet {
  return {
    id: demoUuid("environment-set:staging"),
    name: STAGING_SET_NAME,
    variables: [
      { id: demoUuid("environment-variable:host"), kind: "host", key: "Host", value: STAGING_API_HOST, enabled: true },
      { id: demoUuid("environment-variable:header"), kind: "header", key: "X-Test-Engagement", value: "harbor-market-staging", enabled: true },
      { id: demoUuid("environment-variable:placeholder"), kind: "placeholder", key: "order_id", value: "70012", enabled: true },
    ],
  };
}

export type WorkspaceInput = {
  story: Story;
  traffic: DemoTraffic;
  replay: DemoReplay;
  fuzz: DemoFuzz;
  accounts: ImportedAccounts;
  forgeChatId: string;
};

export function buildWorkspace(input: WorkspaceInput): WorkspaceSnapshot {
  const { story, traffic, replay, fuzz, accounts } = input;
  const finding = traffic.exchange("orderBob");
  const decoderInput = story.accounts.alice.token;
  return {
    version: 1,
    savedAt: story.now.toISOString(),
    activeTab: "Proxy",
    use24HourClock: false,
    decoderInput,
    decoder: {
      input: decoderInput,
      recipe: [{ id: 1, operation: "jwtDecode" }],
      // Decoder runs the recipe when it opens and fills these in.
      stageOutputs: [],
      detected: "Plain text",
      padding: true,
      filter: "",
      notice: "",
      nextStepId: 2,
    },
    comparer: {
      left: prettyJson(bodyTextOf(traffic.exchange("orderAlice").response)),
      right: prettyJson(bodyTextOf(finding.response)),
      granularity: "line",
      layout: "side",
    },
    siteMap: {
      search: "",
      inScopeOnly: false,
      collapsed: [
        ...COLLAPSED_SITE_MAP_HOSTS.map(siteMapHostKey),
        ...COLLAPSED_SITE_MAP_API_PATHS.map((path) => siteMapFolderKey(API_HOST, path)),
      ],
      // The finding is inside the folded orders folder, so the folder row is selected.
      selectedEntryId: null,
      selectedRowKey: siteMapFolderKey(API_HOST, "/v1/orders"),
    },
    organizer: {
      // Import gives folders and items new ids, so nothing is preselected here.
      selectedFolderId: "all",
      selectedItemId: null,
      query: "",
      selectedTag: "",
      sort: "updated",
      tagText: "",
      tagDefinitions: ORGANIZER_TAGS.map((tag) => ({ ...tag })),
      stages: ORGANIZER_STAGES.map((stage) => ({ ...stage })),
    },
    identity: {
      selectedGroupId: accounts.group.id,
      selectedIdentityId: accounts.alice.id,
      groupDraft: null,
      identityDraft: null,
    },
    historyFilter: { sortBy: "timestamp", sortDescending: true, inScopeOnly: false },
    historyDetailId: finding.id,
    historyInspectorsVisible: true,
    environmentSets: [stagingEnvironment()],
    unassignedEnvironmentVariables: [],
    proxyEnvironment: emptyEnvironmentState(),
    activeEnvironmentSetId: null,
    activeReplayId: replay.activeTabId,
    nextReplayId: replay.nextTabId,
    // New Replay tabs send as themselves; only the order lookup goes through ID+.
    replayIdentityConfig: null,
    replayTabs: replay.tabs,
    replayRecentTabIds: replay.recentTabIds,
    replayDraft: null,
    fuzz: fuzz.workspace,
    tabGroups: replay.groups,
    settingsSection: "display",
    forge: { activeChatId: input.forgeChatId, draft: "" },
  };
}
