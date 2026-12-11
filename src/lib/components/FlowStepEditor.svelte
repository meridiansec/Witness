<script lang="ts">
  import { untrack } from "svelte";
  import MessageViewer from "$lib/components/MessageViewer.svelte";
  import RecycleBinIcon from "$lib/components/RecycleBinIcon.svelte";
  import type {
    EnvironmentVariableKind,
    FlowAssertion,
    FlowFilter,
    FlowGenerator,
    FlowPlug,
    FlowSource,
    FlowStep,
    FlowSummary,
  } from "$lib/types";
  import { variableBase } from "$lib/flows/autolink";
  import { describeSource, extractValue, suggestSource } from "$lib/flows/extract";
  import { GENERATOR_LABELS } from "$lib/flows/generators";
  import { parseResponse } from "$lib/flows/http-response";
  import { formatRegion } from "$lib/flows/apply";
  import {
    base64ToBytes,
    bytesToBase64,
    bytesToText,
    createAssertion,
    createBinding,
    createPlug,
    defaultSource,
    ENVIRONMENT_KINDS,
    GENERATORS,
    isValidVariableName,
    MAX_DELAY_MS,
    MAX_REPEAT,
    textToBytes,
  } from "$lib/flows/model";

  type IdentityOption = { id: string; name: string; groupName: string };

  let {
    step = $bindable(),
    index,
    available,
    flows,
    identities,
    currentFlowId,
    onChange,
    onError,
  }: {
    step: FlowStep;
    index: number;
    available: string[];
    flows: FlowSummary[];
    identities: IdentityOption[];
    currentFlowId: string;
    onChange: () => void;
    onError: (reason: unknown) => void;
  } = $props();

  const kindLabels: Record<EnvironmentVariableKind, string> = {
    host: "Host",
    header: "Header",
    cookie: "Cookie",
    jsonField: "JSON field",
    queryParam: "Query parameter",
    formField: "Form field",
    placeholder: "Placeholder",
  };
  const sourceLabels: Record<FlowSource["type"], string> = {
    json: "JSON path",
    regex: "Regex",
    header: "Header",
    setCookie: "Set-Cookie",
    html: "HTML form field",
    status: "Status code",
    generator: "Generate",
    constant: "Constant",
  };
  const assertionLabels: Record<FlowAssertion["type"], string> = {
    status: "Status is",
    bodyContains: "Body contains",
    bodyNotContains: "Body does not contain",
    headerContains: "Header contains",
    jsonEquals: "JSON field equals",
  };
  const filterLabels: Record<FlowFilter, string> = {
    none: "None",
    url: "URL-encode",
    json: "JSON string",
    base64: "Base64",
  };

  let viewerRaw = $state(new Uint8Array());
  let viewerKey = $state(0);
  let lastSelection = $state("");
  let pendingVariable = $state<{ text: string } | null>(null);
  let chosenVariable = $state("");
  let notice = $state("");

  function reseedViewer(): void {
    viewerRaw = base64ToBytes(step.requestB64);
    viewerKey += 1;
  }
  $effect.pre(() => {
    void step.id;
    untrack(reseedViewer);
  });

  const sample = $derived(
    step.sampleResponseB64 ? parseResponse(base64ToBytes(step.sampleResponseB64)) : null,
  );
  const sampleRaw = $derived(base64ToBytes(step.sampleResponseB64));
  const otherFlows = $derived(flows.filter((flow) => flow.id !== currentFlowId));

  function changed(): void {
    onChange();
  }

  function onRequestText(value: string): void {
    step.requestB64 = bytesToBase64(textToBytes(value));
    changed();
  }

  function uniqueVariable(base: string): string {
    const used = new Set([...available, ...step.plugs.map((plug) => plug.variable)]);
    let name = base;
    let counter = 2;
    while (used.has(name)) {
      name = `${base}_${counter}`;
      counter += 1;
    }
    return name;
  }

  function addPlug(): void {
    step.plugs.push(createPlug(uniqueVariable("value"), defaultSource("json")));
    changed();
  }

  function removePlug(id: string): void {
    step.plugs = step.plugs.filter((plug) => plug.id !== id);
    changed();
  }

  function setSourceType(plug: FlowPlug, type: FlowSource["type"]): void {
    plug.source = defaultSource(type);
    changed();
  }

  function setGenerator(plug: FlowPlug, generator: FlowGenerator): void {
    if (plug.source.type === "generator") plug.source.generator = generator;
    changed();
  }

  function previewPlug(plug: FlowPlug): string {
    if (plug.source.type === "generator") return "generated on each run";
    if (plug.source.type === "constant") return plug.source.value;
    if (!sample) return "no sample response";
    const result = extractValue(plug.source, sample);
    return result.ok ? result.value : `✗ ${result.reason}`;
  }

  function extractSelection(selection: string): void {
    if (!sample) {
      notice = "This step has no sample response to read from.";
      return;
    }
    const source = suggestSource(sample, selection);
    if (!source) {
      notice = "Could not build a reliable extractor for that selection. Add a plug manually.";
      return;
    }
    const name = uniqueVariable(variableBase(source));
    step.plugs.push(createPlug(name, source));
    notice = `Added plug “${name}” (${describeSource(source)}).`;
    changed();
  }

  function beginUseVariable(selection: string): void {
    if (!available.length) {
      notice = "No earlier step produces a variable yet. Add a plug to an earlier step first.";
      return;
    }
    chosenVariable = available[available.length - 1];
    pendingVariable = { text: selection };
  }

  function confirmUseVariable(): void {
    const pending = pendingVariable;
    pendingVariable = null;
    if (!pending || !chosenVariable) return;
    const text = bytesToText(base64ToBytes(step.requestB64));
    if (!pending.text || !text.includes(pending.text)) {
      notice = "The selection was not found in the raw request. Select the text in Raw view.";
      return;
    }
    const pieces = text.split(pending.text);
    const replaced = pieces.join(formatRegion(chosenVariable, pending.text));
    step.requestB64 = bytesToBase64(textToBytes(replaced));
    notice = `Marked ${pieces.length - 1} place${pieces.length === 2 ? "" : "s"} to use “${chosenVariable}”.`;
    reseedViewer();
    changed();
  }

  function addBinding(): void {
    step.bindings.push(createBinding(available[available.length - 1] ?? "", "header", ""));
    changed();
  }

  function removeBinding(id: string): void {
    step.bindings = step.bindings.filter((binding) => binding.id !== id);
    changed();
  }

  function setBindingKind(position: number, kind: EnvironmentVariableKind): void {
    step.bindings[position].target = { kind, key: kind === "host" ? "Host" : "" };
    changed();
  }

  function addAssertion(): void {
    step.assertions.push(createAssertion("status"));
    changed();
  }

  function setAssertionType(position: number, type: FlowAssertion["type"]): void {
    const id = step.assertions[position].id;
    step.assertions[position] = { ...createAssertion(type), id };
    changed();
  }

  function removeAssertion(id: string): void {
    step.assertions = step.assertions.filter((assertion) => assertion.id !== id);
    changed();
  }

  function setExports(value: string): void {
    step.exports = value
      .split(",")
      .map((name) => name.trim())
      .filter(Boolean);
    changed();
  }

  const requestActions = [{ id: "use-variable", label: "Use variable here…", requiresSelection: true }];
  const responseActions = [{ id: "extract", label: "Extract to variable", requiresSelection: true }];
