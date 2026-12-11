import type {
  EnvironmentVariable,
  FlowAssertion,
  FlowAssertionResult,
  FlowDoc,
  FlowExecution,
  FlowExtraction,
  FlowRunDoc,
  FlowRunStatus,
  FlowStep,
  FlowStepResult,
  IdentityInjectionDescriptor,
} from "$lib/types";
import { finalizeHttpRequestBytes } from "$lib/http-message";
import { applyReplayEnvironment } from "$lib/replay-environments";
import { applyBindings, boundCookieNames, renderRegions } from "$lib/flows/apply";
import { applyJarToRequest, createJar, storeSetCookies, type CookieJar } from "$lib/flows/cookies";
import { extractValue, jsonPathGet, jsonValueToString, parseJsonBody } from "$lib/flows/extract";
import { evaluatePreSendSource, randomFromCharset, type RandomSource } from "$lib/flows/generators";
import { headerValues, parseResponse, type ParsedResponse } from "$lib/flows/http-response";
import {
  base64ToBytes,
  bytesToBase64,
  bytesToText,
  describeRequest,
  isPreSendSource,
  MAX_FLOW_DEPTH,
  MAX_REPEAT,
  requestHostName,
  textToBytes,
} from "$lib/flows/model";

export const LIVE_BODY_LIMIT = 256 * 1024;
const VALUE_LIMIT = 4096;

export type SendResult = {
  raw: Uint8Array;
  status: number;
  durationMs: number;
  size: number;
};

export type FlowDeps = {
  send(
    requestId: string,
    raw: Uint8Array,
    tls: boolean,
    injection: IdentityInjectionDescriptor | null,
  ): Promise<SendResult>;
  cancel(requestId: string): Promise<unknown>;
  resolveInjection(identityId: string): Promise<IdentityInjectionDescriptor>;
  loadFlow(flowId: string): Promise<FlowDoc | null>;
  outOfScopeHosts(hosts: string[]): Promise<string[]>;
  saveIdentityValue(identityId: string, value: string): Promise<void>;
  now(): number;
  random: RandomSource;
  sleep(ms: number, signal: AbortSignal | undefined): Promise<void>;
  newId(prefix: string): string;
};

export type RunIdentity = { id: string; name: string };

export type RunOptions = {
  signal?: AbortSignal;
  environment: EnvironmentVariable[];
  identities?: RunIdentity[];
  onProgress?: (run: FlowRunDoc) => void;
};

type RunContext = {
  root: FlowDoc;
  deps: FlowDeps;
  options: RunOptions;
  flows: Map<string, FlowDoc>;
  jar: CookieJar;
  injection: IdentityInjectionDescriptor | null;
  execution: FlowExecution;
  scopeChecked: Map<string, boolean>;
  pending: Set<string>;
  report: () => void;
};

type SubRun = { failed: boolean; halt: boolean };

export function statusMatches(expect: string, code: number | null): boolean {
  if (code === null) return false;
  const terms = expect.split(",").map((term) => term.trim()).filter(Boolean);
  if (!terms.length) return code >= 200 && code < 300;
  return terms.some((term) => {
    const family = /^([1-5])xx$/i.exec(term);
    if (family) return Math.floor(code / 100) === Number(family[1]);
    const range = /^(\d{3})\s*-\s*(\d{3})$/.exec(term);
    if (range) return code >= Number(range[1]) && code <= Number(range[2]);
    return /^\d{3}$/.test(term) && code === Number(term);
  });
}

