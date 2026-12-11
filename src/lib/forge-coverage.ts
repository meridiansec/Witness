import { BUILTIN_PAYLOAD_LISTS, payloadLines } from "$lib/intruder";
import {
  base64ToBytes,
  bytesToBase64,
  bytesToText,
  createFlowStep,
  createRequestStep,
  defaultSettings,
  MAX_FLOW_STEPS,
  MAX_SAMPLE_BYTES,
  newId,
  normalizeFlowDoc,
  textToBytes,
} from "$lib/flows/model";
import type {
  FlowDoc,
  FlowIdentityConfig,
  FlowRunDoc,
  FlowSettings,
  FlowStep,
  JscoutConfig,
  JscoutFindingKind,
  JscoutScanState,
  JscoutScanTargets,
  JscoutScanWhen,
  JscoutSmartConfig,
} from "$lib/types";

export { HISTORY_MIME_TYPES, HISTORY_SORT_COLUMNS, historySearchFilter } from "$lib/forge-history";

const PLUGIN_IDS = ["jscout", "flows"] as const;
const SCAN_WHEN: JscoutScanWhen[] = ["live", "smart", "onDemand"];
const FINDING_KINDS: JscoutFindingKind[] = ["endpoint", "parameter", "secret", "key", "form", "fileUpload", "sourceMap", "riskySink"];
const EXCHANGE_STATES: JscoutScanState[] = ["unscanned", "scanned", "skipped", "error"];
const SCAN_TARGET_KEYS: (keyof JscoutScanTargets)[] = ["endpoints", "secrets", "keys", "forms", "fileUploads", "sourceMaps", "riskySinks"];

export type ForgePluginId = (typeof PLUGIN_IDS)[number];

export function forgePluginId(id: string): ForgePluginId {
  if (!PLUGIN_IDS.includes(id as ForgePluginId)) {
    throw new Error("plugin id must be jscout or flows");
  }
  return id as ForgePluginId;
}

export function appendPayloadLines(current: string, lines: string[]): string {
  const clean = lines.flatMap((line) => payloadLines(line));
  return [...payloadLines(current), ...clean].join("\n");
}

export function builtinPayloadNames(): string[] {
  return Object.keys(BUILTIN_PAYLOAD_LISTS);
}

export function builtinPayloadLines(name: string): string[] {
  const lines = BUILTIN_PAYLOAD_LISTS[name];
  if (!lines) throw new Error(`Unknown built-in payload list '${name}'. Use one of: ${builtinPayloadNames().join(", ")}`);
  return [...lines];
}

export function payloadLinesFromText(text: string): string[] {
  const lines = text.replace(/^\uFEFF/, "").split(/\r?\n/).filter((line) => line.length > 0);
  if (!lines.length) throw new Error("The payload file does not contain any entries");
  return lines;
}

export function assertPayloadUrl(value: string): URL {
  const trimmed = value.trim();
  if (!trimmed) throw new Error("Enter a URL to fetch payload data");
  let url: URL;
  try {
    url = new URL(trimmed);
  } catch {
    throw new Error("Enter a valid HTTP or HTTPS URL");
  }
  if (url.protocol !== "http:" && url.protocol !== "https:") {
    throw new Error("Payload URL must use HTTP or HTTPS");
  }
  return url;
}

export function payloadFetchRequest(url: URL): Uint8Array {
  const path = `${url.pathname || "/"}${url.search}`;
  return new TextEncoder().encode(
    `GET ${path} HTTP/1.1\r\nHost: ${url.host}\r\nAccept: text/plain\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n`,
  );
}

export function payloadResponseHeader(raw: Uint8Array, name: string): string {
  const text = new TextDecoder().decode(raw);
  const match = /\r\n\r\n|\n\n|\r\r/.exec(text);
  const head = text.slice(0, match?.index ?? text.length);
  const prefix = `${name.toLowerCase()}:`;
  return head.split(/\r?\n/).find((line) => line.toLowerCase().startsWith(prefix))?.slice(prefix.length).trim() ?? "";
}

