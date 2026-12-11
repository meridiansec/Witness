// The announcement the tour shows under Settings → Announcements, in place of the
// live feed, so the page has something to show and the user's read state is left alone.

import type { Announcement } from "$lib/announcements";

const MONTH_NAMES = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
];

const BODY = `Checking whether one account can reach another account's data is one of the most common tests in a web engagement. ID+ makes it a single send.

## How it works

1. In **ID+**, add a group for each logical unit you test: a tenant, organisation or role, such as Corp A and Corp B. Set how its identities are sent, such as the \`Authorization\` header.
2. Add an identity for each account you test with, and paste in its token.
3. In **Replay**, use the people button to pick identities from that group, then send. Witness sends the request once per identity and shows the responses side by side.

If a customer's token returns another customer's order, you have found broken object-level authorization. Save the exchange to **Organizer** and write it up there.

## Tips

- Keep at least one low-privilege and one high-privilege identity in every group.
- Send as an identity with no access at all, too. A request that still succeeds without a valid token is a finding on its own.`;

/**
 * The tour's sample announcement.
 * @description Dated the day the tour runs, so it shows as a new post.
 * @param now - When the tour started
 * @returns One announcement, in the shape the live feed is parsed into
 * @example
 * ```typescript
 * buildDemoAnnouncements(new Date());
 * ```
 * @since 1.0.0
 * @author Witness Team
 */
export function buildDemoAnnouncements(now: Date): Announcement[] {
  const date = new Date(now.getFullYear(), now.getMonth(), now.getDate(), 12, 0, 0, 0);
  return [
    {
      id: "demo-id-plus-access-control",
      title: "Test access control faster with ID+",
      date,
      dateLabel: `${date.getDate()} ${MONTH_NAMES[date.getMonth()]} ${date.getFullYear()}`,
      type: "Tip",
      priority: "normal",
      body: BODY,
    },
  ];
}
