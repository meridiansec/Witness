import type { EnvironmentVariable, FlowBinding, FlowFilter } from "$lib/types";
import { applyReplayEnvironment } from "$lib/replay-environments";
import { findTestPositions, renderTestRequestValuesWithRanges } from "$lib/intruder";
import { bytesToText, textToBytes } from "$lib/flows/model";

export type VariableMap = ReadonlyMap<string, string>;

export function applyFilter(value: string, filter: FlowFilter): string {
  switch (filter) {
    case "url":
      return encodeURIComponent(value);
    case "json":
      return JSON.stringify(value).slice(1, -1);
    case "base64":
      return bytesToBase64Text(value);
    case "none":
      return value;
  }
}

function bytesToBase64Text(value: string): string {
  const bytes = textToBytes(value);
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary);
}

export function renderTemplate(template: string, value: string): string {
  return template.includes("{value}") ? template.split("{value}").join(value) : template;
}

export type RegionReference = { variable: string; original: string | null };

export function parseRegion(content: string): RegionReference {
  const bar = content.indexOf("|");
  return bar < 0
    ? { variable: content.trim(), original: null }
    : { variable: content.slice(0, bar).trim(), original: content.slice(bar + 1) };
}

export function formatRegion(variable: string, original: string): string {
  return `§${variable}|${original}§`;
}

export function regionVariables(text: string): string[] {
  if (!text.includes("§")) return [];
  try {
    return findTestPositions(text).map((position) => parseRegion(position.original).variable);
  } catch {
    return [];
  }
}

export type RegionRender = {
  text: string;
  fallbacks: string[];
};

export function renderRegions(text: string, variables: VariableMap): RegionRender {
  if (!text.includes("§")) return { text, fallbacks: [] };
  const positions = findTestPositions(text);
  const fallbacks: string[] = [];
  const values = positions.map((position) => {
    const reference = parseRegion(position.original);
    const value = variables.get(reference.variable);
    if (value !== undefined) return value;
    if (reference.original !== null) {
      fallbacks.push(reference.variable);
      return reference.original;
    }
    throw new Error(`Variable "${reference.variable}" has no value yet`);
  });
  return { text: renderTestRequestValuesWithRanges(text, positions, values).value, fallbacks };
}

export function wrapPathValue(raw: Uint8Array, value: string, variable: string): Uint8Array | null {
  const text = bytesToText(raw);
  const lineEnd = text.search(/\r\n|\n|\r/);
  const line = lineEnd < 0 ? text : text.slice(0, lineEnd);
  const queryStart = line.search(/[?#]/);
  const pathPart = queryStart < 0 ? line : line.slice(0, queryStart);
  const index = pathPart.indexOf(value);
  if (index < 0) return null;
  const next = `${line.slice(0, index)}${formatRegion(variable, value)}${line.slice(index + value.length)}`;
  return textToBytes(`${next}${text.slice(line.length)}`);
}

export function boundCookieNames(bindings: FlowBinding[]): Set<string> {
  return new Set(
    bindings.filter((binding) => binding.target.kind === "cookie").map((binding) => binding.target.key),
  );
}

export function applyBindings(
  raw: Uint8Array,
  bindings: FlowBinding[],
  variables: VariableMap,
  randomValues: ReadonlyMap<string, string> = new Map(),
): Uint8Array {
  if (!bindings.length) return raw;
  const environment: EnvironmentVariable[] = bindings.map((binding) => {
    const value = binding.source === "random"
      ? randomValues.get(binding.id)
      : variables.get(binding.variable);
    if (value === undefined) {
      throw new Error(
        binding.source === "random"
          ? "A random binding has no value"
          : `Variable "${binding.variable}" has no value yet`,
      );
    }
    const asJsonString = binding.target.kind === "jsonField" && binding.filter === "json";
    const rendered = renderTemplate(
      binding.template,
      asJsonString ? value : applyFilter(value, binding.filter),
    );
    return {
      id: binding.id,
      kind: binding.target.kind,
      key: binding.target.kind === "host" ? "Host" : binding.target.key,
      value: asJsonString ? JSON.stringify(rendered) : rendered,
      enabled: true,
    };
  });
  return applyReplayEnvironment(raw, environment);
}