export function evaluateAssertion(
  assertion: FlowAssertion,
  response: ParsedResponse,
  statusCode: number | null,
): FlowAssertionResult {
  switch (assertion.type) {
    case "status": {
      const passed = statusMatches(assertion.expect, statusCode);
      return {
        label: `Status is ${assertion.expect || "2xx"}`,
        passed,
        detail: passed ? "" : `Got ${statusCode ?? "no status"}`,
      };
    }
    case "bodyContains": {
      const passed = assertion.text !== "" && response.bodyText.includes(assertion.text);
      return {
        label: `Body contains "${assertion.text}"`,
        passed,
        detail: assertion.text === "" ? "No text is set" : passed ? "" : "Text not found",
      };
    }
    case "bodyNotContains": {
      const passed = assertion.text !== "" && !response.bodyText.includes(assertion.text);
      return {
        label: `Body does not contain "${assertion.text}"`,
        passed,
        detail: assertion.text === "" ? "No text is set" : passed ? "" : "Text is present",
      };
    }
    case "headerContains": {
      const wanted = assertion.name.trim().toLowerCase();
      const values = wanted
        ? headerValues(response, wanted)
        : response.headers.map((header) => header.value);
      const passed = values.some((value) => value.includes(assertion.text));
      return {
        label: `${assertion.name || "A header"} contains "${assertion.text}"`,
        passed,
        detail: passed ? "" : values.length ? "Header does not match" : "Header not present",
      };
    }
    case "jsonEquals": {
      const parsed = parseJsonBody(response);
      if (!parsed.ok) {
        return { label: `JSON ${assertion.path} check`, passed: false, detail: "The body is not JSON" };
      }
      const found = jsonPathGet(parsed.value, assertion.path);
      if (!found.found) {
        return {
          label: assertion.value === "" ? `JSON ${assertion.path} exists` : `JSON ${assertion.path} = ${assertion.value}`,
          passed: false,
          detail: "Path not found",
        };
      }
      if (assertion.value === "") {
        return { label: `JSON ${assertion.path} exists`, passed: true, detail: "" };
      }
      const actual = jsonValueToString(found.value);
      const passed = actual === assertion.value;
      return {
        label: `JSON ${assertion.path} = ${assertion.value}`,
        passed,
        detail: passed ? "" : `Got ${clip(actual, 120)}`,
      };
    }
  }
}

function clip(value: string, limit: number): string {
  return value.length > limit ? `${value.slice(0, limit - 1)}…` : value;
}

type Preflight = { flows: Map<string, FlowDoc>; hosts: string[]; problems: string[] };

function predictHost(step: FlowStep, root: FlowDoc, environment: EnvironmentVariable[]): string {
  try {
    let raw = base64ToBytes(step.requestB64);
    if (root.settings.applyEnvironment) raw = applyReplayEnvironment(raw, environment);
    const text = bytesToText(raw);
    if (text.includes("§")) raw = textToBytes(renderRegions(text, new Map()).text);
    return requestHostName(raw);
  } catch {
    return "";
  }
}

async function preflight(
  root: FlowDoc,
  deps: FlowDeps,
  environment: EnvironmentVariable[],
): Promise<Preflight> {
  const flows = new Map<string, FlowDoc>([[root.id, root]]);
  const hosts = new Set<string>();
  const problems: string[] = [];

  const visit = async (flow: FlowDoc, chain: string[]): Promise<void> => {
    for (const step of flow.steps) {
      if (!step.enabled) continue;
      if (step.kind === "request") {
        const host = predictHost(step, root, environment);
        if (host) hosts.add(host);
        continue;
      }
      if (!step.flowId) {
        problems.push(`"${flow.name}" has a flow step without a flow selected.`);
        continue;
      }
      if (chain.includes(step.flowId)) {
        problems.push(`"${flow.name}" runs "${step.name}", which would loop back into itself.`);
        continue;
      }
      if (chain.length >= MAX_FLOW_DEPTH) {
        problems.push(`Flows are nested more than ${MAX_FLOW_DEPTH} levels deep at "${step.name}".`);
        continue;
      }
      let child = flows.get(step.flowId) ?? null;
      if (!child) {
        child = await deps.loadFlow(step.flowId);
        if (child) flows.set(step.flowId, child);
      }
      if (!child) {
        problems.push(`The flow used by "${step.name}" no longer exists.`);
        continue;
      }
      await visit(child, [...chain, step.flowId]);
    }
  };

  await visit(root, [root.id]);
  return { flows, hosts: [...hosts], problems };
}

