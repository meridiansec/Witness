import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { FLOW_ID, FLOW_RUN_ID, buildFlow, buildFlowDoc } from "$lib/demo/flow";
import { FLOW_ORDER_ID, SESSION_COOKIE } from "$lib/demo/story";
import { base64ToBytes, bytesToText, normalizeFlowDoc, validateFlow } from "$lib/flows/model";
import type { FlowStepResult } from "$lib/types";

import { demoStory, demoTraffic } from "../../support/demo";

const story = demoStory();
const traffic = demoTraffic(story);
const flow = await buildFlow(story, traffic);

function sentRequest(step: FlowStepResult): string {
  return bytesToText(base64ToBytes(step.requestB64));
}

describe("buildFlowDoc", () => {
  const doc = buildFlowDoc(story, traffic);
  const stored: unknown = JSON.parse(JSON.stringify(doc));

  test("validates with no problems once normalised", () => {
    assert.deepEqual(validateFlow(normalizeFlowDoc(stored, "fallback-id", "Fallback name")), []);
  });

  test("is unchanged by the normalisation applied when a flow is loaded", () => {
    assert.deepEqual(normalizeFlowDoc(stored, "fallback-id", "Fallback name"), doc);
  });

  test("chains login, add to cart, checkout and reading the order", () => {
    assert.deepEqual(doc.steps.map((step) => step.name), ["Log in", "Add to cart", "Checkout", "Read order"]);
  });

  test("sets a per-request delay on add to cart", () => {
    assert.equal(doc.steps[1].delayMs, 250);
    assert.equal(doc.steps[1].repeat, 1);
  });

  test("extracts the token and the session cookie at login", () => {
    assert.deepEqual(doc.steps[0].plugs.map((plug) => plug.source), [
      { type: "json", path: "token" },
      { type: "setCookie", name: SESSION_COOKIE },
    ]);
  });

  test("binds the extracted token into the Authorization header of every later step", () => {
    for (const step of doc.steps.slice(1)) {
      const binding = step.bindings.find((candidate) => candidate.target.key === "Authorization");

      assert.equal(binding?.variable, "token", step.name);
      assert.equal(binding?.template, "Bearer {value}", step.name);
    }
  });

  test("expects checkout to answer 201", () => {
    assert.deepEqual(
      doc.steps[2].assertions.map((assertion) => assertion.type === "status" ? assertion.expect : null),
      ["201"],
    );
  });

  test("keeps a sample response for every step", () => {
    for (const step of doc.steps) assert.ok(step.sampleResponseB64, step.name);
  });

  test("gives steps, plugs, bindings and assertions unique ids", () => {
    const ids = doc.steps.flatMap((step) => [
      step.id,
      ...step.plugs.map((plug) => plug.id),
      ...step.bindings.map((binding) => binding.id),
      ...step.assertions.map((assertion) => assertion.id),
    ]);

    assert.equal(new Set(ids).size, ids.length);
  });
});

describe("buildFlow", () => {
  const [execution] = flow.run.executions;

  test("saves the run under the flow it belongs to", () => {
    assert.equal(flow.doc.id, FLOW_ID);
    assert.equal(flow.run.flowId, FLOW_ID);
    assert.equal(flow.run.id, FLOW_RUN_ID);
  });

  test("passes the run", () => {
    assert.equal(flow.run.status, "passed");
    assert.equal(flow.runSummary, "Passed · 4/4 steps passed");
  });

  test("passes every step with every assertion holding", () => {
    for (const step of execution.steps) {
      assert.equal(step.status, "passed", step.name);
      assert.ok(step.assertions.every((assertion) => assertion.passed), step.name);
    }
  });

  test("records one result per step of the flow", () => {
    assert.deepEqual(execution.steps.map((step) => step.stepId), flow.doc.steps.map((step) => step.id));
  });

  test("sends later steps with the token extracted at login, not the recorded one", () => {
    const token = execution.variables.token;

    assert.notEqual(token, story.accounts.alice.token);
    for (const step of execution.steps.slice(1)) {
      assert.ok(sentRequest(step).includes(`Authorization: Bearer ${token}\n`), step.name);
    }
  });

  test("reads back the order that checkout created", () => {
    assert.equal(execution.variables.order_id, String(FLOW_ORDER_ID));
    assert.ok(sentRequest(execution.steps[3]).startsWith(`GET /v1/orders/${FLOW_ORDER_ID} HTTP/1.1\n`));
  });

  test("finishes after it starts, inside the time before the project was opened", () => {
    assert.ok(flow.run.finishedAt > flow.run.startedAt);
    assert.ok(Date.parse(flow.run.finishedAt) < story.now.getTime());
  });
});
