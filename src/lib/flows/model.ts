import type {
  EnvironmentVariableKind,
  FlowAssertion,
  FlowBinding,
  FlowDoc,
  FlowFilter,
  FlowGenerator,
  FlowIdentityConfig,
  FlowPlug,
  FlowSettings,
  FlowSource,
  FlowStep,
} from "$lib/types";

export const MAX_FLOW_STEPS = 100;
export const MAX_SAMPLE_BYTES = 128 * 1024;
export const MAX_FLOW_DEPTH = 5;
export const MAX_DELAY_MS = 60_000;
export const MAX_REPEAT = 100;
export const MAX_RANDOM_LENGTH = 256;
export const DEFAULT_RANDOM_CHARSET = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

export const ENVIRONMENT_KINDS: EnvironmentVariableKind[] = [
  "host",
  "header",
  "cookie",
  "jsonField",
  "queryParam",
  "formField",
  "placeholder",
];

export const GENERATORS: FlowGenerator[] = [
  "email",
  "username",
  "password",
  "uuid",
  "string",
  "digits",
  "timestamp",
  "unixTime",
  "isoDate",
];

const FILTERS: FlowFilter[] = ["none", "url", "json", "base64"];
const VARIABLE_NAME = /^[A-Za-z_][A-Za-z0-9_]{0,63}$/;

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder();

export function isValidVariableName(name: string): boolean {
  return VARIABLE_NAME.test(name);
}

export function newId(prefix: string): string {
  const random =
    typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
      ? crypto.randomUUID()
      : `${Date.now().toString(16)}-${Math.random().toString(16).slice(2)}`;
  return `${prefix}-${random}`;
}

export function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  const chunk = 0x4000;
  for (let offset = 0; offset < bytes.length; offset += chunk) {
    binary += String.fromCharCode(...Array.from(bytes.subarray(offset, offset + chunk)));
  }
  return btoa(binary);
}

export function base64ToBytes(value: string): Uint8Array {
  if (!value) return new Uint8Array();
  try {
    const binary = atob(value);
    const bytes = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
    return bytes;
  } catch {
    return new Uint8Array();
  }
}

export function textToBytes(value: string): Uint8Array {
  return textEncoder.encode(value);
}

export function bytesToText(value: Uint8Array): string {
  return textDecoder.decode(value);
}

function normalizeCharset(value: unknown): string {
  const charset = asString(value);
  return charset.length > 0 && charset.length <= 512 ? charset : DEFAULT_RANDOM_CHARSET;
}

function clampNumber(value: unknown, min: number, max: number, fallback: number): number {
  const number = typeof value === "number" ? value : Number(value);
  if (!Number.isFinite(number)) return fallback;
  return Math.min(max, Math.max(min, Math.trunc(number)));
}

export type RequestDescription = {
  method: string;
  target: string;
  host: string;
  path: string;
};

