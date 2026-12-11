import { bytesToText, base64ToBytes, normalizeFlowDoc } from "$lib/flows/model";
import { scanResultCount } from "$lib/fuzz-scan-rows";
import { decodeHttpText } from "$lib/http-message";
import {
  cleanMentionLabel,
  FORGE_MENTION_BODY_CHARS,
  clipMentionText,
  formatHistorySliceMention,
  mentionDisplayText,
  mentionKey,
  orderForgeMentions,
  type ForgeMentionOption,
  type ForgeMentionRef,
} from "$lib/forge-mentions";
import type {
  FlowAssertion,
  FlowBinding,
  FlowDoc,
  FlowPlug,
  HistoryDetail,
  HistoryEntry,
  HistoryFilter,
  IntruderResult,
  IntruderResultBodies,
  IntruderScan,
  IntruderTab,
  IntruderWorkspaceTab,
  OrganizerBundle,
  OrganizerFolder,
  OrganizerItem,
  PayloadWarehouse,
  SliceRecord,
} from "$lib/types";

export type ForgeReplayMentionContent = {
  request: Uint8Array;
  response: Uint8Array;
  identityResponses?: Record<string, { name: string; raw: Uint8Array; status: number | null; error: string | null }>;
  activeIdentityResponseId?: string | null;
};

export type ForgeReplayMentionTab = {
  id: number;
  title: string;
  groupId: string | null;
  tls: boolean;
} & Partial<ForgeReplayMentionContent>;

type ForgeMentionChatMessage = { role: string; content?: string | null };

export type ForgeMentionChat = {
  id: string;
  title: string;
  messageCount?: number;
  messages?: readonly ForgeMentionChatMessage[];
};

export type ForgeMentionContext = {
  groups: readonly { id: string; name: string }[];
  replayTabs: readonly ForgeReplayMentionTab[];
  replayDraft: { tabId: number; value: string } | null;
  readReplayTab?: (id: number) => Promise<ForgeReplayMentionContent | null>;
  fuzzTabs: readonly IntruderWorkspaceTab[];
  fuzzDraft: { tabId: number; value: string } | null;
  artifacts: readonly { id: string; name: string; tags: string[] }[];
  flows: readonly { id: string; name: string; description: string; stepCount: number }[];
  slices: readonly SliceRecord[];
  chats: readonly ForgeMentionChat[];
  readChat?: (id: string) => Promise<{ title: string; messages: readonly ForgeMentionChatMessage[] } | null>;
  getOrganizerSummary: () => Promise<OrganizerBundle>;
  readOrganizerItem: (id: string) => Promise<OrganizerItem>;
  readArtifact: (id: string) => Promise<{ name: string; body: string; tags: string[] } | null>;
  readFlow: (id: string) => Promise<{ id: string; name: string; doc: unknown } | null>;
  queryHistory: (filter: HistoryFilter, offset: number, limit: number) => Promise<HistoryEntry[]>;
  readHistory: (id: string) => Promise<HistoryDetail | null>;
  readFuzzResult?: (scanId: string, resultId: string) => Promise<IntruderResultBodies | null>;
  readFuzzRows?: (scan: IntruderScan) => Promise<IntruderResult[]>;
};

export async function listForgeMentionOptions(context: ForgeMentionContext): Promise<ForgeMentionOption[]> {
  let organizer: OrganizerBundle | null = null;
  try {
    organizer = await context.getOrganizerSummary();
  } catch {
    organizer = null;
  }
  return collectForgeMentionOptions(context, organizer);
}

