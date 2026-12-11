<script lang="ts">
  import type { FlowSummary } from "$lib/types";

  let {
    flows,
    count,
    defaultName,
    busy = false,
    onConfirm,
    onCancel,
  }: {
    flows: FlowSummary[];
    count: number;
    defaultName: string;
    busy?: boolean;
    onConfirm: (target: { flowId: string | null; name: string }) => void;
    onCancel: () => void;
  } = $props();

  let choice = $state("");
  let name = $state("");
  let initialised = false;

  $effect(() => {
    if (initialised) return;
    initialised = true;
    name = defaultName;
    choice = flows[0]?.id ?? "";
  });

  const creating = $derived(choice === "");
  const valid = $derived(!creating || name.trim().length > 0);

  function submit(event: SubmitEvent): void {
    event.preventDefault();
    if (!valid || busy) return;
    onConfirm({ flowId: creating ? null : choice, name: name.trim() });
  }

  function onKey(event: KeyboardEvent): void {
    if (event.key === "Escape") onCancel();
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="modal-backdrop" role="presentation" onclick={(event) => { if (event.target === event.currentTarget) onCancel(); }}>
  <div class="dialog" role="dialog" aria-modal="true" aria-labelledby="flow-target-title">
  <form onsubmit={submit}>
    <p class="eyebrow">ADD TO FLOW</p>
    <h2 id="flow-target-title">Add {count === 1 ? "request" : `${count} requests`} to a flow</h2>
    <p class="message">Steps are added at the end, in the order of selection. Plugs and bindings can be set up in Flows.</p>
    <label class="option">
      <input type="radio" name="flow-target" value="" bind:group={choice} />
      <span>New flow</span>
    </label>
    {#if creating}
      <input class="name" bind:value={name} placeholder="Flow name" aria-label="Flow name" />
    {/if}
    {#each flows as flow (flow.id)}
      <label class="option">
        <input type="radio" name="flow-target" value={flow.id} bind:group={choice} />
        <span>{flow.name} <small>{flow.stepCount} step{flow.stepCount === 1 ? "" : "s"}</small></span>
      </label>
    {/each}
    <div class="dialog-actions">
      <button class="text-button" type="button" onclick={onCancel}>Cancel</button>
      <button class="text-button save-button" type="submit" disabled={!valid || busy}>{busy ? "Adding…" : creating ? "Create flow" : "Add to flow"}</button>
    </div>
  </form>
  </div>
</div>

<style>
  .modal-backdrop { position: fixed; z-index: 60; inset: 0; display: grid; place-items: center; background: var(--backdrop); backdrop-filter: var(--backdrop-blur); }
  .dialog { width: min(440px, calc(100vw - 32px)); max-height: calc(100vh - 32px); overflow: auto; padding: 20px; color: var(--text); border: 1px solid var(--border-strong); border-radius: 8px; background: var(--surface); box-shadow: var(--shadow); font-size: var(--font-size-body); }
  form { display: grid; gap: 10px; }
  .eyebrow { margin: 0; color: var(--accent); font-size: var(--font-size-compact); font-weight: 800; letter-spacing: .13em; }
  h2 { margin: -3px 0 0; font-size: var(--font-size-heading); color: var(--text); }
  .message { margin: 0; color: var(--muted); }
  .option { display: flex; gap: 8px; align-items: center; padding: 4px 2px; }
  .option input { accent-color: var(--accent); }
  small { color: var(--muted); }
  .name { height: 34px; margin-left: 24px; padding: 0 9px; border: 1px solid var(--border-strong); border-radius: 3px; color: var(--text); background: var(--input); font: inherit; }
  .dialog-actions { display: flex; justify-content: flex-end; gap: 5px; margin-top: 4px; }
</style>
