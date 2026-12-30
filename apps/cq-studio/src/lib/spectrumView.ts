/** The part of the captured span on screen, wheel/pan/minimap math, and measurements. Client side only. */

export interface View {
  /** 1 shows the whole sample rate. */
  zoom: number;
  /** Middle of the view, from the middle of the capture. */
  panHz: number;
}

export const FULL_VIEW: View = { zoom: 1, panHz: 0 };

/** Upper receiver frequency bound matching bookmarks / dial limits (6 GHz). */
export const MAX_SPECTRUM_FREQ_HZ = 6_000_000_000;

/** Fewest bins worth stretching over the screen. */
const MIN_VISIBLE_BINS = 32;

/** Standard WheelEvent.deltaMode constants. */
export const DOM_DELTA_PIXEL = 0;
export const DOM_DELTA_LINE = 1;
export const DOM_DELTA_PAGE = 2;

const WHEEL_LINE_PX = 32;
const WHEEL_DEFAULT_PAGE_PX = 320;
const WHEEL_MAX_ABS_PX = 600;
const DEFAULT_ZOOM_SENSITIVITY = 0.0026;

/** How many hardware capture spans the overview minimap displays at once. */
export const MINIMAP_CONTEXT_MULT = 3;

export function clampView(view: View, sampleRateHz: number, binCount: number): View {
  const safeRate = Number.isFinite(sampleRateHz) && sampleRateHz > 0 ? sampleRateHz : 1;
  const maxZoom = Math.max(1, binCount / MIN_VISIBLE_BINS);
  const rawZoom = Number.isFinite(view.zoom) ? view.zoom : 1;
  const zoom = Math.min(maxZoom, Math.max(1, rawZoom));
  const limit = (safeRate - safeRate / zoom) / 2;
  const rawPan = Number.isFinite(view.panHz) ? view.panHz : 0;
  return { zoom, panHz: Math.min(limit, Math.max(-limit, rawPan)) };
}

export function viewRange(centerHz: number, sampleRateHz: number, view: View): { loHz: number; hiHz: number } {
  const span = sampleRateHz / view.zoom;
  const loHz = centerHz + view.panHz - span / 2;
  return { loHz, hiHz: loHz + span };
}

/** Zoom by `factor`, keeping what is at `frac` (0..1 across the view) where it is. */
export function zoomAt(view: View, frac: number, factor: number, sampleRateHz: number, binCount: number): View {
  if (!Number.isFinite(factor) || factor <= 0 || !Number.isFinite(sampleRateHz) || sampleRateHz <= 0) {
    return clampView(view, sampleRateHz, binCount);
  }
  const safeFrac = Math.min(1, Math.max(0, Number.isFinite(frac) ? frac : 0.5));
  const current = clampView(view, sampleRateHz, binCount);
  const zoom = clampView({ zoom: current.zoom * factor, panHz: 0 }, sampleRateHz, binCount).zoom;
  const panHz = current.panHz + (safeFrac - 0.5) * (sampleRateHz / current.zoom - sampleRateHz / zoom);
  return clampView({ zoom, panHz }, sampleRateHz, binCount);
}

/**
 * Normalize a WheelEvent delta across `DOM_DELTA_PIXEL`, `DOM_DELTA_LINE`, and `DOM_DELTA_PAGE`
 * into bounded pixel-equivalent travel so discrete mouse wheels and trackpad micro-deltas feel uniform.
 */
export function normalizeWheelDelta(delta: number, deltaMode: number, pagePx = WHEEL_DEFAULT_PAGE_PX): number {
  if (!Number.isFinite(delta) || delta === 0) return 0;
  const safePage = Number.isFinite(pagePx) && pagePx > 0 ? pagePx : WHEEL_DEFAULT_PAGE_PX;
  let px: number;
  if (deltaMode === DOM_DELTA_LINE) px = delta * WHEEL_LINE_PX;
  else if (deltaMode === DOM_DELTA_PAGE) px = delta * safePage;
  else px = delta;
  return Math.max(-WHEEL_MAX_ABS_PX, Math.min(WHEEL_MAX_ABS_PX, px));
}