export async function resolveForgeMentionContent(
  refs: readonly ForgeMentionRef[],
  context: ForgeMentionContext,
): Promise<Record<string, string>> {
  const unique = uniqueRefs(refs);
  const needsOrganizer = unique.some((ref) => ref.kind === "organizer-folder" || ref.kind === "organizer-request");
  let organizer: OrganizerBundle | null = null;
  if (needsOrganizer) {
    try {
      organizer = await context.getOrganizerSummary();
    } catch (error) {
      organizer = null;
      const message = error instanceof Error ? error.message : "could not read Organizer";
      const failed = unique.filter((ref) => ref.kind === "organizer-folder" || ref.kind === "organizer-request");
      const rest = unique.filter((ref) => ref.kind !== "organizer-folder" && ref.kind !== "organizer-request");
      const bodies = await Promise.all(rest.map((ref) => renderSafe(ref, context, null)));
      for (const ref of failed) bodies.push([mentionKey(ref.kind, ref.id), `Unavailable: ${message}`]);
      return Object.fromEntries(bodies);
    }
  }
  const bodies = await Promise.all(unique.map((ref) => renderSafe(ref, context, organizer)));
  return Object.fromEntries(bodies);
}

export function collectForgeMentionOptions(
  context: ForgeMentionContext,
  organizer: OrganizerBundle | null,
): ForgeMentionOption[] {
  const options: ForgeMentionOption[] = [];
  const groupName = new Map(context.groups.map((group) => [group.id, group.name.trim() || "Untitled"]));

  for (const group of context.groups) {
    const tabs = context.replayTabs.filter((tab) => tab.groupId === group.id);
    if (!tabs.length) continue;
    options.push({
      kind: "replay-group",
      id: group.id,
      label: cleanMentionLabel(group.name),
      category: "Replay group",
      detail: `${tabs.length} ${tabs.length === 1 ? "tab" : "tabs"}`,
    });
  }

  for (const tab of context.replayTabs) {
    const group = tab.groupId ? groupName.get(tab.groupId) : undefined;
    options.push({
      kind: "replay-tab",
      id: String(tab.id),
      label: cleanMentionLabel(tab.title),
      category: "Replay tab",
      detail: `${group ?? "Ungrouped"} · ${tab.tls ? "HTTPS" : "HTTP"}`,
    });
  }

  for (const artifact of context.artifacts) {
    options.push({
      kind: "artifact",
      id: artifact.id,
      label: cleanMentionLabel(artifact.name),
      category: "Artifact",
      detail: artifact.tags.length ? artifact.tags.join(", ") : "Artifact",
    });
  }

  const folders = organizer?.folders ?? [];
  for (const folder of folders) {
    options.push({
      kind: "organizer-folder",
      id: folder.id,
      label: cleanMentionLabel(folder.name),
      category: "Organizer folder",
      detail: folder.parentId ? folderPath(folders, folder.parentId) : "Top level",
    });
  }
  for (const item of organizer?.items ?? []) {
    const path = item.folderId ? folderPath(folders, item.folderId) : "Unfiled";
    const target = [item.method, item.host, item.path].filter(Boolean).join(" ");
    options.push({
      kind: "organizer-request",
      id: item.id,
      label: cleanMentionLabel(item.title),
      category: "Organizer request",
      detail: target ? `${path} · ${target}` : path,
    });
  }

  for (const tab of context.fuzzTabs) {
    if (tab.kind === "setup") {
      options.push({
        kind: "fuzz-tab",
        id: String(tab.id),
        label: cleanMentionLabel(tab.title),
        category: "Fuzz tab",
        detail: `${tab.mode} · ${tab.scans.length} ${tab.scans.length === 1 ? "scan" : "scans"}`,
      });
      continue;
    }
    const source = context.fuzzTabs.find((candidate) => candidate.kind === "setup" && candidate.id === tab.sourceTabId);
    options.push({
      kind: "fuzz-result",
      id: String(tab.id),
      label: cleanMentionLabel(tab.title),
      category: "Fuzz result",
      detail: source ? `From ${cleanMentionLabel(source.title)}` : "Scan result",
    });
  }

  for (const flow of context.flows) {
    options.push({
      kind: "flow",
      id: flow.id,
      label: cleanMentionLabel(flow.name),
      category: "Flow",
      detail: flow.description.trim() || `${flow.stepCount} ${flow.stepCount === 1 ? "step" : "steps"}`,
    });
  }

  for (const slice of context.slices) {
    options.push({
      kind: "history-slice",
      id: slice.id,
      label: cleanMentionLabel(slice.name),
      category: "History slice",
      detail: `${slice.paused ? "Paused" : "Running"} · ${slice.matchCount} tagged`,
    });
  }

  for (const chat of context.chats) {
    const messages =
      chat.messageCount ??
      chat.messages?.filter((message) => message.role === "user" || message.role === "assistant").length ??
      0;
    if (!messages && cleanMentionLabel(chat.title) === "New chat") continue;
    options.push({
      kind: "forge-chat",
      id: chat.id,
      label: cleanMentionLabel(chat.title),
      category: "Forge chat",
      detail: messages ? `${messages} ${messages === 1 ? "message" : "messages"}` : "Empty chat",
    });
  }

  return orderForgeMentions(options);
}

