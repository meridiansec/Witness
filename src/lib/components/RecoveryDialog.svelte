<script lang="ts">
  import type { RecoverableProject } from "$lib/types";
  import { formatRelativeTime } from "$lib/format";
  import ConfirmDialog from "./ConfirmDialog.svelte";

  let {
    open,
    copies,
    busy = false,
    onRecover,
    onSaveAs,
    onDiscard,
    onClose,
  }: {
    open: boolean;
    copies: RecoverableProject[];
    busy?: boolean;
    onRecover: (copy: RecoverableProject) => void | Promise<void>;
    onSaveAs: (copy: RecoverableProject) => void | Promise<void>;
    onDiscard: (copy: RecoverableProject) => void | Promise<void>;
    onClose: () => void;
  } = $props();

  let selectedId = $state<string | null>(null);
  let discardTarget = $state<RecoverableProject | null>(null);
  let dialogEl: HTMLDivElement | undefined = $state();

  const selected = $derived(copies.find((copy) => copy.id === selectedId) ?? copies[0] ?? null);

  $effect(() => {
    if (open) dialogEl?.focus();
  });

  function canRecover(copy: RecoverableProject) {
    return copy.temporary || copy.archiveStatus === "unchanged" || copy.archiveStatus === "missing";
  }

  function note(copy: RecoverableProject) {
    switch (copy.archiveStatus) {
      case "none":
        return "Temporary session. Recover reopens it.";
      case "unchanged":
        return "Recover saves this work back to the original file.";
      case "missing":
        return "The original file is gone. Recover saves it there again.";
      case "changed":
        return "The original file changed since. Use Save as… to keep both.";
      default:
        return "Can't confirm the original file is unchanged. Use Save as… to keep both.";
    }
  }

  function formatSize(bytes: number) {
    if (bytes < 1024) return `${bytes} B`;
    const units = ["KB", "MB", "GB", "TB"];
    let value = bytes / 1024;
    let unit = 0;
    while (value >= 1024 && unit < units.length - 1) {
      value /= 1024;
      unit += 1;
    }
    return `${value.toFixed(value < 10 ? 1 : 0)} ${units[unit]}`;
  }

  function meta(copy: RecoverableProject) {
    const parts = [formatSize(copy.sizeBytes)];
    if (copy.lastModified) parts.unshift(formatRelativeTime(copy.lastModified));
    return parts.join(" · ");
  }

  function confirmDiscard() {
    const copy = discardTarget;
    discardTarget = null;
    if (copy) void onDiscard(copy);
  }

  function handleKeydown(event: KeyboardEvent) {
    if (discardTarget) return;
    if (event.key === "Escape" && !busy) {
      event.stopPropagation();
      onClose();
      return;
    }
    if ((event.key === "ArrowDown" || event.key === "ArrowUp") && copies.length && selected) {
      event.preventDefault();
      const index = copies.indexOf(selected);
      const next = event.key === "ArrowDown" ? Math.min(index + 1, copies.length - 1) : Math.max(index - 1, 0);
      selectedId = copies[next].id;
    }
  }
</script>

