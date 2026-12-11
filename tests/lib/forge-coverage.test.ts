import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  appendFlowSteps,
  appendPayloadLines,
  applyFlowSamples,
  assertPayloadUrl,
  builtinPayloadLines,
  builtinPayloadNames,
  deleteFlowStep,
  duplicateFlowDocument,
  duplicateFlowStep,
  flowSettingsPatch,
  flowStepPatch,
  forgePluginId,
  jscoutExchangeQuery,
  jscoutFindingQuery,
  nestedFlowStep,
  nextPayloadUrl,
  patchJscoutConfig,
  payloadFetchRequest,
  payloadLinesFromText,
  payloadResponseBody,
  payloadResponseHeader,
  presentFlow,
  presentFlowRun,
  reorderFlowStep,
  requestStepFromText,
  requireFlowRun,
  updateFlowDocument,
  updateFlowStep,
} from "$lib/forge-coverage";
import { base64ToBytes, bytesToBase64, bytesToText, MAX_FLOW_STEPS, MAX_SAMPLE_BYTES, textToBytes } from "$lib/flows/model";
import type { FlowRunDoc, FlowStepResult, JscoutConfig } from "$lib/types";

import { flowOf, rawRequest, rawResponse, requestStep } from "../support/flows";
import { httpBytes, httpMessage } from "../support/http";

const loginStep = () => requestStep(rawRequest(["POST /login HTTP/1.1", "Host: example.com"], "user=demo"), { name: "Log in" });
const profileStep = () => requestStep(rawRequest(["GET /profile HTTP/1.1", "Host: example.com"]), { name: "Read profile" });
const logoutStep = () => requestStep(rawRequest(["POST /logout HTTP/1.1", "Host: example.com"]), { name: "Log out" });

function stepResult(stepId: string, response: Uint8Array, overrides: Partial<FlowStepResult> = {}): FlowStepResult {
  return {
    stepId,
    name: "Log in",
    path: [],
    status: "passed",
    statusCode: 200,
    durationMs: 12,
    size: response.length,
    requestB64: "",
    responseB64: bytesToBase64(response),
    truncated: false,
    extractions: [],
    assertions: [],
    notes: [],
    error: "",
    tls: true,
    ...overrides,
  };
}

function flowRun(steps: FlowStepResult[]): FlowRunDoc {
  return {
    schemaVersion: 1,
    id: "run-1",
    flowId: "flow-main",
    flowName: "Main flow",
    startedAt: "2026-01-05T12:00:00.000Z",
    finishedAt: "2026-01-05T12:00:01.000Z",
    status: "passed",
    executions: [{ identityId: null, identityName: null, status: "passed", error: "", steps, variables: {} }],
  };
}

const jscoutConfig: JscoutConfig = {
  scanFor: { endpoints: true, secrets: true, keys: true, forms: true, fileUploads: true, sourceMaps: true, riskySinks: true },
  scanWhen: "smart",
  smart: { intervalSeconds: 30, batchSize: 20, pauseAboveRequestsPerMinute: 600, pauseAboveMemoryMb: 1_024 },
  maxBodyKb: 512,
};

describe("forgePluginId", () => {
  test("accepts the plugins Forge can toggle", () => {
    assert.deepEqual(["jscout", "flows"].map(forgePluginId), ["jscout", "flows"]);
  });

  test("rejects any other plugin id", () => {
    assert.throws(() => forgePluginId("scanner"));
  });
});

describe("appendPayloadLines", () => {
  test("appends new payloads after the existing ones and drops empty lines", () => {
    assert.equal(appendPayloadLines("admin\n\nroot", ["guest\n", "", "test"]), "admin\nroot\nguest\ntest");
  });
});

describe("builtinPayloadLines", () => {
  test("returns a copy that the caller can change without affecting the list", () => {
    const [name = ""] = builtinPayloadNames();
    const lines = builtinPayloadLines(name);

    lines.push("extra");

    assert.equal(builtinPayloadLines(name).includes("extra"), false);
  });

  test("rejects an unknown list name", () => {
    assert.throws(() => builtinPayloadLines("Every password"));
  });
});

