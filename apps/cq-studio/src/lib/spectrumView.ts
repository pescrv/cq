/** The part of the captured span on screen, and measurements on it. Client side only. */

export interface View {
  /** 1 shows the whole sample rate. */
  zoom: number;
  /** Middle of the view, from the middle of the capture. */
  panHz: number;
}

export const FULL_VIEW: View = { zoom: 1, panHz: 0 };

/** Fewest bins worth stretching over the screen. */
const MIN_VISIBLE_BINS = 32;

export function clampView(view: View, sampleRateHz: number, binCount: number): View {
  const maxZoom = Math.max(1, binCount / MIN_VISIBLE_BINS);
  const zoom = Math.min(maxZoom, Math.max(1, view.zoom));
  const limit = (sampleRateHz - sampleRateHz / zoom) / 2;
  return { zoom, panHz: Math.min(limit, Math.max(-limit, view.panHz)) };
}

export function viewRange(centerHz: number, sampleRateHz: number, view: View): { loHz: number; hiHz: number } {
  const span = sampleRateHz / view.zoom;
  const loHz = centerHz + view.panHz - span / 2;
  return { loHz, hiHz: loHz + span };
}

/** Zoom by `factor`, keeping what is at `frac` (0..1 across the view) where it is. */
export function zoomAt(view: View, frac: number, factor: number, sampleRateHz: number, binCount: number): View {
  const zoom = clampView({ zoom: view.zoom * factor, panHz: 0 }, sampleRateHz, binCount).zoom;
  const panHz = view.panHz + (frac - 0.5) * (sampleRateHz / view.zoom - sampleRateHz / zoom);
  return clampView({ zoom, panHz }, sampleRateHz, binCount);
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
