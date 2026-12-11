import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  clonePayloadWarehouse,
  createIntruderTab,
  createPayloadWarehouse,
  finalizeRenderedTestRequest,
  findTestPositions,
  generatePayloads,
  MAX_INTRUDER_REQUESTS,
  planPayloadRows,
  processPayloads,
  renderTestRequest,
  renderTestRequestValuesWithRanges,
  trimResultRows,
  type GeneratedPayloads,
} from "$lib/intruder";
import type { IntruderResult, PayloadProcessingRule, PayloadProcessingRuleType, PayloadWarehouse } from "$lib/types";

function finite(...payloads: string[]): GeneratedPayloads {
  return { payloads, repeatIndefinitely: false };
}

function continuous(payload = ""): GeneratedPayloads {
  return { payloads: [payload], repeatIndefinitely: true };
}

function numbered(count: number): GeneratedPayloads {
  return finite(...Array.from({ length: count }, (_, index) => String(index)));
}

function warehouse(type: PayloadWarehouse["type"], edit: (value: PayloadWarehouse) => void = () => {}): PayloadWarehouse {
  const value = createPayloadWarehouse();
  value.type = type;
  edit(value);
  return value;
}

function rule(type: PayloadProcessingRuleType, fields: Partial<PayloadProcessingRule> = {}): PayloadProcessingRule {
  return {
    id: `rule-${type}`,
    enabled: true,
    type,
    value: "",
    match: "",
    replacement: "",
    useRegex: false,
    caseSensitive: false,
    start: "0",
    length: "1",
    operation: "",
    ...fields,
  };
}

function resultRow(id: string): IntruderResult {
  return {
    id,
    sequence: Number(id.slice(1)),
    position: 0,
    payloadIndex: 0,
    payload: "",
    payloads: [],
    modifiedRanges: [],
    status: 200,
    length: 0,
    durationMs: 0,
    error: "",
  };
}

describe("planPayloadRows", () => {
  test("sends each value once into the first position in single mode", () => {
    const plan = planPayloadRows("single", [finite("admin", "root")], 2);

    assert.deepEqual(plan.rows, [["admin"], ["root"]]);
  });

  test("places the same value in every position in spread mode", () => {
    const plan = planPayloadRows("spread", [finite("admin", "root")], 2);

    assert.deepEqual(plan.rows, [["admin", "admin"], ["root", "root"]]);
  });

  test("pairs values by index and stops at the shortest set in map mode", () => {
    const plan = planPayloadRows("map", [finite("alice", "bob", "carol"), finite("pass1", "pass2")], 2);

    assert.deepEqual(plan.rows, [["alice", "pass1"], ["bob", "pass2"]]);
  });

  test("holds a continuous set at its value while a finite set advances in map mode", () => {
    const plan = planPayloadRows("map", [continuous("token"), finite("alice", "bob")], 2);

    assert.deepEqual(plan, { rows: [["token", "alice"], ["token", "bob"]], repeatIndefinitely: false });
  });

  test("repeats indefinitely in map mode when every set is continuous", () => {
    const plan = planPayloadRows("map", [continuous(), continuous()], 2);

    assert.equal(plan.repeatIndefinitely, true);
  });

  test("produces every combination in position order in combine mode", () => {
    const plan = planPayloadRows("combine", [finite("alice", "bob"), finite("pass1", "pass2")], 2);

    assert.deepEqual(plan.rows, [
      ["alice", "pass1"],
      ["alice", "pass2"],
      ["bob", "pass1"],
      ["bob", "pass2"],
    ]);
  });

  test(`accepts a combine attack of exactly ${MAX_INTRUDER_REQUESTS} requests`, () => {
    const plan = planPayloadRows("combine", [numbered(50), numbered(MAX_INTRUDER_REQUESTS / 50)], 2);

    assert.equal(plan.rows.length, MAX_INTRUDER_REQUESTS);
  });

  test(`rejects a combine attack of more than ${MAX_INTRUDER_REQUESTS} requests`, () => {
    const sets = [numbered(MAX_INTRUDER_REQUESTS / 50), numbered(50), numbered(2)];

    assert.throws(() => planPayloadRows("combine", sets, 3), /per-run limit/);
  });

  test("rejects continuous sets in combine mode", () => {
    assert.throws(() => planPayloadRows("combine", [continuous(), finite("alice")], 2));
  });

  for (const mode of ["map", "combine"] as const) {
    test(`requires one set per position in ${mode} mode`, () => {
      assert.throws(() => planPayloadRows(mode, [finite("alice")], 2));
    });
  }

  test("rejects a plan without values to send", () => {
    assert.throws(() => planPayloadRows("single", [finite()], 1));
    assert.throws(() => planPayloadRows("single", [], 1));
  });
});

