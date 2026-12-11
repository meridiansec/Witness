import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { FINDINGS_ARTIFACT, TEST_PLAN_ARTIFACT, buildArtifacts } from "$lib/demo/artifacts";
import { ALICE_ORDER_ID, BOB_ORDER_ID } from "$lib/demo/story";
import { renderForgeMarkdown } from "$lib/forge-markdown";

import { demoStory } from "../../support/demo";

describe("buildArtifacts", () => {
  const artifacts = buildArtifacts(demoStory());
  const findings = artifacts.find((artifact) => artifact.name === FINDINGS_ARTIFACT);

  test("writes the findings summary and the test plan", () => {
    assert.deepEqual(artifacts.map((artifact) => artifact.name), [FINDINGS_ARTIFACT, TEST_PLAN_ARTIFACT]);
  });

  test("uses names the artifact library accepts", () => {
    for (const artifact of artifacts) assert.doesNotMatch(artifact.name, /[/\\]/, artifact.name);
  });

  test("covers scope, evidence, impact and recommendation in the findings summary", () => {
    for (const heading of ["## Scope", "### Evidence", "### Impact", "### Recommendation"]) {
      assert.ok(findings?.body.includes(`${heading}\n`), heading);
    }
  });

  test("names both orders in the findings summary", () => {
    assert.ok(findings?.body.includes(`/v1/orders/${ALICE_ORDER_ID}`));
    assert.ok(findings?.body.includes(`/v1/orders/${BOB_ORDER_ID}`));
  });

  test("renders every table as a table", () => {
    for (const artifact of artifacts) {
      const tables = artifact.body.split("\n").filter((line) => /^\| --- /.test(line)).length;
      const rendered = renderForgeMarkdown(artifact.body).split("<table>").length - 1;

      assert.equal(rendered, tables, artifact.name);
    }
  });

  test("mentions no host outside the reserved .example domain", () => {
    for (const artifact of artifacts) {
      for (const [host] of artifact.body.matchAll(/\b[a-z0-9-]+(?:\.[a-z0-9-]+)+\.[a-z]{2,}\b/g)) {
        assert.ok(host.endsWith(".example"), `${artifact.name} mentions ${host}`);
      }
    }
  });
});