async function renderSafe(
  ref: ForgeMentionRef,
  context: ForgeMentionContext,
  organizer: OrganizerBundle | null,
): Promise<readonly [string, string]> {
  try {
    return [mentionKey(ref.kind, ref.id), await renderRef(ref, context, organizer)];
  } catch (error) {
    const message = error instanceof Error ? error.message : "could not read this item";
    return [mentionKey(ref.kind, ref.id), `Unavailable: ${message}`];
  }
}

async function renderRef(
  ref: ForgeMentionRef,
  context: ForgeMentionContext,
  organizer: OrganizerBundle | null,
): Promise<string> {
  switch (ref.kind) {
    case "replay-group":
      return renderReplayGroup(ref, context);
    case "replay-tab":
      return renderReplayTab(ref, context);
    case "artifact":
      return renderArtifact(ref, context);
    case "organizer-folder":
      return renderOrganizerFolder(ref, context, organizer);
    case "organizer-request":
      return renderOrganizerRequest(ref, context, organizer);
    case "fuzz-tab":
      return renderFuzzTab(ref, context);
    case "fuzz-result":
      return renderFuzzResult(ref, context);
    case "flow":
      return renderFlow(ref, context);
    case "history-slice":
      return renderSlice(ref, context);
    case "forge-chat":
      return await renderChat(ref, context);
    default:
      return "Unavailable: this tag is not supported.";
  }
}

async function renderReplayGroup(ref: ForgeMentionRef, context: ForgeMentionContext): Promise<string> {
  const group = context.groups.find((candidate) => candidate.id === ref.id);
  if (!group) return missing("Replay group", ref.label);
  const tabs = context.replayTabs.filter((tab) => tab.groupId === group.id);
  const blocks: string[] = [];
  for (const tab of tabs) blocks.push(formatReplayTab(tab, await replayMentionContent(tab, context), context, group.name));
  return clipMentionText([`Replay group: ${cleanMentionLabel(group.name)}`, `Tabs: ${tabs.length}`, "", ...blocks].join("\n"));
}

async function renderReplayTab(ref: ForgeMentionRef, context: ForgeMentionContext): Promise<string> {
  const tab = context.replayTabs.find((candidate) => String(candidate.id) === ref.id);
  if (!tab) return missing("Replay tab", ref.label);
  const group = tab.groupId ? context.groups.find((candidate) => candidate.id === tab.groupId) : undefined;
  return clipMentionText(formatReplayTab(tab, await replayMentionContent(tab, context), context, group?.name ?? ""));
}

async function replayMentionContent(tab: ForgeReplayMentionTab, context: ForgeMentionContext): Promise<ForgeReplayMentionContent> {
  const read = context.readReplayTab ? await context.readReplayTab(tab.id) : null;
  return read ?? {
    request: tab.request ?? new Uint8Array(),
    response: tab.response ?? new Uint8Array(),
    identityResponses: tab.identityResponses,
    activeIdentityResponseId: tab.activeIdentityResponseId,
  };
}

