import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { CAPTURE_WINDOW_SECONDS, JWT_SIGNATURE, NEXT_ORDER_ID, createStory, issueToken, knownOrder } from "$lib/demo/story";
import { inspectJwt } from "$lib/jwt";

import { OPENED_AT, demoStory } from "../../support/demo";

function claim(token: string, key: string): string | undefined {
  return inspectJwt(token)?.find((entry) => entry.key === key)?.value;
}

describe("createStory", () => {
  test("issues each account a token whose subject is that account", () => {
    const { accounts } = demoStory();

    for (const account of Object.values(accounts)) {
      assert.equal(claim(account.token, "sub"), String(account.id), account.name);
    }
  });

  test("signs no token with anything but the demo signature", () => {
    const { accounts } = demoStory();

    for (const account of Object.values(accounts)) {
      assert.equal(account.token.split(".")[2], JWT_SIGNATURE, account.name);
    }
  });

  test("gives each customer the order placed with their own account", () => {
    const { accounts, orders } = demoStory();

    assert.equal(orders.alice.customer.id, accounts.alice.id);
    assert.equal(orders.bob.customer.id, accounts.bob.id);
  });

  test("starts the capture a fixed window before the project is opened", () => {
    const story = createStory(OPENED_AT);

    assert.equal(OPENED_AT.getTime() - story.at(0).getTime(), CAPTURE_WINDOW_SECONDS * 1000);
  });

  test("totals an order from its lines and shipping", () => {
    const { alice } = demoStory().orders;

    const lines = alice.items.reduce((sum, line) => sum + line.quantity * line.unitPrice, 0);

    assert.equal(alice.total, lines + alice.shipping);
  });
});

describe("issueToken", () => {
  test("expires two hours after the token is issued", () => {
    const { alice } = demoStory().accounts;

    const token = issueToken(alice, OPENED_AT);

    assert.equal(Number(claim(token, "exp")) - Number(claim(token, "iat")), 2 * 60 * 60);
  });
});

describe("knownOrder", () => {
  test("returns null for an id the store has no order for", () => {
    assert.equal(knownOrder(demoStory(), NEXT_ORDER_ID), null);
  });
});