describe("payloadLinesFromText", () => {
  test("splits a payload file into lines, dropping a byte order mark and empty lines", () => {
    assert.deepEqual(payloadLinesFromText("﻿admin\r\n\r\nroot\n guest \n"), ["admin", "root", " guest "]);
  });

  test("rejects a file without any payloads", () => {
    assert.throws(() => payloadLinesFromText("\n\r\n"));
  });
});

describe("assertPayloadUrl", () => {
  test("accepts an HTTP or HTTPS URL", () => {
    assert.equal(assertPayloadUrl("  https://example.com/wordlists/users.txt ").href, "https://example.com/wordlists/users.txt");
  });

  describe("rejects a URL Witness should not fetch", () => {
    for (const value of ["", "example.com/users.txt", "file:///etc/passwd", "ftp://example.com/users.txt", "javascript:alert(1)"]) {
      test(value || "an empty value", () => {
        assert.throws(() => assertPayloadUrl(value));
      });
    }
  });
});

describe("payloadFetchRequest", () => {
  test("requests the path and query as plain text from the URL's host", () => {
    const request = bytesToText(payloadFetchRequest(new URL("https://example.com:8443/lists/users.txt?v=2")));

    assert.equal(
      request,
      httpMessage("GET /lists/users.txt?v=2 HTTP/1.1", ["Host: example.com:8443", "Accept: text/plain", "Accept-Encoding: identity", "Connection: close"]),
    );
  });
});

describe("payloadResponseHeader", () => {
  const response = httpBytes(httpMessage("HTTP/1.1 302 Found", ["Location: /lists/users-v2.txt"], "Location: /ignored"));

  test("finds a header regardless of case", () => {
    assert.equal(payloadResponseHeader(response, "location"), "/lists/users-v2.txt");
  });

  test("returns an empty value for a header that is absent", () => {
    assert.equal(payloadResponseHeader(response, "Content-Type"), "");
  });
});

describe("payloadResponseBody", () => {
  test("returns the text after the headers", () => {
    const response = rawResponse(200, ["Content-Type: text/plain"], "admin\nroot\n");

    assert.equal(payloadResponseBody(response), "admin\nroot\n");
  });

  test("joins the chunks of a chunked response", () => {
    const response = rawResponse(200, ["Transfer-Encoding: chunked"], "6\r\nadmin\n\r\n5\r\nroot\n\r\n0\r\n\r\n");

    assert.equal(payloadResponseBody(response), "admin\nroot\n");
  });

  describe("rejects a response that cannot be read", () => {
    const cases = [
      { name: "a response without a blank line after the headers", raw: "HTTP/1.1 200 OK\r\nContent-Type: text/plain" },
      { name: "a chunked response that ends early", raw: httpMessage("HTTP/1.1 200 OK", ["Transfer-Encoding: chunked"], "6\r\nadmin\n\r\n") },
      { name: "a chunk with a size that is not hexadecimal", raw: httpMessage("HTTP/1.1 200 OK", ["Transfer-Encoding: chunked"], "zz\r\nadmin\r\n0\r\n\r\n") },
    ];

    for (const { name, raw } of cases) {
      test(name, () => {
        assert.throws(() => payloadResponseBody(httpBytes(raw)));
      });
    }
  });
});

describe("nextPayloadUrl", () => {
  const current = new URL("https://example.com/lists/users.txt");

  test("returns null for a response that is not a redirect", () => {
    assert.equal(nextPayloadUrl(current, 200, "/elsewhere"), null);
  });

  test("resolves a relative Location against the current URL", () => {
    assert.equal(nextPayloadUrl(current, 302, "users-v2.txt")?.href, "https://example.com/lists/users-v2.txt");
  });

  test("rejects a redirect without a Location", () => {
    assert.throws(() => nextPayloadUrl(current, 301, null));
  });

  test("rejects a redirect to a scheme other than HTTP or HTTPS", () => {
    assert.throws(() => nextPayloadUrl(current, 307, "file:///etc/passwd"));
  });
});

