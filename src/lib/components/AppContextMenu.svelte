<script lang="ts">
  import ContextMenu, { type ContextMenuItem } from "./ContextMenu.svelte";

  type MenuState = { x: number; y: number; editable: boolean; hasSelection: boolean };

  let menu = $state<MenuState | null>(null);

  function fieldFrom(target: EventTarget | null): HTMLInputElement | HTMLTextAreaElement | null {
    if (target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement) return target;
    return target instanceof Element ? target.closest("input, textarea") : null;
  }

  function isEditable(target: EventTarget | null): boolean {
    const field = fieldFrom(target);
    if (field) return !field.disabled && !field.readOnly && field.type !== "checkbox" && field.type !== "radio" && field.type !== "range";
    if (!(target instanceof Element)) return false;
    const editable = target.closest("[contenteditable='true']");
    if (editable) return true;
    const editor = target.closest(".cm-editor");
    if (!editor) return false;
    return editor.querySelector(".cm-content")?.getAttribute("contenteditable") === "true";
  }

  function hasSelection(target: EventTarget | null): boolean {
    const field = fieldFrom(target);
    if (field && field.selectionStart !== null && field.selectionEnd !== null) {
      return field.selectionStart !== field.selectionEnd;
    }
    return Boolean(window.getSelection()?.toString());
  }

  function onContextMenu(event: MouseEvent): void {
    if (event.defaultPrevented) return;
    event.preventDefault();
    menu = {
      x: event.clientX,
      y: event.clientY,
      editable: isEditable(event.target),
      hasSelection: hasSelection(event.target),
    };
  }

  const items = $derived.by((): ContextMenuItem[] => {
    if (!menu) return [];
    const list: ContextMenuItem[] = [
      { id: "copy", label: "Copy", disabled: !menu.hasSelection && !menu.editable },
    ];
    if (menu.editable) {
      list.push(
        { id: "cut", label: "Cut", disabled: !menu.hasSelection },
        { id: "paste", label: "Paste" },
        { id: "separator-select", separator: true },
        { id: "select-all", label: "Select All" },
      );
    }
    return list;
  });

  function close(): void {
    menu = null;
  }

  async function onAction(id: string): Promise<void> {
    close();
    if (id === "copy") {
      document.execCommand("copy");
      return;
    }
    if (id === "cut") {
      document.execCommand("cut");
      return;
    }
    if (id === "select-all") {
      document.execCommand("selectAll");
      return;
    }
    if (id === "paste") {
      try {
        const text = await navigator.clipboard.readText();
        document.execCommand("insertText", false, text);
      } catch {
        document.execCommand("paste");
      }
    }
  }
</script>

<svelte:window oncontextmenu={onContextMenu} />

{#if menu}
  <ContextMenu x={menu.x} y={menu.y} {items} onAction={(id) => void onAction(id)} onClose={close} ariaLabel="Edit menu" />
{/if}
