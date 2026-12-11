import { driver as createDriver, type DriveStep, type Driver, type PopoverDOM, type Side } from "driver.js";
import "driver.js/dist/driver.css";
import "./tutorial.css";
import {
  buildTourSteps,
  type TourAnchors,
  type TourContext,
  type TourHost,
  type TourKeys,
  type TourStep,
  type TourTarget,
} from "./tutorial-steps";

export type { TourAnchors, TourHost } from "./tutorial-steps";

export type TourEndReason = "finished" | "left";

export type TourOptions = {
  host: TourHost;
  anchors: TourAnchors;
  keys: TourKeys;
  /** Called once, however the tour ends. */
  onEnd: (reason: TourEndReason) => void;
};

export type TourHandle = {
  /** Ends the tour without asking, for example when the app is quitting. */
  end(): void;
};

const TARGET_WAIT_MS = 2000;

function resolveTarget(target: TourTarget | undefined): Element | null {
  if (!target) return null;
  return typeof target === "string" ? document.querySelector(target) : target();
}

function isVisible(element: Element): boolean {
  const box = element.getBoundingClientRect();
  return box.width > 0 && box.height > 0;
}

function nextFrame(): Promise<void> {
  return new Promise((resolve) => requestAnimationFrame(() => resolve()));
}

async function waitForTarget(target: TourTarget | undefined): Promise<Element | null> {
  if (!target) return null;
  const deadline = performance.now() + TARGET_WAIT_MS;
  for (;;) {
    const element = resolveTarget(target);
    if (element && isVisible(element)) return element;
    if (performance.now() >= deadline) return null;
    await nextFrame();
  }
}

function clickText(within: string, text: string): void {
  const container = document.querySelector(within);
  if (!container) return;
  const walker = document.createTreeWalker(container, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    if (!node.textContent?.includes(text)) continue;
    const clickable = node.parentElement?.closest<HTMLElement>("button, [role='button'], [role='option'], [role='row'], li, tr");
    (clickable ?? node.parentElement)?.click();
    return;
  }
}

const FADE_MS = 180;