describe("patchJscoutConfig", () => {
  test("changes only the fields in the patch", () => {
    const next = patchJscoutConfig(jscoutConfig, { scanFor: { secrets: false }, smart: { batchSize: 50 } });

    assert.deepEqual(next, {
      ...jscoutConfig,
      scanFor: { ...jscoutConfig.scanFor, secrets: false },
      smart: { ...jscoutConfig.smart, batchSize: 50 },
    });
  });

  test("leaves the current configuration unchanged", () => {
    const current = structuredClone(jscoutConfig);

    patchJscoutConfig(current, { scanFor: { secrets: false }, maxBodyKb: 256 });

    assert.deepEqual(current, jscoutConfig);
  });

  describe("rejects an invalid patch", () => {
    const cases = [
      { name: "an unknown top-level field", patch: { scanEverything: true } },
      { name: "an unknown scan target", patch: { scanFor: { cookies: true } } },
      { name: "an unknown scan schedule", patch: { scanWhen: "hourly" } },
      { name: "a scan target that is not a boolean", patch: { scanFor: { secrets: "no" } } },
      { name: "a body limit that is not an integer", patch: { maxBodyKb: 1.5 } },
      { name: "smart settings that are not an object", patch: { smart: [] } },
    ];

    for (const { name, patch } of cases) {
      test(name, () => {
        assert.throws(() => patchJscoutConfig(jscoutConfig, patch));
      });
    }
  });
});

describe("jscoutFindingQuery", () => {
  test("returns the first page of every finding when no arguments are given", () => {
    assert.deepEqual(jscoutFindingQuery({}), { kind: null, search: null, offset: 0, limit: 100 });
  });

  test("treats a blank search as no search", () => {
    assert.equal(jscoutFindingQuery({ search: "   " }).search, null);
  });

  test("accepts the largest page size", () => {
    assert.equal(jscoutFindingQuery({ limit: 500 }).limit, 500);
  });

  describe("rejects invalid arguments", () => {
    const cases = [
      { name: "a page size of zero", args: { limit: 0 } },
      { name: "a page size above 500", args: { limit: 501 } },
      { name: "an unknown finding kind", args: { kind: "cookie" } },
      { name: "an offset that is not an integer", args: { offset: "10" } },
    ];

    for (const { name, args } of cases) {
      test(name, () => {
        assert.throws(() => jscoutFindingQuery(args));
      });
    }
  });
});

describe("jscoutExchangeQuery", () => {
  test("filters by a known scan state", () => {
    assert.equal(jscoutExchangeQuery({ state: "error" }).state, "error");
  });

  test("rejects an unknown scan state", () => {
    assert.throws(() => jscoutExchangeQuery({ state: "pending" }));
  });
});

describe("presentFlow", () => {
  test("shows each request step's raw request as text", () => {
    const presented = presentFlow(flowOf([loginStep()]));

    assert.equal((presented.steps as { request: string }[])[0]?.request, "POST /login HTTP/1.1\r\nHost: example.com\r\n\r\nuser=demo");
  });
});

describe("duplicateFlowDocument", () => {
  test("gives the copy and each of its steps new ids", () => {
    const original = flowOf([loginStep(), profileStep()]);

    const copy = duplicateFlowDocument(original);

    assert.notEqual(copy.id, original.id);
    assert.deepEqual(copy.steps.filter((step, index) => step.id === original.steps[index]?.id), []);
  });

  test("names the copy after the original unless a name is given", () => {
    const original = flowOf([]);

    assert.deepEqual([duplicateFlowDocument(original).name, duplicateFlowDocument(original, " Admin flow ").name], ["Main flow copy", "Admin flow"]);
  });

  test("leaves the original unchanged", () => {
    const original = flowOf([loginStep()]);
    const before = structuredClone(original);

    duplicateFlowDocument(original);

    assert.deepEqual(original, before);
  });
});

describe("updateFlowDocument", () => {
  test("merges a partial settings patch into the current settings", () => {
    const doc = flowOf([], { cookieJar: false });

    const updated = updateFlowDocument(doc, { settings: { stopOnFailure: false } });

    assert.deepEqual({ stopOnFailure: updated.settings.stopOnFailure, cookieJar: updated.settings.cookieJar }, { stopOnFailure: false, cookieJar: false });
  });

  test("clears the identity when the patch sets it to null", () => {
    const doc = { ...flowOf([]), identity: { groupId: "group-1", groupName: "Customer accounts", identityIds: ["identity-1"] } };

    assert.equal(updateFlowDocument(doc, { identity: null }).identity, null);
  });
});

