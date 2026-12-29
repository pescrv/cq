/**
 * Pure helpers and constants for the Full level 3-tab Inspector Dock and StatusBar.
 * Bounds match `crates/cq-engine/src/audio_chain.rs` and `crates/cq-sentinel/src/serve.rs`.
 */
import type {
  BridgeLiveState,
  DemodMode,
  SFFT,
  SweepRequest,
  VfoSummary,
} from "../bridge/types";
import { MAX_FREQ_HZ } from "./bookmarks";

export type DockTab = "radio" | "memory" | "system";
export type FftWindowName = "rectangular" | "blackman" | "nuttall";
export type DeemphasisUs = 0 | 50 | 75;

export interface BandwidthRange {
  min: number;
  max: number;
  step: number;
  defaultHz: number;
}

/** Exact match with `LiveMode::bandwidth_range_hz` in `crates/cq-engine/src/audio_chain.rs`. */
export const BANDWIDTH_RANGES: Record<DemodMode, BandwidthRange> = {
  NFM: { min: 5_000, max: 50_000, step: 500, defaultHz: 12_500 },
  WFM: { min: 100_000, max: 250_000, step: 5_000, defaultHz: 180_000 },
  AM: { min: 2_000, max: 20_000, step: 500, defaultHz: 10_000 },
  SAM: { min: 2_000, max: 20_000, step: 500, defaultHz: 10_000 },
  USB: { min: 500, max: 6_000, step: 100, defaultHz: 2_700 },
  LSB: { min: 500, max: 6_000, step: 100, defaultHz: 2_700 },
  CW: { min: 50, max: 2_400, step: 50, defaultHz: 500 },
};

export function bandwidthRangeForMode(mode: string | undefined): BandwidthRange {
  const key = (mode ?? "NFM").toUpperCase() as DemodMode;
  return BANDWIDTH_RANGES[key] ?? BANDWIDTH_RANGES.NFM;
}

export function clampBandwidthForMode(mode: string | undefined, hz: number): number {
  const range = bandwidthRangeForMode(mode);
  if (!Number.isFinite(hz)) return range.defaultHz;
  const clamped = Math.min(range.max, Math.max(range.min, hz));
  return Math.round(clamped / range.step) * range.step;
}

export function formatBandwidthLabel(hz: number): string {
  if (!Number.isFinite(hz) || hz <= 0) return "—";
  if (hz >= 1000) {
    const khz = hz / 1000;
    return Number.isInteger(khz) ? `${khz} kHz` : `${khz.toFixed(1)} kHz`;
  }
  return `${Math.round(hz)} Hz`;
}

export const DEEMPHASIS_OPTIONS: readonly { value: DeemphasisUs; label: string }[] = [
  { value: 0, label: "Off" },
  { value: 50, label: "50 µs" },
  { value: 75, label: "75 µs" },
];

export const SAMPLE_RATE_OPTIONS: readonly { hz: number; label: string }[] = [
  { hz: 1_024_000, label: "1.024 MSPS" },
  { hz: 2_048_000, label: "2.048 MSPS" },
  { hz: 2_400_000, label: "2.400 MSPS" },
];

export const FFT_SIZE_OPTIONS: readonly number[] = [64, 128, 256, 512, 1024, 2048, 4096];

export const FFT_WINDOW_OPTIONS: readonly { value: FftWindowName; label: string }[] = [
  { value: "blackman", label: "Blackman" },
  { value: "nuttall", label: "Nuttall" },
  { value: "rectangular", label: "Rectangular" },
];

export const FFT_RATE_OPTIONS: readonly number[] = [5, 10, 15, 20, 30, 60];

export const FFT_DB_MIN_LIMIT = -160;
export const FFT_DB_MAX_LIMIT = 20;
export const FFT_MIN_SPAN_DB = 10;

export function clampFftRange(minDb: number, maxDb: number): { min: number; max: number } {
  const safeMin = Number.isFinite(minDb) ? minDb : -120;
  const safeMax = Number.isFinite(maxDb) ? maxDb : -20;
  const lo = Math.max(FFT_DB_MIN_LIMIT, Math.min(FFT_DB_MAX_LIMIT - FFT_MIN_SPAN_DB, Math.round(safeMin)));
  const hi = Math.min(FFT_DB_MAX_LIMIT, Math.max(lo + FFT_MIN_SPAN_DB, Math.round(safeMax)));
  return { min: lo, max: hi };
}

