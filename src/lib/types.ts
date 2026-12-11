export type ProxyState = {
  port: number;
  bindAddress: string;
  running: boolean;
  connectionCount: number;
  intercepting: boolean;
  certificateStatus: string;
};

export type ProjectState = {
  currentProjectPath: string | null;
  archivePath: string | null;
  name: string | null;
  temporary: boolean;
  dirty: boolean;
  autosaveIntervalSeconds: number;
};

export type RecentProject = {
  name: string;
  path: string;
  lastOpened: string;
};

export type RecoverableArchiveStatus = "none" | "unchanged" | "changed" | "missing" | "unknown";

export type RecoverableProject = {
  id: string;
  name: string;
  temporary: boolean;
  archivePath: string | null;
  archiveStatus: RecoverableArchiveStatus;
  lastModified: string | null;
  sizeBytes: number;
};

export type RecoveredProject = {
  path: string;
  temporary: boolean;
  saved: boolean;
};

/** The project to reopen after an update restarted the app. */
export type UpdateResume =
  | { kind: "temporary"; workingCopyId: string }
  | { kind: "project"; path: string };

export type SettingsState = {
  theme: string;
  proxyPort: number;
  proxyBindAddress: string;
  proxyIntercepting: boolean;
  proxyInterceptMode: InterceptionMode;
  interceptContentTypes: InterceptionContentType[];
  requestInterceptionRules: InterceptionRule[];
  responseInterceptionRules: InterceptionRule[];
  matchReplaceRules: MatchReplaceRule[];
  certificateDirectory: string;
  autosaveIntervalSeconds: number;
  compressionMode: "decompressAll" | "decompressText" | "passThrough";
  interceptInScopeOnly: boolean;
  upstreamTimeoutSeconds: number;
  upstreamProxy: UpstreamProxyConfig;
  ignoreUpstreamCertificateErrors: boolean;
  workerThreads: number;
  historyLimit: number;
  fontSize: number;
  messageEditorFontSize: number;
  layoutSplitPercent: number;
  showLogsTab: boolean;
  aiEnabled: boolean;
  aiBaseUrl: string;
  aiModelName: string;
  aiRequestTimeoutSeconds: number;
  aiTurnStepLimit: number;
  aiEnterToSend: boolean;
  aiApiKeyConfigured: boolean;
  aiApiKeyPrefix: string;
  aiApiKeySuffix: string;
  aiApiKeyOrigin: string;
  shortcutModifier: "command" | "control";
  plugins: PluginSettings;
  mcpEnabled: boolean;
  mcpPort: number;
  mcpReadOnly: boolean;
  mcpToken: string;
};

export type McpStatus = {
  running: boolean;
  port: number | null;
  url: string | null;
  readOnly: boolean;
  toolCount: number;
  error: string | null;
  lastClient: string | null;
  lastTool: string | null;
  lastCallAt: string | null;
  callCount: number;
};

export type PluginSettings = {
  enabled: Record<string, boolean>;
  config: Record<string, unknown>;
};

export type PluginInfo = {
  id: string;
  name: string;
  description: string;
  enabled: boolean;
};

export type EnvironmentVariableKind =
  | "host"
  | "header"
  | "cookie"
  | "jsonField"
  | "queryParam"
  | "formField"
  | "placeholder";

export type EnvironmentVariable = {
  id: string;
  kind: EnvironmentVariableKind;
  key: string;
  value: string;
  enabled: boolean;
};

export type EnvironmentSet = {
  id: string;
  name: string;
  variables: EnvironmentVariable[];
};

export type EnvironmentState = {
  sets: EnvironmentSet[];
  activeSetId: string | null;
  unassigned: EnvironmentVariable[];
};

export type UpstreamProxyConfig = {
  enabled: boolean;
  kind: "http" | "socks5";
  host: string;
  port: number;
  username: string;
  password: string;
};

export type SettingsPatch = Partial<Omit<SettingsState, "plugins" | "mcpToken" | "aiApiKeyOrigin">>;

export type AiKeyStatus = {
  configured: boolean;
  prefix: string;
  suffix: string;
  pending: boolean;
  operation?: "save" | "delete";
  error?: string;
};

export type AiRuntimeStatus = {
  ready: boolean;
  initializing: boolean;
  error?: string;
};