export function payloadResponseBody(raw: Uint8Array): string {
  const text = new TextDecoder().decode(raw);
  const match = /\r\n\r\n|\n\n|\r\r/.exec(text);
  if (!match || match.index === undefined) throw new Error("Payload URL returned an invalid HTTP response");
  const head = text.slice(0, match.index);
  const body = text.slice(match.index + match[0].length);
  if (/^transfer-encoding\s*:\s*.*\bchunked\b/im.test(head)) return decodeChunked(body);
  return body;
}

export function nextPayloadUrl(current: URL, status: number, location: string | null): URL | null {
  if (![301, 302, 303, 307, 308].includes(status)) return null;
  if (!location) throw new Error(`Payload URL returned HTTP ${status} without a Location header`);
  try {
    return assertPayloadUrl(new URL(location, current).toString());
  } catch {
    throw new Error("Payload URL redirected to an invalid or unsupported URL");
  }
}

export function patchJscoutConfig(current: JscoutConfig, patch: Record<string, unknown>): JscoutConfig {
  const source = strictObject(patch, "patch", ["scanFor", "scanWhen", "smart", "maxBodyKb"]);
  const next: JscoutConfig = {
    scanFor: { ...current.scanFor },
    scanWhen: current.scanWhen,
    smart: { ...current.smart },
    maxBodyKb: current.maxBodyKb,
  };
  if (has(source, "scanFor")) next.scanFor = patchScanTargets(current.scanFor, source.scanFor);
  if (has(source, "scanWhen")) next.scanWhen = enumValue(source.scanWhen, "patch.scanWhen", SCAN_WHEN);
  if (has(source, "smart")) next.smart = patchSmart(current.smart, source.smart);
  if (has(source, "maxBodyKb")) next.maxBodyKb = requiredInteger(source.maxBodyKb, "patch.maxBodyKb");
  return next;
}

export function jscoutFindingQuery(args: Record<string, unknown>): { kind: JscoutFindingKind | null; search: string | null; offset: number; limit: number } {
  return {
    kind: optionalEnum(args, "kind", FINDING_KINDS),
    search: optionalText(args, "search"),
    offset: optionalInteger(args, "offset") ?? 0,
    limit: boundedLimit(args, 100, 500),
  };
}

export function jscoutExchangeQuery(args: Record<string, unknown>): { state: JscoutScanState | null; search: string | null; offset: number; limit: number } {
  return {
    state: optionalEnum(args, "state", EXCHANGE_STATES),
    search: optionalText(args, "search"),
    offset: optionalInteger(args, "offset") ?? 0,
    limit: boundedLimit(args, 100, 500),
  };
}

export function presentFlow(doc: FlowDoc): Record<string, unknown> {
  return {
    id: doc.id,
    name: doc.name,
    description: doc.description,
    settings: { ...doc.settings },
    identity: doc.identity ? { ...doc.identity, identityIds: [...doc.identity.identityIds] } : null,
    exports: [...doc.exports],
    steps: doc.steps.map(presentStep),
  };
}

export function duplicateFlowDocument(doc: FlowDoc, name?: string): FlowDoc {
  const copy = normalizeFlowDoc(structuredClone(doc), newId("flow"), doc.name);
  copy.id = newId("flow");
  copy.name = name?.trim() || `${doc.name} copy`;
  copy.steps = copy.steps.map(freshStepIds);
  return copy;
}

export type FlowDocumentPatch = {
  name?: string;
  description?: string;
  settings?: Partial<FlowSettings>;
  identity?: FlowIdentityConfig | null;
  exports?: string[];
};

export function updateFlowDocument(doc: FlowDoc, patch: FlowDocumentPatch): FlowDoc {
  const settings = patch.settings ? mergeSettings(doc.settings, patch.settings) : doc.settings;
  return normalizeFlowDoc({
    ...doc,
    name: patch.name ?? doc.name,
    description: patch.description ?? doc.description,
    settings,
    identity: patch.identity === undefined ? doc.identity : patch.identity,
    exports: patch.exports ?? doc.exports,
  }, doc.id, doc.name);
}