function formatReplayTab(
  tab: ForgeReplayMentionTab,
  content: ForgeReplayMentionContent,
  context: ForgeMentionContext,
  groupName: string,
): string {
  const request = context.replayDraft?.tabId === tab.id ? context.replayDraft.value : decodeHttpText(content.request);
  const lines = [
    `Replay tab: ${cleanMentionLabel(tab.title)}`,
    `Id: ${tab.id}`,
    `Group: ${groupName.trim() || "Ungrouped"}`,
    `Protocol: ${tab.tls ? "HTTPS" : "HTTP"}`,
    "",
    "Request:",
    request.trim() || "(empty)",
    "",
    "Response:",
    decodeHttpText(content.response).trim() || "(empty)",
  ];
  const activeId = content.activeIdentityResponseId;
  const active = activeId ? content.identityResponses?.[activeId] : undefined;
  if (active) {
    lines.push("", `Identity response (${active.name}):`, active.error?.trim() || decodeHttpText(active.raw).trim() || "(empty)");
  }
  return lines.join("\n");
}

async function renderArtifact(ref: ForgeMentionRef, context: ForgeMentionContext): Promise<string> {
  const document = await context.readArtifact(ref.id);
  if (!document) return missing("Artifact", ref.label);
  const tags = document.tags.length ? document.tags.join(", ") : "(none)";
  return clipMentionText([`Artifact: ${cleanMentionLabel(document.name)}`, `Tags: ${tags}`, "", document.body].join("\n"));
}

async function renderOrganizerFolder(
  ref: ForgeMentionRef,
  context: ForgeMentionContext,
  organizer: OrganizerBundle | null,
): Promise<string> {
  const folders = organizer?.folders ?? [];
  const folder = folders.find((candidate) => candidate.id === ref.id);
  if (!folder) return missing("Organizer folder", ref.label);
  const ids = descendantFolderIds(folders, folder.id);
  const items = (organizer?.items ?? []).filter((item) => item.folderId !== null && ids.has(item.folderId));
  let text = [
    `Organizer folder: ${folderPath(folders, folder.id)}`,
    `Requests: ${items.length}`,
  ].join("\n");
  if (!items.length) text += "\n\nThis folder is empty.";
  for (const item of items) {
    if (text.length > FORGE_MENTION_BODY_CHARS) break;
    text += `\n\n${formatOrganizerItem(await context.readOrganizerItem(item.id), folders)}`;
  }
  return clipMentionText(text);
}

async function renderOrganizerRequest(
  ref: ForgeMentionRef,
  context: ForgeMentionContext,
  organizer: OrganizerBundle | null,
): Promise<string> {
  if (!organizer?.items.some((candidate) => candidate.id === ref.id)) return missing("Organizer request", ref.label);
  const item = await context.readOrganizerItem(ref.id);
  return clipMentionText(formatOrganizerItem(item, organizer.folders));
}

function formatOrganizerItem(item: OrganizerItem, folders: readonly OrganizerFolder[]): string {
  const path = item.folderId ? folderPath(folders, item.folderId) : "Unfiled";
  return [
    `Organizer request: ${cleanMentionLabel(item.title)}`,
    `Folder: ${path}`,
    `Target: ${[item.method, item.host, item.path].filter(Boolean).join(" ") || "(unknown)"}`,
    `Status: ${item.status ?? "(none)"}`,
    `Protocol: ${item.tls ? "HTTPS" : "HTTP"}`,
    `Tags: ${item.tags.length ? item.tags.join(", ") : "(none)"}`,
    `Notes: ${item.notes.trim() || "(none)"}`,
    "",
    "Request:",
    decodeHttpText(item.request).trim() || "(empty)",
    "",
    "Response:",
    decodeHttpText(item.response).trim() || "(empty)",
  ].join("\n");
}

