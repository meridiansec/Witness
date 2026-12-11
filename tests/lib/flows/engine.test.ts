import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { compactRun, evaluateAssertion, runFlow, statusMatches, summarizeRun } from "$lib/flows/engine";
import { createAssertion, createBinding, createFlowStep, createPlug, MAX_FLOW_DEPTH } from "$lib/flows/model";
import type {
  EnvironmentVariable,
  FlowAssertion,
  FlowDoc,
  FlowRunDoc,
  FlowStep,
  FlowStepResult,
  IdentityInjectionDescriptor,
} from "$lib/types";

import {
  createFakeDeps,
  flowOf,
  header,
  jsonResponse,
  rawRequest,
  rawResponse,
  requestLine,
  requestStep,
  response,
  routes,
} from "../../support/flows";

const ACCESS_TOKEN = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiI0MiJ9.c2lnbmF0dXJl";

const loginRequest = rawRequest(
  ["POST /login HTTP/1.1", "Host: example.com", "Content-Type: application/json"],
  '{"username":"alice","password":"correct-horse"}',
);
const profileRequest = rawRequest(["GET /api/profile HTTP/1.1", "Host: example.com"]);
const ordersRequest = rawRequest(["GET /api/orders HTTP/1.1", "Host: example.com"]);

const loginResponse = jsonResponse(200, { token: ACCESS_TOKEN, userId: 42 }, ["Set-Cookie: session=s-1f9a; Path=/"]);

function loginStep(overrides: Partial<FlowStep> = {}): FlowStep {
  return requestStep(loginRequest, {
    name: "Log in",
    plugs: [createPlug("token", { type: "json", path: "token" })],
    ...overrides,
  });
}

function bearer(variable: string) {
  const binding = createBinding(variable, "header", "Authorization");
  binding.template = "Bearer {value}";
  return binding;
}

function statusAssertion(expect: string): FlowAssertion {
  return { ...createAssertion("status"), expect } as FlowAssertion;
}

function stepStatuses(run: FlowRunDoc): FlowStepResult["status"][] {
  return run.executions[0].steps.map((step) => step.status);
}

const noEnvironment: EnvironmentVariable[] = [];

describe("statusMatches", () => {
  const cases = [
    { name: "an exact code", expect: "201", code: 201, matches: true },
    { name: "a different code", expect: "201", code: 200, matches: false },
    { name: "a status family", expect: "4xx", code: 403, matches: true },
    { name: "an inclusive range end", expect: "300-399", code: 399, matches: true },
    { name: "a code past the range", expect: "300-399", code: 400, matches: false },
    { name: "any term of a list", expect: "200, 204", code: 204, matches: true },
    { name: "a blank expectation as 2xx", expect: " ", code: 204, matches: true },
    { name: "a malformed term", expect: "20x", code: 200, matches: false },
    { name: "a missing status", expect: "2xx", code: null, matches: false },
  ];

  for (const { name, expect, code, matches } of cases) {
    test(`${matches ? "matches" : "does not match"} ${name}`, () => {
      assert.equal(statusMatches(expect, code), matches);
    });
  }
});

describe("evaluateAssertion", () => {
  const profile = response(200, ["Content-Type: application/json", "Cache-Control: no-store"], '{"user":{"id":42,"role":"admin"}}');

  function check(assertion: Record<string, unknown>) {
    return evaluateAssertion({ id: "assert-1", ...assertion } as FlowAssertion, profile, profile.status);
  }

  test("passes a body check when the text is present", () => {
    assert.equal(check({ type: "bodyContains", text: '"role":"admin"' }).passed, true);
  });

  test("fails body checks that have no text set", () => {
    assert.equal(check({ type: "bodyContains", text: "" }).passed, false);
    assert.equal(check({ type: "bodyNotContains", text: "" }).passed, false);
  });

  test("fails a negative body check when the text is present", () => {
    assert.equal(check({ type: "bodyNotContains", text: "admin" }).passed, false);
  });

  test("matches a header name regardless of case", () => {
    assert.equal(check({ type: "headerContains", name: "cache-control", text: "no-store" }).passed, true);
  });

  test("searches every header when no header name is set", () => {
    assert.equal(check({ type: "headerContains", name: "", text: "no-store" }).passed, true);
  });

  test("compares a JSON value by its text", () => {
    assert.equal(check({ type: "jsonEquals", path: "user.id", value: "42" }).passed, true);
  });

  test("checks only that a JSON path exists when no value is set", () => {
    assert.equal(check({ type: "jsonEquals", path: "user.role", value: "" }).passed, true);
    assert.equal(check({ type: "jsonEquals", path: "user.email", value: "" }).passed, false);
  });

  test("fails a JSON check when the body is not JSON", () => {
    const page = response(200, ["Content-Type: text/html"], "<html></html>");

    const result = evaluateAssertion({ id: "assert-1", type: "jsonEquals", path: "user.id", value: "42" }, page, 200);

    assert.equal(result.passed, false);
  });
});