describe("generatePayloads", () => {
  describe("list", () => {
    test("uses each non-empty line as a payload", () => {
      const generated = generatePayloads(warehouse("list", (value) => {
        value.list.text = "admin\r\n\nroot\n";
      }));

      assert.deepEqual(generated.payloads, ["admin", "root"]);
    });
  });

  describe("numbers", () => {
    function numbers(from: string, to: string, step: string, count = "", mode: "sequential" | "random" = "sequential") {
      return warehouse("numbers", (value) => {
        value.numbers = { mode, from, to, step, count };
      });
    }

    test("counts through an inclusive range by the step", () => {
      assert.deepEqual(generatePayloads(numbers("10", "20", "5")).payloads, ["10", "15", "20"]);
    });

    test("counts down when the range starts above its end", () => {
      assert.deepEqual(generatePayloads(numbers("3", "1", "1")).payloads, ["3", "2", "1"]);
    });

    test("reaches the end of a range with a decimal step despite rounding error", () => {
      assert.deepEqual(generatePayloads(numbers("0", "0.3", "0.1")).payloads, ["0", "0.1", "0.2", "0.3"]);
    });

    test("stops after the requested count", () => {
      assert.deepEqual(generatePayloads(numbers("1", "100", "1", "3")).payloads, ["1", "2", "3"]);
    });

    test("picks random values on the step grid within the range", (context) => {
      const draws = [0, 0.5, 0.999];
      context.mock.method(Math, "random", () => draws.shift() ?? 0);

      const generated = generatePayloads(numbers("10", "20", "5", "3", "random"));

      assert.deepEqual(generated.payloads, ["10", "15", "20"]);
    });

    test(`accepts a range of exactly ${MAX_INTRUDER_REQUESTS} values`, () => {
      const generated = generatePayloads(numbers("1", String(MAX_INTRUDER_REQUESTS), "1"));

      assert.equal(generated.payloads.length, MAX_INTRUDER_REQUESTS);
    });

    test(`rejects a range of more than ${MAX_INTRUDER_REQUESTS} values`, () => {
      assert.throws(() => generatePayloads(numbers("0", String(MAX_INTRUDER_REQUESTS), "1")), /limit/);
    });

    describe("rejects an invalid configuration", () => {
      const cases = [
        { name: "a zero step", config: ["1", "10", "0"] },
        { name: "a negative step", config: ["1", "10", "-1"] },
        { name: "a start that is not a number", config: ["one", "10", "1"] },
        { name: "a fractional count", config: ["1", "10", "1", "2.5"] },
      ];

      for (const { name, config } of cases) {
        test(name, () => {
          const [from, to, step, count] = config;

          assert.throws(() => generatePayloads(numbers(from, to, step, count)));
        });
      }
    });
  });

  describe("null payloads", () => {
    test("produces the requested number of empty payloads", () => {
      const generated = generatePayloads(warehouse("null", (value) => {
        value.nullPayload = { mode: "count", count: "3" };
      }));

      assert.deepEqual(generated, { payloads: ["", "", ""], repeatIndefinitely: false });
    });

    test("produces one continuous empty payload in infinite mode", () => {
      const generated = generatePayloads(warehouse("null", (value) => {
        value.nullPayload = { mode: "infinite", count: "" };
      }));

      assert.deepEqual(generated, { payloads: [""], repeatIndefinitely: true });
    });
  });

  describe("brute force", () => {
    function bruteForce(characterSet: string, minLength: string, maxLength: string) {
      return warehouse("bruteForce", (value) => {
        value.bruteForce = { characterSet, minLength, maxLength };
      });
    }

    test("produces every string of each length, shortest first", () => {
      assert.deepEqual(generatePayloads(bruteForce("ab", "1", "2")).payloads, ["a", "b", "aa", "ab", "ba", "bb"]);
    });

    test("ignores repeated characters in the character set", () => {
      assert.deepEqual(generatePayloads(bruteForce("aab", "1", "1")).payloads, ["a", "b"]);
    });

    test("rejects a configuration that would exceed the request limit", () => {
      const lettersAndDigits = "abcdefghijklmnopqrstuvwxyz0123456789";

      assert.throws(() => generatePayloads(bruteForce(lettersAndDigits, "1", "3")), /per-run limit/);
    });

    test("rejects a minimum length above the maximum", () => {
      assert.throws(() => generatePayloads(bruteForce("ab", "3", "2")));
    });
  });

  describe("dates", () => {
    function dates(from: string, to: string, fields: Partial<PayloadWarehouse["dates"]> = {}) {
      return warehouse("dates", (value) => {
        value.dates = { ...value.dates, from, to, step: "1", unit: "days", formatMode: "preset", format: "yyyy-MM-dd", ...fields };
      });
    }

    test("steps from the start date to the end date inclusive", () => {
      const generated = generatePayloads(dates("2024-02-27", "2024-03-01"));

      assert.deepEqual(generated.payloads, ["2024-02-27", "2024-02-28", "2024-02-29", "2024-03-01"]);
    });

    test("steps by weeks", () => {
      const generated = generatePayloads(dates("2025-01-01", "2025-01-15", { unit: "weeks" }));

      assert.deepEqual(generated.payloads, ["2025-01-01", "2025-01-08", "2025-01-15"]);
    });

    test("writes dates in a custom format", () => {
      const generated = generatePayloads(dates("2025-03-07", "2025-03-07", { formatMode: "custom", customFormat: "dd.MM.yyyy" }));

      assert.deepEqual(generated.payloads, ["07.03.2025"]);
    });

    test("writes unpadded month and day for single-letter tokens", () => {
      const generated = generatePayloads(dates("2025-03-07", "2025-03-07", { format: "M/D/YY" }));

      assert.deepEqual(generated.payloads, ["3/7/25"]);
    });

    test("rejects a date that does not exist", () => {
      assert.throws(() => generatePayloads(dates("2025-02-29", "2025-03-01")));
    });

    test("rejects a start date after the end date", () => {
      assert.throws(() => generatePayloads(dates("2025-03-02", "2025-03-01")));
    });
  });

  describe("character substitution", () => {
    function substitution(itemsText: string, mappings: [string, string][], caseSensitive = false) {
      return warehouse("characterSubstitution", (value) => {
        value.characterSubstitution = {
          ...value.characterSubstitution,
          itemsText,
          caseSensitive,
          mappings: mappings.map(([from, to]) => ({ from, to })),
        };
      });
    }

    test("produces every mix of original and substituted characters", () => {
      const generated = generatePayloads(substitution("ice", [["i", "1"], ["e", "3"]]));

      assert.deepEqual(generated.payloads, ["ice", "ic3", "1ce", "1c3"]);
    });

    test("substitutes regardless of case by default", () => {
      const generated = generatePayloads(substitution("Ice", [["i", "1"]]));

      assert.deepEqual(generated.payloads, ["Ice", "1ce"]);
    });

    test("substitutes only an exact case match when case-sensitive", () => {
      const generated = generatePayloads(substitution("Ice", [["i", "1"]], true));

      assert.deepEqual(generated.payloads, ["Ice"]);
    });
  });
});

