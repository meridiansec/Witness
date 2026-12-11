<script lang="ts">
  import { commands } from "$lib/api";
  import ArtifactSheet from "$lib/components/ArtifactSheet.svelte";
  import type { ArtifactActor, ArtifactDocument, ArtifactFolder, ArtifactLibrary } from "$lib/types";

  type ChatLabel = { id: string; title: string };
  type Editor = {
    document: ArtifactDocument;
    draft: string;
    surface: "library" | "forge";
    editable: boolean;
  };

  let {
    library,
    editor = null,
    chats,
    onOpen,
    onDraft,
    onChanged,
    onDismiss,
    onError,
    confirmDelete,
  }: {
    library: ArtifactLibrary;
    editor?: Editor | null;
    chats: ChatLabel[];
    onOpen: (id: string) => Promise<boolean>;
    onDraft: (value: string) => void;
    onChanged: () => Promise<void> | void;
    onDismiss: (id: string) => void;
    onError: (reason: unknown) => void;
    confirmDelete: (title: string, message: string) => Promise<boolean>;
  } = $props();

  const user: ArtifactActor = { kind: "user" };
  let folderFilter = $state("all");
  let activeId = $state<string | null>(null);
  let preview = $state<ArtifactDocument | null>(null);
  let draftKind = $state<"artifact" | "folder" | null>(null);
  let draftName = $state("");
  let nameDraft = $state("");
  let tagDraft = $state("");

  const folderRows = $derived(flattenFolders(library.folders, null, 0));
  const visibleArtifacts = $derived(library.artifacts.filter((artifact) => {
    if (folderFilter === "all") return true;
    if (folderFilter === "root") return !artifact.folderId;
    return artifact.folderId === folderFilter;
  }));
  const shown = $derived.by(() => {
    if (editor && editor.document.id === activeId) return editor.document;
    if (preview && preview.id === activeId) return preview;
    return null;
  });
  const libraryEditable = $derived(Boolean(editor && editor.surface === "library" && editor.editable && editor.document.id === activeId));
  const forgeHoldsEditor = $derived(Boolean(editor && editor.surface === "forge" && editor.document.id === activeId));

  $effect(() => {
    if (editor?.surface === "library") activeId = editor.document.id;
  });

  let syncedId = "";
  $effect(() => {
    const document = shown;
    if (!document) return;
    if (document.id !== syncedId || !libraryEditable) {
      syncedId = document.id;
      nameDraft = document.name;
      tagDraft = document.tags.join(", ");
    }
  });

  function flattenFolders(folders: ArtifactFolder[], parentId: string | null, depth: number): { folder: ArtifactFolder; depth: number }[] {
    return folders
      .filter((folder) => (folder.parentId ?? null) === parentId)
      .flatMap((folder) => [{ folder, depth }, ...flattenFolders(folders, folder.id, depth + 1)]);
  }

  function destinationFolderId(): string | null {
    if (folderFilter === "all" || folderFilter === "root") return null;
    return folderFilter;
  }

  function who(actor: ArtifactActor): string {
    if (actor.kind !== "chat") return "you";
    const title = chats.find((chat) => chat.id === actor.chatId)?.title;
    return title ? `chat “${title}”` : "a chat";
  }

  function when(value: string): string {
    const date = new Date(value);
    return Number.isNaN(date.getTime()) ? value : date.toLocaleString();
  }

  async function selectArtifact(id: string) {
    activeId = id;
    try {
      const opened = await onOpen(id);
      preview = opened ? null : await commands.readArtifact(id);
    } catch (reason) {
      onError(reason);
    }
  }

  async function createEntry() {
    const name = draftName.trim();
    if (!name || !draftKind) return;
    try {
      if (draftKind === "folder") {
        await commands.createArtifactFolder(name, destinationFolderId(), user);
        await onChanged();
      } else {
        const created = await commands.createArtifact(name, destinationFolderId(), [], "", user, null);
        await onChanged();
        activeId = created.id;
        preview = null;
        await onOpen(created.id);
      }
      draftName = "";
      draftKind = null;
    } catch (reason) {
      onError(reason);
    }
  }

  async function saveName() {
    const document = shown;
    const name = nameDraft.trim();
    if (!document || !libraryEditable || name === document.name) return;
    try {
      await commands.renameArtifact(document.id, name, user, null);
      await onChanged();
      await onOpen(document.id);
    } catch (reason) {
      onError(reason);
    }
  }

  async function saveTags() {
    const document = shown;
    if (!document || !libraryEditable) return;
    const tags = tagDraft.split(",").map((tag) => tag.trim()).filter(Boolean);
    try {
      await commands.setArtifactTags(document.id, tags, user, null);
      await onChanged();
      await onOpen(document.id);
    } catch (reason) {
      onError(reason);
    }
  }

  async function saveFolder(folderId: string) {
    const document = shown;
    if (!document || !libraryEditable) return;
    try {
      await commands.moveArtifact(document.id, folderId || null, user, null);
      await onChanged();
      await onOpen(document.id);
    } catch (reason) {
      onError(reason);
    }
  }

  async function duplicate() {
    const document = shown;
    if (!document) return;
    try {
      const copy = await commands.duplicateArtifact(document.id, null, user, null);
      await onChanged();
      activeId = copy.id;
      preview = null;
      await onOpen(copy.id);
    } catch (reason) {
      onError(reason);
    }
  }

  async function remove() {
    const document = shown;
    if (!document) return;
    if (!(await confirmDelete(`Delete ${document.name}?`, "This removes the artifact. Other notes stay."))) return;
    try {
      await commands.deleteArtifact(document.id, null);
      activeId = null;
      preview = null;
      onDismiss(document.id);
      await onChanged();
    } catch (reason) {
      onError(reason);
    }
  }

  async function removeFolder(folder: ArtifactFolder) {
    if (!(await confirmDelete(`Delete folder ${folder.name}?`, "Subfolders and the artifacts inside them are deleted."))) return;
    try {
      const removed = await commands.deleteArtifactFolder(folder.id);
      if (activeId && removed.includes(activeId)) {
        activeId = null;
        preview = null;
      }
      for (const id of removed) onDismiss(id);
      if (folderFilter === folder.id) folderFilter = "all";
      await onChanged();
    } catch (reason) {
      onError(reason);
    }
  }