describe("appendFlowSteps", () => {
  test("adds steps up to the flow's step limit and reports the rest as dropped", () => {
    const doc = flowOf(Array.from({ length: MAX_FLOW_STEPS - 1 }, profileStep));

    const result = appendFlowSteps(doc, [loginStep(), logoutStep()]);

    assert.deepEqual({ steps: result.doc.steps.length, added: result.added, dropped: result.dropped }, { steps: MAX_FLOW_STEPS, added: 1, dropped: 1 });
  });
});

describe("requestStepFromText", () => {
  test("creates a request step from raw request text", () => {
    const step = requestStepFromText("GET /profile HTTP/1.1\r\nHost: example.com\r\n\r\n", true);

    assert.deepEqual({ kind: step.kind, request: bytesToText(base64ToBytes(step.requestB64)) }, { kind: "request", request: "GET /profile HTTP/1.1\r\nHost: example.com\r\n\r\n" });
  });

  test("rejects blank request text", () => {
    assert.throws(() => requestStepFromText("  \r\n", true));
  });
});

describe("nestedFlowStep", () => {
  test("rejects a blank flow id", () => {
    assert.throws(() => nestedFlowStep(" ", "Log in first"));
  });
});

describe("updateFlowStep", () => {
  test("replaces a request step's raw request", () => {
    const step = loginStep();

    const updated = updateFlowStep(flowOf([step]), step.id, { request: "POST /v2/login HTTP/1.1\r\nHost: example.com\r\n\r\n" });

    assert.equal(bytesToText(base64ToBytes(updated.steps[0]?.requestB64 ?? "")), "POST /v2/login HTTP/1.1\r\nHost: example.com\r\n\r\n");
  });

  test("rejects raw request text for a nested flow step", () => {
    const nested = nestedFlowStep("flow-login", "Log in first");

    assert.throws(() => updateFlowStep(flowOf([nested]), nested.id, { request: "GET / HTTP/1.1\r\n\r\n" }));
  });

  test("rejects an unknown step id", () => {
    assert.throws(() => updateFlowStep(flowOf([loginStep()]), "step-missing", { name: "Renamed" }));
  });
});

describe("deleteFlowStep", () => {
  test("removes the step", () => {
    const login = loginStep();
    const profile = profileStep();

    const updated = deleteFlowStep(flowOf([login, profile]), login.id);

    assert.deepEqual(updated.steps.map((step) => step.id), [profile.id]);
  });

  test("rejects an unknown step id", () => {
    assert.throws(() => deleteFlowStep(flowOf([loginStep()]), "step-missing"));
  });
});

describe("duplicateFlowStep", () => {
  test("inserts a renamed copy with a new id right after the original", () => {
    const login = loginStep();
    const profile = profileStep();

    const result = duplicateFlowStep(flowOf([login, profile]), login.id);

    assert.deepEqual(result.doc.steps.map((step) => step.name), ["Log in", "Log in copy", "Read profile"]);
    assert.equal(result.doc.steps[1]?.id, result.stepId);
    assert.notEqual(result.stepId, login.id);
  });

  test("rejects a copy that would exceed the step limit", () => {
    const steps = Array.from({ length: MAX_FLOW_STEPS }, profileStep);

    assert.throws(() => duplicateFlowStep(flowOf(steps), steps[0]?.id ?? ""));
  });
});

describe("reorderFlowStep", () => {
  test("moves the step to the given index", () => {
    const login = loginStep();
    const profile = profileStep();
    const logout = logoutStep();

    const updated = reorderFlowStep(flowOf([login, profile, logout]), logout.id, 0);

    assert.deepEqual(updated.steps.map((step) => step.name), ["Log out", "Log in", "Read profile"]);
  });

  describe("rejects an index outside the flow", () => {
    for (const toIndex of [-1, 3, 1.5]) {
      test(`index ${toIndex}`, () => {
        const login = loginStep();

        assert.throws(() => reorderFlowStep(flowOf([login, profileStep(), logoutStep()]), login.id, toIndex));
      });
    }
  });
});

