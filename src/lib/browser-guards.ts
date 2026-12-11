import type { ShortcutPlatform } from "./keyboard-shortcuts";

type KeyLike = Pick<KeyboardEvent, "key" | "metaKey" | "ctrlKey" | "altKey" | "shiftKey">;

const BROWSER_PRIMARY_KEYS = new Set(["r", "p", "f", "g", "s", "u", "o", "n", "j", "d", "l", "t", "=", "+", "-", "_", "0"]);
const NON_MAC_PRIMARY_KEYS = new Set(["h", "w"]);
const DEVTOOLS_KEYS = new Set(["i", "j", "c", "k", "m"]);

export function isBrowserShortcut(event: KeyLike, platform: ShortcutPlatform): boolean {
  const key = event.key.length === 1 ? event.key.toLowerCase() : event.key;
  if (key === "F5" || key === "F7" || key === "F12" || key === "BrowserBack" || key === "BrowserForward" || key === "BrowserRefresh") return true;
  const primary = platform === "macos" ? event.metaKey : event.ctrlKey;
  if (event.altKey && !primary && (key === "ArrowLeft" || key === "ArrowRight")) return true;
  if (!primary) return false;
  if (platform === "macos" && event.ctrlKey) return false;
  if (key === "[" || key === "]") return platform === "macos";
  if ((event.shiftKey || event.altKey) && DEVTOOLS_KEYS.has(key)) return true;
  return BROWSER_PRIMARY_KEYS.has(key) || (platform !== "macos" && NON_MAC_PRIMARY_KEYS.has(key));
}

function isWitnessDraggable(target: EventTarget | null) {
  return target instanceof Element && target.closest("[draggable='true']") !== null;
}

export function installBrowserGuards(platform: ShortcutPlatform): () => void {
  const onKeydown = (event: KeyboardEvent) => {
    if (event.defaultPrevented || event.isComposing) return;
    if (isBrowserShortcut(event, platform)) event.preventDefault();
  };
  const onAuxButton = (event: MouseEvent) => {
    if (event.button !== 0 && event.button !== 2) event.preventDefault();
  };
  const onDragStart = (event: DragEvent) => {
    if (isWitnessDraggable(event.target)) return;
    if (event.target instanceof HTMLImageElement || event.target instanceof HTMLAnchorElement) event.preventDefault();
  };

  window.addEventListener("keydown", onKeydown);
  window.addEventListener("auxclick", onAuxButton, true);
  window.addEventListener("mousedown", onAuxButton, true);
  window.addEventListener("mouseup", onAuxButton, true);
  window.addEventListener("dragstart", onDragStart);
  return () => {
    window.removeEventListener("keydown", onKeydown);
    window.removeEventListener("auxclick", onAuxButton, true);
    window.removeEventListener("mousedown", onAuxButton, true);
    window.removeEventListener("mouseup", onAuxButton, true);
    window.removeEventListener("dragstart", onDragStart);
  };
}
