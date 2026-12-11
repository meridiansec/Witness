<script lang="ts">
  import type { SliceClause, SliceHeaderSide, SliceHostMode, SlicePredicate, SliceRecord } from "$lib/types";

  type DraftClause = {
    key: number;
    negated: boolean;
    kind: SlicePredicate["kind"];
    host: string;
    hostMode: SliceHostMode;
    methods: string;
    status: string;
    location: "request" | "response";
    headerSide: SliceHeaderSide;
    text: string;
    headerName: string;
    headerValue: string;
  };

  let {
    open = false,
    slices,
    activeName = null,
    onClose,
    onSelect,
    onCreate,
    onPause,
    onRename,
    onDelete,
  }: {
    open?: boolean;
    slices: SliceRecord[];
    activeName?: string | null;
    onClose: () => void;
    onSelect: (name: string | null) => void;
    onCreate: (name: string, clauses: SliceClause[]) => Promise<void>;
    onPause: (slice: SliceRecord, paused: boolean) => Promise<void>;
    onRename: (slice: SliceRecord, name: string) => Promise<void>;
    onDelete: (slice: SliceRecord) => Promise<void>;
  } = $props();

  let draftOpen = $state(false);
  let draftName = $state("");
  let draftError = $state("");
  let saving = $state(false);
  let renamingId = $state<string | null>(null);
  let renameValue = $state("");
  let barError = $state("");
  let nextClauseKey = 1;

  $effect(() => {
    if (!open) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      const target = event.target;
      if (target instanceof HTMLElement && target.closest("input, select, textarea")) return;
      onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });
  let draftClauses = $state<DraftClause[]>([]);

  function blankClause(): DraftClause {
    return {
      key: nextClauseKey++,
      negated: false,
      kind: "host",
      host: "",
      hostMode: "domain",
      methods: "GET",
      status: "2xx",
      location: "request",
      headerSide: "request",
      text: "",
      headerName: "",
      headerValue: "",
    };
  }

  function clauseToDraft(clause: SliceClause): DraftClause {
    const draft = blankClause();
    draft.negated = clause.negated;
    draft.kind = clause.predicate.kind;
    switch (clause.predicate.kind) {
      case "host":
        draft.host = clause.predicate.value;
        draft.hostMode = clause.predicate.mode;
        break;
      case "method":
        draft.methods = clause.predicate.methods.join(", ");
        break;
      case "status":
        draft.status = [
          ...clause.predicate.codes.map(String),
          ...clause.predicate.classes.map((klass) => `${klass}xx`),
        ].join(", ");
        break;
      case "substring":
        draft.location = clause.predicate.location;
        draft.text = clause.predicate.value;
        break;
      case "header":
        draft.headerSide = clause.predicate.location;
        draft.headerName = clause.predicate.name;
        draft.headerValue = clause.predicate.value ?? "";
        break;
    }
    return draft;
  }

  function parseStatus(text: string): { codes: number[]; classes: number[] } {
    const codes: number[] = [];
    const classes: number[] = [];
    const parts = text.split(/[\s,]+/).map((part) => part.trim()).filter(Boolean);
    if (!parts.length) throw new Error("Add a status code or a class such as 2xx");
    for (const part of parts) {
      const klass = /^([1-5])xx$/i.exec(part);
      if (klass) {
        const value = Number(klass[1]);
        if (!classes.includes(value)) classes.push(value);
        continue;
      }
      if (/^[1-5]\d\d$/.test(part)) {
        const code = Number(part);
        if (!codes.includes(code)) codes.push(code);
        continue;
      }
      throw new Error(`"${part}" is not a status code or a class such as 2xx`);
    }
    return { codes, classes };
  }

  function draftToClause(draft: DraftClause, index: number): SliceClause {
    const label = `Clause ${index + 1}`;
    let predicate: SlicePredicate;
    switch (draft.kind) {
      case "host":
        if (!draft.host.trim()) throw new Error(`${label} needs a hostname`);
        predicate = { kind: "host", value: draft.host.trim(), mode: draft.hostMode };
        break;
      case "method": {
        const methods = draft.methods.split(/[\s,]+/).map((method) => method.trim()).filter(Boolean);
        if (!methods.length) throw new Error(`${label} needs a method`);
        predicate = { kind: "method", methods };
        break;
      }
      case "status":
        predicate = { kind: "status", ...parseStatus(draft.status) };
        break;
      case "substring":
        if (!draft.text) throw new Error(`${label} needs a substring`);
        predicate = { kind: "substring", location: draft.location, value: draft.text };
        break;
      case "header":
        if (!draft.headerName.trim()) throw new Error(`${label} needs a header name`);
        predicate = {
          kind: "header",
          location: draft.headerSide,
          name: draft.headerName.trim(),
          ...(draft.headerValue ? { value: draft.headerValue } : {}),
        };
        break;
    }
    return { negated: draft.negated, predicate };
  }

  function setKind(clause: DraftClause, kind: SlicePredicate["kind"]) {
    clause.kind = kind;
  }

  function openCreate() {
    barError = "";
    draftName = "";
    draftClauses = [blankClause()];
    draftError = "";
    draftOpen = true;
    renamingId = null;
  }

  function openCopy(slice: SliceRecord) {
    barError = "";
    draftName = `${slice.name} copy`.slice(0, 64);
    draftClauses = slice.clauses.map(clauseToDraft);
    draftError = "";
    draftOpen = true;
    renamingId = null;
  }

  function closeDraft() {
    draftOpen = false;
    draftError = "";
  }

  function moveClause(index: number, direction: -1 | 1) {
    const next = index + direction;
    if (next < 0 || next >= draftClauses.length) return;
    const clauses = [...draftClauses];
    const [clause] = clauses.splice(index, 1);
    clauses.splice(next, 0, clause);
    draftClauses = clauses;
  }

  async function saveDraft() {
    draftError = "";
    if (!draftName.trim()) {
      draftError = "Name the slice before starting it";
      return;
    }
    let clauses: SliceClause[];
    try {
      clauses = draftClauses.map(draftToClause);
    } catch (reason) {
      draftError = reason instanceof Error ? reason.message : String(reason);
      return;
    }
    saving = true;
    try {
      await onCreate(draftName.trim(), clauses);
      draftOpen = false;
    } catch (reason) {
      draftError = reason instanceof Error ? reason.message : String(reason);
    } finally {
      saving = false;
    }
  }

  async function togglePause(slice: SliceRecord) {
    barError = "";
    try {
      await onPause(slice, !slice.paused);
    } catch (reason) {
      barError = reason instanceof Error ? reason.message : String(reason);
    }
  }

  function startRename(slice: SliceRecord) {
    renamingId = slice.id;
    renameValue = slice.name;
    barError = "";
  }

  async function commitRename(slice: SliceRecord) {
    if (renamingId !== slice.id) return;
    renamingId = null;
    const name = renameValue.trim();
    if (!name || name === slice.name) return;
    try {
      await onRename(slice, name);
      renamingId = null;
    } catch (reason) {
      barError = reason instanceof Error ? reason.message : String(reason);
    }
  }

  async function remove(slice: SliceRecord) {
    barError = "";
    try {
      await onDelete(slice);
    } catch (reason) {
      barError = reason instanceof Error ? reason.message : String(reason);
    }
  }

  function describe(slice: SliceRecord): string {
    const rules = slice.clauses.map((clause) => {
      const sense = clause.negated ? "is not" : "is";
      switch (clause.predicate.kind) {
        case "host":
          return `${sense} ${clause.predicate.mode} ${clause.predicate.value}`;
        case "method":
          return `${sense} ${clause.predicate.methods.join("/")}`;
        case "status":
          return `${sense} status ${[...clause.predicate.codes, ...clause.predicate.classes.map((klass) => `${klass}xx`)].join(", ")}`;
        case "substring":
          return `${sense} ${clause.predicate.location} containing ${clause.predicate.value}`;
        case "header":
          return `${sense} ${clause.predicate.location} header ${clause.predicate.name}${clause.predicate.value ? `=${clause.predicate.value}` : ""}`;
      }
    });
    return rules.join(" · ");
  }