export function describeRequest(raw: Uint8Array): RequestDescription {
  const head = textDecoder.decode(raw.subarray(0, 8192));
  const lines = head.split(/\r\n|\n|\r/);
  const parts = (lines[0] ?? "").trim().split(/\s+/);
  const method = (parts[0] ?? "").toUpperCase();
  const target = parts[1] ?? "";
  let host = "";
  let path = target;
  const absolute = /^[a-z][a-z0-9+.-]*:\/\/([^/?#]+)(.*)$/i.exec(target);
  if (absolute) {
    host = absolute[1];
    path = absolute[2] || "/";
  }
  for (const line of lines.slice(1)) {
    if (!line) break;
    const colon = line.indexOf(":");
    if (colon > 0 && line.slice(0, colon).trim().toLowerCase() === "host") {
      if (!host) host = line.slice(colon + 1).trim();
      break;
    }
  }
  return { method, target, host, path };
}

export function requestHostName(raw: Uint8Array): string {
  return hostWithoutPort(describeRequest(raw).host);
}

export function hostWithoutPort(host: string): string {
  const trimmed = host.trim().toLowerCase();
  if (trimmed.startsWith("[")) return trimmed.slice(1).split("]")[0] ?? "";
  const colon = trimmed.lastIndexOf(":");
  if (colon > 0 && trimmed.indexOf(":") === colon && /^\d*$/.test(trimmed.slice(colon + 1))) {
    return trimmed.slice(0, colon);
  }
  return trimmed;
}

export function defaultStepName(raw: Uint8Array): string {
  const { method, path } = describeRequest(raw);
  const pathOnly = path.split(/[?#]/)[0] || "/";
  const name = `${method || "REQUEST"} ${pathOnly}`;
  return name.length > 60 ? `${name.slice(0, 59)}…` : name;
}

export function defaultSettings(): FlowSettings {
  return {
    stopOnFailure: true,
    applyEnvironment: true,
    cookieJar: true,
    allowOutOfScope: false,
    delayMs: 0,
    randomCharset: DEFAULT_RANDOM_CHARSET,
    randomLength: 12,
  };
}

export function createFlow(name: string, id: string = newId("flow")): FlowDoc {
  return {
    schemaVersion: 1,
    id,
    name,
    description: "",
    steps: [],
    settings: defaultSettings(),
    identity: null,
    exports: [],
  };
}

function blankStep(kind: FlowStep["kind"], name: string): FlowStep {
  return {
    id: newId("step"),
    kind,
    name,
    enabled: true,
    tls: true,
    requestB64: "",
    sampleResponseB64: "",
    plugs: [],
    bindings: [],
    assertions: [],
    useIdentity: true,
    delayMs: 0,
    repeat: 1,
    flowId: "",
    exports: [],
    origin: "",
  };
}

export type RequestStepInput = {
  raw: Uint8Array;
  tls: boolean;
  response?: Uint8Array;
  name?: string;
  origin?: string;
};

export function createRequestStep(input: RequestStepInput): FlowStep {
  const step = blankStep("request", input.name?.trim() || defaultStepName(input.raw));
  step.tls = input.tls;
  step.requestB64 = bytesToBase64(input.raw);
  step.sampleResponseB64 = input.response?.length
    ? bytesToBase64(input.response.subarray(0, MAX_SAMPLE_BYTES))
    : "";
  step.origin = input.origin ?? "";
  return step;
}

export function createFlowStep(flowId: string, name: string): FlowStep {
  const step = blankStep("flow", name);
  step.flowId = flowId;
  return step;
}

export function createPlug(variable: string, source: FlowSource): FlowPlug {
  return { id: newId("plug"), variable, source, required: true, saveToIdentityId: null };
}

export function createBinding(
  variable: string,
  kind: EnvironmentVariableKind,
  key: string,
): FlowBinding {
  return {
    id: newId("bind"),
    source: "variable",
    variable,
    target: { kind, key },
    template: "{value}",
    filter: "none",
  };
}

export function createAssertion(type: FlowAssertion["type"]): FlowAssertion {
  const id = newId("assert");
  switch (type) {
    case "status":
      return { id, type, expect: "2xx" };
    case "bodyContains":
      return { id, type, text: "" };
    case "bodyNotContains":
      return { id, type, text: "" };
    case "headerContains":
      return { id, type, name: "", text: "" };
    case "jsonEquals":
      return { id, type, path: "", value: "" };
  }
}

export function defaultSource(type: FlowSource["type"]): FlowSource {
  switch (type) {
    case "json":
      return { type, path: "" };
    case "regex":
      return { type, pattern: "", group: 1, flags: "" };
    case "header":
      return { type, name: "" };
    case "setCookie":
      return { type, name: "" };
    case "html":
      return { type, field: "" };
    case "status":
      return { type };
    case "generator":
      return { type, generator: "email", length: 12 };
    case "constant":
      return { type, value: "" };
  }
}

export function isPreSendSource(source: FlowSource): boolean {
  return source.type === "generator" || source.type === "constant";
}

export function producedVariables(flow: FlowDoc, upToStepIndex = flow.steps.length): string[] {
  const names: string[] = [];
  for (const step of flow.steps.slice(0, upToStepIndex)) {
    for (const plug of step.plugs) {
      if (plug.variable && !names.includes(plug.variable)) names.push(plug.variable);
    }
  }
  return names;
}

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

function asString(value: unknown, fallback = ""): string {
  return typeof value === "string" ? value : fallback;
}

function asBoolean(value: unknown, fallback: boolean): boolean {
  return typeof value === "boolean" ? value : fallback;
}

function asStringArray(value: unknown): string[] {
  return Array.isArray(value)
    ? value.filter((item): item is string => typeof item === "string")
    : [];
}

function normalizeSource(value: unknown): FlowSource {
  const source = asRecord(value);
  switch (source.type) {
    case "json":
      return { type: "json", path: asString(source.path) };
    case "regex":
      return {
        type: "regex",
        pattern: asString(source.pattern),
        group: clampNumber(source.group, 0, 20, 1),
        flags: asString(source.flags).replace(/[^imsu]/g, ""),
      };
    case "header":
      return { type: "header", name: asString(source.name) };
    case "setCookie":
      return { type: "setCookie", name: asString(source.name) };
    case "html":
      return { type: "html", field: asString(source.field) };
    case "status":
      return { type: "status" };
    case "generator": {
      const generator = GENERATORS.includes(source.generator as FlowGenerator)
        ? (source.generator as FlowGenerator)
        : "string";
      return { type: "generator", generator, length: clampNumber(source.length, 1, 256, 12) };
    }
    case "constant":
      return { type: "constant", value: asString(source.value) };
    default:
      return { type: "constant", value: "" };
  }
}

function normalizePlug(value: unknown): FlowPlug {
  const plug = asRecord(value);
  return {
    id: asString(plug.id) || newId("plug"),
    variable: asString(plug.variable),
    source: normalizeSource(plug.source),
    required: asBoolean(plug.required, true),
    saveToIdentityId: asString(plug.saveToIdentityId) || null,
  };
}

function normalizeBinding(value: unknown): FlowBinding {
  const binding = asRecord(value);
  const target = asRecord(binding.target);
  const kind = ENVIRONMENT_KINDS.includes(target.kind as EnvironmentVariableKind)
    ? (target.kind as EnvironmentVariableKind)
    : "header";
  const filter = FILTERS.includes(binding.filter as FlowFilter)
    ? (binding.filter as FlowFilter)
    : "none";
  return {
    id: asString(binding.id) || newId("bind"),
    source: binding.source === "random" ? "random" : "variable",
    variable: asString(binding.variable),
    target: { kind, key: kind === "host" ? "Host" : asString(target.key) },
    template: asString(binding.template, "{value}") || "{value}",
    filter,
  };
}

function normalizeAssertion(value: unknown): FlowAssertion | null {
  const assertion = asRecord(value);
  const id = asString(assertion.id) || newId("assert");
  switch (assertion.type) {
    case "status":
      return { id, type: "status", expect: asString(assertion.expect, "2xx") };
    case "bodyContains":
      return { id, type: "bodyContains", text: asString(assertion.text) };
    case "bodyNotContains":
      return { id, type: "bodyNotContains", text: asString(assertion.text) };
    case "headerContains":
      return {
        id,
        type: "headerContains",
        name: asString(assertion.name),
        text: asString(assertion.text),
      };
    case "jsonEquals":
      return {
        id,
        type: "jsonEquals",
        path: asString(assertion.path),
        value: asString(assertion.value),
      };
    default:
      return null;
  }
}

function normalizeStep(value: unknown): FlowStep {
  const step = asRecord(value);
  const kind = step.kind === "flow" ? "flow" : "request";
  const base = blankStep(kind, asString(step.name) || (kind === "flow" ? "Run flow" : "Request"));
  return {
    ...base,
    id: asString(step.id) || base.id,
    enabled: asBoolean(step.enabled, true),
    tls: asBoolean(step.tls, true),
    requestB64: asString(step.requestB64),
    sampleResponseB64: asString(step.sampleResponseB64),
    plugs: Array.isArray(step.plugs) ? step.plugs.map(normalizePlug) : [],
    bindings: Array.isArray(step.bindings) ? step.bindings.map(normalizeBinding) : [],
    assertions: Array.isArray(step.assertions)
      ? step.assertions
          .map(normalizeAssertion)
          .filter((assertion): assertion is FlowAssertion => assertion !== null)
      : [],
    useIdentity: asBoolean(step.useIdentity, true),
    delayMs: clampNumber(step.delayMs, 0, MAX_DELAY_MS, 0),
    repeat: clampNumber(step.repeat, 1, MAX_REPEAT, 1),
    flowId: asString(step.flowId),
    exports: asStringArray(step.exports),
    origin: asString(step.origin),
  };
}

function normalizeIdentity(value: unknown): FlowIdentityConfig | null {
  const identity = asRecord(value);
  const groupId = asString(identity.groupId);
  const identityIds = asStringArray(identity.identityIds);
  if (!groupId || !identityIds.length) return null;
  return { groupId, groupName: asString(identity.groupName), identityIds };
}

export function normalizeFlowDoc(value: unknown, fallbackId: string, fallbackName: string): FlowDoc {
  const doc = asRecord(value);
  const settings = asRecord(doc.settings);
  const defaults = defaultSettings();
  return {
    schemaVersion: 1,
    id: asString(doc.id) || fallbackId,
    name: asString(doc.name).trim() || fallbackName,
    description: asString(doc.description),
    steps: (Array.isArray(doc.steps) ? doc.steps : []).slice(0, MAX_FLOW_STEPS).map(normalizeStep),
    settings: {
      stopOnFailure: asBoolean(settings.stopOnFailure, defaults.stopOnFailure),
      applyEnvironment: asBoolean(settings.applyEnvironment, defaults.applyEnvironment),
      cookieJar: asBoolean(settings.cookieJar, defaults.cookieJar),
      allowOutOfScope: asBoolean(settings.allowOutOfScope, defaults.allowOutOfScope),
      delayMs: clampNumber(settings.delayMs, 0, MAX_DELAY_MS, 0),
      randomCharset: normalizeCharset(settings.randomCharset),
      randomLength: clampNumber(settings.randomLength, 1, MAX_RANDOM_LENGTH, defaults.randomLength),
    },
    identity: normalizeIdentity(doc.identity),
    exports: asStringArray(doc.exports),
  };
}

export function validateFlow(flow: FlowDoc): string[] {
  const problems: string[] = [];
  if (!flow.steps.some((step) => step.enabled)) problems.push("The flow has no enabled steps.");
  flow.steps.forEach((step, index) => {
    const label = `Step ${index + 1} (${step.name})`;
    if (step.kind === "request" && !step.requestB64) problems.push(`${label} has no request.`);
    if (step.kind === "flow" && !step.flowId) problems.push(`${label} has no flow selected.`);
    for (const plug of step.plugs) {
      if (!isValidVariableName(plug.variable)) {
        problems.push(`${label}: "${plug.variable}" is not a valid variable name.`);
      }
    }
    for (const binding of step.bindings) {
      if (binding.source !== "random" && !isValidVariableName(binding.variable)) {
        problems.push(`${label}: a binding uses the invalid variable name "${binding.variable}".`);
      }
      if (binding.target.kind !== "host" && !binding.target.key.trim()) {
        problems.push(`${label}: a binding for "${binding.variable}" needs a target name.`);
      }
    }
  });
  return problems;
}