export type AiChatMessage = {
  role: "system" | "user" | "assistant" | "tool";
  content?: string | null;
  toolCalls?: AiToolCall[];
  toolCallId?: string;
};

export type AiToolCall = {
  id: string;
  type: "function" | string;
  function: {
    name: string;
    arguments: string;
  };
};

export type AiToolDefinition = {
  type: "function";
  function: {
    name: string;
    description: string;
    parameters: Record<string, unknown>;
  };
};

export type AiInferenceResponse = {
  message: AiChatMessage;
  finishReason: string | null;
  usage: {
    promptTokens: number | null;
    completionTokens: number | null;
    totalTokens: number | null;
  } | null;
};

export type ForgeMessageSnapshot = AiChatMessage & {
  uiTimestamp: number;
  uiEvent?: "approved" | "trusted" | "session-trusted" | "rejected";
  uiToolName?: string;
  modelContent?: string;
};

export type ForgeChatSnapshot = {
  id: string;
  title: string;
  messages: ForgeMessageSnapshot[];
};

export type ForgeChatSummary = {
  id: string;
  title: string;
  createdAt: number;
  updatedAt: number;
  messageCount: number;
  userMessageCount: number;
};

export type ForgeChatListEntry = Pick<ForgeChatSummary, "id" | "title" | "userMessageCount">;

export type ForgeChatRecord = {
  id: string;
  title: string;
  createdAt: number;
  updatedAt: number;
  messages: unknown;
};

export type ForgeChatInput = {
  id: string;
  title: string;
  createdAt: number;
  messages: ForgeMessageSnapshot[];
};

export type ForgeWorkspaceState = {
  activeChatId: string;
  draft: string;
  chats?: ForgeChatSnapshot[];
};

export type AiConnectionResult = {
  ok: boolean;
  message: string;
};

export type SettingsSection = "proxy" | "display" | "storage" | "certificates" | "ai" | "miscellaneous" | "keyboard" | "updates" | "announcements" | "about";

export type InterceptionMode =
  | "allRequests"
  | "allResponses"
  | "requestsAndResponses"
  | "none";

export type InterceptionContentType =
  | "html"
  | "javascript"
  | "css"
  | "json"
  | "xml"
  | "images"
  | "fonts"
  | "media"
  | "documents"
  | "other";

export type InterceptionRuleMatchType =
  | "url"
  | "domain"
  | "ipAddress"
  | "protocol"
  | "fileExtension"
  | "httpMethod"
  | "contentType"
  | "request"
  | "cookieName"
  | "cookieValue"
  | "anyHeader"
  | "body"
  | "paramName"
  | "paramValue"
  | "listenerPort"
  | "inScope";

export type InterceptionRuleRelationship =
  | "matches"
  | "doesNotMatch"
  | "contains"
  | "doesNotContain"
  | "isInScope"
  | "isNotInScope";

export type InterceptionRule = {
  id: string;
  enabled: boolean;
  operator: "and" | "or";
  matchType: InterceptionRuleMatchType;
  relationship: InterceptionRuleRelationship;
  condition: string;
};

export type MatchReplaceRuleType =
  | "requestHost"
  | "requestHeader"
  | "requestBody"
  | "requestParamName"
  | "requestParamValue"
  | "responseHeader"
  | "responseBody"
  | "responseParamName"
  | "responseParamValue";

export type MatchReplaceRule = {
  id: string;
  enabled: boolean;
  location: "request" | "response";
  type: MatchReplaceRuleType;
  match: string;
  replace: string;
  isRegex: boolean;
};

export type CertificateInfo = {
  certificatePath: string;
  generated: boolean;
};

export type AppSnapshot = {
  proxy: ProxyState;
  project: ProjectState;
  settings: SettingsState;
  memoryUsageBytes: number | null;
};

export type HistoryEntry = {
  sequence: number;
  id: string;
  url: string;
  method: string;
  host: string;
  path: string;
  status: number;
  length: number;
  mimeType: string;
  durationMs: number;
  timestamp: string;
  scoped: boolean;
  tags?: string[];
  matchSnippet?: string;
};

