import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { applySuggestions, suggestLinks, variableBase } from "$lib/flows/autolink";
import { runFlow } from "$lib/flows/engine";
import { base64ToBytes, bytesToText, createBinding, createPlug } from "$lib/flows/model";
import type { FlowSource, FlowStep } from "$lib/types";

import { createFakeDeps, flowOf, header, jsonResponse, rawRequest, requestLine, requestStep } from "../../support/flows";

const RECORDED_TOKEN = "eyJhbGciOiJIUzI1NiJ9.recorded";
const LIVE_TOKEN = "eyJhbGciOiJIUzI1NiJ9.live";
const USER_ID = "8f14e45fceea";

const loginRequest = rawRequest(["POST /login HTTP/1.1", "Host: example.com"], "username=alice&password=correct-horse");

function login(response: Uint8Array = jsonResponse(200, { token: RECORDED_TOKEN, userId: USER_ID }), id = "step-login"): FlowStep {
  return requestStep(loginRequest, { id, name: "Log in", response });
}

function profile(headers: string[] = [`Authorization: Bearer ${RECORDED_TOKEN}`], target = "/api/profile"): FlowStep {
  return requestStep(rawRequest([`GET ${target} HTTP/1.1`, "Host: example.com", ...headers]), {
    id: "step-profile",
    name: "Profile",
  });
}

describe("variableBase", () => {
  const cases: { name: string; source: FlowSource; expected: string }[] = [
    { name: "the last key of a JSON path", source: { type: "json", path: "data.items[0].accessToken" }, expected: "accessToken" },
    { name: "a header name with hyphens", source: { type: "header", name: "X-CSRF-Token" }, expected: "X_CSRF_Token" },
    { name: "a cookie name starting with a digit", source: { type: "setCookie", name: "2fa-session" }, expected: "v_2fa_session" },
    { name: "a source without a name", source: { type: "status" }, expected: "value" },
  ];

  for (const { name, source, expected } of cases) {
    test(`derives a variable name from ${name}`, () => {
      assert.equal(variableBase(source), expected);
    });
  }
});

describe("suggestLinks", () => {
  test("links a token from an earlier response to a later Authorization header", () => {
    const [suggestion] = suggestLinks([login(), profile()], { cookieJar: true });

    assert.deepEqual(
      { from: suggestion?.fromStepId, variable: suggestion?.variable, source: suggestion?.source, use: suggestion?.use },
      {
        from: "step-login",
        variable: "token",
        source: { type: "json", path: "token" },
        use: { type: "binding", kind: "header", key: "Authorization", template: "Bearer {value}", filter: "none" },
      },
    );
  });

  test("reuses the variable of a plug that already captures the value", () => {
    const earlier = login();
    earlier.plugs = [createPlug("accessToken", { type: "json", path: "token" })];

    const [suggestion] = suggestLinks([earlier, profile()], { cookieJar: true });

    assert.equal(suggestion?.variable, "accessToken");
    assert.equal(suggestion?.newPlug, false);
  });

  describe("cookies set by an earlier response", () => {
    const steps = [login(jsonResponse(200, {}, ["Set-Cookie: session=s-1f9a7c"])), profile(["Cookie: session=s-1f9a7c"])];

    test("are left to the cookie jar when it is on", () => {
      assert.deepEqual(suggestLinks(steps, { cookieJar: true }), []);
    });

    test("are linked from Set-Cookie when the cookie jar is off", () => {
      assert.deepEqual(suggestLinks(steps, { cookieJar: false })[0]?.source, { type: "setCookie", name: "session" });
    });
  });

  test("does not suggest a target the step already binds", () => {
    const later = profile();
    later.bindings = [createBinding("token", "header", "authorization")];

    assert.deepEqual(suggestLinks([login(), later], { cookieJar: true }), []);
  });

  test("does not search disabled steps", () => {
    const earlier = { ...login(), enabled: false };

    assert.deepEqual(suggestLinks([earlier, profile()], { cookieJar: true }), []);
  });

  test("takes the value from the most recent earlier response", () => {
    const steps = [login(undefined, "step-login"), login(undefined, "step-refresh"), profile()];

    const [suggestion] = suggestLinks(steps, { cookieJar: true });

    assert.equal(suggestion?.fromStepId, "step-refresh");
  });

  test("suggests marking a value found in the path", () => {
    const [suggestion] = suggestLinks([login(), profile([], `/api/users/${USER_ID}/orders`)], { cookieJar: true });

    assert.deepEqual(suggestion?.use, { type: "region" });
  });

  describe("considers values of at least four characters", () => {
    const cases = [
      { name: "three characters", value: "eu1", suggested: false },
      { name: "four characters", value: "eu-1", suggested: true },
    ];

    for (const { name, value, suggested } of cases) {
      test(name, () => {
        const steps = [login(jsonResponse(200, { region: value })), profile([`X-Region: ${value}`])];

        assert.equal(suggestLinks(steps, { cookieJar: true }).length > 0, suggested);
      });
    }
  });

  test("gives different sources that share a name distinct variables", () => {
    const account = login(jsonResponse(200, { account: { id: "acct_5521" } }), "step-account");
    const project = login(jsonResponse(200, { project: { id: "proj_9034" } }), "step-project");
    const later = profile([], "/api/report?account=acct_5521&project=proj_9034");

    const suggestions = suggestLinks([account, project, later], { cookieJar: true });

    assert.deepEqual(suggestions.map((suggestion) => suggestion.variable), ["id", "id_2"]);
  });
});