function emptyResult(step: FlowStep, path: string[]): FlowStepResult {
  return {
    stepId: step.id,
    name: step.name,
    path,
    status: "skipped",
    statusCode: null,
    durationMs: null,
    size: null,
    requestB64: "",
    responseB64: "",
    truncated: false,
    extractions: [],
    assertions: [],
    notes: [],
    error: "",
    tls: step.tls,
  };
}

function errorMessage(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason);
}

function aborted(ctx: RunContext): boolean {
  return ctx.options.signal?.aborted === true;
}

function setVariable(variables: Map<string, string>, name: string, value: string): void {
  variables.set(name, value);
}

async function runRequestStep(
  step: FlowStep,
  path: string[],
  variables: Map<string, string>,
  ctx: RunContext,
): Promise<{ result: FlowStepResult; blocked: boolean }> {
  const { deps, root, options } = ctx;
  const result = emptyResult(step, path);
  const fail = (message: string): { result: FlowStepResult; blocked: boolean } => {
    result.status = "error";
    result.error = message;
    return { result, blocked: false };
  };

  for (const plug of step.plugs) {
    if (!isPreSendSource(plug.source)) continue;
    const value = evaluatePreSendSource(plug.source, deps.random, deps.now());
    if (value === null) continue;
    setVariable(variables, plug.variable, value);
    result.extractions.push({ variable: plug.variable, value: clip(value, VALUE_LIMIT), note: "generated" });
  }

  let raw: Uint8Array;
  try {
    raw = base64ToBytes(step.requestB64);
    if (!raw.length) return fail("The step has no request");
    if (root.settings.applyEnvironment) raw = applyReplayEnvironment(raw, options.environment);

    const text = bytesToText(raw);
    if (text.includes("§")) {
      const rendered = renderRegions(text, variables);
      raw = textToBytes(rendered.text);
      for (const name of rendered.fallbacks) {
        result.notes.push(`"${name}" had no value, so the recorded value was kept`);
      }
    }

    const randomValues = new Map<string, string>();
    for (const binding of step.bindings) {
      if (binding.source !== "random") continue;
      const value = randomFromCharset(deps.random, root.settings.randomCharset, root.settings.randomLength);
      randomValues.set(binding.id, value);
      const target = binding.target.kind === "host" ? "Host" : binding.target.key || binding.target.kind;
      result.notes.push(`Random ${target}: ${clip(value, VALUE_LIMIT)}`);
    }
    raw = applyBindings(raw, step.bindings, variables, randomValues);

    if (root.settings.cookieJar) {
      const skip = boundCookieNames(step.bindings);
      if (root.settings.applyEnvironment) {
        for (const variable of options.environment) {
          if (variable.kind === "cookie") skip.add(variable.key);
        }
      }
      const jarred = applyJarToRequest(ctx.jar, raw, step.tls, deps.now(), skip);
      raw = jarred.raw;
      if (jarred.applied.length) result.notes.push(`Cookies from earlier responses: ${jarred.applied.join(", ")}`);
    }

    raw = finalizeHttpRequestBytes(raw);
  } catch (reason) {
    return fail(errorMessage(reason));
  }

  result.requestB64 = bytesToBase64(raw.subarray(0, LIVE_BODY_LIMIT));
  result.truncated = raw.length > LIVE_BODY_LIMIT;

  const description = describeRequest(raw);
  const host = requestHostName(raw);
  if (!host) return fail("The request has no host. Add a Host header or use an absolute URL.");
  if (!root.settings.allowOutOfScope) {
    let inScope = ctx.scopeChecked.get(host);
    if (inScope === undefined) {
      try {
        inScope = (await deps.outOfScopeHosts([host])).length === 0;
      } catch (reason) {
        return fail(`Scope check failed: ${errorMessage(reason)}`);
      }
      ctx.scopeChecked.set(host, inScope);
    }
    if (!inScope) {
      result.status = "blocked";
      result.error = `${host} is outside the project scope. Add it to scope or allow out-of-scope hosts for this flow.`;
      return { result, blocked: true };
    }
  }

  const requestId = deps.newId("flowreq");
  ctx.pending.add(requestId);
  let response: ParsedResponse;
  try {
    const sent = await deps.send(requestId, raw, step.tls, step.useIdentity ? ctx.injection : null);
    result.statusCode = sent.status;
    result.durationMs = sent.durationMs;
    result.size = sent.size;
    result.responseB64 = bytesToBase64(sent.raw.subarray(0, LIVE_BODY_LIMIT));
    result.truncated = result.truncated || sent.raw.length > LIVE_BODY_LIMIT;
    response = parseResponse(sent.raw);
  } catch (reason) {
    return aborted(ctx) ? { ...fail("Cancelled"), blocked: false } : fail(errorMessage(reason));
  } finally {
    ctx.pending.delete(requestId);
  }

  if (root.settings.cookieJar) {
    storeSetCookies(ctx.jar, headerValues(response, "set-cookie"), description.host, description.path, deps.now());
  }

  const problems: string[] = [];
  for (const plug of step.plugs) {
    if (isPreSendSource(plug.source)) continue;
    const extracted = extractValue(plug.source, response);
    if (extracted.ok) {
      setVariable(variables, plug.variable, extracted.value);
      const extraction: FlowExtraction = {
        variable: plug.variable,
        value: clip(extracted.value, VALUE_LIMIT),
        note: "",
      };
      if (plug.saveToIdentityId) {
        try {
          await deps.saveIdentityValue(plug.saveToIdentityId, extracted.value);
          extraction.note = "saved to ID+ identity";
        } catch (reason) {
          extraction.note = `could not save to ID+: ${errorMessage(reason)}`;
          problems.push(`Saving "${plug.variable}" to ID+ failed: ${errorMessage(reason)}`);
        }
      }
      result.extractions.push(extraction);
    } else if (plug.required) {
      problems.push(`"${plug.variable}": ${extracted.reason}`);
      result.extractions.push({ variable: plug.variable, value: "", note: `missing: ${extracted.reason}` });
    } else {
      result.extractions.push({ variable: plug.variable, value: "", note: `optional, skipped: ${extracted.reason}` });
    }
  }

  result.assertions = step.assertions.map((assertion) =>
    evaluateAssertion(assertion, response, result.statusCode),
  );
  const failedAssertions = result.assertions.filter((assertion) => !assertion.passed);
  for (const assertion of failedAssertions) {
    problems.push(`${assertion.label}${assertion.detail ? ` (${assertion.detail})` : ""}`);
  }

  result.status = problems.length ? "failed" : "passed";
  result.error = problems.join("; ");
  return { result, blocked: false };
}