export function appendFlowSteps(doc: FlowDoc, steps: FlowStep[]): { doc: FlowDoc; added: number; dropped: number } {
  const room = Math.max(0, MAX_FLOW_STEPS - doc.steps.length);
  const accepted = steps.slice(0, room);
  return {
    doc: { ...doc, steps: [...doc.steps, ...accepted] },
    added: accepted.length,
    dropped: steps.length - accepted.length,
  };
}

export function requestStepFromText(request: string, tls: boolean, name?: string, origin = ""): FlowStep {
  if (!request.trim()) throw new Error("A request step needs raw HTTP request text");
  return createRequestStep({ raw: textToBytes(request), tls, name, origin });
}

export function nestedFlowStep(flowId: string, name: string): FlowStep {
  if (!flowId.trim()) throw new Error("A nested flow step needs a flow id");
  return createFlowStep(flowId, name);
}

export type FlowStepPatch = {
  name?: string;
  enabled?: boolean;
  tls?: boolean;
  request?: string;
  useIdentity?: boolean;
  delayMs?: number;
  repeat?: number;
  flowId?: string;
  exports?: string[];
  plugs?: unknown[];
  bindings?: unknown[];
  assertions?: unknown[];
};

export function updateFlowStep(doc: FlowDoc, stepId: string, patch: FlowStepPatch): FlowDoc {
  const index = doc.steps.findIndex((step) => step.id === stepId);
  if (index < 0) throw new Error("Flow step was not found");
  const current = doc.steps[index];
  if (patch.request !== undefined && current.kind !== "request") {
    throw new Error("Only a request step can take raw HTTP request text");
  }
  const next: FlowStep = {
    ...current,
    name: patch.name ?? current.name,
    enabled: patch.enabled ?? current.enabled,
    tls: patch.tls ?? current.tls,
    requestB64: patch.request !== undefined ? bytesToBase64(textToBytes(patch.request)) : current.requestB64,
    useIdentity: patch.useIdentity ?? current.useIdentity,
    delayMs: patch.delayMs ?? current.delayMs,
    repeat: patch.repeat ?? current.repeat,
    flowId: patch.flowId ?? current.flowId,
    exports: patch.exports ?? current.exports,
    plugs: (patch.plugs ?? current.plugs) as FlowStep["plugs"],
    bindings: (patch.bindings ?? current.bindings) as FlowStep["bindings"],
    assertions: (patch.assertions ?? current.assertions) as FlowStep["assertions"],
  };
  const steps = doc.steps.slice();
  steps[index] = next;
  return normalizeFlowDoc({ ...doc, steps }, doc.id, doc.name);
}

export function deleteFlowStep(doc: FlowDoc, stepId: string): FlowDoc {
  if (!doc.steps.some((step) => step.id === stepId)) throw new Error("Flow step was not found");
  return { ...doc, steps: doc.steps.filter((step) => step.id !== stepId) };
}

export function duplicateFlowStep(doc: FlowDoc, stepId: string): { doc: FlowDoc; stepId: string } {
  const index = doc.steps.findIndex((step) => step.id === stepId);
  if (index < 0) throw new Error("Flow step was not found");
  if (doc.steps.length >= MAX_FLOW_STEPS) throw new Error(`A flow can have at most ${MAX_FLOW_STEPS} steps`);
  const copy = freshStepIds(structuredClone(doc.steps[index]));
  copy.name = `${copy.name} copy`;
  const steps = doc.steps.slice();
  steps.splice(index + 1, 0, copy);
  return { doc: { ...doc, steps }, stepId: copy.id };
}