describe("processPayloads", () => {
  test("applies enabled rules in order", async () => {
    const rules = [rule("addPrefix", { value: "user:" }), rule("encode", { operation: "base64" })];

    const [processed] = await processPayloads(["admin"], rules);

    assert.equal(processed, Buffer.from("user:admin").toString("base64"));
  });

  test("skips disabled rules", async () => {
    const rules = [rule("addSuffix", { value: "'--", enabled: false })];

    assert.deepEqual(await processPayloads(["admin"], rules), ["admin"]);
  });

  test("treats a match as literal text unless regex is enabled", async () => {
    const literal = rule("matchReplace", { match: "a.c", replacement: "X" });
    const regex = rule("matchReplace", { match: "a.c", replacement: "X", useRegex: true });

    assert.deepEqual(await processPayloads(["abc a.c"], [literal]), ["abc X"]);
    assert.deepEqual(await processPayloads(["abc a.c"], [regex]), ["X X"]);
  });

  test("matches regardless of case unless case-sensitive", async () => {
    const insensitive = rule("matchReplace", { match: "ADMIN", replacement: "root" });
    const sensitive = rule("matchReplace", { match: "ADMIN", replacement: "root", caseSensitive: true });

    assert.deepEqual(await processPayloads(["admin"], [insensitive]), ["root"]);
    assert.deepEqual(await processPayloads(["admin"], [sensitive]), ["admin"]);
  });

  test("keeps a substring by start and length", async () => {
    assert.deepEqual(await processPayloads(["password"], [rule("substring", { start: "4", length: "2" })]), ["wo"]);
  });

  test("reverses a substring in place", async () => {
    assert.deepEqual(await processPayloads(["password"], [rule("reverseSubstring", { start: "4", length: "4" })]), ["passdrow"]);
  });

  test("capitalizes the first letter of each word", async () => {
    assert.deepEqual(await processPayloads(["john smith"], [rule("modifyCase", { operation: "capitalize" })]), ["John Smith"]);
  });

  test("hashes a payload with SHA-256", async () => {
    const [digest] = await processPayloads(["password"], [rule("hash", { operation: "sha256" })]);

    assert.equal(digest, "5e884898da28047151d0e56f8dc6292773603d0d6aabbdd62a11ef721d1542d8");
  });

  for (const operation of ["hex", "base64", "url"]) {
    test(`decodes what it encodes with ${operation}`, async () => {
      const rules = [rule("encode", { operation }), rule("decode", { operation })];

      assert.deepEqual(await processPayloads(["café & crème"], rules), ["café & crème"]);
    });
  }

  test("rejects input that cannot be decoded", async () => {
    await assert.rejects(processPayloads(["zz"], [rule("decode", { operation: "hex" })]));
  });
});

