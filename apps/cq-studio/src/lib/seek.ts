import { sortedFiniteBins } from "./autoRange";

export const SEEK_THRESHOLD_DB = 8;
/** Below-threshold gap (bins) still treated as part of the same signal. */
const MERGE_GAP_BINS = 3;
/** Bins each side of the centre ignored as the SDR's DC spike. */
const DC_SKIP_BINS = 1;

export interface SeekSpectrum {
  bins: ArrayLike<number>;
  centerFreqHz: number;
  sampleRateHz: number;
}

/**
 * Find the next signal left (`-1`) or right (`1`) of `currentFreqHz`.
 *
 * A signal is a run of bins at least `thresholdDb` above the median noise floor,
 * represented by its strongest bin. The signal covering the current frequency
 * (widened by `guardHz`) is skipped. Returns the peak frequency in Hz, or `null`
 * when the visible span holds no further signal in that direction.
 */
export function findSeekPeak(
  spectrum: SeekSpectrum,
  currentFreqHz: number,
  direction: -1 | 1,
  options: { thresholdDb?: number; guardHz?: number } = {},
): number | null {
  const { bins, centerFreqHz, sampleRateHz } = spectrum;
  const count = bins.length;
  if (
    count === 0 ||
    !Number.isFinite(currentFreqHz) ||
    !Number.isFinite(centerFreqHz) ||
    !Number.isFinite(sampleRateHz) ||
    sampleRateHz <= 0
  ) {
    return null;
  }
  const sorted = sortedFiniteBins(bins);
  if (sorted.length === 0) return null;
  const threshold = sorted[Math.floor(sorted.length / 2)] + (options.thresholdDb ?? SEEK_THRESHOLD_DB);

  const binHz = sampleRateHz / count;
  const freqOf = (i: number) => centerFreqHz - sampleRateHz / 2 + i * binHz;
  const dcBin = Math.floor(count / 2);
  const guardHz = Math.max(2 * binHz, options.guardHz ?? 0);

  const signals: { lo: number; hi: number; peak: number }[] = [];
  for (let i = 0; i < count; i += 1) {
    if (Math.abs(i - dcBin) <= DC_SKIP_BINS) continue;
    const value = bins[i];
    if (!Number.isFinite(value) || value < threshold) continue;
    const last = signals[signals.length - 1];
    if (last && i - last.hi - 1 <= MERGE_GAP_BINS) {
      last.hi = i;
      if (value > bins[last.peak]) last.peak = i;
    } else {
      signals.push({ lo: i, hi: i, peak: i });
    }
  }

  const candidates = signals
    .filter((s) => currentFreqHz < freqOf(s.lo) - guardHz || currentFreqHz > freqOf(s.hi) + guardHz)
    .map((s) => Math.round(freqOf(s.peak)))
    .filter((f) => (direction > 0 ? f > currentFreqHz : f < currentFreqHz));
  if (candidates.length === 0) return null;
  return direction > 0 ? candidates[0] : candidates[candidates.length - 1];
}
