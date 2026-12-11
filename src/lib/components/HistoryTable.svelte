<script lang="ts">
  import { untrack } from "svelte";
  import type { HistoryEntry } from "$lib/types";
  import { formatTime } from "$lib/format";
  import { historyAnchorScrollTop, historyScrollAnchor, type HistoryScrollAnchor } from "$lib/history-rows";

  let {
    entries,
    selectedId = null,
    loading = false,
    onSelect,
    onSort,
    sortBy = null,
    sortDescending = false,
    onNeedMore,
    onContext,
    selectedIds = [],
    onSelectionChange,
    scrollKey = "",
  }: {
    entries: HistoryEntry[];
    selectedId?: string | null;
    loading?: boolean;
    onSelect: (entry: HistoryEntry) => void;
    onSort: (column: string) => void;
    sortBy?: string | null;
    sortDescending?: boolean;
    onNeedMore: () => void;
    onContext: (event: MouseEvent, entry: HistoryEntry) => void;
    selectedIds?: string[];
    onSelectionChange?: (ids: string[]) => void;
    scrollKey?: string;
  } = $props();

  let anchorId: string | null = null;
  const multiSelected = $derived(new Set(selectedIds));

  function handleClick(event: MouseEvent, entry: HistoryEntry) {
    if (onSelectionChange && (event.metaKey || event.ctrlKey)) {
      const current = new Set(selectedIds.length ? selectedIds : selectedId ? [selectedId] : []);
      if (current.has(entry.id)) current.delete(entry.id);
      else current.add(entry.id);
      anchorId = entry.id;
      onSelectionChange(entries.filter((candidate) => current.has(candidate.id)).map((candidate) => candidate.id));
      return;
    }
    if (onSelectionChange && event.shiftKey) {
      const anchor = anchorId ?? selectedId ?? entry.id;
      const from = entries.findIndex((candidate) => candidate.id === anchor);
      const to = entries.findIndex((candidate) => candidate.id === entry.id);
      if (from >= 0 && to >= 0) {
        const [low, high] = from < to ? [from, to] : [to, from];
        onSelectionChange(entries.slice(low, high + 1).map((candidate) => candidate.id));
        return;
      }
    }
    anchorId = entry.id;
    if (selectedIds.length) onSelectionChange?.([]);
    onSelect(entry);
  }

  const rowHeight = $derived(entries.some((entry) => entry.matchSnippet) ? 44 : 32);
  const overscan = 8;
  let scrollTop = $state(0);
  let viewportHeight = $state(320);
  let viewport: HTMLDivElement;
  const start = $derived(Math.max(0, Math.floor(scrollTop / rowHeight) - overscan));
  const count = $derived(Math.ceil(viewportHeight / rowHeight) + overscan * 2);
  const visible = $derived(entries.slice(start, start + count));

  let anchor: HistoryScrollAnchor | null = null;
  let anchoredEntries: HistoryEntry[] | null = null;
  let anchoredKey: string | null = null;
  $effect(() => {
    const rows = entries;
    const key = scrollKey;
    const height = rowHeight;
    untrack(() => {
      if (!viewport || (rows === anchoredEntries && key === anchoredKey)) return;
      const sameList = anchoredKey === key;
      anchoredEntries = rows;
      anchoredKey = key;
      if (sameList && anchor) {
        const next = historyAnchorScrollTop(rows, anchor, height);
        if (next !== null && Math.abs(viewport.scrollTop - next) >= 1) viewport.scrollTop = next;
      }
      scrollTop = viewport.scrollTop;
      viewportHeight = viewport.clientHeight;
      anchor = historyScrollAnchor(rows, scrollTop, height);
    });
  });

  let scrollQueued = false;
  function scroll() {
    anchor = historyScrollAnchor(entries, viewport.scrollTop, rowHeight);
    if (scrollQueued) return;
    scrollQueued = true;
    requestAnimationFrame(() => {
      scrollQueued = false;
      scrollTop = viewport.scrollTop;
      viewportHeight = viewport.clientHeight;
      if (scrollTop + viewportHeight > entries.length * rowHeight - rowHeight * 12) onNeedMore();
    });
  }

  function methodClass(method: unknown): string {
    return typeof method === "string" && method ? `method-${method.toLowerCase()}` : "method-unknown";
  }

  function handleRowKey(event: KeyboardEvent, entry: HistoryEntry) {
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      onSelect(entry);
    }
  }

  const columns = [
    ["#", "timestamp"], ["Method", "method"], ["Host", "host"], ["Path", "path"],
    ["Status", "status"], ["Length", "length"], ["MIME", "mimeType"],
    ["Time", "durationMs"], ["Timestamp", "timestamp"], ["Slices", ""],
  ];
</script>