export type HistoryFilter = {
  method?: string | null;
  methods?: string[] | null;
  host?: string | null;
  exactHost?: boolean | null;
  path?: string | null;
  pathPrefix?: string | null;
  pathExact?: string | null;
  extensions?: string[] | null;
  excludeExtensions?: string[] | null;
  statusMin?: number | null;
  statusMax?: number | null;
  statuses?: number[] | null;
  mimeType?: string | null;
  minLength?: number | null;
  maxLength?: number | null;
  minDuration?: number | null;
  maxDuration?: number | null;
  since?: string | null;
  until?: string | null;
  search?: string | null;
  searchIn?: string[] | null;
  inScopeOnly: boolean;
  sortBy?: string | null;
  sortDescending: boolean;
  slice?: string | null;
  slices?: string[] | null;
  sliceMode?: "all" | "any" | null;
  hostMode?: "exact" | "domain" | "subdomain" | null;
  header?: HistoryHeaderFilter | null;
  substring?: HistorySubstringFilter | null;
};

export type HistoryHeaderFilter = {
  name: string;
  value?: string | null;
  side?: "request" | "response" | "either" | null;
};

export type HistorySubstringFilter = {
  value: string;
  side: "request" | "response";
};

export type SliceHostMode = "exact" | "domain" | "subdomain";
export type SliceMessageLocation = "request" | "response";
export type SliceHeaderSide = "request" | "response" | "either";

export type SlicePredicate =
  | { kind: "host"; value: string; mode: SliceHostMode }
  | { kind: "method"; methods: string[] }
  | { kind: "status"; codes: number[]; classes: number[] }
  | { kind: "substring"; location: SliceMessageLocation; value: string }
  | { kind: "header"; location: SliceHeaderSide; name: string; value?: string | null };

export type SliceClause = {
  negated: boolean;
  predicate: SlicePredicate;
};

export type SliceRecord = {
  id: string;
  name: string;
  paused: boolean;
  clauses: SliceClause[];
  createdAt: string;
  matchCount: number;
};

export type ArtifactActor = {
  kind: "user" | "chat";
  chatId?: string | null;
};

export type ArtifactLock = {
  chatId: string;
  expiresAt: string;
};

export type ArtifactFolder = {
  id: string;
  parentId?: string | null;
  name: string;
  createdAt: string;
  createdBy: ArtifactActor;
};

export type ArtifactSummary = {
  id: string;
  folderId?: string | null;
  name: string;
  tags: string[];
  bytes: number;
  createdAt: string;
  createdBy: ArtifactActor;
  updatedAt: string;
  updatedBy: ArtifactActor;
  lock?: ArtifactLock | null;
};

export type ArtifactDocument = ArtifactSummary & {
  body: string;
};

export type ArtifactLibrary = {
  folders: ArtifactFolder[];
  artifacts: ArtifactSummary[];
};

export type HistoryPage = {
  entries: HistoryEntry[];
  total: number;
  truncated: boolean;
};

export type HistoryCount = {
  key: string;
  count: number;
};

export type HistorySummary = {
  total: number;
  truncated: boolean;
  byHost: HistoryCount[];
  byMethod: HistoryCount[];
  byStatus: HistoryCount[];
  byMimeType: HistoryCount[];
};

export type HistoryEndpoint = {
  method: string;
  host: string;
  path: string;
  count: number;
  sampleId: string;
};

export type HistoryEndpointPage = {
  endpoints: HistoryEndpoint[];
  total: number;
  truncated: boolean;
};

export type HistoryNeighbors = {
  entry: HistoryEntry;
  before: HistoryEntry[];
  after: HistoryEntry[];
};

export type HistoryDeleteResult = {
  deleted: string[];
  missing: string[];
};

export type HistoryExportResult = {
  path: string;
  format: string;
  count: number;
  truncated: boolean;
};

export type HistoryDetail = {
  entry: HistoryEntry;
  request: Uint8Array;
  response: Uint8Array;
};

export type RepeaterResponse = {
  raw: Uint8Array;
  status: number;
  durationMs: number;
  size: number;
};

export type IntruderRange = {
  from: number;
  to: number;
};

export type IntruderResult = {
  id: string;
  sequence: number;
  position: number | null;
  payloadIndex: number | null;
  payload: string;
  payloads: string[];
  modifiedRanges: IntruderRange[];
  status: number | null;
  length: number;
  durationMs: number;
  error: string;
};

