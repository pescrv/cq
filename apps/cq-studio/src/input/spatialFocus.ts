/** Moving a focus ring across the screen with a D-pad, and acting on what it is on. */

export type Direction = "up" | "down" | "left" | "right";

export interface Box {
  left: number;
  top: number;
  width: number;
  height: number;
}

/** Index of the best box from `from` in a direction, or -1. Sideways distance weighs more. */
export function pickNeighbour(from: Box, boxes: readonly Box[], direction: Direction): number {
  const centre = (b: Box) => [b.left + b.width / 2, b.top + b.height / 2];
  const [cx, cy] = centre(from);
  let best = -1;
  let bestScore = Infinity;
  boxes.forEach((box, i) => {
    const [x, y] = centre(box);
    const horizontal = direction === "left" || direction === "right";
    const sign = direction === "right" || direction === "down" ? 1 : -1;
    const ahead = sign * (horizontal ? x - cx : y - cy);
    if (ahead <= 4) return;
    const score = ahead + Math.abs(horizontal ? y - cy : x - cx) * 2.4;
    if (score < bestScore) {
      best = i;
      bestScore = score;
    }
  });
  return best;
}

const FOCUSABLE = [
  "button:not([disabled])",
  "a[href]",
  "input:not([disabled]):not([type=hidden])",
  "select:not([disabled])",
  "textarea:not([disabled])",
  '[tabindex]:not([tabindex="-1"])',
].join(",");

const MARK = "data-gamepad-focused";

const shown = (el: Element) => {
  const r = el.getBoundingClientRect();
  return r.width > 0 && r.height > 0 && getComputedStyle(el).visibility !== "hidden";
};

/** The dialog on top, if any: focus and buttons stay inside it. */
export function openDialog(): HTMLDialogElement | null {
  const open = document.querySelectorAll<HTMLDialogElement>("dialog[open]");
  return open[open.length - 1] ?? null;
}

const candidates = () => Array.from((openDialog() ?? document).querySelectorAll<HTMLElement>(FOCUSABLE)).filter(shown);

function focused(): HTMLElement | null {
  const el = document.querySelector<HTMLElement>(`[${MARK}]`);
  return el && shown(el) ? el : null;
}

export function clearFocus(): void {
  document.querySelectorAll<HTMLElement>(`[${MARK}]`).forEach((el) => {
    el.removeAttribute(MARK);
    // Left focused it would swallow the keyboard's arrows and Space.
    el.blur();
  });
}

function setFocus(el: HTMLElement): void {
  clearFocus();
  el.setAttribute(MARK, "true");
  el.focus({ preventScroll: true });
  el.scrollIntoView({ block: "nearest", inline: "nearest" });
}

export function moveFocus(direction: Direction): void {
  const all = candidates();
  const current = focused();
  if (!current || !all.includes(current)) {
    if (all[0]) setFocus(all[0]);
    return;
  }
  // Sideways on a slider moves the slider.
  if (current instanceof HTMLInputElement && current.type === "range" && (direction === "left" || direction === "right")) {
    const before = current.value;
    if (direction === "right") current.stepUp();
    else current.stepDown();
    const next = current.value;
    if (next === before) return;
    // React only notices a value written through the native setter.
    const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
    current.value = before;
    set?.call(current, next);
    current.dispatchEvent(new Event("input", { bubbles: true }));
    return;
  }
  const others = all.filter((el) => el !== current);
  const i = pickNeighbour(
    current.getBoundingClientRect(),
    others.map((el) => el.getBoundingClientRect()),
    direction,
  );
  if (i >= 0) setFocus(others[i]);
}

export function activateFocus(): void {
  const el = focused();
  if (!el || !candidates().includes(el)) {
    const first = candidates()[0];
    if (first) setFocus(first);
  } else if (el instanceof HTMLSelectElement) {
    // A native list cannot be opened by script: each press takes the next option.
    if (el.options.length === 0) return;
    el.selectedIndex = (el.selectedIndex + 1) % el.options.length;
    el.dispatchEvent(new Event("change", { bubbles: true }));
  } else {
    el.click();
  }
}

function scrolls(el: Element): boolean {
  return el.scrollHeight > el.clientHeight + 4 && /auto|scroll/.test(getComputedStyle(el).overflowY);
}

/** Scrolls what holds the focus, else the first panel on screen that can. */
export function scrollFocused(deltaPx: number): void {
  let node: Element | null = focused();
  while (node && !scrolls(node)) node = node.parentElement;
  const dialog = openDialog();
  node ??=
    Array.from((dialog ?? document).querySelectorAll(".f-list, .f-col, .f-main, .table-wrap")).find(scrolls) ??
    dialog ??
    document.scrollingElement;
  if (node) node.scrollTop += deltaPx;
}