</script>

<div class="editor">
  <header>
    <label class="name">
      <span>Step {index + 1}</span>
      <input bind:value={step.name} oninput={changed} placeholder="Step name" />
    </label>
    <label class="check"><input type="checkbox" bind:checked={step.enabled} onchange={changed} /> Enabled</label>
    {#if step.kind === "request"}
      <label class="check"><input type="checkbox" bind:checked={step.useIdentity} onchange={changed} /> Use ID+</label>
      <label>
        <span>Target</span>
        <select bind:value={step.tls} onchange={changed}>
          <option value={true}>HTTPS</option>
          <option value={false}>HTTP</option>
        </select>
      </label>
    {/if}
    <label class="small">
      <span>Wait before (ms)</span>
      <input type="number" min="0" max={MAX_DELAY_MS} bind:value={step.delayMs} oninput={changed} />
    </label>
    {#if step.kind === "request"}
      <label class="small">
        <span>Times</span>
        <input type="number" min="1" max={MAX_REPEAT} bind:value={step.repeat} oninput={changed} title="Send this request this many times" />
      </label>
    {/if}
  </header>
  {#if step.origin}<p class="origin">From {step.origin}</p>{/if}
  {#if notice}<p class="notice" role="status"><span>{notice}</span> <button class="text-button compact" type="button" onclick={() => (notice = "")}>Dismiss</button></p>{/if}

  {#if step.kind === "flow"}
    <section>
      <h3>Run another flow</h3>
      <label>
        <span>Flow</span>
        <select bind:value={step.flowId} onchange={changed}>
          <option value="">Choose a flow…</option>
          {#each otherFlows as flow (flow.id)}<option value={flow.id}>{flow.name}</option>{/each}
        </select>
      </label>
      <label>
        <span>Variables to take back (comma-separated)</span>
        <input value={step.exports.join(", ")} onchange={(event) => setExports(event.currentTarget.value)} placeholder="token, userId" />
      </label>
      <p class="hint">The flow runs with a copy of the current variables. Only the variables listed here (and the flow’s own exports) come back. Cookies and the ID+ identity are shared.</p>
    </section>
  {:else}
    <div class="message-pair">
    <section>
      <h3>Request</h3>
      <p class="hint">Select text and choose <em>Use variable here…</em> to replace it with a variable from an earlier step.</p>
      {#key viewerKey}
        <div class="viewer">
          <MessageViewer
            title="Request"
            kind="request"
            raw={viewerRaw}
            editable
            normalizeRequest
            onTextChange={onRequestText}
            onSelectionChange={(selection, value) => (lastSelection = value.slice(selection.from, selection.to))}
            contextActions={requestActions}
            onContextAction={(_id, payload) => beginUseVariable(payload.selectionText || lastSelection)}
          />
        </div>
      {/key}
      {#if pendingVariable}
        <div class="inline-form" role="group" aria-label="Choose a variable">
          <span>Replace “{pendingVariable.text.length > 40 ? `${pendingVariable.text.slice(0, 40)}…` : pendingVariable.text}” with</span>
          <select bind:value={chosenVariable}>
            {#each available as name (name)}<option value={name}>{name}</option>{/each}
          </select>
          <button class="text-button accent" type="button" onclick={confirmUseVariable}>Use</button>
          <button class="text-button" type="button" onclick={() => (pendingVariable = null)}>Cancel</button>
        </div>
      {/if}
    </section>

    <section>
      <h3>Sample response</h3>
      {#if sample}
        <p class="hint-spacer" aria-hidden="true"></p>
        <div class="viewer">
          <MessageViewer
            title="Sample response"
            kind="response"
            raw={sampleRaw}
            contextActions={responseActions}
            onContextAction={(_id, payload) => extractSelection(payload.selectionText)}
          />
        </div>
      {:else}
        <p class="hint">No sample response yet. Add this step from History, or run the flow and choose <em>Update samples from last run</em>.</p>
      {/if}
    </section>
    </div>

    <div class="links-block" data-tour="flow-links">
    <section>
      <div class="section-head"><h3>Plugs · variables this step produces</h3><button class="text-button compact" type="button" onclick={addPlug}>+ Plug</button></div>
      {#each step.plugs as plug, plugIndex (plug.id)}
        <div class="row plug">
          <input class="var" bind:value={plug.variable} oninput={changed} placeholder="variable" aria-label="Variable name" aria-invalid={!isValidVariableName(plug.variable)} />
          <select value={plug.source.type} onchange={(event) => setSourceType(plug, event.currentTarget.value as FlowSource["type"])} aria-label="Source">
            {#each Object.entries(sourceLabels) as [value, label] (value)}<option {value}>{label}</option>{/each}
          </select>
          {#if plug.source.type === "json"}
            <input bind:value={plug.source.path} oninput={changed} placeholder="data.token  or  items[0].id" aria-label="JSON path" />
          {:else if plug.source.type === "regex"}
            <input bind:value={plug.source.pattern} oninput={changed} placeholder={'token":"([^"]+)'} aria-label="Pattern" />
            <input class="tiny" type="number" min="0" max="20" bind:value={plug.source.group} oninput={changed} aria-label="Capture group" title="Capture group" />
            <input class="tiny" bind:value={plug.source.flags} oninput={changed} placeholder="flags" aria-label="Flags" title="Flags: i m s u" />
          {:else if plug.source.type === "header" || plug.source.type === "setCookie"}
            <input bind:value={plug.source.name} oninput={changed} placeholder={plug.source.type === "header" ? "Location" : "session"} aria-label="Name" />
          {:else if plug.source.type === "html"}
            <input bind:value={plug.source.field} oninput={changed} placeholder="csrf_token" aria-label="Field name" />
          {:else if plug.source.type === "generator"}
            <select value={plug.source.generator} onchange={(event) => setGenerator(plug, event.currentTarget.value as FlowGenerator)} aria-label="Generator">
              {#each GENERATORS as generator (generator)}<option value={generator}>{GENERATOR_LABELS[generator]}</option>{/each}
            </select>
            {#if ["string", "digits", "password"].includes(plug.source.generator)}
              <input class="tiny" type="number" min="1" max="256" bind:value={plug.source.length} oninput={changed} aria-label="Length" title="Length" />
            {/if}
          {:else if plug.source.type === "constant"}
            <input bind:value={plug.source.value} oninput={changed} placeholder="value" aria-label="Constant value" />
          {/if}
          <label class="check"><input type="checkbox" bind:checked={plug.required} onchange={changed} /> Required</label>
          {#if plug.source.type !== "generator" && plug.source.type !== "constant" && identities.length}
            <select value={plug.saveToIdentityId ?? ""} onchange={(event) => { plug.saveToIdentityId = event.currentTarget.value || null; changed(); }} aria-label="Save to ID+ identity" title="Also save the value into an ID+ identity">
              <option value="">Don’t save to ID+</option>
              {#each identities as identity (identity.id)}<option value={identity.id}>Save to {identity.name} ({identity.groupName})</option>{/each}
            </select>
          {/if}
          <button type="button" class="icon-remove" aria-label="Remove plug" data-tooltip="Remove plug" onclick={() => removePlug(plug.id)}><RecycleBinIcon /></button>
        </div>
        <p class="preview" class:bad={previewPlug(plug).startsWith("✗")}>{plugIndex + 1}. {plug.variable || "(unnamed)"} ⇒ {previewPlug(plug)}</p>
      {:else}
        <p class="hint">No plugs. Generators and constants are available before the request is sent; other sources read the response.</p>
      {/each}
    </section>

    <section>
      <div class="section-head"><h3>Bindings · variables this step uses</h3><button class="text-button compact" type="button" onclick={addBinding}>+ Binding</button></div>
      {#each step.bindings as binding, bindingIndex (binding.id)}
        <div class="row">
          <select class="source" value={binding.source} onchange={(event) => { binding.source = event.currentTarget.value === "random" ? "random" : "variable"; changed(); }} aria-label="Binding value">
            <option value="variable">Variable</option>
            <option value="random">Random</option>
          </select>
          {#if binding.source === "random"}
            <span class="hint">New value each send, from the sidebar character set and length.</span>
          {:else}
            <select class="var" value={binding.variable} onchange={(event) => { binding.variable = event.currentTarget.value; changed(); }} aria-label="Variable">
              {#if !available.length}<option value={binding.variable}>No plugs from earlier steps</option>{/if}
              {#if binding.variable && !available.includes(binding.variable)}<option value={binding.variable}>{binding.variable}</option>{/if}
              {#each available as name (name)}<option value={name}>{name}</option>{/each}
            </select>
          {/if}
          <span class="arrow">→</span>
          <select value={binding.target.kind} onchange={(event) => setBindingKind(bindingIndex, event.currentTarget.value as EnvironmentVariableKind)} aria-label="Target type">
            {#each ENVIRONMENT_KINDS as kind (kind)}<option value={kind}>{kindLabels[kind]}</option>{/each}
          </select>
          {#if binding.target.kind !== "host"}
            <input bind:value={binding.target.key} oninput={changed} placeholder={binding.target.kind === "header" ? "Authorization" : binding.target.kind === "jsonField" ? "user.token" : "name"} aria-label="Target name" />
          {/if}
          <input bind:value={binding.template} oninput={changed} placeholder={"Bearer {value}"} aria-label="Template" title={"Use {value} for the variable"} />
          <select bind:value={binding.filter} onchange={changed} aria-label="Filter" title={binding.target.kind === "jsonField" ? "“JSON string” keeps token-like values (such as 12345) from becoming numbers" : "Filter"}>
            {#each Object.entries(filterLabels) as [value, label] (value)}<option {value}>{label}</option>{/each}
          </select>
          <button type="button" class="icon-remove" aria-label="Remove binding" data-tooltip="Remove binding" onclick={() => removeBinding(binding.id)}><RecycleBinIcon /></button>
        </div>
      {:else}
        <p class="hint">No bindings. A binding writes a variable, or a new random value, into a header, cookie, query parameter, form field, or JSON field. You can also mark text in the request instead.</p>
      {/each}
    </section>
    </div>

    <section>
      <div class="section-head"><h3>Assertions</h3><button class="text-button compact" type="button" onclick={addAssertion}>+ Assertion</button></div>
      {#each step.assertions as assertion, assertionIndex (assertion.id)}
        <div class="row">
          <select value={assertion.type} onchange={(event) => setAssertionType(assertionIndex, event.currentTarget.value as FlowAssertion["type"])} aria-label="Assertion type">
            {#each Object.entries(assertionLabels) as [value, label] (value)}<option {value}>{label}</option>{/each}
          </select>
          {#if assertion.type === "status"}
            <input bind:value={assertion.expect} oninput={changed} placeholder="2xx, 200, 200-299, 302" aria-label="Expected status" />
          {:else if assertion.type === "bodyContains" || assertion.type === "bodyNotContains"}
            <input bind:value={assertion.text} oninput={changed} placeholder="text" aria-label="Text" />
          {:else if assertion.type === "headerContains"}
            <input bind:value={assertion.name} oninput={changed} placeholder="Header name" aria-label="Header name" />
            <input bind:value={assertion.text} oninput={changed} placeholder="contains" aria-label="Text" />
          {:else if assertion.type === "jsonEquals"}
            <input bind:value={assertion.path} oninput={changed} placeholder="data.ok" aria-label="JSON path" />
            <input bind:value={assertion.value} oninput={changed} placeholder="value (empty = exists)" aria-label="Expected value" />
          {/if}
          <button type="button" class="icon-remove" aria-label="Remove assertion" data-tooltip="Remove assertion" onclick={() => removeAssertion(assertion.id)}><RecycleBinIcon /></button>
        </div>
      {:else}
        <p class="hint">No assertions. Without one, a step passes whenever the request gets any response.</p>
      {/each}
    </section>
  {/if}
</div>

<style>
  .editor { display: grid; gap: 16px; align-content: start; padding: 12px; color: var(--text); font-size: var(--font-size-body); }
  .links-block { display: grid; gap: 16px; }
  header { display: flex; flex-wrap: wrap; gap: 10px 14px; align-items: end; }
  label { display: grid; gap: 3px; color: var(--muted); font-size: var(--font-size-compact); }
  label.name { flex: 1 1 220px; }
  label.small input { width: 90px; }
  label.check { display: flex; align-items: center; gap: 6px; color: var(--text); font-size: var(--font-size-body); }
  input:not([type="checkbox"]), select { height: 29px; padding: 0 7px; border: 1px solid var(--border-strong); border-radius: 3px; color: var(--text); background: var(--input); font: inherit; min-width: 0; }
  input[type="checkbox"] { accent-color: var(--accent); }
  input[aria-invalid="true"] { border-color: var(--danger); }
  .icon-remove { color: var(--danger); background: transparent; border: 1px solid transparent; border-radius: 4px; }
  .icon-remove:hover { color: var(--danger); border-color: color-mix(in srgb, var(--danger) 45%, var(--border)); background: var(--danger-soft); }
  .icon-remove :global(svg) { fill: none; stroke: currentColor; stroke-width: var(--svgbuttonstrokewidth, 1.5); stroke-linecap: round; stroke-linejoin: round; }
  section { display: grid; gap: 8px; }
  h3 { margin: 0; color: var(--muted); font-size: var(--font-size-compact); font-weight: 750; letter-spacing: .08em; text-transform: uppercase; }
  .section-head { display: flex; justify-content: space-between; align-items: center; gap: 8px; }
  .row { display: flex; flex-wrap: wrap; gap: 6px; align-items: center; }
  .row > input:not(.tiny):not(.var) { flex: 1 1 160px; }
  .row .var { width: 140px; }
  .row .source { width: 110px; }
  .row .tiny { width: 64px; }
  .arrow { color: var(--muted); }
  .hint, .origin { margin: 0; color: var(--muted); font-size: var(--font-size-compact); }
  .notice { display: flex; align-items: center; justify-content: space-between; gap: 8px; margin: 0; padding: 6px 10px; background: var(--accent-soft); border: 1px solid var(--border); border-radius: 3px; color: var(--text); }
  .preview { margin: -2px 0 4px 4px; color: var(--muted); font-size: var(--font-size-compact); overflow-wrap: anywhere; }
  .preview.bad { color: var(--danger); }
  .message-pair { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); grid-template-rows: auto auto auto; column-gap: 14px; row-gap: 4px; min-width: 0; }
  .message-pair > section { grid-row: span 3; display: grid; grid-template-rows: subgrid; gap: 4px; min-width: 0; }
  .message-pair .hint-spacer { margin: 0; }
  .message-pair .viewer { height: 520px; }
  .viewer > :global(.message-viewer) { height: 100%; }
  .viewer { height: 260px; min-height: 180px; border: 1px solid var(--border); border-radius: 3px; overflow: hidden; }
  .inline-form { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; padding: 6px 8px; background: var(--surface-2); border: 1px solid var(--border); border-radius: 3px; }
</style>