</script>

<section class="artifacts" aria-label="Artifacts">
  <aside>
    <header>
      <h1>Artifacts</h1>
      <div class="create">
        <button type="button" class="text-button" onclick={() => { draftKind = draftKind === "artifact" ? null : "artifact"; draftName = ""; }}>New artifact</button>
        <button type="button" class="text-button" onclick={() => { draftKind = draftKind === "folder" ? null : "folder"; draftName = ""; }}>New folder</button>
      </div>
      {#if draftKind}
        <form onsubmit={(event) => { event.preventDefault(); void createEntry(); }}>
          <input bind:value={draftName} placeholder={draftKind === "folder" ? "Folder name" : "Artifact name"} aria-label={draftKind === "folder" ? "Folder name" : "Artifact name"} />
          <button type="submit" class="text-button">Create</button>
        </form>
      {/if}
    </header>
    <div class="folders" role="tree" aria-label="Artifact folders">
      <button type="button" class:active={folderFilter === "all"} onclick={() => { folderFilter = "all"; }}>All artifacts</button>
      <button type="button" class:active={folderFilter === "root"} onclick={() => { folderFilter = "root"; }}>Project root</button>
      {#each folderRows as row (row.folder.id)}
        <div class="folder-row" style={`padding-left: ${12 + row.depth * 14}px`}>
          <button type="button" class:active={folderFilter === row.folder.id} onclick={() => { folderFilter = row.folder.id; }}>{row.folder.name}</button>
          <button type="button" class="icon" aria-label={`Delete folder ${row.folder.name}`} onclick={() => void removeFolder(row.folder)}>×</button>
        </div>
      {/each}
    </div>
    <ul class="artifact-list">
      {#each visibleArtifacts as artifact (artifact.id)}
        <li>
          <button type="button" class:active={activeId === artifact.id} onclick={() => void selectArtifact(artifact.id)}>
            <strong>{artifact.name}</strong>
            <span>{artifact.tags.join(", ") || "No tags"}</span>
          </button>
        </li>
      {:else}
        <li class="empty">No artifacts in this folder.</li>
      {/each}
    </ul>
  </aside>
  <div class="editor">
    {#if shown}
      <div class="title-row">
        <input class="name" value={nameDraft} disabled={!libraryEditable} aria-label="Artifact name" oninput={(event) => { nameDraft = event.currentTarget.value; }} onblur={() => void saveName()} />
        <div class="actions">
          <button type="button" class="text-button" disabled={!shown} onclick={() => void duplicate()}>Duplicate</button>
          <button type="button" class="text-button danger" disabled={!libraryEditable} onclick={() => void remove()}>Delete</button>
        </div>
      </div>
      <p class="meta">Created {when(shown.createdAt)} by {who(shown.createdBy)} · Updated {when(shown.updatedAt)} by {who(shown.updatedBy)}</p>
      {#if forgeHoldsEditor}
        <p class="lock">{editor?.editable ? "This artifact is open beside the Forge chat." : editor?.document.lock ? `Forge is editing this artifact in chat ${who({ kind: "chat", chatId: editor.document.lock.chatId })}.` : "This artifact is open beside the Forge chat."}</p>
      {:else if !libraryEditable && shown.lock}
        <p class="lock">Forge is editing this artifact. It stays read-only until that chat finishes, or for 180 seconds.</p>
      {/if}
      <div class="fields">
        <label>
          Folder
          <select disabled={!libraryEditable} value={shown.folderId ?? ""} onchange={(event) => void saveFolder(event.currentTarget.value)}>
            <option value="">Project root</option>
            {#each folderRows as row (row.folder.id)}
              <option value={row.folder.id}>{"· ".repeat(row.depth)}{row.folder.name}</option>
            {/each}
          </select>
        </label>
        <label>
          Tags
          <input value={tagDraft} disabled={!libraryEditable} placeholder="Comma separated" aria-label="Tags" oninput={(event) => { tagDraft = event.currentTarget.value; }} onblur={() => void saveTags()} />
        </label>
      </div>
      <div class="sheet">
        {#key shown.id}
          <ArtifactSheet value={editor?.document.id === shown.id ? editor.draft : shown.body} editable={libraryEditable} onChange={onDraft} />
        {/key}
      </div>
    {:else}
      <div class="empty-editor">
        <h2>Shared notes for this project</h2>
        <p>Artifacts are Markdown files every Forge chat can read. A chat can create or edit one, and the note keeps who made it. A write from a chat locks the note so it is only open in one place.</p>
      </div>
    {/if}
  </div>
</section>

<style>
  .artifacts { display: grid; grid-template-columns: minmax(240px, 320px) minmax(0, 1fr); height: 100%; min-height: 0; color: var(--text); background: var(--bg); }
  aside, .editor { min-height: 0; min-width: 0; }
  aside { display: grid; grid-template-rows: auto auto minmax(0, 1fr); border-right: 1px solid var(--border); background: var(--surface); }
  aside > header { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; padding: 12px; }
  h1, h2 { margin: 0; font-size: var(--font-size-heading, 16px); }
  .create, .actions, form { display: flex; gap: 8px; }
  .actions { flex: 0 0 auto; }
  aside > header form { width: 100%; padding: 0; }
  .folders, .artifact-list { margin: 0; overflow: auto; }
  .folders { display: grid; align-content: start; gap: 2px; padding: 0 8px 8px; border-bottom: 1px solid var(--border); }
  .folder-row { display: flex; align-items: center; gap: 4px; }
  .folder-row > button:first-child { flex: 1; }
  .artifact-list { padding: 8px; list-style: none; }
  .artifact-list button, .folders > button, .folder-row > button:first-child { display: grid; width: 100%; gap: 2px; padding: 7px 8px; border: 1px solid transparent; border-radius: 8px; color: var(--text); background: transparent; text-align: left; font: inherit; cursor: pointer; }
  .artifact-list button span, .meta, .empty, .empty-editor p { color: var(--muted); }
  .artifact-list button.active, .folders > button.active, .folder-row > button.active { border-color: var(--accent); background: var(--accent-soft); }
  .icon { width: 24px; height: 24px; border: 0; color: var(--danger); background: transparent; cursor: pointer; }
  .editor { display: flex; flex-direction: column; gap: 10px; height: 100%; min-height: 0; padding: 16px; overflow: hidden; }
  .title-row { display: flex; align-items: center; gap: 8px; min-width: 0; }
  .title-row .name { flex: 1 1 auto; width: auto; min-width: 0; }
  .meta, .lock, .empty-editor p { margin: 0; }
  .lock { color: var(--warning, var(--accent)); }
  .fields { display: grid; grid-template-columns: minmax(180px, 280px) minmax(0, 1fr); gap: 12px; align-items: end; }
  .fields label { display: grid; gap: 4px; min-width: 0; color: var(--muted); }
  input, select { box-sizing: border-box; border: 1px solid var(--border-strong); border-radius: 8px; color: var(--text); background: var(--input); font: inherit; }
  input, select { width: 100%; height: 32px; padding: 0 10px; }
  .sheet { flex: 1 1 auto; min-height: 0; display: flex; }
  .sheet :global(.artifact-sheet) { flex: 1 1 auto; min-height: 0; }
  input:disabled, select:disabled { opacity: 0.7; }
  .empty, .empty-editor { display: grid; align-content: center; min-height: 120px; padding: 16px; }
  .text-button { height: 30px; padding: 0 10px; border: 1px solid var(--border-strong); border-radius: 8px; color: var(--text); background: var(--surface-2); font: inherit; cursor: pointer; }
  .danger { color: var(--danger); }
  .text-button:disabled { cursor: default; opacity: 0.45; }
</style>
