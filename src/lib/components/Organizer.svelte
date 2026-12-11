<script lang="ts">
  import { onDestroy, untrack } from "svelte";
  import { commands } from "$lib/api";
  import ContextMenu, { type ContextMenuItem } from "$lib/components/ContextMenu.svelte";
  import type {
    OrganizerBundle,
    OrganizerFolder,
    OrganizerItem,
    OrganizerItemInput,
    OrganizerItemsPatch,
    OrganizerStage,
    OrganizerTagDefinition,
    OrganizerWorkspaceState,
  } from "$lib/types";
  import { decodeHttpText, encodeHttpText, synchronizeHttpContentLength } from "$lib/http-message";
  import {
    buildSpecImportBundle,
    fillServerTemplate,
    isImportableBaseUrl,
    parseSpecDocument,
    uniqueRootFolderName,
    type SpecImportDraft,
    type SpecVariable,
  } from "$lib/spec-import";
  import { formatDate } from "$lib/format";
  import { IdleCache } from "$lib/idle-cache";
  import {
    isCachedOrganizerEntryCurrent,
    organizerNeighbourIds,
    staleOrganizerEntryIds,
    usableOrganizerWarmup,
    ORGANIZER_BODY_CACHE_SIZE,
    ORGANIZER_BODY_IDLE_MS,
    type OrganizerWarmup,
  } from "$lib/organizer-cache";

  type OrganizerDraft = Omit<OrganizerItem, "request" | "response">;
  type PendingSave = { id: string; input: OrganizerItemInput; requestText: string; responseText: string };
  const EMPTY_BYTES = new Uint8Array();

  type SpecImportEntry = {
    fileName: string;
    draft: SpecImportDraft;
    folderName: string;
    baseUrl: string;
    serverIndex: number;
    variables: SpecVariable[];
  };
  import MessageViewer from "./MessageViewer.svelte";
  import RecycleBinIcon from "./RecycleBinIcon.svelte";

  export type OrganizerFlowEntry = { request: Uint8Array; response: Uint8Array; tls: boolean; title: string };
  export type OrganizerFlowRequest = { count: number; defaultName: string; load: () => Promise<OrganizerFlowEntry[]> };

  let {
    revision = 0,
    active = true,
    workspace,
    onWorkspaceChange = (_state: OrganizerWorkspaceState) => {},
    onSendReplay,
    onSendFuzz,
    onSendDecoder,
    onAddToFlow,
    onStatus = (_message: string) => {},
    onError = (_reason: unknown) => {},
    runInBackground,
    warmup = null,
    onWarmupTaken = () => {},
  }: {
    revision?: number;
    active?: boolean;
    workspace?: OrganizerWorkspaceState;
    onWorkspaceChange?: (state: OrganizerWorkspaceState) => void;
    onSendReplay: (raw: Uint8Array, tls: boolean) => void;
    onSendFuzz: (raw: Uint8Array, tls: boolean) => void;
    onSendDecoder?: (value: string) => void;
    onAddToFlow?: (request: OrganizerFlowRequest) => void;
    onStatus?: (message: string) => void;
    onError?: (reason: unknown) => void;
    runInBackground?: (label: string, task: () => unknown, priority?: "normal" | "low") => void;
    warmup?: OrganizerWarmup | null;
    onWarmupTaken?: () => void;
  } = $props();

  let bundle = $state<OrganizerBundle>({ version: 1, folders: [], items: [] });
  let loading = $state(true);
  let selectedFolderId = $state<string | "all" | "unfiled">("all");
  let selectedItemId = $state<string | null>(null);
  let query = $state("");
  let selectedTag = $state("");
  let sort = $state<"updated" | "created" | "title" | "host">("updated");
  let lastRevision = -1;
  let draft = $state<OrganizerDraft | null>(null);
  let requestBytes = $state.raw<Uint8Array>(EMPTY_BYTES);
  let responseBytes = $state.raw<Uint8Array>(EMPTY_BYTES);
  let requestText = $state("");
  let responseText = $state("");
  let tagText = $state("");
  let saveTimer: ReturnType<typeof setTimeout> | undefined;
  let savePending = false;
  let saveChain: Promise<void> = Promise.resolve();
  const bodyCache = new IdleCache<string, OrganizerItem>({
    maxEntries: ORGANIZER_BODY_CACHE_SIZE,
    idleMs: ORGANIZER_BODY_IDLE_MS,
  });
  let openPin: { id: string; release: () => void } | null = null;
  const savesInFlight = new Map<string, number>();
  let destroyed = false;
  let bodiesReleased = $state(false);
  let tagDefinitions = $state<OrganizerTagDefinition[]>([]);
  let stages = $state<OrganizerStage[]>([]);
  let folderDialog = $state<{ id: string | null; parentId: string | null; name: string } | null>(null);
  let tagDialog = $state<{ name: string; color: string } | null>(null);
  let stageDialog = $state<{ id: string | null; name: string; color: string } | null>(null);
  let deleteDialog = $state<{ kind: "item" | "items" | "folder" | "stage" | "tag"; id: string; name: string; ids?: string[] } | null>(null);
  let specDialog = $state<"source" | "confirm" | null>(null);
  let specUrl = $state("");
  let specFiles = $state<{ name: string; text: string; size: number }[]>([]);
  let specError = $state("");
  let specBusy = $state(false);
  let specEntries = $state<SpecImportEntry[]>([]);
  let specFileInput = $state<HTMLInputElement | null>(null);
  let workspaceInitialized = $state(false);

  $effect(() => {
    if (workspaceInitialized) return;
    if (workspace) {
      selectedFolderId = workspace.selectedFolderId;
      selectedItemId = workspace.selectedItemId;
      query = workspace.query;
      selectedTag = workspace.selectedTag;
      sort = workspace.sort;
      tagText = workspace.tagText;
      tagDefinitions = workspace.tagDefinitions.map((tag) => ({ ...tag }));
      stages = workspace.stages.map((stage) => ({ ...stage }));
    }
    workspaceInitialized = true;
  });

  function currentWorkspaceState(): OrganizerWorkspaceState {
    return {
      selectedFolderId,
      selectedItemId,
      query,
      selectedTag,
      sort,
      tagText,
      tagDefinitions: tagDefinitions.map((tag) => ({ ...tag })),
      stages: stages.map((stage) => ({ ...stage })),
    };
  }
  $effect(() => {
    void [selectedFolderId, selectedItemId, query, selectedTag, sort, tagText, tagDefinitions, stages];
    if (!workspaceInitialized) return;
    let pending = true;
    const timer = setTimeout(() => {
      pending = false;
      onWorkspaceChange(currentWorkspaceState());
    }, 250);
    return () => {
      clearTimeout(timer);
      if (pending) onWorkspaceChange(currentWorkspaceState());
    };
  });

  const flatFolders = $derived(flattenFolders(bundle.folders));
  let collapsedFolderIds = $state<string[]>([]);
  const folderById = $derived(new Map(bundle.folders.map((folder) => [folder.id, folder])));
  const childFolderIds = $derived.by(() => {
    const children = new Map<string, string[]>();
    for (const folder of bundle.folders) {
      if (!folder.parentId) continue;
      const list = children.get(folder.parentId);
      if (list) list.push(folder.id);
      else children.set(folder.parentId, [folder.id]);
    }
    return children;
  });
  const folderItemCounts = $derived.by(() => {
    const own = new Map<string, number>();
    for (const item of bundle.items) {
      if (item.folderId) own.set(item.folderId, (own.get(item.folderId) ?? 0) + 1);
    }
    const totals = new Map<string, number>();
    const total = (id: string): number => {
      const cached = totals.get(id);
      if (cached !== undefined) return cached;
      const value = (own.get(id) ?? 0) + (childFolderIds.get(id) ?? []).reduce((sum, child) => sum + total(child), 0);
      totals.set(id, value);
      return value;
    };
    for (const folder of bundle.folders) total(folder.id);
    return totals;
  });
  const visibleFolders = $derived(flatFolders.filter((folder) => !hasCollapsedAncestor(folder.id)));
  function hasChildFolders(id: string) {
    return childFolderIds.has(id);
  }
  function hasCollapsedAncestor(id: string) {
    let parent = folderById.get(id)?.parentId ?? null;
    while (parent) {
      if (collapsedFolderIds.includes(parent)) return true;
      parent = folderById.get(parent)?.parentId ?? null;
    }
    return false;
  }
  function toggleFolderCollapsed(id: string) {
    collapsedFolderIds = collapsedFolderIds.includes(id)
      ? collapsedFolderIds.filter((value) => value !== id)
      : [...collapsedFolderIds, id];
  }
  let bodyMatches = $state<{ needle: string; ids: Set<string> }>({ needle: "", ids: new Set() });
  $effect(() => {
    const needle = query.trim().toLocaleLowerCase();
    void bundle;
    if (!needle) {
      bodyMatches = { needle: "", ids: new Set() };
      return;
    }
    const timer = setTimeout(() => {
      commands.searchOrganizerBodies(needle)
        .then((ids) => {
          if (query.trim().toLocaleLowerCase() === needle) bodyMatches = { needle, ids: new Set(ids) };
        })
        .catch(onError);
    }, 180);
    return () => clearTimeout(timer);
  });
  const allTags = $derived([...new Set([...tagDefinitions.map((tag) => tag.name), ...bundle.items.flatMap((item) => item.tags)])].sort((a, b) => a.localeCompare(b)));
  const visibleItems = $derived.by(() => {
    const needle = query.trim().toLocaleLowerCase();
    const descendants = selectedFolderId !== "all" && selectedFolderId !== "unfiled"
      ? new Set([selectedFolderId, ...folderDescendants(selectedFolderId, bundle.folders)])
      : null;
    const bodyHits = needle && bodyMatches.needle === needle ? bodyMatches.ids : null;
    return bundle.items
      .filter((item) => {
        if (selectedFolderId === "unfiled" && item.folderId) return false;
        if (descendants && (!item.folderId || !descendants.has(item.folderId))) return false;
        if (selectedTag && !item.tags.some((tag) => tag.toLocaleLowerCase() === selectedTag.toLocaleLowerCase())) return false;
        if (!needle) return true;
        if (bodyHits?.has(item.id)) return true;
        return [
          item.title, item.method, item.host, item.path, item.notes, item.source, ...item.tags,
        ].some((value) => value.toLocaleLowerCase().includes(needle));
      })
      .sort((left, right) => {
        if (sort === "title") return left.title.localeCompare(right.title);
        if (sort === "host") return left.host.localeCompare(right.host) || left.path.localeCompare(right.path);
        const field = sort === "created" ? "createdAt" : "updatedAt";
        return right[field].localeCompare(left[field]);
      });
  });

  let selectionMode = $state(false);
  let selectedIds = $state<string[]>([]);
  let selectionAnchorId: string | null = null;
  const selectedIdSet = $derived(new Set(selectedIds));
  const allVisibleSelected = $derived(visibleItems.length > 0 && visibleItems.every((item) => selectedIdSet.has(item.id)));
  let itemContextMenu = $state<{ x: number; y: number; id: string } | null>(null);

  $effect(() => {
    const ids = new Set(bundle.items.map((item) => item.id));
    untrack(() => {
      if (selectedIds.some((id) => !ids.has(id))) selectedIds = selectedIds.filter((id) => ids.has(id));
    });
  });

  function enterSelectionMode(seed: string | null = selectedItemId) {
    selectionMode = true;
    selectedIds = seed ? [seed] : [];
    selectionAnchorId = seed;
  }

  function exitSelectionMode() {
    selectionMode = false;
    selectedIds = [];
    selectionAnchorId = null;
    itemContextMenu = null;
  }

  function toggleSelected(id: string) {
    selectedIds = selectedIdSet.has(id) ? selectedIds.filter((value) => value !== id) : [...selectedIds, id];
    selectionAnchorId = id;
  }

  function selectRange(id: string) {
    const from = visibleItems.findIndex((item) => item.id === selectionAnchorId);
    const to = visibleItems.findIndex((item) => item.id === id);
    if (from < 0 || to < 0) return toggleSelected(id);
    const step = from <= to ? 1 : -1;
    const additions: string[] = [];
    for (let index = from; index !== to + step; index += step) {
      const candidate = visibleItems[index].id;
      if (!selectedIdSet.has(candidate)) additions.push(candidate);
    }
    selectedIds = [...selectedIds, ...additions];
  }

  function toggleSelectAllVisible() {
    if (allVisibleSelected) {
      const visible = new Set(visibleItems.map((item) => item.id));
      selectedIds = selectedIds.filter((id) => !visible.has(id));
      return;
    }
    selectedIds = [...selectedIds, ...visibleItems.map((item) => item.id).filter((id) => !selectedIdSet.has(id))];
  }

  function onItemClick(event: MouseEvent, id: string) {
    if (event.shiftKey && (selectionMode || selectedItemId)) {
      if (!selectionMode) enterSelectionMode();
      selectRange(id);
    } else if (event.metaKey || event.ctrlKey) {
      if (!selectionMode) enterSelectionMode();
      toggleSelected(id);
    } else if (selectionMode) {
      toggleSelected(id);
    }
    void selectItem(id);
  }

  function openItemContextMenu(event: MouseEvent, id: string) {
    event.preventDefault();
    folderContextMenu = null;
    if (selectionMode && !selectedIdSet.has(id)) {
      selectedIds = [...selectedIds, id];
      selectionAnchorId = id;
    }
    itemContextMenu = { x: event.clientX, y: event.clientY, id };
  }

  function flowLabel(count: number, withResponse: boolean) {
    if (count > 1) return `Add ${count} requests to flow…`;
    return withResponse ? "Add request + response to flow…" : "Add request to flow…";
  }

  function entryLabel(item: { title: string; method: string; path: string }) {
    const label = item.title || `${item.method} ${item.path}`;
    return label.length > 50 ? `${label.slice(0, 49)}…` : label;
  }

  function itemContextMenuItems(id: string): ContextMenuItem[] {
    const item = bundle.items.find((candidate) => candidate.id === id);
    if (!item) return [];
    if (selectionMode) {
      const count = selectedIds.length;
      return [
        ...(onAddToFlow ? [{ id: "flow-selected", label: count === 1 ? "Add request to flow…" : `Add ${count} requests to flow…`, disabled: !count }] : []),
        {
          id: "move-selected",
          label: "Move to folder",
          disabled: !count,
          submenu: [
            { id: "move:", label: "Unfiled" },
            ...flatFolders.map((folder) => ({ id: `move:${folder.id}`, label: `${"\u00a0\u00a0".repeat(folder.depth)}${folder.name}` })),
          ],
        },
        {
          id: "stage-selected",
          label: "Set status",
          disabled: !count,
          submenu: [
            { id: "stage:", label: "No status" },
            ...stages.map((stage) => ({ id: `stage:${stage.id}`, label: stage.name, markerColor: stage.color })),
          ],
        },
        { id: "selection-divider", separator: true },
        { id: "select-all", label: allVisibleSelected ? "Deselect all in view" : "Select all in view" },
        { id: "exit-selection", label: "Exit multi-select" },
        { id: "selection-delete-divider", separator: true },
        { id: "delete-selected", label: count === 1 ? "Delete entry" : `Delete ${count} entries`, danger: true, disabled: !count },
      ];
    }
    return [
      { id: "send-replay", label: "Send to Replay" },
      { id: "send-fuzz", label: "Send to Fuzz" },
      ...(onAddToFlow ? [{ id: "flow-one", label: flowLabel(1, item.status !== null) }] : []),
      { id: "item-divider", separator: true },
      { id: "start-selection", label: "Select multiple" },
      { id: "item-delete-divider", separator: true },
      { id: "delete-one", label: "Delete entry", danger: true },
    ];
  }

  function handleItemContextAction(action: string) {
    const id = itemContextMenu?.id;
    itemContextMenu = null;
    if (!id) return;
    if (action === "flow-selected") return addEntriesToFlow(selectedIds);
    if (action === "flow-one") return addEntriesToFlow([id]);
    if (action.startsWith("move:")) return void patchSelected({ setFolder: true, folderId: action.slice(5) || null }, (count) => `Moved ${count} ${count === 1 ? "entry" : "entries"} to ${folderName(action.slice(5) || null)}`);
    if (action.startsWith("stage:")) {
      const stageId = action.slice(6) || null;
      return void patchSelected({ setStage: true, stageId }, (count) => `${stageId ? `Set status to ${stageFor(stageId)?.name ?? "status"}` : "Cleared status"} on ${count} ${count === 1 ? "entry" : "entries"}`);
    }
    if (action === "select-all") return toggleSelectAllVisible();
    if (action === "exit-selection") return exitSelectionMode();
    if (action === "delete-selected") return requestDeleteSelected();
    if (action === "start-selection") return enterSelectionMode(id);
    if (action === "send-replay" || action === "send-fuzz") {
      return void readEntry(id).then((item) => (action === "send-replay" ? onSendReplay : onSendFuzz)(item.request, item.tls)).catch(onError);
    }
    if (action === "delete-one") {
      const item = bundle.items.find((candidate) => candidate.id === id);
      if (item) deleteDialog = { kind: "item", id, name: item.title || `${item.method} ${item.path}` };
    }
  }

  async function readEntry(id: string): Promise<OrganizerItem> {
    if (draft?.id === id && !bodiesReleased) {
      return {
        ...draft,
        tags: [...draft.tags],
        request: encodeHttpText(synchronizeHttpContentLength(requestText)),
        response: encodeHttpText(responseText),
      };
    }
    await saveChain;
    return currentCachedItem(id, false) ?? commands.getOrganizerItem(id);
  }

  function addEntriesToFlow(ids: string[]) {
    if (!onAddToFlow || !ids.length) return;
    const picked = [...ids];
    const first = bundle.items.find((item) => item.id === picked[0]);
    onAddToFlow({
      count: picked.length,
      defaultName: picked.length === 1 && first ? entryLabel(first) : "New flow",
      load: async () => {
        const entries: OrganizerFlowEntry[] = [];
        for (const id of picked) {
          const item = await readEntry(id);
          entries.push({ request: item.request, response: item.response, tls: item.tls, title: entryLabel(item) });
        }
        return entries;
      },
    });
  }

  function addOpenEntryToFlow(request: Uint8Array) {
    if (!onAddToFlow || !draft) return;
    const response = encodeHttpText(responseText);
    const title = entryLabel(draft);
    const tls = draft.tls;
    onAddToFlow({ count: 1, defaultName: title, load: async () => [{ request, response, tls, title }] });
  }

  const requestContextActions = $derived.by(() => {
    if (!onAddToFlow) return [];
    const actions = [{ id: "flow-open", label: flowLabel(1, responseText.trim().length > 0) }];
    if (selectionMode && selectedIds.length) {
      actions.push({ id: "flow-selected", label: selectedIds.length === 1 ? "Add selected request to flow…" : `Add ${selectedIds.length} selected requests to flow…` });
    }
    return actions;
  });

  function handleRequestContextAction(id: string, raw: Uint8Array) {
    if (id === "flow-open") addOpenEntryToFlow(raw);
    else if (id === "flow-selected") addEntriesToFlow(selectedIds);
  }

  async function patchSelected(patch: Partial<OrganizerItemsPatch>, message: (count: number) => string) {
    const ids = [...selectedIds];
    if (!ids.length) return;
    try {
      await flushPendingSave();
      const result = await commands.patchOrganizerItems({
        ids,
        setFolder: false,
        folderId: null,
        setStage: false,
        stageId: null,
        addTags: [],
        removeTags: [],
        notes: null,
        notesMode: "",
        ...patch,
      });
      await load();
      onStatus(message(result.updated.length));
    } catch (reason) {
      onError(reason);
    }
  }

  function requestDeleteSelected() {
    const ids = [...selectedIds];
    if (!ids.length) return;
    const only = ids.length === 1 ? bundle.items.find((item) => item.id === ids[0]) : undefined;
    deleteDialog = {
      kind: "items",
      id: ids[0],
      ids,
      name: only ? only.title || `${only.method} ${only.path}` : `${ids.length} entries`,
    };
  }

  async function deleteSelected(ids: string[]) {
    const removed = new Set<string>();
    try {
      if (draft && ids.includes(draft.id)) cancelPendingSave();
      await saveChain;
      for (const id of ids) {
        await commands.deleteOrganizerItem(id);
        removed.add(id);
        bodyCache.delete(id);
      }
    } catch (reason) {
      onError(reason);
    }
    if (!removed.size) return;
    const index = visibleItems.findIndex((item) => removed.has(item.id));
    const remaining = visibleItems.filter((item) => !removed.has(item.id));
    bundle.items = bundle.items.filter((item) => !removed.has(item.id));
    selectedIds = selectedIds.filter((id) => !removed.has(id));
    if (draft && removed.has(draft.id)) {
      const next = remaining[Math.min(Math.max(index, 0), remaining.length - 1)];
      if (next) void selectItem(next.id);
      else clearDraft();
    }
    if (!selectedIds.length) exitSelectionMode();
    onStatus(`Deleted ${removed.size} organizer ${removed.size === 1 ? "entry" : "entries"}`);
  }

  const ITEM_OVERSCAN = 6;
  let itemViewport = $state<HTMLDivElement | null>(null);
  let itemRowProbe = $state<HTMLElement | null>(null);
  let itemRowHeight = $state(58);
  let itemScrollTop = $state(0);
  let itemViewportHeight = $state(0);
  const itemWindowCount = $derived(Math.ceil(itemViewportHeight / itemRowHeight) + ITEM_OVERSCAN * 2);
  const itemWindowStart = $derived(Math.max(0, Math.min(
    Math.floor(itemScrollTop / itemRowHeight) - ITEM_OVERSCAN,
    visibleItems.length - itemWindowCount,
  )));
  const itemWindow = $derived(visibleItems.slice(itemWindowStart, itemWindowStart + itemWindowCount));

  $effect(() => {
    const viewport = itemViewport;
    const probe = itemRowProbe;
    if (!viewport || !probe) return;
    const measure = () => {
      itemViewportHeight = viewport.clientHeight;
      itemScrollTop = viewport.scrollTop;
      if (probe.offsetHeight > 0) itemRowHeight = probe.offsetHeight;
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(viewport);
    observer.observe(probe);
    return () => observer.disconnect();
  });

  let itemScrollQueued = false;
  function onItemScroll() {
    if (itemScrollQueued) return;
    itemScrollQueued = true;
    requestAnimationFrame(() => {
      itemScrollQueued = false;
      if (!itemViewport) return;
      itemScrollTop = itemViewport.scrollTop;
      itemViewportHeight = itemViewport.clientHeight;
    });
  }

  let scrolledToItemId: string | null = null;
  $effect(() => {
    const id = selectedItemId;
    const viewport = itemViewport;
    const rowHeight = itemRowHeight;
    if (!viewport || !id || !itemViewportHeight || id === scrolledToItemId) return;
    const index = visibleItems.findIndex((item) => item.id === id);
    if (index < 0) return;
    scrolledToItemId = id;
    untrack(() => {
      const top = index * rowHeight;
      if (top < viewport.scrollTop) viewport.scrollTop = top;
      else if (top + rowHeight > viewport.scrollTop + viewport.clientHeight) viewport.scrollTop = top + rowHeight - viewport.clientHeight;
      itemScrollTop = viewport.scrollTop;
    });
  });

  $effect(() => {
    if (!workspaceInitialized) return;
    if (revision === lastRevision) return;
    const first = lastRevision === -1;
    lastRevision = revision;
    void load(undefined, first ? untrack(() => takeWarmup(revision)) : null);
  });

  function takeWarmup(atRevision: number): OrganizerWarmup | null {
    if (!warmup) return null;
    const usable = usableOrganizerWarmup(warmup, atRevision);
    onWarmupTaken();
    return usable;
  }

  async function load(preferredId?: string, warm: OrganizerWarmup | null = null) {
    loading = true;
    try {
      bundle = warm ? warm.bundle : await commands.getOrganizerSummary();
      dropStaleBodies();
      if (warm?.item) bodyCache.set(warm.item.id, warm.item);
      if (workspace) {
        selectedFolderId = workspace.selectedFolderId;
        query = workspace.query;
        selectedTag = workspace.selectedTag;
        sort = workspace.sort;
        tagDefinitions = workspace.tagDefinitions.map((tag) => ({ ...tag }));
        stages = workspace.stages.map((stage) => ({ ...stage }));
      }
      ensureTagDefinitions(bundle.items.flatMap((item) => item.tags));
      if (selectedFolderId !== "all" && selectedFolderId !== "unfiled"
        && !bundle.folders.some((folder) => folder.id === selectedFolderId)) {
        selectedFolderId = "all";
      }
      const nextId = preferredId ?? selectedItemId ?? draft?.id;
      if (nextId && bundle.items.some((item) => item.id === nextId)) {
        const nextItem = bundle.items.find((item) => item.id === nextId);
        if (!draft || draft.id !== nextId || draft.updatedAt !== nextItem?.updatedAt) selectItem(nextId);
      } else if (visibleItems[0]) selectItem(visibleItems[0].id);
      else clearDraft();
    } catch (reason) {
      onError(reason);
    } finally {
      loading = false;
    }
  }

  function flattenFolders(folders: OrganizerFolder[]) {
    const result: Array<OrganizerFolder & { depth: number }> = [];
    const walk = (parentId: string | null, depth: number) => {
      folders
        .filter((folder) => folder.parentId === parentId)
        .sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" }))
        .forEach((folder) => {
          result.push({ ...folder, depth });
          walk(folder.id, depth + 1);
        });
    };
    walk(null, 0);
    return result;
  }

  function folderDescendants(id: string, folders: OrganizerFolder[]): string[] {
    return folders
      .filter((folder) => folder.parentId === id)
      .flatMap((folder) => [folder.id, ...folderDescendants(folder.id, folders)]);
  }

  function folderCount(id: string) {
    return folderItemCounts.get(id) ?? 0;
  }

  function folderName(id: string | null) {
    return id ? bundle.folders.find((folder) => folder.id === id)?.name ?? "Unknown folder" : "Unfiled";
  }

  function clearDraft() {
    selectedItemId = null;
    draft = null;
    requestBytes = EMPTY_BYTES;
    responseBytes = EMPTY_BYTES;
    requestText = "";
    responseText = "";
    tagText = "";
    bodiesReleased = false;
    holdOpenEntry(null);
  }

  function hasUnsavedEdits(id: string): boolean {
    return (savesInFlight.get(id) ?? 0) > 0 || (savePending && draft?.id === id);
  }

  function currentCachedItem(id: string, touch = true): OrganizerItem | undefined {
    const cached = bodyCache.peek(id);
    if (!cached) return undefined;
    const listed = bundle.items.find((item) => item.id === id);
    if (!isCachedOrganizerEntryCurrent(cached, listed, hasUnsavedEdits(id))) {
      bodyCache.delete(id);
      return undefined;
    }
    return touch ? bodyCache.get(id) : cached;
  }

  function dropStaleBodies() {
    const cached = bodyCache.keys().flatMap((id) => {
      const item = bodyCache.peek(id);
      return item ? [item] : [];
    });
    for (const id of staleOrganizerEntryIds(cached, bundle.items)) bodyCache.delete(id);
  }

  function holdOpenEntry(id: string | null) {
    if (openPin?.id === id) return;
    openPin?.release();
    openPin = id ? { id, release: bodyCache.pin(id) } : null;
  }

  function showItem(item: OrganizerItem) {
    const { request: requestBody, response: responseBody, ...metadata } = item;
    draft = { ...metadata, tags: [...metadata.tags] };
    requestBytes = requestBody;
    responseBytes = responseBody;
    requestText = decodeHttpText(requestBody);
    responseText = decodeHttpText(responseBody);
    tagText = "";
    bodiesReleased = false;
    schedulePrefetch(item.id);
  }

  let selectRequest = 0;
  async function selectItem(id: string) {
    if (!bundle.items.some((candidate) => candidate.id === id)) return;
    selectedItemId = id;
    const request = ++selectRequest;
    holdOpenEntry(id);
    const cached = currentCachedItem(id);
    if (cached) {
      if (savePending) void saveDraft();
      showItem(cached);
      return;
    }
    let item: OrganizerItem;
    try {
      await flushPendingSave();
      item = await bodyCache.load(id, () => commands.getOrganizerItem(id));
    } catch (reason) {
      onError(reason);
      return;
    }
    if (request !== selectRequest || selectedItemId !== id) return;
    showItem(item);
  }

  const PREFETCH_DELAY_MS = 300;
  let prefetchTimer: ReturnType<typeof setTimeout> | undefined;
  function schedulePrefetch(id: string) {
    clearTimeout(prefetchTimer);
    const enqueue = runInBackground;
    if (!enqueue || destroyed) return;
    prefetchTimer = setTimeout(() => {
      if (destroyed || !active || selectedItemId !== id) return;
      enqueue("Read neighbouring Organizer entries", () => prefetchNeighbours(id), "low");
    }, PREFETCH_DELAY_MS);
  }

  async function prefetchNeighbours(id: string) {
    for (const neighbour of organizerNeighbourIds(visibleItems, id)) {
      if (destroyed || !active || selectedItemId !== id) return;
      if (hasUnsavedEdits(neighbour) || currentCachedItem(neighbour, false)) continue;
      await bodyCache.load(neighbour, () => commands.getOrganizerItem(neighbour)).catch(() => undefined);
    }
  }

  const tagPalette = ["#5794ef", "#23b889", "#f59e0b", "#e66a8a", "#a78bfa", "#14b8a6", "#f97316"];
  const stagePalette = ["#5794ef", "#23b889", "#f59e0b", "#e66a8a", "#a78bfa", "#14b8a6", "#f97316"];

  function defaultColor(name: string, palette: string[]) {
    let hash = 0;
    for (const character of name) hash = (hash * 31 + character.charCodeAt(0)) >>> 0;
    return palette[hash % palette.length];
  }

  function tagDefinition(name: string) {
    return tagDefinitions.find((tag) => tag.name.toLocaleLowerCase() === name.toLocaleLowerCase());
  }

  function tagColor(name: string) {
    return tagDefinition(name)?.color || defaultColor(name, tagPalette);
  }

  function ensureTagDefinitions(names: string[]) {
    const additions: OrganizerTagDefinition[] = [];
    for (const rawName of names) {
      const name = rawName.trim();
      if (!name || tagDefinitions.some((tag) => tag.name.toLocaleLowerCase() === name.toLocaleLowerCase()) || additions.some((tag) => tag.name.toLocaleLowerCase() === name.toLocaleLowerCase())) continue;
      additions.push({ name, color: defaultColor(name, tagPalette) });
    }
    if (additions.length) tagDefinitions = [...tagDefinitions, ...additions];
  }

  function updateTagColor(name: string, color: string) {
    const existing = tagDefinition(name);
    if (existing) tagDefinitions = tagDefinitions.map((tag) => tag.name === existing.name ? { ...tag, color } : tag);
    else tagDefinitions = [...tagDefinitions, { name, color }];
  }

  function createTag() {
    tagDialog = { name: "", color: defaultColor(String(tagDefinitions.length + 1), tagPalette) };
  }

  function submitTag() {
    if (!tagDialog?.name.trim()) return;
    const name = tagDialog.name.trim();
    const existing = tagDefinition(name);
    if (existing) updateTagColor(existing.name, tagDialog.color);
    else tagDefinitions = [...tagDefinitions, { name, color: tagDialog.color }];
    tagDialog = null;
  }

  function addCommittedTags(values: string[], shouldSchedule = true) {
    if (!draft) return false;
    const additions = values.map((tag) => tag.trim()).filter(Boolean);
    if (!additions.length) return false;
    const next = [...draft.tags];
    for (const value of additions) {
      if (!next.some((tag) => tag.toLocaleLowerCase() === value.toLocaleLowerCase())) next.push(value);
    }
    const changed = next.length !== draft.tags.length;
    draft = { ...draft, tags: next };
    ensureTagDefinitions(additions);
    if (changed && shouldSchedule) scheduleSaveDraft();
    return changed;
  }

  function handleTagInput(commitRemainder = false, shouldSchedule = true) {
    const parts = tagText.split(",");
    if (parts.length > 1) {
      addCommittedTags(parts.slice(0, -1), shouldSchedule);
      tagText = parts.at(-1)?.trim() ?? "";
    } else if (commitRemainder && tagText.trim()) {
      addCommittedTags([tagText], shouldSchedule);
      tagText = "";
    }
  }

  function removeTag(tagToRemove: string) {
    if (!draft) return;
    draft = { ...draft, tags: draft.tags.filter((tag) => tag !== tagToRemove) };
    scheduleSaveDraft();
  }

  function stageFor(id: string | null) {
    return id ? stages.find((stage) => stage.id === id) : undefined;
  }

  function createStage() {
    stageDialog = { id: null, name: "", color: defaultColor(String(stages.length + 1), stagePalette) };
  }

  function editStage(stage: OrganizerStage) {
    stageDialog = { ...stage };
  }

  function requestDeleteTag(tag: string) {
    deleteDialog = { kind: "tag", id: tag, name: tag };
  }

  async function deleteTag(name: string) {
    const key = name.toLocaleLowerCase();
    const matches = (tag: string) => tag.toLocaleLowerCase() === key;
    try {
      await flushPendingSave();
      const tagged = bundle.items.filter((item) => item.tags.some(matches));
      const spellings = [...new Set([name, ...tagged.flatMap((item) => item.tags.filter(matches))])];
      const ids = tagged.map((item) => item.id);
      for (let offset = 0; offset < ids.length; offset += 500) {
        await commands.patchOrganizerItems({
          ids: ids.slice(offset, offset + 500),
          setFolder: false,
          folderId: null,
          setStage: false,
          stageId: null,
          addTags: [],
          removeTags: spellings,
          notes: null,
          notesMode: "",
        });
      }
      for (const id of ids) bodyCache.delete(id);
      tagDefinitions = tagDefinitions.filter((tag) => !matches(tag.name));
      if (matches(selectedTag)) selectedTag = "";
      if (draft?.tags.some(matches)) draft = { ...draft, tags: draft.tags.filter((tag) => !matches(tag)) };
      onWorkspaceChange(currentWorkspaceState());
      await load();
      onStatus(ids.length ? `Tag “${name}” deleted and removed from ${ids.length} ${ids.length === 1 ? "entry" : "entries"}` : `Tag “${name}” deleted`);
    } catch (reason) {
      onError(reason);
    }
  }

  function requestDeleteStage(stage: OrganizerStage) {
    deleteDialog = { kind: "stage", id: stage.id, name: stage.name };
  }

  function submitStage() {
    if (!stageDialog?.name.trim()) return;
    const value = { ...stageDialog, name: stageDialog.name.trim() };
    stages = value.id
      ? stages.map((stage) => stage.id === value.id ? { id: value.id!, name: value.name, color: value.color } : stage)
      : [...stages, { id: `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`, name: value.name, color: value.color }];
    stageDialog = null;
  }

  function beginStageDrag(event: DragEvent, id: string) {
    event.dataTransfer?.setData("text/stage-id", id);
    if (event.dataTransfer) event.dataTransfer.effectAllowed = "move";
  }

  function reorderStage(event: DragEvent, targetId: string) {
    event.preventDefault();
    const sourceId = event.dataTransfer?.getData("text/stage-id");
    if (!sourceId || sourceId === targetId) return;
    const sourceIndex = stages.findIndex((stage) => stage.id === sourceId);
    const targetIndex = stages.findIndex((stage) => stage.id === targetId);
    if (sourceIndex < 0 || targetIndex < 0) return;
    const next = [...stages];
    const [moved] = next.splice(sourceIndex, 1);
    next.splice(targetIndex, 0, moved);
    stages = next;
  }

  function inputFor(item: OrganizerDraft): OrganizerItemInput {
    return {
      title: item.title,
      folderId: item.folderId,
      stageId: item.stageId,
      request: encodeHttpText(synchronizeHttpContentLength(requestText)),
      response: encodeHttpText(responseText),
      tls: item.tls,
      source: item.source,
      notes: item.notes,
      tags: [...item.tags],
      historyId: item.historyId ?? null,
    };
  }

  function inputFromItem(item: OrganizerItem, folderId = item.folderId): OrganizerItemInput {
    return {
      title: item.title,
      folderId,
      stageId: item.stageId,
      request: item.request,
      response: item.response,
      tls: item.tls,
      source: item.source,
      notes: item.notes,
      tags: [...item.tags],
      historyId: item.historyId ?? null,
    };
  }

  function scheduleSaveDraft() {
    if (!workspaceInitialized || !draft) return;
    bodyCache.delete(draft.id);
    savePending = true;
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => { void saveDraft(); }, 450);
  }

  function cancelPendingSave() {
    clearTimeout(saveTimer);
    saveTimer = undefined;
    savePending = false;
  }

  function applyUpdatedItem(updated: OrganizerItem, saved?: PendingSave) {
    const { request: requestBody, response: responseBody, ...metadata } = updated;
    bundle.items = bundle.items.map((item) => item.id === updated.id ? { ...metadata, request: EMPTY_BYTES, response: EMPTY_BYTES } : item);
    const keep = bodyCache.has(updated.id) || draft?.id === updated.id;
    bodyCache.delete(updated.id);
    if (keep && !destroyed && !hasUnsavedEdits(updated.id)) bodyCache.set(updated.id, updated);
    if (draft?.id !== updated.id) return;
    const { method, host, path, status, createdAt, updatedAt } = metadata;
    draft = saved && savePending
      ? { ...draft, method, host, path, status, createdAt, updatedAt }
      : { ...metadata, tags: [...metadata.tags] };
    if (!saved || requestText === saved.requestText) {
      requestBytes = requestBody;
      requestText = decodeHttpText(requestBody);
    }
    if (!saved || responseText === saved.responseText) {
      responseBytes = responseBody;
      responseText = decodeHttpText(responseBody);
    }
  }

  function saveDraft(): Promise<void> {
    clearTimeout(saveTimer);
    saveTimer = undefined;
    if (!draft || bodiesReleased) {
      savePending = false;
      return saveChain;
    }
    handleTagInput(true, false);
    savePending = false;
    const pending: PendingSave = { id: draft.id, input: inputFor(draft), requestText, responseText };
    bodyCache.delete(pending.id);
    savesInFlight.set(pending.id, (savesInFlight.get(pending.id) ?? 0) + 1);
    let settled = false;
    const settle = () => {
      if (settled) return;
      settled = true;
      const count = (savesInFlight.get(pending.id) ?? 1) - 1;
      if (count > 0) savesInFlight.set(pending.id, count);
      else savesInFlight.delete(pending.id);
    };
    saveChain = saveChain.then(async () => {
      try {
        const updated = await commands.updateOrganizerItem(pending.id, pending.input);
        settle();
        applyUpdatedItem(updated, pending);
        onStatus("Organizer entry saved");
      } catch (reason) {
        settle();
        onError(reason);
      }
    });
    return saveChain;
  }

  export async function flushPendingSave(): Promise<void> {
    if (savePending) void saveDraft();
    await saveChain;
  }

  onDestroy(() => {
    if (savePending) void saveDraft();
    destroyed = true;
    clearTimeout(prefetchTimer);
    holdOpenEntry(null);
    bodyCache.clear();
    bodyCache.dispose();
  });

  $effect(() => {
    if (active) return;
    untrack(() => {
      if (!draft || bodiesReleased) return;
      if (requestText !== decodeHttpText(requestBytes)) requestBytes = encodeHttpText(requestText);
      if (responseText !== decodeHttpText(responseBytes)) responseBytes = encodeHttpText(responseText);
      if (savePending) void saveDraft();
    });
  });

  $effect(() => {
    if (active) {
      untrack(() => {
        if (bodiesReleased && draft) void selectItem(selectedItemId ?? draft.id);
      });
      return;
    }
    const timer = setTimeout(() => void releaseHiddenBodies(), ORGANIZER_BODY_IDLE_MS);
    return () => clearTimeout(timer);
  });

  async function releaseHiddenBodies() {
    await flushPendingSave();
    if (active || destroyed || !draft || savePending || bodiesReleased) return;
    clearTimeout(prefetchTimer);
    holdOpenEntry(null);
    bodyCache.clear();
    requestBytes = EMPTY_BYTES;
    responseBytes = EMPTY_BYTES;
    requestText = "";
    responseText = "";
    bodiesReleased = true;
  }

  async function removeItem() {
    if (!draft) return;
    deleteDialog = { kind: "item", id: draft.id, name: draft.title || `${draft.method} ${draft.path}` };
  }

  async function confirmDelete() {
    const target = deleteDialog;
    if (!target) return;
    deleteDialog = null;
    if (target.kind === "tag") {
      await deleteTag(target.name);
      return;
    }
    if (target.kind === "items") {
      await deleteSelected(target.ids ?? [target.id]);
      return;
    }
    if (target.kind === "folder") {
      const folder = bundle.folders.find((item) => item.id === target.id);
      if (folder) await deleteFolder(folder, true);
      return;
    }
    if (target.kind === "stage") {
      stages = stages.filter((stage) => stage.id !== target.id);
      const affected = bundle.items.filter((item) => item.stageId === target.id);
      try {
        await flushPendingSave();
        const updatedItems = await Promise.all(affected.map(async (item) => {
          const full = await commands.getOrganizerItem(item.id);
          return commands.updateOrganizerItem(item.id, { ...inputFromItem(full), stageId: null });
        }));
        updatedItems.forEach((item) => applyUpdatedItem(item));
        onStatus("Status deleted; entries were cleared");
      } catch (reason) {
        onError(reason);
      }
      return;
    }
    try {
      const index = visibleItems.findIndex((item) => item.id === target.id);
      const remaining = visibleItems.filter((item) => item.id !== target.id);
      if (draft?.id === target.id) cancelPendingSave();
      await commands.deleteOrganizerItem(target.id);
      bodyCache.delete(target.id);
      bundle.items = bundle.items.filter((item) => item.id !== target.id);
      const next = remaining[Math.min(index, remaining.length - 1)];
      if (next) selectItem(next.id);
      else clearDraft();
      onStatus("Organizer entry deleted");
    } catch (reason) {
      onError(reason);
    }
  }

  function createFolder(parentId: string | null = null) {
    folderDialog = { id: null, parentId, name: "" };
  }

  let folderContextMenu = $state<{ x: number; y: number; folder: OrganizerFolder & { depth: number } } | null>(null);
  function openFolderContextMenu(event: MouseEvent, folder: OrganizerFolder & { depth: number }) {
    event.preventDefault();
    folderContextMenu = { x: event.clientX, y: event.clientY, folder };
  }
  function folderContextMenuItems(folder: OrganizerFolder & { depth: number }): ContextMenuItem[] {
    return [
      ...(folder.depth < 3 ? [{ id: "new-nested", label: "New nested folder" }] : []),
      { id: "rename", label: "Rename folder" },
      { id: "delete", label: "Delete folder", danger: true },
    ];
  }
  function handleFolderContextAction(id: string) {
    const folder = folderContextMenu?.folder;
    folderContextMenu = null;
    if (!folder) return;
    if (id === "new-nested") createFolder(folder.id);
    else if (id === "rename") renameFolder(folder);
    else if (id === "delete") requestDeleteFolder(folder);
  }

  function renameFolder(folder: OrganizerFolder) {
    folderDialog = { id: folder.id, parentId: folder.parentId, name: folder.name };
  }

  async function submitFolder() {
    if (!folderDialog?.name.trim()) return;
    const editing = Boolean(folderDialog.id);
    try {
      const folder = folderDialog.id
        ? await commands.updateOrganizerFolder(
            folderDialog.id,
            folderDialog.name.trim(),
            folderDialog.parentId,
          )
        : await commands.createOrganizerFolder(
            folderDialog.name.trim(),
            folderDialog.parentId,
          );
      bundle.folders = editing
        ? bundle.folders.map((item) => item.id === folder.id ? folder : item)
        : [...bundle.folders, folder];
      selectedFolderId = folder.id;
      folderDialog = null;
      onStatus(editing ? "Folder renamed" : "Folder created");
    } catch (reason) {
      onError(reason);
    }
  }

  function requestDeleteFolder(folder: OrganizerFolder) {
    deleteDialog = { kind: "folder", id: folder.id, name: folder.name };
  }

  async function deleteFolder(folder: OrganizerFolder, confirmed = false) {
    if (!confirmed) {
      requestDeleteFolder(folder);
      return;
    }
    try {
      const removed = new Set([folder.id, ...folderDescendants(folder.id, bundle.folders)]);
      await commands.deleteOrganizerFolder(folder.id);
      bundle.folders = bundle.folders.filter((item) => !removed.has(item.id));
      bundle.items = bundle.items.map((item) => item.folderId && removed.has(item.folderId)
        ? { ...item, folderId: null }
        : item);
      dropStaleBodies();
      if (removed.has(String(selectedFolderId))) selectedFolderId = "all";
      if (draft?.folderId && removed.has(draft.folderId)) draft.folderId = null;
      onStatus("Folder deleted; entries moved to Unfiled");
    } catch (reason) {
      onError(reason);
    }
  }

  async function moveItem(itemId: string, folderId: string | null) {
    const item = bundle.items.find((candidate) => candidate.id === itemId);
    if (!item || item.folderId === folderId) return;
    try {
      if (draft?.id === item.id) await flushPendingSave();
      const full = await commands.getOrganizerItem(item.id);
      const updated = await commands.updateOrganizerItem(item.id, {
        ...inputFromItem(full, folderId),
      });
      applyUpdatedItem(updated);
      if (draft?.id === updated.id) void selectItem(updated.id);
      onStatus(`Moved to ${folderName(folderId)}`);
    } catch (reason) {
      onError(reason);
    }
  }

  function beginDrag(event: DragEvent, id: string) {
    event.dataTransfer?.setData("text/plain", id);
    if (event.dataTransfer) event.dataTransfer.effectAllowed = "move";
  }

  function acceptDrop(event: DragEvent, folderId: string | null) {
    event.preventDefault();
    const id = event.dataTransfer?.getData("text/plain");
    if (id) void moveItem(id, folderId);
  }

  const specRequestTotal = $derived(specEntries.reduce((total, entry) => total + entry.draft.requestCount, 0));
  const specCanImport = $derived(specEntries.length > 0 && specEntries.every((entry) => entry.folderName.trim() && isImportableBaseUrl(entry.baseUrl) && entry.draft.requestCount > 0));
  const specFolderPreviews = $derived.by(() => {
    const taken: { name: string; parentId: string | null }[] = bundle.folders.map((folder) => ({ name: folder.name, parentId: folder.parentId }));
    return specEntries.map((entry) => {
      const name = uniqueRootFolderName(entry.folderName, taken);
      taken.push({ name, parentId: null });
      return name;
    });
  });

  async function importJson() {
    try {
      const count = await commands.importOrganizerJson();
      if (count === null) return;
      await load();
      onStatus(`Imported ${count} organizer ${count === 1 ? "entry" : "entries"}`);
    } catch (reason) {
      onError(reason);
    }
  }

  async function exportJson() {
    try {
      const path = await commands.exportOrganizerJson();
      if (path) onStatus(`Organizer JSON exported to ${path}`);
    } catch (reason) {
      onError(reason);
    }
  }

  export function handleShortcut(action: string): boolean {
    if (action === "transient.close") {
      if (specDialog) {
        if (!specBusy) specDialog = null;
        return true;
      }
      if (deleteDialog) {
        deleteDialog = null;
        return true;
      }
      if (stageDialog) {
        stageDialog = null;
        return true;
      }
      if (tagDialog) {
        tagDialog = null;
        return true;
      }
      if (folderDialog) {
        folderDialog = null;
        return true;
      }
      if (itemContextMenu) {
        itemContextMenu = null;
        return true;
      }
      if (selectionMode) {
        exitSelectionMode();
        return true;
      }
      return false;
    }
    if (action === "organizer.selectPrevious" || action === "organizer.selectNext") {
      if (!visibleItems.length) return false;
      const currentIndex = visibleItems.findIndex((item) => item.id === selectedItemId);
      const offset = action.endsWith("Previous") ? -1 : 1;
      const nextIndex = currentIndex < 0
        ? 0
        : Math.max(0, Math.min(visibleItems.length - 1, currentIndex + offset));
      selectItem(visibleItems[nextIndex].id);
      return true;
    }
    if (action === "organizer.openSelected") return Boolean(draft);
    if (action === "organizer.deleteSelected") {
      if (selectionMode && selectedIds.length) {
        requestDeleteSelected();
        return true;
      }
      if (!draft) return false;
      void removeItem();
      return true;
    }
    if (action === "organizer.createFolder") {
      createFolder(null);
      return true;
    }
    if (action === "organizer.export") {
      if (!bundle.items.length) return false;
      void exportJson();
      return true;
    }
    if (action === "organizer.import") {
      void importJson();
      return true;
    }
    if (!draft || bodiesReleased) return false;
    const request = encodeHttpText(synchronizeHttpContentLength(requestText));
    if (action === "transfer.organizer.replay") {
      onSendReplay(request, draft.tls);
      return true;
    }
    if (action === "transfer.organizer.fuzz") {
      onSendFuzz(request, draft.tls);
      return true;
    }
    if (action === "transfer.organizer.decoder") {
      if (!onSendDecoder) return false;
      onSendDecoder(decodeHttpText(request));
      return true;
    }
    if (action === "transfer.organizer.organizer") {
      void commands.createOrganizerItem(inputFor(draft)).then(() => load()).catch(onError);
      return true;
    }
    return false;
  }

  function openSpecImport(): void {
    specDialog = "source";
    specUrl = "";
    specFiles = [];
    specError = "";
    specBusy = false;
    specEntries = [];
  }

  function specFailure(reason: unknown): string {
    if (reason instanceof Error && reason.message) return reason.message;
    if (typeof reason === "string" && reason) return reason;
    return "Could not import the spec.";
  }

  function formatFileSize(bytes: number): string {
    if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`;
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }

  function updateSpecUrl(value: string): void {
    specUrl = value;
    if (value.trim()) specFiles = [];
  }

  async function readSpecFiles(files: File[]): Promise<void> {
    if (files.length === 0) return;
    const oversized = files.find((file) => file.size > 8 * 1024 * 1024);
    if (oversized) {
      specError = `${oversized.name} is larger than 8 MB.`;
      return;
    }
    specError = "";
    specFiles = await Promise.all(files.map(async (file) => ({ name: file.name, text: await file.text(), size: file.size })));
    specUrl = "";
  }

  async function onSpecFile(event: Event): Promise<void> {
    const input = event.currentTarget;
    if (!(input instanceof HTMLInputElement)) return;
    const files = Array.from(input.files ?? []);
    input.value = "";
    await readSpecFiles(files);
  }

  async function onSpecDrop(event: DragEvent): Promise<void> {
    event.preventDefault();
    await readSpecFiles(Array.from(event.dataTransfer?.files ?? []));
  }

  async function continueSpecImport(): Promise<void> {
    if (specBusy) return;
    specError = "";
    specBusy = true;
    let sources = specFiles;
    let currentName = "";
    try {
      if (sources.length === 0) {
        const url = specUrl.trim();
        if (!url) {
          specError = "Paste a URL or choose a file.";
          return;
        }
        const text = await commands.fetchSpecDocument(url);
        sources = [{ name: url, text, size: text.length }];
      }
      const entries: SpecImportEntry[] = [];
      for (const source of sources) {
        currentName = source.name;
        const draft = parseSpecDocument(source.text);
        entries.push({
          fileName: source.name,
          draft,
          folderName: draft.folderName,
          baseUrl: draft.baseUrl,
          serverIndex: 0,
          variables: (draft.kind === "postman" ? draft.variables : draft.servers[0]?.variables ?? []).map((variable) => ({ ...variable })),
        });
      }
      specEntries = entries;
      specDialog = "confirm";
    } catch (reason) {
      const message = specFailure(reason);
      specError = sources.length > 1 && currentName ? `${currentName}: ${message}` : message;
    } finally {
      specBusy = false;
    }
  }

  function chooseSpecServer(entryIndex: number, serverIndex: number): void {
    const entry = specEntries[entryIndex];
    const server = entry?.draft.servers[serverIndex];
    if (!entry || !server) return;
    specEntries[entryIndex] = {
      ...entry,
      serverIndex,
      variables: server.variables.map((variable) => ({ ...variable })),
      baseUrl: server.url,
    };
  }

  function updateSpecVariable(entryIndex: number, variableIndex: number, value: string): void {
    const entry = specEntries[entryIndex];
    if (!entry) return;
    const variables = entry.variables.map((variable, itemIndex) => itemIndex === variableIndex ? { ...variable, value } : variable);
    let baseUrl = entry.baseUrl;
    if (entry.draft.kind === "openapi") {
      const server = entry.draft.servers[entry.serverIndex];
      if (server?.template) baseUrl = fillServerTemplate(server.template, variables);
    }
    specEntries[entryIndex] = { ...entry, variables, baseUrl };
  }

  async function submitSpecImport(): Promise<void> {
    if (specEntries.length === 0 || specBusy) return;
    specError = "";
    specBusy = true;
    try {
      const folders: OrganizerBundle["folders"] = [];
      const items: OrganizerBundle["items"] = [];
      for (const entry of specEntries) {
        const imported = buildSpecImportBundle(entry.draft, {
          folderName: entry.folderName,
          baseUrl: entry.baseUrl,
          variables: entry.variables,
        }, [...bundle.folders, ...folders]);
        folders.push(...imported.folders);
        items.push(...imported.items);
      }
      const savedName = folders.find((folder) => folder.parentId === null)?.name ?? "";
      const count = await commands.importOrganizer({ version: 1, folders, items });
      specDialog = null;
      await load();
      const folder = bundle.folders.find((item) => item.parentId === null && item.name === savedName);
      if (folder) selectedFolderId = folder.id;
      const folderCount = specEntries.length;
      const where = folderCount === 1 ? savedName : `${folderCount} folders`;
      onStatus(`Imported ${count} ${count === 1 ? "request" : "requests"} into ${where}`);
    } catch (reason) {
      specError = specFailure(reason);
    } finally {
      specBusy = false;
    }
  }
</script>

<section class="organizer" aria-label="Organizer">
  <header class="organizer-header">
    <div>
      <span>{bundle.items.length} saved {bundle.items.length === 1 ? "entry" : "entries"}</span>
      <select bind:value={sort} aria-label="Sort organizer">
        <option value="updated">Recently updated</option>
        <option value="created">Recently added</option>
        <option value="title">Title</option>
        <option value="host">Host</option>
      </select>
    </div>
    <div class="organizer-actions">
      <label class="search"><span aria-hidden="true">⌕</span><input bind:value={query} placeholder="Search requests, responses, notes, tags…" aria-label="Search organizer" /></label>
      <button class="text-button ghost" onclick={() => createFolder(null)}>+ Folder</button>
      <button class="text-button ghost" onclick={() => void exportJson()} disabled={!bundle.items.length}>Export JSON</button>
      <button class="text-button ghost" onclick={() => void importJson()}>Import JSON</button>
      <button class="text-button ghost" onclick={openSpecImport}>Import Spec</button>
    </div>
  </header>

  <div class="organizer-body">
    <aside class="folder-pane">
      <div class="pane-label"><span>Folders</span><button data-tooltip="New top-level folder" aria-label="New top-level folder" onclick={() => createFolder(null)}>+</button></div>
      <div class="folder-list">
        <button class:active={selectedFolderId === "all"} onclick={() => (selectedFolderId = "all")}>
          <span class="folder-icon">▤</span><span>All entries</span><small>{bundle.items.length}</small>
        </button>
        <button
          class:active={selectedFolderId === "unfiled"}
          ondragover={(event) => event.preventDefault()}
          ondrop={(event) => acceptDrop(event, null)}
          onclick={() => (selectedFolderId = "unfiled")}
        >
          <span class="folder-icon">◇</span><span>Unfiled</span><small>{bundle.items.filter((item) => !item.folderId).length}</small>
        </button>
        {#each visibleFolders as folder (folder.id)}
          <div class="folder-row" style={`--depth:${folder.depth}`} oncontextmenu={(event) => openFolderContextMenu(event, folder)} role="presentation">
            <button
              class="folder-name"
              class:active={selectedFolderId === folder.id}
              ondragover={(event) => event.preventDefault()}
              ondrop={(event) => acceptDrop(event, folder.id)}
              onclick={() => {
                selectedFolderId = folder.id;
                if (hasChildFolders(folder.id)) toggleFolderCollapsed(folder.id);
              }}
            >
              <span class="folder-icon" aria-hidden="true">{#if hasChildFolders(folder.id)}<svg class="folder-chevron" class:collapsed={collapsedFolderIds.includes(folder.id)} viewBox="0 0 16 16"><path d="M4 6l4 4 4-4"></path></svg>{:else}▱{/if}</span><span data-tooltip={folder.name}>{folder.name}</span><small>{folderCount(folder.id)}</small>
            </button>
          </div>
        {/each}
      </div>
      <div class="pane-label tags-label"><span>Tags</span><button data-tooltip="Define project tag" aria-label="Define project tag" onclick={createTag}>+</button></div>
      <div class="tag-list">
        {#each allTags as tag}
          <div class:active={selectedTag === tag} class="tag-list-row">
            <button class="tag-filter" type="button" onclick={() => (selectedTag = selectedTag === tag ? "" : tag)}><span>{tag}</span><small>{bundle.items.filter((item) => item.tags.some((itemTag) => itemTag.toLocaleLowerCase() === tag.toLocaleLowerCase())).length}</small></button>
            <input class="tag-color" type="color" value={tagColor(tag)} aria-label={`Change ${tag} color`} onchange={(event) => updateTagColor(tag, event.currentTarget.value)} />
            <button class="stage-edit stage-delete" type="button" data-tooltip={`Delete ${tag}`} aria-label={`Delete tag ${tag}`} onclick={() => requestDeleteTag(tag)}>×</button>
          </div>
        {:else}
          <p>Tags added to entries appear here.</p>
        {/each}
      </div>
      <div class="pane-label stages-label"><span>Statuses</span><button data-tooltip="New status" aria-label="New status" onclick={createStage}>+</button></div>
      <div class="stage-list">
        {#each stages as stage (stage.id)}
          <div class="stage-row" role="listitem" draggable="true" ondragstart={(event) => beginStageDrag(event, stage.id)} ondragover={(event) => event.preventDefault()} ondrop={(event) => reorderStage(event, stage.id)}>
            <span class="stage-drag" aria-hidden="true">⋮⋮</span>
            <span class="stage-dot" style={`background:${stage.color}`} aria-hidden="true"></span>
            <span class="stage-name" data-tooltip={stage.name}>{stage.name}</span>
            <small>{bundle.items.filter((item) => item.stageId === stage.id).length}</small>
            <button class="stage-edit" type="button" data-tooltip={`Edit ${stage.name}`} aria-label={`Edit ${stage.name}`} onclick={() => editStage(stage)}>✎</button>
            <button class="stage-edit stage-delete" type="button" data-tooltip={`Delete ${stage.name}`} aria-label={`Delete ${stage.name}`} onclick={() => requestDeleteStage(stage)}>×</button>
          </div>
        {:else}
          <p>Statuses can organize progress.</p>
        {/each}
      </div>
    </aside>

    <section class="item-pane" aria-label="Saved entries">
      <div class="pane-label item-pane-label" class:selecting={selectionMode}>
        {#if selectionMode}
          <span class="selection-count" aria-live="polite">{selectedIds.length} selected</span>
          <div class="pane-tools">
            <button type="button" class:on={allVisibleSelected} aria-label={allVisibleSelected ? "Deselect all in view" : "Select all in view"} data-tooltip={allVisibleSelected ? "Deselect all" : "Select all"} disabled={!visibleItems.length} onclick={toggleSelectAllVisible}>
              <svg viewBox="0 0 24 24" aria-hidden="true"><rect x="4" y="4" width="16" height="16" rx="3"/>{#if allVisibleSelected}<path d="M8 12h8"/>{:else}<path d="M8 12.5l2.7 2.7L16.5 9"/>{/if}</svg>
            </button>
            {#if onAddToFlow}
              <button type="button" aria-label={selectedIds.length === 1 ? "Add selected request to flow" : `Add ${selectedIds.length} selected requests to flow`} data-tooltip="Add to flow" disabled={!selectedIds.length} onclick={() => addEntriesToFlow(selectedIds)}>
                <svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="6" cy="6" r="2.5"/><circle cx="6" cy="18" r="2.5"/><path d="M6 8.5v7M8.5 6H14a3 3 0 0 1 3 3v2M17 15v6M14 18h6"/></svg>
              </button>
            {/if}
            <button class="delete-button" type="button" aria-label="Delete selected entries" data-tooltip="Delete selected" disabled={!selectedIds.length} onclick={requestDeleteSelected}>
              <RecycleBinIcon size={14} />
            </button>
            <button type="button" aria-label="Exit multi-select" data-tooltip="Done" onclick={exitSelectionMode}>
              <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M7 7l10 10M17 7L7 17"/></svg>
            </button>
          </div>
        {:else}
          <span>{selectedTag ? `#${selectedTag}` : selectedFolderId === "all" ? "All entries" : selectedFolderId === "unfiled" ? "Unfiled" : folderName(selectedFolderId)}</span>
          <div class="pane-tools">
            <small>{visibleItems.length}</small>
            <button type="button" aria-label="Select multiple entries" data-tooltip="Select multiple" disabled={!visibleItems.length} onclick={() => enterSelectionMode()}>
              <svg viewBox="0 0 24 24" aria-hidden="true"><rect x="3.5" y="4.5" width="6" height="6" rx="1.5"/><path d="M5 7.6l1.2 1.2L8.2 6.6M13 7.5h7.5M13 16.5h7.5"/><rect x="3.5" y="13.5" width="6" height="6" rx="1.5"/></svg>
            </button>
          </div>
        {/if}
      </div>
      <div class="item-list" bind:this={itemViewport} onscroll={onItemScroll}>
        <button class="item-row item-row-probe" type="button" tabindex="-1" aria-hidden="true" inert bind:this={itemRowProbe}>
          <span class="method">GET</span>
          <span class="item-main"><strong>Probe</strong><small>example.test/</small><span class="item-labels"><span class="item-tags"><i>tag</i></span></span></span>
          <span class="item-meta"><strong>200</strong><small>Jan 1</small></span>
        </button>
        {#if visibleItems.length}
          <div class="item-spacer" style={`height:${visibleItems.length * itemRowHeight}px`}>
            <div class="item-window" style={`transform:translateY(${itemWindowStart * itemRowHeight}px)`}>
              {#each itemWindow as item (item.id)}
                <button
                  class="item-row"
                  class:active={selectedItemId === item.id}
                  class:selecting={selectionMode}
                  class:picked={selectionMode && selectedIdSet.has(item.id)}
                  style={`height:${itemRowHeight}px`}
                  draggable="true"
                  aria-pressed={selectionMode ? selectedIdSet.has(item.id) : undefined}
                  ondragstart={(event) => beginDrag(event, item.id)}
                  onfocus={() => selectItem(item.id)}
                  onmousedown={(event) => { if (event.shiftKey) event.preventDefault(); }}
                  onclick={(event) => onItemClick(event, item.id)}
                  oncontextmenu={(event) => openItemContextMenu(event, item.id)}
                >
                  {#if selectionMode}
                    <span class="pick-mark" aria-hidden="true">{#if selectedIdSet.has(item.id)}{selectedIds.indexOf(item.id) + 1}{/if}</span>
                  {/if}
                  <span class={`method method-${item.method.toLocaleLowerCase()}`}>{item.method}</span>
                  <span class="item-main">
                    <strong data-tooltip={item.title}>{item.title || "Untitled request"}</strong>
                    <small data-tooltip={`${item.host}${item.path}`}>{item.host || "Unknown host"}{item.path}</small>
                    <span class="item-labels">
                      {#if item.stageId && stageFor(item.stageId)}<i class="item-stage" style={`--stage-color:${stageFor(item.stageId)?.color}`}>{stageFor(item.stageId)?.name}</i>{/if}
                      {#if item.tags.length}<span class="item-tags">{#each item.tags.slice(0, 3) as tag}<i style={`--tag-color:${tagColor(tag)}`}>{tag}</i>{/each}</span>{/if}
                    </span>
                  </span>
                  <span class="item-meta">
                    {#if item.status}<strong class:error={item.status >= 400}>{item.status}</strong>{/if}
                    <small>{formatDate(item.updatedAt)}</small>
                  </span>
                </button>
              {/each}
            </div>
          </div>
        {:else}
          <div class="empty-list">
            <span aria-hidden="true">▤</span>
            <strong>{loading ? "Loading organizer…" : "No saved entries here"}</strong>
            <small>Use the disk button beside a request to save a snapshot.</small>
          </div>
        {/if}
      </div>
    </section>

    <section class:empty={!draft} class="detail-pane" aria-label="Organizer entry editor">
      {#if draft}
        <div class="detail-toolbar">
          <div class="entry-title-row">
            <span class={`method method-${draft.method.toLocaleLowerCase()}`}>{draft.method || "REQUEST"}</span>
            <input class="title-input" bind:value={draft.title} oninput={scheduleSaveDraft} aria-label="Entry title" placeholder="Optional title" />
            {#if draft.stageId && stageFor(draft.stageId)}<span class="detail-stage" style={`--stage-color:${stageFor(draft.stageId)?.color}`}>{stageFor(draft.stageId)?.name}</span>{/if}
          </div>
          <label><span>Folder</span>
            <select bind:value={draft.folderId} onchange={scheduleSaveDraft}>
              <option value={null}>Unfiled</option>
              {#each flatFolders as folder}<option value={folder.id}>{"\u00a0\u00a0".repeat(folder.depth)}{folder.name}</option>{/each}
            </select>
          </label>
          <label><span>Target</span>
            <select bind:value={draft.tls} onchange={scheduleSaveDraft}>
              <option value={true}>HTTPS</option><option value={false}>HTTP</option>
            </select>
          </label>
          <select class="stage-select" bind:value={draft.stageId} onchange={scheduleSaveDraft} aria-label="Entry status">
            <option value={null}>No status</option>
            {#each stages as stage}<option value={stage.id}>{stage.name}</option>{/each}
          </select>
          <button class="organizer-icon-action" type="button" aria-label="Send to Replay" data-tooltip="To Replay" onclick={() => onSendReplay(encodeHttpText(synchronizeHttpContentLength(requestText)), draft?.tls ?? true)}>
            <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 5h11v14H4zM8 9h10M14 5l4 4-4 4M7 13h5"/></svg>
          </button>
          <button class="organizer-icon-action" type="button" aria-label="Send to Fuzz" data-tooltip="To Fuzz" onclick={() => onSendFuzz(encodeHttpText(synchronizeHttpContentLength(requestText)), draft?.tls ?? true)}>
            <svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="6"/><path d="M12 3v3M12 18v3M3 12h3M18 12h3M12 10v4M10 12h4"/></svg>
          </button>
          <button class="organizer-icon-action delete-button" type="button" aria-label="Delete entry" data-tooltip="Delete entry" onclick={removeItem}>
            <RecycleBinIcon size={16} />
          </button>
        </div>
        <div class="detail-meta">
          <label class="tag-editor"><span>Tags</span>
            <div class="tag-input-wrap">
              <div class="tag-pills">
                {#each draft.tags as tag (tag.toLocaleLowerCase())}
                  <button class="tag-pill" type="button" style={`--tag-color:${tagColor(tag)}`} onclick={() => removeTag(tag)} data-tooltip={`Remove ${tag}`}><span>{tag}</span><b aria-hidden="true">×</b></button>
                {/each}
                <input list="organizer-tag-options" bind:value={tagText} oninput={() => handleTagInput()} onblur={() => handleTagInput(true)} placeholder={draft.tags.length ? "Add tag…" : "auth, checkout, regression"} aria-label="Add tags" />
              </div>
              <datalist id="organizer-tag-options">{#each allTags as tag}<option value={`${tag},`}>{tag}</option>{/each}</datalist>
            </div>
          </label>
          <label class="notes"><span>Notes</span><textarea bind:value={draft.notes} oninput={scheduleSaveDraft} placeholder="Why this request matters, observations, follow-up ideas…"></textarea></label>
        </div>
        <div class="message-grid">
          {#if active && !bodiesReleased}
          {#key selectedItemId}
          <MessageViewer
            title="Request"
            kind="request"
            raw={requestBytes}
            metadata={draft.host}
            editable
            onTextChange={(value) => { requestText = value; scheduleSaveDraft(); }}
            onSendReplay={(raw) => onSendReplay(raw, draft?.tls ?? true)}
            onSendFuzz={(raw) => onSendFuzz(raw, draft?.tls ?? true)}
            onSendDecoder={onSendDecoder}
            contextActions={requestContextActions}
            onContextAction={(id, payload) => handleRequestContextAction(id, payload.raw)}
          />
          <MessageViewer
            title="Response"
            kind="response"
            raw={responseBytes}
            metadata={draft.status ? `HTTP ${draft.status}` : "No response saved"}
            editable
            onTextChange={(value) => { responseText = value; scheduleSaveDraft(); }}
            onSendDecoder={onSendDecoder}
          />
          {/key}
          {/if}
        </div>
      {:else}
        <div class="empty-detail">
          <span aria-hidden="true">▤</span>
          <strong>Select a saved entry</strong>
          <small>Edit the request, response, notes, tags, title, status, and folder here.</small>
        </div>
      {/if}
    </section>
  </div>
</section>

{#if folderDialog}
  <div class="organizer-modal-backdrop" role="presentation" onclick={(event) => { if (event.target === event.currentTarget) folderDialog = null; }}>
    <form class="folder-dialog" onsubmit={(event) => { event.preventDefault(); void submitFolder(); }}>
      <p>{folderDialog.id ? "EDIT FOLDER" : "NEW FOLDER"}</p>
      <h2>{folderDialog.id ? "Rename folder" : folderDialog.parentId ? "Create nested folder" : "Create folder"}</h2>
      {#if folderDialog.parentId}<span>Inside {folderName(folderDialog.parentId)}</span>{/if}
      <label>
        <span>Folder name</span>
        <input bind:value={folderDialog.name} maxlength="120" placeholder="e.g. Authentication" />
      </label>
      <div>
        <button class="text-button" type="button" onclick={() => (folderDialog = null)}>Cancel</button>
        <button class="text-button confirm-folder" type="submit" disabled={!folderDialog.name.trim()}>{folderDialog.id ? "Save" : "Create folder"}</button>
      </div>
    </form>
  </div>
{/if}

{#if tagDialog}
  <div class="organizer-modal-backdrop" role="presentation" onclick={(event) => { if (event.target === event.currentTarget) tagDialog = null; }}>
    <form class="folder-dialog stage-dialog" onsubmit={(event) => { event.preventDefault(); submitTag(); }}>
      <p>PROJECT TAG</p>
      <h2>Define tag</h2>
      <label><span>Tag name</span><input bind:value={tagDialog.name} maxlength="60" placeholder="e.g. authentication" /></label>
      <label><span>Tag color</span><input class="stage-color-input" type="color" bind:value={tagDialog.color} /></label>
      <div><button class="text-button" type="button" onclick={() => (tagDialog = null)}>Cancel</button><button class="text-button confirm-folder" type="submit" disabled={!tagDialog.name.trim()}>Add tag</button></div>
    </form>
  </div>
{/if}

{#if itemContextMenu}
  <ContextMenu
    x={itemContextMenu.x}
    y={itemContextMenu.y}
    items={itemContextMenuItems(itemContextMenu.id)}
    onAction={handleItemContextAction}
    onClose={() => (itemContextMenu = null)}
    ariaLabel={selectionMode ? "Selected entry actions" : "Entry actions"}
    heading={selectionMode ? `${selectedIds.length} selected` : ""}
  />
{/if}

{#if folderContextMenu}
  <ContextMenu
    x={folderContextMenu.x}
    y={folderContextMenu.y}
    items={folderContextMenuItems(folderContextMenu.folder)}
    onAction={handleFolderContextAction}
    onClose={() => (folderContextMenu = null)}
    ariaLabel="Folder actions"
  />
{/if}

{#if stageDialog}
  <div class="organizer-modal-backdrop" role="presentation" onclick={(event) => { if (event.target === event.currentTarget) stageDialog = null; }}>
    <form class="folder-dialog stage-dialog" onsubmit={(event) => { event.preventDefault(); submitStage(); }}>
      <p>{stageDialog.id ? "EDIT STATUS" : "NEW STATUS"}</p>
      <h2>{stageDialog.id ? "Edit status" : "Create status"}</h2>
      <label><span>Status name</span><input bind:value={stageDialog.name} maxlength="80" placeholder="e.g. Needs review" /></label>
      <label><span>Status color</span><input class="stage-color-input" type="color" bind:value={stageDialog.color} /></label>
      <div><button class="text-button" type="button" onclick={() => (stageDialog = null)}>Cancel</button><button class="text-button confirm-folder" type="submit" disabled={!stageDialog.name.trim()}>{stageDialog.id ? "Save" : "Create status"}</button></div>
    </form>
  </div>
{/if}

{#if deleteDialog}
  <div class="organizer-modal-backdrop" role="presentation" onclick={(event) => { if (event.target === event.currentTarget) deleteDialog = null; }}>
    <div class="folder-dialog delete-dialog" role="dialog" aria-modal="true" aria-labelledby="organizer-delete-title">
      <p>CONFIRM DELETE</p>
      <h2 id="organizer-delete-title">Delete {deleteDialog.kind === "folder" ? "folder" : deleteDialog.kind === "stage" ? "status" : deleteDialog.kind === "tag" ? "tag" : deleteDialog.kind === "items" && (deleteDialog.ids?.length ?? 0) > 1 ? `${deleteDialog.ids?.length} entries` : "entry"}?</h2>
      <span>{deleteDialog.kind === "tag" ? `“${deleteDialog.name}” will be removed from the project and from every entry that has it.` : deleteDialog.kind === "items" && (deleteDialog.ids?.length ?? 0) > 1 ? `The ${deleteDialog.ids?.length} selected entries will be permanently removed from this project.` : deleteDialog.kind === "folder" ? `“${deleteDialog.name}” and its nested folders will be removed. Saved entries will move to Unfiled.` : deleteDialog.kind === "stage" ? `“${deleteDialog.name}” will be removed and cleared from saved entries.` : `“${deleteDialog.name}” will be permanently removed from this project.`}</span>
      <div><button class="text-button" type="button" onclick={() => (deleteDialog = null)}>Cancel</button><button class="text-button delete-confirm" type="button" onclick={() => void confirmDelete()}>Delete</button></div>
    </div>
  </div>
{/if}

{#if specDialog}
  <div
    class="organizer-modal-backdrop"
    role="presentation"
    onclick={(event) => { if (!specBusy && event.target === event.currentTarget) specDialog = null; }}
    ondragover={(event) => event.preventDefault()}
    ondrop={(event) => { if (specDialog === "source") void onSpecDrop(event); }}
  >
    {#if specDialog === "source"}
      <div class="spec-dialog-shell" role="dialog" aria-modal="true" aria-labelledby="spec-import-title">
      <form class="folder-dialog spec-dialog" onsubmit={(event) => { event.preventDefault(); void continueSpecImport(); }}>
        <p>IMPORT SPEC</p>
        <h2 id="spec-import-title">Import API specs</h2>
        <span>Paste an OpenAPI or Swagger URL, or choose one or more spec files.</span>
        <label>
          <span>URL</span>
          <input value={specUrl} placeholder="https://example.com/openapi.yaml" oninput={(event) => updateSpecUrl(event.currentTarget.value)} />
        </label>
        <div class="spec-divider"><span>or</span></div>
        <button class="spec-dropzone" type="button" onclick={() => specFileInput?.click()}>
          <strong>Choose File(s)</strong>
          <small>OpenAPI, Swagger, or Postman · JSON or YAML · up to 8 MB each · or drop them here</small>
        </button>
        <input bind:this={specFileInput} class="spec-file-input" type="file" multiple accept=".json,.yaml,.yml,application/json,application/yaml,text/yaml" onchange={(event) => void onSpecFile(event)} />
        {#if specFiles.length}
          <ul class="spec-file-list">
            {#each specFiles as file, index (index)}
              <li><span>{file.name}</span><small>{formatFileSize(file.size)}</small></li>
            {/each}
          </ul>
        {/if}
        {#if specError}<p class="spec-error">{specError}</p>{/if}
        <div>
          <button class="text-button" type="button" onclick={() => (specDialog = null)} disabled={specBusy}>Cancel</button>
          <button class="text-button confirm-folder" type="submit" disabled={specBusy}>{specBusy ? "Reading…" : "Continue"}</button>
        </div>
      </form>
      </div>
    {:else if specEntries.length > 0}
      <div class="spec-dialog-shell" role="dialog" aria-modal="true" aria-labelledby="spec-confirm-title">
      <form class="folder-dialog spec-dialog" onsubmit={(event) => { event.preventDefault(); void submitSpecImport(); }}>
        <p>CONFIRM IMPORT</p>
        <h2 id="spec-confirm-title">{specEntries.length === 1 ? specEntries[0].draft.formatLabel : `${specEntries.length} API specs`}</h2>
        {#each specEntries as entry, entryIndex (entryIndex)}
          <section class="spec-entry">
            {#if specEntries.length > 1}
              <div class="spec-entry-head">
                <span class="spec-entry-title" title={entry.fileName}>{entry.fileName}</span>
                <span class="spec-badge">{entry.draft.formatLabel}</span>
              </div>
            {/if}
            <span>{entry.draft.requestCount} {entry.draft.requestCount === 1 ? "request" : "requests"} go into “{specFolderPreviews[entryIndex]}”. {entry.draft.kind === "postman" ? "Collection folders become subfolders." : "Tags become subfolders."} Every request is tagged {entry.draft.kind === "postman" ? "postman-import" : "swagger-import"}.</span>
            <label>
              <span>Folder name</span>
              <input bind:value={specEntries[entryIndex].folderName} maxlength="120" />
            </label>
            {#if entry.folderName.trim() && specFolderPreviews[entryIndex] !== entry.folderName.trim()}<span>Saved as {specFolderPreviews[entryIndex]} because that folder already exists.</span>{/if}
            {#if entry.draft.servers.length > 1}
              <label>
                <span>Server</span>
                <select value={entry.serverIndex} onchange={(event) => chooseSpecServer(entryIndex, Number(event.currentTarget.value))}>
                  {#each entry.draft.servers as server, index (server.template + index)}
                    <option value={index}>{server.label}</option>
                  {/each}
                </select>
              </label>
            {/if}
            <label>
              <span>Base URL</span>
              <input bind:value={specEntries[entryIndex].baseUrl} spellcheck="false" placeholder="https://api.example.com/v1" />
            </label>
            {#each entry.variables as variable, index (variable.name)}
              <label>
                <span>{variable.name}</span>
                <input value={variable.value} spellcheck="false" oninput={(event) => updateSpecVariable(entryIndex, index, event.currentTarget.value)} />
                {#if variable.hint}<small>{variable.hint}</small>{/if}
              </label>
            {/each}
            {#if entry.draft.warnings.length}
              <ul class="spec-warnings">
                {#each entry.draft.warnings as warning (warning)}
                  <li>{warning}</li>
                {/each}
              </ul>
            {/if}
          </section>
        {/each}
        {#if specError}<p class="spec-error">{specError}</p>{/if}
        <div>
          <button class="text-button" type="button" onclick={() => { specDialog = "source"; specError = ""; }} disabled={specBusy}>Back</button>
          <button class="text-button confirm-folder" type="submit" disabled={specBusy || !specCanImport}>{specBusy ? "Importing…" : `Import ${specRequestTotal}`}</button>
        </div>
      </form>
      </div>
    {/if}
  </div>
{/if}

<style>
  .organizer { display: grid; grid-template-rows: 48px minmax(0, 1fr); height: 100%; min-height: 0; padding: 4px; color: var(--text); overflow: hidden; }
  .organizer-header { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 0 8px 0 11px; border: 1px solid var(--border); border-radius: 3px 3px 0 0; background: var(--surface); }
  .organizer-header > div:first-child { display: flex; align-items: baseline; gap: 9px; min-width: 0; }
  .organizer-header span { color: var(--muted); font-size: var(--font-size-compact); }
  .organizer-actions { display: flex; align-items: center; gap: 4px; min-width: 0; }
  .organizer button, .organizer select, .organizer input, .organizer textarea { font: inherit; }
  .organizer button, .organizer select { min-height: 27px; border: 1px solid var(--border-strong); border-radius: 3px; color: var(--text); background: var(--surface-2); cursor: pointer; }
  .organizer button { padding: 0 8px; }
  .organizer button:disabled { opacity: .45; cursor: default; }
  .organizer button:hover:not(:disabled) { border-color: var(--accent); background: var(--surface-3); }
  .organizer input, .organizer textarea { min-width: 0; color: var(--text); border: 1px solid var(--border-strong); border-radius: 3px; background: var(--input); }
  .search { position: relative; width: min(330px, 25vw); }
  .search span { position: absolute; left: 8px; top: 6px; font-size: var(--font-size-body); }
  .search input { width: 100%; height: 29px; padding: 0 8px 0 26px; font-size: var(--font-size-compact); }
  .organizer-header select { margin-left: 10px; height: 29px; padding: 0 6px; font-size: var(--font-size-compact); }
  .organizer-body { display: grid; grid-template-columns: minmax(168px, 200px) minmax(220px, 300px) minmax(0, 1fr); grid-template-rows: minmax(0, 1fr); min-height: 0; border: 1px solid var(--border); border-top: 0; background: var(--bg); overflow: hidden; }
  .folder-pane, .item-pane, .detail-pane { min-width: 0; min-height: 0; background: var(--surface); }
  .folder-pane, .item-pane { border-right: 1px solid var(--border); }
  .folder-pane { display: grid; grid-template-rows: 31px minmax(0, 1fr) 31px minmax(0, .5fr) 31px minmax(0, .5fr); }
  .item-pane { display: grid; grid-template-rows: 31px minmax(0, 1fr); }
  .pane-label { display: flex; align-items: center; justify-content: space-between; min-width: 0; padding: 0 7px 0 9px; color: var(--muted); border-bottom: 1px solid var(--border); background: var(--surface-2); font-size: var(--font-size-compact); font-weight: 750; text-transform: uppercase; letter-spacing: .08em; }
  .pane-label button { width: 23px; min-height: 22px; padding: 0; }
  .pane-label small { color: var(--muted); }
  .folder-list, .tag-list, .item-list { min-height: 0; overflow: auto; }
  .item-list { position: relative; }
  .item-spacer { position: relative; }
  .item-window { position: absolute; inset: 0 0 auto; }
  .folder-list > button, .folder-row > button, .tag-list button { display: grid; align-items: center; width: 100%; height: 29px; min-height: 29px; padding: 0 7px; border: 0; border-radius: 0; color: var(--muted); background: transparent; text-align: left; }
  .folder-list > button, .folder-row > button { grid-template-columns: 18px minmax(0, 1fr) auto; }
  .folder-list button.active { color: var(--text); background: var(--accent-soft); box-shadow: inset 2px 0 var(--accent); }
  .folder-list button span:nth-child(2), .folder-row button span:nth-child(2) { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .folder-list small, .tag-list small { color: var(--muted); font-size: var(--font-size-compact); }
  .folder-icon { color: var(--accent); }
  .folder-row { position: relative; padding-left: calc(var(--depth) * 13px); }
  .folder-chevron { display: block; width: 14px; height: 14px; margin: 0; fill: none; stroke: currentColor; stroke-width: 1.8; stroke-linecap: round; stroke-linejoin: round; transition: transform 120ms ease; }
  .folder-chevron.collapsed { transform: rotate(-90deg); }
  .tags-label { border-top: 1px solid var(--border); }
  .tag-list-row { display: grid; grid-template-columns: minmax(0, 1fr) 25px 22px; padding-right: 7px; align-items: center; min-height: 27px; }
  .tag-list-row.active { background: var(--accent-soft); box-shadow: inset 2px 0 var(--accent); }
  .tag-filter { display: grid !important; grid-template-columns: minmax(0, 1fr) auto; align-items: center; width: 100%; height: 27px; min-height: 27px; padding: 0 7px !important; border: 0 !important; border-radius: 0 !important; color: var(--muted) !important; background: transparent !important; text-align: left; }
  .tag-list-row.active .tag-filter { color: var(--text) !important; }
  .tag-filter span { overflow: hidden; color: inherit; text-overflow: ellipsis; white-space: nowrap; }
  .tag-color { width: 12px; height: 12px; padding: 0; border: 0 !important; border-radius: 50% !important; background: transparent !important; cursor: pointer; }
  .tag-list p { margin: 12px; color: var(--muted); font-size: var(--font-size-compact); }
  .item-list .item-row { display: grid; grid-template-columns: 48px minmax(0, 1fr) 54px; gap: 7px; width: 100%; min-height: 58px; padding: 7px 8px; overflow: hidden; border: 0; border-bottom: 1px solid var(--border); border-radius: 0; text-align: left; background: transparent; }
  .item-list .item-row-probe { position: absolute; top: 0; left: 0; visibility: hidden; pointer-events: none; }
  .item-list .item-row:hover, .item-list .item-row.active { background: var(--accent-soft); }
  .item-list .item-row.active { box-shadow: inset 3px 0 var(--accent); }
  .item-list .item-row.selecting { grid-template-columns: 18px 48px minmax(0, 1fr) 54px; }
  .item-list .item-row.picked { background: var(--accent-soft); }
  .item-list .item-row.selecting.active:not(.picked):not(:hover) { background: transparent; }
  .pick-mark { display: grid; align-self: start; width: 16px; height: 16px; margin-top: 2px; place-items: center; color: var(--accent-contrast); border: 1.5px solid var(--border-strong); border-radius: 50%; font-size: 10px; font-weight: 800; line-height: 1; font-variant-numeric: tabular-nums; }
  .item-row.picked .pick-mark { border-color: var(--accent); background: var(--accent); }
  .item-row.selecting:hover:not(.picked) .pick-mark { border-color: var(--accent); }
  .item-pane-label { gap: 6px; }
  .item-pane-label.selecting { color: var(--accent); background: color-mix(in srgb, var(--accent) 9%, var(--surface-2)); }
  .selection-count { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-variant-numeric: tabular-nums; }
  .pane-tools { display: flex; flex: none; align-items: center; gap: 3px; }
  .pane-tools small { margin-right: 3px; }
  .pane-tools button { display: grid; place-items: center; color: var(--muted); }
  .pane-tools button:hover:not(:disabled), .pane-tools button.on { color: var(--accent); }
  .pane-tools button.delete-button:hover:not(:disabled) { color: var(--danger); border-color: var(--danger); }
  .pane-tools svg { width: 14px; height: 14px; fill: none; stroke: currentColor; stroke-linecap: round; stroke-linejoin: round; stroke-width: var(--svgbuttonstrokewidth, 1.5); }
  .method { align-self: start; width: fit-content; padding: 2px 5px; color: var(--muted); border: 1px solid var(--border); border-radius: 3px; font-size: var(--font-size-compact); font-weight: 800; }
  .method-get { color: var(--success); } .method-post { color: var(--info); } .method-delete { color: var(--danger); }
  .item-main, .item-meta { display: grid; align-content: start; min-width: 0; gap: 3px; }
  .item-main strong, .item-main small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .item-main strong { font-size: var(--font-size-compact); }
  .item-main small, .item-meta small { color: var(--muted); font-size: var(--font-size-compact); }
  .item-labels { display: flex; align-items: center; gap: 4px; min-width: 0; overflow: hidden; }
  .item-tags { display: flex; gap: 3px; overflow: hidden; }
  .item-tags i, .item-stage { padding: 1px 5px; color: var(--tag-color, var(--accent)); border-radius: 8px; background: color-mix(in srgb, var(--tag-color, var(--accent)) 15%, transparent); font-size: var(--font-size-compact); font-style: normal; white-space: nowrap; }
  .item-stage { color: var(--stage-color, var(--accent)); background: color-mix(in srgb, var(--stage-color, var(--accent)) 15%, transparent); }
  .item-meta { justify-items: end; }
  .item-meta strong { color: var(--success); font-size: var(--font-size-compact); } .item-meta strong.error { color: var(--danger); }
  .empty-list, .empty-detail { display: grid; place-content: center; justify-items: center; gap: 5px; height: 100%; padding: 20px; color: var(--muted); text-align: center; font-size: var(--font-size-compact); }
  .empty-list > span, .empty-detail > span { color: var(--accent); font-size: var(--font-size-title); }
  .empty-list strong, .empty-detail strong { color: var(--text); font-size: var(--font-size-compact); }
  .detail-pane { display: grid; grid-template-rows: auto auto minmax(0, 1fr); overflow: hidden; container-type: inline-size; }
  .detail-pane.empty { grid-template-rows: minmax(0, 1fr); }
  .detail-toolbar { display: flex; align-items: center; gap: 4px; min-height: 37px; padding: 4px; border-bottom: 1px solid var(--border); background: var(--surface-2); }
  .entry-title-row { display: flex; align-items: center; flex: 1; min-width: 0; gap: 5px; }
  .title-input { flex: 1; min-width: 0; height: 29px; padding: 0 4px; border: 0 !important; border-bottom: 1px solid var(--border-strong) !important; border-radius: 0 !important; background: transparent !important; font-weight: 650; }
  .detail-toolbar label { display: flex; align-items: center; gap: 4px; color: var(--muted); font-size: var(--font-size-compact); }
  .detail-toolbar select { max-width: 125px; height: 29px; padding: 0 5px; font-size: var(--font-size-compact); }
  .detail-toolbar button { white-space: nowrap; font-size: var(--font-size-compact); }
  .stage-select { max-width: 125px; height: 29px; padding: 0 5px; font-size: var(--font-size-compact); }
  .detail-stage { padding: 2px 6px; color: var(--stage-color, var(--accent)); border-radius: 8px; background: color-mix(in srgb, var(--stage-color, var(--accent)) 15%, transparent); font-size: var(--font-size-compact); white-space: nowrap; }
  .organizer-icon-action { position: relative; display: grid; width: 30px; min-height: 29px; place-items: center; padding: 0 !important; }
  .organizer-icon-action svg { width: 16px; height: 16px; fill: none; stroke: currentColor; stroke-linecap: round; stroke-linejoin: round; stroke-width: var(--svgbuttonstrokewidth, 1.5); }
  .delete-button { color: var(--danger) !important; }
  .detail-meta { display: grid; grid-template-columns: minmax(0, .7fr) minmax(0, 1.3fr); gap: 4px; padding: 4px; border-bottom: 1px solid var(--border); }
  .detail-meta label { display: grid; grid-template-columns: 38px minmax(0, 1fr); align-items: center; gap: 5px; color: var(--muted); font-size: var(--font-size-compact); }
  .tag-editor { align-items: center !important; }
  .detail-meta .tag-editor > span,
  .detail-meta .notes > span { display: flex; align-items: center; min-height: 29px; line-height: 1; }
  .tag-input-wrap { min-width: 0; min-height: 29px; border: 1px solid var(--border-strong); border-radius: 3px; background: var(--input); }
  .tag-pills { display: flex; align-items: center; flex-wrap: wrap; gap: 3px; min-height: 27px; padding: 2px 5px; }
  .tag-pills > input { flex: 1; min-width: 80px; height: 23px; padding: 0 2px; border: 0 !important; background: transparent !important; }
  .tag-pill { display: inline-flex !important; align-items: center; gap: 4px; min-height: 21px !important; padding: 1px 5px !important; color: var(--tag-color, var(--accent)) !important; border: 0 !important; border-radius: 999px !important; background: color-mix(in srgb, var(--tag-color, var(--accent)) 15%, transparent) !important; font-size: var(--font-size-compact); }
  .tag-pill b { font-size: 13px; font-weight: 500; line-height: 1; }
  .stages-label { border-top: 1px solid var(--border); }
  .stage-list { min-height: 0; overflow: auto; }
  .stage-list > p { margin: 12px; color: var(--muted); font-size: var(--font-size-compact); }
  .stage-row { display: grid; grid-template-columns: 13px 10px minmax(0, 1fr) auto 22px 22px; align-items: center; gap: 5px; min-height: 28px; padding: 0 7px; color: var(--muted); font-size: var(--font-size-compact); }
  .stage-row:hover { background: var(--surface-2); }
  .stage-drag { color: var(--border-strong); cursor: grab; letter-spacing: -3px; }
  .stage-dot { width: 8px; height: 8px; border-radius: 50%; }
  .stage-name { overflow: hidden; color: var(--text); text-overflow: ellipsis; white-space: nowrap; }
  .stage-row small { color: var(--muted); }
  .stage-edit { width: 22px !important; min-height: 22px !important; padding: 0 !important; border: 0 !important; background: transparent !important; }
  .stage-delete { color: var(--danger) !important; }
  .detail-meta input { height: 29px; padding: 0 7px; font-size: var(--font-size-compact); }
  .detail-meta textarea { height: 42px; padding: 5px 7px; resize: vertical; font-size: var(--font-size-compact); }
  .detail-meta .notes textarea { font-size: var(--font-size-body); }
  .message-grid { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 4px; min-height: 0; padding: 4px; background: var(--bg); overflow: hidden; }
  @container (max-width: 760px) {
    .message-grid { grid-template-columns: minmax(0, 1fr); grid-template-rows: minmax(0, 1fr) minmax(0, 1fr); }
    .detail-meta { grid-template-columns: minmax(0, 1fr); }
  }
  .message-grid :global(.message-viewer) { min-width: 0; min-height: 0; }
  .organizer-modal-backdrop { position: fixed; z-index: 60; inset: 0; display: grid; place-items: center; background: var(--backdrop); backdrop-filter: var(--backdrop-blur); }
  .spec-dialog-shell { display: contents; }
  .folder-dialog { display: grid; gap: 10px; width: min(380px, calc(100vw - 32px)); padding: 20px; color: var(--text); border: 1px solid var(--border-strong); border-radius: 8px; background: var(--surface); box-shadow: var(--shadow); }
  .folder-dialog p { margin: 0; color: var(--accent); font-size: var(--font-size-compact); font-weight: 800; letter-spacing: .13em; }
  .folder-dialog h2 { margin: -3px 0 0; font-size: var(--font-size-heading); }
  .folder-dialog > span { margin-top: -5px; color: var(--muted); font-size: var(--font-size-compact); }
  .folder-dialog label { display: grid; gap: 5px; color: var(--muted); font-size: var(--font-size-compact); }
  .folder-dialog input { width: 100%; height: 34px; padding: 0 9px; border: 1px solid var(--border-strong) !important; border-radius: 3px !important; box-shadow: none !important; background: var(--input) !important; }
  .folder-dialog input:focus { border-color: var(--accent) !important; box-shadow: none !important; }
  .folder-dialog > div { display: flex; justify-content: flex-end; gap: 5px; margin-top: 4px; }
  .folder-dialog .confirm-folder { color: var(--accent-contrast); border-color: var(--accent); background: var(--accent); font-weight: 700; }
  .stage-color-input { width: 38px; height: 29px; padding: 2px; }
  .delete-dialog > span { color: var(--muted); line-height: 1.45; }
  .spec-dialog { width: min(540px, calc(100vw - 32px)); max-height: min(720px, calc(100vh - 48px)); overflow: auto; grid-template-columns: minmax(0, 1fr); padding: 22px; }
  .spec-dialog > * { min-width: 0; }
  .spec-dialog select { width: 100%; height: 34px; padding: 0 9px; border: 1px solid var(--border-strong); border-radius: 3px; background: var(--input); color: var(--text); }
  .spec-dialog small { color: var(--muted); }
  .spec-dialog > .spec-divider { justify-content: center; margin-top: 0; }
  .spec-divider { display: flex; align-items: center; gap: 10px; color: var(--muted); font-size: var(--font-size-compact); letter-spacing: .08em; text-transform: uppercase; }
  .spec-divider::before, .spec-divider::after { content: ""; flex: 1; height: 1px; background: var(--border); }
  .spec-dropzone { display: grid; justify-items: center; gap: 4px; width: 100%; padding: 20px 14px; border: 1px dashed var(--border-strong); border-radius: 6px; background: var(--input); color: var(--muted); font: inherit; text-align: center; cursor: pointer; transition: border-color .15s, color .15s; }
  .spec-dropzone:hover, .spec-dropzone:focus-visible { border-color: var(--accent); color: var(--text); outline: none; }
  .spec-dropzone strong { color: var(--text); font-weight: 650; }
  .spec-dropzone small { color: var(--muted); font-size: var(--font-size-compact); line-height: 1.4; }
  .spec-file-list { display: grid; gap: 4px; max-height: 150px; margin: 0; padding: 0; overflow: auto; list-style: none; }
  .spec-file-list li { display: flex; align-items: center; justify-content: space-between; gap: 10px; min-width: 0; padding: 6px 10px; border-radius: 4px; background: var(--input); font-size: var(--font-size-compact); }
  .spec-file-list span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .spec-file-list small { flex: none; color: var(--muted); }
  .spec-entry { display: grid; gap: 10px; padding: 14px; border: 1px solid var(--border); border-radius: 6px; background: color-mix(in srgb, var(--input) 45%, transparent); }
  .spec-entry > span { color: var(--muted); font-size: var(--font-size-compact); line-height: 1.45; }
  .spec-entry-head { display: flex; align-items: center; justify-content: space-between; gap: 10px; min-width: 0; }
  .spec-entry-title { min-width: 0; overflow: hidden; color: var(--text); font-weight: 650; text-overflow: ellipsis; white-space: nowrap; }
  .spec-badge { flex: none; padding: 2px 8px; border-radius: 999px; color: var(--accent); background: color-mix(in srgb, var(--accent) 15%, transparent); font-size: 11px; font-weight: 700; }
  .spec-file-input { display: none; }
  .spec-error { margin: 0; color: var(--danger); font-size: var(--font-size-compact); }
  .spec-warnings { margin: 0; padding-left: 18px; color: var(--muted); font-size: var(--font-size-compact); }
  @media (max-width: 1100px) {
    .organizer-body { grid-template-columns: minmax(152px, 180px) minmax(200px, 250px) minmax(0, 1fr); }
    .detail-toolbar label span { display: none; }
    .detail-toolbar button { padding: 0 5px; }
  }
</style>