async function wait(ms: number, ctx: RunContext): Promise<void> {
  if (ms > 0 && !aborted(ctx)) await ctx.deps.sleep(ms, ctx.options.signal);
}

async function runSteps(
  flow: FlowDoc,
  path: string[],
  variables: Map<string, string>,
  chain: string[],
  ctx: RunContext,
): Promise<SubRun> {
  const outcome: SubRun = { failed: false, halt: false };
  let ran = false;

  for (let index = 0; index < flow.steps.length; index += 1) {
    const step = flow.steps[index];
    if (!step.enabled) continue;

    if (aborted(ctx)) {
      outcome.halt = true;
    }
    if (outcome.halt) {
      const skipped = emptyResult(step, path);
      skipped.status = "skipped";
      ctx.execution.steps.push(skipped);
      continue;
    }

    const repeats = step.kind === "request"
      ? Math.min(MAX_REPEAT, Math.max(1, Math.trunc(step.repeat) || 1))
      : 1;

    for (let attempt = 0; attempt < repeats; attempt += 1) {
      if (aborted(ctx)) outcome.halt = true;
      if (outcome.halt) break;

      if (ran) await wait(flow.settings.delayMs, ctx);
      if (attempt === 0) await wait(step.delayMs, ctx);
      if (aborted(ctx)) {
        outcome.halt = true;
        const skipped = emptyResult(step, path);
        skipped.status = "skipped";
        ctx.execution.steps.push(skipped);
        break;
      }
      ran = true;

      if (step.kind === "flow") {
        const child = ctx.flows.get(step.flowId);
        if (!child || chain.includes(step.flowId) || chain.length > MAX_FLOW_DEPTH) {
          const result = emptyResult(step, path);
          result.status = "error";
          result.error = child ? "This flow cannot be nested here" : "The flow no longer exists";
          ctx.execution.steps.push(result);
          outcome.failed = true;
          if (flow.settings.stopOnFailure) outcome.halt = true;
          ctx.report();
          break;
        }
        const childVariables = new Map(variables);
        const childOutcome = await runSteps(
          child,
          [...path, step.name],
          childVariables,
          [...chain, step.flowId],
          ctx,
        );
        for (const name of new Set([...step.exports, ...child.exports])) {
          const value = childVariables.get(name);
          if (value !== undefined) setVariable(variables, name, value);
        }
        if (childOutcome.failed) outcome.failed = true;
        if (aborted(ctx) || ctx.execution.status === "blocked") outcome.halt = true;
        else if (childOutcome.failed && flow.settings.stopOnFailure) outcome.halt = true;
        break;
      }

      const { result, blocked } = await runRequestStep(step, path, variables, ctx);
      if (repeats > 1) result.name = `${step.name} (${attempt + 1}/${repeats})`;
      if (aborted(ctx) && result.status === "error") result.status = "skipped";
      ctx.execution.steps.push(result);
      ctx.report();

      if (blocked) {
        ctx.execution.status = "blocked";
        ctx.execution.error = result.error;
        outcome.failed = true;
        outcome.halt = true;
        break;
      }
      if (result.status === "failed" || result.status === "error") {
        outcome.failed = true;
        if (flow.settings.stopOnFailure) {
          outcome.halt = true;
          break;
        }
      }
    }
  }
  return outcome;
}

