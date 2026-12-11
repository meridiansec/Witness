import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { bytesFromBase64 } from "$lib/base64-bytes";
import {
  FUZZ_RATE_LIMITED_ORDER_ID,
  FUZZ_RESULT_TAB_ID,
  FUZZ_SETUP_TAB_ID,
  buildFuzz,
  fuzzTemplate,
} from "$lib/demo/fuzz";
import { ALICE_ORDER_ID, BOB_ORDER_ID, FUZZ_FIRST_ORDER_ID, FUZZ_LAST_ORDER_ID } from "$lib/demo/story";
import { findTestPositions, generatePayloads, processPayloads } from "$lib/intruder";
import type { IntruderResultTabSnapshot, IntruderTabSnapshot } from "$lib/types";

import { demoStory } from "../../support/demo";
import { httpText } from "../../support/http";

function orderIds(): string[] {
  const ids: string[] = [];
  for (let id = FUZZ_FIRST_ORDER_ID; id <= FUZZ_LAST_ORDER_ID; id += 1) ids.push(String(id));
  return ids;
}

describe("fuzzTemplate", () => {
  test("marks exactly one position, the order id in the path", () => {
    const template = fuzzTemplate(demoStory());

    const positions = findTestPositions(template);

    assert.equal(positions.length, 1);
    assert.equal(positions[0].original, String(BOB_ORDER_ID));
    assert.ok(template.startsWith(`GET /v1/orders/§${BOB_ORDER_ID}§ HTTP/1.1\n`));
  });
});

const fuzz = await buildFuzz(demoStory());

describe("buildFuzz", () => {
  const setup = fuzz.workspace.tabs.find((tab): tab is IntruderTabSnapshot => tab.kind === "setup");
  const resultTab = fuzz.workspace.tabs.find((tab): tab is IntruderResultTabSnapshot => tab.kind === "result");
  const [scan] = setup?.scans ?? [];

  test("configures the setup tab as a single-position number range with one processing rule", () => {
    assert.equal(setup?.id, FUZZ_SETUP_TAB_ID);
    assert.equal(setup?.mode, "single");
    assert.equal(setup?.warehouse.type, "numbers");
    assert.equal(setup?.warehouse.processing.length, 1);
  });

  test("caps the request rate and turns Smart throttle on", () => {
    assert.ok((setup?.requestsPerSecond ?? 0) >= 1);
    assert.equal(setup?.smartThrottle, true);
  });

  test("stores the template with its position marker in the setup tab", () => {
    assert.equal(httpText(bytesFromBase64(setup?.request ?? "")), fuzzTemplate(demoStory()));
  });

  test("generates one payload per order id in the range from the tab's own settings", async () => {
    assert.ok(setup);

    const payloads = await processPayloads(generatePayloads(setup.warehouse).payloads, setup.warehouse.processing);

    assert.deepEqual(payloads, orderIds());
  });

  test("records one result per payload, in payload order", () => {
    assert.deepEqual(fuzz.results.map((result) => result.row.payload), orderIds());
    assert.equal(fuzz.results.length, 16);
  });

  test("plans the same rows in the scan session as it has results", () => {
    assert.deepEqual(scan?.session.payloadRows, orderIds().map((id) => [id]));
    assert.equal(scan?.session.totalRequests, fuzz.results.length);
  });

  test("answers 200 only for the two orders that exist", () => {
    const found = fuzz.results.filter((result) => result.row.status === 200).map((result) => result.row.payload);

    assert.deepEqual(found, [String(ALICE_ORDER_ID), String(BOB_ORDER_ID)]);
  });

  test("returns different lengths for the two orders that exist", () => {
    const [own, other] = fuzz.results.filter((result) => result.row.status === 200);

    assert.notEqual(own.row.length, other.row.length);
  });

  test("meets the rate limit on exactly one request", () => {
    const limited = fuzz.results.filter((result) => result.row.status === 429).map((result) => result.row.payload);

    assert.deepEqual(limited, [String(FUZZ_RATE_LIMITED_ORDER_ID)]);
  });

  test("answers 404 for every other id", () => {
    const others = fuzz.results.filter((result) => ![200, 429].includes(result.row.status ?? 0));

    assert.equal(others.length, 13);
    for (const result of others) assert.equal(result.row.status, 404, result.row.payload);
  });

  test("reports each result's length as the size of its response", () => {
    for (const result of fuzz.results) assert.equal(result.row.length, result.response.length, result.row.payload);
  });

  test("gives results unique ids and consecutive sequence numbers from 1", () => {
    assert.equal(new Set(fuzz.results.map((result) => result.row.id)).size, fuzz.results.length);
    assert.deepEqual(fuzz.results.map((result) => result.row.sequence), fuzz.results.map((_, index) => index + 1));
  });

  test("requests the payload's order id in each result", () => {
    for (const result of fuzz.results) {
      assert.ok(httpText(result.request).startsWith(`GET /v1/orders/${result.row.payload} HTTP/1.1\n`), result.row.payload);
    }
  });

  test("highlights exactly the injected id in each result request", () => {
    for (const result of fuzz.results) {
      const [range] = result.row.modifiedRanges;

      assert.equal(httpText(result.request).slice(range.from, range.to), result.row.payload);
    }
  });

  test("lists the stored scan in the setup tab so the app keeps its results", () => {
    assert.equal(scan?.session.id, fuzz.scanId);
    assert.equal(setup?.activeScanId, fuzz.scanId);
  });

  test("keeps result rows in the database and only their count in the workspace", () => {
    assert.deepEqual(scan?.results, []);
    assert.equal(scan?.resultCount, fuzz.results.length);
  });

  test("marks the scan as complete with nothing left to send", () => {
    assert.equal(scan?.nextPayloadIndex, scan?.session.payloadRows.length);
    assert.equal(scan?.stopped, false);
    assert.ok(Date.parse(fuzz.completedAt) > Date.parse(fuzz.startedAt));
  });

  test("preselects the result for Bob's order", () => {
    const selected = fuzz.results.find((result) => result.row.id === scan?.selectedResultId);

    assert.equal(selected?.row.payload, String(BOB_ORDER_ID));
  });

  test("opens a result tab that points at the setup tab and its scan", () => {
    assert.equal(resultTab?.id, FUZZ_RESULT_TAB_ID);
    assert.equal(resultTab?.sourceTabId, FUZZ_SETUP_TAB_ID);
    assert.equal(resultTab?.scanId, fuzz.scanId);
  });

  test("reserves an id for the next tab above every existing one", () => {
    assert.ok(fuzz.workspace.nextTabId > Math.max(...fuzz.workspace.tabs.map((tab) => tab.id)));
  });
});