export type IntruderResultBodies = {
  request: Uint8Array;
  response: Uint8Array;
};

export type IntruderSession = {
  id: string;
  template: number[];
  tls: boolean;
  mode: IntruderMode;
  payloadRows: string[][];
  totalRequests: number | null;
  repeatIndefinitely: boolean;
  requestsPerSecond: number;
  smartThrottle: boolean;
  rateLimitStatuses: number[];
  effectiveRequestsPerSecond: number;
  throttleCeilingPerSecond: number;
  throttleBackoffMs: number;
  throttleRecovered: boolean;
  theme: "dark" | "light";
};

export type IntruderThrottleView = {
  phase: "sending" | "waiting";
  rate: number;
  ceiling: number;
  waitMs: number;
  resumeAt: number | null;
  status: number | null;
};

export type IntruderScan = {
  name: string;
  session: IntruderSession;
  startedAt: string;
  completedAt: string | null;
  running: boolean;
  stopped: boolean;
  stopRequested: boolean;
  currentRequestId: string | null;
  nextPayloadIndex: number;
  throttle: IntruderThrottleView | null;
  results: IntruderResult[];
  resultsLoaded: boolean;
  resultCount: number;
  selectedResultId: string | null;
  error: string;
  persistenceError: string;
};

export type FuzzScanRecord = {
  id: string;
  sourceTabId: number;
  name: string;
  startedAt: string;
  completedAt: string | null;
  createdAt: string;
  updatedAt: string;
};

export type PayloadType =
  | "list"
  | "numbers"
  | "null"
  | "bruteForce"
  | "dates"
  | "characterSubstitution";

export type IntruderMode = "single" | "spread" | "map" | "combine";

export type PayloadProcessingRuleType =
  | "addPrefix"
  | "addSuffix"
  | "matchReplace"
  | "substring"
  | "reverseSubstring"
  | "modifyCase"
  | "encode"
  | "decode"
  | "hash";

export type PayloadProcessingRule = {
  id: string;
  enabled: boolean;
  type: PayloadProcessingRuleType;
  value: string;
  match: string;
  replacement: string;
  useRegex: boolean;
  caseSensitive: boolean;
  start: string;
  length: string;
  operation: string;
};

export type PayloadWarehouse = {
  type: PayloadType;
  list: {
    text: string;
    builtin: string;
    url: string;
  };
  numbers: {
    mode: "sequential" | "random";
    from: string;
    to: string;
    step: string;
    count: string;
  };
  nullPayload: {
    mode: "count" | "infinite";
    count: string;
  };
  bruteForce: {
    characterSet: string;
    minLength: string;
    maxLength: string;
  };
  dates: {
    from: string;
    to: string;
    step: string;
    unit: "days" | "weeks" | "months" | "years";
    formatMode: "preset" | "custom";
    format: string;
    customFormat: string;
  };
  characterSubstitution: {
    mappings: { from: string; to: string }[];
    caseSensitive: boolean;
    itemsText: string;
    newItem: string;
    builtin: string;
  };
  processing: PayloadProcessingRule[];
};

export type IntruderTab = {
  kind: "setup";
  id: number;
  title: string;
  groupId: string | null;
  request: Uint8Array;
  tls: boolean;
  mode: IntruderMode;
  scanName: string;
  warehouse: PayloadWarehouse;
  positionWarehouses: PayloadWarehouse[];
  selectedPayloadPosition: number;
  requestsPerSecond: number;
  smartThrottle: boolean;
  rateLimitStatusesText: string;
  scans: IntruderScan[];
  activeScanId: string | null;
  error: string;
};

export type IntruderResultTab = {
  kind: "result";
  id: number;
  title: string;
  groupId: string | null;
  sourceTabId: number;
  scanId: string;
};

export type IntruderWorkspaceTab = IntruderTab | IntruderResultTab;

export type IntruderState = {
  tabs: IntruderWorkspaceTab[];
  activeTabId: number;
  nextTabId: number;
  editorDraft: { tabId: number; value: string } | null;
};

export type TabGroup = {
  id: string;
  name: string;
  color: string;
  collapsed: boolean;
};