{#if open}
  <div
    class="recovery-backdrop"
    role="presentation"
    onclick={(event) => { if (event.target === event.currentTarget && !busy) onClose(); }}
  >
    <div
      class="recovery-dialog"
      role="dialog"
      aria-modal="true"
      aria-labelledby="recovery-dialog-title"
      tabindex="-1"
      bind:this={dialogEl}
      onkeydown={handleKeydown}
    >
      <header>
        <h2 id="recovery-dialog-title">Recover unsaved work</h2>
        <p>Kept for 30 days after Witness closed without saving.</p>
      </header>
      {#if copies.length && selected}
        <div class="recovery-list" role="listbox" aria-label="Unsaved work">
          {#each copies as copy (copy.id)}
            <button
              class="recovery-option"
              class:selected={copy.id === selected.id}
              type="button"
              role="option"
              aria-selected={copy.id === selected.id}
              disabled={busy}
              onclick={() => (selectedId = copy.id)}
              ondblclick={() => { if (canRecover(copy)) void onRecover(copy); }}
            >
              <span class="recovery-option-text">
                <strong>{copy.name}</strong>
                <small data-tooltip={copy.archivePath ?? undefined}>{copy.archivePath ?? "Temporary session"}</small>
              </span>
              <small class="recovery-option-meta">{meta(copy)}</small>
            </button>
          {/each}
        </div>
        <p class="recovery-note" class:warning={!canRecover(selected)}>{note(selected)}</p>
        <footer>
          <button class="danger" type="button" disabled={busy} onclick={() => (discardTarget = selected)}>Discard</button>
          <span></span>
          <button type="button" disabled={busy} onclick={() => void onSaveAs(selected)}>Save as…</button>
          <button
            class="confirm"
            type="button"
            disabled={busy || !canRecover(selected)}
            onclick={() => void onRecover(selected)}
          >Recover</button>
        </footer>
      {:else}
        <div class="recovery-empty">No unsaved work to recover.</div>
        <footer>
          <span></span>
          <button type="button" onclick={onClose}>Close</button>
        </footer>
      {/if}
    </div>
  </div>
{/if}
<ConfirmDialog
  open={discardTarget !== null}
  title="Discard unsaved work?"
  message={`Permanently delete the unsaved work in “${discardTarget?.name ?? "this project"}”? This cannot be undone.${discardTarget?.archivePath ? " The .wns file itself is not touched." : ""}`}
  confirmLabel="Discard"
  onConfirm={confirmDiscard}
  onCancel={() => (discardTarget = null)}
/>

<style>
  .recovery-backdrop {
    position: fixed;
    z-index: 110;
    inset: 0;
    display: grid;
    place-items: center;
    padding: 20px;
    background: var(--backdrop);
    backdrop-filter: var(--backdrop-blur);
  }
  .recovery-dialog {
    display: grid;
    gap: 12px;
    width: min(400px, calc(100vw - 40px));
    max-height: calc(100vh - 40px);
    padding: 16px;
    color: var(--text);
    font-size: var(--font-size-body);
    line-height: 1.4;
    border: 1px solid var(--border);
    border-radius: 10px;
    background: var(--surface);
    box-shadow: var(--shadow);
    outline: none;
  }
  header { display: grid; gap: 3px; }
  h2 { margin: 0; font-size: var(--font-size-heading); font-weight: 600; }
  header p { margin: 0; color: var(--muted); font-size: var(--font-size-compact); }
  .recovery-list {
    display: grid;
    gap: 2px;
    max-height: 200px;
    overflow-y: auto;
    scrollbar-width: none;
  }
  .recovery-list::-webkit-scrollbar { display: none; }
  .recovery-option {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    align-items: center;
    gap: 10px;
    width: 100%;
    padding: 6px 8px;
    color: inherit;
    font: inherit;
    text-align: left;
    border: 1px solid transparent;
    border-radius: 7px;
    background: transparent;
    cursor: pointer;
  }
  .recovery-option:hover:not(:disabled) { background: var(--surface-2); }
  .recovery-option.selected {
    border-color: var(--border);
    background: var(--surface-2);
  }
  .recovery-option:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
  .recovery-option:disabled { cursor: wait; }
  .recovery-option-text { display: grid; min-width: 0; }
  .recovery-option strong { font-size: var(--font-size-body); font-weight: 600; }
  .recovery-option small {
    overflow: hidden;
    color: var(--muted);
    font-size: var(--font-size-compact);
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .recovery-note {
    margin: 0;
    color: var(--muted);
    font-size: var(--font-size-compact);
  }
  .recovery-note.warning { color: var(--warning); }
  .recovery-empty {
    display: grid;
    place-items: center;
    height: 64px;
    color: var(--muted);
    border: 1px dashed var(--border);
    border-radius: 8px;
    font-size: var(--font-size-compact);
  }
  footer { display: flex; align-items: center; gap: 6px; }
  footer > span { flex: 1; }
  footer button {
    min-height: 30px;
    padding: 0 12px;
    color: var(--text);
    font: inherit;
    font-size: var(--font-size-compact);
    border: 1px solid var(--border);
    border-radius: 7px;
    background: var(--surface-2);
    cursor: pointer;
  }
  footer button:hover:not(:disabled) { border-color: color-mix(in srgb, var(--border), white 14%); }
  footer button:disabled { opacity: 0.5; cursor: not-allowed; }
  footer .danger { color: var(--danger); }
  footer .danger:hover:not(:disabled) { border-color: color-mix(in srgb, var(--danger) 45%, transparent); background: color-mix(in srgb, var(--danger) 10%, transparent); }
  footer .confirm {
    color: var(--on-solid);
    font-weight: 700;
    border-color: var(--success);
    background: var(--success);
  }
  footer .confirm:hover:not(:disabled) {
    border-color: var(--success-hover);
    background: var(--success-hover);
  }
</style>
