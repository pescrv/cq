import type { SFFT } from "../bridge/types.ts";

export type SpectrumSmoothingPresetId = "off" | "light" | "medium";

export interface SpectrumSmoothingMeta {
  id: SpectrumSmoothingPresetId;
  label: string;
  alpha: number;
}

export const SPECTRUM_SMOOTHING_PRESETS: readonly SpectrumSmoothingMeta[] = [
  { id: "off", label: "Off", alpha: 1.0 },
  { id: "light", label: "Light", alpha: 0.45 },
  { id: "medium", label: "Med", alpha: 0.25 },
];

export const DEFAULT_SPECTRUM_SMOOTHING: SpectrumSmoothingPresetId = "off";

export function isValidSmoothingPresetId(raw: unknown): raw is SpectrumSmoothingPresetId {
  return raw === "off" || raw === "light" || raw === "medium";
}

export function smoothingAlphaForPreset(id: SpectrumSmoothingPresetId): number {
  switch (id) {
    case "light":
      return 0.45;
    case "medium":
      return 0.25;
    case "off":
    default:
      return 1.0;
  }
}

/**
 * Pure exponential moving average step for spectrum bins.
 * When `alpha >= 1` or `prev` is null / length-mismatched, copies `raw` verbatim.
 */
export function applySpectrumEma(
  raw: Float32Array,
  prev: Float32Array | null,
  alpha: number,
): Float32Array {
  const n = raw.length;
  const out = prev && prev.length === n ? prev : new Float32Array(n);
  if (!Number.isFinite(alpha) || alpha >= 1 || !prev || prev.length !== n) {
    out.set(raw);
    return out;
  }
  const a = Math.max(0.01, alpha);
  const inv = 1 - a;
  for (let i = 0; i < n; i += 1) {
    const x = raw[i];
    const p = prev[i];
    out[i] = Number.isFinite(p) ? a * x + inv * p : x;
  }
  return out;
}

/**
 * Stateful EMA smoother for the top spectrum trace.
 * Reuses a single `Float32Array` across frames and resets immediately when
 * `centerFreqHz`, `sampleRateHz`, or `bins.length` changes.
 */
export class SpectrumSmoother {
  private buf: Float32Array | null = null;
  private centerFreqHz = NaN;
  private sampleRateHz = NaN;
  private binCount = 0;

  reset(): void {
    this.buf = null;
    this.centerFreqHz = NaN;
    this.sampleRateHz = NaN;
    this.binCount = 0;
  }

  update(frame: SFFT, preset: SpectrumSmoothingPresetId): Float32Array {
    const alpha = smoothingAlphaForPreset(preset);
    if (alpha >= 1) {
      this.reset();
      return frame.bins;
    }
    const geometryChanged =
      !this.buf ||
      this.binCount !== frame.bins.length ||
      this.centerFreqHz !== frame.centerFreqHz ||
      this.sampleRateHz !== frame.sampleRateHz;
    if (geometryChanged) {
      this.buf = applySpectrumEma(frame.bins, null, 1.0);
      this.binCount = frame.bins.length;
      this.centerFreqHz = frame.centerFreqHz;
      this.sampleRateHz = frame.sampleRateHz;
      return this.buf;
    }
    this.buf = applySpectrumEma(frame.bins, this.buf, alpha);
    return this.buf;
  }
}
