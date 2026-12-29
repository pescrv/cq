/** Dark (default) or light palette, persisted across loads. */

import type { StorageLike } from "./bookmarks";

export type ColorMode = "dark" | "light";

export const COLOR_MODE_STORAGE_KEY = "cq-studio.colorMode.v1";

export function loadColorMode(storage?: StorageLike | null): ColorMode {
  try {
    return (storage ?? window.localStorage).getItem(COLOR_MODE_STORAGE_KEY) === "light" ? "light" : "dark";
  } catch {
    return "dark";
  }
}

export function saveColorMode(mode: ColorMode, storage?: StorageLike | null): void {
  try {
    (storage ?? window.localStorage).setItem(COLOR_MODE_STORAGE_KEY, mode);
  } catch {
    // Restricted storage: the choice lasts until reload.
  }
}

export function applyColorMode(mode: ColorMode, root: { setAttribute(name: string, value: string): void } = document.documentElement): void {
  root.setAttribute("data-theme", mode);
}
