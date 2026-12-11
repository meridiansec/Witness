// The content of the guided tour: what each step points at, what it says, and how the
// app is arranged before the step is shown. The engine that runs it is in tutorial.ts.

export type TourTab =
  | "Proxy" | "History" | "Site Map" | "Replay" | "Fuzz" | "Organizer" | "Artifacts" | "ID+"
  | "Decoder" | "Comparer" | "Scope" | "AI" | "JScout" | "Flows" | "Logs";

export type TourSettingsSection =
  | "proxy" | "display" | "storage" | "keyboard" | "certificates" | "ai" | "miscellaneous" | "updates" | "announcements" | "about";

/** What the tour may ask the app to do. Implemented by the page that owns the workspaces. */
export type TourHost = {
  openTab(tab: TourTab): void | Promise<void>;
  openSettings(section: TourSettingsSection): void | Promise<void>;
  selectHistoryEntry(id: string): void | Promise<void>;
  openReplayTab(id: string | number): void | Promise<void>;
  openFuzzTab(id: string | number): void | Promise<void>;
  openFlow(id: string): void | Promise<void>;
  openSlices(): void | Promise<void>;
  closeSlices(): void | Promise<void>;
  /** Opens the first document in the Artifacts list. */
  openFirstArtifact(): void | Promise<void>;
};

/** Identifiers of the demo project's items that steps select. */
export type TourAnchors = {
  findingHistoryId: string;
  replaySearchTabId: string | number;
  replayOrderTabId: string | number;
  fuzzSetupTabId: string | number;
  fuzzResultTabId: string | number;
  flowId: string;
};

export type TourContext = {
  host: TourHost;
  anchors: TourAnchors;
  /** Clicks the first element under `within` whose text contains `text`. */
  clickText(within: string, text: string): void;
};

export type TourTarget = string | (() => Element | null);

export type TourStep = {
  chapter: string;
  title: string;
  /** HTML. Written here, never taken from project data. */
  body: string;
  /** CSS selector or resolver for the highlighted element. Omit for a centred card. */
  target?: TourTarget;
  side?: "top" | "right" | "bottom" | "left";
  align?: "start" | "center" | "end";
  /**
   * Where the card goes when the target is too big for it to fit beside: over the target,
   * centred unless set here. "top" and "bottom" sit a little in from that edge.
   */
  cover?: { x?: "left" | "center" | "right"; y?: "top" | "center" | "bottom" };
  /** Marks the first card that introduces a named product feature. */
  feature?: boolean;
  /**
   * The target is a dialog inside a `[data-tour-room]` container. The tour narrows that
   * container so the dialog is laid out beside a strip kept clear for the card, instead
   * of the card covering a centred dialog in a window too small to fit both.
   */
  makeRoom?: boolean;
  /** Arranges the app before the step is shown. */
  prepare?: (context: TourContext) => void | Promise<void>;
};

export type TourKeys = {
  /** Renders a shortcut with the platform's primary modifier, for example ⌘R or Ctrl+R. */
  mod(key: string): string;
};

function settingsCard(heading: string): () => Element | null {
  return () => {
    const pane = document.querySelector(".settings-pane");
    if (!pane) return null;
    for (const label of pane.querySelectorAll("legend, h3")) {
      if (label.textContent?.trim() === heading) return label.closest("fieldset, section");
    }
    return null;
  };
}