function renderFuzzTab(ref: ForgeMentionRef, context: ForgeMentionContext): string {
  const tab = setupTab(context, ref.id);
  if (!tab) return missing("Fuzz tab", ref.label);
  const request = context.fuzzDraft?.tabId === tab.id ? context.fuzzDraft.value : decodeHttpText(tab.request);
  const lines = [
    `Fuzz tab: ${cleanMentionLabel(tab.title)}`,
    `Id: ${tab.id}`,
    `Mode: ${tab.mode}`,
    `Protocol: ${tab.tls ? "HTTPS" : "HTTP"}`,
    `Scan name: ${tab.scanName.trim() || "(none)"}`,
    `Rate: ${tab.requestsPerSecond === 0 ? "as fast as responses return" : `${tab.requestsPerSecond}/s`}`,
    `Smart throttle: ${tab.smartThrottle ? "on" : "off"}`,
    `Marked positions: ${markedPositions(request)}`,
    `Payloads: ${describeWarehouse(tab.warehouse)}`,
    `Processing rules: ${tab.warehouse.processing.filter((rule) => rule.enabled).length}`,
    "",
    "Request template:",
    request.trim() || "(empty)",
    "",
    tab.scans.length ? "Scans:" : "Scans: (none)",
  ];
  for (const scan of tab.scans) {
    lines.push(`- ${scan.name}: ${scanState(scan)}, ${scanResultCount(scan)} results${scan.error ? `, error: ${scan.error}` : ""}`);
  }
  return clipMentionText(lines.join("\n"));
}

async function renderFuzzResult(ref: ForgeMentionRef, context: ForgeMentionContext): Promise<string> {
  const resultTab = context.fuzzTabs.find((tab) => tab.kind === "result" && String(tab.id) === ref.id);
  if (!resultTab || resultTab.kind !== "result") return missing("Fuzz result", ref.label);
  const source = setupTab(context, String(resultTab.sourceTabId));
  const scan = source?.scans.find((candidate) => candidate.session.id === resultTab.scanId) ?? null;
  if (!source || !scan) return missing("Fuzz result", ref.label);
  const results = context.readFuzzRows ? await context.readFuzzRows(scan) : scan.results;
  const rows = results.slice(0, 60);
  const lines = [
    `Fuzz result: ${cleanMentionLabel(resultTab.title)}`,
    `Source tab: ${cleanMentionLabel(source.title)}`,
    `State: ${scanState(scan)}`,
    `Started: ${scan.startedAt}`,
    `Completed: ${scan.completedAt ?? "(still open)"}`,
    `Mode: ${scan.session.mode}`,
    `Results: ${results.length}`,
    ...(scan.error ? [`Error: ${scan.error}`] : []),
    "",
    "Request template:",
    httpText(scan.session.template).trim() || "(empty)",
    "",
    rows.length ? "Results:" : "Results: (none)",
  ];
  for (const row of rows) {
    const payload = (row.payloads.length ? row.payloads : [row.payload]).join(" | ");
    lines.push(`#${row.sequence} status ${row.status ?? "-"} ${row.length}B ${row.durationMs}ms ${clipInline(payload, 80)}${row.error ? ` error: ${clipInline(row.error, 80)}` : ""}`);
  }
  if (results.length > rows.length) lines.push(`[${results.length - rows.length} more results omitted]`);
  const selected = selectedExchange(scan, results);
  const bodies = selected ? await context.readFuzzResult?.(scan.session.id, selected.id) ?? null : null;
  if (selected && bodies) {
    lines.push("", "Selected result:", "Request:", clipMentionText(httpText(bodies.request).trim() || "(empty)", 8_000), "Response:", clipMentionText(httpText(bodies.response).trim() || "(empty)", 8_000));
  }
  return clipMentionText(lines.join("\n"));
}

async function renderFlow(ref: ForgeMentionRef, context: ForgeMentionContext): Promise<string> {
  const record = await context.readFlow(ref.id);
  if (!record) return missing("Flow", ref.label);
  const doc = normalizeFlowDoc(record.doc, record.id, record.name);
  return clipMentionText(formatFlowDocument(doc));
}

