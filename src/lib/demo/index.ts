// The guided tour's demo project: one engagement against a made-up store, Harbor
// Market, with a single finding carried through every workspace.

import type { commands } from "$lib/api";
import type { FuzzResultEntry } from "$lib/fuzz-results";
import type {
  ArtifactActor,
  DemoProjectSeed,
  FlowDoc,
  FlowRunDoc,
  ForgeChatInput,
  IdentityBundle,
  InterceptEntry,
  OrganizerBundle,
  ReplaySendHistoryRecord,
  ReplayTabContentImport,
} from "$lib/types";

import { ARTIFACT_FOLDER, FINDINGS_ARTIFACT, buildArtifacts } from "./artifacts";
import { buildForgeChat, buildForgeSidebarChats } from "./chat";
import { buildFlow } from "./flow";
import { FUZZ_RESULT_TAB_ID, FUZZ_SETUP_TAB_ID, buildFuzz } from "./fuzz";
import { buildIdentityBundle, findImportedAccounts } from "./identities";
import { FINDING_FOLDER, FINDING_TITLE, buildOrganizerBundle } from "./organizer";
import { REPLAY_ORDER_TAB_ID, REPLAY_SEARCH_TAB_ID, buildReplay } from "./replay";
import { createStory } from "./story";
import { SLICE_API, SLICE_AUTH, SLICE_ERRORS, buildInterceptQueue, buildTraffic, toSeed } from "./traffic";
import { buildWorkspace } from "./workspace";

/**
 * The backend commands the demo project is installed through. It lists only what
 * `installDemoProject` calls, with the results it reads, so a test can pass a small
 * fake and the app can pass `commands` from `$lib/api`.
 */
export type DemoApi = {
  createDemoProject(seed: DemoProjectSeed): Promise<unknown>;
  importIdentities(bundle: IdentityBundle): Promise<unknown>;
  getIdentityGroups(): Promise<IdentityBundle>;
  importOrganizer(bundle: OrganizerBundle): Promise<unknown>;
  replayTabContentImport(tabs: ReplayTabContentImport[]): Promise<unknown>;
  replayHistoryImport(tabKey: string, entries: ReplaySendHistoryRecord[]): Promise<unknown>;
  createFuzzScan(id: string, sourceTabId: number, name: string, startedAt: string): Promise<unknown>;
  appendFuzzResults(scanId: string, results: FuzzResultEntry[]): Promise<unknown>;
  completeFuzzScan(id: string, completedAt: string): Promise<unknown>;
  flowsSave(id: string, name: string, description: string, doc: FlowDoc): Promise<unknown>;
  flowsSaveRun(
    id: string,
    flowId: string,
    startedAt: string,
    finishedAt: string,
    status: string,
    summary: string,
    doc: FlowRunDoc,
  ): Promise<unknown>;
  createArtifactFolder(name: string, parentId: string | null, actor: ArtifactActor): Promise<{ id: string }>;
  createArtifact(name: string, folderId: string | null, tags: string[], body: string, actor: ArtifactActor): Promise<{ id: string }>;
  saveForgeChat(chat: ForgeChatInput): Promise<unknown>;
  saveWorkspace(workspace: string): Promise<unknown>;
};

/** Fails type-checking if the app's command client stops satisfying `DemoApi`. */
type Satisfies<Wide, _Narrow extends Wide> = true;
export type CommandsSatisfyDemoApi = Satisfies<DemoApi, typeof commands>;

/** What the tour needs in order to select the demo's records. */
export type DemoAnchors = {
  /** History: `GET /v1/orders/50218` answered 200 with Bob's order while signed in as Alice. */
  findingHistoryId: string;
  /** History: Alice reading her own order 50217, the baseline for the finding. */
  baselineHistoryId: string;
  /** History: `POST /v1/auth/login`. */
  loginHistoryId: string;
  /** History: the storefront bundle that carries the JScout findings. */
  bundleHistoryId: string;
  /** History slices, by name. */
  sliceNames: { api: string; errors: string; auth: string };
  /** Replay: a tab with no ID+ identities selected. */
  replaySearchTabId: number;
  /** Replay: the order lookup tab, sent as Alice and Bob. */
  replayOrderTabId: number;
  /** Proxy: dummy paused messages shown during the tour. */
  interceptQueue: InterceptEntry[];
  /** Fuzz: the "Order IDs" setup tab. */
  fuzzSetupTabId: number;
  /** Fuzz: the result tab of the "Order ID sweep" scan. */
  fuzzResultTabId: number;
  fuzzScanId: string;
  flowId: string;
  flowRunId: string;
  forgeChatId: string;
  /** Organizer: folder and title of the written-up finding. Import assigns their ids. */
  organizerFindingFolder: string;
  organizerFindingTitle: string;
  /** ID+: the accounts group and its identities, with the ids the database assigned. */
  identityGroupId: string;
  aliceIdentityId: string;
  bobIdentityId: string;
  /** Artifacts: the "Reports" folder and the findings summary inside it. */
  artifactFolderId: string;
  findingsArtifactId: string;
};

