import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  ACCOUNTS_GROUP_NAME,
  SESSION_GROUP_NAME,
  SUPPORT_GROUP_NAME,
  buildIdentityBundle,
  findImportedAccounts,
} from "$lib/demo/identities";
import { SESSION_COOKIE } from "$lib/demo/story";
import type { IdentityBundle } from "$lib/types";

import { demoStory } from "../../support/demo";

/** What the database returns after import: the same records under ids of its own. */
function stored(bundle: IdentityBundle): IdentityBundle {
  const id = (imported: string) => `stored-${imported}`;
  return {
    version: 1,
    groups: bundle.groups.map((group) => ({ ...group, id: id(group.id) })),
    identities: bundle.identities.map((identity) => ({ ...identity, id: id(identity.id), groupId: id(identity.groupId) })),
  };
}

describe("buildIdentityBundle", () => {
  const story = demoStory();
  const bundle = buildIdentityBundle(story);

  test("injects the accounts group as an Authorization header", () => {
    const group = bundle.groups.find((candidate) => candidate.name === ACCOUNTS_GROUP_NAME);

    assert.equal(group?.injectionType, "header");
    assert.equal(group?.injectionKey, "Authorization");
  });

  test("injects the session group as the session cookie", () => {
    const group = bundle.groups.find((candidate) => candidate.name === SESSION_GROUP_NAME);

    assert.equal(group?.injectionType, "cookie");
    assert.equal(group?.injectionKey, SESSION_COOKIE);
  });

  test("stores customer bearer tokens for Alice and Bob", () => {
    const group = bundle.groups.find((candidate) => candidate.name === ACCOUNTS_GROUP_NAME);

    const values = bundle.identities.filter((identity) => identity.groupId === group?.id).map((identity) => identity.authValue);

    assert.deepEqual(values, [story.accounts.alice.bearer, story.accounts.bob.bearer]);
  });

  test("stores the support bearer token in its own group", () => {
    const group = bundle.groups.find((candidate) => candidate.name === SUPPORT_GROUP_NAME);

    const values = bundle.identities.filter((identity) => identity.groupId === group?.id).map((identity) => identity.authValue);

    assert.deepEqual(values, [story.accounts.support.bearer]);
    assert.equal(group?.injectionType, "header");
    assert.equal(group?.injectionKey, "Authorization");
  });

  test("places every identity in a group of the bundle", () => {
    const groupIds = new Set(bundle.groups.map((group) => group.id));

    for (const identity of bundle.identities) assert.ok(groupIds.has(identity.groupId), identity.name);
  });

  test("gives groups and identities unique ids", () => {
    const ids = [...bundle.groups, ...bundle.identities].map((entry) => entry.id);

    assert.equal(new Set(ids).size, ids.length);
  });
});

describe("findImportedAccounts", () => {
  const story = demoStory();
  const bundle = buildIdentityBundle(story);

  test("returns the ids the database assigned, not the ids that were imported", () => {
    const accounts = findImportedAccounts(stored(bundle), story);

    assert.equal(accounts.group.id, `stored-${bundle.groups[0].id}`);
    assert.equal(accounts.alice.id, `stored-${bundle.identities[0].id}`);
    assert.equal(accounts.bob.id, `stored-${bundle.identities[1].id}`);
  });

  test("picks the bearer identity when a customer also has a session identity", () => {
    const accounts = findImportedAccounts(stored(bundle), story);

    assert.equal(accounts.alice.authValue, story.accounts.alice.bearer);
  });

  test("throws when the accounts group was not imported", () => {
    const empty: IdentityBundle = { version: 1, groups: [], identities: [] };

    assert.throws(() => findImportedAccounts(empty, story), /identity group/);
  });

  test("throws when an account's identity is missing from the group", () => {
    const withoutBob = stored(bundle);
    withoutBob.identities = withoutBob.identities.filter((identity) => identity.name !== story.accounts.bob.name);

    assert.throws(() => findImportedAccounts(withoutBob, story), /Bob Okafor/);
  });
});
