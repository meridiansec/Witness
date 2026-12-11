import type { EnvironmentSet, EnvironmentState, EnvironmentVariable, EnvironmentVariableKind } from "$lib/types";

export const ENVIRONMENT_VARIABLE_KINDS: EnvironmentVariableKind[] = [
  "host",
  "header",
  "cookie",
  "jsonField",
  "queryParam",
  "formField",
  "placeholder",
];

function newId(): string {
  return typeof crypto?.randomUUID === "function"
    ? crypto.randomUUID()
    : `env-${Date.now()}-${Math.random().toString(16).slice(2)}`;
}

export function createEnvironmentSet(name: string): EnvironmentSet {
  return { id: newId(), name, variables: [] };
}

export function createEnvironmentVariable(kind: EnvironmentVariableKind = "placeholder"): EnvironmentVariable {
  return { id: newId(), kind, key: "", value: "", enabled: true };
}

export function newEnvironmentVariableId(): string {
  return newId();
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function text(value: unknown): string {
  if (typeof value === "string") return value;
  if (typeof value === "number" || typeof value === "boolean") return String(value);
  return "";
}

export function restoreEnvironmentSets(value: unknown): EnvironmentSet[] {
  if (!Array.isArray(value)) return [];
  const seenSets = new Set<string>();
  return value.flatMap((rawSet) => {
    if (!isRecord(rawSet)) return [];
    const id = text(rawSet.id).trim();
    if (!id || seenSets.has(id)) return [];
    seenSets.add(id);
    const seenVariables = new Set<string>();
    const variables = Array.isArray(rawSet.variables) ? rawSet.variables.flatMap((rawVariable) => {
      if (!isRecord(rawVariable)) return [];
      const variableId = text(rawVariable.id).trim();
      const kind = text(rawVariable.kind);
      if (!variableId || seenVariables.has(variableId) || !ENVIRONMENT_VARIABLE_KINDS.includes(kind as EnvironmentVariableKind)) return [];
      seenVariables.add(variableId);
      return [{
        id: variableId,
        kind: kind as EnvironmentVariableKind,
        key: text(rawVariable.key),
        value: text(rawVariable.value),
        enabled: rawVariable.enabled !== false,
      }];
    }) : [];
    return [{ id, name: text(rawSet.name).trim() || "Untitled set", variables }];
  });
}

export function migrateLegacyEnvironment(
  legacyVariables: unknown,
  legacyActiveIds: unknown,
): EnvironmentSet | null {
  const restored = restoreEnvironmentSets([{ id: "legacy", name: "Environment", variables: legacyVariables }]);
  const variables = restored[0]?.variables ?? [];
  if (!variables.length) return null;
  const active = new Set(Array.isArray(legacyActiveIds) ? legacyActiveIds.filter((id): id is string => typeof id === "string") : []);
  return {
    id: newId(),
    name: "Environment",
    variables: variables.map((variable) => ({ ...variable, enabled: active.has(variable.id) })),
  };
}

export type PostmanEnvironmentImport = {
  name: string;
  variables: EnvironmentVariable[];
  warnings: string[];
};

export function parsePostmanEnvironment(source: string, fallbackName = "Imported environment"): PostmanEnvironmentImport {
  let document: unknown;
  try {
    document = JSON.parse(source);
  } catch {
    throw new Error("The file is not valid JSON.");
  }
  if (!isRecord(document) || !Array.isArray(document.values)) {
    throw new Error("This file is not a Postman environment. Expected a top-level \"values\" array.");
  }

  const warnings: string[] = [];
  const seen = new Set<string>();
  const variables: EnvironmentVariable[] = [];
  let disabled = 0;

  for (const entry of document.values) {
    if (!isRecord(entry)) continue;
    if (entry.enabled === false) {
      disabled += 1;
      continue;
    }
    const key = text(entry.key).trim();
    if (!key) {
      warnings.push("Skipped an entry with no key.");
      continue;
    }
    if (!/^[A-Za-z_][A-Za-z0-9_.-]*$/.test(key)) {
      warnings.push(`“${key}” cannot be used as a placeholder name and was skipped.`);
      continue;
    }
    if (seen.has(key.toLowerCase())) {
      warnings.push(`“${key}” appears more than once; the first value was kept.`);
      continue;
    }
    seen.add(key.toLowerCase());
    variables.push({
      id: newId(),
      kind: "placeholder",
      key,
      value: text(entry.value),
      enabled: true,
    });
  }

  if (disabled) warnings.push(`${disabled} disabled ${disabled === 1 ? "entry was" : "entries were"} not imported.`);

  const name = text(document.name).trim() || fallbackName;
  return { name, variables, warnings };
}

export function restoreEnvironmentVariables(value: unknown): EnvironmentVariable[] {
  return restoreEnvironmentSets([{ id: "unassigned", name: "", variables: value }])[0]?.variables ?? [];
}

export function emptyEnvironmentState(): EnvironmentState {
  return { sets: [], activeSetId: null, unassigned: [] };
}

export function restoreEnvironmentState(value: unknown): EnvironmentState {
  const source = isRecord(value) ? value : {};
  const sets = restoreEnvironmentSets(source.sets);
  const activeSetId = typeof source.activeSetId === "string" && sets.some((set) => set.id === source.activeSetId)
    ? source.activeSetId
    : null;
  return { sets, activeSetId, unassigned: restoreEnvironmentVariables(source.unassigned) };
}
