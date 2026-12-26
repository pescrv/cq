import { MAX_FREQ_HZ } from "./bookmarks";

export interface KeyboardEventLike {
  key: string;
  shiftKey?: boolean;
  ctrlKey?: boolean;
  metaKey?: boolean;
  altKey?: boolean;
  target?: unknown;
}

export type StudioShortcutAction =
  | { type: "step_freq"; direction: -1 | 1; fast: boolean }
  | { type: "toggle_mute" }
  | { type: "escape" }
  | null;

const EDITABLE_TAGS = new Set(["INPUT", "TEXTAREA", "SELECT"]);

/**
 * Return `true` when keyboard focus is inside a text/form control where global
 * single-key or arrow shortcuts should not hijack typing.
 */
export function isEditableTarget(target: unknown): boolean {
  if (typeof target !== "object" || target === null) return false;
  const el = target as { tagName?: unknown; isContentEditable?: unknown };
  if (el.isContentEditable === true) return true;
  if (typeof el.tagName === "string" && EDITABLE_TAGS.has(el.tagName.toUpperCase())) {
    return true;
  }
  return false;
}

/**
 * Compute the next tuned frequency in Hz after stepping by `stepHz`
 * (or `10 * stepHz` when `shiftKey` is held). Clamps to `[minHz, maxHz]`.
 */
export function computeSteppedFrequency(
  currentFreqHz: number,
  direction: -1 | 1,
  stepHz: number,
  shiftKey: boolean,
  options?: { minHz?: number; maxHz?: number },
): number | null {
  if (!Number.isFinite(currentFreqHz) || !Number.isFinite(stepHz) || stepHz <= 0) {
    return null;
  }
  const minHz = options?.minHz ?? 0;
  const maxHz = options?.maxHz ?? MAX_FREQ_HZ;
  const delta = direction * stepHz * (shiftKey ? 10 : 1);
  const next = Math.round(currentFreqHz + delta);
  return Math.min(maxHz, Math.max(minHz, next));
}

/**
 * Map a keyboard event to a global CQ Studio shortcut action.
 *
 * - `Escape` is always handled so overlays/focus can be dismissed from anywhere.
 * - `ArrowLeft` / `ArrowRight` (`Shift` for 10×) and `M` are ignored when focus
 *   is inside `<input>`, `<textarea>`, `<select>`, or contentEditable elements,
 *   or when Ctrl/Meta/Alt modifiers are held.
 */
export function resolveStudioShortcut(ev: KeyboardEventLike): StudioShortcutAction {
  if (ev.key === "Escape") {
    return { type: "escape" };
  }

  if (ev.ctrlKey || ev.metaKey || ev.altKey) {
    return null;
  }

  if (isEditableTarget(ev.target)) {
    return null;
  }

  if (ev.key === "ArrowLeft") {
    return { type: "step_freq", direction: -1, fast: Boolean(ev.shiftKey) };
  }
  if (ev.key === "ArrowRight") {
    return { type: "step_freq", direction: 1, fast: Boolean(ev.shiftKey) };
  }
  if (ev.key === "m" || ev.key === "M") {
    return { type: "toggle_mute" };
  }

  return null;
}
