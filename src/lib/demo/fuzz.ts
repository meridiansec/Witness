// Fuzz: a setup tab that walks the order id, and one completed sweep whose results
// show two orders answering 200 where only one belongs to the sender.

import { base64FromBytes } from "$lib/base64-bytes";
import type { FuzzResultEntry } from "$lib/fuzz-results";
import { SMART_THROTTLE_BASE_BACKOFF_MS } from "$lib/fuzz-throttle";
import { normalizeHttpLineEndings } from "$lib/http-message";
import {
  createIntruderTab,
  createPayloadWarehouse,
  finalizeRenderedTestRequest,
  findTestPositions,
  generatePayloads,
  planPayloadRows,
  processPayloads,
  renderTestRequestValuesWithRanges,
} from "$lib/intruder";
import type {
  IntruderResult,
  IntruderResultTabSnapshot,
  IntruderScanSnapshot,
  IntruderStateSnapshot,
  IntruderTabSnapshot,
  PayloadProcessingRule,
} from "$lib/types";

import { demoSuffix } from "./ids";
import { statusOf, textOf, utf8 } from "./http";
import { orderLookup, orderRequest, rateLimited } from "./server";
import { BOB_ORDER_ID, FUZZ_FIRST_ORDER_ID, FUZZ_LAST_ORDER_ID, type Story } from "./story";

export const FUZZ_SETUP_TAB_ID = 1;
export const FUZZ_RESULT_TAB_ID = 2;
export const FUZZ_TAB_TITLE = "Order IDs";
export const FUZZ_SCAN_NAME = "Order ID sweep";
/** The one order id whose request was refused with 429 during the sweep. */
export const FUZZ_RATE_LIMITED_ORDER_ID = 50221;

const SCAN_STARTED_SECONDS_AGO = 330;
const REQUEST_SPACING_MS = 90;

export type DemoFuzz = {
  scanId: string;
  scanName: string;
  startedAt: string;
  completedAt: string;
  /** Result rows with their request and response, in the order they were sent. */
  results: FuzzResultEntry[];
  workspace: IntruderStateSnapshot;
};

/**
 * The captured order lookup with its id marked as the one test position. Line
 * endings are the editor's, as they are after "Send to Fuzz".
 */
export function fuzzTemplate(story: Story): string {
  const recorded = normalizeHttpLineEndings(textOf(orderRequest(BOB_ORDER_ID, story.accounts.alice)));
  return recorded.replace(`/v1/orders/${BOB_ORDER_ID} `, `/v1/orders/§${BOB_ORDER_ID}§ `);
}

const URL_ENCODE_RULE: PayloadProcessingRule = {
  id: `rule-${demoSuffix("fuzz-rule:url-encode")}`,
  enabled: true,
  type: "encode",
  value: "",
  match: "",
  replacement: "",
  useRegex: false,
  caseSensitive: true,
  start: "0",
  length: "1",
  operation: "url",
};

export async function buildFuzz(story: Story): Promise<DemoFuzz> {
  const template = fuzzTemplate(story);
  const positions = findTestPositions(template);

  const tab = createIntruderTab(FUZZ_SETUP_TAB_ID, utf8(template), true);
  tab.title = FUZZ_TAB_TITLE;
  tab.mode = "single";
  tab.scanName = FUZZ_SCAN_NAME;
  tab.warehouse = {
    ...createPayloadWarehouse(story.now),
    type: "numbers",
    numbers: { mode: "sequential", from: String(FUZZ_FIRST_ORDER_ID), to: String(FUZZ_LAST_ORDER_ID), step: "1", count: "" },
    processing: [URL_ENCODE_RULE],
  };
  tab.requestsPerSecond = 5;
  tab.smartThrottle = true;
  tab.rateLimitStatusesText = "503";

  const generated = generatePayloads(tab.warehouse);
  const payloads = await processPayloads(generated.payloads, tab.warehouse.processing);
  const plan = planPayloadRows(tab.mode, [{ payloads, repeatIndefinitely: generated.repeatIndefinitely }], positions.length);

  const started = story.ago(SCAN_STARTED_SECONDS_AGO);
  const scanId = `${started.getTime()}-${demoSuffix("fuzz-scan:order-id-sweep")}`;
  const results = plan.rows.map((values, payloadIndex): FuzzResultEntry => {
    const sequence = payloadIndex + 1;
    const rendered = finalizeRenderedTestRequest(renderTestRequestValuesWithRanges(template, positions, values));
    const orderId = Number(values[0]);
    const durationMs = 44 + ((orderId * 7) % 23);
    const answeredAt = new Date(started.getTime() + sequence * REQUEST_SPACING_MS + durationMs);
    const response = orderId === FUZZ_RATE_LIMITED_ORDER_ID
      ? rateLimited(answeredAt)
      : orderLookup(story, orderId, story.accounts.alice, answeredAt);
    const row: IntruderResult = {
      id: `${scanId}-${sequence}`,
      sequence,
      position: 1,
      payloadIndex,
      payload: values.join(" | "),
      payloads: [...values],
      modifiedRanges: rendered.ranges.map((range) => ({ ...range })),
      status: statusOf(response),
      length: response.length,
      durationMs,
      error: "",
    };
    return { row, request: utf8(rendered.value), response };
  });
  const completed = new Date(started.getTime() + (results.length + 1) * REQUEST_SPACING_MS + 60);
  const finding = results.find((result) => result.row.payload === String(BOB_ORDER_ID));

  const scan: IntruderScanSnapshot = {
    name: FUZZ_SCAN_NAME,
    session: {
      id: scanId,
      template: base64FromBytes(utf8(template)),
      tls: true,
      mode: tab.mode,
      payloadRows: plan.rows,
      totalRequests: plan.rows.length,
      repeatIndefinitely: false,
      // The sweep ran before a rate cap was set, which is how it met the 429.
      requestsPerSecond: 0,
      smartThrottle: false,
      rateLimitStatuses: [],
      effectiveRequestsPerSecond: 0,
      throttleCeilingPerSecond: 0,
      throttleBackoffMs: SMART_THROTTLE_BASE_BACKOFF_MS,
      throttleRecovered: true,
      theme: "dark",
    },
    startedAt: started.toISOString(),
    completedAt: completed.toISOString(),
    running: false,
    stopped: false,
    stopRequested: false,
    currentRequestId: null,
    nextPayloadIndex: plan.rows.length,
    throttle: null,
    // Rows live in the project database; the workspace keeps only their count.
    results: [],
    resultCount: results.length,
    selectedResultId: finding?.row.id ?? null,
    error: "",
    persistenceError: "",
  };

  const setupTab: IntruderTabSnapshot = {
    ...tab,
    request: base64FromBytes(tab.request),
    scans: [scan],
    activeScanId: scanId,
  };
  const resultTab: IntruderResultTabSnapshot = {
    kind: "result",
    id: FUZZ_RESULT_TAB_ID,
    title: scan.name,
    groupId: null,
    sourceTabId: FUZZ_SETUP_TAB_ID,
    scanId,
  };

  return {
    scanId,
    scanName: FUZZ_SCAN_NAME,
    startedAt: scan.startedAt,
    completedAt: completed.toISOString(),
    results,
    workspace: {
      tabs: [setupTab, resultTab],
      activeTabId: FUZZ_SETUP_TAB_ID,
      nextTabId: FUZZ_RESULT_TAB_ID + 1,
      editorDraft: null,
    },
  };
}