<div class="history-table" role="table" aria-label="HTTP history">
  <div class="table-header" role="row">
    {#each columns as column}
      {#if column[1]}
        {@const sorted = (sortBy || "timestamp") === column[1]}
        <button
          role="columnheader"
          class:sorted
          aria-sort={sorted ? (sortDescending ? "descending" : "ascending") : "none"}
          onclick={() => onSort(column[1])}
        ><span class="label">{column[0]}</span><span class="sort-arrow" aria-hidden="true">{sorted ? (sortDescending ? "↓" : "↑") : "↕"}</span></button>
      {:else}
        <span class="tag-header" role="columnheader">{column[0]}</span>
      {/if}
    {/each}
  </div>
  <div class="viewport" bind:this={viewport} onscroll={scroll}>
    <div class="spacer" style={`height:${entries.length * rowHeight}px`}>
      <div class="visible" style={`transform:translateY(${start * rowHeight}px)`}>
        {#each visible as entry (entry.id)}
          <div
            class="table-row"
            class:selected={entry.id === selectedId}
            class:multi={multiSelected.has(entry.id)}
            class:scoped={entry.scoped}
            class:error={entry.status >= 400}
            role="row"
            tabindex="0"
            aria-selected={entry.id === selectedId || multiSelected.has(entry.id)}
            onclick={(event) => handleClick(event, entry)}
            onkeydown={(event) => handleRowKey(event, entry)}
            oncontextmenu={(event) => { event.preventDefault(); onContext(event, entry); }}
          >
            <span role="cell">{entry.sequence}</span>
            <span role="cell" class={`method ${methodClass(entry.method)}`}>{entry.method}</span>
            <span role="cell" data-tooltip={entry.host}>{entry.host}</span>
            <span role="cell" class="path-cell" data-tooltip={entry.matchSnippet ?? entry.path}><strong>{entry.path}</strong>{#if entry.matchSnippet}<small>{entry.matchSnippet}</small>{/if}</span>
            <span role="cell" class="status">{entry.status}</span>
            <span role="cell">{entry.length.toLocaleString()}</span>
            <span role="cell" data-tooltip={entry.mimeType}>{entry.mimeType}</span>
            <span role="cell">{entry.durationMs} ms</span>
            <span role="cell">{formatTime(entry.timestamp)}</span>
            <span role="cell" class="tags" data-tooltip={(entry.tags ?? []).join(", ") || "No slice tags"}>{(entry.tags ?? []).join(", ")}</span>
          </div>
        {/each}
      </div>
    </div>
    {#if !entries.length && !loading}<div class="empty">No captured traffic matches these filters.</div>{/if}
    {#if loading}<div class="loading">Loading history…</div>{/if}
  </div>
</div>

<style>
  .history-table { display: grid; grid-template-rows: 32px minmax(0, 1fr); height: 100%; min-height: 180px; color: var(--text); font-size: var(--font-size-body); }
  .table-header, .table-row { display: grid; grid-template-columns:
      max(45px, calc(2.4em + 16px)) max(72px, calc(5.4em + 16px)) minmax(120px, 1fr) minmax(160px, 1.4fr)
      max(65px, calc(5em + 16px)) max(75px, calc(5.2em + 16px)) max(110px, calc(4.4em + 16px))
      max(72px, calc(4.4em + 16px)) max(96px, calc(7.2em + 16px)) minmax(90px, .7fr); align-items: center; }
  .table-header { border-bottom: 1px solid var(--border); background: var(--surface-2); }
  .table-header button, .tag-header { display: flex; align-items: center; gap: .35em; min-width: 0; height: 100%; padding: 0 8px; border: 0; border-right: 1px solid var(--border); color: var(--muted); background: transparent; text-align: left; font: inherit; white-space: nowrap; cursor: pointer; }
  .tag-header { cursor: default; }
  .table-header .label { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .table-header .sort-arrow { flex: none; color: color-mix(in srgb, var(--muted) 60%, transparent); }
  .table-header button.sorted, .table-header button.sorted .sort-arrow { color: var(--text); font-weight: 600; }
  .viewport { position: relative; overflow: auto; background: var(--bg); }
  .spacer { position: relative; min-width: 1100px; }
  .tags:empty::before { content: "—"; color: var(--muted); }
  .visible { position: absolute; inset: 0 0 auto; }
  .table-row { width: 100%; height: 32px; padding: 0; border: 0; border-bottom: 1px solid color-mix(in srgb, var(--border) 50%, transparent); color: inherit; background: transparent; text-align: left; font: inherit; cursor: default; }
  .table-row:hover { background: var(--surface-3); }
  .table-row:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
  .table-row.selected { background: var(--accent-soft); box-shadow: inset 2px 0 var(--accent); }
  .table-row.multi { background: color-mix(in srgb, var(--info) 16%, var(--bg)); box-shadow: inset 2px 0 var(--info); }
  .table-row.error .status { color: var(--danger); }
  .table-row > span { padding: 0 8px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .path-cell { display: grid; line-height: 1.2; }
  .path-cell strong, .path-cell small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .path-cell strong { font-weight: 400; }
  .path-cell small { color: var(--muted); font-size: var(--font-size-compact); }
  .method { font-weight: 700; }
  .method-get { color: var(--success); } .method-post { color: var(--info); } .method-delete { color: var(--danger); }
  .empty, .loading { position: sticky; left: 0; display: grid; place-items: center; height: 100%; color: var(--muted); }
</style>
