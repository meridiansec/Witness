<script lang="ts">
  import { onMount } from "svelte";
  import { commands, isTauri, onWitnessEvent } from "$lib/api";
  import { formatTime } from "$lib/format";
  import ConfirmDialog from "./ConfirmDialog.svelte";
  import type {
    JscoutConfig,
    JscoutExchange,
    JscoutFinding,
    JscoutFindingKind,
    JscoutJob,
    JscoutMonitor,
    JscoutScanState,
    JscoutScanTargets,
    JscoutStatus,
    WitnessEvent,
  } from "$lib/types";

  let {
    onError,
    onOpenScope,
  }: {
    onError: (reason: unknown) => void;
    onOpenScope?: () => void;
  } = $props();

  const PAGE_SIZE = 100;
  const POLL_INTERVAL_MS = 5000;
  const REFRESH_THROTTLE_MS = 1200;

  const KIND_LABELS: Record<JscoutFindingKind, string> = {
    endpoint: "Endpoint",
    parameter: "Parameter",
    secret: "Secret",
    key: "Key",
    form: "Form",
    fileUpload: "Upload",
    sourceMap: "Source map",
    riskySink: "Sink",
  };
  const KIND_ORDER = Object.keys(KIND_LABELS) as JscoutFindingKind[];
  const STATE_LABELS: Record<JscoutScanState, string> = {
    unscanned: "Unscanned",
    scanned: "Scanned",
    skipped: "Skipped",
    error: "Error",
  };

  const SCAN_FOR: { key: keyof JscoutScanTargets; label: string; hint: string }[] = [
    { key: "endpoints", label: "Endpoints & URL parameters", hint: "API paths, absolute URLs, fetch/XHR targets, query and path parameters" },
    { key: "secrets", label: "Secrets", hint: "Passwords, tokens, private keys, JWTs, credentials in URLs" },
    { key: "keys", label: "Keys", hint: "Provider API keys and identifiers (cloud, payments, chat, maps…)" },
    { key: "forms", label: "Forms", hint: "HTML forms with their action, method and fields" },
    { key: "fileUploads", label: "File upload features", hint: "File inputs, multipart forms, FormData file appends, upload endpoints" },
    { key: "sourceMaps", label: "Source maps", hint: "Source map references and exposed source map files" },
    { key: "riskySinks", label: "Risky sinks (noisy)", hint: "eval, innerHTML, document.write and similar — common in normal frameworks" },
  ];

  let status = $state<JscoutStatus | null>(null);
  let draft = $state<JscoutConfig | null>(null);
  let view = $state<"findings" | "exchanges">("findings");
  let findings = $state<JscoutFinding[]>([]);
  let findingsTotal = $state(0);
  let exchanges = $state<JscoutExchange[]>([]);
  let exchangesTotal = $state(0);
  let kindFilter = $state<"" | JscoutFindingKind>("");
  let stateFilter = $state<"" | JscoutScanState>("");
  let search = $state("");
  let loading = $state(false);
  let resetOpen = $state(false);

  const counts = $derived(status?.counts);
  const job = $derived(status?.job);
  const jobRunning = $derived(Boolean(job?.running));
  const canScan = $derived(
    Boolean(status?.enabled && status.projectOpen && !jobRunning && (counts?.unscanned ?? 0) > 0),
  );
  const progressPercent = $derived(
    job && job.total > 0 ? Math.min(100, Math.round((job.processed / job.total) * 100)) : 0,
  );
  const shownCount = $derived(view === "findings" ? findings.length : exchanges.length);
  const totalCount = $derived(view === "findings" ? findingsTotal : exchangesTotal);

  const fmt = (value: number) => new Intl.NumberFormat().format(value);

  function formatSize(bytes: number) {
    if (bytes < 1024) return `${bytes} B`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
    return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  }

  async function loadConfig() {
    if (!isTauri()) return;
    try {
      draft = await commands.jscoutGetConfig();
    } catch (reason) {
      onError(reason);
    }
  }

  async function refreshStatus() {
    if (!isTauri()) return;
    try {
      status = await commands.jscoutGetStatus();
    } catch {
    }
  }

  let resultsRequest = 0;

  async function loadResults(append = false) {
    if (!isTauri() || !status?.projectOpen) {
      ++resultsRequest;
      findings = [];
      findingsTotal = 0;
      exchanges = [];
      exchangesTotal = 0;
      return;
    }
    const request = ++resultsRequest;
    loading = true;
    try {
      const query = search.trim() || null;
      if (view === "findings") {
        const page = await commands.jscoutListFindings({
          kind: kindFilter || null,
          search: query,
          offset: append ? findings.length : 0,
          limit: PAGE_SIZE,
        });
        if (request !== resultsRequest) return;
        findings = append ? [...findings, ...page.items] : page.items;
        findingsTotal = page.total;
      } else {
        const page = await commands.jscoutListExchanges({
          state: stateFilter || null,
          search: query,
          offset: append ? exchanges.length : 0,
          limit: PAGE_SIZE,
        });
        if (request !== resultsRequest) return;
        exchanges = append ? [...exchanges, ...page.items] : page.items;
        exchangesTotal = page.total;
      }
    } catch (reason) {
      if (request === resultsRequest) onError(reason);
    } finally {
      if (request === resultsRequest) loading = false;
    }
  }

  async function refreshAll() {
    await refreshStatus();
    if (shownCount <= PAGE_SIZE) await loadResults();
  }

  let refreshTimer: ReturnType<typeof setTimeout> | undefined;

  function scheduleRefresh() {
    if (refreshTimer) return;
    refreshTimer = setTimeout(() => {
      refreshTimer = undefined;
      void refreshAll();
    }, REFRESH_THROTTLE_MS);
  }

  let searchTimer: ReturnType<typeof setTimeout> | undefined;

  function onSearchInput() {
    clearTimeout(searchTimer);
    searchTimer = setTimeout(() => void loadResults(), 250);
  }

  function setView(next: "findings" | "exchanges") {
    if (view === next) return;
    view = next;
    void loadResults();
  }

  function handleEvent(event: WitnessEvent) {
    if (event.kind === "scope" || event.kind === "project") {
      scheduleRefresh();
      return;
    }
    if (event.kind !== "plugin") return;
    const payload = event.payload as { pluginId?: string; name?: string; data?: unknown };
    if (payload.pluginId !== "jscout") return;
    if ((payload.name === "progress" || payload.name === "started") && status) {
      status.job = payload.data as JscoutJob;
    }
    if (payload.name === "monitor" && status) {
      status.monitor = payload.data as JscoutMonitor;
      return;
    }
    if (payload.name === "configChanged") void loadConfig();
    scheduleRefresh();
  }

  onMount(() => {
    void loadConfig();
    void refreshStatus().then(() => loadResults());
    const poll = window.setInterval(() => void refreshAll(), POLL_INTERVAL_MS);
    let unlisten: (() => void) | undefined;
    let disposed = false;
    if (isTauri()) {
      void onWitnessEvent(handleEvent).then((value) => {
        if (disposed) value();
        else unlisten = value;
      });
    }
    return () => {
      disposed = true;
      window.clearInterval(poll);
      clearTimeout(refreshTimer);
      clearTimeout(searchTimer);
      unlisten?.();
    };
  });

  function saveConfigSoon() {
    setTimeout(() => void saveConfig(), 0);
  }

  async function saveConfig() {
    if (!draft) return;
    try {
      await commands.jscoutSetConfig($state.snapshot(draft) as JscoutConfig);
      await refreshStatus();
    } catch (reason) {
      onError(reason);
      await loadConfig();
    }
  }

  async function startScan(ids: string[] | null = null) {
    try {
      const started = await commands.jscoutStartScan(ids);
      if (status) status.job = started;
      scheduleRefresh();
    } catch (reason) {
      onError(reason);
    }
  }

  async function cancelScan() {
    try {
      const snapshot = await commands.jscoutCancelScan();
      if (status) status.job = snapshot;
    } catch (reason) {
      onError(reason);
    }
  }

  async function confirmReset() {
    resetOpen = false;
    try {
      await commands.jscoutResetScans(null);
      await refreshAll();
    } catch (reason) {
      onError(reason);
    }
  }

  async function copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
    } catch (reason) {
      onError(reason);
    }
  }

  function findingTitle(finding: JscoutFinding) {
    return `${finding.method} ${finding.url}${finding.line ? ` (line ${finding.line})` : ""}\n${finding.context}`;
  }
