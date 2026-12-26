import { validateDbRange, type DbRange } from "./waterfallPresets";

export const AUTO_DB_LOW_PERCENTILE = 0.05;
export const AUTO_DB_HIGH_PERCENTILE = 0.99;
export const AUTO_DB_LOW_MARGIN = 5;
export const AUTO_DB_HIGH_MARGIN = 10;
export const AUTO_DB_FLOOR = -160;
export const AUTO_DB_CEIL = 20;
export const AUTO_DB_MIN_SPAN = 30;

/** Sorted copy of the finite values in `bins`. */
export function sortedFiniteBins(bins: ArrayLike<number>): number[] {
  return Array.from(bins).filter(Number.isFinite).sort((a, b) => a - b);
}

/**
 * Derive a waterfall dBFS range from the percentiles of one live `SFFT` frame:
 * ~5th percentile minus a margin to ~99th percentile plus a margin, clamped to
 * sane bounds. Returns `null` when the frame has no finite bins.
 */
export function computeAutoDbRange(bins: ArrayLike<number>): DbRange | null {
  const sorted = sortedFiniteBins(bins);
  if (sorted.length === 0) return null;
  const at = (p: number) => sorted[Math.round(p * (sorted.length - 1))];
  const clamp = (v: number) => Math.min(AUTO_DB_CEIL, Math.max(AUTO_DB_FLOOR, v));

  let minDb = clamp(Math.floor(at(AUTO_DB_LOW_PERCENTILE) - AUTO_DB_LOW_MARGIN));
  const maxDb = clamp(
    Math.max(Math.ceil(at(AUTO_DB_HIGH_PERCENTILE) + AUTO_DB_HIGH_MARGIN), minDb + AUTO_DB_MIN_SPAN),
  );
  minDb = Math.min(minDb, maxDb - AUTO_DB_MIN_SPAN);
  return validateDbRange(minDb, maxDb);
}