export type DecoderWorkspaceState = {
  input: string;
  recipe: { id: number; operation: string }[];
  stageOutputs: string[];
  detected: string;
  padding: boolean;
  filter: string;
  notice: string;
  nextStepId: number;
};

export type ComparerWorkspaceState = {
  left: string;
  right: string;
  granularity: "character" | "line" | "word";
  layout: "side" | "stacked";
};

export type SiteMapWorkspaceState = {
  search: string;
  inScopeOnly: boolean;
  collapsed: string[];
  selectedEntryId: string | null;
  selectedRowKey: string | null;
};

export type OrganizerWorkspaceState = {
  selectedFolderId: string | "all" | "unfiled";
  selectedItemId: string | null;
  query: string;
  selectedTag: string;
  sort: "updated" | "created" | "title" | "host";
  tagText: string;
  tagDefinitions: OrganizerTagDefinition[];
  stages: OrganizerStage[];
};

export type IdentityWorkspaceState = {
  selectedGroupId: string | null;
  selectedIdentityId: string | null;
  groupDraft: IdentityGroupInput | null;
  identityDraft: Identity | null;
};

export type ReplayIdentityResponseSnapshot = {
  executionId: string;
  identityId: string;
  name: string;
  color: string;
  raw: string;
  status: number | null;
  durationMs: number | null;
  size: number | null;
  error: string | null;
};

export type ReplayHistorySnapshot = {
  request: string;
  response: string;
  identityResponses: Record<string, ReplayIdentityResponseSnapshot>;
  activeIdentityResponseId: string | null;
};

export type ReplaySendHistoryRecord = {
  request: string;
  response: string;
  identityResponses: ReplayIdentityResponseSnapshot[];
  activeIdentityResponseId: string | null;
  sentAt?: string | null;
  durationMs?: number | null;
  size?: number | null;
};

export type ReplaySendHistoryMeta = {
  index: number;
  requestSize: number;
  responseSize: number;
  createdAt: string;
  request?: string;
};

export type ReplaySendHistoryMatch = {
  tabKey: string;
  index: number;
  snippet: string;
};

export type ReplaySendHistoryCounts = Record<string, number>;

export type ReplayTabSnapshot = {
  id: number;
  title: string;
  groupId: string | null;
  request?: string;
  response?: string;
  tls: boolean;
  historyKey?: string;
  historyCount?: number;
  history?: Array<string | ReplayHistorySnapshot>;
  historyIndex: number;
  identityConfig: {
    groupId: string;
    groupName: string;
    identityIds: string[];
  } | null;
  identityResponses?: Record<string, ReplayIdentityResponseSnapshot>;
  activeIdentityResponseId?: string | null;
  summary?: { host: string; requestLength: number; responseLength: number };
};

export type ReplayTabContentImport = {
  tabKey: string;
  content: ReplaySendHistoryRecord;
};

export type ReplayTabContentMatch = {
  tabKey: string;
  snippet: string;
};

export type IntruderSessionSnapshot = Omit<IntruderSession, "template"> & {
  template: string;
};

export type IntruderResultSnapshot = IntruderResult & {
  request: string;
  response: string;
};

export type IntruderScanSnapshot = Omit<IntruderScan, "session" | "results" | "resultsLoaded" | "running" | "stopRequested" | "currentRequestId"> & {
  session: IntruderSessionSnapshot;
  running: false;
  stopRequested: false;
  currentRequestId: null;
  results: IntruderResultSnapshot[];
};

export type IntruderTabSnapshot = Omit<IntruderTab, "request" | "scans"> & {
  request: string;
  scans: IntruderScanSnapshot[];
};

export type IntruderResultTabSnapshot = IntruderResultTab;
export type IntruderWorkspaceTabSnapshot = IntruderTabSnapshot | IntruderResultTabSnapshot;

export type IntruderStateSnapshot = Omit<IntruderState, "tabs"> & {
  tabs: IntruderWorkspaceTabSnapshot[];
};