export function reorderFlowStep(doc: FlowDoc, stepId: string, toIndex: number): FlowDoc {
  const index = doc.steps.findIndex((step) => step.id === stepId);
  if (index < 0) throw new Error("Flow step was not found");
  if (!Number.isSafeInteger(toIndex) || toIndex < 0 || toIndex >= doc.steps.length) {
    throw new Error(`toIndex must be a zero-based index from 0 through ${Math.max(0, doc.steps.length - 1)}`);
  }
  const steps = doc.steps.slice();
  const [moved] = steps.splice(index, 1);
  steps.splice(toIndex, 0, moved);
  return { ...doc, steps };
}

export function applyFlowSamples(doc: FlowDoc, run: FlowRunDoc): { doc: FlowDoc; updated: number } {
  const source = run.executions[0];
  if (!source) return { doc, updated: 0 };
  let updated = 0;
  const steps = doc.steps.map((step) => {
    const result = source.steps.find((candidate) => candidate.stepId === step.id && candidate.path.length === 0 && candidate.responseB64);
    if (!result || step.kind !== "request") return step;
    updated += 1;
    return {
      ...step,
      sampleResponseB64: bytesToBase64(base64ToBytes(result.responseB64).subarray(0, MAX_SAMPLE_BYTES)),
    };
  });
  return { doc: { ...doc, steps }, updated };
}

export function presentFlowRun(run: FlowRunDoc): Record<string, unknown> {
  return {
    id: run.id,
    flowId: run.flowId,
    flowName: run.flowName,
    startedAt: run.startedAt,
    finishedAt: run.finishedAt,
    status: run.status,
    executions: run.executions.map((execution) => ({
      identityId: execution.identityId,
      identityName: execution.identityName,
      status: execution.status,
      error: execution.error,
      variables: { ...execution.variables },
      steps: execution.steps.map((step) => ({
        stepId: step.stepId,
        name: step.name,
        path: [...step.path],
        status: step.status,
        statusCode: step.statusCode,
        durationMs: step.durationMs,
        size: step.size,
        extractions: step.extractions.map((item) => ({ ...item })),
        assertions: step.assertions.map((item) => ({ ...item })),
        notes: [...step.notes],
        error: step.error,
        truncated: step.truncated,
        responsePreview: previewResponse(step.responseB64),
      })),
    })),
  };
}

export function requireFlowRun(value: unknown): FlowRunDoc {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error("Flow run was not found");
  const run = value as Partial<FlowRunDoc>;
  if (typeof run.flowId !== "string" || !Array.isArray(run.executions)) throw new Error("Flow run was not found");
  return run as FlowRunDoc;
}

export function flowSettingsPatch(value: unknown): Partial<FlowSettings> {
  const source = strictObject(asRecord(value, "settings"), "settings", [
    "stopOnFailure", "applyEnvironment", "cookieJar", "allowOutOfScope", "delayMs", "randomCharset", "randomLength",
  ]);
  const patch: Partial<FlowSettings> = {};
  if (has(source, "stopOnFailure")) patch.stopOnFailure = requiredBoolean(source.stopOnFailure, "settings.stopOnFailure");
  if (has(source, "applyEnvironment")) patch.applyEnvironment = requiredBoolean(source.applyEnvironment, "settings.applyEnvironment");
  if (has(source, "cookieJar")) patch.cookieJar = requiredBoolean(source.cookieJar, "settings.cookieJar");
  if (has(source, "allowOutOfScope")) patch.allowOutOfScope = requiredBoolean(source.allowOutOfScope, "settings.allowOutOfScope");
  if (has(source, "delayMs")) patch.delayMs = requiredInteger(source.delayMs, "settings.delayMs");
  if (has(source, "randomCharset")) patch.randomCharset = requiredText(source.randomCharset, "settings.randomCharset");
  if (has(source, "randomLength")) patch.randomLength = requiredInteger(source.randomLength, "settings.randomLength");
  return patch;
}