describe("findTestPositions", () => {
  test("returns the offsets and recorded value of each marked position", () => {
    const template = "GET /?user=§alice§&id=§7§ HTTP/1.1";

    const positions = findTestPositions(template);

    assert.deepEqual(positions, [
      { open: 11, close: 17, original: "alice" },
      { open: 22, close: 24, original: "7" },
    ]);
  });

  test("throws when a marker is not closed", () => {
    assert.throws(() => findTestPositions("GET /?user=§alice HTTP/1.1"));
  });
});

describe("renderTestRequest", () => {
  test("replaces only the target position and keeps the recorded value elsewhere", () => {
    const template = "GET /?user=§alice§&role=§viewer§ HTTP/1.1\r\nHost: example.com\r\n\r\n";

    const rendered = renderTestRequest(template, findTestPositions(template), 1, "admin");

    assert.equal(rendered.split("\r\n")[0], "GET /?user=alice&role=admin HTTP/1.1");
  });
});

describe("renderTestRequestValuesWithRanges", () => {
  const template = [
    "POST /login HTTP/1.1",
    "Host: example.com",
    "Content-Type: application/x-www-form-urlencoded",
    `Content-Length: ${"username=alice&password=secret".length}`,
    "",
    "username=§alice§&password=§secret§",
  ].join("\r\n");

  test("reports the range each value occupies after Content-Length is updated", () => {
    const values = ["administrator", "correct horse battery staple"];

    const rendered = renderTestRequestValuesWithRanges(template, findTestPositions(template), values);

    assert.deepEqual(rendered.ranges.map((range) => rendered.value.slice(range.from, range.to)), values);
  });

  test("sets Content-Length to the length of the rendered body", () => {
    const rendered = renderTestRequestValuesWithRanges(template, findTestPositions(template), ["bob", "hunter2"]);

    assert.match(rendered.value, new RegExp(`Content-Length: ${"username=bob&password=hunter2".length}\r\n`));
  });

  test("rejects a different number of values than positions", () => {
    assert.throws(() => renderTestRequestValuesWithRanges(template, findTestPositions(template), ["bob"]));
  });

  test("rejects a chunked request body", () => {
    const chunked = "POST /upload HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n§4§\r\ndata\r\n0\r\n\r\n";

    assert.throws(() => renderTestRequestValuesWithRanges(chunked, findTestPositions(chunked), ["4"]));
  });
});

describe("finalizeRenderedTestRequest", () => {
  test("completes the request head while keeping ranges on their values", () => {
    const value = "GET /search?q=admin HTTP/1.1\r\nHost: example.com";
    const valueStart = value.indexOf("admin");

    const finalized = finalizeRenderedTestRequest({ value, ranges: [{ from: valueStart, to: valueStart + "admin".length }] });

    assert.ok(finalized.value.endsWith("\n\n"));
    assert.deepEqual(finalized.ranges.map((range) => finalized.value.slice(range.from, range.to)), ["admin"]);
  });
});

describe("trimResultRows", () => {
  function rows(count: number) {
    return Array.from({ length: count }, (_, index) => resultRow(`r${index + 1}`));
  }

  test("keeps every row at or under the limit", () => {
    const results = rows(10);

    assert.deepEqual(trimResultRows(results, null, 10, 4), []);
  });

  test("drops the oldest rows down to the limit minus one batch", () => {
    const results = rows(11);

    const removed = trimResultRows(results, null, 10, 4);

    assert.deepEqual(removed, ["r1", "r2", "r3", "r4", "r5"]);
    assert.equal(results.length, 6);
  });

  test("keeps the selected row when it is among the oldest", () => {
    const results = rows(11);

    const removed = trimResultRows(results, "r2", 10, 4);

    assert.equal(removed.includes("r2"), false);
    assert.equal(results[0].id, "r2");
  });
});

describe("createIntruderTab", () => {
  test("copies the request so later edits to the source do not reach the tab", () => {
    const request = new TextEncoder().encode("GET / HTTP/1.1\r\n\r\n");

    const tab = createIntruderTab(1, request);
    request[0] = 0x50;

    assert.equal(tab.request[0], 0x47);
  });
});

describe("clonePayloadWarehouse", () => {
  test("returns a copy whose nested settings can change without affecting the original", () => {
    const original = createPayloadWarehouse();
    original.processing = [rule("addPrefix", { value: "admin_" })];
    const before = structuredClone(original);

    const copy = clonePayloadWarehouse(original);
    copy.characterSubstitution.mappings[0].to = "@";
    copy.processing[0].value = "root_";
    copy.numbers.from = "5";

    assert.deepEqual(original, before);
  });
});

