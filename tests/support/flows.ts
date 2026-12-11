import { mock } from "node:test";

import type { FlowDeps, SendResult } from "$lib/flows/engine";
import { parseResponse, type ParsedResponse } from "$lib/flows/http-response";
import { bytesToText, createFlow, createRequestStep, textToBytes } from "$lib/flows/model";
import type { FlowDoc, FlowSettings, FlowStep, IdentityInjectionDescriptor } from "$lib/types";

export const FIXED_NOW = Date.UTC(2025, 0, 1);

const REASONS: Record<number, string> = {
  200: "OK",
  201: "Created",
  302: "Found",
  401: "Unauthorized",
  403: "Forbidden",
  404: "Not Found",
  500: "Internal Server Error",
};

export function rawRequest(head: string[], body = ""): Uint8Array {
  return textToBytes(`${head.join("\r\n")}\r\n\r\n${body}`);
}

export function rawResponse(status: number, headers: string[] = [], body = ""): Uint8Array {
  const statusLine = `HTTP/1.1 ${status} ${REASONS[status] ?? ""}`.trimEnd();
  return textToBytes(`${[statusLine, ...headers].join("\r\n")}\r\n\r\n${body}`);
}

export function response(status: number, headers: string[] = [], body = ""): ParsedResponse {
  return parseResponse(rawResponse(status, headers, body));
}

export function jsonResponse(status: number, value: unknown, headers: string[] = []): Uint8Array {
  return rawResponse(status, ["Content-Type: application/json", ...headers], JSON.stringify(value));
}

export function requestStep(
  raw: Uint8Array,
  overrides: Partial<FlowStep> & { response?: Uint8Array } = {},
): FlowStep {
  const { response: sample, ...fields } = overrides;
  return { ...createRequestStep({ raw, tls: true, response: sample }), ...fields };
}

export function flowOf(steps: FlowStep[], settings: Partial<FlowSettings> = {}, id = "flow-main"): FlowDoc {
  const flow = createFlow("Main flow", id);
  flow.steps = steps;
  flow.settings = { ...flow.settings, ...settings };
  return flow;
}

export type SentRequest = {
  requestId: string;
  text: string;
  tls: boolean;
  injection: IdentityInjectionDescriptor | null;
};

export type Responder = (request: SentRequest, index: number) => Uint8Array | Promise<Uint8Array>;

export type FakeDepsOptions = {
  respond?: Responder;
  outOfScope?: readonly string[];
  flows?: readonly FlowDoc[];
  injections?: Record<string, IdentityInjectionDescriptor>;
};

/**
 * A FlowDeps double that records every request instead of sending it. Responses come from
 * `respond` (200 with an empty body by default) and hosts listed in `outOfScope` are reported
 * as outside the project scope.
 */
export function createFakeDeps(options: FakeDepsOptions = {}) {
  const sent: SentRequest[] = [];
  const outOfScope = new Set(options.outOfScope ?? []);
  const flows = new Map((options.flows ?? []).map((flow) => [flow.id, flow]));
  let counter = 0;

  const deps = {
    send: mock.fn(async (
      requestId: string,
      raw: Uint8Array,
      tls: boolean,
      injection: IdentityInjectionDescriptor | null,
    ): Promise<SendResult> => {
      const request = { requestId, text: bytesToText(raw), tls, injection };
      sent.push(request);
      const reply = options.respond ? await options.respond(request, sent.length - 1) : rawResponse(200);
      return { raw: reply, status: parseResponse(reply).status, durationMs: 1, size: reply.length };
    }),
    cancel: mock.fn(async (_requestId: string): Promise<unknown> => undefined),
    resolveInjection: mock.fn(async (identityId: string): Promise<IdentityInjectionDescriptor> => {
      const injection = options.injections?.[identityId];
      if (!injection) throw new Error(`Unknown identity ${identityId}`);
      return injection;
    }),
    loadFlow: mock.fn(async (flowId: string): Promise<FlowDoc | null> => flows.get(flowId) ?? null),
    outOfScopeHosts: mock.fn(async (hosts: string[]): Promise<string[]> => hosts.filter((host) => outOfScope.has(host))),
    saveIdentityValue: mock.fn(async (_identityId: string, _value: string): Promise<void> => undefined),
    now: () => FIXED_NOW,
    random: () => 0,
    sleep: mock.fn(async (_ms: number, _signal: AbortSignal | undefined): Promise<void> => undefined),
    newId: (prefix: string) => `${prefix}-${(counter += 1)}`,
  } satisfies FlowDeps;

  return { deps, sent };
}

export function header(requestText: string, name: string): string | null {
  const head = requestText.split(/\r?\n\r?\n/)[0] ?? "";
  for (const line of head.split(/\r?\n/).slice(1)) {
    const colon = line.indexOf(":");
    if (colon > 0 && line.slice(0, colon).trim().toLowerCase() === name.toLowerCase()) {
      return line.slice(colon + 1).trim();
    }
  }
  return null;
}

export function requestLine(requestText: string): string {
  return requestText.split(/\r?\n/)[0] ?? "";
}

export function body(requestText: string): string {
  const separator = /\r?\n\r?\n/.exec(requestText);
  return separator ? requestText.slice(separator.index + separator[0].length) : "";
}

/** Answers each request by its method and path, e.g. `"POST /login"`; other requests get a 404. */
export function routes(table: Record<string, Uint8Array>): Responder {
  return (request) => {
    const [method = "", target = ""] = requestLine(request.text).split(" ");
    const path = target.replace(/^[a-z]+:\/\/[^/]+/i, "").split("?")[0];
    return table[`${method} ${path}`] ?? rawResponse(404);
  };
}
