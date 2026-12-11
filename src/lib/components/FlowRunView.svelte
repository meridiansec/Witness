<script lang="ts">
  import MessageViewer from "$lib/components/MessageViewer.svelte";
  import type { FlowRunDoc, FlowStepResult } from "$lib/types";
  import { base64ToBytes } from "$lib/flows/model";

  let {
    run,
    running = false,
  }: {
    run: FlowRunDoc | null;
    running?: boolean;
  } = $props();

  let executionIndex = $state(0);
  let selectedKey = $state<string | null>(null);

  const execution = $derived(run?.executions[Math.min(executionIndex, (run?.executions.length ?? 1) - 1)] ?? null);
  const selected = $derived.by((): { step: FlowStepResult; key: string } | null => {
    if (!execution) return null;
    const keyed = execution.steps.map((step, position) => ({ step, key: `${position}` }));
    return keyed.find((entry) => entry.key === selectedKey) ?? keyed.find((entry) => entry.step.status === "failed" || entry.step.status === "error" || entry.step.status === "blocked") ?? keyed[0] ?? null;
  });

  function statusText(step: FlowStepResult): string {
    if (step.statusCode !== null) return `${step.statusCode}${step.durationMs !== null ? ` · ${step.durationMs} ms` : ""}`;
    return step.status;
  }
</script>