const USER: ArtifactActor = { kind: "user" };

/**
 * Creates the demo project and fills every workspace. Timestamps count back from
 * `now`, so the session looks as if it was captured in the last half hour.
 *
 * The backend seeds scope, slices, History and JScout in `createDemoProject`. The
 * rest goes through the commands the app uses itself, and the workspace is saved
 * last so that it only refers to records that already exist.
 */
export async function installDemoProject(api: DemoApi, now: Date): Promise<DemoAnchors> {
  const story = createStory(now);
  const traffic = buildTraffic(story);
  await api.createDemoProject(toSeed(traffic));

  // Import assigns new ids, so read the identities back before anything refers to them.
  await api.importIdentities(buildIdentityBundle(story));
  const accounts = findImportedAccounts(await api.getIdentityGroups(), story);

  await api.importOrganizer(buildOrganizerBundle(story, traffic));

  const replay = buildReplay(story, accounts);
  await api.replayTabContentImport(replay.contents);
  for (const { tabKey, entries } of replay.histories) await api.replayHistoryImport(tabKey, entries);

  const fuzz = await buildFuzz(story);
  await api.createFuzzScan(fuzz.scanId, FUZZ_SETUP_TAB_ID, fuzz.scanName, fuzz.startedAt);
  await api.appendFuzzResults(fuzz.scanId, fuzz.results);
  await api.completeFuzzScan(fuzz.scanId, fuzz.completedAt);

  const flow = await buildFlow(story, traffic);
  await api.flowsSave(flow.doc.id, flow.doc.name, flow.doc.description, flow.doc);
  await api.flowsSaveRun(
    flow.run.id,
    flow.run.flowId,
    flow.run.startedAt,
    flow.run.finishedAt,
    flow.run.status,
    flow.runSummary,
    flow.run,
  );

  const folder = await api.createArtifactFolder(ARTIFACT_FOLDER, null, USER);
  let findingsArtifactId = "";
  for (const artifact of buildArtifacts(story)) {
    const created = await api.createArtifact(artifact.name, folder.id, artifact.tags, artifact.body, USER);
    if (artifact.name === FINDINGS_ARTIFACT) findingsArtifactId = created.id;
  }

  const chat = buildForgeChat(story, traffic);
  await api.saveForgeChat(chat);
  for (const extra of buildForgeSidebarChats(story)) await api.saveForgeChat(extra);

  const workspace = buildWorkspace({ story, traffic, replay, fuzz, accounts, forgeChatId: chat.id });
  await api.saveWorkspace(JSON.stringify(workspace));

  return {
    findingHistoryId: traffic.exchange("orderBob").id,
    baselineHistoryId: traffic.exchange("orderAlice").id,
    loginHistoryId: traffic.exchange("login").id,
    bundleHistoryId: traffic.exchange("bundle").id,
    sliceNames: { api: SLICE_API, errors: SLICE_ERRORS, auth: SLICE_AUTH },
    replaySearchTabId: REPLAY_SEARCH_TAB_ID,
    replayOrderTabId: REPLAY_ORDER_TAB_ID,
    interceptQueue: buildInterceptQueue(traffic),
    fuzzSetupTabId: FUZZ_SETUP_TAB_ID,
    fuzzResultTabId: FUZZ_RESULT_TAB_ID,
    fuzzScanId: fuzz.scanId,
    flowId: flow.doc.id,
    flowRunId: flow.run.id,
    forgeChatId: chat.id,
    organizerFindingFolder: FINDING_FOLDER,
    organizerFindingTitle: FINDING_TITLE,
    identityGroupId: accounts.group.id,
    aliceIdentityId: accounts.alice.id,
    bobIdentityId: accounts.bob.id,
    artifactFolderId: folder.id,
    findingsArtifactId,
  };
}
