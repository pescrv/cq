import type { SFFT } from "../bridge/types";

// ---------------------------------------------------------------------------
// S-Meter helpers (dBFS -> percent, S-units, formatting, peak-hold decay)
// ---------------------------------------------------------------------------

export const S_METER_MIN_DBFS = -120;
export const S_METER_MAX_DBFS = 0;
export const S_METER_S9_DBFS = -73;
export const S_METER_PEAK_DECAY_DB = 0.8;

/** Map a dBFS reading to a clamped `[0, 100]` bar percentage. */
export function dbToPercent(
  db: number,
  minDb = S_METER_MIN_DBFS,
  maxDb = S_METER_MAX_DBFS,
): number {
  if (
    !Number.isFinite(db) ||
    !Number.isFinite(minDb) ||
    !Number.isFinite(maxDb) ||
    maxDb <= minDb
  ) {
    return 0;
  }
  return Math.min(100, Math.max(0, ((db - minDb) / (maxDb - minDb)) * 100));
}

/**
 * Convert a dBFS reading to an amateur-radio S-unit string (`S1`..`S9`, `S9+N`).
 * Uses the HF standard S9 = -73 dBm/dBFS with 6 dB per S-unit below S9.
 * Returns `"—"` for non-finite values.
 */
export function dbToSUnit(db: number): string {
  if (!Number.isFinite(db)) return "—";
  if (db >= S_METER_S9_DBFS) {
    const over = Math.round(db - S_METER_S9_DBFS);
    return over > 0 ? `S9+${over}` : "S9";
  }
  const s = Math.max(1, Math.min(9, Math.round((db + 127) / 6)));
  return `S${s}`;
}

/** Format a dBFS reading safely, returning `"— dBFS"` for non-finite inputs. */
export function formatDbfs(db: number, digits = 1): string {
  if (!Number.isFinite(db)) return "— dBFS";
  return `${db.toFixed(digits)} dBFS`;
}

/**
 * Advance peak-hold decay by one tick while tracking finite incoming samples.
 * Returns `null` when neither the prior peak nor the incoming sample is finite.
 */
export function stepPeakHoldDb(
  currentPeakDb: number | null,
  sampleDb: number | null | undefined,
  decayDb = S_METER_PEAK_DECAY_DB,
  minDb = S_METER_MIN_DBFS,
): number | null {
  const hasSample = sampleDb !== null && sampleDb !== undefined && Number.isFinite(sampleDb);
  if (currentPeakDb === null || !Number.isFinite(currentPeakDb)) {
    return hasSample ? Math.max(minDb, sampleDb) : null;
  }
  const safeDecay = Number.isFinite(decayDb) && decayDb > 0 ? decayDb : 0;
  const decayed = Math.max(minDb, currentPeakDb - safeDecay);
  if (hasSample && sampleDb > decayed) {
    return sampleDb;
  }
  return decayed;
}

// ---------------------------------------------------------------------------
// Spectrum / Waterfall layout, colormap LUT, and coordinate mapping helpers
// ---------------------------------------------------------------------------

export const SPECTRUM_LEFT_PAD = 46;
export const SPECTRUM_RIGHT_PAD = 12;
export const SPECTRUM_TOP_PAD = 10;
export const SPECTRUM_AXIS_HEIGHT = 22;
export const SPECTRUM_RATIO = 0.42;

export interface SpectrumLayout {
  plotW: number;
  specH: number;
  wfTop: number;
  wfH: number;
}

/** Compute pixel geometry for the split spectrum/waterfall canvas. */
export function computeSpectrumLayout(width: number, height: number): SpectrumLayout {
  const safeW = Number.isFinite(width) ? width : 0;
  const safeH = Number.isFinite(height) ? height : 0;
  const plotW = Math.max(64, safeW - SPECTRUM_LEFT_PAD - SPECTRUM_RIGHT_PAD);
  const specH = Math.max(
    70,
    Math.floor((safeH - SPECTRUM_TOP_PAD - SPECTRUM_AXIS_HEIGHT) * SPECTRUM_RATIO),
  );
  const wfTop = SPECTRUM_TOP_PAD + specH + SPECTRUM_AXIS_HEIGHT;
  const wfH = Math.max(60, safeH - wfTop);
  return { plotW, specH, wfTop, wfH };
}

/**
 * Build the 256-entry RGB lookup table (deep navy -> teal -> cyan -> amber -> white).
 * Used strictly to color-map live `SFFT` dBFS bins — zero synthetic pixels.
 */
export function buildWaterfallColorLut(): Uint8Array {
  const stops: Array<[number, number, number, number]> = [
    [0.0, 6, 10, 18],
    [0.2, 12, 34, 62],
    [0.42, 16, 86, 108],
    [0.64, 34, 178, 170],
    [0.82, 234, 179, 8],
    [0.94, 249, 115, 22],
    [1.0, 255, 251, 235],
  ];
  const lut = new Uint8Array(256 * 3);
  for (let i = 0; i < 256; i += 1) {
    const t = i / 255;
    let a = stops[0];
    let b = stops[stops.length - 1];
    for (let s = 0; s < stops.length - 1; s += 1) {
      if (t >= stops[s][0] && t <= stops[s + 1][0]) {
        a = stops[s];
        b = stops[s + 1];
        break;
      }
    }
    const span = Math.max(1e-6, b[0] - a[0]);
    const k = (t - a[0]) / span;
    lut[i * 3] = Math.round(a[1] + (b[1] - a[1]) * k);
    lut[i * 3 + 1] = Math.round(a[2] + (b[2] - a[2]) * k);
    lut[i * 3 + 2] = Math.round(a[3] + (b[3] - a[3]) * k);
  }
  return lut;
}

