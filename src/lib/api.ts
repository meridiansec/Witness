import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  WitnessEvent,
  AppSnapshot,
  EnvironmentVariable,
  HistoryEntry,
  HistoryDetail,
  HistoryFilter,
  OrganizerHistoryLink,
  OrganizerItemsPatch,
  OrganizerPatchResult,
  HistoryPage,
  SliceClause,
  SliceRecord,
  ArtifactActor,
  ArtifactDocument,
  ArtifactFolder,
  ArtifactLibrary,
  HistorySummary,
  HistoryEndpointPage,
  HistoryNeighbors,
  HistoryDeleteResult,
  HistoryExportResult,
  RepeaterResponse,
  ReplaySendHistoryCounts,
  ReplaySendHistoryMatch,
  ReplaySendHistoryMeta,
  ReplaySendHistoryRecord,
  ReplayTabContentImport,
  ReplayTabContentMatch,
  RecentProject,
  RecoverableProject,
  RecoveredProject,
  UpdateResume,
  SettingsState,
  SettingsPatch,
  CertificateInfo,
  DecodeResult,
  DiffResult,
  ScopeEntry,
  ScopeSnapshot,
  LogEntry,
  TrafficStats,
  OrganizerBundle,
  OrganizerFolder,
  OrganizerItem,
  OrganizerItemInput,
  Identity,
  IdentityBundle,
  IdentityGroup,
  IdentityGroupInput,
  IdentityInjectionDescriptor,
  IdentityInput,
  AiChatMessage,
  AiConnectionResult,
  AiInferenceResponse,
  AiKeyStatus,
  AiRuntimeStatus,
  AiToolDefinition,
  FuzzScanRecord,
  IntruderResult,
  PluginInfo,
  PluginSettings,
  JscoutConfig,
  JscoutStatus,
  JscoutJob,
  JscoutFindingFilter,
  JscoutFindingsPage,
  JscoutExchangeFilter,
  JscoutExchangesPage,
  FlowSummary,
  FlowRecord,
  FlowRunSummary,
  FlowRunRecord,
  McpStatus,
  ForgeChatInput,
  ForgeChatRecord,
  ForgeChatSummary,
  DemoProjectSeed,
} from "./types";
import type { McpToolCall, McpToolDefinition } from "./witness-mcp";
import { base64FromBytes, bytesFromBase64 } from "./base64-bytes";
import type { FuzzResultEntry } from "./fuzz-results";

type HistoryDetailWire = Omit<HistoryDetail, "request" | "response"> & { request: string; response: string };
type RepeaterResponseWire = Omit<RepeaterResponse, "raw"> & { raw: string };
type WireBodies<T> = Omit<T, "request" | "response"> & { request: string; response: string };
type OrganizerItemWire = WireBodies<OrganizerItem>;
type OrganizerBundleWire = Omit<OrganizerBundle, "items"> & { items: OrganizerItemWire[] };

function organizerItemFromWire(item: OrganizerItemWire): OrganizerItem {
  return { ...item, request: bytesFromBase64(item.request), response: bytesFromBase64(item.response) };
}

function organizerBundleFromWire(bundle: OrganizerBundleWire): OrganizerBundle {
  return { ...bundle, items: bundle.items.map(organizerItemFromWire) };
}

function organizerBodiesToWire<T extends { request: Uint8Array; response: Uint8Array }>(value: T): WireBodies<T> {
  return { ...value, request: base64FromBytes(value.request), response: base64FromBytes(value.response) };
}
type FuzzResultBodiesWire = { id: string; request: string; response: string };
type FuzzResultCounts = Record<string, number>;

export const isTauri = () =>
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

