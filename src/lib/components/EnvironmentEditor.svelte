<script lang="ts">
  import {
    createEnvironmentSet,
    createEnvironmentVariable,
    ENVIRONMENT_VARIABLE_KINDS,
    parsePostmanEnvironment,
  } from "$lib/environment-sets";
  import type { EnvironmentState, EnvironmentVariable, EnvironmentVariableKind } from "$lib/types";

  let {
    environment,
    note,
    onChange,
  }: {
    environment: EnvironmentState;
    note: string;
    onChange: (next: EnvironmentState) => void;
  } = $props();

  let message = $state("");
  let fileInput = $state<HTMLInputElement | null>(null);
  const groupName = `environment-active-${Math.random().toString(36).slice(2, 8)}`;

  const kindLabels: Record<EnvironmentVariableKind, string> = {
    host: "Host",
    header: "Header",
    cookie: "Cookie",
    jsonField: "JSON field",
    queryParam: "Query parameter",
    formField: "Form field",
    placeholder: "Placeholder",
  };

  function withGroup(
    setId: string | null,
    update: (variables: EnvironmentVariable[]) => EnvironmentVariable[],
  ): EnvironmentState {
    if (setId === null) return { ...environment, unassigned: update(environment.unassigned) };
    return {
      ...environment,
      sets: environment.sets.map((set) => set.id === setId ? { ...set, variables: update(set.variables) } : set),
    };
  }

  function patchVariable(setId: string | null, variableId: string, patch: Partial<Omit<EnvironmentVariable, "id">>) {
    onChange(withGroup(setId, (variables) =>
      variables.map((variable) => variable.id === variableId ? { ...variable, ...patch } : variable)));
  }

  function changeKind(setId: string | null, variable: EnvironmentVariable, kind: EnvironmentVariableKind) {
    const key = kind === "host" ? "Host" : variable.kind === "host" ? "" : variable.key;
    patchVariable(setId, variable.id, { kind, key });
  }

  function addVariable(setId: string | null) {
    onChange(withGroup(setId, (variables) => [...variables, createEnvironmentVariable("placeholder")]));
  }

  function removeVariable(setId: string | null, variableId: string) {
    onChange(withGroup(setId, (variables) => variables.filter((variable) => variable.id !== variableId)));
  }

  function moveVariable(variableId: string, target: string) {
    const targetId = target === "" ? null : target;
    const moved = [environment.unassigned, ...environment.sets.map((set) => set.variables)]
      .flat()
      .find((variable) => variable.id === variableId);
    if (!moved) return;
    if (targetId !== null && !environment.sets.some((set) => set.id === targetId)) return;
    const stripped: EnvironmentState = {
      ...environment,
      unassigned: environment.unassigned.filter((variable) => variable.id !== variableId),
      sets: environment.sets.map((set) => ({ ...set, variables: set.variables.filter((variable) => variable.id !== variableId) })),
    };
    onChange(targetId === null
      ? { ...stripped, unassigned: [...stripped.unassigned, moved] }
      : { ...stripped, sets: stripped.sets.map((set) => set.id === targetId ? { ...set, variables: [...set.variables, moved] } : set) });
  }

  function patchSetName(id: string, name: string) {
    onChange({ ...environment, sets: environment.sets.map((set) => set.id === id ? { ...set, name } : set) });
  }

  function activateSet(id: string) {
    onChange({ ...environment, activeSetId: id });
  }

  function addSet() {
    const set = createEnvironmentSet(`Set ${environment.sets.length + 1}`);
    onChange({ ...environment, sets: [...environment.sets, set] });
    message = "";
  }

  function removeSet(id: string) {
    const kept = (environment.sets.find((set) => set.id === id)?.variables ?? []).map((variable) => ({ ...variable, enabled: false }));
    onChange({
      ...environment,
      sets: environment.sets.filter((set) => set.id !== id),
      activeSetId: environment.activeSetId === id ? null : environment.activeSetId,
      unassigned: [...environment.unassigned, ...kept],
    });
  }

  async function importPostman(event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = "";
    if (!file) return;
    try {
      const parsed = parsePostmanEnvironment(await file.text(), file.name.replace(/\.json$/i, ""));
      const set = { ...createEnvironmentSet(parsed.name), variables: parsed.variables };
      onChange({ ...environment, sets: [...environment.sets, set], activeSetId: set.id });
      message = [
        `Imported “${set.name}” with ${parsed.variables.length} ${parsed.variables.length === 1 ? "placeholder" : "placeholders"} and made it active.`,
        ...parsed.warnings,
      ].join(" ");
    } catch (reason) {
      message = reason instanceof Error ? reason.message : String(reason);
    }
  }
</script>