export const WATERFALL_COLOR_LUT: Uint8Array = buildWaterfallColorLut();

/**
 * Normalize a dBFS value into `[0, 1]` against `[minDb, maxDb]`.
 * Non-finite inputs (`NaN`, `±Infinity`) safely return `0`.
 * When `maxDb <= minDb`, the span is floored to `1 dB` to match axis rendering.
 */
export function normalizeDb(value: number, minDb: number, maxDb: number): number {
  if (!Number.isFinite(value) || !Number.isFinite(minDb) || !Number.isFinite(maxDb)) {
    return 0;
  }
  const safeMax = Math.max(minDb + 1, maxDb);
  const span = safeMax - minDb;
  return Math.min(1, Math.max(0, (value - minDb) / span));
}

/** Map a dBFS value to a clamped integer LUT entry index in `[0, 255]`. */
export function dbToLutIndex(value: number, minDb: number, maxDb: number): number {
  const norm = normalizeDb(value, minDb, maxDb);
  return Math.min(255, Math.max(0, Math.round(norm * 255)));
}

/** Look up an `[r, g, b]` tuple for a dBFS bin value in the waterfall LUT. */
export function sampleWaterfallRgb(
  value: number,
  minDb: number,
  maxDb: number,
  lut: Uint8Array = WATERFALL_COLOR_LUT,
): [number, number, number] {
  const offset = dbToLutIndex(value, minDb, maxDb) * 3;
  return [lut[offset], lut[offset + 1], lut[offset + 2]];
}

/** Map an RF frequency (Hz) to a canvas X coordinate inside the plot area. */
export function frequencyToX(
  freqHz: number,
  centerFreqHz: number,
  sampleRateHz: number,
  plotW: number,
  leftPad = SPECTRUM_LEFT_PAD,
): number | null {
  if (
    !Number.isFinite(freqHz) ||
    !Number.isFinite(centerFreqHz) ||
    !Number.isFinite(sampleRateHz) ||
    !Number.isFinite(plotW) ||
    !Number.isFinite(leftPad) ||
    sampleRateHz <= 0 ||
    plotW <= 0
  ) {
    return null;
  }
  const startFreq = centerFreqHz - sampleRateHz / 2;
  return leftPad + ((freqHz - startFreq) / sampleRateHz) * plotW;
}

/** Map a canvas X coordinate inside the plot area to a rounded RF frequency (Hz). */
export function xToFrequency(
  x: number,
  centerFreqHz: number,
  sampleRateHz: number,
  plotW: number,
  leftPad = SPECTRUM_LEFT_PAD,
): number | null {
  if (
    !Number.isFinite(x) ||
    !Number.isFinite(centerFreqHz) ||
    !Number.isFinite(sampleRateHz) ||
    !Number.isFinite(plotW) ||
    !Number.isFinite(leftPad) ||
    sampleRateHz <= 0 ||
    plotW <= 0
  ) {
    return null;
  }
  if (x < leftPad || x > leftPad + plotW) return null;
  const frac = (x - leftPad) / plotW;
  const startFreq = centerFreqHz - sampleRateHz / 2;
  return Math.round(startFreq + frac * sampleRateHz);
}

/**
 * Convert a canvas-relative pointer coordinate `(x, y)` into RF frequency (Hz)
 * and, when inside the upper spectrum pane, the corresponding dBFS value.
 */
export function canvasPointToFreqDb(
  x: number,
  y: number,
  rectWidth: number,
  rectHeight: number,
  sfft: Pick<SFFT, "centerFreqHz" | "sampleRateHz" | "minDb" | "maxDb">,
): { freqHz: number; db: number | null } | null {
  const layout = computeSpectrumLayout(rectWidth, rectHeight);
  const freqHz = xToFrequency(x, sfft.centerFreqHz, sfft.sampleRateHz, layout.plotW);
  if (freqHz === null) return null;

  let db: number | null = null;
  if (
    Number.isFinite(y) &&
    y >= SPECTRUM_TOP_PAD &&
    y <= SPECTRUM_TOP_PAD + layout.specH &&
    Number.isFinite(sfft.minDb) &&
    Number.isFinite(sfft.maxDb)
  ) {
    const safeMax = Math.max(sfft.minDb + 1, sfft.maxDb);
    const dbFrac = 1 - (y - SPECTRUM_TOP_PAD) / layout.specH;
    db = sfft.minDb + dbFrac * (safeMax - sfft.minDb);
  }
  return { freqHz, db };
}

/**
 * Spacing between adjacent `SFFT` bins (`sampleRate / binCount`), e.g. `"1000 Hz/bin"`.
 * This is the bin width, not the window's noise bandwidth.
 */
export function formatBinWidth(sampleRateHz: number, binCount: number): string | null {
  if (!Number.isFinite(sampleRateHz) || !Number.isInteger(binCount)) return null;
  if (sampleRateHz <= 0 || binCount <= 0) return null;
  return `${Number((sampleRateHz / binCount).toFixed(1))} Hz/bin`;
}

export function formatAxisFreqMhz(hz: number): string {
  if (!Number.isFinite(hz)) return "— MHz";
  return `${(hz / 1_000_000).toFixed(3)} MHz`;
}

export function formatCursorFreqMhz(hz: number): string {
  if (!Number.isFinite(hz)) return "— MHz";
  return `${(hz / 1_000_000).toFixed(6)} MHz`;
}