/** Smooth exponential zoom multiplier for a wheel delta (`deltaY < 0` zooms in, `> 0` zooms out). */
export function wheelZoomFactor(
  deltaY: number,
  deltaMode: number,
  sensitivity = DEFAULT_ZOOM_SENSITIVITY,
  pagePx = WHEEL_DEFAULT_PAGE_PX,
): number {
  const normPx = normalizeWheelDelta(deltaY, deltaMode, pagePx);
  if (normPx === 0) return 1;
  const safeSens = Number.isFinite(sensitivity) && sensitivity > 0 ? sensitivity : DEFAULT_ZOOM_SENSITIVITY;
  return Math.exp(-normPx * safeSens);
}

/** Concise tabular zoom readout: `1.0×`, `2.5×`, `16×`. */
export function formatZoomLabel(zoom: number): string {
  const safe = Number.isFinite(zoom) && zoom >= 1 ? zoom : 1;
  return safe < 10 ? `${safe.toFixed(1)}×` : `${Math.round(safe)}×`;
}

export interface PanOverflowResult {
  view: View;
  centerHz: number;
  retuned: boolean;
}

/**
 * Pan the viewport by `deltaHz` (positive = higher frequency).
 * Absorbs travel inside the captured span (`view.panHz`) first; any overflow beyond the capture
 * edge (including any pan at `1×` zoom) smoothly shifts the receiver LO (`centerHz`).
 */
export function panWithOverflow(
  view: View,
  deltaHz: number,
  centerHz: number,
  sampleRateHz: number,
  binCount: number,
  maxFreqHz = MAX_SPECTRUM_FREQ_HZ,
): PanOverflowResult {
  const current = clampView(view, sampleRateHz, binCount);
  if (!Number.isFinite(deltaHz) || deltaHz === 0 || !Number.isFinite(centerHz)) {
    return { view: current, centerHz, retuned: false };
  }
  const limit = (sampleRateHz - sampleRateHz / current.zoom) / 2;
  const rawPan = current.panHz + deltaHz;
  const clampedPan = Math.min(limit, Math.max(-limit, rawPan));
  const overflowHz = rawPan - clampedPan;
  if (Math.abs(overflowHz) < 0.5) {
    return { view: { zoom: current.zoom, panHz: clampedPan }, centerHz, retuned: false };
  }
  const nextCenter = Math.min(maxFreqHz, Math.max(0, Math.round(centerHz + overflowHz)));
  return {
    view: { zoom: current.zoom, panHz: clampedPan },
    centerHz: nextCenter,
    retuned: nextCenter !== Math.round(centerHz),
  };
}

export interface MinimapRange {
  loHz: number;
  hiHz: number;
  centerHz: number;
  spanHz: number;
}

/** Compute the wide frequency context window shown by the bottom spectrum minimap. */
export function minimapRange(
  anchorCenterHz: number,
  sampleRateHz: number,
  mult = MINIMAP_CONTEXT_MULT,
): MinimapRange {
  const safeRate = Number.isFinite(sampleRateHz) && sampleRateHz > 0 ? sampleRateHz : 1;
  const safeMult = Number.isFinite(mult) && mult >= 1 ? mult : MINIMAP_CONTEXT_MULT;
  const spanHz = safeRate * safeMult;
  const safeAnchor = Number.isFinite(anchorCenterHz) ? Math.max(0, anchorCenterHz) : 0;
  const centerHz = Math.max(spanHz / 2, safeAnchor);
  const loHz = centerHz - spanHz / 2;
  return { loHz, hiHz: loHz + spanHz, centerHz, spanHz };
}

/**
 * Keep the minimap anchor stable during local pans so the lens visibly moves across the strip,
 * recentering smoothly once the live capture nears either edge or jumps far away.
 */
export function reconcileMinimapAnchor(
  anchorCenterHz: number | null,
  currentCenterHz: number,
  sampleRateHz: number,
  mult = MINIMAP_CONTEXT_MULT,
): number {
  if (!Number.isFinite(currentCenterHz)) return anchorCenterHz ?? 0;
  if (anchorCenterHz === null || !Number.isFinite(anchorCenterHz)) return currentCenterHz;
  const safeRate = Number.isFinite(sampleRateHz) && sampleRateHz > 0 ? sampleRateHz : 1;
  const safeMult = Number.isFinite(mult) && mult >= 1 ? mult : MINIMAP_CONTEXT_MULT;
  // Recenter when the captured window edge comes within 10% of the minimap edge.
  const margin = Math.max(safeRate * 0.15, (safeRate * (safeMult - 1)) / 2 - safeRate * 0.15);
  if (Math.abs(currentCenterHz - anchorCenterHz) > margin) {
    return currentCenterHz;
  }
  return anchorCenterHz;
}

