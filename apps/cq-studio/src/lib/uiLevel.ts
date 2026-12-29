/**
 * Which of the three complexity levels is on screen. A pick is persisted; `?ui=` overrides
 * it for this page load, and with neither the viewport decides.
 */

export const UI_LEVELS = ["full", "simple", "field"] as const;
export type UiLevel = (typeof UI_LEVELS)[number];

export const UI_LEVEL_STORAGE_KEY = "cq-studio.uiLevel.v1";

export interface Viewport {
  width: number;
  height: number;
  /** The primary pointer is a finger. */
  coarse: boolean;
}

function parse(value: unknown): UiLevel | null {
  return UI_LEVELS.find((l) => l === value) ?? null;
}

/** Phones, and handhelds such as the ROG Ally, get Field. */
export function autoLevel({ width, height, coarse }: Viewport): UiLevel {
  return width < 768 || (coarse && height <= 800) ? "field" : "simple";
}

export function resolveUiLevel(search: string, stored: string | null, viewport: Viewport): UiLevel {
  return parse(new URLSearchParams(search).get("ui")) ?? parse(stored) ?? autoLevel(viewport);
}

let level: UiLevel = "simple";
const listeners = new Set<() => void>();

/** Call once before the first render. Stores nothing: an automatic choice is not a preference. */
export function initUiLevel(search: string, storage: Pick<Storage, "getItem">, viewport: Viewport): void {
  let stored: string | null = null;
  try {
    stored = storage.getItem(UI_LEVEL_STORAGE_KEY);
  } catch {
    // Restricted storage.
  }
  level = resolveUiLevel(search, stored, viewport);
}

export const getUiLevel = (): UiLevel => level;

export function subscribeUiLevel(listener: () => void): () => void {
  listeners.add(listener);
  return () => void listeners.delete(listener);
}

/** The user picked a level. */
export function setUiLevel(next: UiLevel, storage: Pick<Storage, "setItem">): void {
  level = next;
  try {
    storage.setItem(UI_LEVEL_STORAGE_KEY, next);
  } catch {
    // The choice lasts until reload.
  }
  listeners.forEach((l) => l());
}
