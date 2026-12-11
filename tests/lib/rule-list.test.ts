import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { MAX_RULE_CONDITION_LEN, moveRule, removeRule, toggleRule, validateRuleCondition } from "$lib/rule-list";

type Rule = { id: string; enabled: boolean };

const rules: Rule[] = [
  { id: "strip-cookies", enabled: true },
  { id: "add-auth-header", enabled: true },
  { id: "rewrite-host", enabled: false },
];

function ids(list: readonly { id: string }[]): string[] {
  return list.map((rule) => rule.id);
}

describe("validateRuleCondition", () => {
  test("accepts a plain text condition", () => {
    assert.equal(validateRuleCondition("api.example.com", false), null);
  });

  test("accepts a valid regular expression", () => {
    assert.equal(validateRuleCondition("^/api/v[0-9]+/", true), null);
  });

  test("rejects a blank condition", () => {
    for (const condition of ["", "   "]) {
      assert.notEqual(validateRuleCondition(condition, false), null, JSON.stringify(condition));
    }
  });

  test("accepts a condition at the length limit and rejects one past it", () => {
    const atLimit = "a".repeat(MAX_RULE_CONDITION_LEN);

    assert.equal(validateRuleCondition(atLimit, false), null);
    assert.notEqual(validateRuleCondition(`${atLimit}a`, false), null);
  });

  test("measures the length after trimming surrounding whitespace", () => {
    const padded = `  ${"a".repeat(MAX_RULE_CONDITION_LEN)}  `;

    assert.equal(validateRuleCondition(padded, false), null);
  });

  test("rejects an invalid regular expression only when the rule is a regex", () => {
    const unbalanced = "/api/(users";

    assert.notEqual(validateRuleCondition(unbalanced, true), null);
    assert.equal(validateRuleCondition(unbalanced, false), null);
  });
});

describe("moveRule", () => {
  test("swaps a rule with the one above it", () => {
    assert.deepEqual(ids(moveRule(rules, "add-auth-header", -1)), ["add-auth-header", "strip-cookies", "rewrite-host"]);
  });

  test("swaps a rule with the one below it", () => {
    assert.deepEqual(ids(moveRule(rules, "add-auth-header", 1)), ["strip-cookies", "rewrite-host", "add-auth-header"]);
  });

  test("returns the list unchanged when the rule is already at that end", () => {
    assert.equal(moveRule(rules, "strip-cookies", -1), rules);
    assert.equal(moveRule(rules, "rewrite-host", 1), rules);
  });

  test("returns the list unchanged when the rule does not exist", () => {
    assert.equal(moveRule(rules, "missing-rule", 1), rules);
  });

  test("leaves the original list in its order", () => {
    moveRule(rules, "add-auth-header", -1);

    assert.deepEqual(ids(rules), ["strip-cookies", "add-auth-header", "rewrite-host"]);
  });
});

describe("removeRule", () => {
  test("selects the rule that takes the removed rule's place", () => {
    const { next, nextSelectedId } = removeRule(rules, "add-auth-header");

    assert.deepEqual(ids(next), ["strip-cookies", "rewrite-host"]);
    assert.equal(nextSelectedId, "rewrite-host");
  });

  test("selects the new last rule when the last rule is removed", () => {
    assert.equal(removeRule(rules, "rewrite-host").nextSelectedId, "add-auth-header");
  });

  test("selects nothing when the only rule is removed", () => {
    const { next, nextSelectedId } = removeRule([rules[0]], "strip-cookies");

    assert.deepEqual(next, []);
    assert.equal(nextSelectedId, null);
  });
});

describe("toggleRule", () => {
  test("flips the enabled state of the matching rule only", () => {
    const next = toggleRule(rules, "rewrite-host");

    assert.deepEqual(next.map((rule) => rule.enabled), [true, true, true]);
  });

  test("leaves the original rule objects unchanged", () => {
    toggleRule(rules, "strip-cookies");

    assert.equal(rules[0].enabled, true);
  });
});
