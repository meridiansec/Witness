import { mock, type Mock } from "node:test";

/**
 * Stands in for a DOM element. It matches `closest()` for the selectors it is built
 * with, as if the element sat inside an ancestor matching them.
 */
export class FakeElement {
  #selectors: string[];

  constructor(...selectors: string[]) {
    this.#selectors = selectors;
  }

  closest(selector: string): FakeElement | null {
    return selector.split(",").some((part) => this.#selectors.includes(part.trim())) ? this : null;
  }
}

export class FakeImageElement extends FakeElement {}

export class FakeAnchorElement extends FakeElement {}

const DOM_GLOBALS: Record<string, unknown> = {
  Element: FakeElement,
  HTMLImageElement: FakeImageElement,
  HTMLAnchorElement: FakeAnchorElement,
};

/** Installs the fake element classes as DOM globals. Returns a function that restores the originals. */
export function installFakeDom(): () => void {
  const previous = Object.keys(DOM_GLOBALS).map((name) => [name, Object.getOwnPropertyDescriptor(globalThis, name)] as const);
  for (const [name, value] of Object.entries(DOM_GLOBALS)) {
    Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  }
  return () => {
    for (const [name, descriptor] of previous) {
      if (descriptor) Object.defineProperty(globalThis, name, descriptor);
      else delete (globalThis as Record<string, unknown>)[name];
    }
  };
}

export type FakeKeyEvent = {
  key: string;
  code: string;
  metaKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  repeat: boolean;
  isComposing: boolean;
  defaultPrevented: boolean;
  target: unknown;
  preventDefault: Mock<() => void>;
};

function codeFor(key: string): string {
  if (/^[a-z]$/i.test(key)) return `Key${key.toUpperCase()}`;
  if (/^[0-9]$/.test(key)) return `Digit${key}`;
  return key;
}

/** A keydown event for `key`. The physical `code` is derived for letters and digits; pass it for punctuation. */
export function keyEvent(key: string, init: Partial<Omit<FakeKeyEvent, "key" | "preventDefault">> = {}): FakeKeyEvent {
  return {
    key,
    code: codeFor(key),
    metaKey: false,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    repeat: false,
    isComposing: false,
    defaultPrevented: false,
    target: null,
    ...init,
    preventDefault: mock.fn<() => void>(),
  };
}