export function flowStepPatch(value: unknown): FlowStepPatch {
  const source = strictObject(asRecord(value, "patch"), "patch", [
    "name", "enabled", "tls", "request", "useIdentity", "delayMs", "repeat", "flowId", "exports", "plugs", "bindings", "assertions",
  ]);
  const patch: FlowStepPatch = {};
  if (has(source, "name")) patch.name = requiredText(source.name, "patch.name");
  if (has(source, "enabled")) patch.enabled = requiredBoolean(source.enabled, "patch.enabled");
  if (has(source, "tls")) patch.tls = requiredBoolean(source.tls, "patch.tls");
  if (has(source, "request")) patch.request = requiredText(source.request, "patch.request");
  if (has(source, "useIdentity")) patch.useIdentity = requiredBoolean(source.useIdentity, "patch.useIdentity");
  if (has(source, "delayMs")) patch.delayMs = requiredInteger(source.delayMs, "patch.delayMs");
  if (has(source, "repeat")) patch.repeat = requiredInteger(source.repeat, "patch.repeat");
  if (has(source, "flowId")) patch.flowId = requiredText(source.flowId, "patch.flowId");
  if (has(source, "exports")) patch.exports = stringList(source.exports, "patch.exports");
  if (has(source, "plugs")) patch.plugs = objectList(source.plugs, "patch.plugs");
  if (has(source, "bindings")) patch.bindings = objectList(source.bindings, "patch.bindings");
  if (has(source, "assertions")) patch.assertions = objectList(source.assertions, "patch.assertions");
  return patch;
}

function presentStep(step: FlowStep): Record<string, unknown> {
  return {
    id: step.id,
    kind: step.kind,
    name: step.name,
    enabled: step.enabled,
    tls: step.tls,
    request: step.kind === "request" ? bytesToText(base64ToBytes(step.requestB64)) : "",
    sampleResponse: step.sampleResponseB64 ? bytesToText(base64ToBytes(step.sampleResponseB64)) : "",
    plugs: step.plugs.map((plug) => ({ ...plug, source: { ...plug.source } })),
    bindings: step.bindings.map((binding) => ({ ...binding, target: { ...binding.target } })),
    assertions: step.assertions.map((assertion) => ({ ...assertion })),
    useIdentity: step.useIdentity,
    delayMs: step.delayMs,
    repeat: step.repeat,
    flowId: step.flowId,
    exports: [...step.exports],
    origin: step.origin,
  };
}

function freshStepIds(step: FlowStep): FlowStep {
  return {
    ...step,
    id: newId("step"),
    plugs: step.plugs.map((plug) => ({ ...plug, id: newId("plug") })),
    bindings: step.bindings.map((binding) => ({ ...binding, id: newId("bind") })),
    assertions: step.assertions.map((assertion) => ({ ...assertion, id: newId("assert") })),
  };
}

function mergeSettings(current: FlowSettings, patch: Partial<FlowSettings>): FlowSettings {
  return { ...defaultSettings(), ...current, ...patch };
}

function previewResponse(value: string): string {
  if (!value) return "";
  const text = bytesToText(base64ToBytes(value));
  return text.length > 2_000 ? `${text.slice(0, 2_000)}…` : text;
}

function decodeChunked(value: string): string {
  let cursor = 0;
  let output = "";
  while (cursor < value.length) {
    const lineEnd = value.indexOf("\r\n", cursor);
    if (lineEnd < 0) throw new Error("Payload URL returned malformed chunked data");
    const size = Number.parseInt(value.slice(cursor, lineEnd).split(";", 1)[0], 16);
    if (!Number.isFinite(size)) throw new Error("Payload URL returned an invalid chunk size");
    cursor = lineEnd + 2;
    if (size === 0) return output;
    output += value.slice(cursor, cursor + size);
    cursor += size + 2;
  }
  throw new Error("Payload URL ended before the final chunk");
}

function patchScanTargets(current: JscoutScanTargets, value: unknown): JscoutScanTargets {
  const source = strictObject(asRecord(value, "patch.scanFor"), "patch.scanFor", SCAN_TARGET_KEYS);
  const next = { ...current };
  for (const key of SCAN_TARGET_KEYS) {
    if (has(source, key)) next[key] = requiredBoolean(source[key], `patch.scanFor.${key}`);
  }
  return next;
}