{#snippet variableRow(setId: string | null, variable: EnvironmentVariable)}
  <div class="env-row">
    <label class="env-field">
      <span>Type</span>
      <select value={variable.kind} onchange={(event) => changeKind(setId, variable, event.currentTarget.value as EnvironmentVariableKind)}>
        {#each ENVIRONMENT_VARIABLE_KINDS as kind (kind)}
          <option value={kind}>{kindLabels[kind]}</option>
        {/each}
      </select>
    </label>
    <label class="env-field">
      <span>Key</span>
      <input
        aria-label="Variable key"
        placeholder={variable.kind === "placeholder" ? "baseUrl" : ""}
        value={variable.kind === "host" ? "Host" : variable.key}
        disabled={variable.kind === "host"}
        oninput={(event) => patchVariable(setId, variable.id, { key: event.currentTarget.value })}
      />
    </label>
    <label class="env-field env-field-value">
      <span>Value</span>
      <input
        aria-label="Variable value"
        value={variable.value}
        oninput={(event) => patchVariable(setId, variable.id, { value: event.currentTarget.value })}
      />
    </label>
    <label class="env-field">
      <span>Group</span>
      <select aria-label="Move variable to" value={setId ?? ""} onchange={(event) => moveVariable(variable.id, event.currentTarget.value)}>
        <option value="">Unassigned</option>
        {#each environment.sets as target (target.id)}
          <option value={target.id}>{target.name}</option>
        {/each}
      </select>
    </label>
    <label class="env-check">
      <input type="checkbox" checked={variable.enabled} onchange={(event) => patchVariable(setId, variable.id, { enabled: event.currentTarget.checked })} />
      Enabled
    </label>
    <button class="env-remove" type="button" aria-label="Remove variable" onclick={() => removeVariable(setId, variable.id)}>×</button>
  </div>
{/snippet}

<div class="env-editor">
  <p class="env-note">{note}</p>

  <section class="env-group">
    <header class="env-group-header">
      <strong>Unassigned</strong>
    </header>
    {#each environment.unassigned as variable (variable.id)}
      {@render variableRow(null, variable)}
    {:else}
      <p class="env-muted">No unassigned variables.</p>
    {/each}
    <div class="env-actions">
      <button class="env-button" type="button" onclick={() => addVariable(null)}>Add variable</button>
    </div>
  </section>

  {#each environment.sets as set (set.id)}
    <section class="env-group">
      <header class="env-group-header">
        <input
          type="radio"
          name={groupName}
          aria-label={`Make ${set.name} the active set`}
          title="Make this the active set"
          checked={environment.activeSetId === set.id}
          onchange={() => activateSet(set.id)}
        />
        <input
          class="env-set-name"
          aria-label="Environment set name"
          value={set.name}
          oninput={(event) => patchSetName(set.id, event.currentTarget.value)}
        />
        <button class="env-remove" type="button" aria-label={`Delete set ${set.name}`} onclick={() => removeSet(set.id)}>×</button>
      </header>
      {#each set.variables as variable (variable.id)}
        {@render variableRow(set.id, variable)}
      {:else}
        <p class="env-muted">No variables in this set.</p>
      {/each}
      <div class="env-actions">
        <button class="env-button" type="button" onclick={() => addVariable(set.id)}>Add variable</button>
      </div>
    </section>
  {:else}
    <p class="env-muted">No sets yet. Create one, or import a Postman environment.</p>
  {/each}

  <div class="env-actions">
    <button class="env-button" type="button" onclick={addSet}>New set</button>
    <button class="env-button" type="button" onclick={() => fileInput?.click()}>Import Postman environment…</button>
    <input bind:this={fileInput} class="env-file" type="file" accept=".json,application/json" onchange={(event) => void importPostman(event)} />
  </div>
  {#if message}<p class="env-muted">{message}</p>{/if}
</div>

<style>
  .env-editor { display: grid; gap: 12px; min-width: 0; color: var(--text); font-size: 13px; }
  .env-note { margin: 0; color: var(--muted); line-height: 1.45; overflow-wrap: anywhere; }
  .env-muted { margin: 0; color: var(--muted); line-height: 1.45; overflow-wrap: anywhere; }
  .env-group {
    display: grid;
    gap: 9px;
    min-width: 0;
    padding: 11px;
    border: 1px solid var(--border);
    border-radius: 5px;
    background: var(--surface-2);
  }
  .env-group-header { display: flex; align-items: center; gap: 10px; min-width: 0; }
  .env-group-header input[type="radio"] { flex: 0 0 auto; width: 16px; height: 16px; margin: 0; }
  .env-set-name { flex: 1 1 180px; min-width: 0; }
  .env-row { display: flex; flex-wrap: wrap; align-items: flex-end; gap: 8px 10px; min-width: 0; }
  .env-field { display: grid; gap: 4px; flex: 1 1 120px; min-width: 0; color: var(--muted); font-size: 12px; }
  .env-field-value { flex: 2 1 200px; }
  .env-field input,
  .env-field select,
  .env-set-name {
    width: 100%;
    min-width: 0;
    height: 30px;
    box-sizing: border-box;
    padding: 0 8px;
    border: 1px solid var(--border-strong);
    border-radius: 4px;
    color: var(--text);
    background: var(--input);
    font: inherit;
  }
  .env-check { display: flex; align-items: center; gap: 5px; height: 30px; white-space: nowrap; color: var(--muted); }
  .env-check input { width: auto; margin: 0; }
  .env-actions { display: flex; flex-wrap: wrap; align-items: center; gap: 10px; }
  .env-button {
    height: 28px;
    padding: 0 10px;
    border: 1px solid var(--border-strong);
    border-radius: 4px;
    color: var(--text);
    background: var(--surface);
    font: inherit;
    cursor: pointer;
  }
  .env-remove {
    flex: 0 0 28px;
    width: 28px;
    height: 30px;
    padding: 0;
    border: 1px solid var(--border-strong);
    border-radius: 4px;
    color: var(--muted);
    background: var(--surface);
    font-size: 18px;
    line-height: 1;
    cursor: pointer;
  }
  .env-remove:hover { color: var(--danger); border-color: var(--danger); }
  .env-file { display: none; }
</style>