<div class="run">
  {#if !run}
    <p class="empty">{running ? "Starting…" : "Run the flow to see results here."}</p>
  {:else}
    <header>
      <strong class={`badge ${run.status}`}>{running ? "Running…" : run.status}</strong>
      <span>{run.flowName}</span>
      <small>{run.startedAt ? new Date(run.startedAt).toLocaleString() : ""}</small>
    </header>

    {#if run.executions.length > 1}
      <div class="tabs" role="tablist" aria-label="Identities">
        {#each run.executions as item, position (position)}
          <button role="tab" aria-selected={position === executionIndex} class:active={position === executionIndex} onclick={() => { executionIndex = position; selectedKey = null; }}>
            <span class={`dot ${item.status}`}></span>{item.identityName ?? "No identity"}
          </button>
        {/each}
      </div>
    {/if}

    {#if execution}
      {#if execution.error}<p class={`banner ${execution.status}`} role="alert">{execution.error}</p>{/if}
      <div class="body">
        <ol class="steps" aria-label="Step results">
          {#each execution.steps as step, position (position)}
            <li>
              <button class:active={selected?.key === `${position}`} onclick={() => (selectedKey = `${position}`)}>
                <span class={`dot ${step.status}`} aria-hidden="true"></span>
                <span class="label">
                  {#if step.path.length}<small>{step.path.join(" › ")} ›</small>{/if}
                  <strong>{step.name}</strong>
                </span>
                <small class="code">{statusText(step)}</small>
              </button>
            </li>
          {/each}
          {#if running}<li class="pending">Running…</li>{/if}
        </ol>

        {#if selected}
          {@const step = selected.step}
          <div class="detail">
            <h4>{step.name} <span class={`badge ${step.status}`}>{step.status}</span></h4>
            {#if step.error}<p class="error">{step.error}</p>{/if}
            {#each step.notes as note, noteIndex (noteIndex)}<p class="note">{note}</p>{/each}
            {#if step.extractions.length}
              <table>
                <thead><tr><th>Variable</th><th>Value</th><th></th></tr></thead>
                <tbody>
                  {#each step.extractions as extraction, extractionIndex (extractionIndex)}
                    <tr><td>{extraction.variable}</td><td class="value">{extraction.value}</td><td class="note">{extraction.note}</td></tr>
                  {/each}
                </tbody>
              </table>
            {/if}
            {#if step.assertions.length}
              <ul class="assertions">
                {#each step.assertions as assertion, assertionIndex (assertionIndex)}
                  <li class:fail={!assertion.passed}><span class="dot" class:fail={!assertion.passed} aria-hidden="true"></span>{assertion.label}{assertion.detail ? ` — ${assertion.detail}` : ""}</li>
                {/each}
              </ul>
            {/if}
            <div class="message-pair">
            {#if step.requestB64}
              <div class="viewer"><MessageViewer title="Request as sent" kind="request" raw={base64ToBytes(step.requestB64)} /></div>
            {/if}
            {#if step.responseB64}
              <div class="viewer"><MessageViewer title="Response" kind="response" raw={base64ToBytes(step.responseB64)} /></div>
              {#if step.truncated}<p class="note">Bodies are shortened to keep the project small.</p>{/if}
            {/if}
            </div>
          </div>
        {/if}
      </div>

      {#if Object.keys(execution.variables).length}
        <details class="variables">
          <summary>Variables at the end of the run ({Object.keys(execution.variables).length})</summary>
          <table>
            <tbody>
              {#each Object.entries(execution.variables) as [name, value] (name)}
                <tr><td>{name}</td><td class="value">{value}</td></tr>
              {/each}
            </tbody>
          </table>
        </details>
      {/if}
    {/if}
  {/if}
</div>

<style>
  .run { display: flex; flex-direction: column; align-items: stretch; gap: 10px; height: 100%; min-height: 0; padding: 12px; overflow: hidden; color: var(--text); font-size: var(--font-size-body); }
  .empty { color: var(--muted); margin: 0; }
  header { display: flex; gap: 10px; align-items: baseline; flex-wrap: wrap; }
  small { color: var(--muted); }
  .badge { padding: 1px 8px; border-radius: 10px; font-size: var(--font-size-compact); font-weight: 750; text-transform: capitalize; background: var(--surface-3); color: var(--text); }
  .badge.passed { background: var(--success-soft); color: var(--success); }
  .badge.failed, .badge.error { background: var(--danger-soft); color: var(--danger); }
  .badge.blocked { background: color-mix(in srgb, var(--warning) 22%, var(--base)); color: var(--warning); }
  .badge.cancelled, .badge.skipped { background: var(--surface-3); color: var(--muted); }
  .tabs { display: flex; gap: 3px; flex-wrap: wrap; align-items: flex-end; }
  .tabs button { display: flex; gap: 6px; align-items: center; min-height: 28px; padding: 0 10px; border: 1px solid var(--border); border-bottom: 2px solid transparent; border-radius: 3px 3px 0 0; background: var(--nestedtabsbg, var(--surface)); color: var(--muted); font: inherit; cursor: pointer; }
  .tabs button.active { color: var(--text); border-color: color-mix(in srgb, var(--accent) 40%, var(--border)); }
  .dot { width: 7px; height: 7px; border-radius: 50%; background: var(--muted); }
  .dot.passed { background: var(--success); box-shadow: 0 0 0 3px var(--success-soft); }
  .dot.failed, .dot.error, .dot.fail { background: var(--danger); box-shadow: 0 0 0 3px var(--danger-soft); }
  .dot.blocked { background: var(--warning); box-shadow: 0 0 0 3px color-mix(in srgb, var(--warning) 22%, transparent); }
  .banner { margin: 0; padding: 8px 10px; border-radius: 3px; background: var(--danger-soft); border: 1px solid color-mix(in srgb, var(--danger) 45%, var(--border)); color: var(--danger); }
  .banner.blocked { background: color-mix(in srgb, var(--warning) 16%, var(--surface)); border-color: color-mix(in srgb, var(--warning) 45%, var(--border)); color: var(--warning); }
  .body { display: grid; grid-template-columns: minmax(200px, 280px) minmax(0, 1fr); gap: 12px; flex: 1; min-height: 0; align-items: stretch; }
  .steps { list-style: none; margin: 0; padding: 0; display: grid; align-content: start; min-height: 0; border: 1px solid var(--border); border-radius: 3px; overflow-x: clip; overflow-y: auto; overflow-anchor: none; }
  .steps button { width: 100%; display: grid; grid-template-columns: 16px minmax(0, 1fr) auto; gap: 6px; align-items: center; padding: 7px 8px; text-align: left; border: 0; border-bottom: 1px solid var(--border); border-radius: 0; background: transparent; color: inherit; font: inherit; cursor: pointer; }
  .steps li:last-child button { border-bottom: 0; }
  .steps button:hover, .steps button.active { background: var(--accent-soft); }
  .steps button.active { box-shadow: inset 3px 0 var(--accent); }
  .steps .label { display: grid; overflow: hidden; }
  .steps .label strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 650; }
  .steps .code { white-space: nowrap; color: var(--muted); font-size: var(--font-size-compact); }
  .pending { padding: 7px 8px; color: var(--muted); }
  .detail { display: grid; align-content: start; gap: 8px; min-width: 0; min-height: 0; overflow-x: clip; overflow-y: auto; overflow-anchor: none; }
  h4 { margin: 0; display: flex; gap: 8px; align-items: center; font-size: var(--font-size-body); color: var(--text); }
  .error { margin: 0; color: var(--danger); overflow-wrap: anywhere; }
  .note { margin: 0; color: var(--muted); font-size: var(--font-size-compact); }
  table { border-collapse: collapse; width: 100%; font-size: var(--font-size-compact); }
  th, td { text-align: left; padding: 3px 8px; border-bottom: 1px solid var(--border); vertical-align: top; }
  th { color: var(--muted); font-weight: 750; letter-spacing: .06em; text-transform: uppercase; }
  .value { font-family: ui-monospace, monospace; overflow-wrap: anywhere; }
  .assertions { list-style: none; margin: 0; padding: 0; display: grid; gap: 4px; }
  .assertions li { display: flex; align-items: center; gap: 6px; color: var(--success); }
  .assertions li .dot { background: var(--success); box-shadow: 0 0 0 3px var(--success-soft); }
  .assertions li.fail { color: var(--danger); }
  .assertions li.fail .dot { background: var(--danger); box-shadow: 0 0 0 3px var(--danger-soft); }
  .message-pair { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 12px; align-items: stretch; min-width: 0; }
  .message-pair .viewer { height: 460px; }
  .viewer > :global(.message-viewer) { height: 100%; }
  .viewer { height: 240px; border: 1px solid var(--border); border-radius: 3px; overflow: hidden; }
  .variables summary { cursor: pointer; color: var(--muted); font-size: var(--font-size-compact); font-weight: 750; letter-spacing: .06em; text-transform: uppercase; }
</style>
