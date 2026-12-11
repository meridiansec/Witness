// ID+ groups, each one logical unit of Harbor Market: its customers, its support
// team, and the same customers signed in through the storefront. Each group sets
// how its identities are sent, so two groups can share a header.

import type { Identity, IdentityBundle, IdentityGroup } from "$lib/types";

import { demoUuid } from "./ids";
import { SESSION_COOKIE, type Account, type Story } from "./story";

export const ACCOUNTS_GROUP_NAME = "Customers";
export const SUPPORT_GROUP_NAME = "Support team";
export const SESSION_GROUP_NAME = "Customers (storefront)";

const ACCOUNT_NOTES: Record<Account["key"], string> = {
  alice: "Standard customer account. Use for ownership and access checks.",
  bob: "Second customer on the same tenant.",
  support: "Privileged support role. Sent the same way as customers, but a separate group.",
};

export function buildIdentityBundle(story: Story): IdentityBundle {
  const customers: IdentityGroup = {
    id: demoUuid("identity-group:accounts"),
    name: ACCOUNTS_GROUP_NAME,
    description: "Harbor Market customers: the two customer test accounts. Bearer token injected as Authorization.",
    injectionType: "header",
    injectionKey: "Authorization",
  };
  const supportGroup: IdentityGroup = {
    id: demoUuid("identity-group:support"),
    name: SUPPORT_GROUP_NAME,
    description: "Harbor Market support staff. Bearer token injected as Authorization, like customers.",
    injectionType: "header",
    injectionKey: "Authorization",
  };
  const sessions: IdentityGroup = {
    id: demoUuid("identity-group:sessions"),
    name: SESSION_GROUP_NAME,
    description: "The same customers signed in through the storefront. Session cookie injected as the storefront cookie.",
    injectionType: "cookie",
    injectionKey: SESSION_COOKIE,
  };
  const { alice, bob, support } = story.accounts;
  const bearer = (account: Account, group: IdentityGroup): Identity => ({
    id: demoUuid(`identity:bearer:${account.key}`),
    groupId: group.id,
    name: account.name,
    color: account.color,
    notes: ACCOUNT_NOTES[account.key],
    authValue: account.bearer,
  });
  const session = (account: Account): Identity => ({
    id: demoUuid(`identity:session:${account.key}`),
    groupId: sessions.id,
    name: account.name,
    color: account.color,
    notes: `Value of ${SESSION_COOKIE} set at sign-in.`,
    authValue: account.session,
  });
  return {
    version: 1,
    groups: [customers, supportGroup, sessions],
    identities: [bearer(alice, customers), bearer(bob, customers), bearer(support, supportGroup), session(alice), session(bob)],
  };
}

/** The ids the project database gave the imported accounts group and its identities. */
export type ImportedAccounts = {
  group: IdentityGroup;
  alice: Identity;
  bob: Identity;
  support: Identity;
};

/**
 * Finds the imported Customers group by name. Import assigns new ids, so anything
 * that refers to an identity has to use what the database reports afterwards.
 */
export function findImportedAccounts(stored: IdentityBundle, story: Story): ImportedAccounts {
  const group = stored.groups.find((candidate) => candidate.name === ACCOUNTS_GROUP_NAME);
  if (!group) throw new Error(`The demo project has no "${ACCOUNTS_GROUP_NAME}" identity group`);
  const identity = (account: Account) => {
    const found = stored.identities.find((candidate) => candidate.groupId === group.id && candidate.name === account.name);
    if (!found) throw new Error(`The demo project has no identity for ${account.name}`);
    return found;
  };
  const supportGroup = stored.groups.find((candidate) => candidate.name === SUPPORT_GROUP_NAME);
  const support = stored.identities.find((candidate) => candidate.groupId === supportGroup?.id && candidate.name === story.accounts.support.name);
  if (!support) throw new Error(`The demo project has no identity for ${story.accounts.support.name}`);
  return {
    group,
    alice: identity(story.accounts.alice),
    bob: identity(story.accounts.bob),
    support,
  };
}
