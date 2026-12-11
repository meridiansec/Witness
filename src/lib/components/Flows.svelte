<script lang="ts">
  import { onDestroy, untrack } from "svelte";
  import { commands } from "$lib/api";
  import ConfirmDialog from "$lib/components/ConfirmDialog.svelte";
  import DuplicateButton from "$lib/components/DuplicateButton.svelte";
  import FlowRunView from "$lib/components/FlowRunView.svelte";
  import FlowStepEditor from "$lib/components/FlowStepEditor.svelte";
  import RecycleBinIcon from "$lib/components/RecycleBinIcon.svelte";
  import type {
    EnvironmentVariable,
    FlowDoc,
    FlowRunDoc,
    FlowRunSummary,
    FlowStep,
    FlowSummary,
    IdentityBundle,
  } from "$lib/types";
  import { applySuggestions, suggestLinks, type LinkSuggestion } from "$lib/flows/autolink";
  import { runFlow, summarizeRun, type RunIdentity } from "$lib/flows/engine";
  import { describeSource } from "$lib/flows/extract";
  import {
    base64ToBytes,
    bytesToBase64,
    createFlow,
    createFlowStep,
    createRequestStep,
    describeRequest,
    MAX_DELAY_MS,
    MAX_FLOW_STEPS,
    MAX_RANDOM_LENGTH,
    MAX_SAMPLE_BYTES,
    newId,
    normalizeFlowDoc,
    producedVariables,
    textToBytes,
    validateFlow,
  } from "$lib/flows/model";
  import {
    createFlowDeps,
    loadFlowDoc,
    persistRun,
    saveFlowDoc,
  } from "$lib/flows/store";

  type ReplaySource = { id: number; title: string; tls: boolean; empty: boolean };
  type Panel = "step" | "run" | "history" | "links";
  type FlowConfirm =
    | { kind: "delete-flow"; name: string }
    | { kind: "clear-runs" }
    | { kind: "delete-run"; id: string; summary: string };

  let {
    environmentVariables,
    replayTabs,
    loadReplayTab,
    focusFlowId = null,
    revision = 0,
    active = true,
    onFocusHandled,
    onError,
    onStatus,
  }: {
    environmentVariables: EnvironmentVariable[];
    replayTabs: ReplaySource[];
    loadReplayTab: (id: number) => Promise<{ request: Uint8Array; response: Uint8Array } | null>;
    focusFlowId?: string | null;
    revision?: number;
    active?: boolean;
    onFocusHandled: () => void;
    onError: (reason: unknown) => void;
    onStatus: (message: string) => void;
  } = $props();

  let flows = $state<FlowSummary[]>([]);
  let flow = $state<FlowDoc | null>(null);
  let selectedStepId = $state<string | null>(null);
  let panel = $state<Panel>("step");
  let saveState = $state<"saved" | "dirty" | "saving" | "error">("saved");
  let loading = $state(true);
  let identityBundle = $state<IdentityBundle | null>(null);
  let running = $state(false);
  let liveRun = $state<FlowRunDoc | null>(null);
  let viewedRun = $state<FlowRunDoc | null>(null);
  let lastRunFull = $state.raw<FlowRunDoc | null>(null);
  let runHistory = $state<FlowRunSummary[]>([]);
  let runError = $state("");
  let suggestions = $state<LinkSuggestion[]>([]);
  let acceptedSuggestionIds = $state<string[]>([]);
  let suggestionNote = $state("");
  let replayPickerOpen = $state(false);
  let replayPicked = $state<number[]>([]);
  let confirm = $state<FlowConfirm | null>(null);
  let confirmBusy = $state(false);
  let showSettings = $state(false);

  let abortController: AbortController | null = null;
  let saveTimer: ReturnType<typeof setTimeout> | undefined;
  let saveVersion = 0;
  let loadToken = 0;

  const selectedIndex = $derived(flow ? flow.steps.findIndex((step) => step.id === selectedStepId) : -1);
  const available = $derived(flow && selectedIndex >= 0 ? producedVariables(flow, selectedIndex) : []);
  const identityOptions = $derived(
    (identityBundle?.identities ?? []).map((identity) => ({
      id: identity.id,
      name: identity.name,
      groupName: identityBundle?.groups.find((group) => group.id === identity.groupId)?.name ?? "",
    })),
  );
  const shownRun = $derived(liveRun ?? viewedRun);
  const stepStatus = $derived.by(() => {
    const map = new Map<string, string>();
    for (const step of shownRun?.executions[0]?.steps ?? []) {
      if (!step.path.length) map.set(step.stepId, step.status);
    }
    return map;
  });
  const flowNames = $derived(new Map(flows.map((summary) => [summary.id, summary.name])));

  async function refreshList(): Promise<void> {
    try {
      flows = await commands.flowsList();
    } catch (reason) {
      onError(reason);
    }
  }

  async function refreshRuns(flowId: string): Promise<void> {
    try {
      runHistory = await commands.flowsListRuns(flowId);
    } catch (reason) {
      onError(reason);
    }
  }

  function asRunDoc(value: unknown): FlowRunDoc | null {
    if (!value || typeof value !== "object") return null;
    const record = value as Partial<FlowRunDoc>;
    return Array.isArray(record.executions) && typeof record.flowId === "string" ? (record as FlowRunDoc) : null;
  }

  async function openFlow(id: string): Promise<void> {
    await flushSave();
    const token = ++loadToken;
    try {
      const doc = await loadFlowDoc(id);
      if (token !== loadToken) return;
      flow = doc;
      confirm = null;
      selectedStepId = doc?.steps[0]?.id ?? null;
      panel = "step";
      liveRun = null;
      viewedRun = null;
      lastRunFull = null;
      runError = "";
      suggestions = [];
      saveState = "saved";
      if (doc) {
        await refreshRuns(doc.id);
        const latest = runHistory[0];
        if (latest && token === loadToken) {
          const record = await commands.flowsGetRun(latest.id);
          if (token === loadToken) viewedRun = asRunDoc(record?.doc);
        }
      } else {
        runHistory = [];
      }
    } catch (reason) {
      onError(reason);
    }
  }

  async function save(): Promise<void> {
    if (!flow) return;
    clearTimeout(saveTimer);
    saveTimer = undefined;
    const version = ++saveVersion;
    saveState = "saving";
    try {
      const summary = await saveFlowDoc($state.snapshot(flow) as FlowDoc);
      flows = flows.some((item) => item.id === summary.id)
        ? flows.map((item) => (item.id === summary.id ? summary : item))
        : [summary, ...flows];
      if (version === saveVersion) saveState = "saved";
    } catch (reason) {
      saveState = "error";
      onError(reason);
    }
  }

  async function flushSave(): Promise<void> {
    if (saveTimer !== undefined || saveState === "dirty") await save();
  }

  function touch(): void {
    if (!flow) return;
    saveState = "dirty";
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => void save(), 700);
  }

  onDestroy(() => {
    if (saveTimer !== undefined) void save();
  });

  $effect(() => {
    void revision;
    untrack(() => {
      void (async () => {
        await refreshList();
        loading = false;
        if (flow && saveState === "saved" && !running) {
          const fresh = await loadFlowDoc(flow.id).catch(() => null);
          if (fresh && flow && saveState === "saved") flow = fresh;
        }
      })();
    });
  });

  // The first visit to Flows opens the top flow, unless one is already open or being focused.
  let autoOpenDone = false;
  $effect(() => {
    if (!active || loading || autoOpenDone) return;
    untrack(() => {
      autoOpenDone = true;
      if (flow || focusFlowId || !flows.length) return;
      void openFlow(flows[0].id);
    });
  });

  $effect(() => {
    const id = focusFlowId;
    if (!id) return;
    untrack(() => {
      void openFlow(id).then(onFocusHandled);
    });
  });

  async function createNew(): Promise<void> {
    try {
      await flushSave();
      const doc = createFlow(`Flow ${flows.length + 1}`);
      const summary = await saveFlowDoc(doc);
      flows = [summary, ...flows];
      await openFlow(doc.id);
    } catch (reason) {
      onError(reason);
    }
  }

  async function duplicateFlow(): Promise<void> {
    if (!flow) return;
    try {
      await flushSave();
      const copy = normalizeFlowDoc($state.snapshot(flow), newId("flow"), flow.name);
      copy.id = newId("flow");
      copy.name = `${flow.name} copy`;
      copy.steps = copy.steps.map(freshStepIds);
      const summary = await saveFlowDoc(copy);
      flows = [summary, ...flows];
      await openFlow(copy.id);
    } catch (reason) {
      onError(reason);
    }
  }

  async function deleteFlow(): Promise<boolean> {
    if (!flow) return false;
    const id = flow.id;
    try {
      clearTimeout(saveTimer);
      saveTimer = undefined;
      await commands.flowsDelete(id);
      flows = flows.filter((item) => item.id !== id);
      flow = null;
      selectedStepId = null;
      viewedRun = null;
      liveRun = null;
      runHistory = [];
      saveState = "saved";
      onStatus("Flow deleted");
      return true;
    } catch (reason) {
      onError(reason);
      return false;
    }
  }

  function freshStepIds(step: FlowStep): FlowStep {
    return {
      ...step,
      id: newId("step"),
      plugs: step.plugs.map((plug) => ({ ...plug, id: newId("plug") })),
      bindings: step.bindings.map((binding) => ({ ...binding, id: newId("bind") })),
      assertions: step.assertions.map((assertion) => ({ ...assertion, id: newId("assert") })),
    };
  }

  function appendSteps(steps: FlowStep[]): void {
    if (!flow || !steps.length) return;
    const room = MAX_FLOW_STEPS - flow.steps.length;
    if (room <= 0) {
      onStatus(`A flow can have at most ${MAX_FLOW_STEPS} steps`);
      return;
    }
    flow.steps.push(...steps.slice(0, room));
    selectedStepId = steps[0].id;
    panel = "step";
    touch();
    if (steps.length > room) onStatus(`Only ${room} of ${steps.length} steps fit (limit ${MAX_FLOW_STEPS})`);
  }

  function addBlankRequest(): void {
    const raw = textToBytes("GET / HTTP/1.1\r\nHost: example.com\r\n\r\n");
    appendSteps([createRequestStep({ raw, tls: true, name: "New request" })]);
  }

  function addFlowStep(): void {
    if (!flow) return;
    appendSteps([createFlowStep("", "Run flow")]);
  }

  function moveStep(position: number, direction: -1 | 1): void {
    if (!flow) return;
    const target = position + direction;
    if (target < 0 || target >= flow.steps.length) return;
    const [step] = flow.steps.splice(position, 1);
    flow.steps.splice(target, 0, step);
    touch();
  }

  function removeStep(id: string): void {
    if (!flow) return;
    const position = flow.steps.findIndex((step) => step.id === id);
    if (position < 0) return;
    flow.steps.splice(position, 1);
    if (selectedStepId === id) selectedStepId = flow.steps[Math.min(position, flow.steps.length - 1)]?.id ?? null;
    touch();
  }

  function duplicateStep(id: string): void {
    if (!flow) return;
    const position = flow.steps.findIndex((step) => step.id === id);
    if (position < 0 || flow.steps.length >= MAX_FLOW_STEPS) return;
    const copy = freshStepIds($state.snapshot(flow.steps[position]) as FlowStep);
    copy.name = `${copy.name} copy`;
    flow.steps.splice(position + 1, 0, copy);
    selectedStepId = copy.id;
    touch();
  }

  function headOfRequest(step: FlowStep): string {
    if (step.kind === "flow") return `Runs ${flowNames.get(step.flowId) ?? (step.flowId ? "a missing flow" : "(no flow chosen)")}`;
    if (!step.requestB64) return "(empty)";
    const description = describeRequest(base64ToBytes(step.requestB64.slice(0, 6000)));
    const head = `${description.method} ${description.host}${description.path}`;
    return step.repeat > 1 ? `${head} · ×${step.repeat}` : head;
  }

  async function importFromReplay(): Promise<void> {
    const picked = replayTabs.filter((tab) => replayPicked.includes(tab.id) && !tab.empty);
    replayPicked = [];
    replayPickerOpen = false;
    const steps: FlowStep[] = [];
    try {
      for (const tab of picked) {
        const content = await loadReplayTab(tab.id);
        if (!content?.request.length) continue;
        steps.push(createRequestStep({
          raw: content.request,
          tls: tab.tls,
          response: content.response,
          origin: `Replay tab ${tab.title}`,
        }));
      }
    } catch (reason) {
      onError(reason);
      return;
    }
    if (steps.length) appendSteps(steps);
  }

  async function loadIdentities(): Promise<void> {
    try {
      identityBundle = await commands.getIdentityGroups();
    } catch (reason) {
      onError(reason);
    }
  }

  function setIdentityGroup(groupId: string): void {
    if (!flow) return;
    if (!groupId) {
      flow.identity = null;
    } else {
      const group = identityBundle?.groups.find((candidate) => candidate.id === groupId);
      const members = (identityBundle?.identities ?? []).filter((identity) => identity.groupId === groupId);
      flow.identity = { groupId, groupName: group?.name ?? "", identityIds: members.map((identity) => identity.id) };
    }
    touch();
  }

  function toggleIdentity(id: string, on: boolean): void {
    if (!flow?.identity) return;
    const next = new Set(flow.identity.identityIds);
    if (on) next.add(id);
    else next.delete(id);
    flow.identity.identityIds = [...next];
    touch();
  }

  $effect(() => {
    if (showSettings && !identityBundle) untrack(() => void loadIdentities());
    if (flow && !identityBundle) untrack(() => void loadIdentities());
  });

  function findLinks(): void {
    if (!flow) return;
    const snapshot = $state.snapshot(flow) as FlowDoc;
    suggestions = suggestLinks(snapshot.steps, { cookieJar: snapshot.settings.cookieJar });
    acceptedSuggestionIds = suggestions.map((suggestion) => suggestion.id);
    suggestionNote = suggestions.length ? "" : "No links found. Steps need recorded sample responses, and values must match exactly.";
    panel = "links";
  }

  function applyLinks(): void {
    if (!flow) return;
    const accepted = suggestions.filter((suggestion) => acceptedSuggestionIds.includes(suggestion.id));
    if (!accepted.length) return;
    const snapshot = $state.snapshot(flow) as FlowDoc;
    const result = applySuggestions(snapshot.steps, accepted);
    flow.steps = result.steps;
    suggestions = [];
    suggestionNote = result.skipped.length
      ? `Applied ${accepted.length - result.skipped.length}. Skipped: ${result.skipped.join("; ")}`
      : `Applied ${accepted.length} link${accepted.length === 1 ? "" : "s"}.`;
    touch();
  }

  function toggleSuggestion(id: string, on: boolean): void {
    acceptedSuggestionIds = on
      ? [...acceptedSuggestionIds, id]
      : acceptedSuggestionIds.filter((candidate) => candidate !== id);
  }

  async function runNow(): Promise<void> {
    if (!flow || running) return;
    runError = "";
    await flushSave();
    const snapshot = $state.snapshot(flow) as FlowDoc;
    const problems = validateFlow(snapshot);
    if (problems.length) {
      runError = problems.join("\n");
      panel = "run";
      return;
    }

    let identities: RunIdentity[] | undefined;
    if (snapshot.identity) {
      try {
        const bundle = await commands.getIdentityGroups();
        identityBundle = bundle;
        identities = snapshot.identity.identityIds
          .map((id) => bundle.identities.find((identity) => identity.id === id))
          .filter((identity): identity is NonNullable<typeof identity> => Boolean(identity))
          .map((identity) => ({ id: identity.id, name: identity.name }));
      } catch (reason) {
        onError(reason);
        return;
      }
      if (!identities.length) {
        runError = "None of the selected ID+ identities exist any more. Choose identities again in the flow settings.";
        panel = "run";
        return;
      }
    }

    running = true;
    panel = "run";
    liveRun = null;
    viewedRun = null;
    const controller = new AbortController();
    abortController = controller;
    try {
      const finished = await runFlow(snapshot, createFlowDeps(), {
        signal: controller.signal,
        environment: snapshot.settings.applyEnvironment
          ? ($state.snapshot(environmentVariables) as EnvironmentVariable[])
          : [],
        identities,
        onProgress: (progress) => {
          liveRun = progress;
        },
      });
      lastRunFull = finished;
      viewedRun = finished;
      liveRun = null;
      onStatus(`Flow “${snapshot.name}”: ${summarizeRun(finished)}`);
      running = false;
      abortController = null;
      await persistRun(finished);
      if (flow?.id === snapshot.id) await refreshRuns(snapshot.id);
    } catch (reason) {
      liveRun = null;
      onError(reason);
    } finally {
      running = false;
      abortController = null;
    }
  }

  function cancelRun(): void {
    abortController?.abort();
  }

  async function openRun(id: string): Promise<void> {
    try {
      const record = await commands.flowsGetRun(id);
      const doc = asRunDoc(record?.doc);
      if (doc) {
        viewedRun = doc;
        lastRunFull = null;
        panel = "run";
      }
    } catch (reason) {
      onError(reason);
    }
  }

  async function clearRuns(runId: string | null): Promise<boolean> {
    if (!flow) return false;
    try {
      await commands.flowsDeleteRuns(flow.id, runId);
      await refreshRuns(flow.id);
      if (!runId || viewedRun?.id === runId) viewedRun = null;
      return true;
    } catch (reason) {
      onError(reason);
      return false;
    }
  }

  const confirmCopy = $derived.by(() => {
    if (!confirm) return { title: "", message: "", label: "Delete" };
    if (confirm.kind === "delete-flow") {
      return {
        title: "Delete flow?",
        message: `This permanently deletes “${confirm.name || "Untitled flow"}” and its saved runs.`,
        label: "Delete flow",
      };
    }
    if (confirm.kind === "clear-runs") {
      return {
        title: "Clear run history?",
        message: "This deletes every saved run for this flow. Captured traffic is not affected.",
        label: "Clear runs",
      };
    }
    return {
      title: "Delete run?",
      message: `This deletes the saved run “${confirm.summary}”.`,
      label: "Delete run",
    };
  });

  async function confirmAction(): Promise<void> {
    const pending = confirm;
    if (!pending || confirmBusy) return;
    confirmBusy = true;
    try {
      const ok = pending.kind === "delete-flow"
        ? await deleteFlow()
        : pending.kind === "clear-runs"
          ? await clearRuns(null)
          : await clearRuns(pending.id);
      if (ok && confirm === pending) confirm = null;
    } finally {
      confirmBusy = false;
    }
  }

  function updateSamplesFromRun(): void {
    const source = lastRunFull?.executions[0];
    if (!flow || !source) return;
    let updated = 0;
    for (const result of source.steps) {
      if (result.path.length || !result.responseB64) continue;
      const step = flow.steps.find((candidate) => candidate.id === result.stepId);
      if (!step || step.kind !== "request") continue;
      step.sampleResponseB64 = bytesToBase64(base64ToBytes(result.responseB64).subarray(0, MAX_SAMPLE_BYTES));
      updated += 1;
    }
    if (updated) {
      touch();
      onStatus(`Updated ${updated} sample response${updated === 1 ? "" : "s"} from the last run`);
    }
  }

  function describeSuggestion(suggestion: LinkSuggestion): string {
    return `${describeSource(suggestion.source)} → ${suggestion.location}`;
  }