export function nextVfoName(existing: readonly Pick<VfoSummary, "name">[]): string {
  const names = new Set(existing.map((v) => v.name.toLowerCase()));
  for (let i = 2; i < 100; i += 1) {
    const candidate = `VFO ${i}`;
    if (!names.has(candidate.toLowerCase())) return candidate;
  }
  return `VFO ${Date.now() % 1000}`;
}

export interface SpectrumMetrics {
  peakDbfs: number | null;
  floorDbfs: number | null;
  binWidthHz: number | null;
}

/** Peak, median floor (dBFS), and bin width (Hz/bin) from a single `SFFT` frame. */
export function computeSpectrumMetrics(sfft: SFFT | null): SpectrumMetrics {
  if (!sfft || sfft.bins.length === 0) {
    return { peakDbfs: null, floorDbfs: null, binWidthHz: null };
  }
  let peak = -Infinity;
  const sorted: number[] = [];
  for (let i = 0; i < sfft.bins.length; i += 1) {
    const v = sfft.bins[i];
    if (!Number.isFinite(v)) continue;
    if (v > peak) peak = v;
    sorted.push(v);
  }
  const binWidthHz =
    sfft.binCount > 0 && Number.isFinite(sfft.sampleRateHz) && sfft.sampleRateHz > 0
      ? sfft.sampleRateHz / sfft.binCount
      : null;
  if (sorted.length === 0) {
    return { peakDbfs: null, floorDbfs: null, binWidthHz };
  }
  sorted.sort((a, b) => a - b);
  const floor = sorted[Math.floor(sorted.length * 0.25)];
  return {
    peakDbfs: peak,
    floorDbfs: floor,
    binWidthHz,
  };
}

export function totalDrops(live: BridgeLiveState | undefined): number {
  if (!live) return 0;
  return (
    (live.dspDroppedBlocks ?? 0) +
    (live.decoderDroppedBlocks ?? 0) +
    (live.sourceDiscontinuities ?? 0) +
    (live.clientDroppedEvents ?? 0) +
    (live.clientDroppedStrips ?? 0)
  );
}

export function formatSampleRateMsps(hz: number | undefined): string {
  if (hz === undefined || !Number.isFinite(hz) || hz <= 0) return "—";
  return `${(hz / 1_000_000).toFixed(3)} MSPS`;
}

export function formatBinWidth(hz: number | null): string {
  if (hz === null || !Number.isFinite(hz) || hz <= 0) return "—";
  if (hz >= 1000) return `${(hz / 1000).toFixed(2)} kHz/bin`;
  return `${Math.round(hz)} Hz/bin`;
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "—";
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function parseMhzToHz(raw: string): number | null {
  const num = Number(raw.trim());
  if (!Number.isFinite(num) || num <= 0) return null;
  const hz = Math.round(num * 1_000_000);
  if (hz <= 0 || hz > MAX_FREQ_HZ) return null;
  return hz;
}

export function validateSweepRange(
  startMhz: string,
  endMhz: string,
  dwellMsRaw: string,
): { ok: true; request: SweepRequest } | { ok: false; error: string } {
  const startHz = parseMhzToHz(startMhz);
  const endHz = parseMhzToHz(endMhz);
  if (startHz === null || endHz === null) {
    return { ok: false, error: "Invalid start/end MHz" };
  }
  if (endHz <= startHz) {
    return { ok: false, error: "End must be above start" };
  }
  const dwell = Math.round(Number(dwellMsRaw.trim()));
  if (!Number.isFinite(dwell) || dwell < 500 || dwell > 60_000) {
    return { ok: false, error: "Dwell must be 500–60000 ms" };
  }
  return {
    ok: true,
    request: { startHz, endHz, dwellMs: dwell },
  };
}

export function validateWindowWatch(
  centerMhz: string,
): { ok: true; centerHz: number } | { ok: false; error: string } {
  const centerHz = parseMhzToHz(centerMhz);
  if (centerHz === null) {
    return { ok: false, error: "Invalid center MHz" };
  }
  return { ok: true, centerHz };
}

export function clampReplaySeconds(seconds: number): number {
  if (!Number.isFinite(seconds)) return 30;
  return Math.min(60, Math.max(15, Math.round(seconds)));
}