export const commands = {
  snapshot: () => invoke<AppSnapshot>("get_app_snapshot"),
  startProxy: () => invoke<void>("start_proxy"),
  stopProxy: () => invoke<void>("stop_proxy"),
  updateSettings: (patch: SettingsPatch) =>
    invoke<SettingsState>("update_settings", { patch }),
  takeSettingsNotice: () => invoke<string | null>("take_settings_notice"),
  setProxyEnvironment: (enabled: boolean, variables: EnvironmentVariable[]) =>
    invoke<void>("set_proxy_environment", { enabled, variables }),
  setAiApiKey: (apiKey: string) =>
    invoke<AiKeyStatus>("set_ai_api_key", { apiKey }),
  deleteAiApiKey: () => invoke<AiKeyStatus>("delete_ai_api_key"),
  getAiApiKeyStatus: () => invoke<AiKeyStatus>("get_ai_api_key_status"),
  getAiRuntimeStatus: () => invoke<AiRuntimeStatus>("get_ai_runtime_status"),
  aiInfer: (
    messages: AiChatMessage[],
    tools: AiToolDefinition[],
    requestId?: string,
  ) =>
    invoke<AiInferenceResponse>("ai_infer", {
      request: { messages, tools, requestId: requestId ?? null },
    }),
  cancelAiInfer: (requestId: string) =>
    invoke<void>("cancel_ai_infer", { requestId }),
  testAiConnection: () => invoke<AiConnectionResult>("test_ai_connection"),
  pickProjectFile: () => invoke<string | null>("pick_project_file"),
  pickProjectSavePath: () => invoke<string | null>("pick_project_save_path"),
  createProject: (name: string, path: string) =>
    invoke<void>("create_project", { name, path }),
  openProject: (path: string) => invoke<void>("open_project", { path }),
  closeProject: () => invoke<void>("close_project"),
  getRecentProjects: () => invoke<RecentProject[]>("get_recent_projects"),
  createTemporaryProject: () => invoke<void>("create_temporary_project"),
  createDemoProject: (seed: DemoProjectSeed) => invoke<void>("create_demo_project", { seed }),
  saveTemporaryProject: (name: string, path: string) =>
    invoke<void>("save_temporary_project", { name, path }),
  deleteProject: (path: string) => invoke<void>("delete_project", { path }),
  listRecoverableProjects: () =>
    invoke<RecoverableProject[]>("list_recoverable_projects"),
  recoverProject: (id: string, destination: string | null = null) =>
    invoke<RecoveredProject>("recover_project", { id, destination }),
  discardRecoverableProject: (id: string) =>
    invoke<void>("discard_recoverable_project", { id }),
  prepareUpdateRestart: () => invoke<void>("prepare_update_restart"),
  cancelUpdateRestart: () => invoke<void>("cancel_update_restart"),
  takeUpdateResume: () => invoke<UpdateResume | null>("take_update_resume"),
  queryHistory: (filter: HistoryFilter, offset = 0, limit = 100, channel?: string) =>
    invoke<HistoryEntry[]>("query_history", { filter, offset, limit, channel }),
  queryHistoryPage: (filter: HistoryFilter, offset = 0, limit = 100, channel?: string) =>
    invoke<HistoryPage>("query_history_page", { filter, offset, limit, channel }),
  summarizeHistory: (filter: HistoryFilter) =>
    invoke<HistorySummary>("summarize_history", { filter }),
  listHistoryEndpoints: (filter: HistoryFilter, limit = 100) =>
    invoke<HistoryEndpointPage>("list_history_endpoints", { filter, limit }),
  historyNeighbors: (id: string, before = 5, after = 5, sameHost = false) =>
    invoke<HistoryNeighbors | null>("history_neighbors", { id, before, after, sameHost }),
  getHistoryDetail: (id: string) =>
    invoke<HistoryDetailWire | null>("get_history_detail", { id }).then((detail): HistoryDetail | null =>
      detail && { ...detail, request: bytesFromBase64(detail.request), response: bytesFromBase64(detail.response) }),
  deleteHistoryEntry: (id: string) =>
    invoke<boolean>("delete_history_entry", { id }),
  deleteHistoryEntries: (ids: string[]) =>
    invoke<HistoryDeleteResult>("delete_history_entries", { ids }),
  toolExportHistory: (filter: HistoryFilter, ids: string[], exportFormat: string, path: string, limit = 200) =>
    invoke<HistoryExportResult>("tool_export_history", { filter, ids, exportFormat, path, limit }),
  clearHistory: () => invoke<void>("clear_history"),
  listSlices: () => invoke<SliceRecord[]>("list_slices"),
  createSlice: (name: string, clauses: SliceClause[]) =>
    invoke<SliceRecord>("create_slice", { name, clauses }),
  setSlicePaused: (id: string, paused: boolean) =>
    invoke<SliceRecord>("set_slice_paused", { id, paused }),
  renameSlice: (id: string, name: string) =>
    invoke<SliceRecord>("rename_slice", { id, name }),
  duplicateSlice: (id: string, name: string) =>
    invoke<SliceRecord>("duplicate_slice", { id, name }),
  deleteSlice: (id: string) => invoke<boolean>("delete_slice", { id }),
  listForgeChats: () => invoke<ForgeChatSummary[]>("list_forge_chats"),
  loadForgeChat: (id: string) => invoke<ForgeChatRecord | null>("load_forge_chat", { id }),
  saveForgeChat: (chat: ForgeChatInput) => invoke<ForgeChatSummary>("save_forge_chat", { chat }),
  deleteForgeChat: (id: string) => invoke<boolean>("delete_forge_chat", { id }),
  importForgeChats: (chats: ForgeChatInput[]) => invoke<number>("import_forge_chats", { chats }),
  listArtifacts: () => invoke<ArtifactLibrary>("list_artifacts"),
  readArtifact: (id: string) => invoke<ArtifactDocument>("read_artifact", { id }),
  createArtifact: (name: string, folderId: string | null, tags: string[], body: string, actor: ArtifactActor, lockChatId?: string | null) =>
    invoke<ArtifactDocument>("create_artifact", { name, folderId, tags, body, actor, lockChatId: lockChatId ?? null }),
  replaceArtifactBody: (id: string, body: string, actor: ArtifactActor, lockChatId?: string | null) =>
    invoke<ArtifactDocument>("replace_artifact_body", { id, body, actor, lockChatId: lockChatId ?? null }),
  patchArtifactBody: (id: string, find: string, replace: string, actor: ArtifactActor, lockChatId?: string | null) =>
    invoke<ArtifactDocument>("patch_artifact_body", { id, find, replace, actor, lockChatId: lockChatId ?? null }),
  renameArtifact: (id: string, name: string, actor: ArtifactActor, lockChatId?: string | null) =>
    invoke<ArtifactDocument>("rename_artifact", { id, name, actor, lockChatId: lockChatId ?? null }),
  moveArtifact: (id: string, folderId: string | null, actor: ArtifactActor, lockChatId?: string | null) =>
    invoke<ArtifactDocument>("move_artifact", { id, folderId, actor, lockChatId: lockChatId ?? null }),
  setArtifactTags: (id: string, tags: string[], actor: ArtifactActor, lockChatId?: string | null) =>
    invoke<ArtifactDocument>("set_artifact_tags", { id, tags, actor, lockChatId: lockChatId ?? null }),
  duplicateArtifact: (id: string, name: string | null, actor: ArtifactActor, lockChatId?: string | null) =>
    invoke<ArtifactDocument>("duplicate_artifact", { id, name, actor, lockChatId: lockChatId ?? null }),
  deleteArtifact: (id: string, lockChatId?: string | null) =>
    invoke<boolean>("delete_artifact", { id, lockChatId: lockChatId ?? null }),
  createArtifactFolder: (name: string, parentId: string | null, actor: ArtifactActor) =>
    invoke<ArtifactFolder>("create_artifact_folder", { name, parentId, actor }),
  renameArtifactFolder: (id: string, name: string) =>
    invoke<ArtifactFolder>("rename_artifact_folder", { id, name }),
  moveArtifactFolder: (id: string, parentId: string | null) =>
    invoke<ArtifactFolder>("move_artifact_folder", { id, parentId }),
  deleteArtifactFolder: (id: string) => invoke<string[]>("delete_artifact_folder", { id }),
  releaseArtifactLocks: (chatId: string) => invoke<void>("release_artifact_locks", { chatId }),
  createFuzzScan: (id: string, sourceTabId: number, name: string, startedAt: string) =>
    invoke<FuzzScanRecord>("create_fuzz_scan", { id, sourceTabId, name, startedAt }),
  completeFuzzScan: (id: string, completedAt: string) =>
    invoke<FuzzScanRecord>("complete_fuzz_scan", { id, completedAt }),
  appendFuzzResults: (scanId: string, results: FuzzResultEntry[]) =>
    invoke<number>("append_fuzz_results", {
      scanId,
      results: results.map((result) => ({
        row: result.row,
        request: base64FromBytes(result.request),
        response: base64FromBytes(result.response),
      })),
    }),
  listFuzzResults: (scanId: string) => invoke<IntruderResult[]>("list_fuzz_results", { scanId }),
  countFuzzResults: (scanIds: string[]) =>
    invoke<FuzzResultCounts>("count_fuzz_results", { scanIds }),
  getFuzzResultBodies: (scanId: string, ids: string[]) =>
    invoke<FuzzResultBodiesWire[]>("get_fuzz_result_bodies", { scanId, ids }).then((rows) =>
      rows.map((row) => ({ id: row.id, request: bytesFromBase64(row.request), response: bytesFromBase64(row.response) }))),
  deleteFuzzResults: (scanId: string, ids: string[]) =>
    invoke<number>("delete_fuzz_results", { scanId, ids }),
  deleteFuzzScans: (scanIds: string[]) => invoke<number>("delete_fuzz_scans", { scanIds }),
  retainFuzzScans: (scanIds: string[]) => invoke<number>("retain_fuzz_scans", { scanIds }),
  getOrganizer: () => invoke<OrganizerBundleWire>("get_organizer").then(organizerBundleFromWire),
  getOrganizerSummary: () => invoke<OrganizerBundleWire>("get_organizer_summary").then(organizerBundleFromWire),
  getOrganizerItem: (id: string) =>
    invoke<OrganizerItemWire>("get_organizer_item", { id }).then(organizerItemFromWire),
  searchOrganizerBodies: (needle: string) => invoke<string[]>("search_organizer_bodies", { needle }),
  createOrganizerFolder: (name: string, parentId: string | null) =>
    invoke<OrganizerFolder>("create_organizer_folder", { name, parentId }),
  updateOrganizerFolder: (id: string, name: string, parentId: string | null) =>
    invoke<OrganizerFolder>("update_organizer_folder", { id, name, parentId }),
  deleteOrganizerFolder: (id: string) =>
    invoke<boolean>("delete_organizer_folder", { id }),
  createOrganizerItem: (input: OrganizerItemInput) =>
    invoke<OrganizerItemWire>("create_organizer_item", { input: organizerBodiesToWire(input) })
      .then(organizerItemFromWire),
  updateOrganizerItem: (id: string, input: OrganizerItemInput) =>
    invoke<OrganizerItemWire>("update_organizer_item", { id, input: organizerBodiesToWire(input) })
      .then(organizerItemFromWire),
  deleteOrganizerItem: (id: string) =>
    invoke<boolean>("delete_organizer_item", { id }),
  patchOrganizerItems: (patch: OrganizerItemsPatch) =>
    invoke<OrganizerPatchResult>("patch_organizer_items", { patch }),
  organizerHistoryLinks: (historyIds: string[]) =>
    invoke<OrganizerHistoryLink[]>("organizer_history_links", { historyIds }),
  importOrganizer: (bundle: OrganizerBundle) =>
    invoke<number>("import_organizer", { bundle: { ...bundle, items: bundle.items.map(organizerBodiesToWire) } }),
  exportOrganizerJson: () =>
    invoke<string | null>("export_organizer_json"),
  importOrganizerJson: () =>
    invoke<number | null>("import_organizer_json"),
  fetchSpecDocument: (url: string) =>
    invoke<string>("fetch_spec_document", { url }),
  fetchAnnouncements: () => invoke<string>("fetch_announcements"),
  getIdentityGroups: () => invoke<IdentityBundle>("get_identity_groups"),
  createIdentityGroup: (input: IdentityGroupInput) =>
    invoke<IdentityGroup>("create_identity_group", { input }),
  updateIdentityGroup: (id: string, input: IdentityGroupInput) =>
    invoke<IdentityGroup>("update_identity_group", { id, input }),
  deleteIdentityGroup: (id: string) =>
    invoke<boolean>("delete_identity_group", { id }),
  createIdentity: (input: IdentityInput) =>
    invoke<Identity>("create_identity", { input }),
  updateIdentity: (id: string, input: IdentityInput) =>
    invoke<Identity>("update_identity", { id, input }),
  deleteIdentity: (id: string) =>
    invoke<boolean>("delete_identity", { id }),
  resolveIdentityInjection: (identityId: string) =>
    invoke<IdentityInjectionDescriptor>("resolve_identity_injection", { identityId }),
  importIdentities: (bundle: IdentityBundle) =>
    invoke<number>("import_identities", { bundle }),
  exportIdentitiesJson: () =>
    invoke<string | null>("export_identities_json"),
  importIdentitiesJson: () =>
    invoke<number | null>("import_identities_json"),
  resolveInterception: (id: string, action: "forward" | "drop" | "modify", raw?: Uint8Array) =>
    invoke<boolean>("resolve_interception", {
      id,
      action,
      raw: raw ? base64FromBytes(raw) : null,
    }),
  sendRepeaterRequest: (
    requestId: string,
    raw: Uint8Array,
    tls: boolean,
    injection?: IdentityInjectionDescriptor,
  ) =>
    invoke<RepeaterResponseWire>("send_repeater_request", {
      requestId,
      raw: base64FromBytes(raw),
      tls,
      injection: injection ?? null,
    }).then((response): RepeaterResponse => ({ ...response, raw: bytesFromBase64(response.raw) })),
  cancelRepeaterRequest: (requestId: string) =>
    invoke<boolean>("cancel_repeater_request", { requestId }),
  exportCaCertificate: (destination: string) =>
    invoke<void>("export_ca_certificate", { destination }),
  generateCaCertificate: () => invoke<CertificateInfo>("generate_ca_certificate"),
  decoderTransform: (input: string, operation: string, padding = true) =>
    invoke<DecodeResult>("decoder_transform", { input, operation, padding }),
  compareText: (left: string, right: string, granularity: string) =>
    invoke<DiffResult>("compare_text", { left, right, granularity }),
  replayHistoryPut: (tabKey: string, index: number, entry: ReplaySendHistoryRecord) =>
    invoke<void>("replay_history_put", { tabKey, index, entry }),
  replayHistoryImport: (tabKey: string, entries: ReplaySendHistoryRecord[]) =>
    invoke<number>("replay_history_import", { tabKey, entries }),
  replayHistoryRead: (tabKey: string, index: number) =>
    invoke<ReplaySendHistoryRecord | null>("replay_history_read", { tabKey, index }),
  replayHistoryList: (tabKey: string, includeRequests = false) =>
    invoke<ReplaySendHistoryMeta[]>("replay_history_list", { tabKey, includeRequests }),
  replayHistoryCounts: (tabKeys: string[]) =>
    invoke<ReplaySendHistoryCounts>("replay_history_counts", { tabKeys }),
  replayHistoryDelete: (tabKeys: string[]) =>
    invoke<number>("replay_history_delete", { tabKeys }),
  replayHistoryCopy: (fromKey: string, toKey: string) =>
    invoke<number>("replay_history_copy", { fromKey, toKey }),
  replayHistoryPrune: (keepKeys: string[]) =>
    invoke<number>("replay_history_prune", { keepKeys }),
  replayHistorySearch: (tabKeys: string[], query: string) =>
    invoke<ReplaySendHistoryMatch[]>("replay_history_search", { tabKeys, query }),
  replayTabContentPut: (tabKey: string, content: ReplaySendHistoryRecord) =>
    invoke<void>("replay_tab_content_put", { tabKey, content }),
  replayTabContentImport: (tabs: ReplayTabContentImport[]) =>
    invoke<number>("replay_tab_content_import", { tabs }),
  replayTabContentRead: (tabKey: string) =>
    invoke<ReplaySendHistoryRecord | null>("replay_tab_content_read", { tabKey }),
  replayTabContentDelete: (tabKeys: string[]) =>
    invoke<number>("replay_tab_content_delete", { tabKeys }),
  replayTabContentCopy: (fromKey: string, toKey: string) =>
    invoke<boolean>("replay_tab_content_copy", { fromKey, toKey }),
  replayTabContentPrune: (keepKeys: string[]) =>
    invoke<number>("replay_tab_content_prune", { keepKeys }),
  replayTabContentSearch: (tabKeys: string[], query: string) =>
    invoke<ReplayTabContentMatch[]>("replay_tab_content_search", { tabKeys, query }),
  saveWorkspace: (workspace: string) =>
    invoke<void>("save_workspace", { workspace }),
  getWorkspace: () => invoke<string | null>("get_workspace"),
  saveProject: (destination?: string) =>
    invoke<void>("save_project", { destination: destination ?? null }),
  getScope: () => invoke<ScopeSnapshot>("get_scope"),
  addScopeEntry: (pattern: string, isRegex: boolean, includeSubdomains: boolean, isInScope: boolean) =>
    invoke<ScopeEntry>("add_scope_entry", { pattern, isRegex, includeSubdomains, isInScope }),
  removeScopeEntry: (id: number) => invoke<boolean>("remove_scope_entry", { id }),
  updateScopeEntry: (id: number, pattern: string, isRegex: boolean, includeSubdomains: boolean, isInScope: boolean) =>
    invoke<ScopeEntry>("update_scope_entry", { id, pattern, isRegex, includeSubdomains, isInScope }),
  importScopeEntries: (entries: string[]) =>
    invoke<ScopeSnapshot>("import_scope_entries", { entries }),
  toolImportFile: (path: string) => invoke<number[]>("tool_import_file", { path }),
  toolProjectPath: (path: string, access: "open" | "create" | "delete") =>
    invoke<string>("tool_project_path", { path, access }),
  openInRepeater: (raw: Uint8Array, tls: boolean) =>
    invoke<void>("open_in_repeater", { raw: base64FromBytes(raw), tls }),
  getLogs: (limit = 50) => invoke<LogEntry[]>("get_log_entries", { limit }),
  getTrafficStats: () => invoke<TrafficStats>("get_traffic_stats"),
  clearLogs: () => invoke<void>("clear_log_entries"),
  listPlugins: () => invoke<PluginInfo[]>("list_plugins"),
  setPluginEnabled: (id: string, enabled: boolean) =>
    invoke<PluginSettings>("set_plugin_enabled", { id, enabled }),
  jscoutGetConfig: () => invoke<JscoutConfig>("jscout_get_config"),
  jscoutSetConfig: (config: JscoutConfig) =>
    invoke<JscoutConfig>("jscout_set_config", { config }),
  jscoutGetStatus: () => invoke<JscoutStatus>("jscout_get_status"),
  jscoutListFindings: (filter: JscoutFindingFilter) =>
    invoke<JscoutFindingsPage>("jscout_list_findings", { filter }),
  jscoutListExchanges: (filter: JscoutExchangeFilter) =>
    invoke<JscoutExchangesPage>("jscout_list_exchanges", { filter }),
  jscoutStartScan: (ids: string[] | null = null) =>
    invoke<JscoutJob>("jscout_start_scan", { ids }),
  jscoutCancelScan: () => invoke<JscoutJob>("jscout_cancel_scan"),
  jscoutResetScans: (ids: string[] | null = null) =>
    invoke<number>("jscout_reset_scans", { ids }),
  flowsList: () => invoke<FlowSummary[]>("flows_list"),
  flowsGet: (id: string) => invoke<FlowRecord | null>("flows_get", { id }),
  flowsSave: (id: string, name: string, description: string, doc: unknown) =>
    invoke<FlowSummary>("flows_save", { id, name, description, doc }),
  flowsDelete: (id: string) => invoke<boolean>("flows_delete", { id }),
  flowsListRuns: (flowId: string) =>
    invoke<FlowRunSummary[]>("flows_list_runs", { flowId }),
  flowsGetRun: (id: string) =>
    invoke<FlowRunRecord | null>("flows_get_run", { id }),
  flowsSaveRun: (
    id: string,
    flowId: string,
    startedAt: string,
    finishedAt: string,
    status: string,
    summary: string,
    doc: unknown,
  ) =>
    invoke<FlowRunSummary>("flows_save_run", {
      id,
      flowId,
      startedAt,
      finishedAt,
      status,
      summary,
      doc,
    }),
  flowsDeleteRuns: (flowId: string, runId: string | null = null) =>
    invoke<number>("flows_delete_runs", { flowId, runId }),
  flowsCheckScope: (hosts: string[]) =>
    invoke<string[]>("flows_check_scope", { hosts }),
  mcpRegisterTools: (tools: McpToolDefinition[], instructions: string) =>
    invoke<number>("mcp_register_tools", { tools, instructions }),
  mcpCompleteCall: (completion: { id: string; ok: boolean; result?: unknown; error?: string }) =>
    invoke<boolean>("mcp_complete_call", { completion }),
  getMcpStatus: () => invoke<McpStatus>("get_mcp_status"),
  regenerateMcpToken: () => invoke<SettingsState>("regenerate_mcp_token"),
};

export const onWitnessEvent = async (
  callback: (event: WitnessEvent) => void,
): Promise<UnlistenFn> => listen<WitnessEvent>("witness-event", ({ payload }) => callback(payload));

export const onMcpToolCall = async (callback: (call: McpToolCall) => void): Promise<UnlistenFn> =>
  listen<McpToolCall>("witness-mcp-call", ({ payload }) => callback(payload));

export const onExitRequested = async (callback: () => void): Promise<UnlistenFn> =>
  listen("witness-exit-requested", () => callback());