/** Map a normalized `[0, 1]` position across the minimap track to an RF frequency in Hz. */
export function minimapFractionToHz(frac: number, loHz: number, hiHz: number): number {
  if (!Number.isFinite(loHz) || !Number.isFinite(hiHz) || hiHz <= loHz) return loHz;
  const clamped = Math.min(1, Math.max(0, Number.isFinite(frac) ? frac : 0.5));
  return loHz + clamped * (hiHz - loHz);
}

/** Map an RF frequency in Hz to a normalized position across the minimap track (not clamped). */
export function hzToMinimapFraction(hz: number, loHz: number, hiHz: number): number {
  if (!Number.isFinite(hz) || !Number.isFinite(loHz) || !Number.isFinite(hiHz) || hiHz <= loHz) return 0.5;
  return (hz - loHz) / (hiHz - loHz);
}

/**
 * Click-to-jump on the minimap:
 * - If zoomed in and `targetHz` lies inside the live capture's pan range, jump `view.panHz` instantly.
 * - Otherwise retune LO (`centerHz`) to `targetHz` centered (`panHz = 0`) for maximum pan room.
 */
export function minimapJump(
  targetHz: number,
  view: View,
  captureCenterHz: number,
  sampleRateHz: number,
  binCount: number,
  maxFreqHz = MAX_SPECTRUM_FREQ_HZ,
): PanOverflowResult {
  const current = clampView(view, sampleRateHz, binCount);
  if (!Number.isFinite(targetHz) || !Number.isFinite(captureCenterHz) || sampleRateHz <= 0) {
    return { view: current, centerHz: captureCenterHz, retuned: false };
  }
  const clampedTarget = Math.min(maxFreqHz, Math.max(0, Math.round(targetHz)));
  const limit = (sampleRateHz - sampleRateHz / current.zoom) / 2;
  const desiredPan = clampedTarget - captureCenterHz;
  if (current.zoom > 1.001 && Math.abs(desiredPan) <= limit) {
    return {
      view: { zoom: current.zoom, panHz: desiredPan },
      centerHz: captureCenterHz,
      retuned: false,
    };
  }
  return {
    view: { zoom: current.zoom, panHz: 0 },
    centerHz: clampedTarget,
    retuned: clampedTarget !== Math.round(captureCenterHz),
  };
}

/**
 * Continuous lens scrub on the minimap to a desired viewport center `targetCenterHz`:
 * moves `view.panHz` inside the live capture first and smoothly pulls `centerHz` once outside.
 */
export function minimapScrub(
  targetCenterHz: number,
  view: View,
  captureCenterHz: number,
  sampleRateHz: number,
  binCount: number,
  maxFreqHz = MAX_SPECTRUM_FREQ_HZ,
): PanOverflowResult {
  const current = clampView(view, sampleRateHz, binCount);
  if (!Number.isFinite(targetCenterHz) || !Number.isFinite(captureCenterHz) || sampleRateHz <= 0) {
    return { view: current, centerHz: captureCenterHz, retuned: false };
  }
  const deltaHz = targetCenterHz - (captureCenterHz + current.panHz);
  return panWithOverflow(current, deltaHz, captureCenterHz, sampleRateHz, binCount, maxFreqHz);
}

/**
 * Resize the viewport lens by dragging its left or right handle in the minimap,
 * keeping the opposite edge anchored and clamping cleanly within the live capture span.
 */