</script>

<section class="flows" aria-label="Flows workspace">
  <header class="workspace-header">
    <div class="workspace-title">
      <span>{flows.length} {flows.length === 1 ? "flow" : "flows"}</span>
    </div>
    <div class="workspace-actions">
      <button class="text-button ghost" type="button" onclick={() => void createNew()}>+ Flow</button>
    </div>
  </header>

  <div class="workspace-body">
    <aside class="flow-pane" aria-label="Flows">
      <div class="pane-label">
        <span>Flows</span>
        <button type="button" data-tooltip="Create flow" aria-label="Create flow" onclick={() => void createNew()}>
          <svg viewBox="0 0 24 24" aria-hidden="true" focusable="false"><path d="M12 5v14M5 12h14" /></svg>
        </button>
      </div>
      <div class="flow-list">
        {#if loading}
          <p class="hint">Loading…</p>
        {:else if !flows.length}
          <div class="empty-list">
            <span aria-hidden="true">▹</span>
            <strong>No flows yet</strong>
            <small>Create one, or right-click requests in History or Replay and choose Add to flow…</small>
          </div>
        {/if}
        {#each flows as item (item.id)}
          <button type="button" class:active={flow?.id === item.id} onclick={() => void openFlow(item.id)}>
            <span class="flow-main">
              <strong>{item.name}</strong>
              <small>{item.stepCount} step{item.stepCount === 1 ? "" : "s"}</small>
            </span>
          </button>
        {/each}
      </div>
      {#if flow}
        <form class="flow-config" onsubmit={(event) => event.preventDefault()}>
          <label>
            <span>Sleep between requests (ms)</span>
            <input type="number" min="0" max={MAX_DELAY_MS} bind:value={flow.settings.delayMs} oninput={touch} aria-label="Sleep between requests in milliseconds" />
          </label>
          <label>
            <span>Random characters</span>
            <input bind:value={flow.settings.randomCharset} oninput={touch} spellcheck="false" aria-label="Random binding characters" />
          </label>
          <label>
            <span>Random length</span>
            <input type="number" min="1" max={MAX_RANDOM_LENGTH} bind:value={flow.settings.randomLength} oninput={touch} aria-label="Random binding length" />
          </label>
        </form>
      {/if}
    </aside>

    <section class="detail-pane" class:empty={!flow} aria-label="Flow">
    {#if !flow}
      <div class="empty-detail">
        <span aria-hidden="true">▹</span>
        <strong>{loading ? "Loading flows…" : "Select a flow"}</strong>
        <small>A flow is an ordered set of requests that run together, such as register, verify, then login. Values from one response can be carried into later requests.</small>
        <button class="text-button" type="button" onclick={() => void createNew()}>+ Create flow</button>
      </div>
    {:else}
      <header class="detail-header">
        <label class="flow-name">
          <input bind:value={flow.name} oninput={touch} aria-label="Flow name" placeholder="Flow name" />
        </label>
        <span class="save-state" class:bad={saveState === "error"}>{saveState === "saved" ? "Saved" : saveState === "saving" ? "Saving…" : saveState === "error" ? "Not saved" : "Unsaved"}</span>
        <div class="detail-actions">
          <button class="icon-action" type="button" aria-label="Config" data-tooltip="Config" onclick={() => (showSettings = true)}>
            <svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.9l.1.1-2.8 2.8-.1-.1a1.7 1.7 0 0 0-1.9-.3 1.7 1.7 0 0 0-1 1.6v.2h-4V21a1.7 1.7 0 0 0-1-1.6 1.7 1.7 0 0 0-1.9.3l-.1.1L4.2 17l.1-.1a1.7 1.7 0 0 0 .3-1.9A1.7 1.7 0 0 0 3 14H2.8v-4H3a1.7 1.7 0 0 0 1.6-1 1.7 1.7 0 0 0-.3-1.9L4.2 7 7 4.2l.1.1A1.7 1.7 0 0 0 9 4.6a1.7 1.7 0 0 0 1-1.6v-.2h4V3a1.7 1.7 0 0 0 1 1.6 1.7 1.7 0 0 0 1.9-.3l.1-.1L19.8 7l-.1.1a1.7 1.7 0 0 0-.3 1.9 1.7 1.7 0 0 0 1.6 1h.2v4H21a1.7 1.7 0 0 0-1.6 1Z"/></svg>
          </button>
          <DuplicateButton plain label="Duplicate flow" onclick={() => void duplicateFlow()} />
          <button class="icon-action delete" type="button" aria-label="Delete flow" data-tooltip="Delete flow" onclick={() => flow && (confirm = { kind: "delete-flow", name: flow.name })}>
            <RecycleBinIcon />
          </button>
          {#if running}
            <button class="text-button stop flow-primary" type="button" onclick={cancelRun}>Cancel</button>
          {:else}
            <button class="text-button flow-primary flow-run" type="button" onclick={() => void runNow()}>Run</button>
          {/if}
        </div>
      </header>

      <div class="split">
        <div class="steps-column">
          <div class="toolbar">
            <button class="text-button compact" type="button" onclick={addBlankRequest}>+ Request</button>
            <button class="text-button compact" type="button" onclick={addFlowStep} data-tooltip="Run another flow as a step">+ Flow</button>
            <div class="menu-anchor">
              <button class="text-button compact" type="button" onclick={() => (replayPickerOpen = !replayPickerOpen)} aria-expanded={replayPickerOpen} disabled={!replayTabs.length}>From Replay…</button>
              {#if replayPickerOpen}
                <div class="popover" role="group" aria-label="Replay tabs">
                  {#each replayTabs as tab (tab.id)}
                    <label class:muted={tab.empty}>
                      <input type="checkbox" disabled={tab.empty} checked={replayPicked.includes(tab.id)} onchange={(event) => { replayPicked = event.currentTarget.checked ? [...replayPicked, tab.id] : replayPicked.filter((id) => id !== tab.id); }} />
                      Tab {tab.title}{tab.empty ? " (empty)" : ""}
                    </label>
                  {/each}
                  <button class="text-button accent" type="button" disabled={!replayPicked.length} onclick={() => void importFromReplay()}>Add {replayPicked.length || ""} to flow</button>
                </div>
              {/if}
            </div>
            <button class="text-button compact" type="button" onclick={findLinks} disabled={flow.steps.length < 2} data-tooltip="Find values in later requests that came from earlier responses">Suggest links</button>
          </div>
          <ol class="steps">
            {#each flow.steps as step, position (step.id)}
              <li class:active={step.id === selectedStepId} class:disabled={!step.enabled}>
                <button type="button" class="pick" onclick={() => { selectedStepId = step.id; panel = "step"; }}>
                  <span class="index">{position + 1}</span>
                  <span class="text">
                    <strong>{step.name}</strong>
                    <small>{headOfRequest(step)}</small>
                  </span>
                  <span class={`status-dot ${stepStatus.get(step.id) ?? ""}`} aria-hidden="true"></span>
                </button>
                <span class="controls">
                  <button type="button" aria-label="Move up" data-tooltip="Move up" disabled={position === 0} onclick={() => moveStep(position, -1)}>
                    <svg viewBox="0 0 24 24" aria-hidden="true" focusable="false"><path d="M12 19V5" /><path d="m6 11 6-6 6 6" /></svg>
                  </button>
                  <button type="button" aria-label="Move down" data-tooltip="Move down" disabled={position === flow.steps.length - 1} onclick={() => moveStep(position, 1)}>
                    <svg viewBox="0 0 24 24" aria-hidden="true" focusable="false"><path d="M12 5v14" /><path d="m6 13 6 6 6-6" /></svg>
                  </button>
                  <button type="button" aria-label="Duplicate step" data-tooltip="Duplicate step" onclick={() => duplicateStep(step.id)}>
                    <svg viewBox="0 0 24 24" aria-hidden="true" focusable="false"><rect x="9" y="9" width="10" height="11" rx="1"></rect><path d="M15 9V5H5v11h4"></path></svg>
                  </button>
                  <button type="button" class="danger" aria-label="Remove step" data-tooltip="Remove step" onclick={() => removeStep(step.id)}>
                    <RecycleBinIcon />
                  </button>
                </span>
              </li>
            {:else}
              <li class="hint">No steps yet. Add a request, or send requests here from History and Replay.</li>
            {/each}
          </ol>
        </div>

        <div class="panel">
          <div class="tabs" role="tablist">
            <button role="tab" aria-selected={panel === "step"} class:active={panel === "step"} onclick={() => (panel = "step")}>Step</button>
            <button role="tab" aria-selected={panel === "run"} class:active={panel === "run"} onclick={() => (panel = "run")}>Run{running ? " …" : ""}</button>
            <button role="tab" aria-selected={panel === "history"} class:active={panel === "history"} onclick={() => (panel = "history")}>History ({runHistory.length})</button>
            {#if suggestions.length || suggestionNote}
              <button role="tab" aria-selected={panel === "links"} class:active={panel === "links"} onclick={() => (panel = "links")}>Links ({suggestions.length})</button>
            {/if}
          </div>

          {#if panel === "step"}
            {#if active}
              {#if selectedIndex >= 0 && flow}
                <FlowStepEditor
                  bind:step={flow.steps[selectedIndex]}
                  index={selectedIndex}
                  {available}
                  {flows}
                  identities={identityOptions}
                  currentFlowId={flow.id}
                  onChange={touch}
                  {onError}
                />
              {:else}
                <p class="hint pad">Select a step to edit it.</p>
              {/if}
            {/if}
          {:else if panel === "run"}
            {#if runError}<pre class="run-error" role="alert">{runError}</pre>{/if}
            {#if lastRunFull && !running}
              <div class="pad"><button class="text-button compact" type="button" onclick={updateSamplesFromRun}>Update samples from last run</button></div>
            {/if}
            {#if active}<FlowRunView run={shownRun} {running} />{/if}
          {:else if panel === "history"}
            <div class="pad history">
              <div class="section-head">
                <strong>Previous runs</strong>
                <button class="text-button compact" type="button" disabled={!runHistory.length} onclick={() => (confirm = { kind: "clear-runs" })}>Clear all</button>
              </div>
              <p class="hint">Run results are stored in the project, and may include tokens and passwords from responses.</p>
              {#each runHistory as item (item.id)}
                <div class="history-row">
                  <button type="button" class="history-open" onclick={() => void openRun(item.id)}>
                    <span class={`badge ${item.status}`}>{item.status}</span>
                    <span>{item.summary}</span>
                    <small>{new Date(item.startedAt).toLocaleString()}</small>
                  </button>
                  <button type="button" class="danger" aria-label="Delete run" data-tooltip="Delete run" onclick={() => (confirm = { kind: "delete-run", id: item.id, summary: item.summary })}>
                    <RecycleBinIcon />
                  </button>
                </div>
              {:else}
                <p class="hint">No runs yet.</p>
              {/each}
            </div>
          {:else if panel === "links"}
            <div class="pad links">
              <div class="section-head">
                <strong>Suggested links</strong>
                <button class="text-button accent" type="button" disabled={!acceptedSuggestionIds.length} onclick={applyLinks}>Apply {acceptedSuggestionIds.length}</button>
              </div>
              {#if suggestionNote}<p class="hint">{suggestionNote}</p>{/if}
              {#each suggestions as suggestion (suggestion.id)}
                <label class="suggestion">
                  <input type="checkbox" checked={acceptedSuggestionIds.includes(suggestion.id)} onchange={(event) => toggleSuggestion(suggestion.id, event.currentTarget.checked)} />
                  <span>
                    <strong>{suggestion.variable}</strong>
                    {suggestion.newPlug ? "" : "(existing plug)"}
                    <small>{suggestion.fromStepName} → {suggestion.toStepName}</small>
                    <small>{describeSuggestion(suggestion)}</small>
                    <code>{suggestion.value.length > 80 ? `${suggestion.value.slice(0, 80)}…` : suggestion.value}</code>
                  </span>
                </label>
              {/each}
            </div>
          {/if}
        </div>
      </div>
    {/if}
    </section>
  </div>

  {#if showSettings && flow}
    <div
      class="settings-backdrop"
      role="presentation"
      onclick={(event) => { if (event.target === event.currentTarget) showSettings = false; }}
      onkeydown={(event) => { if (event.key === "Escape") showSettings = false; }}
    >
      <div
        class="settings-dialog"
        role="dialog"
        tabindex="-1"
        aria-modal="true"
        aria-labelledby="flow-config-title"
        onclick={(event) => event.stopPropagation()}
      >
        <header>
          <h2 id="flow-config-title">Config</h2>
          <button class="text-button" type="button" onclick={() => (showSettings = false)}>Done</button>
        </header>
        <div class="settings">
          <input class="description" bind:value={flow.description} oninput={touch} placeholder="Description (optional)" aria-label="Description" />
          <label><input type="checkbox" bind:checked={flow.settings.stopOnFailure} onchange={touch} /> Stop at the first failed step</label>
          <label><input type="checkbox" bind:checked={flow.settings.applyEnvironment} onchange={touch} /> Apply Replay environment variables ({environmentVariables.length} active)</label>
          <label><input type="checkbox" bind:checked={flow.settings.cookieJar} onchange={touch} /> Carry cookies between steps (Set-Cookie → Cookie)</label>
          <label class:warn={flow.settings.allowOutOfScope}><input type="checkbox" bind:checked={flow.settings.allowOutOfScope} onchange={touch} /> Allow out-of-scope hosts{flow.settings.allowOutOfScope ? " — requests may reach hosts outside the project scope" : ""}</label>
          <label class="inline">Sleep between requests (ms) <input type="number" min="0" max={MAX_DELAY_MS} bind:value={flow.settings.delayMs} oninput={touch} /></label>
          <label class="inline">Variables returned when used as a step <input value={flow.exports.join(", ")} onchange={(event) => { if (flow) { flow.exports = event.currentTarget.value.split(",").map((name) => name.trim()).filter(Boolean); touch(); } }} placeholder="token, userId" /></label>
          <div class="identity">
            <strong>ID+</strong>
            {#if identityBundle?.groups.length}
              <select value={flow.identity?.groupId ?? ""} onchange={(event) => setIdentityGroup(event.currentTarget.value)} aria-label="ID+ group">
                <option value="">Run once, without ID+</option>
                {#each identityBundle.groups as group (group.id)}<option value={group.id}>Group: {group.name}</option>{/each}
              </select>
              {#if flow.identity}
                <div class="identity-list">
                  {#each identityBundle.identities.filter((identity) => identity.groupId === flow?.identity?.groupId) as identity (identity.id)}
                    <label><input type="checkbox" checked={flow.identity.identityIds.includes(identity.id)} onchange={(event) => toggleIdentity(identity.id, event.currentTarget.checked)} /> {identity.name}</label>
                  {/each}
                </div>
                <small>The flow runs once per selected identity, side by side. Each run has its own variables and cookies. Steps with “Use ID+” on send that identity’s credentials.</small>
              {/if}
            {:else}
              <small>No ID+ groups exist yet. Create identities in the ID+ tab to run a flow as several users.</small>
            {/if}
          </div>
        </div>
      </div>
    </div>
  {/if}

  <ConfirmDialog
    open={confirm !== null}
    title={confirmCopy.title}
    message={confirmCopy.message}
    confirmLabel={confirmCopy.label}
    busy={confirmBusy}
    onConfirm={() => void confirmAction()}
    onCancel={() => { if (!confirmBusy) confirm = null; }}
  />
</section>

<style>
  .flows { display: grid; grid-template-rows: 48px minmax(0, 1fr); height: 100%; min-height: 0; padding: 4px; color: var(--text); font-size: var(--font-size-body); background: var(--bg); overflow: hidden; }
  .flows :global(div:not(.cm-scroller)) { overflow-x: clip; }
  .flows :global(.cm-editor div:not(.cm-scroller)) { overflow-x: visible; }
  .flows :global(.cm-editor .cm-scroller) { overflow: auto; }
  .workspace-header { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 0 8px 0 11px; border: 1px solid var(--border); border-radius: 3px 3px 0 0; background: var(--surface); }
  .workspace-title, .workspace-actions, .detail-actions { display: flex; align-items: center; gap: 5px; min-width: 0; }
  .workspace-title span, .save-state { color: var(--muted); font-size: var(--font-size-compact); white-space: nowrap; }
  .save-state.bad { color: var(--danger); }
  .settings-backdrop {
    position: fixed;
    z-index: 110;
    inset: 0;
    display: grid;
    place-items: center;
    padding: 24px;
    background: var(--backdrop);
    backdrop-filter: var(--backdrop-blur);
  }
  .settings-dialog {
    display: grid;
    grid-template-rows: auto minmax(0, 1fr);
    width: min(560px, 100%);
    max-height: min(720px, calc(100dvh - 48px));
    overflow: hidden;
    border: 1px solid var(--border-strong);
    border-radius: 8px;
    background: var(--surface);
    box-shadow: var(--shadow);
  }
  .settings-dialog > header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 12px 14px;
    border-bottom: 1px solid var(--border);
  }
  .settings-dialog h2 { margin: 0; font-size: var(--font-size-heading); }

  .workspace-body { isolation: isolate; display: grid; grid-template-columns: 230px minmax(0, 1fr); min-height: 0; border: 1px solid var(--border); border-top: 0; background: var(--bg); overflow: hidden; }
  .flow-pane, .detail-pane { min-width: 0; min-height: 0; background: var(--surface); }
  .flow-pane { display: grid; grid-template-rows: 31px minmax(0, 1fr) auto; border-right: 1px solid var(--border); }
  .flow-config { display: grid; gap: 7px; padding: 8px; border-top: 1px solid var(--border); background: var(--surface-2); }
  .flow-config label { display: grid; gap: 3px; color: var(--muted); font-size: var(--font-size-compact); }
  .flow-config input { height: 28px; min-width: 0; padding: 0 7px; border: 1px solid var(--border-strong); border-radius: 3px; color: var(--text); background: var(--input); font: inherit; letter-spacing: 0; text-transform: none; font-weight: 600; }
  .pane-label { display: flex; align-items: center; justify-content: space-between; padding: 0 7px 0 9px; color: var(--muted); border-bottom: 1px solid var(--border); background: var(--surface-2); font-size: var(--font-size-compact); font-weight: 750; letter-spacing: .08em; text-transform: uppercase; }
  .pane-label > button, .controls > button, .history-row > button.danger {
    color: var(--muted);
    background: transparent;
    border: 1px solid transparent;
    border-radius: 4px;
  }
  .pane-label > button:hover:not(:disabled), .controls > button:hover:not(:disabled) { color: var(--text); border-color: var(--border); background: var(--surface-3); }
  .controls > button.danger, .history-row > button.danger { color: var(--danger); }
  .controls > button.danger:hover:not(:disabled), .history-row > button.danger:hover:not(:disabled) { color: var(--danger); border-color: color-mix(in srgb, var(--danger) 45%, var(--border)); background: var(--danger-soft); }
  .pane-label svg, .controls svg { fill: none; stroke: currentColor; stroke-width: var(--svgbuttonstrokewidth, 1.5); stroke-linecap: round; stroke-linejoin: round; }
  .flow-list { min-height: 0; padding: 8px 7px; overflow-x: clip; overflow-y: auto; }
  .flow-list > button { display: grid; width: 100%; margin-bottom: 2px; padding: 9px 9px; border: 0; border-radius: 8px; color: var(--muted); background: transparent; text-align: left; cursor: pointer; }
  .flow-list > button:hover { color: var(--text); }
  .flow-list > button.active { color: var(--text); background: color-mix(in srgb, var(--accent) 10%, transparent); }
  .flow-main { display: grid; min-width: 0; gap: 3px; }
  .flow-main strong, .flow-main small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .flow-main strong { font-size: var(--font-size-compact); font-weight: 650; }
  .flow-main small, small { color: var(--muted); font-size: var(--font-size-compact); }
  .empty-list, .empty-detail { display: grid; place-content: center; justify-items: center; gap: 6px; height: 100%; padding: 24px; color: var(--muted); text-align: center; font-size: var(--font-size-compact); }
  .empty-detail { gap: 12px; }
  .empty-list > span, .empty-detail > span { color: var(--accent); font-size: var(--font-size-title); }
  .empty-list strong, .empty-detail strong { color: var(--text); }
  .empty-detail small { max-width: 420px; }

  .detail-pane { display: flex; flex-direction: column; overflow: hidden; }
  .detail-pane.empty { display: grid; }
  .detail-header { display: flex; align-items: center; gap: 9px; padding: 6px 8px; border-bottom: 1px solid var(--border); background: var(--surface-2); }
  .flow-name { display: flex; flex: 1; min-width: 0; }
  .flow-name input { flex: 1; }
  .detail-actions .icon-action { display: grid; place-items: center; width: 28px; height: 28px; padding: 0; border: 0; color: var(--muted); background: transparent; cursor: pointer; transition: color .16s ease; }
  .detail-actions .icon-action:hover { color: var(--text); }
  .detail-actions .icon-action.delete:hover { color: var(--danger); }
  .detail-actions .icon-action:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  .detail-actions .icon-action svg { width: 16px; height: 16px; fill: none; stroke: currentColor; stroke-width: var(--svgbuttonstrokewidth, 1.5); stroke-linecap: round; stroke-linejoin: round; }
  .detail-actions button.flow-primary { box-sizing: border-box; width: 72px; }
  .detail-actions button.text-button.flow-run { color: var(--on-solid); border-color: var(--success); background: var(--success); font-weight: 700; }
  .detail-actions button.text-button.flow-run:hover:not(:disabled) { color: var(--on-solid); border-color: var(--success-hover-border); background: var(--success-hover); }
  .flow-name input, .settings input:not([type="checkbox"]), .settings select, .popover input { height: 29px; min-width: 0; padding: 0 7px; border: 1px solid var(--border-strong); border-radius: 3px; color: var(--text); background: var(--input); font: inherit; letter-spacing: 0; text-transform: none; font-weight: 600; }
  .settings { display: grid; gap: 10px; padding: 14px; overflow-x: clip; overflow-y: auto; background: var(--surface); }
  .settings label { display: flex; gap: 8px; align-items: center; color: var(--text); font-size: var(--font-size-body); }
  .settings label.inline { display: grid; grid-template-columns: minmax(0, 1fr) 120px; color: var(--muted); font-size: var(--font-size-compact); }
  .settings label.warn { color: var(--warning); }
  .settings .identity { display: grid; gap: 6px; }
  .settings .identity strong { color: var(--muted); font-size: var(--font-size-compact); font-weight: 750; letter-spacing: .08em; text-transform: uppercase; }
  .identity-list { display: flex; flex-wrap: wrap; gap: 4px 14px; }
  input[type="checkbox"] { accent-color: var(--accent); }

  .split { display: grid; grid-template-columns: minmax(260px, 340px) minmax(0, 1fr); flex: 1; min-height: 0; }
  .steps-column { display: flex; flex-direction: column; gap: 8px; min-height: 0; padding: 8px; border-right: 1px solid var(--border); overflow-x: clip; overflow-y: auto; }
  .toolbar { display: flex; flex-wrap: wrap; gap: 6px; }
  .menu-anchor { position: relative; }
  .popover { position: absolute; z-index: 20; top: calc(100% + 4px); left: 0; display: grid; gap: 10px; min-width: 220px; padding: 10px; color: var(--text); background: var(--surface); border: 1px solid var(--border-strong); border-radius: 8px; box-shadow: var(--shadow); }
  .popover label { display: flex; gap: 6px; align-items: center; width: fit-content; padding: 3px 10px; border-radius: 999px; background: var(--surface-2); }
  .popover label.muted { color: var(--muted); }
  .steps { list-style: none; margin: 0; padding: 0; display: grid; gap: 4px; }
  .steps li { display: grid; gap: 2px; padding: 4px; border: 1px solid var(--border); border-radius: 3px; background: var(--surface-2); }
  .steps li.active { border-color: var(--accent); background: var(--accent-soft); box-shadow: inset 3px 0 var(--accent); }
  .steps li.disabled .text { opacity: 0.5; }
  .steps .pick { display: grid; grid-template-columns: 22px minmax(0, 1fr) 12px; gap: 6px; align-items: center; width: 100%; text-align: left; border: 0; background: transparent; padding: 2px; color: inherit; cursor: pointer; }
  .steps .text { display: grid; overflow: hidden; }
  .steps .text strong, .steps .text small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .steps .text strong { font-weight: 650; }
  .steps .index { color: var(--muted); text-align: center; font-size: var(--font-size-compact); }
  .steps .controls { display: flex; gap: 2px; justify-content: flex-end; }
  .status-dot { width: 7px; height: 7px; border-radius: 50%; background: var(--muted); justify-self: center; }
  .status-dot.passed { background: var(--success); box-shadow: 0 0 0 3px var(--success-soft); }
  .status-dot.failed, .status-dot.error { background: var(--danger); box-shadow: 0 0 0 3px var(--danger-soft); }
  .status-dot.blocked { background: var(--warning); box-shadow: 0 0 0 3px color-mix(in srgb, var(--warning) 22%, transparent); }

  .panel { display: flex; flex-direction: column; min-width: 0; min-height: 0; overflow: hidden; }
  .pad, .panel > :global(.editor), .panel > :global(.run) { flex: 1; min-height: 0; min-width: 0; overflow-x: clip; overflow-y: auto; }
  .panel > :global(.run) { overflow-anchor: none; }
  .panel:has(> :global(.run)) > .pad { flex: 0 0 auto; overflow-x: clip; overflow-y: visible; }
  .tabs { display: flex; gap: 3px; align-items: flex-end; padding: 6px 8px 0; border-bottom: 1px solid var(--border); background: var(--surface); }
  .tabs button { min-height: 28px; padding: 0 12px; border: 1px solid var(--border); border-bottom: 2px solid transparent; border-radius: 3px 3px 0 0; color: var(--muted); background: var(--nestedtabsbg, var(--surface)); font: inherit; cursor: pointer; }
  .tabs button.active { color: var(--text); border-color: color-mix(in srgb, var(--accent) 40%, var(--border)); }
  .pad { padding: 12px; }
  .hint { margin: 0; color: var(--muted); font-size: var(--font-size-compact); }
  .run-error { margin: 12px; padding: 8px 10px; white-space: pre-wrap; background: var(--danger-soft); border: 1px solid color-mix(in srgb, var(--danger) 45%, var(--border)); border-radius: 4px; color: var(--danger); }
  .section-head { display: flex; justify-content: space-between; align-items: center; margin-bottom: 6px; }
  .section-head strong { color: var(--muted); font-size: var(--font-size-compact); font-weight: 750; letter-spacing: .08em; text-transform: uppercase; }
  .history, .links { display: grid; gap: 8px; align-content: start; }
  .history-row { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 4px; align-items: center; }
  .history-open { display: flex; gap: 10px; align-items: center; width: 100%; min-height: 36px; padding: 6px 8px; border: 1px solid transparent; border-bottom: 1px solid var(--border); border-radius: 0; color: var(--text); background: transparent; text-align: left; cursor: pointer; }
  .history-open:hover { background: var(--accent-soft); }
  .badge { padding: 1px 8px; border-radius: 10px; background: var(--surface-3); color: var(--text); text-transform: capitalize; font-size: var(--font-size-compact); font-weight: 750; }
  .badge.passed { background: var(--success-soft); color: var(--success); }
  .badge.failed, .badge.error { background: var(--danger-soft); color: var(--danger); }
  .badge.blocked { background: color-mix(in srgb, var(--warning) 22%, var(--base)); color: var(--warning); }
  .badge.cancelled, .badge.skipped { color: var(--muted); }
  .suggestion { display: flex; gap: 8px; padding: 6px 8px; border: 1px solid var(--border); border-radius: 3px; background: var(--surface-2); }
  .suggestion span { display: grid; gap: 2px; min-width: 0; }
  .suggestion code { color: var(--muted); overflow-wrap: anywhere; }
  button:disabled { opacity: 0.45; cursor: default; }
</style>
