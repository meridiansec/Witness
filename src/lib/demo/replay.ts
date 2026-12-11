// Replay: four tabs in two groups. The order lookup is configured to send as both
// customers, so its responses sit side by side.

import { base64FromBytes } from "$lib/base64-bytes";
import { normalizeHttpLineEndingBytes } from "$lib/http-message";
import { requestHost } from "$lib/http-url";
import type {
  Identity,
  ReplayIdentityResponseSnapshot,
  ReplaySendHistoryRecord,
  ReplayTabContentImport,
  ReplayTabSnapshot,
  TabGroup,
} from "$lib/types";

import { demoUuid } from "./ids";
import { statusOf } from "./http";
import type { ImportedAccounts } from "./identities";
import { loginRequest, loginResponse, orderLookup, orderRequest } from "./server";
import { ALICE_ORDER_ID, BOB_ORDER_ID, NEXT_ORDER_ID, issueToken, type Account, type Story } from "./story";
import { productSearchRequest, productSearchResponse, profileUpdateRequest, profileUpdateResponse } from "./traffic";

export const REPLAY_ORDER_TAB_ID = 1;
export const REPLAY_SEARCH_TAB_ID = 2;
export const REPLAY_GROUP_ORDERS = "Orders";
export const REPLAY_GROUP_ACCOUNT = "Account";

export type DemoReplayHistory = { tabKey: string; entries: ReplaySendHistoryRecord[] };

export type DemoReplay = {
  groups: TabGroup[];
  tabs: ReplayTabSnapshot[];
  /** The request and response each tab shows, stored under the tab's history key. */
  contents: ReplayTabContentImport[];
  /** Earlier sends of each tab, oldest first; the last entry is what the tab shows. */
  histories: DemoReplayHistory[];
  activeTabId: number;
  nextTabId: number;
  recentTabIds: number[];
};

type Send = {
  request: Uint8Array;
  /** The single response of a tab that sends as itself. */
  response?: Uint8Array;
  /** One response per identity for a tab that sends through ID+. */
  identityResponses?: ReplayIdentityResponseSnapshot[];
};

/** Replay keeps requests the way its editor does, as it would after "Send to Replay". */
function editorRequest(request: Uint8Array): Uint8Array {
  return normalizeHttpLineEndingBytes(request);
}

function record(send: Send): ReplaySendHistoryRecord {
  const identityResponses = send.identityResponses ?? [];
  return {
    request: base64FromBytes(send.request),
    response: base64FromBytes(send.response ?? new Uint8Array()),
    identityResponses,
    activeIdentityResponseId: identityResponses[0]?.executionId ?? null,
  };
}

/** Length of the response the tab opens on: the first identity's, or the tab's own. */
function shownLength(send: Send): number {
  return send.identityResponses?.[0]?.size ?? send.response?.length ?? 0;
}

export function buildReplay(story: Story, imported: ImportedAccounts): DemoReplay {
  const { alice } = story.accounts;
  const groups: TabGroup[] = [
    { id: demoUuid("tab-group:orders"), name: REPLAY_GROUP_ORDERS, color: "#e83e68", collapsed: false },
    { id: demoUuid("tab-group:account"), name: REPLAY_GROUP_ACCOUNT, color: "#3b9bd6", collapsed: false },
  ];
  const [orders, account] = groups;

  const asBoth = (orderId: number, secondsAgo: number): Send => {
    const sentAt = story.ago(secondsAgo);
    const reply = (identity: Identity, sender: Account, durationMs: number): ReplayIdentityResponseSnapshot => {
      const raw = orderLookup(story, orderId, sender, new Date(sentAt.getTime() + durationMs));
      return {
        executionId: demoUuid(`replay-execution:${orderId}:${sender.key}`),
        identityId: identity.id,
        name: identity.name,
        color: identity.color,
        raw: base64FromBytes(raw),
        status: statusOf(raw),
        durationMs,
        size: raw.length,
        error: null,
      };
    };
    return {
      request: editorRequest(orderRequest(orderId, alice)),
      identityResponses: [
        reply(imported.alice, story.accounts.alice, 64),
        reply(imported.bob, story.accounts.bob, 71),
      ],
    };
  };

  // Her own order, an id with no order, then Bob's: the last is what the tab shows.
  const orderSends = [asBoth(ALICE_ORDER_ID, 460), asBoth(NEXT_ORDER_ID, 440), asBoth(BOB_ORDER_ID, 420)];

  const loginAt = story.ago(400);
  const login: Send = {
    request: editorRequest(loginRequest(story, alice)),
    response: loginResponse(alice, loginAt, issueToken(alice, loginAt)),
  };
  const profileUpdate: Send = {
    request: editorRequest(profileUpdateRequest(alice)),
    response: profileUpdateResponse(alice, story.ago(385)),
  };
  const productSearch: Send = {
    request: editorRequest(productSearchRequest(alice, "outdoor", "price_asc")),
    response: productSearchResponse(story, "outdoor", story.ago(370), "price_asc"),
  };

  const definitions: { id: number; name: string; title: string; group: TabGroup; sends: Send[]; throughIdentities: boolean }[] = [
    { id: REPLAY_ORDER_TAB_ID, name: "order", title: `Order ${BOB_ORDER_ID}`, group: orders, sends: orderSends, throughIdentities: true },
    { id: 2, name: "product-search", title: "Product search", group: orders, sends: [productSearch], throughIdentities: false },
    { id: 3, name: "login", title: "Login", group: account, sends: [login], throughIdentities: false },
    { id: 4, name: "profile-update", title: "Update profile", group: account, sends: [profileUpdate], throughIdentities: false },
  ];

  const tabs: ReplayTabSnapshot[] = [];
  const contents: ReplayTabContentImport[] = [];
  const histories: DemoReplayHistory[] = [];
  for (const definition of definitions) {
    const tabKey = demoUuid(`replay-tab:${definition.name}`);
    const shown = definition.sends[definition.sends.length - 1];
    tabs.push({
      id: definition.id,
      title: definition.title,
      groupId: definition.group.id,
      tls: true,
      historyKey: tabKey,
      historyCount: definition.sends.length,
      historyIndex: definition.sends.length - 1,
      identityConfig: definition.throughIdentities
        ? { groupId: imported.group.id, groupName: imported.group.name, identityIds: [imported.alice.id, imported.bob.id] }
        : null,
      summary: { host: requestHost(shown.request), requestLength: shown.request.length, responseLength: shownLength(shown) },
    });
    contents.push({ tabKey, content: record(shown) });
    histories.push({ tabKey, entries: definition.sends.map(record) });
  }

  return {
    groups,
    tabs,
    contents,
    histories,
    activeTabId: REPLAY_ORDER_TAB_ID,
    nextTabId: definitions.length + 1,
    recentTabIds: [REPLAY_ORDER_TAB_ID, 3],
  };
}