</script>

<section class="jscout">
  <header>
    <div>
      <p>JSCOUT</p>
      <h1>Mine in-scope JavaScript, HTML and JSON</h1>
    </div>
    <div class="actions">
      {#if jobRunning}
        <button class="text-button" onclick={() => void cancelScan()}>Cancel scan</button>
      {:else}
        <button
          class="text-button primary"
          disabled={!canScan}
          onclick={() => void startScan(null)}
          data-tooltip="Scan every unscanned in-scope response"
        >Scan unscanned{counts ? ` (${fmt(counts.unscanned)})` : ""}</button>
      {/if}
      <button
        class="text-button"
        disabled={jobRunning || !counts || counts.scanned + counts.skipped + counts.errors === 0}
        onclick={() => (resetOpen = true)}
        data-tooltip="Forget all scan results so everything counts as unscanned"
      >Reset results</button>
    </div>
  </header>

  {#if status && !status.projectOpen}
    <div class="banner">Open or create a project to use JScout.</div>
  {/if}
  {#if status && status.projectOpen && !status.scopeHasRules}
    <div class="banner warn">
      <span>
        No in-scope rules are defined, so every captured host counts as in scope.
        Add in-scope rules to limit JScout to your target.
      </span>
      {#if onOpenScope}<button class="text-button" onclick={() => onOpenScope?.()}>Open Scope</button>{/if}
    </div>
  {/if}

  {#if draft}
    <div class="config-grid">
      <fieldset>
        <legend>Scan for</legend>
        {#each SCAN_FOR as option (option.key)}
          <label class="check" title={option.hint}>
            <input
              type="checkbox"
              bind:checked={draft.scanFor[option.key]}
              onchange={saveConfigSoon}
            />
            <span><b>{option.label}</b><small>{option.hint}</small></span>
          </label>
        {/each}
        <label class="field">
          <span>Skip responses larger than (KB)</span>
          <input
            type="number"
            min="64"
            max="102400"
            bind:value={draft.maxBodyKb}
            onchange={saveConfigSoon}
          />
        </label>
      </fieldset>

      <fieldset>
        <legend>Scan when</legend>
        <label class="mode" class:selected={draft.scanWhen === "live"}>
          <input type="radio" name="jscout-scan-when" value="live" bind:group={draft.scanWhen} onchange={saveConfigSoon} />
          <span>
            <b>Sync with live traffic <em class="tag danger">not recommended · heavy</em></b>
            <small>Scans every new response as it is captured. Costs CPU and disk reads on every request.</small>
          </span>
        </label>
        <label class="mode" class:selected={draft.scanWhen === "smart"}>
          <input type="radio" name="jscout-scan-when" value="smart" bind:group={draft.scanWhen} onchange={saveConfigSoon} />
          <span>
            <b>Scan often (smart)</b>
            <small>Scans small batches in the background, but pauses while request volume or app memory is above the limits below.</small>
          </span>
        </label>
        {#if draft.scanWhen === "smart"}
          <div class="smart-grid">
            <label class="field">
              <span>Pause above (requests / min)</span>
              <input type="number" min="1" max="100000" bind:value={draft.smart.pauseAboveRequestsPerMinute} onchange={saveConfigSoon} />
            </label>
            <label class="field">
              <span>Pause above (app memory, MB)</span>
              <input type="number" min="128" max="65536" bind:value={draft.smart.pauseAboveMemoryMb} onchange={saveConfigSoon} />
            </label>
            <label class="field">
              <span>Batch every (seconds)</span>
              <input type="number" min="2" max="3600" bind:value={draft.smart.intervalSeconds} onchange={saveConfigSoon} />
            </label>
            <label class="field">
              <span>Responses per batch</span>
              <input type="number" min="1" max="100" bind:value={draft.smart.batchSize} onchange={saveConfigSoon} />
            </label>
          </div>
        {/if}
        <label class="mode" class:selected={draft.scanWhen === "onDemand"}>
          <input type="radio" name="jscout-scan-when" value="onDemand" bind:group={draft.scanWhen} onchange={saveConfigSoon} />
          <span>
            <b>Scan on demand</b>
            <small>Nothing runs until you press “Scan unscanned” or scan individual responses from the list below.</small>
          </span>
        </label>
        <small class="note">
          Changing what to scan for does not rescan responses that were already scanned.
          Use “Reset results” (or Rescan on a single response) to apply new settings to them.
        </small>
      </fieldset>
    </div>
  {/if}

  {#if counts && status}
    <div class="status-strip" aria-label="Scan status">
      <div class="chips">
        <span class="chip"><i>In scope</i><b>{fmt(counts.eligible)}</b></span>
        <span class="chip" class:attention={counts.unscanned > 0}><i>Unscanned</i><b>{fmt(counts.unscanned)}</b></span>
        <span class="chip"><i>Scanned</i><b>{fmt(counts.scanned)}</b></span>
        <span class="chip"><i>Skipped</i><b>{fmt(counts.skipped)}</b></span>
        <span class="chip" class:bad={counts.errors > 0}><i>Errors</i><b>{fmt(counts.errors)}</b></span>
        <span class="chip"><i>Findings</i><b>{fmt(counts.findings)}</b></span>
      </div>
      {#if status.mode === "smart"}
        <div class="monitor" class:paused={status.monitor.paused}>
          <span class="dot"></span>
          {#if status.monitor.paused}
            Smart scan paused — {status.monitor.reason === "memory" ? "app memory is above the limit" : "request volume is above the limit"}
          {:else}
            Smart scan active
          {/if}
          <small>
            {fmt(status.monitor.requestsPerMinute)} req/min{status.monitor.memoryMb !== null ? ` · ${fmt(status.monitor.memoryMb)} MB` : ""}
          </small>
        </div>
      {:else if status.mode === "live"}
        <div class="monitor"><span class="dot"></span>Scanning live traffic</div>
      {/if}
    </div>
    {#if job && (job.running || job.finishedAt)}
      <div class="job" class:done={!job.running}>
        <div class="bar" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow={progressPercent}>
          <i style={`width:${job.running ? progressPercent : 100}%`}></i>
        </div>
        <span>
          {#if job.running}
            Scanning… {fmt(job.processed)} of {fmt(Math.max(job.total, job.processed))}
          {:else if job.cancelled}
            Scan cancelled after {fmt(job.processed)}
          {:else}
            Scan finished — {fmt(job.processed)} processed
          {/if}
          · {fmt(job.scanned)} scanned · {fmt(job.skipped)} skipped · {fmt(job.errors)} errors · {fmt(job.findings)} findings
        </span>
      </div>
    {/if}
  {/if}

  <section class="results">
    <div class="results-bar">
      <div class="seg" role="tablist" aria-label="JScout results">
        <button role="tab" aria-selected={view === "findings"} class:active={view === "findings"} onclick={() => setView("findings")}>Findings</button>
        <button role="tab" aria-selected={view === "exchanges"} class:active={view === "exchanges"} onclick={() => setView("exchanges")}>Requests</button>
      </div>
      {#if view === "findings"}
        <select bind:value={kindFilter} onchange={() => void loadResults()} aria-label="Filter findings by type">
          <option value="">All types</option>
          {#each KIND_ORDER as kind}
            <option value={kind}>{KIND_LABELS[kind]}{counts?.byKind[kind] ? ` (${fmt(counts.byKind[kind])})` : ""}</option>
          {/each}
        </select>
      {:else}
        <select bind:value={stateFilter} onchange={() => void loadResults()} aria-label="Filter requests by scan state">
          <option value="">All states</option>
          {#each Object.keys(STATE_LABELS) as key}
            <option value={key}>{STATE_LABELS[key as JscoutScanState]}</option>
          {/each}
        </select>
      {/if}
      <input
        bind:value={search}
        oninput={onSearchInput}
        placeholder={view === "findings" ? "Search values, labels, URLs…" : "Search URLs…"}
        aria-label="Search results"
      />
    </div>

    <div class="list" role="list">
      {#if view === "findings"}
        {#each findings as finding (finding.id)}
          <div class="row finding" role="listitem" title={findingTitle(finding)}>
            <span class={`sev ${finding.severity}`}>{finding.severity}</span>
            <span class="kind">{KIND_LABELS[finding.kind] ?? finding.kind}</span>
            <span class="label">{finding.label}</span>
            <code class="value">{finding.value}</code>
            <span class="where">{finding.host}{finding.path.split("?")[0]}{finding.line ? `:${finding.line}` : ""}</span>
            <span class="row-actions">
              <button class="text-button compact" onclick={() => void copy(finding.value)}>Copy</button>
              <button class="text-button compact" disabled={jobRunning} onclick={() => void startScan([finding.requestId])}>Rescan</button>
            </span>
          </div>
        {:else}
          <div class="empty">
            {#if loading}Loading…
            {:else if !status?.projectOpen}No project is open.
            {:else if counts && counts.scanned === 0}Nothing has been scanned yet. Press “Scan unscanned” to analyse in-scope responses.
            {:else}No findings match the current filters.{/if}
          </div>
        {/each}
      {:else}
        {#each exchanges as exchange (exchange.id)}
          <div class="row exchange" role="listitem" title={exchange.note || exchange.url}>
            <span class={`state ${exchange.state}`}>{STATE_LABELS[exchange.state] ?? exchange.state}</span>
            <span class="method">{exchange.method}</span>
            <span class="status">{exchange.status}</span>
            <span class="where wide">{exchange.host}{exchange.path}</span>
            <span class="size">{formatSize(exchange.size)}</span>
            <span class="count">{exchange.state === "scanned" ? `${fmt(exchange.findingCount)} found` : exchange.note}</span>
            <span class="time">{exchange.scannedAt ? formatTime(exchange.scannedAt) : "—"}</span>
            <span class="row-actions">
              <button class="text-button compact" disabled={jobRunning || !status?.enabled} onclick={() => void startScan([exchange.id])}>
                {exchange.state === "unscanned" ? "Scan" : "Rescan"}
              </button>
            </span>
          </div>
        {:else}
          <div class="empty">
            {#if loading}Loading…
            {:else if !status?.projectOpen}No project is open.
            {:else}No in-scope JavaScript, HTML or JSON responses match the current filters.{/if}
          </div>
        {/each}
      {/if}
    </div>

    <footer>
      <span>{fmt(shownCount)} shown of {fmt(totalCount)}</span>
      {#if shownCount < totalCount}
        <button class="text-button compact" disabled={loading} onclick={() => void loadResults(true)}>Load more</button>
      {/if}
      <span class="hint">Responses are scanned, not request bodies. Findings are stored unencrypted in the project.</span>
    </footer>
  </section>

  <ConfirmDialog
    open={resetOpen}
    title="Reset JScout results?"
    message="This deletes every finding and marks all responses as unscanned again. Captured traffic is not affected."
    confirmLabel="Reset results"
    onConfirm={() => void confirmReset()}
    onCancel={() => (resetOpen = false)}
  />
</section>

<style>
  .jscout { display: flex; flex-direction: column; gap: 10px; width: min(1180px, 100%); height: 100%; margin: auto; padding: 0 22px 14px; overflow: auto; color: var(--text); }
  header { display: flex; align-items: center; justify-content: space-between; padding-top: 10px; }
  header p { margin: 0 0 4px; color: var(--accent); font-size: var(--font-size-compact); font-weight: 800; letter-spacing: .14em; }
  h1 { margin: 0; font-size: var(--font-size-title); }
  .actions { display: flex; gap: 6px; align-items: center; }
  input, select, button { height: 30px; padding: 0 8px; border: 1px solid var(--border-strong); border-radius: 4px; color: var(--text); background: var(--surface); }
  button { cursor: pointer; }
  button:disabled { opacity: .4; cursor: default; }
  button.primary { border-color: var(--accent); color: var(--accent); }
  button.compact { height: 24px; font-size: var(--font-size-compact); }

  .banner { display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 8px 10px; border: 1px solid var(--border); border-radius: 6px; background: var(--surface); color: var(--muted); font-size: var(--font-size-compact); }
  .banner.warn { border-color: color-mix(in srgb, var(--warning) 45%, var(--border)); color: var(--warning); }

  .config-grid { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 10px; }
  fieldset { display: grid; align-content: start; gap: 6px; min-width: 0; margin: 0; padding: 10px; border: 1px solid var(--border); border-radius: 8px; background: var(--surface); }
  legend { padding: 0 6px; color: var(--accent); font-size: var(--font-size-compact); font-weight: 800; letter-spacing: .1em; text-transform: uppercase; }
  .check, .mode { display: grid; grid-template-columns: 18px minmax(0, 1fr); gap: 8px; align-items: start; cursor: pointer; }
  .check input, .mode input { height: auto; margin: 2px 0 0; }
  .check b, .mode b { display: block; font-size: var(--font-size-body); font-weight: 650; }
  .check small, .mode small, .note { display: block; color: var(--muted); font-size: var(--font-size-compact); line-height: 1.35; }
  .mode { padding: 8px; border: 1px solid transparent; border-radius: 6px; }
  .mode.selected { border-color: var(--accent); background: color-mix(in srgb, var(--accent) 8%, transparent); }
  .tag { margin-left: 6px; padding: 1px 6px; border-radius: 999px; font-size: var(--font-size-compact); font-style: normal; font-weight: 700; }
  .tag.danger { color: var(--danger); background: color-mix(in srgb, var(--danger) 16%, transparent); }
  .field { display: grid; gap: 3px; color: var(--muted); font-size: var(--font-size-compact); }
  .field input { width: 100%; box-sizing: border-box; }
  .smart-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 8px; margin: 0 0 2px 26px; }

  .status-strip { display: flex; align-items: center; justify-content: space-between; gap: 10px; flex-wrap: wrap; }
  .chips { display: flex; gap: 6px; flex-wrap: wrap; }
  .chip { display: inline-flex; align-items: baseline; gap: 6px; padding: 5px 9px; border: 1px solid var(--border); border-radius: 5px; background: var(--surface-2); }
  .chip i { color: var(--muted); font-size: var(--font-size-compact); font-style: normal; }
  .chip b { font-size: var(--font-size-heading); }
  .chip.attention b { color: var(--accent); }
  .chip.bad b { color: var(--danger); }
  .monitor { display: inline-flex; align-items: center; gap: 6px; color: var(--success); font-size: var(--font-size-compact); font-weight: 650; }
  .monitor small { color: var(--muted); font-weight: 500; }
  .monitor .dot { width: 7px; height: 7px; border-radius: 50%; background: currentColor; }
  .monitor.paused { color: var(--warning); }
  .job { display: grid; gap: 4px; color: var(--muted); font-size: var(--font-size-compact); }
  .bar { height: 6px; overflow: hidden; border-radius: 999px; background: var(--surface-3); }
  .bar i { display: block; height: 100%; background: var(--accent); transition: width .25s ease; }
  .job.done .bar i { background: var(--success); }

  .results { display: flex; flex: 1; flex-direction: column; min-height: 320px; gap: 8px; }
  .results-bar { display: flex; align-items: center; gap: 6px; }
  .results-bar input { flex: 1; min-width: 140px; }
  .seg { display: inline-flex; }
  .seg button { border-radius: 0; }
  .seg button:first-child { border-radius: 4px 0 0 4px; }
  .seg button:last-child { border-radius: 0 4px 4px 0; border-left: 0; }
  .seg button.active { color: var(--accent); border-color: var(--accent); }
  .list { flex: 1; min-height: 0; overflow: auto; border: 1px solid var(--border); border-radius: 6px; background: var(--bg); }
  .row { display: grid; align-items: center; gap: 8px; min-height: 34px; padding: 0 8px; border-bottom: 1px solid var(--border); font-size: var(--font-size-body); }
  .row.finding { grid-template-columns: 62px 84px 150px minmax(0, 1.4fr) minmax(0, 1fr) auto; }
  .row.exchange { grid-template-columns: 86px 54px 42px minmax(0, 1fr) 70px minmax(0, 150px) 76px auto; }
  .row > span, .row > code { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .value { color: var(--syntax-header-important); font: var(--font-size-body) ui-monospace, SFMono-Regular, Menlo, monospace; }
  .label, .where, .size, .count, .time, .status { color: var(--muted); }
  .kind { color: var(--info); }
  .sev { font-size: var(--font-size-compact); font-weight: 800; text-transform: uppercase; }
  .sev.high { color: var(--danger); } .sev.medium { color: var(--warning); } .sev.low { color: var(--info); } .sev.info { color: var(--muted); }
  .state { font-size: var(--font-size-compact); font-weight: 700; }
  .state.unscanned { color: var(--accent); } .state.scanned { color: var(--success); } .state.skipped { color: var(--muted); } .state.error { color: var(--danger); }
  .method { font-weight: 700; }
  .row-actions { display: inline-flex; gap: 4px; }
  .empty { display: grid; place-items: center; min-height: 160px; padding: 12px; color: var(--muted); text-align: center; }
  footer { display: flex; align-items: center; gap: 10px; color: var(--muted); font-size: var(--font-size-compact); }
  footer .hint { margin-left: auto; }

  @media (max-width: 950px) { .config-grid { grid-template-columns: 1fr; } .row.finding, .row.exchange { grid-template-columns: 1fr auto; } .row > :not(.where):not(.value):not(.row-actions) { display: none; } }
</style>
