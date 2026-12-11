<script lang="ts">
  import { untrack } from "svelte";
  import { showErrorToast } from "$lib/errorToast";
  import ContextMenu, { type ContextMenuItem } from "./ContextMenu.svelte";
  import {
    HEX_BYTES_PER_ROW,
    formatHexRange,
    hexOffset,
    hexRowCount,
    hexRows,
    hexScrollTopToReveal,
    hexSelectionRange,
    hexWindow,
    moveHexCursor,
    type HexViewport,
  } from "$lib/hex-view";

  let { bytes }: { bytes: Uint8Array } = $props();
  let anchor = $state<number | null>(null);
  let focus = $state<number | null>(null);
  let dragging = false;

  let viewport = $state<HTMLDivElement>();
  let scrollTop = $state(0);
  let viewportHeight = $state(0);
  let measuredRowHeight = $state(0);
  const rowHeight = $derived(Math.max(1, Math.ceil(measuredRowHeight) || 20));
  const rowCount = $derived(hexRowCount(bytes.length));
  const geometry = $derived<HexViewport>({ scrollTop, viewportHeight: viewportHeight || 320, rowHeight, rowCount });
  const windowed = $derived(hexWindow(geometry));
  const rows = $derived(hexRows(bytes, windowed.start, windowed.end));
  const range = $derived(hexSelectionRange(anchor, focus, bytes.length));
  const selectedCount = $derived(range ? range.end - range.start + 1 : 0);

  $effect(() => {
    void bytes;
    untrack(() => {
      anchor = null;
      focus = null;
      if (viewport) viewport.scrollTop = 0;
      scrollTop = 0;
    });
  });

  let scrollQueued = false;
  function scroll() {
    if (scrollQueued) return;
    scrollQueued = true;
    requestAnimationFrame(() => {
      scrollQueued = false;
      if (viewport) scrollTop = viewport.scrollTop;
    });
  }

  function select(index: number, extend: boolean) {
    if (!extend || anchor === null) anchor = index;
    focus = index;
  }

  function reveal(index: number) {
    if (!viewport) return;
    const current = { ...geometry, scrollTop: viewport.scrollTop };
    const next = hexScrollTopToReveal(Math.floor(index / HEX_BYTES_PER_ROW), current);
    if (next === null) return;
    viewport.scrollTop = next;
    scrollTop = viewport.scrollTop;
  }

  function byteIndex(target: EventTarget | null): number | null {
    const cell = target instanceof Element ? target.closest<HTMLElement>("[data-index]") : null;
    if (!cell) return null;
    const index = Number(cell.dataset.index);
    return Number.isInteger(index) && index < bytes.length ? index : null;
  }

  function mousedown(event: MouseEvent) {
    if (event.button !== 0) return;
    const index = byteIndex(event.target);
    if (index === null) return;
    event.preventDefault();
    viewport?.focus({ preventScroll: true });
    select(index, event.shiftKey);
    dragging = true;
  }

  function mousemove(event: MouseEvent) {
    if (!dragging) return;
    const index = byteIndex(event.target);
    if (index !== null) select(index, true);
  }

  function keydown(event: KeyboardEvent) {
    const command = event.metaKey || event.ctrlKey;
    if (command && event.key.toLowerCase() === "a") {
      event.preventDefault();
      if (!bytes.length) return;
      anchor = 0;
      focus = bytes.length - 1;
      return;
    }
    if (command && event.key.toLowerCase() === "c") {
      if (!range) return;
      event.preventDefault();
      void copyHex();
      return;
    }
    if (event.key === "Escape" && range) {
      event.preventDefault();
      anchor = null;
      focus = null;
      return;
    }
    const cursor = focus ?? Math.floor(windowed.topRow) * HEX_BYTES_PER_ROW;
    const pageRows = (viewport?.clientHeight || 320) / rowHeight;
    const next = moveHexCursor(cursor, event.key, bytes.length, pageRows, command);
    if (next === null) return;
    event.preventDefault();
    select(next, event.shiftKey);
    reveal(next);
  }

  async function copyHex() {
    if (!range) return;
    try {
      await navigator.clipboard.writeText(formatHexRange(bytes, range));
    } catch (reason) {
      showErrorToast(reason);
    }
  }

  async function copyRaw() {
    if (!range) return;
    try {
      await navigator.clipboard.writeText(new TextDecoder().decode(bytes.subarray(range.start, range.end + 1)));
    } catch (reason) {
      showErrorToast(reason);
    }
  }

  let contextMenu = $state<{ x: number; y: number } | null>(null);
  const contextMenuItems = $derived.by((): ContextMenuItem[] => [
    { id: "copy-hex", label: "Copy hex", disabled: !selectedCount },
    { id: "copy-raw", label: "Copy raw", disabled: !selectedCount },
    { id: "separator-select", separator: true },
    { id: "select-all", label: "Select All", disabled: !bytes.length },
  ]);

  function openContextMenu(event: MouseEvent): void {
    event.preventDefault();
    event.stopPropagation();
    contextMenu = { x: event.clientX, y: event.clientY };
  }

  function handleContextAction(id: string): void {
    contextMenu = null;
    if (id === "copy-hex") void copyHex();
    if (id === "copy-raw") void copyRaw();
    if (id === "select-all" && bytes.length) {
      anchor = 0;
      focus = bytes.length - 1;
    }
  }
