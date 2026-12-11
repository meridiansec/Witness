import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { bytesFromBase64 } from "$lib/base64-bytes";
import {
  ALICE_ORDER_ID,
  ANALYTICS_HOST,
  API_HOST,
  BOB_ORDER_ID,
  CAPTURE_WINDOW_SECONDS,
  SESSION_COOKIE,
} from "$lib/demo/story";
import {
  SLICE_API,
  SLICE_AUTH,
  SLICE_ERRORS,
  historyEntry,
  sliceMatches,
  toSeed,
  type DemoExchange,
} from "$lib/demo/traffic";
import { inspectJwt } from "$lib/jwt";
import { isHostInScope } from "$lib/siteMap";
import type { JscoutFindingKind, SliceClause } from "$lib/types";

import { OPENED_AT, checkedMessage, demoStory, demoTraffic } from "../../support/demo";
import { headerValue, headerValues, httpText, readHttpMessage } from "../../support/http";

function label(exchange: DemoExchange): string {
  return `#${exchange.sequence} ${exchange.method} ${exchange.url}`;
}

function statuses(exchanges: DemoExchange[]): Set<number> {
  return new Set(exchanges.map((exchange) => exchange.status));
}

describe("buildTraffic", () => {
  const story = demoStory();
  const traffic = demoTraffic(story);
  const { exchanges } = traffic;

  test("captures between 55 and 70 exchanges", () => {
    assert.ok(exchanges.length >= 55 && exchanges.length <= 70, `${exchanges.length} exchanges`);
  });

  test("gives every exchange a unique id made of characters the backend accepts", () => {
    const ids = exchanges.map((exchange) => exchange.id);

    assert.equal(new Set(ids).size, ids.length);
    for (const id of ids) assert.match(id, /^[A-Za-z0-9_-]{1,100}$/);
  });

  test("orders exchanges by strictly increasing capture time", () => {
    for (let index = 1; index < exchanges.length; index += 1) {
      assert.ok(exchanges[index].timestamp > exchanges[index - 1].timestamp, label(exchanges[index]));
    }
  });

  test("keeps every exchange inside the window before the project is opened", () => {
    const earliest = OPENED_AT.getTime() - CAPTURE_WINDOW_SECONDS * 1000;

    for (const exchange of exchanges) {
      const sentAt = Date.parse(exchange.timestamp);
      assert.ok(sentAt >= earliest && sentAt + exchange.durationMs < OPENED_AT.getTime(), label(exchange));
    }
  });

  test("writes a request line and Host header that match the exchange URL", () => {
    for (const exchange of exchanges) {
      const url = new URL(exchange.url);
      const request = readHttpMessage(exchange.request);

      assert.equal(request.startLine, `${exchange.method} ${url.pathname}${url.search} HTTP/1.1`, label(exchange));
      assert.equal(headerValue(request, "Host"), url.host, label(exchange));
    }
  });

  test("declares a Content-Length equal to the body of every request and response", () => {
    for (const exchange of exchanges) {
      for (const message of [checkedMessage(exchange.request), checkedMessage(exchange.response)]) {
        assert.equal(message.declaredLength ?? 0, message.bodyLength, `${label(exchange)}: ${message.startLine}`);
      }
    }
  });

  test("sends a User-Agent with every request", () => {
    for (const exchange of exchanges) {
      assert.ok(headerValue(readHttpMessage(exchange.request), "User-Agent"), label(exchange));
    }
  });

  test("contacts only hosts under the reserved .example domain", () => {
    for (const exchange of exchanges) {
      assert.ok(new URL(exchange.url).hostname.endsWith(".example"), label(exchange));
    }
  });

  test("mentions no URL outside the reserved .example domain in any message", () => {
    for (const exchange of exchanges) {
      const text = httpText(exchange.request) + httpText(exchange.response);
      for (const [, host] of text.matchAll(/https?:\/\/([A-Za-z0-9.-]+)/g)) {
        assert.ok(host.endsWith(".example"), `${label(exchange)} mentions ${host}`);
      }
    }
  });

  test("mentions no IP address in any message", () => {
    // The browser version in User-Agent has four dotted numbers and is not an address.
    const withoutUserAgent = (text: string) => text.replace(/^User-Agent:.*$/gm, "");

    for (const exchange of exchanges) {
      const text = withoutUserAgent(httpText(exchange.request)) + httpText(exchange.response);
      assert.doesNotMatch(text, /\b\d{1,3}(?:\.\d{1,3}){3}\b/, label(exchange));
    }
  });

  test("marks an exchange as scoped exactly when the scope rules include its host", () => {
    const rules = traffic.scope.map((rule, index) => ({ id: index + 1, ...rule }));

    for (const exchange of exchanges) {
      assert.equal(exchange.scoped, isHostInScope(new URL(exchange.url).hostname, rules), label(exchange));
    }
  });

  test("leaves the analytics host out of scope", () => {
    const rule = traffic.scope.find((candidate) => candidate.pattern === ANALYTICS_HOST);

    assert.equal(rule?.isInScope, false);
  });

  test("tags exchanges only with slices that are defined", () => {
    const defined = new Set(traffic.slices.map((slice) => slice.name));

    for (const exchange of exchanges) {
      for (const name of exchange.sliceNames) assert.ok(defined.has(name), `${label(exchange)} names ${name}`);
    }
  });

  test("puts at least one exchange in every slice", () => {
    for (const slice of traffic.slices) {
      assert.ok(exchanges.some((exchange) => exchange.sliceNames.includes(slice.name)), slice.name);
    }
  });

  test("files the finding under the API and Auth slices but not under Errors", () => {
    assert.deepEqual(traffic.exchange("orderBob").sliceNames, [SLICE_API, SLICE_AUTH]);
  });

  test("files a rejected request without a token under API and Errors", () => {
    assert.deepEqual(traffic.exchange("orderWithoutToken").sliceNames, [SLICE_API, SLICE_ERRORS]);
  });

  test("returns Bob's order with status 200 to a request that carries Alice's token", () => {
    const finding = traffic.exchange("orderBob");
    const authorization = headerValue(readHttpMessage(finding.request), "Authorization") ?? "";
    const subject = inspectJwt(authorization)?.find((claim) => claim.key === "sub")?.value;
    const body = JSON.parse(readHttpMessage(finding.response).body);

    assert.equal(new URL(finding.url).pathname, `/v1/orders/${BOB_ORDER_ID}`);
    assert.equal(subject, String(story.accounts.alice.id));
    assert.equal(finding.status, 200);
    assert.equal(body.customer.id, story.accounts.bob.id);
    assert.equal(body.shippingAddress.line1, story.accounts.bob.address?.line1);
  });

  test("returns Alice's own order to her as the baseline", () => {
    const baseline = traffic.exchange("orderAlice");
    const body = JSON.parse(readHttpMessage(baseline.response).body);

    assert.equal(new URL(baseline.url).pathname, `/v1/orders/${ALICE_ORDER_ID}`);
    assert.equal(body.customer.id, story.accounts.alice.id);
  });

  test("includes each error class the tour points at", () => {
    const seen = statuses(exchanges);

    for (const status of [401, 404, 429, 500]) assert.ok(seen.has(status), String(status));
  });

  test("tells the client when to retry after a 429", () => {
    const limited = readHttpMessage(traffic.exchange("orderRateLimited").response);

    assert.match(headerValue(limited, "Retry-After") ?? "", /^\d+$/);
  });

  test("sets an HttpOnly session cookie when login succeeds", () => {
    const login = readHttpMessage(traffic.exchange("login").response);

    const [cookie = ""] = headerValues(login, "Set-Cookie");

    assert.ok(cookie.startsWith(`${SESSION_COOKIE}=`));
    assert.match(cookie, /; HttpOnly/);
  });

  test("sends well-formed JSON wherever a message declares it", () => {
    for (const exchange of exchanges) {
      for (const raw of [exchange.request, exchange.response]) {
        const message = readHttpMessage(raw);
        if (!headerValue(message, "Content-Type")?.startsWith("application/json")) continue;
        assert.doesNotThrow(() => JSON.parse(message.body), label(exchange));
      }
    }
  });

  test("attaches JScout findings only to exchanges in History", () => {
    const ids = new Set(exchanges.map((exchange) => exchange.id));

    for (const scan of traffic.jscout) assert.ok(ids.has(scan.requestId), scan.requestId);
  });

  test("quotes each JScout finding from the response it was found in", () => {
    for (const scan of traffic.jscout) {
      const exchange = exchanges.find((candidate) => candidate.id === scan.requestId);
      assert.ok(exchange);
      const body = readHttpMessage(exchange.response).body;
      for (const finding of scan.findings) {
        // Form findings report "METHOD action"; the action is what appears in the page.
        const quoted = finding.value.replace(/^(?:GET|POST) /, "");
        assert.ok(body.includes(quoted), `${finding.label} ${finding.value}`);
      }
    }
  });

  test("reports JScout findings whose location exists in the scanned response", () => {
    for (const scan of traffic.jscout) {
      const exchange = exchanges.find((candidate) => candidate.id === scan.requestId);
      assert.ok(exchange);
      const lines = readHttpMessage(exchange.response).body.split("\n");
      for (const finding of scan.findings) {
        assert.ok(finding.line >= 1 && finding.line <= lines.length, `${finding.label} ${finding.value}`);
      }
    }
  });

  test("covers every kind of JScout finding the tour shows", () => {
    const kinds = new Set(traffic.jscout.flatMap((scan) => scan.findings.map((finding) => finding.kind)));

    const shown: JscoutFindingKind[] = ["endpoint", "parameter", "key", "sourceMap", "form", "fileUpload"];

    for (const kind of shown) assert.ok(kinds.has(kind), kind);
  });

  test("reports the maps key as a low-severity finding on the bundle", () => {
    const bundleScan = traffic.jscout.find((scan) => scan.requestId === traffic.exchange("bundle").id);

    const key = bundleScan?.findings.find((finding) => finding.kind === "key");

    assert.equal(key?.severity, "low");
  });
});

