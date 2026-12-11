<script lang="ts">
  import { tick } from "svelte";
  import { showErrorToast } from "$lib/errorToast";
  import { markdownCodeFromCopyEvent, renderForgeMarkdown } from "$lib/forge-markdown";

  let {
    value,
    editable = false,
    onChange,
  }: {
    value: string;
    editable?: boolean;
    onChange?: (value: string) => void;
  } = $props();

  let mode = $state<"write" | "preview">("preview");
  let source = $state<HTMLTextAreaElement | null>(null);
  const html = $derived(renderForgeMarkdown(value));

  function copyRenderedCode(event: MouseEvent): boolean {
    const text = markdownCodeFromCopyEvent(event);
    if (text === null) return false;
    event.preventDefault();
    event.stopPropagation();
    void navigator.clipboard.writeText(text).catch(showErrorToast);
    return true;
  }

  async function beginWrite(): Promise<void> {
    mode = "write";
    await tick();
    if (editable) source?.focus();
  }
</script>

<div class="artifact-sheet">
  <div class="modes" role="tablist" aria-label="Artifact view">
    <button type="button" role="tab" aria-selected={mode === "write"} onclick={() => { mode = "write"; }}>Write</button>
    <button type="button" role="tab" aria-selected={mode === "preview"} onclick={() => { mode = "preview"; }}>Preview</button>
  </div>
  {#if mode === "preview"}
    <div class="preview markdown-body" role="button" tabindex="0" aria-label="Edit artifact markdown" onclick={(event) => { if (!copyRenderedCode(event)) void beginWrite(); }} onkeydown={(event) => { if (event.target instanceof Element && event.target.closest(".markdown-copy")) return; if (event.key === "Enter" || event.key === " ") { event.preventDefault(); void beginWrite(); } }}>{@html html}</div>
  {:else}
    <textarea bind:this={source} aria-label="Artifact markdown" {value} disabled={!editable} oninput={(event) => onChange?.(event.currentTarget.value)}></textarea>
  {/if}
</div>

<style>
  .artifact-sheet { display: flex; flex-direction: column; gap: 8px; height: 100%; min-height: 0; }
  .modes { display: flex; gap: 4px; }
  .modes button { height: 26px; padding: 0 8px; border: 0; border-radius: 6px; color: var(--muted); background: transparent; font: inherit; cursor: pointer; }
  .modes button[aria-selected="true"] { color: var(--text); background: var(--accent-soft); }
  textarea:disabled { cursor: default; }
  textarea, .preview { flex: 1 1 auto; width: 100%; height: 100%; min-height: 0; margin: 0; overflow: auto; box-sizing: border-box; border: 1px solid var(--border-strong); border-radius: 8px; color: var(--text); background: var(--input); }
  textarea { padding: 14px 16px; resize: none; white-space: pre-wrap; font: inherit; }
  .preview { padding: 14px 16px; cursor: text; text-align: left; }
  .preview :global(h1), .preview :global(h2), .preview :global(h3) { margin: 0.6em 0 0.3em; line-height: 1.25; }
  .preview :global(h1) { font-size: 1.4em; }
  .preview :global(h2) { font-size: 1.2em; }
  .preview :global(h3) { font-size: 1.05em; }
  .preview :global(p) { margin: 0.4em 0; }
  .preview :global(ul) { margin: 0.4em 0; padding-left: 1.2em; }
  .preview :global(pre) { overflow: auto; margin: 0.6em 0; padding: 8px 10px; border: 1px solid var(--border); border-radius: 8px; background: var(--surface); }
  .preview :global(code) { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: 0.92em; }
  .preview :global(.markdown-inline-code) { cursor: pointer; }
  .preview :global(.markdown-code) { display: grid; gap: 6px; }
  .preview :global(.markdown-code-toolbar) { display: flex; align-items: center; justify-content: flex-end; gap: 8px; min-height: 16px; }
  .preview :global(.markdown-code-lang) { margin-right: auto; color: var(--muted); font-size: var(--font-size-compact); }
  .preview :global(.markdown-copy) { display: inline-grid; place-items: center; width: 16px; height: 16px; min-height: 16px; margin: 0; padding: 0; border: 0; border-radius: 3px; color: var(--muted); background: transparent; box-shadow: none; cursor: pointer; }
  .preview :global(.markdown-copy:hover) { color: var(--text); }
  .preview :global(.markdown-copy svg) { width: 12px; height: 12px; fill: none; stroke: currentColor; stroke-width: 1.6; stroke-linecap: round; stroke-linejoin: round; }
  .preview :global(table) { border-collapse: collapse; }
  .preview :global(th), .preview :global(td) { padding: 4px 8px; border: 1px solid var(--border); }
</style>