</script>

{#if open}
<div
  class="backdrop"
  data-tour-room
  role="presentation"
  onclick={(event) => { if (event.target === event.currentTarget) onClose(); }}
>
  <div class="dialog" data-tour="slices" role="dialog" aria-modal="true" aria-labelledby="slices-title" tabindex="-1">
    <header>
      <div>
        <h2 id="slices-title">Slices</h2>
        <p>Tag new requests as they are captured. History already stored is left unchanged.</p>
      </div>
      <button type="button" aria-label="Close slices" onclick={onClose}>×</button>
    </header>
    <div class="body">
      {#if barError}<p class="error" role="alert">{barError}</p>{/if}
      {#if slices.length}
        <ul class="list">
          {#each slices as slice (slice.id)}
            <li class:selected={activeName === slice.name} class:paused={slice.paused}>
              <div class="identity">
                {#if renamingId === slice.id}
                  <input
                    aria-label={`Rename ${slice.name}`}
                    bind:value={renameValue}
                    onkeydown={(event) => {
                      if (event.key === "Enter") void commitRename(slice);
                      if (event.key === "Escape") {
                        event.stopPropagation();
                        renamingId = null;
                      }
                    }}
                    onblur={() => void commitRename(slice)}
                  />
                {:else}
                  <button
                    class="name"
                    aria-pressed={activeName === slice.name}
                    data-tooltip={describe(slice)}
                    onclick={() => onSelect(activeName === slice.name ? null : slice.name)}
                  >{slice.name}</button>
                {/if}
                <span class="count">{slice.matchCount}</span>
                {#if slice.paused}<span class="state">Paused</span>{:else}<span class="state running">Running</span>{/if}
              </div>
              <div class="row-actions">
                <button type="button" onclick={() => void togglePause(slice)}>{slice.paused ? "Resume" : "Pause"}</button>
                <button type="button" onclick={() => startRename(slice)}>Rename</button>
                <button type="button" onclick={() => openCopy(slice)}>Copy</button>
                <button type="button" class="danger" onclick={() => void remove(slice)}>Delete</button>
              </div>
            </li>
          {/each}
        </ul>
      {:else}
        <p class="empty">No slices yet. Start one to tag requests while you browse.</p>
      {/if}
      {#if draftOpen}
        <form class="editor" onsubmit={(event) => { event.preventDefault(); void saveDraft(); }}>
          <p>A running slice tags requests that pass every clause, top to bottom. Clauses stay fixed after you start it.</p>
          <label>Name <input aria-label="Slice name" bind:value={draftName} maxlength="64" /></label>
          {#each draftClauses as clause, index (clause.key)}
            <div class="clause">
              <select
                aria-label={`Clause ${index + 1} sense`}
                value={clause.negated ? "not" : "is"}
                onchange={(event) => { clause.negated = event.currentTarget.value === "not"; }}
              >
                <option value="is">is</option>
                <option value="not">is not</option>
              </select>
              <select aria-label={`Clause ${index + 1} kind`} value={clause.kind} onchange={(event) => setKind(clause, event.currentTarget.value as SlicePredicate["kind"])}>
                <option value="host">host</option>
                <option value="method">method</option>
                <option value="status">status</option>
                <option value="substring">substring</option>
                <option value="header">header</option>
              </select>
              {#if clause.kind === "host"}
                <select aria-label={`Clause ${index + 1} host mode`} bind:value={clause.hostMode}>
                  <option value="exact">exact host</option>
                  <option value="domain">domain and subdomains</option>
                  <option value="subdomain">subdomains only</option>
                </select>
                <input aria-label={`Clause ${index + 1} host`} placeholder="example.com" bind:value={clause.host} />
              {:else if clause.kind === "method"}
                <input aria-label={`Clause ${index + 1} methods`} placeholder="GET, POST" bind:value={clause.methods} />
              {:else if clause.kind === "status"}
                <input aria-label={`Clause ${index + 1} status`} placeholder="200, 201, 2xx" bind:value={clause.status} />
              {:else if clause.kind === "substring"}
                <select aria-label={`Clause ${index + 1} message`} bind:value={clause.location}>
                  <option value="request">request</option>
                  <option value="response">response</option>
                </select>
                <input aria-label={`Clause ${index + 1} substring`} placeholder="Case-sensitive literal" bind:value={clause.text} />
              {:else}
                <select aria-label={`Clause ${index + 1} header side`} bind:value={clause.headerSide}>
                  <option value="request">request</option>
                  <option value="response">response</option>
                  <option value="either">either side</option>
                </select>
                <input aria-label={`Clause ${index + 1} header name`} placeholder="Authorization" bind:value={clause.headerName} />
                <input aria-label={`Clause ${index + 1} header value`} placeholder="Exact value, or empty for name only" bind:value={clause.headerValue} />
              {/if}
              <button type="button" aria-label={`Move clause ${index + 1} up`} onclick={() => moveClause(index, -1)} disabled={index === 0}>Up</button>
              <button type="button" aria-label={`Move clause ${index + 1} down`} onclick={() => moveClause(index, 1)} disabled={index === draftClauses.length - 1}>Down</button>
              <button type="button" onclick={() => { draftClauses = draftClauses.filter((_, clauseIndex) => clauseIndex !== index); if (!draftClauses.length) draftClauses = [blankClause()]; }}>Remove</button>
            </div>
          {/each}
          <div class="actions">
            <button type="button" onclick={() => { draftClauses = [...draftClauses, blankClause()]; }}>Add clause</button>
            <button type="submit" disabled={saving}>{saving ? "Starting…" : "Start slice"}</button>
            <button type="button" onclick={closeDraft}>Cancel</button>
            {#if draftError}<span class="error" role="alert">{draftError}</span>{/if}
          </div>
        </form>
      {/if}
    </div>
    <footer>
      <button type="button" class="new" onclick={openCreate}>New slice</button>
      <button type="button" onclick={onClose}>Close</button>
    </footer>
  </div>
</div>
{/if}

<style>
  /* The guided tour sets --tour-room-right or --tour-room-bottom to keep a strip of the window clear for its card. */
  .backdrop { position: fixed; z-index: 70; inset: 0; display: grid; place-items: center; padding: 24px max(24px, var(--tour-room-right, 0px)) max(24px, var(--tour-room-bottom, 0px)) 24px; background: var(--backdrop); backdrop-filter: var(--backdrop-blur); }
  .dialog { display: grid; grid-template-rows: auto minmax(0, 1fr) auto; width: min(760px, 100%); max-height: min(720px, calc(100dvh - 24px - max(24px, var(--tour-room-bottom, 0px)))); overflow: hidden; color: var(--text); border: 1px solid var(--border-strong); border-radius: var(--radius, 8px); background: var(--surface); box-shadow: var(--shadow); font-size: var(--font-size-body); }
  header { display: flex; align-items: flex-start; justify-content: space-between; gap: 12px; padding: 14px 16px; border-bottom: 1px solid var(--border); }
  header h2 { margin: 0; font-size: var(--font-size-heading); }
  header p, .empty, .editor p { margin: 4px 0 0; color: var(--muted); }
  header button { width: 28px; padding: 0; font-size: var(--font-size-heading); }
  .body { display: grid; align-content: start; gap: 12px; padding: 14px 16px; overflow: auto; }
  .list { display: grid; gap: 6px; margin: 0; padding: 0; list-style: none; }
  .list li { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; padding: 8px; border: 1px solid var(--border); border-radius: 6px; background: var(--input); }
  .list li.selected { color: var(--text); border-color: var(--accent); background: var(--accent-soft); box-shadow: inset 3px 0 var(--accent); }
  .list li.paused { opacity: 0.72; }
  .identity, .row-actions, .actions, footer { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; }
  .name { max-width: 240px; overflow: hidden; color: var(--text); text-overflow: ellipsis; font-weight: 650; }
  .count { min-width: 1.6em; color: var(--muted); text-align: center; }
  .state { color: var(--muted); font-size: var(--font-size-compact); }
  .state.running { color: var(--success); }
  input, select, button { min-width: 0; height: 28px; padding: 0 8px; border: 1px solid var(--border-strong); border-radius: 8px; color: var(--text); background-color: var(--input); font: inherit; }
  button { cursor: pointer; background-color: var(--surface-2); }
  button:hover:not(:disabled) { border-color: color-mix(in srgb, var(--accent) 45%, var(--border-strong)); }
  button:disabled { cursor: default; opacity: 0.45; }
  .new { color: var(--accent-contrast); border-color: var(--accent); background: var(--accent); }
  .new:hover:not(:disabled) { border-color: var(--accent); background: var(--accent-hover); }
  .danger { color: var(--danger); }
  .danger:hover:not(:disabled) { border-color: var(--danger); background: var(--danger-soft); }
  .editor { display: grid; gap: 8px; padding-top: 4px; border-top: 1px solid var(--border); }
  .editor label { display: flex; align-items: center; gap: 8px; color: var(--muted); }
  .editor label input { width: min(280px, 100%); }
  .clause { display: flex; flex-wrap: wrap; gap: 6px; align-items: center; }
  .clause input { width: min(220px, 100%); }
  .error { margin: 0; color: var(--danger); }
  footer { justify-content: space-between; padding: 10px 16px; border-top: 1px solid var(--border); }
</style>