export function minimapResizeLens(
  edge: "left" | "right",
  pointerHz: number,
  currentLoHz: number,
  currentHiHz: number,
  captureCenterHz: number,
  sampleRateHz: number,
  binCount: number,
): View {
  if (
    !Number.isFinite(pointerHz) ||
    !Number.isFinite(currentLoHz) ||
    !Number.isFinite(currentHiHz) ||
    !Number.isFinite(captureCenterHz) ||
    sampleRateHz <= 0
  ) {
    return FULL_VIEW;
  }
  const maxZoom = Math.max(1, binCount / MIN_VISIBLE_BINS);
  const minSpan = sampleRateHz / maxZoom;
  const capLo = captureCenterHz - sampleRateHz / 2;
  const capHi = captureCenterHz + sampleRateHz / 2;

  let nextLo = Math.max(capLo, Math.min(capHi, currentLoHz));
  let nextHi = Math.max(capLo, Math.min(capHi, currentHiHz));

  if (edge === "left") {
    nextLo = Math.max(capLo, Math.min(nextHi - minSpan, pointerHz));
  } else {
    nextHi = Math.min(capHi, Math.max(nextLo + minSpan, pointerHz));
  }

  const nextSpan = Math.max(minSpan, Math.min(sampleRateHz, nextHi - nextLo));
  const zoom = sampleRateHz / nextSpan;
  const panHz = (nextLo + nextHi) / 2 - captureCenterHz;
  return clampView({ zoom, panHz }, sampleRateHz, binCount);
}

export type MinimapHitZone = "left-edge" | "right-edge" | "lens" | "track";

/** Determine which interactive zone of the minimap a local pixel X hits. */
export function minimapHitTest(
  x: number,
  lensLeft: number,
  lensRight: number,
  handleHalfPx = 6,
  minResizablePx = 22,
): MinimapHitZone {
  const width = lensRight - lensLeft;
  if (width >= minResizablePx) {
    if (Math.abs(x - lensLeft) <= handleHalfPx) return "left-edge";
    if (Math.abs(x - lensRight) <= handleHalfPx) return "right-edge";
  }
  if (x >= lensLeft && x <= lensRight) return "lens";
  return "track";
}

export interface ClippedWaterfallRect {
  sx: number;
  sw: number;
  dx: number;
  dw: number;
}

/**
 * Compute exact source-bin and destination-pixel horizontal slice for drawing the rolling
 * waterfall canvas when optimistic panning temporarily shifts `[loHz, hiHz]` past the
 * captured frame `[captureLoHz, captureHiHz]`. Returns `null` if there is no overlap.
 */
export function clippedWaterfallRect(
  loHz: number,
  hiHz: number,
  captureLoHz: number,
  captureHiHz: number,
  binCount: number,
  plotLeft: number,
  plotW: number,
): ClippedWaterfallRect | null {
  const span = hiHz - loHz;
  const capSpan = captureHiHz - captureLoHz;
  if (span <= 0 || capSpan <= 0 || binCount <= 0 || plotW <= 0) return null;

  const visLo = Math.max(loHz, captureLoHz);
  const visHi = Math.min(hiHz, captureHiHz);
  if (visHi <= visLo) return null;

  const binHz = capSpan / binCount;
  const sx = Math.max(0, (visLo - captureLoHz) / binHz);
  const sxEnd = Math.min(binCount, (visHi - captureLoHz) / binHz);
  const sw = sxEnd - sx;
  if (sw <= 0) return null;

  const dx = plotLeft + ((visLo - loHz) / span) * plotW;
  const dw = ((visHi - visLo) / span) * plotW;
  if (dw <= 0) return null;

  return { sx, sw, dx, dw };
}

/** A frequency moved onto the nearest `SFFT` bin, which is all the data can resolve. */
export function snapToBin(hz: number, centerHz: number, sampleRateHz: number, binCount: number): number {
  const binHz = sampleRateHz / binCount;
  const first = centerHz - sampleRateHz / 2;
  return first + Math.round((hz - first) / binHz) * binHz;
}

export interface Marker {
  hz: number;
  /** When the waterfall row under it arrived; `null` in the spectrum pane. */
  timeMs: number | null;
}

export function caliper(a: Marker, b: Marker): { df: number; dt: number | null } {
  return {
    df: Math.abs(b.hz - a.hz),
    dt: a.timeMs === null || b.timeMs === null ? null : Math.abs(b.timeMs - a.timeMs) / 1000,
  };
}

/** Hz with every digit kept, grouped: `125000` -> `125 000 Hz`. */
export function formatDeltaHz(hz: number): string {
  return `${Number(hz.toFixed(1)).toString().replace(/\B(?=(\d{3})+(?!\d))/g, " ")} Hz`;
}
