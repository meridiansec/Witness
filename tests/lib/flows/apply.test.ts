import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  applyBindings,
  applyFilter,
  boundCookieNames,
  parseRegion,
  regionVariables,
  renderRegions,
  renderTemplate,
  wrapPathValue,
} from "$lib/flows/apply";
import { bytesToText, createBinding } from "$lib/flows/model";
import type { EnvironmentVariableKind, FlowBinding, FlowFilter } from "$lib/types";

import { body, header, rawRequest, requestLine } from "../../support/flows";

function binding(
  variable: string,
  kind: EnvironmentVariableKind,
  key: string,
  options: { template?: string; filter?: FlowFilter; source?: FlowBinding["source"] } = {},
): FlowBinding {
  return {
    ...createBinding(variable, kind, key),
    template: options.template ?? "{value}",
    filter: options.filter ?? "none",
    source: options.source ?? "variable",
  };
}

describe("applyFilter", () => {
  const cases: { filter: FlowFilter; value: string; expected: string }[] = [
    { filter: "none", value: "a b&c", expected: "a b&c" },
    { filter: "url", value: "a b&c", expected: "a%20b%26c" },
    { filter: "json", value: 'say "hi"\n', expected: 'say \\"hi\\"\\n' },
    { filter: "base64", value: "user:pässword", expected: Buffer.from("user:pässword", "utf8").toString("base64") },
  ];

  for (const { filter, value, expected } of cases) {
    test(`encodes a value with the ${filter} filter`, () => {
      assert.equal(applyFilter(value, filter), expected);
    });
  }
});

describe("renderTemplate", () => {
  test("replaces every {value} placeholder", () => {
    assert.equal(renderTemplate("{value}:{value}", "token"), "token:token");
  });

  test("returns a template without a placeholder unchanged", () => {
    assert.equal(renderTemplate("fixed", "token"), "fixed");
  });
});

describe("parseRegion", () => {
  test("splits the variable name from the recorded value at the first bar", () => {
    assert.deepEqual(parseRegion(" userId |42|43"), { variable: "userId", original: "42|43" });
  });

  test("reports no recorded value when the region has no bar", () => {
    assert.deepEqual(parseRegion("userId"), { variable: "userId", original: null });
  });
});

describe("regionVariables", () => {
  test("lists the variable of each marked region", () => {
    assert.deepEqual(regionVariables("GET /users/§userId|42§/orders/§orderId§ HTTP/1.1"), ["userId", "orderId"]);
  });

  test("returns no variables when a marker is unmatched", () => {
    assert.deepEqual(regionVariables("GET /users/§userId HTTP/1.1"), []);
  });
});

describe("renderRegions", () => {
  test("replaces each region with its variable's value", () => {
    const rendered = renderRegions("GET /users/§userId|42§ HTTP/1.1\r\nHost: example.com\r\n\r\n", new Map([["userId", "7"]]));

    assert.equal(requestLine(rendered.text), "GET /users/7 HTTP/1.1");
  });

  test("keeps the recorded value and reports it when the variable has no value", () => {
    const rendered = renderRegions("GET /users/§userId|42§ HTTP/1.1\r\nHost: example.com\r\n\r\n", new Map());

    assert.equal(requestLine(rendered.text), "GET /users/42 HTTP/1.1");
    assert.deepEqual(rendered.fallbacks, ["userId"]);
  });

  test("throws when the variable has no value and no value was recorded", () => {
    assert.throws(() => renderRegions("GET /users/§userId§ HTTP/1.1\r\n\r\n", new Map()), /userId/);
  });

  test("updates Content-Length after replacing a region in the body", () => {
    const template = "POST /login HTTP/1.1\r\nHost: example.com\r\nContent-Length: 18\r\n\r\nuser=§name|admin§";

    const rendered = renderRegions(template, new Map([["name", "administrator"]]));

    assert.equal(header(rendered.text, "Content-Length"), String("user=administrator".length));
  });
});

describe("wrapPathValue", () => {
  const request = rawRequest(["GET /users/8f14e45f/orders?owner=8f14e45f HTTP/1.1", "Host: example.com"]);

  test("marks the value where it appears in the path", () => {
    const wrapped = wrapPathValue(request, "8f14e45f", "userId");

    assert.equal(wrapped && requestLine(bytesToText(wrapped)), "GET /users/§userId|8f14e45f§/orders?owner=8f14e45f HTTP/1.1");
  });

  test("returns null when the value appears only in the query string", () => {
    const queryOnly = rawRequest(["GET /orders?owner=8f14e45f HTTP/1.1", "Host: example.com"]);

    assert.equal(wrapPathValue(queryOnly, "8f14e45f", "userId"), null);
  });
});

describe("boundCookieNames", () => {
  test("returns the names of cookies the bindings set", () => {
    const bindings = [binding("sid", "cookie", "session"), binding("token", "header", "Authorization")];

    assert.deepEqual([...boundCookieNames(bindings)], ["session"]);
  });
});

describe("applyBindings", () => {
  const jsonRequest = rawRequest(
    ["POST /api/profile HTTP/1.1", "Host: example.com", "Content-Type: application/json"],
    '{"name":"recorded","age":30}',
  );

  test("renders the binding template around the variable value", () => {
    const bindings = [binding("token", "header", "Authorization", { template: "Bearer {value}" })];

    const raw = applyBindings(jsonRequest, bindings, new Map([["token", "eyJhbGciOiJIUzI1NiJ9"]]));

    assert.equal(header(bytesToText(raw), "Authorization"), "Bearer eyJhbGciOiJIUzI1NiJ9");
  });

  test("points the request at a new host through a host binding", () => {
    const bindings = [binding("apiHost", "host", "Host")];

    const raw = applyBindings(jsonRequest, bindings, new Map([["apiHost", "api.example.com"]]));

    assert.equal(header(bytesToText(raw), "Host"), "api.example.com");
  });

  test("writes a JSON field as a string when the json filter is set", () => {
    const bindings = [binding("name", "jsonField", "name", { filter: "json" })];

    const raw = applyBindings(jsonRequest, bindings, new Map([["name", '42 "quoted"']]));

    assert.equal(JSON.parse(body(bytesToText(raw))).name, '42 "quoted"');
  });

  test("writes a JSON field as parsed JSON when no filter is set", () => {
    const bindings = [binding("age", "jsonField", "age")];

    const raw = applyBindings(jsonRequest, bindings, new Map([["age", "41"]]));

    assert.equal(JSON.parse(body(bytesToText(raw))).age, 41);
  });

  test("uses the supplied random value for a random binding", () => {
    const random = binding("", "queryParam", "nonce", { source: "random" });

    const raw = applyBindings(jsonRequest, [random], new Map(), new Map([[random.id, "Qx7pLm2a"]]));

    assert.equal(requestLine(bytesToText(raw)), "POST /api/profile?nonce=Qx7pLm2a HTTP/1.1");
  });

  test("throws when a bound variable has no value", () => {
    const bindings = [binding("token", "header", "Authorization")];

    assert.throws(() => applyBindings(jsonRequest, bindings, new Map()), /token/);
  });
});