export type WorkspaceSnapshot = {
  version: 1;
  savedAt: string;
  activeTab: string;
  use24HourClock: boolean;
  decoderInput: string;
  decoder: DecoderWorkspaceState;
  comparer: ComparerWorkspaceState;
  siteMap: SiteMapWorkspaceState;
  organizer: OrganizerWorkspaceState;
  identity: IdentityWorkspaceState;
  historyFilter: HistoryFilter;
  historyDetailId: string | null;
  historyInspectorsVisible: boolean;
  environmentSets: EnvironmentSet[];
  unassignedEnvironmentVariables?: EnvironmentVariable[];
  proxyEnvironment?: EnvironmentState;
  activeEnvironmentSetId: string | null;
  environmentVariables?: Array<Omit<EnvironmentVariable, "enabled">>;
  activeEnvironmentVariableIds?: string[];
  activeReplayId: number;
  nextReplayId: number;
  replayIdentityConfig: ReplayTabSnapshot["identityConfig"];
  replayTabs: ReplayTabSnapshot[];
  replayRecentTabIds?: number[];
  replayDraft: { tabId: number; value: string } | null;
  fuzz: IntruderStateSnapshot;
  tabGroups: TabGroup[];
  settingsSection: SettingsSection;
  forge: ForgeWorkspaceState;
};

export type WitnessEvent = {
  kind: string;
  payload: Record<string, unknown>;
};

export type InterceptEntry = {
  id: string;
  kind: "request" | "response";
  raw: Uint8Array;
  requestRaw?: Uint8Array;
  url: string;
  host: string;
  method: string;
  status: number | null;
  length: number;
  receivedAt: number;
};

export type DecodeResult = {
  output: string;
  detected: string;
  steps: string[];
};

export type DiffChunk = { kind: "equal" | "insert" | "delete"; text: string };
export type DiffResult = {
  chunks: DiffChunk[];
  additions: number;
  deletions: number;
  unchanged: number;
};

export type ScopeEntry = {
  id: number;
  pattern: string;
  isRegex: boolean;
  includeSubdomains: boolean;
  isInScope: boolean;
};

export type ScopeSnapshot = { entries: ScopeEntry[] };

export type LogEntry = {
  level: "debug" | "info" | "warn" | "error" | string;
  module: string;
  message: string;
  timestamp: string;
};

export type TrafficStats = {
  requestsProcessed: number;
  totalRequestsSent: number;
  totalResponsesReceived: number;
  packetLossPercent: number;
  bytesSent: number;
  bytesReceived: number;
  volumeTransferredBytes: number;
  uptimeSeconds: number;
};

export type OrganizerFolder = {
  id: string;
  name: string;
  parentId: string | null;
  createdAt: string;
  updatedAt: string;
};

export type OrganizerItem = {
  id: string;
  title: string;
  folderId: string | null;
  stageId: string | null;
  request: Uint8Array;
  response: Uint8Array;
  tls: boolean;
  source: string;
  method: string;
  host: string;
  path: string;
  status: number | null;
  notes: string;
  tags: string[];
  historyId?: string | null;
  createdAt: string;
  updatedAt: string;
};

export type OrganizerItemInput = {
  title: string;
  folderId: string | null;
  stageId: string | null;
  request: Uint8Array;
  response: Uint8Array;
  tls: boolean;
  source: string;
  notes: string;
  tags: string[];
  historyId?: string | null;
};

export type OrganizerItemsPatch = {
  ids: string[];
  setFolder: boolean;
  folderId: string | null;
  setStage: boolean;
  stageId: string | null;
  addTags: string[];
  removeTags: string[];
  notes: string | null;
  notesMode: string;
};

export type OrganizerItemMetadata = {
  id: string;
  title: string;
  folderId: string | null;
  stageId: string | null;
  tags: string[];
  notes: string;
  historyId: string | null;
};

export type OrganizerPatchResult = {
  updated: OrganizerItemMetadata[];
  missing: string[];
};

export type OrganizerHistoryLink = {
  historyId: string;
  itemId: string;
};

export type OrganizerTagDefinition = {
  name: string;
  color: string;
};

export type OrganizerStage = {
  id: string;
  name: string;
  color: string;
};

export type OrganizerBundle = {
  version: number;
  folders: OrganizerFolder[];
  items: OrganizerItem[];
};

export type IdentityInjectionType = "cookie" | "header" | "queryParameter";

export type IdentityGroup = {
  id: string;
  name: string;
  description: string;
  injectionType: IdentityInjectionType;
  injectionKey: string;
};