export function formatFlowDocument(doc: FlowDoc): string {
  const lines = [
    `Flow: ${cleanMentionLabel(doc.name)}`,
    `Description: ${doc.description.trim() || "(none)"}`,
    `Steps: ${doc.steps.length}`,
    `Stop on failure: ${doc.settings.stopOnFailure ? "yes" : "no"}`,
    `Cookie jar: ${doc.settings.cookieJar ? "yes" : "no"}`,
    `Apply environment: ${doc.settings.applyEnvironment ? "yes" : "no"}`,
  ];
  doc.steps.forEach((step, index) => {
    lines.push("", `Step ${index + 1}: ${cleanMentionLabel(step.name)} (${step.kind}${step.enabled ? "" : ", disabled"})`);
    if (step.kind === "flow") {
      lines.push(`Runs flow ${step.flowId || "(none)"}`);
      if (step.exports.length) lines.push(`Exports: ${step.exports.join(", ")}`);
      return;
    }
    lines.push(clipMentionText(bytesToText(base64ToBytes(step.requestB64)).trim() || "(empty request)", 12_000));
    if (step.plugs.length) lines.push(`Extracts: ${step.plugs.map(describePlug).join("; ")}`);
    if (step.bindings.length) lines.push(`Bindings: ${step.bindings.map(describeBinding).join("; ")}`);
    if (step.assertions.length) lines.push(`Assertions: ${step.assertions.map(describeAssertion).join("; ")}`);
  });
  return lines.join("\n");
}

async function renderSlice(ref: ForgeMentionRef, context: ForgeMentionContext): Promise<string> {
  const slice = context.slices.find((candidate) => candidate.id === ref.id);
  if (!slice) return missing("History slice", ref.label);
  const entries = await context.queryHistory(
    { inScopeOnly: false, sortDescending: true, slice: slice.name },
    0,
    20,
  );
  const details = await Promise.all(entries.slice(0, 5).map((entry) => context.readHistory(entry.id)));
  const exchanges = details.flatMap((detail, index) => {
    if (!detail) return [];
    const entry = entries[index];
    return [{
      title: entry ? `${entry.method} ${entry.url}` : `History ${detail.entry.id}`,
      request: httpText(detail.request),
      response: httpText(detail.response),
    }];
  });
  return formatHistorySliceMention({
    name: slice.name,
    paused: slice.paused,
    matchCount: slice.matchCount,
    clauses: slice.clauses,
    entries: entries.map((entry) => ({
      method: entry.method,
      url: entry.url,
      status: entry.status,
      length: entry.length,
      mimeType: entry.mimeType,
      durationMs: entry.durationMs,
      timestamp: entry.timestamp,
    })),
    exchanges,
  });
}

async function renderChat(ref: ForgeMentionRef, context: ForgeMentionContext): Promise<string> {
  const listed = context.chats.find((candidate) => candidate.id === ref.id);
  if (!listed) return missing("Forge chat", ref.label);
  const chat = context.readChat
    ? await context.readChat(ref.id)
    : { title: listed.title, messages: listed.messages ?? [] };
  if (!chat) return missing("Forge chat", ref.label);
  const lines = [
    `Forge chat: ${cleanMentionLabel(chat.title)}`,
    "Tagged attachment bodies from this chat are not copied. Tag those items to include them.",
    "",
  ];
  for (const message of chat.messages) {
    if ((message.role !== "user" && message.role !== "assistant") || !message.content?.trim()) continue;
    const speaker = message.role === "user" ? "User" : "Forge";
    lines.push(`${speaker}: ${mentionDisplayText(message.content)}`, "");
  }
  if (lines.length === 3) lines.push("(no messages)");
  return clipMentionText(lines.join("\n").trimEnd());
}

function setupTab(context: ForgeMentionContext, id: string): IntruderTab | null {
  const tab = context.fuzzTabs.find((candidate) => candidate.kind === "setup" && String(candidate.id) === id);
  return tab && tab.kind === "setup" ? tab : null;
}

function scanState(scan: IntruderScan): string {
  if (scan.running) return "running";
  if (scan.stopped) return "stopped";
  if (scan.completedAt) return "completed";
  return "idle";
}

