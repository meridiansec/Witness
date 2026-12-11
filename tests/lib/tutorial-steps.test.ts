import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { buildTourSteps, type TourContext, type TourHost } from "$lib/tutorial-steps";

const steps = buildTourSteps({ mod: (key) => `Ctrl+${key}` });

function recordingContext(): { context: TourContext; calls: string[] } {
  const calls: string[] = [];
  const host: TourHost = {
    openTab: (tab) => void calls.push(`tab:${tab}`),
    openSettings: (section) => void calls.push(`settings:${section}`),
    selectHistoryEntry: (id) => void calls.push(`history:${id}`),
    openReplayTab: (id) => void calls.push(`replay:${id}`),
    openFuzzTab: (id) => void calls.push(`fuzz:${id}`),
    openFlow: (id) => void calls.push(`flow:${id}`),
    openSlices: () => void calls.push("slices:open"),
    closeSlices: () => void calls.push("slices:close"),
    openFirstArtifact: () => void calls.push("artifact:first"),
  };
  const anchors = {
    findingHistoryId: "finding",
    replaySearchTabId: 2,
    replayOrderTabId: 1,
    fuzzSetupTabId: 2,
    fuzzResultTabId: 3,
    flowId: "flow",
  };
  return { context: { host, anchors, clickText: () => {} }, calls };
}

describe("buildTourSteps", () => {
  test("gives every step a chapter, a title and a body", () => {
    for (const step of steps) {
      assert.ok(step.chapter && step.title && step.body.trim(), step.title);
    }
  });

  test("uses each title once", () => {
    const titles = steps.map((step) => step.title);

    assert.deepEqual(titles, [...new Set(titles)]);
  });

  test("keeps the steps of a chapter together", () => {
    const order = steps.map((step) => step.chapter).filter((chapter, index, all) => chapter !== all[index - 1]);

    assert.deepEqual(order, [...new Set(order)]);
  });

  test("arranges the app at the first step of every chapter", () => {
    const openers = steps.filter((step, index) => step.chapter !== steps[index - 1]?.chapter);

    for (const step of openers) {
      assert.equal(typeof step.prepare, "function", step.chapter);
    }
  });

  test("keeps the tour to about thirty cards", () => {
    assert.ok(steps.length >= 28 && steps.length <= 32, `${steps.length} steps`);
  });

  test("covers every workspace and the settings sections that change how you test", async () => {
    const { context, calls } = recordingContext();

    for (const step of steps) await step.prepare?.(context);

    const visited = new Set(calls);
    for (const tab of ["Proxy", "History", "Site Map", "Replay", "Fuzz", "Organizer", "Artifacts", "ID+", "Decoder", "Comparer", "Scope", "AI", "JScout", "Flows", "Logs"]) {
      assert.ok(visited.has(`tab:${tab}`), tab);
    }
    for (const section of ["proxy", "ai", "miscellaneous"]) {
      assert.ok(visited.has(`settings:${section}`), section);
    }
  });

  test("opens the demo items the steps describe", async () => {
    const { context, calls } = recordingContext();

    for (const step of steps) await step.prepare?.(context);

    for (const call of ["history:finding", "replay:2", "replay:1", "fuzz:2", "fuzz:3", "flow:flow", "slices:open", "artifact:first"]) {
      assert.ok(calls.includes(call), call);
    }
  });

  test("makes room beside the Slices dialog and closes it before the next step", async () => {
    const index = steps.findIndex((step) => step.title === "Slices");
    const { context, calls } = recordingContext();

    assert.equal(steps[index]?.makeRoom, true);
    assert.equal(steps[index]?.target, '[data-tour="slices"]');
    await steps[index + 1]?.prepare?.(context);
    assert.ok(calls.includes("slices:close"));
    assert.ok(steps.filter((step) => step.makeRoom).every((step) => step.title === "Slices"));
  });

  test("opens Replay without identities before ID+, then the identity tab after", () => {
    const replayBeforeId = steps.findIndex((step) => step.chapter === "Replay");
    const idPlus = steps.findIndex((step) => step.title === "ID+");
    const sendAsIdentities = steps.findIndex((step) => step.title === "Send as each identity");

    assert.ok(replayBeforeId < idPlus);
    assert.ok(idPlus < sendAsIdentities);
  });

  test("marks the first card of a named feature", () => {
    const features = steps.filter((step) => step.feature).map((step) => step.title);

    assert.deepEqual(features, [
      "Intercept",
      "Slices",
      "Replay",
      "Fuzz",
      "Organizer",
      "Artifacts",
      "ID+",
      "Decoder",
      "Comparer",
      "Scope",
      "Flows",
      "JScout",
      "Forge",
      "Logs",
      "Environment variables",
    ]);
  });

  test("renders shortcuts with the platform's modifier", () => {
    const mac = buildTourSteps({ mod: (key) => `⌘${key}` });

    assert.ok(mac.some((step) => step.body.includes("<kbd>⌘R</kbd>")));
    assert.ok(steps.some((step) => step.body.includes("<kbd>Ctrl+R</kbd>")));
  });

  test("keeps network addresses out of the copy", () => {
    for (const step of steps) {
      assert.doesNotMatch(step.body, /localhost|\b\d{1,3}(\.\d{1,3}){3}\b/, step.title);
    }
  });

  test("does not mention the demo store, order numbers, or a contents menu", () => {
    for (const step of steps) {
      assert.doesNotMatch(step.body, /Harbor|50217|50218|Contents|authorized to test/i, step.title);
    }
  });

  test("opens on Welcome to Witness and ends with a donate line", () => {
    const last = steps.at(-1);

    assert.equal(steps[0]?.title, "Welcome to Witness");
    assert.equal(last?.title, "You're ready");
    assert.match(last?.body ?? "", /meridiansecuritylabs\.com\/donate/);
  });
});
