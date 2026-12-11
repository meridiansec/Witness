import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  base64ToBytes,
  bytesToBase64,
  createFlowStep,
  createPlug,
  createRequestStep,
  defaultStepName,
  describeRequest,
  hostWithoutPort,
  isValidVariableName,
  MAX_DELAY_MS,
  MAX_FLOW_STEPS,
  MAX_REPEAT,
  MAX_SAMPLE_BYTES,
  normalizeFlowDoc,
  producedVariables,
  validateFlow,
} from "$lib/flows/model";

import { flowOf, rawRequest, rawResponse, requestStep } from "../../support/flows";

const getProfile = rawRequest(["GET /api/profile?expand=roles HTTP/1.1", "Host: example.com"]);
const getProfileB64 = bytesToBase64(getProfile);

describe("isValidVariableName", () => {
  const cases = [
    { name: "letters, digits and underscores", value: "access_token2", valid: true },
    { name: "a leading underscore", value: "_csrf", valid: true },
    { name: "64 characters", value: "a".repeat(64), valid: true },
    { name: "65 characters", value: "a".repeat(65), valid: false },
    { name: "a leading digit", value: "2fa", valid: false },
    { name: "a hyphen", value: "access-token", valid: false },
    { name: "an empty name", value: "", valid: false },
  ];

  for (const { name, value, valid } of cases) {
    test(`${valid ? "accepts" : "rejects"} ${name}`, () => {
      assert.equal(isValidVariableName(value), valid);
    });
  }
});

describe("base64ToBytes", () => {
  test("restores bytes encoded by bytesToBase64", () => {
    const bytes = Uint8Array.from([0, 127, 128, 255]);

    assert.deepEqual(base64ToBytes(bytesToBase64(bytes)), bytes);
  });

  test("returns no bytes for invalid base64", () => {
    assert.equal(base64ToBytes("not base64!").length, 0);
  });
});

describe("describeRequest", () => {
  test("reads the method, host and path of an origin-form request", () => {
    const description = describeRequest(rawRequest(["post /login HTTP/1.1", "Host: example.com"]));

    assert.deepEqual(description, { method: "POST", target: "/login", host: "example.com", path: "/login" });
  });

  test("takes the host from an absolute-form target over the Host header", () => {
    const description = describeRequest(rawRequest(["GET https://api.example.com/v1/users HTTP/1.1", "Host: example.com"]));

    assert.equal(description.host, "api.example.com");
    assert.equal(description.path, "/v1/users");
  });

  test("does not read a Host header from the body", () => {
    const description = describeRequest(rawRequest(["POST /notes HTTP/1.1"], "Host: other.example.com"));

    assert.equal(description.host, "");
  });
});

describe("hostWithoutPort", () => {
  const cases = [
    { name: "a port", host: "example.com:8443", expected: "example.com" },
    { name: "upper case letters", host: "API.Example.com", expected: "api.example.com" },
    { name: "a bracketed IPv6 address with a port", host: "[2001:db8::1]:443", expected: "2001:db8::1" },
    { name: "a bare IPv6 address", host: "2001:db8::1", expected: "2001:db8::1" },
  ];

  for (const { name, host, expected } of cases) {
    test(`normalizes a host with ${name}`, () => {
      assert.equal(hostWithoutPort(host), expected);
    });
  }
});

describe("defaultStepName", () => {
  test("names a step after its method and path without the query", () => {
    assert.equal(defaultStepName(getProfile), "GET /api/profile");
  });

  test("shortens names longer than 60 characters", () => {
    const longPath = `/${"segment/".repeat(10)}`;

    const name = defaultStepName(rawRequest([`GET ${longPath} HTTP/1.1`, "Host: example.com"]));

    assert.equal(name.length, 60);
    assert.ok(name.endsWith("…"));
  });
});

describe("createRequestStep", () => {
  test("keeps at most MAX_SAMPLE_BYTES of the sample response", () => {
    const large = rawResponse(200, [], "x".repeat(MAX_SAMPLE_BYTES));

    const step = createRequestStep({ raw: getProfile, tls: true, response: large });

    assert.equal(base64ToBytes(step.sampleResponseB64).length, MAX_SAMPLE_BYTES);
  });

  test("uses the default name when the given name is blank", () => {
    const step = createRequestStep({ raw: getProfile, tls: true, name: "  " });

    assert.equal(step.name, "GET /api/profile");
  });
});

describe("producedVariables", () => {
  test("lists each plugged variable once, in step order, up to the given step", () => {
    const login = requestStep(getProfile, {
      plugs: [createPlug("token", { type: "json", path: "token" }), createPlug("userId", { type: "json", path: "id" })],
    });
    const refresh = requestStep(getProfile, { plugs: [createPlug("token", { type: "json", path: "token" })] });
    const logout = requestStep(getProfile, { plugs: [createPlug("logoutAt", { type: "header", name: "Date" })] });
    const flow = flowOf([login, refresh, logout]);

    assert.deepEqual(producedVariables(flow, 2), ["token", "userId"]);
  });
});

