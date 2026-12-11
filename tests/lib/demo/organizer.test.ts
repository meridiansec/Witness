import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  FINDING_FOLDER,
  FINDING_TITLE,
  ORGANIZER_STAGES,
  ORGANIZER_TAGS,
  STAGE_CONFIRMED,
  buildOrganizerBundle,
} from "$lib/demo/organizer";

import { demoStory, demoTraffic } from "../../support/demo";

describe("buildOrganizerBundle", () => {
  const story = demoStory();
  const traffic = demoTraffic(story);
  const bundle = buildOrganizerBundle(story, traffic);
  const finding = bundle.items.find((item) => item.title === FINDING_TITLE);

  test("creates the Authorization, Authentication and Checkout folders", () => {
    assert.deepEqual(bundle.folders.map((folder) => folder.name), ["Authorization", "Authentication", "Checkout"]);
  });

  test("gives folders and items unique ids", () => {
    const ids = [...bundle.folders, ...bundle.items].map((entry) => entry.id);

    assert.equal(new Set(ids).size, ids.length);
  });

  test("files each item in a folder of the bundle or leaves it unfiled", () => {
    const folderIds = new Set(bundle.folders.map((folder) => folder.id));

    for (const item of bundle.items) {
      assert.ok(item.folderId === null || folderIds.has(item.folderId), item.title);
    }
  });

  test("uses only stages the workspace defines", () => {
    const stageIds = new Set(ORGANIZER_STAGES.map((stage) => stage.id));

    for (const item of bundle.items) {
      assert.ok(item.stageId === null || stageIds.has(item.stageId), item.title);
    }
  });

  test("uses every stage at least once", () => {
    for (const stage of ORGANIZER_STAGES) {
      assert.ok(bundle.items.some((item) => item.stageId === stage.id), stage.name);
    }
  });

  test("uses only tags the workspace gives a colour", () => {
    const defined = new Set(ORGANIZER_TAGS.map((tag) => tag.name));

    for (const item of bundle.items) {
      for (const tag of item.tags) assert.ok(defined.has(tag), `${item.title}: ${tag}`);
    }
  });

  test("links each item to the History exchange it was saved from", () => {
    for (const item of bundle.items) {
      const exchange = traffic.exchanges.find((candidate) => candidate.id === item.historyId);

      assert.ok(exchange, item.title);
      assert.deepEqual(item.request, exchange.request, item.title);
      assert.deepEqual(item.response, exchange.response, item.title);
    }
  });

  test("records the status of each item's response", () => {
    for (const item of bundle.items) {
      const exchange = traffic.exchanges.find((candidate) => candidate.id === item.historyId);

      assert.equal(item.status, exchange?.status, item.title);
    }
  });

  test("files the finding as confirmed in the Authorization folder", () => {
    const folder = bundle.folders.find((candidate) => candidate.id === finding?.folderId);

    assert.equal(folder?.name, FINDING_FOLDER);
    assert.equal(finding?.stageId, STAGE_CONFIRMED);
  });

  test("saves the finding from the exchange that returned Bob's order", () => {
    assert.equal(finding?.historyId, traffic.exchange("orderBob").id);
  });

  test("writes the finding up with a summary, steps, impact and a recommendation", () => {
    for (const heading of ["SUMMARY", "STEPS TO REPRODUCE", "IMPACT", "RECOMMENDATION"]) {
      assert.ok(finding?.notes.includes(`${heading}\n`), heading);
    }
  });

  test("gives every item a note", () => {
    for (const item of bundle.items) assert.ok(item.notes.trim().length > 0, item.title);
  });
});