export function buildTourSteps(keys: TourKeys): TourStep[] {
  const k = (key: string) => `<kbd>${keys.mod(key)}</kbd>`;
  const tab = (name: TourTab) => (context: TourContext) => context.host.openTab(name);
  const settings = (section: TourSettingsSection) => (context: TourContext) => context.host.openSettings(section);

  return [
    // ── Welcome ────────────────────────────────────────────────────────────
    {
      chapter: "Welcome",
      title: "Welcome to Witness",
      body: `<p>Witness is a desktop toolkit for web security testing. You capture a site's traffic through a local proxy, inspect it, resend and fuzz requests, and keep what you find organized, all inside one project file.</p>
<p>This tour walks through every workspace and takes about five minutes. The app's controls are locked until it ends, and nothing is sent anywhere while it runs.</p>
<ul>
<li><b>Next</b> and <b>Back</b>, or the <kbd>→</kbd> and <kbd>←</kbd> keys, move one step.</li>
<li><kbd>Esc</kbd> or the close button leaves the tour. The demo project is discarded and you return to where you started.</li>
</ul>`,
      prepare: tab("Proxy"),
    },
    {
      chapter: "Welcome",
      title: "Workspaces",
      target: '[data-tour="toolbar"]',
      side: "bottom",
      align: "start",
      body: `<p>Each tab is a workspace. They follow the order of a typical test:</p>
<ul>
<li><b>Proxy, History, Site Map</b>: capture traffic and explore it.</li>
<li><b>Replay, Fuzz</b>: resend requests by hand or at volume.</li>
<li><b>Organizer, Artifacts</b>: keep evidence and notes.</li>
<li><b>ID+, Decoder, Comparer, Scope, Flows</b>: supporting tools and multi-step sequences.</li>
<li><b>Forge</b>: the built-in AI assistant.</li>
</ul>
<p>JScout and Logs are optional and appear when you turn them on in Settings.</p>`,
    },

    // ── Proxy ──────────────────────────────────────────────────────────────
    {
      chapter: "Proxy",
      title: "Capture starts with the proxy",
      target: '[data-tour="proxy-controls"]',
      side: "bottom",
      prepare: tab("Proxy"),
      body: `<p><b>Start proxy</b> opens Witness's local listener. Route a browser through it and every request and response is recorded in History.</p>
<p>Before your first capture, generate the CA certificate in <b>Settings → Certificates</b> and install the <code>witness-ca.pem</code> file in your browser as a trusted authority, so HTTPS can be read. Then set that browser's proxy to the Witness listener, press <b>Start proxy</b>, and browse the target.</p>
<p>The CA's private key stays on this computer and is never stored in a project. Restart the proxy after generating a new certificate.</p>`,
    },
    {
      chapter: "Proxy",
      feature: true,
      title: "Intercept",
      target: '[data-tour="proxy-workspace"]',
      side: "left",
      body: `<p><b>Intercept</b> pauses messages on their way through so you can change them before they continue. It becomes available once the proxy is running.</p>
<p>Paused requests and responses queue here. Select one to edit it in place, then:</p>
<ul>
<li><b>Forward</b> ${k("F")} sends it on with your edits.</li>
<li><b>Drop</b> ${k("D")} discards it.</li>
<li><b>All</b> forwards or drops the whole queue.</li>
</ul>
<p><b>Settings → Proxy → Interception</b> chooses whether requests, responses or both are paused, skips content types such as images and fonts, and narrows it further with rules by host, method, URL, header, body, parameter or scope.</p>`,
    },

    // ── History ────────────────────────────────────────────────────────────
    {
      chapter: "History",
      title: "Everything the proxy has seen",
      target: '[data-tour="history-filter"]',
      side: "bottom",
      prepare: async (context) => {
        await context.host.closeSlices();
        await context.host.openTab("History");
        await context.host.selectHistoryEntry(context.anchors.findingHistoryId);
      },
      body: `<p>History is the record of every captured request and response. Click a column heading to sort. <b>Right-click a row</b> to send it to Replay or Fuzz, save it to Organizer, compare it, or copy it as a cURL command.</p>
<p>The filter bar narrows it by method, host, status and content type, or searches URLs and headers. <b>Show in scope</b> hides everything outside your target. <b>Clear history</b> deletes captured traffic from the project and asks before it does.</p>`,
    },
    {
      chapter: "History",
      feature: true,
      title: "Slices",
      target: '[data-tour="slices"]',
      side: "right",
      align: "start",
      makeRoom: true,
      prepare: async (context) => {
        await context.host.openTab("History");
        await context.host.openSlices();
      },
      body: `<p>A <b>slice</b> is a saved rule that tags matching traffic as it arrives — for example responses with a 4xx or 5xx status. The tag shows in the Slices column.</p>
<p>This project has three: <b>API</b>, <b>Errors</b> and <b>Auth</b>. From here you can add a slice, pause it, or filter History to it.</p>`,
    },
    {
      chapter: "History",
      title: "Inspect the request and response",
      target: '[data-tour="history-inspectors"]',
      side: "top",
      prepare: async (context) => {
        await context.host.closeSlices();
        await context.host.openTab("History");
        await context.host.selectHistoryEntry(context.anchors.findingHistoryId);
      },
      body: `<p>Selecting a row opens its request and response side by side. This is where you confirm what the server actually returned.</p>
<p>Each viewer switches between <b>Pretty</b>, <b>Raw</b>, <b>Raw+</b> and <b>Hex</b>. Its toolbar copies the message or sends it to Decoder, Organizer, Replay or Fuzz: ${k("R")} for Replay, ${k("I")} for Fuzz, ${k("O")} for Organizer.</p>
<p>Drag the divider to resize the inspectors, or minimize them to give the table more room.</p>`,
    },

    // ── Site Map ───────────────────────────────────────────────────────────
    {
      chapter: "Site Map",
      title: "The target as a tree",
      target: '[data-tour="site-map"]',
      side: "left",
      prepare: async (context) => {
        await context.host.closeSlices();
        await context.host.openTab("Site Map");
      },
      body: `<p>Site Map arranges History by host and path, so you can see the shape of an application and spot endpoints you have not looked at.</p>
<ul>
<li><b>In Scope Only</b> hides third-party hosts.</li>
<li>Click an endpoint to open its latest entry in History.</li>
<li>The arrow on a row sends that request to Replay.</li>
</ul>`,
    },

    // ── Replay ─────────────────────────────────────────────────────────────
    {
      chapter: "Replay",
      feature: true,
      title: "Replay",
      target: '[data-tour="replay-request-editor"]',
      side: "right",
      prepare: async (context) => {
        await context.host.openTab("Replay");
        await context.host.openReplayTab(context.anchors.replaySearchTabId);
      },
      body: `<p>Replay is where you change a request and send it again. Edit anything in the request, then press <b>Send</b> or ${k("F")}. The response appears alongside, with its status, size and timing.</p>
<ul>
<li>Every request gets its own <b>tab</b>. Group related tabs, and right-click one to rename, close or group it, or to restore one you closed.</li>
<li>The <b>arrows</b> step through earlier sends from this tab, so you can return to a version that worked. <b>Target</b> chooses HTTPS or HTTP.</li>
<li>The search button looks through the requests and responses of every tab.</li>
</ul>`,
    },

    // ── Fuzz ───────────────────────────────────────────────────────────────
    {
      chapter: "Fuzz",
      feature: true,
      title: "Fuzz",
      target: ".request-pane",
      side: "right",
      prepare: async (context) => {
        await context.host.openTab("Fuzz");
        await context.host.openFuzzTab(context.anchors.fuzzSetupTabId);
      },
      body: `<p>Fuzz sends a request repeatedly with one part changed each time. Mark the part to change by selecting it and pressing <b>Add §</b>. Each marked position is filled from the Payload Warehouse on the right.</p>
<p><b>Mode</b> sets how values are placed when a request has several positions:</p>
<ul>
<li><b>Single</b>: one position, one list of values.</li>
<li><b>Spread</b>: the same value in every position.</li>
<li><b>Map</b>: one list per position, stepped through together.</li>
<li><b>Combine</b>: every combination of the lists.</li>
</ul>
<p>The summary shows how many requests the scan will send before you press <b>Launch</b>.</p>`,
    },
    {
      chapter: "Fuzz",
      title: "Choose the values",
      target: ".payload-warehouse",
      side: "left",
      body: `<p>The Payload Warehouse generates the values: a <b>list</b> you paste, load or pick from the built-in sets, a range of <b>numbers</b> (used here), <b>dates</b>, a <b>brute forcer</b>, <b>character substitution</b>, or a <b>null payload</b> that repeats the request unchanged.</p>
<ul>
<li><b>Payload processing</b> rules shape every value before it is inserted: add a prefix or suffix, match and replace, change case, encode or decode, or hash.</li>
<li><b>Requests per second</b> caps the rate. <b>Smart throttle</b> waits and halves its rate when the server answers 429, or a code you add in <b>Also</b>, then climbs back gradually.</li>
</ul>
<p>Name the scan above so you can find its results later.</p>`,
    },
    {
      chapter: "Fuzz",
      title: "Read the results",
      target: ".results-screen",
      side: "left",
      prepare: async (context) => {
        await context.host.openTab("Fuzz");
        await context.host.openFuzzTab(context.anchors.fuzzResultTabId);
      },
      body: `<p>Each scan keeps its own results. Sort by <b>Status</b> or <b>Length</b> to find the responses that differ from the rest.</p>
<p>Select a row to see its exact request and response, or send it on to Replay or Organizer.</p>`,
    },

    // ── Organizer ──────────────────────────────────────────────────────────
    {
      chapter: "Organizer",
      feature: true,
      title: "Organizer",
      target: ".organizer .item-pane",
      side: "right",
      prepare: async (context) => {
        await context.host.openTab("Organizer");
        context.clickText(".organizer .item-pane", "Order details readable");
      },
      body: `<p>Organizer is your library of saved requests and responses. Saving makes a copy, so the evidence stays even after History is cleared. Save from any message viewer with <b>To Organizer</b> or ${k("O")}.</p>
<p>Sort entries into <b>folders</b>, label them with coloured <b>tags</b>, and track progress with <b>statuses</b> you define. This project moves a finding from <i>To test</i> through <i>Confirmed</i> to <i>Reported</i>.</p>`,
    },
    {
      chapter: "Organizer",
      title: "Write up the finding",
      target: ".organizer .detail-pane",
      side: "left",
      body: `<p>Each entry carries a title, status, tags and free-form <b>notes</b> beside the exact request and response. Edits are saved as you type. From here you can send the request back to Replay or Fuzz to retest.</p>
<p>Search covers requests, responses, notes and tags. <b>Export JSON</b> and <b>Import JSON</b> move entries between projects. <b>Import Spec</b> turns an OpenAPI, Swagger or Postman file into ready-to-send requests, one per operation.</p>`,
    },

    // ── Artifacts ──────────────────────────────────────────────────────────
    {
      chapter: "Artifacts",
      feature: true,
      title: "Artifacts",
      target: "section.artifacts",
      side: "right",
      cover: { x: "right", y: "top" },
      prepare: async (context) => {
        await context.host.openTab("Artifacts");
        await context.host.openFirstArtifact();
      },
      body: `<p>Artifacts are Markdown documents stored with the project: test plans, findings summaries, anything you want to keep in words.</p>
<p>Switch between <b>Write</b> and <b>Preview</b>, and file documents into folders with tags. Forge can read and write artifacts too, so a report can start as a conversation.</p>`,
    },

    // ── ID+ ────────────────────────────────────────────────────────────────
    {
      chapter: "ID+",
      feature: true,
      title: "ID+",
      target: ".identity-plus .identity-pane",
      side: "right",
      prepare: tab("ID+"),
      body: `<p>ID+ holds the accounts you test with, organised into groups.</p>
<p>A <b>group</b> is one logical unit of the target: a tenant, organisation or role. If the application serves Corp A and Corp B, make a group for each, then check that Corp A's users never reach Corp B's data. Each group also sets how its identities are sent: a header, cookie or query parameter.</p>
<p>Each <b>identity</b> is one account in a group, with the token, cookie or parameter value injected when you send. This project has customers and a support team, plus the same customers signed in through the storefront.</p>`,
    },
    {
      chapter: "ID+",
      title: "Send as each identity",
      target: ".repeater-response-panel",
      side: "left",
      prepare: async (context) => {
        await context.host.openTab("Replay");
        await context.host.openReplayTab(context.anchors.replayOrderTabId);
      },
      body: `<p>The people button on a Replay tab picks identities from a group. Witness then sends the request once per identity and shows the responses side by side. Flows can run once per identity too.</p>
<p>Use that to compare how the same request behaves as different accounts.</p>`,
    },

    // ── Decoder ────────────────────────────────────────────────────────────
    {
      chapter: "Decoder",
      feature: true,
      title: "Decoder",
      target: ".decoder-tool .value-panel",
      side: "left",
      prepare: tab("Decoder"),
      body: `<p>Decoder transforms text through a chain of steps: URL, Base64, Hex, HTML and Unicode encodings, JSON formatting, hashes, and <b>JWT inspect</b>. <b>Smart decode</b> peels common layers of encoding automatically when you are not sure what you are looking at.</p>
<p>The steps form a <b>recipe</b> that reruns whenever the input changes. Here it reads a captured token and shows the claims inside.</p>
<p>Send selected text here from any viewer with ${k("U")}. <b>Reverse recipe</b> flips an encoding chain so you can re-encode an edited value.</p>`,
    },

    // ── Comparer ───────────────────────────────────────────────────────────
    {
      chapter: "Comparer",
      feature: true,
      title: "Comparer",
      target: '[data-tour="comparer"]',
      side: "left",
      prepare: tab("Comparer"),
      body: `<p>Comparer highlights the differences between two texts by <b>characters</b>, <b>words</b> or <b>lines</b>, side by side or stacked.</p>
<p>Fill it from History or Replay with <b>Compare response</b>.</p>`,
    },

    // ── Scope ──────────────────────────────────────────────────────────────
    {
      chapter: "Scope",
      feature: true,
      title: "Scope",
      target: '[data-tour="scope"]',
      side: "left",
      prepare: tab("Scope"),
      body: `<p>Scope tells Witness which hosts belong to your test. Add a host or a regular expression as <b>In Scope</b> or <b>Out of Scope</b>; out-of-scope rules win when both match. With no rules at all, every host counts as in scope.</p>
<p>Scope drives the <b>In-scope only</b> interception toggle, the scope filters in History and Site Map, which responses JScout reads, and whether a Flow may send to a host.</p>`,
    },

    // ── Flows ──────────────────────────────────────────────────────────────
    {
      chapter: "Flows",
      feature: true,
      title: "Flows",
      target: ".flows .steps",
      side: "right",
      prepare: async (context) => {
        await context.host.openTab("Flows");
        await context.host.openFlow(context.anchors.flowId);
      },
      body: `<p>Some tests need several requests in order: sign in, add to cart, check out. A <b>Flow</b> runs them as a sequence and carries values from one response into the next request.</p>
<p>Build a flow from History, Organizer or Replay with <b>Add to flow</b>. An <b>assertion</b> on a step decides whether it passed, for example "status is 201".</p>`,
    },
    {
      chapter: "Flows",
      title: "Plugs and variables",
      target: '[data-tour="flow-links"]',
      side: "left",
      prepare: async (context) => {
        await context.host.openTab("Flows");
        await context.host.openFlow(context.anchors.flowId);
        context.clickText(".flows .steps", "Add to cart");
      },
      body: `<p>Values move between steps as <b>variables</b>. This step shows both sides of a hand-off:</p>
<ul>
<li>A <b>plug</b> takes a value out of this step's response and stores it as a variable — here, the cart line id from JSON.</li>
<li>A <b>binding</b> puts a variable from an earlier step into this request — here, the login token in the <code>Authorization</code> header as <code>Bearer {value}</code>.</li>
</ul>
<p><b>Suggest links</b> finds values that carry over and sets up the plugs and bindings for you.</p>`,
    },
    {
      chapter: "Flows",
      title: "Run, repeat and delay",
      target: ".flows .editor > header",
      side: "top",
      body: `<p><b>Run</b> sends the steps in order and records each request, response and assertion. Previous runs are kept under <b>History</b>.</p>
<p>Each request step has its own <b>Wait before</b> delay and <b>Times</b> repeat count, so one step can fire several times or pause before it sends. A flow can also sleep between every request, and run once per ID+ identity.</p>`,
    },

    // ── JScout ─────────────────────────────────────────────────────────────
    {
      chapter: "JScout",
      feature: true,
      title: "JScout",
      target: '[data-tour="jscout"]',
      side: "right",
      cover: { x: "right" },
      prepare: tab("JScout"),
      body: `<p>JScout reads the in-scope JavaScript, HTML and JSON you have captured and lists what it finds: endpoints and parameters, keys and secrets, forms, upload features and source maps.</p>
<p>Treat findings as leads to verify. They can contain live credentials.</p>
<p>Choose what to scan for and when: on demand, in the background, or live. JScout is optional and is turned on in <b>Settings → Miscellaneous</b>.</p>`,
    },

    // ── Forge ──────────────────────────────────────────────────────────────
    {
      chapter: "Forge",
      feature: true,
      title: "Forge",
      target: ".forge-chat-column",
      side: "right",
      cover: { x: "right" },
      prepare: tab("AI"),
      body: `<p>Forge is not a chatbot bolted onto the side of the app. It is an operator that lives inside the project: it can search History, open Replay, stand up Fuzz scans, write artifacts, and drive the same tools you do. Give it a line of enquiry and it comes back with something you can verify.</p>
<p>Type <kbd>@</kbd> to pin a Replay tab, Organizer entry, Fuzz result, flow or artifact as context. Before Forge changes the project or sends a request it stops for you: <b>Approve</b> once, <b>Trust</b> that tool for the chat, or <b>Cancel</b>.</p>
<p>Every chat is saved in the project, so the reasoning behind a finding stays with its evidence.</p>`,
    },

    // ── Logs ───────────────────────────────────────────────────────────────
    {
      chapter: "Logs",
      feature: true,
      title: "Logs",
      target: '[data-tour="logs"]',
      side: "left",
      prepare: tab("Logs"),
      body: `<p>Logs shows traffic totals and Witness's own activity log, filterable by level and module. It is the first place to look when a connection fails or something behaves unexpectedly.</p>
<p>The tab is optional. Turn it on with <b>Show logs tab</b> in <b>Settings → Miscellaneous</b>.</p>`,
    },

    // ── Settings ───────────────────────────────────────────────────────────
    {
      chapter: "Settings",
      title: "Settings apply to the whole app",
      target: ".settings-sidebar",
      side: "right",
      prepare: settings("proxy"),
      body: `<p>Settings are saved as you change them and apply to every project. Open them with the gear button or ${k(",")}.</p>
<ul>
<li><b>Proxy</b>: the listener address your browser connects to, an upstream HTTP or SOCKS5 proxy, traffic handling, and <b>match and replace</b> rules that rewrite headers, bodies and parameters as traffic passes through. <b>Ignore upstream certificate errors</b> also applies to Replay and Fuzz, so leave it off unless the target needs it.</li>
<li><b>Certificates</b>: the CA that lets Witness read HTTPS.</li>
<li><b>Display</b>, <b>Storage</b> and <b>Updates</b>: font sizes, autosave and history limits, and how updates install.</li>
<li><b>Keyboard</b>: every shortcut. Anywhere in the app, ${k("/")} shows the ones for the workspace you are in.</li>
</ul>`,
    },
    {
      chapter: "Settings",
      title: "AI Inference",
      target: ".settings-pane",
      side: "right",
      cover: { x: "right" },
      prepare: settings("ai"),
      body: `<p>Forge works with a model you provide. Turn on <b>Enable AI Controller</b>, enter the provider's <b>Base URL</b> and <b>Model name</b>, save its key, and use <b>Test connection</b> to check it. Remote providers must use HTTPS, and what you send them leaves this machine. The key is kept in an encrypted store on this computer.</p>
<p>The <b>Witness MCP server</b> lets an external AI client on this computer, such as Claude Code, use Witness's tools without a Forge provider. It accepts local connections only, with the access token shown here. With <b>Read-only tools</b> on, clients can read the project but cannot change it or send requests.</p>`,
    },
    {
      chapter: "Settings",
      feature: true,
      title: "Environment variables",
      target: settingsCard("Environment Variables"),
      side: "left",
      prepare: settings("miscellaneous"),
      body: `<p>Environment variables swap values into requests: a host, header, cookie, query parameter, form or JSON field, or a <code>{{placeholder}}</code> you write into the request.</p>
<p><b>Replay</b> variables apply to Replay, Fuzz and Flows; group them into sets such as <i>Staging</i> and switch between them. <b>Proxy</b> variables apply to every request the proxy forwards. A Postman environment can be imported.</p>
<p>The globe button on Replay and on the Proxy tab opens the set that applies there.</p>`,
    },

    // ── Finish ─────────────────────────────────────────────────────────────
    {
      chapter: "Finish",
      title: "Projects are single files",
      target: ".titlebar",
      side: "bottom",
      align: "end",
      prepare: tab("Proxy"),
      body: `<p>A project is one portable <code>.wns</code> file holding its history, saved requests, notes, tabs and chats. Saved projects are written automatically as you work; ${k("S")} saves at once. A <b>temporary session</b> is for quick looks and is discarded when you close it, unless you use <b>Save project</b>.</p>
<p>The title bar also shows whether the proxy is running, and holds <b>Import request</b> for a <code>.http</code> file or pasted cURL command, <b>Settings</b>, and <b>Save and quit</b>.</p>
<p>Project files are not encrypted. Store them as you would any client data.</p>`,
    },
    {
      chapter: "Finish",
      title: "You're ready",
      body: `<p>You have seen the workspace. To begin your own test: create a project, add the target under <b>Scope</b>, install the certificate, start the proxy, and work from <b>History</b>.</p>
<p>Pressing <b>Finish</b> discards the demo project. You can take this tour again from <b>Settings → Miscellaneous → Interactive tour</b>.</p>
<p class="witness-tour-donate">If Witness is useful in your work, consider a donation at meridiansecuritylabs.com/donate.</p>`,
    },
  ];
}