export type IdentityGroupInput = {
  name: string;
  description: string;
  injectionType: IdentityInjectionType;
  injectionKey: string;
};

export type Identity = {
  id: string;
  groupId: string;
  name: string;
  color: string;
  notes: string;
  authValue: string;
};

export type IdentityInput = {
  groupId: string;
  name: string;
  color: string;
  notes: string;
  authValue: string;
};

export type IdentityBundle = {
  version: number;
  groups: IdentityGroup[];
  identities: Identity[];
};

export type IdentityInjectionDescriptor = {
  injectionType: IdentityInjectionType;
  injectionKey: string;
  authValue: string;
};

export type JscoutScanWhen = "live" | "smart" | "onDemand";

export type JscoutScanTargets = {
  endpoints: boolean;
  secrets: boolean;
  keys: boolean;
  forms: boolean;
  fileUploads: boolean;
  sourceMaps: boolean;
  riskySinks: boolean;
};

export type JscoutSmartConfig = {
  intervalSeconds: number;
  batchSize: number;
  pauseAboveRequestsPerMinute: number;
  pauseAboveMemoryMb: number;
};

export type JscoutConfig = {
  scanFor: JscoutScanTargets;
  scanWhen: JscoutScanWhen;
  smart: JscoutSmartConfig;
  maxBodyKb: number;
};

export type JscoutFindingKind =
  | "endpoint"
  | "parameter"
  | "secret"
  | "key"
  | "form"
  | "fileUpload"
  | "sourceMap"
  | "riskySink";

export type JscoutSeverity = "info" | "low" | "medium" | "high";

export type JscoutScanState = "unscanned" | "scanned" | "skipped" | "error";

export type JscoutCounts = {
  eligible: number;
  unscanned: number;
  scanned: number;
  skipped: number;
  errors: number;
  findings: number;
  byKind: Record<string, number>;
};

export type JscoutJob = {
  running: boolean;
  cancelled: boolean;
  total: number;
  processed: number;
  scanned: number;
  skipped: number;
  errors: number;
  findings: number;
  startedAt: string | null;
  finishedAt: string | null;
};

export type JscoutMonitor = {
  paused: boolean;
  reason: "traffic" | "memory" | null;
  requestsPerMinute: number;
  memoryMb: number | null;
};

export type JscoutStatus = {
  enabled: boolean;
  projectOpen: boolean;
  mode: JscoutScanWhen;
  counts: JscoutCounts;
  job: JscoutJob;
  monitor: JscoutMonitor;
  scopeHasRules: boolean;
};

export type JscoutFinding = {
  id: number;
  requestId: string;
  kind: JscoutFindingKind;
  label: string;
  value: string;
  context: string;
  line: number;
  severity: JscoutSeverity;
  foundAt: string;
  method: string;
  host: string;
  url: string;
  path: string;
};

export type JscoutFindingFilter = {
  kind?: JscoutFindingKind | null;
  search?: string | null;
  offset?: number;
  limit?: number;
};

export type JscoutFindingsPage = { total: number; items: JscoutFinding[] };

export type JscoutExchange = {
  id: string;
  method: string;
  host: string;
  url: string;
  path: string;
  status: number;
  mimeType: string;
  size: number;
  timestamp: string;
  state: JscoutScanState;
  note: string;
  scannedAt: string | null;
  findingCount: number;
};

export type JscoutExchangeFilter = {
  state?: JscoutScanState | null;
  search?: string | null;
  offset?: number;
  limit?: number;
};

export type JscoutExchangesPage = { total: number; items: JscoutExchange[] };

export type FlowGenerator =
  | "email"
  | "username"
  | "password"
  | "uuid"
  | "string"
  | "digits"
  | "timestamp"
  | "unixTime"
  | "isoDate";

export type FlowSource =
  | { type: "json"; path: string }
  | { type: "regex"; pattern: string; group: number; flags: string }
  | { type: "header"; name: string }
  | { type: "setCookie"; name: string }
  | { type: "html"; field: string }
  | { type: "status" }
  | { type: "generator"; generator: FlowGenerator; length: number }
  | { type: "constant"; value: string };