function wait(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function tourStage(): { overlay: Element | null; popover: Element | null } {
  return {
    overlay: document.querySelector(".driver-overlay"),
    popover: document.querySelector(".driver-popover.witness-tour"),
  };
}

function setStageHidden(hidden: boolean): void {
  const { overlay, popover } = tourStage();
  overlay?.classList.toggle("witness-tour-stage-hidden", hidden);
  popover?.classList.toggle("witness-tour-stage-hidden", hidden);
}

/** Smallest distance kept between a card and the window edge. */
const VIEW_MARGIN = 32;
/** How far in from a target's top or bottom edge a card placed over it sits, for steps that set `cover`. */
const OVER_EDGE_INSET = 160;
/** Space between a card and the control it describes. */
const TARGET_GAP = 16;

type CardSide = "top" | "right" | "bottom" | "left";

function overlaps(
  left: number,
  top: number,
  width: number,
  height: number,
  target: DOMRect,
): boolean {
  return left < target.right && left + width > target.left && top < target.bottom && top + height > target.top;
}

function clampAxis(start: number, size: number, viewport: number): number {
  const max = viewport - size - VIEW_MARGIN;
  // A card larger than the window is centred instead of pinned to one edge.
  if (max < VIEW_MARGIN) return (viewport - size) / 2;
  return Math.min(Math.max(VIEW_MARGIN, start), max);
}

/** Whether a card at this position sits clear of every window edge. */
function withinMargins(left: number, top: number, width: number, height: number): boolean {
  return (
    left >= VIEW_MARGIN - 1 &&
    top >= VIEW_MARGIN - 1 &&
    left + width <= window.innerWidth - VIEW_MARGIN + 1 &&
    top + height <= window.innerHeight - VIEW_MARGIN + 1
  );
}

/** A card beside `focus` on `side`, centred on it along the other axis, or null when it does not fit. */
function besideTarget(side: CardSide, focus: DOMRect, width: number, height: number): { left: number; top: number } | null {
  let left: number;
  let top: number;
  if (side === "left" || side === "right") {
    left = side === "right" ? focus.right + TARGET_GAP : focus.left - width - TARGET_GAP;
    top = clampAxis(focus.top + focus.height / 2 - height / 2, height, window.innerHeight);
  } else {
    top = side === "bottom" ? focus.bottom + TARGET_GAP : focus.top - height - TARGET_GAP;
    left = clampAxis(focus.left + focus.width / 2 - width / 2, width, window.innerWidth);
  }
  if (!withinMargins(left, top, width, height)) return null;
  if (overlaps(left, top, width, height, focus)) return null;
  return { left, top };
}

/**
 * Keeps the card next to the control it describes and away from the window's edges.
 * driver.js pins a card to the edge (or the bottom of the window) when it runs out of
 * room; that placement is replaced. A card that fits beside its control goes there;
 * one whose control fills most of the window is centred over the control instead.
 */
function placePopover(preferred: CardSide | undefined, cover: TourStep["cover"] = {}): void {
  const popover = document.querySelector<HTMLElement>(".driver-popover.witness-tour");
  if (!popover) return;
  const target = document.querySelector(".driver-active-element");
  const box = popover.getBoundingClientRect();
  const { width, height } = box;

  let best: { left: number; top: number } | null = null;
  if (!target) {
    best = {
      left: clampAxis((window.innerWidth - width) / 2, width, window.innerWidth),
      top: clampAxis((window.innerHeight - height) / 2, height, window.innerHeight),
    };
  } else {
    const focus = target.getBoundingClientRect();
    // driver.js's own placement keeps its arrow, so it stays when it is already good.
    if (withinMargins(box.left, box.top, width, height) && !overlaps(box.left, box.top, width, height, focus)) {
      popover.classList.remove("witness-tour-repositioned");
      return;
    }
    const order: CardSide[] = ["right", "left", "bottom", "top"];
    const sides = preferred ? [preferred, ...order.filter((side) => side !== preferred)] : order;
    for (const side of sides) {
      best = besideTarget(side, focus, width, height);
      if (best) break;
    }
    // Over the target: centred, or where the step's `cover` asks, so the card can stay
    // clear of what the target shows in its middle.
    const overTop = cover.y === "top"
      ? focus.top + OVER_EDGE_INSET
      : cover.y === "bottom"
        ? focus.bottom - height - OVER_EDGE_INSET
        : focus.top + focus.height / 2 - height / 2;
    const overLeft = cover.x === "right"
      ? focus.right - width - VIEW_MARGIN
      : cover.x === "left"
        ? focus.left + VIEW_MARGIN
        : focus.left + focus.width / 2 - width / 2;
    best ??= {
      left: clampAxis(overLeft, width, window.innerWidth),
      top: clampAxis(overTop, height, window.innerHeight),
    };
  }

  popover.style.left = `${Math.round(best.left)}px`;
  popover.style.top = `${Math.round(best.top)}px`;
  popover.style.right = "auto";
  popover.style.bottom = "auto";
  popover.style.margin = "0";
  popover.classList.add("witness-tour-repositioned");
}

/** Narrowest a dialog is squeezed to before its card moves below it instead. */
const ROOM_MIN_WIDTH = 360;
/** Shortest a dialog is squeezed to when its card sits below it. */
const ROOM_MIN_HEIGHT = 200;

type Room = { side: "right" | "bottom"; size: number };

/**
 * Works out the strip of window a card needs beside a dialog that would otherwise sit
 * under it. A centred modal leaves the same gap on every side, and at common Windows
 * scaling (1280 or 1536 CSS pixels wide) no gap is wide or tall enough for the card,
 * so the dialog is laid out in what is left of the window instead. The card is measured,
 * so font metrics and scaling are accounted for.
 */
function roomFor(host: Element, card: DOMRect): Room {
  const style = getComputedStyle(host);
  const padLeft = parseFloat(style.paddingLeft) || 0;
  const padTop = parseFloat(style.paddingTop) || 0;
  const right = Math.ceil(card.width + TARGET_GAP + VIEW_MARGIN);
  const bottom = Math.ceil(card.height + TARGET_GAP + VIEW_MARGIN);
  const widthLeft = window.innerWidth - right - padLeft;
  const heightLeft = window.innerHeight - bottom - padTop;
  const fitsBeside = card.height <= window.innerHeight - 2 * VIEW_MARGIN;
  if (fitsBeside && widthLeft >= ROOM_MIN_WIDTH) return { side: "right", size: right };
  if (heightLeft >= ROOM_MIN_HEIGHT) return { side: "bottom", size: bottom };
  // A very small window: give the card whichever strip leaves the dialog more room.
  return fitsBeside && widthLeft >= heightLeft ? { side: "right", size: right } : { side: "bottom", size: bottom };
}

function isUserScrollable(element: Element): { x: boolean; y: boolean } {
  const style = getComputedStyle(element);
  const scrolls = (value: string) => value === "auto" || value === "scroll" || value === "overlay";
  return {
    x: scrolls(style.overflowX) && element.scrollWidth > element.clientWidth,
    y: scrolls(style.overflowY) && element.scrollHeight > element.clientHeight,
  };
}

/**
 * Scrolls a target into view through its scrolling panels only.
 * `Element.scrollIntoView` also scrolls `overflow: hidden` containers, including the
 * app shell, which pushes the title bar and workspace tabs off the top of the window.
 */
function revealTarget(element: Element): void {
  for (let parent = element.parentElement; parent && parent !== document.body; parent = parent.parentElement) {
    const scrollable = isUserScrollable(parent);
    if (!scrollable.x && !scrollable.y) continue;
    const box = element.getBoundingClientRect();
    const view = parent.getBoundingClientRect();
    if (scrollable.y) {
      const top = view.top + parent.clientTop;
      const bottom = top + parent.clientHeight;
      if (box.top < top) parent.scrollTop -= top - box.top;
      else if (box.bottom > bottom) parent.scrollTop += Math.min(box.bottom - bottom, box.top - top);
    }
    if (scrollable.x) {
      const left = view.left + parent.clientLeft;
      const right = left + parent.clientWidth;
      if (box.left < left) parent.scrollLeft -= left - box.left;
      else if (box.right > right) parent.scrollLeft += Math.min(box.right - right, box.left - left);
    }
  }
}

/** Puts the window and the app shell back at the top if anything scrolled them. */
function resetLockedScroll(): void {
  const shell = document.querySelector<HTMLElement>(".app-shell");
  if (shell && (shell.scrollTop !== 0 || shell.scrollLeft !== 0)) {
    shell.scrollTop = 0;
    shell.scrollLeft = 0;
  }
  const root = document.scrollingElement;
  if (root && (root.scrollTop !== 0 || root.scrollLeft !== 0)) {
    root.scrollTop = 0;
    root.scrollLeft = 0;
  }
}

export function startTour(options: TourOptions): TourHandle {
  const steps = buildTourSteps(options.keys);
  const context: TourContext = { host: options.host, anchors: options.anchors, clickText };
  const reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  let driver: Driver | null = null;
  let current = 0;
  let moving = false;
  let ended = false;
  let exitDialog: HTMLElement | null = null;

  let roomHost: HTMLElement | null = null;
  let roomKey = "";
  let roomSide: CardSide | undefined;

  function releaseRoom(): boolean {
    if (!roomHost) return false;
    roomHost.style.removeProperty("--tour-room-right");
    roomHost.style.removeProperty("--tour-room-bottom");
    roomHost = null;
    roomKey = "";
    roomSide = undefined;
    return true;
  }

  /**
   * For a step that asks for it, tells the target's `[data-tour-room]` container how
   * much of the window to leave clear for the card. Returns whether the target moved.
   */
  function arrangeRoom(): boolean {
    const step = steps[current];
    const target = step?.makeRoom ? document.querySelector(".driver-active-element") : null;
    const host = target?.closest<HTMLElement>("[data-tour-room]") ?? null;
    const popover = document.querySelector<HTMLElement>(".driver-popover.witness-tour");
    if (!host || !popover) return releaseRoom();
    const released = host !== roomHost && releaseRoom();
    const room = roomFor(host, popover.getBoundingClientRect());
    const key = `${room.side}:${room.size}`;
    if (host === roomHost && key === roomKey) return released;
    host.style.setProperty("--tour-room-right", room.side === "right" ? `${room.size}px` : "0px");
    host.style.setProperty("--tour-room-bottom", room.side === "bottom" ? `${room.size}px` : "0px");
    roomHost = host;
    roomKey = key;
    roomSide = room.side;
    return true;
  }

  function placeCurrentPopover() {
    resetLockedScroll();
    const moved = arrangeRoom();
    // A card given its own strip goes there first.
    const side = () => roomSide ?? steps[current]?.side;
    const cover = () => steps[current]?.cover;
    placePopover(side(), cover());
    if (moved && driver) {
      // The highlighted dialog moved. driver.js redraws its cut-out on the next frame
      // and puts its own card placement back with it, so the card is placed again
      // straight after.
      driver.refresh();
      requestAnimationFrame(() => placePopover(side(), cover()));
    }
  }

  // Nothing during the tour should scroll the app shell or the window: driver.js
  // scrolls its card into view, and focus moves can scroll too.
  const onScroll = (event: Event) => {
    const target = event.target;
    if (target === document || (target instanceof Element && target.classList.contains("app-shell"))) {
      resetLockedScroll();
    }
  };
  // driver.js repositions the card on resize, in an animation frame it requests from
  // its own resize listener. This listener is added after driver.js's (see the end of
  // startTour), so its frame runs later and the card placement here is the one kept.
  const onResize = () => requestAnimationFrame(() => placeCurrentPopover());
  document.addEventListener("scroll", onScroll, true);

  function end(reason: TourEndReason) {
    if (ended) return;
    ended = true;
    document.removeEventListener("scroll", onScroll, true);
    window.removeEventListener("resize", onResize);
    closeExitDialog();
    releaseRoom();
    // A dialog the tour opened would otherwise stay open over the project you return to.
    void Promise.resolve()
      .then(() => options.host.closeSlices())
      .catch(() => {});
    try {
      driver?.destroy();
    } catch {
      // The overlay is already gone.
    }
    driver = null;
    options.onEnd(reason);
  }

  // A step may be reached from either direction, so the app is always arranged by the
  // nearest step at or before it that says how.
  function arrangementFor(index: number): TourStep["prepare"] {
    for (let candidate = index; candidate >= 0; candidate -= 1) {
      if (steps[candidate].prepare) return steps[candidate].prepare;
    }
    return undefined;
  }

  async function go(index: number) {
    if (ended || moving) return;
    if (index >= steps.length) {
      end("finished");
      return;
    }
    if (index < 0) return;
    moving = true;
    try {
      const step = steps[index];
      (document.activeElement as HTMLElement | null)?.blur?.();
      if (!reduceMotion && document.querySelector(".driver-overlay")) {
        setStageHidden(true);
        await wait(FADE_MS);
      }
      try {
        await arrangementFor(index)?.(context);
      } catch {
        // A step that cannot arrange the app is still shown, as a centred card.
      }
      const element = await waitForTarget(step.target);
      if (ended) return;
      if (element) revealTarget(element);
      current = index;
      driver?.moveTo(index);
      resetLockedScroll();
      await nextFrame();
      placeCurrentPopover();
      setStageHidden(true);
      await nextFrame();
      setStageHidden(false);
    } finally {
      moving = false;
    }
  }

  function closeExitDialog() {
    exitDialog?.remove();
    exitDialog = null;
  }

  function requestExit() {
    if (ended) return;
    if (exitDialog) {
      closeExitDialog();
      return;
    }
    if (current === steps.length - 1) {
      end("finished");
      return;
    }
    const dialog = document.createElement("div");
    dialog.className = "witness-tour-exit";
    dialog.setAttribute("role", "alertdialog");
    dialog.setAttribute("aria-modal", "true");
    dialog.setAttribute("aria-labelledby", "witness-tour-exit-title");
    dialog.innerHTML = `
      <div class="witness-tour-exit-card">
        <h2 id="witness-tour-exit-title">Leave the tour?</h2>
        <p>The demo project will be discarded. You can take the tour again from Settings → Miscellaneous.</p>
        <div class="witness-tour-exit-actions">
          <button type="button" data-action="leave">Leave tour</button>
          <button type="button" data-action="stay" class="witness-tour-primary">Keep going</button>
        </div>
      </div>`;
    dialog.addEventListener("click", (event) => {
      const action = (event.target as HTMLElement).closest<HTMLElement>("[data-action]")?.dataset.action;
      if (action === "leave") end("left");
      else if (action === "stay" || event.target === dialog) closeExitDialog();
    });
    document.body.append(dialog);
    exitDialog = dialog;
    dialog.querySelector<HTMLElement>('[data-action="stay"]')?.focus();
  }

  function renderChrome(popover: PopoverDOM) {
    const step = steps[current];
    const wrapper = popover.wrapper;
    wrapper.querySelectorAll(".witness-tour-meta, .witness-tour-progress, .witness-tour-feature").forEach((node) => node.remove());

    const meta = document.createElement("div");
    meta.className = "witness-tour-meta";
    const chapter = document.createElement("span");
    chapter.className = "witness-tour-chapter";
    chapter.textContent = step.chapter;
    const count = document.createElement("span");
    count.textContent = `${current + 1} of ${steps.length}`;
    meta.append(chapter, count);

    const progress = document.createElement("div");
    progress.className = "witness-tour-progress";
    progress.setAttribute("role", "progressbar");
    progress.setAttribute("aria-valuemin", "1");
    progress.setAttribute("aria-valuemax", String(steps.length));
    progress.setAttribute("aria-valuenow", String(current + 1));
    const bar = document.createElement("span");
    bar.style.width = `${((current + 1) / steps.length) * 100}%`;
    progress.append(bar);

    wrapper.prepend(meta, progress);

    if (step.feature) {
      const badge = document.createElement("span");
      badge.className = "witness-tour-feature";
      badge.textContent = "Feature";
      const label = document.createElement("span");
      label.className = "witness-tour-title-text";
      label.textContent = step.title;
      popover.title.replaceChildren(badge, label);
    }
  }

  const driveSteps: DriveStep[] = steps.map((step) => ({
    element: step.target ? () => resolveTarget(step.target) as Element : undefined,
    popover: {
      title: step.title,
      description: step.body,
      side: step.side as Side | undefined,
      align: step.align ?? "center",
    },
  }));

  driver = createDriver({
    steps: driveSteps,
    popoverClass: "witness-tour",
    showProgress: false,
    showButtons: ["next", "previous", "close"],
    nextBtnText: "Next",
    prevBtnText: "Back",
    doneBtnText: "Finish",
    allowClose: true,
    allowKeyboardControl: true,
    disableActiveInteraction: true,
    animate: false,
    smoothScroll: false,
    stagePadding: 6,
    stageRadius: 8,
    popoverOffset: 12,
    overlayClickBehavior: () => {},
    onPopoverRender: (popover) => {
      renderChrome(popover);
      popover.wrapper.querySelector<HTMLElement>(".driver-popover-close-btn")?.blur();
      requestAnimationFrame(() => placeCurrentPopover());
    },
    onNextClick: () => void go(current + 1),
    onPrevClick: () => void go(current - 1),
    onCloseClick: () => requestExit(),
    onDestroyStarted: () => requestExit(),
  });

  void (async () => {
    moving = true;
    try {
      await steps[0].prepare?.(context);
    } catch {
      // The welcome card does not depend on the app's arrangement.
    } finally {
      moving = false;
    }
    if (ended) return;
    driver?.drive(0);
    window.addEventListener("resize", onResize);
  })();

  return { end: () => end("left") };
}