describe("toSeed", () => {
  const traffic = demoTraffic();
  const seed = toSeed(traffic);

  test("sends exactly the top-level fields the backend accepts", () => {
    assert.deepEqual(Object.keys(seed).sort(), ["exchanges", "jscout", "scope", "slices"]);
  });

  test("sends exactly the exchange fields the backend accepts", () => {
    const accepted = ["durationMs", "id", "method", "request", "response", "scoped", "sliceNames", "timestamp", "url"];

    for (const exchange of seed.exchanges) assert.deepEqual(Object.keys(exchange).sort(), accepted);
  });

  test("keeps exchanges in capture order", () => {
    assert.deepEqual(seed.exchanges.map((exchange) => exchange.id), traffic.exchanges.map((exchange) => exchange.id));
  });

  test("encodes each raw message as base64", () => {
    const first = traffic.exchanges[0];

    assert.deepEqual(bytesFromBase64(seed.exchanges[0].request), first.request);
    assert.deepEqual(bytesFromBase64(seed.exchanges[0].response), first.response);
  });

  test("stays under the backend's limit of 500 exchanges", () => {
    assert.ok(seed.exchanges.length <= 500);
  });
});

describe("sliceMatches", () => {
  const exchange = demoTraffic().exchange("orderBob");
  const onApiHost: SliceClause = { negated: false, predicate: { kind: "host", value: API_HOST, mode: "exact" } };
  const failed: SliceClause = { negated: false, predicate: { kind: "status", codes: [], classes: [4, 5] } };

  const cases: { name: string; clauses: SliceClause[]; expected: boolean }[] = [
    { name: "a clause that holds", clauses: [onApiHost], expected: true },
    { name: "a clause that does not hold", clauses: [failed], expected: false },
    { name: "two clauses of which one fails", clauses: [onApiHost, failed], expected: false },
    { name: "a negated clause that does not hold", clauses: [{ ...failed, negated: true }], expected: true },
    { name: "no clauses", clauses: [], expected: false },
    { name: "a parent domain in subdomain mode", clauses: [{ negated: false, predicate: { kind: "host", value: "harbormarket.example", mode: "subdomain" } }], expected: true },
    { name: "a header name in different case", clauses: [{ negated: false, predicate: { kind: "header", location: "request", name: "authorization" } }], expected: true },
    { name: "a method that was not used", clauses: [{ negated: false, predicate: { kind: "method", methods: ["POST"] } }], expected: false },
    { name: "text found in the response", clauses: [{ negated: false, predicate: { kind: "substring", location: "response", value: "shippingAddress" } }], expected: true },
  ];

  for (const { name, clauses, expected } of cases) {
    test(`returns ${expected} for ${name}`, () => {
      assert.equal(sliceMatches(clauses, exchange), expected);
    });
  }
});

describe("historyEntry", () => {
  const traffic = demoTraffic();

  test("reports the response body length, not the whole message", () => {
    const exchange = traffic.exchange("orderBob");

    assert.equal(historyEntry(exchange).length, checkedMessage(exchange.response).bodyLength);
  });

  test("reports the content type without its parameters", () => {
    assert.equal(historyEntry(traffic.exchange("orderBob")).mimeType, "application/json");
  });

  test("splits the URL into host and path with query", () => {
    const entry = historyEntry(traffic.exchange("productSearch"));

    assert.equal(entry.host, API_HOST);
    assert.equal(entry.path, "/v1/products?category=kitchen");
  });
});