export type FlowPlug = {
  id: string;
  variable: string;
  source: FlowSource;
  required: boolean;
  saveToIdentityId: string | null;
};

export type FlowFilter = "none" | "url" | "json" | "base64";

export type FlowBinding = {
  id: string;
  source: "variable" | "random";
  variable: string;
  target: { kind: EnvironmentVariableKind; key: string };
  template: string;
  filter: FlowFilter;
};

export type FlowAssertion = { id: string } & (
  | { type: "status"; expect: string }
  | { type: "bodyContains"; text: string }
  | { type: "bodyNotContains"; text: string }
  | { type: "headerContains"; name: string; text: string }
  | { type: "jsonEquals"; path: string; value: string }
);

export type FlowStepKind = "request" | "flow";

export type FlowStep = {
  id: string;
  kind: FlowStepKind;
  name: string;
  enabled: boolean;
  tls: boolean;
  requestB64: string;
  sampleResponseB64: string;
  plugs: FlowPlug[];
  bindings: FlowBinding[];
  assertions: FlowAssertion[];
  useIdentity: boolean;
  delayMs: number;
  repeat: number;
  flowId: string;
  exports: string[];
  origin: string;
};

export type FlowIdentityConfig = {
  groupId: string;
  groupName: string;
  identityIds: string[];
};

export type FlowSettings = {
  stopOnFailure: boolean;
  applyEnvironment: boolean;
  cookieJar: boolean;
  allowOutOfScope: boolean;
  delayMs: number;
  randomCharset: string;
  randomLength: number;
};

export type FlowDoc = {
  schemaVersion: 1;
  id: string;
  name: string;
  description: string;
  steps: FlowStep[];
  settings: FlowSettings;
  identity: FlowIdentityConfig | null;
  exports: string[];
};

export type FlowSummary = {
  id: string;
  name: string;
  description: string;
  stepCount: number;
  createdAt: string;
  updatedAt: string;
};

export type FlowRecord = FlowSummary & { doc: unknown };

export type FlowStepStatus = "passed" | "failed" | "error" | "skipped" | "blocked";

export type FlowAssertionResult = { label: string; passed: boolean; detail: string };

export type FlowExtraction = { variable: string; value: string; note: string };

export type FlowStepResult = {
  stepId: string;
  name: string;
  path: string[];
  status: FlowStepStatus;
  statusCode: number | null;
  durationMs: number | null;
  size: number | null;
  requestB64: string;
  responseB64: string;
  truncated: boolean;
  extractions: FlowExtraction[];
  assertions: FlowAssertionResult[];
  notes: string[];
  error: string;
  tls: boolean;
};

export type FlowRunStatus = "passed" | "failed" | "cancelled" | "blocked";

export type FlowExecution = {
  identityId: string | null;
  identityName: string | null;
  status: FlowRunStatus;
  error: string;
  steps: FlowStepResult[];
  variables: Record<string, string>;
};

export type FlowRunDoc = {
  schemaVersion: 1;
  id: string;
  flowId: string;
  flowName: string;
  startedAt: string;
  finishedAt: string;
  status: FlowRunStatus;
  executions: FlowExecution[];
};

export type FlowRunSummary = {
  id: string;
  flowId: string;
  startedAt: string;
  finishedAt: string;
  status: string;
  summary: string;
};

export type FlowRunRecord = FlowRunSummary & { doc: unknown };

export type DemoScopeRule = {
  pattern: string;
  isRegex: boolean;
  includeSubdomains: boolean;
  isInScope: boolean;
};

export type DemoSlice = { name: string; clauses: SliceClause[] };

export type DemoExchangeSeed = {
  id: string;
  method: string;
  url: string;
  timestamp: string;
  durationMs: number;
  scoped: boolean;
  request: string;
  response: string;
  sliceNames: string[];
};

export type DemoFinding = {
  kind: JscoutFindingKind;
  label: string;
  value: string;
  context: string;
  line: number;
  severity: JscoutSeverity;
};

export type DemoJscoutScan = { requestId: string; targets: string; findings: DemoFinding[] };

export type DemoProjectSeed = {
  scope: DemoScopeRule[];
  slices: DemoSlice[];
  exchanges: DemoExchangeSeed[];
  jscout: DemoJscoutScan[];
};