describe("runFlow", () => {
  describe("passing values between steps", () => {
    test("sends a value extracted from one response in a later request", async () => {
      const flow = flowOf([loginStep(), requestStep(profileRequest, { bindings: [bearer("token")] })]);
      const { deps, sent } = createFakeDeps({ respond: routes({ "POST /login": loginResponse }) });

      await runFlow(flow, deps, { environment: noEnvironment });

      assert.equal(header(sent[1].text, "Authorization"), `Bearer ${ACCESS_TOKEN}`);
    });

    test("fills a marked region with a variable from an earlier step", async () => {
      const ordersForUser = rawRequest(["GET /api/users/§userId|7§/orders HTTP/1.1", "Host: example.com"]);
      const flow = flowOf([
        loginStep({ plugs: [createPlug("userId", { type: "json", path: "userId" })] }),
        requestStep(ordersForUser),
      ]);
      const { deps, sent } = createFakeDeps({ respond: routes({ "POST /login": loginResponse }) });

      await runFlow(flow, deps, { environment: noEnvironment });

      assert.equal(requestLine(sent[1].text), "GET /api/users/42/orders HTTP/1.1");
    });

    test("keeps the recorded value of a region whose variable has no value", async () => {
      const ordersForUser = rawRequest(["GET /api/users/§userId|7§/orders HTTP/1.1", "Host: example.com"]);
      const { deps, sent } = createFakeDeps();

      const run = await runFlow(flowOf([requestStep(ordersForUser)]), deps, { environment: noEnvironment });

      assert.equal(requestLine(sent[0].text), "GET /api/users/7/orders HTTP/1.1");
      assert.equal(run.executions[0].steps[0].notes.length, 1);
    });

    test("fails a step without sending it when a region has no value to use", async () => {
      const ordersForUser = rawRequest(["GET /api/users/§userId§/orders HTTP/1.1", "Host: example.com"]);
      const { deps, sent } = createFakeDeps();

      const run = await runFlow(flowOf([requestStep(ordersForUser)]), deps, { environment: noEnvironment });

      assert.deepEqual(stepStatuses(run), ["error"]);
      assert.equal(sent.length, 0);
    });

    test("makes a constant value available to the request of the same step", async () => {
      const signup = rawRequest(["POST /signup?ref=§ref§ HTTP/1.1", "Host: example.com"]);
      const step = requestStep(signup, { plugs: [createPlug("ref", { type: "constant", value: "partner-program" })] });
      const { deps, sent } = createFakeDeps();

      await runFlow(flowOf([step]), deps, { environment: noEnvironment });

      assert.equal(requestLine(sent[0].text), "POST /signup?ref=partner-program HTTP/1.1");
    });

    test("sends cookies set by an earlier response to later requests on the same host", async () => {
      const flow = flowOf([loginStep(), requestStep(profileRequest)]);
      const { deps, sent } = createFakeDeps({ respond: routes({ "POST /login": loginResponse }) });

      await runFlow(flow, deps, { environment: noEnvironment });

      assert.equal(header(sent[1].text, "Cookie"), "session=s-1f9a");
    });

    test("does not carry cookies between steps when the cookie jar is off", async () => {
      const flow = flowOf([loginStep(), requestStep(profileRequest)], { cookieJar: false });
      const { deps, sent } = createFakeDeps({ respond: routes({ "POST /login": loginResponse }) });

      await runFlow(flow, deps, { environment: noEnvironment });

      assert.equal(header(sent[1].text, "Cookie"), null);
    });

    test("lets an environment cookie take precedence over the cookie jar", async () => {
      const environment: EnvironmentVariable[] = [
        { id: "env-1", kind: "cookie", key: "session", value: "s-from-environment", enabled: true },
      ];
      const flow = flowOf([loginStep(), requestStep(profileRequest)]);
      const { deps, sent } = createFakeDeps({ respond: routes({ "POST /login": loginResponse }) });

      await runFlow(flow, deps, { environment });

      assert.equal(header(sent[1].text, "Cookie"), "session=s-from-environment");
    });
  });

  describe("environment", () => {
    const apiKey: EnvironmentVariable = { id: "env-1", kind: "header", key: "X-Api-Key", value: "staging-key", enabled: true };

    test("applies the active environment to each request", async () => {
      const { deps, sent } = createFakeDeps();

      await runFlow(flowOf([requestStep(profileRequest)]), deps, { environment: [apiKey] });

      assert.equal(header(sent[0].text, "X-Api-Key"), "staging-key");
    });

    test("leaves requests unchanged when the flow does not apply the environment", async () => {
      const { deps, sent } = createFakeDeps();

      await runFlow(flowOf([requestStep(profileRequest)], { applyEnvironment: false }), deps, { environment: [apiKey] });

      assert.equal(header(sent[0].text, "X-Api-Key"), null);
    });
  });

  describe("scope", () => {
    const adminRequest = rawRequest(["GET /admin HTTP/1.1", "Host: admin.example.com"]);

    test("blocks the whole run before sending when any host is out of scope", async () => {
      const flow = flowOf([requestStep(profileRequest), requestStep(adminRequest)]);
      const { deps, sent } = createFakeDeps({ outOfScope: ["admin.example.com"] });

      const run = await runFlow(flow, deps, { environment: noEnvironment });

      assert.equal(run.status, "blocked");
      assert.equal(sent.length, 0);
    });

    test("skips the scope check when the flow allows out-of-scope hosts", async () => {
      const flow = flowOf([requestStep(adminRequest)], { allowOutOfScope: true });
      const { deps, sent } = createFakeDeps({ outOfScope: ["admin.example.com"] });

      await runFlow(flow, deps, { environment: noEnvironment });

      assert.equal(deps.outOfScopeHosts.mock.callCount(), 0);
      assert.equal(sent.length, 1);
    });

    test("blocks a step whose binding moves it to an out-of-scope host", async () => {
      const discovery = jsonResponse(200, { apiHost: "admin.example.com" });
      const flow = flowOf([
        requestStep(loginRequest, { plugs: [createPlug("apiHost", { type: "json", path: "apiHost" })] }),
        requestStep(profileRequest, { bindings: [createBinding("apiHost", "host", "Host")] }),
      ]);
      const { deps, sent } = createFakeDeps({ respond: () => discovery, outOfScope: ["admin.example.com"] });

      const run = await runFlow(flow, deps, { environment: noEnvironment });

      assert.equal(run.status, "blocked");
      assert.deepEqual(sent.map((request) => header(request.text, "Host")), ["example.com"]);
    });

    test("fails the run without sending when the scope check itself fails", async () => {
      const { deps, sent } = createFakeDeps();
      deps.outOfScopeHosts.mock.mockImplementation(async () => {
        throw new Error("project database is closed");
      });

      const run = await runFlow(flowOf([requestStep(profileRequest)]), deps, { environment: noEnvironment });

      assert.equal(run.status, "failed");
      assert.equal(sent.length, 0);
    });
  });

  describe("failures", () => {
    const unauthorized = rawResponse(401);

    test("skips the remaining steps after a failure when the flow stops on failure", async () => {
      const flow = flowOf([
        loginStep({ assertions: [statusAssertion("2xx")] }),
        requestStep(profileRequest),
      ]);
      const { deps, sent } = createFakeDeps({ respond: () => unauthorized });

      const run = await runFlow(flow, deps, { environment: noEnvironment });

      assert.deepEqual(stepStatuses(run), ["failed", "skipped"]);
      assert.equal(sent.length, 1);
    });

    test("runs the remaining steps after a failure when the flow continues on failure", async () => {
      const flow = flowOf(
        [loginStep({ assertions: [statusAssertion("2xx")] }), requestStep(profileRequest)],
        { stopOnFailure: false },
      );
      const { deps } = createFakeDeps({ respond: () => unauthorized });

      const run = await runFlow(flow, deps, { environment: noEnvironment });

      assert.deepEqual(stepStatuses(run), ["failed", "passed"]);
      assert.equal(run.status, "failed");
    });

    test("fails a step when a required value cannot be extracted", async () => {
      const { deps } = createFakeDeps({ respond: () => jsonResponse(200, { error: "locked" }) });

      const run = await runFlow(flowOf([loginStep()]), deps, { environment: noEnvironment });

      assert.deepEqual(stepStatuses(run), ["failed"]);
    });

    test("passes a step when an optional value cannot be extracted", async () => {
      const optional = { ...createPlug("token", { type: "json", path: "token" }), required: false };
      const { deps } = createFakeDeps({ respond: () => jsonResponse(200, { error: "locked" }) });

      const run = await runFlow(flowOf([loginStep({ plugs: [optional] })]), deps, { environment: noEnvironment });

      assert.deepEqual(stepStatuses(run), ["passed"]);
    });

    test("records a send failure as a step error", async () => {
      const { deps } = createFakeDeps({
        respond: () => {
          throw new Error("connection refused");
        },
      });

      const run = await runFlow(flowOf([requestStep(profileRequest)]), deps, { environment: noEnvironment });

      assert.equal(run.executions[0].steps[0].status, "error");
      assert.equal(run.executions[0].steps[0].error, "connection refused");
    });
  });

  describe("ID+ identities", () => {
    const injections: Record<string, IdentityInjectionDescriptor> = {
      "identity-admin": { injectionType: "header", injectionKey: "Authorization", authValue: "Bearer admin-token" },
      "identity-viewer": { injectionType: "header", injectionKey: "Authorization", authValue: "Bearer viewer-token" },
    };
    const identities = [
      { id: "identity-admin", name: "Admin" },
      { id: "identity-viewer", name: "Viewer" },
    ];

    test("runs the flow once per identity with that identity's credentials", async () => {
      const { deps, sent } = createFakeDeps({ injections });

      await runFlow(flowOf([requestStep(profileRequest)]), deps, { environment: noEnvironment, identities });

      assert.deepEqual(
        sent.map((request) => request.injection?.authValue).sort(),
        ["Bearer admin-token", "Bearer viewer-token"],
      );
    });

    test("keeps each identity's variables separate", async () => {
      const respond = (request: { injection: IdentityInjectionDescriptor | null }) =>
        jsonResponse(200, { token: request.injection?.authValue === "Bearer admin-token" ? "admin-session" : "viewer-session" });
      const { deps } = createFakeDeps({ injections, respond });

      const run = await runFlow(flowOf([loginStep()]), deps, { environment: noEnvironment, identities });

      assert.deepEqual(run.executions.map((execution) => execution.variables.token), ["admin-session", "viewer-session"]);
    });

    test("sends a step without credentials when it does not use the identity", async () => {
      const { deps, sent } = createFakeDeps({ injections });

      await runFlow(flowOf([requestStep(profileRequest, { useIdentity: false })]), deps, {
        environment: noEnvironment,
        identities: identities.slice(0, 1),
      });

      assert.equal(sent[0].injection, null);
    });

    test("saves an extracted value to the chosen identity", async () => {
      const plug = { ...createPlug("token", { type: "json", path: "token" }), saveToIdentityId: "identity-admin" };
      const { deps } = createFakeDeps({ respond: () => loginResponse });

      await runFlow(flowOf([loginStep({ plugs: [plug] })]), deps, { environment: noEnvironment });

      assert.deepEqual(deps.saveIdentityValue.mock.calls.map((call) => call.arguments), [["identity-admin", ACCESS_TOKEN]]);
    });

    test("fails the step when saving to the identity fails", async () => {
      const plug = { ...createPlug("token", { type: "json", path: "token" }), saveToIdentityId: "identity-deleted" };
      const { deps } = createFakeDeps({ respond: () => loginResponse });
      deps.saveIdentityValue.mock.mockImplementation(async () => {
        throw new Error("The ID+ identity no longer exists");
      });

      const run = await runFlow(flowOf([loginStep({ plugs: [plug] })]), deps, { environment: noEnvironment });

      assert.deepEqual(stepStatuses(run), ["failed"]);
    });
  });

  describe("nested flows", () => {
    function childFlow(id: string, steps: FlowStep[], exports: string[] = []): FlowDoc {
      return { ...flowOf(steps, {}, id), name: `Flow ${id}`, exports };
    }

    function runChild(flowId: string, exports: string[] = []): FlowStep {
      return { ...createFlowStep(flowId, `Run ${flowId}`), exports };
    }

    test("returns only exported variables to the calling flow", async () => {
      const login = childFlow("flow-login", [
        loginStep({
          plugs: [createPlug("token", { type: "json", path: "token" }), createPlug("userId", { type: "json", path: "userId" })],
        }),
      ]);
      const { deps } = createFakeDeps({ flows: [login], respond: () => loginResponse });

      const run = await runFlow(flowOf([runChild("flow-login", ["token"])]), deps, { environment: noEnvironment });

      assert.deepEqual(Object.keys(run.executions[0].variables), ["token"]);
    });

    test("returns variables the nested flow exports itself", async () => {
      const login = childFlow("flow-login", [loginStep()], ["token"]);
      const { deps } = createFakeDeps({ flows: [login], respond: () => loginResponse });

      const run = await runFlow(flowOf([runChild("flow-login")]), deps, { environment: noEnvironment });

      assert.equal(run.executions[0].variables.token, ACCESS_TOKEN);
    });

    test("rejects a flow that runs itself before sending anything", async () => {
      const flow = flowOf([requestStep(profileRequest), runChild("flow-main")], {}, "flow-main");
      const { deps, sent } = createFakeDeps();

      const run = await runFlow(flow, deps, { environment: noEnvironment });

      assert.equal(run.status, "failed");
      assert.equal(sent.length, 0);
    });

    test("rejects two flows that run each other", async () => {
      const other = childFlow("flow-other", [runChild("flow-main")]);
      const { deps, sent } = createFakeDeps({ flows: [other] });

      const run = await runFlow(flowOf([runChild("flow-other")]), deps, { environment: noEnvironment });

      assert.equal(run.status, "failed");
      assert.equal(sent.length, 0);
    });

    function nestedChain(levels: number): { root: FlowDoc; flows: FlowDoc[] } {
      const flows: FlowDoc[] = [];
      let innermost = childFlow(`flow-${levels}`, [requestStep(profileRequest)]);
      flows.push(innermost);
      for (let level = levels - 1; level >= 1; level -= 1) {
        innermost = childFlow(`flow-${level}`, [runChild(innermost.id)]);
        flows.push(innermost);
      }
      return { root: flowOf([runChild("flow-1")]), flows };
    }

    test(`runs flows nested ${MAX_FLOW_DEPTH - 1} levels below the root`, async () => {
      const { root, flows } = nestedChain(MAX_FLOW_DEPTH - 1);
      const { deps, sent } = createFakeDeps({ flows });

      const run = await runFlow(root, deps, { environment: noEnvironment });

      assert.equal(run.status, "passed");
      assert.equal(sent.length, 1);
    });

    test(`rejects flows nested ${MAX_FLOW_DEPTH} levels below the root`, async () => {
      const { root, flows } = nestedChain(MAX_FLOW_DEPTH);
      const { deps, sent } = createFakeDeps({ flows });

      const run = await runFlow(root, deps, { environment: noEnvironment });

      assert.equal(run.status, "failed");
      assert.equal(sent.length, 0);
    });

    test("fails before sending when a nested flow no longer exists", async () => {
      const { deps, sent } = createFakeDeps();

      const run = await runFlow(flowOf([requestStep(profileRequest), runChild("flow-deleted")]), deps, {
        environment: noEnvironment,
      });

      assert.equal(run.status, "failed");
      assert.equal(sent.length, 0);
    });
  });

  describe("timing and cancellation", () => {
    test("repeats a step the configured number of times", async () => {
      const { deps, sent } = createFakeDeps();

      const run = await runFlow(flowOf([requestStep(profileRequest, { name: "Poll", repeat: 3 })]), deps, {
        environment: noEnvironment,
      });

      assert.equal(sent.length, 3);
      assert.deepEqual(run.executions[0].steps.map((step) => step.name), ["Poll (1/3)", "Poll (2/3)", "Poll (3/3)"]);
    });

    test("waits the flow delay between requests and the step delay before its first attempt", async () => {
      const flow = flowOf(
        [requestStep(profileRequest), requestStep(ordersRequest, { delayMs: 500, repeat: 2 })],
        { delayMs: 100 },
      );
      const { deps } = createFakeDeps();

      await runFlow(flow, deps, { environment: noEnvironment });

      assert.deepEqual(deps.sleep.mock.calls.map((call) => call.arguments[0]), [100, 500, 100]);
    });

    test("cancels the request in flight and skips the remaining steps when aborted", async () => {
      const controller = new AbortController();
      const { deps, sent } = createFakeDeps({
        respond: () => {
          controller.abort();
          throw new Error("request cancelled");
        },
      });

      const run = await runFlow(flowOf([requestStep(profileRequest), requestStep(ordersRequest)]), deps, {
        environment: noEnvironment,
        signal: controller.signal,
      });

      assert.equal(run.status, "cancelled");
      assert.deepEqual(deps.cancel.mock.calls.map((call) => call.arguments[0]), [sent[0].requestId]);
      assert.deepEqual(stepStatuses(run), ["skipped", "skipped"]);
    });

    test("reports progress as snapshots that later steps do not change", async () => {
      const snapshots: FlowRunDoc[] = [];
      const { deps } = createFakeDeps();

      await runFlow(flowOf([requestStep(profileRequest), requestStep(ordersRequest)]), deps, {
        environment: noEnvironment,
        onProgress: (run) => snapshots.push(run),
      });

      assert.equal(snapshots[0].executions[0].steps.length, 1);
    });
  });
});