function patchSmart(current: JscoutSmartConfig, value: unknown): JscoutSmartConfig {
  const source = strictObject(asRecord(value, "patch.smart"), "patch.smart", [
    "intervalSeconds", "batchSize", "pauseAboveRequestsPerMinute", "pauseAboveMemoryMb",
  ]);
  const next = { ...current };
  if (has(source, "intervalSeconds")) next.intervalSeconds = requiredInteger(source.intervalSeconds, "patch.smart.intervalSeconds");
  if (has(source, "batchSize")) next.batchSize = requiredInteger(source.batchSize, "patch.smart.batchSize");
  if (has(source, "pauseAboveRequestsPerMinute")) next.pauseAboveRequestsPerMinute = requiredInteger(source.pauseAboveRequestsPerMinute, "patch.smart.pauseAboveRequestsPerMinute");
  if (has(source, "pauseAboveMemoryMb")) next.pauseAboveMemoryMb = requiredInteger(source.pauseAboveMemoryMb, "patch.smart.pauseAboveMemoryMb");
  return next;
}

function optionalText(args: Record<string, unknown>, key: string): string | null {
  if (!has(args, key) || args[key] === null) return null;
  if (typeof args[key] !== "string") throw new Error(`${key} must be a string`);
  const text = (args[key] as string).trim();
  return text || null;
}

function optionalInteger(args: Record<string, unknown>, key: string): number | null {
  if (!has(args, key) || args[key] === null) return null;
  return requiredInteger(args[key], key);
}

function optionalBoolean(args: Record<string, unknown>, key: string, fallback: boolean): boolean {
  if (!has(args, key) || args[key] === null) return fallback;
  return requiredBoolean(args[key], key);
}

function optionalEnum<T extends string>(args: Record<string, unknown>, key: string, values: readonly T[]): T | null {
  if (!has(args, key) || args[key] === null || args[key] === "") return null;
  return enumValue(args[key], key, values);
}

function enumValue<T extends string>(value: unknown, label: string, values: readonly T[]): T {
  if (typeof value !== "string" || !values.includes(value as T)) {
    throw new Error(`${label} must be one of: ${values.join(", ")}`);
  }
  return value as T;
}

function requiredInteger(value: unknown, label: string): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value)) throw new Error(`${label} must be an integer`);
  return value;
}

function requiredBoolean(value: unknown, label: string): boolean {
  if (typeof value !== "boolean") throw new Error(`${label} must be a boolean`);
  return value;
}

function requiredText(value: unknown, label: string): string {
  if (typeof value !== "string") throw new Error(`${label} must be a string`);
  return value;
}

function boundedLimit(args: Record<string, unknown>, fallback: number, max: number): number {
  const limit = optionalInteger(args, "limit") ?? fallback;
  if (limit < 1 || limit > max) throw new Error(`limit must be from 1 to ${max}`);
  return limit;
}

function stringList(value: unknown, label: string): string[] {
  if (!Array.isArray(value) || value.some((item) => typeof item !== "string")) throw new Error(`${label} must be an array of strings`);
  return value;
}

function objectList(value: unknown, label: string): Record<string, unknown>[] {
  if (!Array.isArray(value)) throw new Error(`${label} must be an array`);
  return value.map((item, index) => asRecord(item, `${label}[${index}]`));
}

function asRecord(value: unknown, label: string): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error(`${label} must be an object`);
  return value as Record<string, unknown>;
}

function strictObject(source: Record<string, unknown>, label: string, allowed: readonly string[]): Record<string, unknown> {
  for (const key of Object.keys(source)) {
    if (!allowed.includes(key)) throw new Error(`${label} contains unknown field '${key}'`);
  }
  return source;
}

function has(source: Record<string, unknown>, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(source, key) && source[key] !== undefined;
}