describe("normalizeFlowDoc", () => {
  test("uses the fallback id and name when the document has none", () => {
    const flow = normalizeFlowDoc({ name: "   " }, "flow-7", "Login flow");

    assert.equal(flow.id, "flow-7");
    assert.equal(flow.name, "Login flow");
  });

  test("returns an empty flow with default settings for a value that is not an object", () => {
    const flow = normalizeFlowDoc("corrupted", "flow-7", "Login flow");

    assert.deepEqual(flow.steps, []);
    assert.equal(flow.settings.allowOutOfScope, false);
  });

  test("keeps at most MAX_FLOW_STEPS steps", () => {
    const steps = Array.from({ length: MAX_FLOW_STEPS + 1 }, () => ({ kind: "request" }));

    assert.equal(normalizeFlowDoc({ steps }, "flow-7", "Flow").steps.length, MAX_FLOW_STEPS);
  });

  test("clamps step delays and repeats to their allowed ranges", () => {
    const flow = normalizeFlowDoc(
      { steps: [{ delayMs: MAX_DELAY_MS + 1, repeat: 0 }, { delayMs: -5, repeat: MAX_REPEAT + 1 }] },
      "flow-7",
      "Flow",
    );

    assert.deepEqual(flow.steps.map((step) => [step.delayMs, step.repeat]), [[MAX_DELAY_MS, 1], [0, MAX_REPEAT]]);
  });

  test("keeps only the case, multiline, dotAll and unicode regex flags", () => {
    const flow = normalizeFlowDoc(
      { steps: [{ plugs: [{ variable: "token", source: { type: "regex", pattern: "t=(\\w+)", flags: "gimsuy" } }] }] },
      "flow-7",
      "Flow",
    );

    const source = flow.steps[0]?.plugs[0]?.source;
    assert.equal(source?.type === "regex" ? source.flags : null, "imsu");
  });

  test("replaces an unknown plug source with an empty constant", () => {
    const flow = normalizeFlowDoc({ steps: [{ plugs: [{ variable: "token", source: { type: "xpath" } }] }] }, "flow-7", "Flow");

    assert.deepEqual(flow.steps[0]?.plugs[0]?.source, { type: "constant", value: "" });
  });

  test("drops assertions of an unknown type", () => {
    const flow = normalizeFlowDoc(
      { steps: [{ assertions: [{ type: "status", expect: "200" }, { type: "responseTime", max: 500 }] }] },
      "flow-7",
      "Flow",
    );

    assert.deepEqual(flow.steps[0]?.assertions.map((assertion) => assertion.type), ["status"]);
  });

  test("always targets the Host header with a host binding", () => {
    const flow = normalizeFlowDoc(
      { steps: [{ bindings: [{ variable: "apiHost", target: { kind: "host", key: "X-Forwarded-Host" } }] }] },
      "flow-7",
      "Flow",
    );

    assert.equal(flow.steps[0]?.bindings[0]?.target.key, "Host");
  });

  test("drops an identity configuration without identities", () => {
    const flow = normalizeFlowDoc({ identity: { groupId: "group-1", identityIds: [] } }, "flow-7", "Flow");

    assert.equal(flow.identity, null);
  });
});

describe("validateFlow", () => {
  test("accepts a flow with a complete request step", () => {
    assert.deepEqual(validateFlow(flowOf([requestStep(getProfile)])), []);
  });

  test("reports a flow without enabled steps", () => {
    const problems = validateFlow(flowOf([requestStep(getProfile, { enabled: false })]));

    assert.equal(problems.length, 1);
  });

  const cases = [
    { name: "a request step without a request", step: requestStep(getProfile, { requestB64: "" }) },
    { name: "a flow step without a flow", step: createFlowStep("", "Run login") },
    {
      name: "a plug with an invalid variable name",
      step: requestStep(getProfile, { plugs: [createPlug("access-token", { type: "json", path: "token" })] }),
    },
  ];

  for (const { name, step } of cases) {
    test(`reports ${name}`, () => {
      assert.equal(validateFlow(flowOf([step])).length, 1);
    });
  }

  test("reports a binding without a target name", () => {
    const flow = normalizeFlowDoc(
      { steps: [{ requestB64: getProfileB64, bindings: [{ variable: "token", target: { kind: "header", key: " " } }] }] },
      "flow-7",
      "Flow",
    );

    assert.equal(validateFlow(flow).length, 1);
  });

  test("does not require a variable name for a random binding", () => {
    const flow = normalizeFlowDoc(
      { steps: [{ requestB64: getProfileB64, bindings: [{ source: "random", variable: "", target: { kind: "header", key: "X-Nonce" } }] }] },
      "flow-7",
      "Flow",
    );

    assert.deepEqual(validateFlow(flow), []);
  });
});