</script>

<svelte:window onmouseup={() => (dragging = false)} />

<div class="hex-viewer">
  <div class="hex-toolbar">
    <span>{selectedCount.toLocaleString()} bytes selected</span>
    <button class="text-button" disabled={!selectedCount} onclick={() => void copyHex()}>Copy hex</button>
    <button class="text-button" disabled={!selectedCount} onclick={() => void copyRaw()}>Copy raw</button>
  </div>
  <div
    class="hex-view"
    role="grid"
    tabindex="0"
    aria-label="Hexadecimal byte viewer"
    aria-rowcount={rowCount}
    aria-multiselectable="true"
    bind:this={viewport}
    bind:clientHeight={viewportHeight}
    onscroll={scroll}
    onkeydown={keydown}
    onmousedown={mousedown}
    onmousemove={mousemove}
    oncontextmenu={openContextMenu}
  >
    <div class="hex-spacer" style:height={`${windowed.spacerHeight}px`}>
      <div class="hex-window" style:transform={`translateY(${windowed.offsetY}px)`}>
        {#each rows as row (row.index)}
          <div class="hex-row" role="row" aria-rowindex={row.index + 1} style:height={`${rowHeight}px`}>
            <span class="offset" role="rowheader">{hexOffset(row.offset)}</span>
            <span class="values">
              {#each row.hex as value, column}
                {@const index = row.offset + column}
                <span
                  class="byte"
                  role="gridcell"
                  class:selected={range !== null && index >= range.start && index <= range.end}
                  class:cursor={index === focus}
                  aria-selected={range !== null && index >= range.start && index <= range.end}
                  data-index={index}
                  data-tooltip={`Byte ${index}`}
                >{value}</span>
              {/each}
            </span>
            <span class="ascii" role="gridcell">{row.ascii}</span>
          </div>
        {/each}
      </div>
    </div>
  </div>
  <div class="hex-row hex-probe" aria-hidden="true" bind:offsetHeight={measuredRowHeight}><span class="offset">00000000</span></div>
</div>

{#if contextMenu}
  <ContextMenu
    x={contextMenu.x}
    y={contextMenu.y}
    items={contextMenuItems}
    onAction={handleContextAction}
    onClose={() => (contextMenu = null)}
    ariaLabel="Hex selection menu"
  />
{/if}

<style>
  .hex-viewer { position: relative; display: grid; grid-template-rows: auto minmax(0, 1fr); height: 100%; min-height: 0; }
  .hex-toolbar { display: flex; align-items: center; gap: 7px; min-height: 34px; padding: 4px 9px; color: var(--muted); border-bottom: 1px solid var(--border); background: var(--editor); font-size: var(--font-size-body); }
  .hex-toolbar span { flex: 1; }
  button { padding: 3px 7px; border: 1px solid var(--border-strong); border-radius: 4px; color: var(--text); background: var(--surface-2); cursor: pointer; }
  button:disabled { opacity: .4; }
  .hex-view, .hex-probe { font: var(--font-size-editor, 12px)/1.65 ui-monospace, SFMono-Regular, Menlo, monospace; }
  .hex-view { min-height: 160px; overflow: auto; color: var(--text); background: var(--editor); outline: none; }
  .hex-view:focus-visible { box-shadow: inset 0 0 0 1px var(--warning); }
  .hex-spacer { position: relative; min-width: 630px; }
  .hex-window { position: absolute; inset: 0 0 auto; will-change: transform; }
  .hex-row { display: grid; grid-template-columns: 82px minmax(390px, 1fr) 140px; padding: 0 9px; overflow: hidden; white-space: nowrap; }
  .hex-probe { position: absolute; top: 0; left: 0; visibility: hidden; pointer-events: none; }
  .offset { color: var(--muted); }
  .values { cursor: default; user-select: none; }
  .byte { padding: 0 2px; }
  .byte:nth-child(8) { margin-right: 9px; }
  .byte.selected { color: var(--accent-contrast); background: var(--warning); }
  .hex-view:focus .byte.cursor { outline: 1px solid var(--warning); outline-offset: -1px; }
  .ascii { color: var(--muted); white-space: pre; }
</style>