describe("applySuggestions", () => {
  test("adds a binding to the later step and a plug to the earlier step", () => {
    const steps = [login(), profile()];

    const applied = applySuggestions(steps, suggestLinks(steps, { cookieJar: true }));

    const [earlier, later] = applied.steps;
    assert.deepEqual(earlier.plugs.map((plug) => plug.variable), ["token"]);
    assert.deepEqual(later.bindings.map((binding) => [binding.target.key, binding.template]), [["Authorization", "Bearer {value}"]]);
  });

  test("does not change the steps it was given", () => {
    const steps = [login(), profile()];

    applySuggestions(steps, suggestLinks(steps, { cookieJar: true }));

    assert.deepEqual(steps[1].bindings, []);
  });

  test("marks a path value as a region of the later request", () => {
    const steps = [login(), profile([], `/api/users/${USER_ID}/orders`)];

    const applied = applySuggestions(steps, suggestLinks(steps, { cookieJar: true }));

    const request = bytesToText(base64ToBytes(applied.steps[1].requestB64));
    assert.equal(requestLine(request), `GET /api/users/§userId|${USER_ID}§/orders HTTP/1.1`);
  });

  test("skips a suggestion whose step was removed", () => {
    const steps = [login(), profile()];
    const suggestions = suggestLinks(steps, { cookieJar: true });

    const applied = applySuggestions(steps.slice(1), suggestions);

    assert.equal(applied.skipped.length, 1);
  });

  test("skips a suggestion for a target that is already linked", () => {
    const steps = [login(), profile()];
    const [suggestion] = suggestLinks(steps, { cookieJar: true });

    const applied = applySuggestions(steps, [suggestion, suggestion]);

    assert.equal(applied.steps[1].bindings.length, 1);
    assert.equal(applied.skipped.length, 1);
  });

  test("produces a flow that sends the live value from the earlier response", async () => {
    const steps = [login(), profile()];
    const { steps: linked } = applySuggestions(steps, suggestLinks(steps, { cookieJar: true }));
    const { deps, sent } = createFakeDeps({ respond: () => jsonResponse(200, { token: LIVE_TOKEN }) });

    await runFlow(flowOf(linked), deps, { environment: [] });

    assert.equal(header(sent[1].text, "Authorization"), `Bearer ${LIVE_TOKEN}`);
  });
});