function runStatusOf(executions: FlowExecution[]): FlowRunStatus {
  if (executions.some((execution) => execution.status === "blocked")) return "blocked";
  if (executions.some((execution) => execution.status === "cancelled")) return "cancelled";
  if (executions.some((execution) => execution.status === "failed")) return "failed";
  return "passed";
}

export function snapshotRun(run: FlowRunDoc): FlowRunDoc {
  return {
    ...run,
    executions: run.executions.map((execution) => ({
      ...execution,
      steps: execution.steps.map((step) => ({ ...step })),
      variables: { ...execution.variables },
    })),
  };
}

function newExecution(identity: RunIdentity | null): FlowExecution {
  return {
    identityId: identity?.id ?? null,
    identityName: identity?.name ?? null,
    status: "passed",
    error: "",
    steps: [],
    variables: {},
  };
}

export async function runFlow(root: FlowDoc, deps: FlowDeps, options: RunOptions): Promise<FlowRunDoc> {
  const startedAt = new Date(deps.now()).toISOString();
  const identities: (RunIdentity | null)[] = options.identities?.length ? options.identities : [null];
  const run: FlowRunDoc = {
    schemaVersion: 1,
    id: deps.newId("run"),
    flowId: root.id,
    flowName: root.name,
    startedAt,
    finishedAt: "",
    status: "passed",
    executions: identities.map(newExecution),
  };
  const report = (): void => options.onProgress?.(snapshotRun(run));
  const finish = (): FlowRunDoc => {
    run.finishedAt = new Date(deps.now()).toISOString();
    run.status = runStatusOf(run.executions);
    report();
    return run;
  };

  const plan = await preflight(root, deps, options.environment).catch(
    (reason: unknown): Preflight => ({
      flows: new Map(),
      hosts: [],
      problems: [`Could not load the flows to run: ${errorMessage(reason)}`],
    }),
  );
  if (plan.problems.length) {
    for (const execution of run.executions) {
      execution.status = "failed";
      execution.error = plan.problems.join(" ");
    }
    return finish();
  }

  if (!root.settings.allowOutOfScope && plan.hosts.length) {
    let outside: string[];
    try {
      outside = await deps.outOfScopeHosts(plan.hosts);
    } catch (reason) {
      for (const execution of run.executions) {
        execution.status = "failed";
        execution.error = `Scope check failed: ${errorMessage(reason)}`;
      }
      return finish();
    }
    if (outside.length) {
      for (const execution of run.executions) {
        execution.status = "blocked";
        execution.error = `Not run: ${outside.join(", ")} ${outside.length === 1 ? "is" : "are"} outside the project scope. Add ${outside.length === 1 ? "it" : "them"} to scope or allow out-of-scope hosts for this flow.`;
      }
      return finish();
    }
  }

  const pending = new Set<string>();
  const onAbort = (): void => {
    for (const id of pending) void deps.cancel(id).catch(() => undefined);
  };
  options.signal?.addEventListener("abort", onAbort);

  try {
    await Promise.all(
      run.executions.map(async (execution, index) => {
        const identity = identities[index];
        const variables = new Map<string, string>();
        const context: RunContext = {
          root,
          deps,
          options,
          flows: plan.flows,
          jar: createJar(),
          injection: null,
          execution,
          scopeChecked: new Map(),
          pending,
          report,
        };
        try {
          if (identity) context.injection = await deps.resolveInjection(identity.id);
          const outcome = await runSteps(root, [], variables, [root.id], context);
          if (execution.status !== "blocked") {
            execution.status = aborted(context) ? "cancelled" : outcome.failed ? "failed" : "passed";
          }
        } catch (reason) {
          execution.status = "failed";
          execution.error = errorMessage(reason);
        }
        execution.variables = Object.fromEntries(
          [...variables].map(([name, value]) => [name, clip(value, VALUE_LIMIT)]),
        );
      }),
    );
  } finally {
    options.signal?.removeEventListener("abort", onAbort);
  }
  return finish();
}