describe("summarizeRun", () => {
  async function completedRun(respond: () => Uint8Array, identities?: { id: string; name: string }[]) {
    const injection: IdentityInjectionDescriptor = { injectionType: "header", injectionKey: "Authorization", authValue: "Bearer t" };
    const { deps } = createFakeDeps({ respond, injections: { "identity-a": injection, "identity-b": injection } });
    const flow = flowOf([loginStep({ assertions: [statusAssertion("2xx")] }), requestStep(profileRequest)], { stopOnFailure: false });
    return runFlow(flow, deps, { environment: noEnvironment, identities });
  }

  test("counts the steps that passed out of the steps that ran", async () => {
    const run = await completedRun(() => rawResponse(401));

    assert.equal(summarizeRun(run), "Failed · 1/2 steps passed");
  });

  test("names the number of identities when the flow ran for several", async () => {
    const run = await completedRun(() => loginResponse, [
      { id: "identity-a", name: "Admin" },
      { id: "identity-b", name: "Viewer" },
    ]);

    assert.equal(summarizeRun(run), "Passed · 2 identities");
  });

  test("includes the reason a run was blocked", async () => {
    const { deps } = createFakeDeps({ outOfScope: ["example.com"] });
    const run = await runFlow(flowOf([requestStep(profileRequest)]), deps, { environment: noEnvironment });

    assert.match(summarizeRun(run), /^Blocked · .*example\.com/);
  });
});

describe("compactRun", () => {
  async function runWithBody(bodySize: number) {
    const { deps } = createFakeDeps({ respond: () => rawResponse(200, [], "x".repeat(bodySize)) });
    return runFlow(flowOf([requestStep(profileRequest)]), deps, { environment: noEnvironment });
  }

  test("returns a run that already fits the budget unchanged", async () => {
    const run = await runWithBody(1024);

    const compacted = compactRun(run, JSON.stringify(run).length);

    assert.deepEqual(compacted, run);
  });

  test("shortens stored bodies until the run fits the budget", async () => {
    const run = await runWithBody(64 * 1024);
    const budget = 16 * 1024;

    const compacted = compactRun(run, budget);

    assert.ok(JSON.stringify(compacted).length <= budget);
    assert.equal(compacted.executions[0].steps[0].truncated, true);
  });
});