function selectedExchange(scan: IntruderScan, results: readonly IntruderResult[]): IntruderResult | null {
  const selected = scan.selectedResultId
    ? results.find((result) => result.id === scan.selectedResultId) ?? null
    : null;
  return selected ?? results[0] ?? null;
}

function markedPositions(template: string): number {
  return Math.floor((template.match(/§/g)?.length ?? 0) / 2);
}

function describeWarehouse(warehouse: PayloadWarehouse): string {
  switch (warehouse.type) {
    case "list": {
      const lines = warehouse.list.text.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
      const preview = lines.slice(0, 20).join(", ");
      return `list (${lines.length})${preview ? `: ${preview}` : ""}${lines.length > 20 ? ", …" : ""}`;
    }
    case "numbers":
      return `numbers ${warehouse.numbers.from} to ${warehouse.numbers.to} step ${warehouse.numbers.step}`;
    case "null":
      return `null ${warehouse.nullPayload.mode} ${warehouse.nullPayload.count}`;
    case "bruteForce":
      return `brute force length ${warehouse.bruteForce.minLength}-${warehouse.bruteForce.maxLength}`;
    case "dates":
      return `dates ${warehouse.dates.from} to ${warehouse.dates.to}`;
    case "characterSubstitution":
      return "character substitution";
    default:
      return "payloads";
  }
}

function describePlug(plug: FlowPlug): string {
  return `${plug.variable} from ${plug.source.type}${plug.required ? " (required)" : ""}`;
}

function describeBinding(binding: FlowBinding): string {
  const source = binding.source === "random" ? "random" : binding.variable;
  return `${source} -> ${binding.target.kind} ${binding.target.key}`;
}

function describeAssertion(assertion: FlowAssertion): string {
  switch (assertion.type) {
    case "status":
      return `status ${assertion.expect}`;
    case "bodyContains":
      return `body contains ${assertion.text}`;
    case "bodyNotContains":
      return `body does not contain ${assertion.text}`;
    case "headerContains":
      return `header ${assertion.name} contains ${assertion.text}`;
    case "jsonEquals":
      return `json ${assertion.path} = ${assertion.value}`;
    default:
      return "assertion";
  }
}

function descendantFolderIds(folders: readonly OrganizerFolder[], rootId: string): Set<string> {
  const ids = new Set<string>([rootId]);
  let grew = true;
  while (grew) {
    grew = false;
    for (const folder of folders) {
      if (folder.parentId && ids.has(folder.parentId) && !ids.has(folder.id)) {
        ids.add(folder.id);
        grew = true;
      }
    }
  }
  return ids;
}

function folderPath(folders: readonly OrganizerFolder[], id: string): string {
  const names: string[] = [];
  const seen = new Set<string>();
  let current = folders.find((folder) => folder.id === id) ?? null;
  while (current && !seen.has(current.id)) {
    seen.add(current.id);
    names.unshift(cleanMentionLabel(current.name));
    const parentId = current.parentId;
    current = parentId ? folders.find((folder) => folder.id === parentId) ?? null : null;
  }
  return names.join(" / ") || "Untitled";
}

function httpText(value: Uint8Array | number[]): string {
  const bytes = value instanceof Uint8Array ? value : Uint8Array.from(value);
  return decodeHttpText(bytes);
}

function clipInline(value: string, limit: number): string {
  const compact = value.replace(/\s+/g, " ").trim();
  if (compact.length <= limit) return compact;
  return `${compact.slice(0, limit)}…`;
}

function missing(kind: string, label: string): string {
  return `${kind} @${cleanMentionLabel(label)} is no longer available.`;
}

function uniqueRefs(refs: readonly ForgeMentionRef[]): ForgeMentionRef[] {
  const seen = new Set<string>();
  const unique: ForgeMentionRef[] = [];
  for (const ref of refs) {
    const key = mentionKey(ref.kind, ref.id);
    if (seen.has(key)) continue;
    seen.add(key);
    unique.push(ref);
  }
  return unique;
}