export function summarizeRun(run: FlowRunDoc): string {
  const label = run.status === "passed" ? "Passed" : run.status === "blocked" ? "Blocked" : run.status === "cancelled" ? "Cancelled" : "Failed";
  const counts = run.executions.map((execution) => {
    const ran = execution.steps.filter((step) => step.status !== "skipped");
    return `${ran.filter((step) => step.status === "passed").length}/${ran.length}`;
  });
  const who = run.executions.length > 1 ? `${run.executions.length} identities` : "";
  const steps = run.executions.length === 1 ? `${counts[0] ?? "0/0"} steps passed` : "";
  const reason = run.status === "blocked" ? (run.executions[0]?.error ?? "") : "";
  return [label, who, steps, reason ? clip(reason, 120) : ""].filter(Boolean).join(" · ");
}

function truncateBase64(value: string, limitBytes: number): { value: string; cut: boolean } {
  const limitChars = Math.floor((limitBytes * 4) / 3 / 4) * 4;
  return value.length > limitChars ? { value: value.slice(0, limitChars), cut: true } : { value, cut: false };
}

export function compactRun(run: FlowRunDoc, budgetBytes: number): FlowRunDoc {
  const limits = [32 * 1024, 8 * 1024, 2 * 1024, 0];
  let candidate = run;
  for (const limit of limits) {
    candidate = {
      ...run,
      executions: run.executions.map((execution) => ({
        ...execution,
        steps: execution.steps.map((step) => {
          const request = truncateBase64(step.requestB64, limit);
          const response = truncateBase64(step.responseB64, limit);
          return {
            ...step,
            requestB64: request.value,
            responseB64: response.value,
            truncated: step.truncated || request.cut || response.cut,
          };
        }),
      })),
    };
    if (JSON.stringify(candidate).length <= budgetBytes) return candidate;
  }
  return candidate;
}
