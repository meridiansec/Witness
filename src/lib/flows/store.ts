import { commands } from "$lib/api";
import type {
  FlowDoc,
  FlowRunDoc,
  FlowRunSummary,
  FlowStep,
  FlowSummary,
  HistoryEntry,
} from "$lib/types";
import { compactRun, summarizeRun, type FlowDeps } from "$lib/flows/engine";
import { secureRandom } from "$lib/flows/generators";
import {
  createFlow,
  createRequestStep,
  MAX_FLOW_STEPS,
  newId,
  normalizeFlowDoc,
} from "$lib/flows/model";

export const RUN_DOC_BUDGET = 12_000_000;

export async function loadFlowDoc(id: string): Promise<FlowDoc | null> {
  const record = await commands.flowsGet(id);
  return record ? normalizeFlowDoc(record.doc, record.id, record.name) : null;
}

export async function saveFlowDoc(doc: FlowDoc): Promise<FlowSummary> {
  return commands.flowsSave(doc.id, doc.name, doc.description, doc);
}

export async function createFlowWithSteps(name: string, steps: FlowStep[]): Promise<FlowSummary> {
  const flow = createFlow(name.trim() || "New flow");
  flow.steps = steps.slice(0, MAX_FLOW_STEPS);
  return saveFlowDoc(flow);
}

export type AddStepsResult = { summary: FlowSummary; added: number; dropped: number };

export async function addStepsToFlow(flowId: string, steps: FlowStep[]): Promise<AddStepsResult> {
  const flow = await loadFlowDoc(flowId);
  if (!flow) throw new Error("That flow no longer exists");
  const room = Math.max(0, MAX_FLOW_STEPS - flow.steps.length);
  const accepted = steps.slice(0, room);
  flow.steps = [...flow.steps, ...accepted];
  const summary = await saveFlowDoc(flow);
  return { summary, added: accepted.length, dropped: steps.length - accepted.length };
}

export async function stepFromHistoryEntry(entry: HistoryEntry): Promise<FlowStep | null> {
  const detail = await commands.getHistoryDetail(entry.id);
  if (!detail) return null;
  return createRequestStep({
    raw: new Uint8Array(detail.request),
    tls: entry.url.startsWith("https://"),
    response: new Uint8Array(detail.response),
    origin: `History #${entry.sequence}`,
  });
}

export async function persistRun(run: FlowRunDoc): Promise<FlowRunSummary> {
  const doc = compactRun(run, RUN_DOC_BUDGET);
  return commands.flowsSaveRun(
    doc.id,
    doc.flowId,
    doc.startedAt,
    doc.finishedAt,
    doc.status,
    summarizeRun(doc),
    doc,
  );
}

export function createFlowDeps(): FlowDeps {
  return {
    async send(requestId, raw, tls, injection) {
      const response = await commands.sendRepeaterRequest(requestId, raw, tls, injection ?? undefined);
      return {
        raw: new Uint8Array(response.raw),
        status: response.status,
        durationMs: response.durationMs,
        size: response.size,
      };
    },
    cancel: (requestId) => commands.cancelRepeaterRequest(requestId),
    resolveInjection: (identityId) => commands.resolveIdentityInjection(identityId),
    loadFlow: loadFlowDoc,
    outOfScopeHosts: (hosts) => commands.flowsCheckScope(hosts),
    async saveIdentityValue(identityId, value) {
      const bundle = await commands.getIdentityGroups();
      const identity = bundle.identities.find((candidate) => candidate.id === identityId);
      if (!identity) throw new Error("The ID+ identity no longer exists");
      await commands.updateIdentity(identityId, {
        groupId: identity.groupId,
        name: identity.name,
        color: identity.color,
        notes: identity.notes,
        authValue: value,
      });
    },
    now: () => Date.now(),
    random: secureRandom,
    sleep: (ms, signal) =>
      new Promise<void>((resolve) => {
        if (signal?.aborted) return resolve();
        const timer = setTimeout(() => {
          signal?.removeEventListener("abort", onAbort);
          resolve();
        }, ms);
        function onAbort(): void {
          clearTimeout(timer);
          resolve();
        }
        signal?.addEventListener("abort", onAbort, { once: true });
      }),
    newId,
  };
}