describe("applyFlowSamples", () => {
  test("stores each request step's response from the first run as its sample", () => {
    const login = loginStep();
    const response = rawResponse(302, ["Location: /profile"]);

    const result = applyFlowSamples(flowOf([login]), flowRun([stepResult(login.id, response)]));

    assert.equal(result.updated, 1);
    assert.equal(result.doc.steps[0]?.sampleResponseB64, bytesToBase64(response));
  });

  test("ignores responses from steps inside a nested flow", () => {
    const login = loginStep();

    const result = applyFlowSamples(flowOf([login]), flowRun([stepResult(login.id, rawResponse(200), { path: ["step-nested"] })]));

    assert.equal(result.updated, 0);
  });

  test("keeps a sample within the sample size limit", () => {
    const login = loginStep();
    const largeResponse = rawResponse(200, [], "a".repeat(MAX_SAMPLE_BYTES));

    const result = applyFlowSamples(flowOf([login]), flowRun([stepResult(login.id, largeResponse)]));

    assert.equal(base64ToBytes(result.doc.steps[0]?.sampleResponseB64 ?? "").length, MAX_SAMPLE_BYTES);
  });

  test("leaves the flow unchanged when the run has no executions", () => {
    const doc = flowOf([loginStep()]);

    const result = applyFlowSamples(doc, { ...flowRun([]), executions: [] });

    assert.deepEqual(result, { doc, updated: 0 });
  });
});

describe("presentFlowRun", () => {
  test("shows each step's response as text cut at 2,000 characters", () => {
    const response = textToBytes("a".repeat(2_500));

    const presented = presentFlowRun(flowRun([stepResult("step-1", response)]));

    const [execution] = presented.executions as { steps: { responsePreview: string }[] }[];
    assert.equal(execution?.steps[0]?.responsePreview, `${"a".repeat(2_000)}…`);
  });
});

describe("requireFlowRun", () => {
  test("accepts a stored run with a flow id and executions", () => {
    const run = flowRun([]);

    assert.equal(requireFlowRun(run), run);
  });

  describe("rejects a value that is not a stored run", () => {
    const cases: { name: string; value: unknown }[] = [
      { name: "null", value: null },
      { name: "an array", value: [] },
      { name: "a run without a flow id", value: { executions: [] } },
      { name: "a run without executions", value: { flowId: "flow-main" } },
    ];

    for (const { name, value } of cases) {
      test(name, () => {
        assert.throws(() => requireFlowRun(value));
      });
    }
  });
});

describe("flowSettingsPatch", () => {
  test("returns the settings given in the patch", () => {
    assert.deepEqual(flowSettingsPatch({ cookieJar: false, delayMs: 250 }), { cookieJar: false, delayMs: 250 });
  });

  describe("rejects an invalid patch", () => {
    const cases: { name: string; value: unknown }[] = [
      { name: "a value that is not an object", value: "cookieJar=false" },
      { name: "an unknown setting", value: { followRedirects: true } },
      { name: "a flag that is not a boolean", value: { allowOutOfScope: "yes" } },
      { name: "a delay that is not an integer", value: { delayMs: 0.5 } },
    ];

    for (const { name, value } of cases) {
      test(name, () => {
        assert.throws(() => flowSettingsPatch(value));
      });
    }
  });
});

describe("flowStepPatch", () => {
  test("returns the fields given in the patch", () => {
    assert.deepEqual(flowStepPatch({ name: "Log in", enabled: false, exports: ["token"] }), { name: "Log in", enabled: false, exports: ["token"] });
  });

  describe("rejects an invalid patch", () => {
    const cases: { name: string; value: unknown }[] = [
      { name: "an unknown field", value: { method: "POST" } },
      { name: "exports that are not strings", value: { exports: [1] } },
      { name: "an assertion that is not an object", value: { assertions: ["status 200"] } },
      { name: "a repeat count that is not an integer", value: { repeat: "2" } },
    ];

    for (const { name, value } of cases) {
      test(name, () => {
        assert.throws(() => flowStepPatch(value));
      });
    }
  });
});
