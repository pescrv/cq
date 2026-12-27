export const SEEK_THRESHOLD_DB = 6;
/** Broadcast FM channels are measured whole, so a smaller excess is significant. */
export const WFM_THRESHOLD_DB = 3.5;
/** Frames averaged before a decision: a single FFT line of an FM signal is mostly noise. */
export const SEEK_FRAMES = 10;
export const SEEK_MIN_FRAMES = 5;
/** Lines right after a retune that may still show the previous frequency settling. */
export const SEEK_SETTLE_FRAMES = 2;

const WFM_RASTER_HZ = 100_000;
const WFM_CHANNEL_HZ = 120_000;
/** Fraction of the span trusted: the receiver's filter rolls off at the edges. */
const USABLE_SPAN = 0.9;
/** Below-threshold gap still treated as part of the same signal. */
const MERGE_GAP_HZ = 3_000;
/** Bins each side of the centre replaced because of the SDR's DC spike. */
const DC_SKIP_BINS = 1;

export interface SeekSpectrum {
  bins: ArrayLike<number>;
  centerFreqHz: number;
  sampleRateHz: number;
}

/** Collects consecutive spectrum lines of one tuning and averages their power. */
export class SpectrumAverager {
  private frames: SeekSpectrum[] = [];
  private last: SeekSpectrum | null = null;
  private seen = 0;

  reset(): void {
    this.frames = [];
    this.last = null;
    this.seen = 0;
  }

  push(frame: SeekSpectrum): void {
    const last = this.last;
    if (
      last &&
      (last.centerFreqHz !== frame.centerFreqHz ||
        last.sampleRateHz !== frame.sampleRateHz ||
        last.bins.length !== frame.bins.length)
    ) {
      this.reset();
    }
    this.seen += 1;
    this.last = frame;
    if (this.seen <= SEEK_SETTLE_FRAMES) return;
    this.frames.push(frame);
    if (this.frames.length > SEEK_FRAMES) this.frames.shift();
  }

  /** Averaged spectrum in dB, or `null` until enough settled lines have arrived. */
  average(): SeekSpectrum | null {
    if (this.frames.length < SEEK_MIN_FRAMES) return null;
    const first = this.frames[0];
    const bins = new Float64Array(first.bins.length);
    for (let i = 0; i < bins.length; i += 1) {
      let sum = 0;
      let n = 0;
      for (const { bins: b } of this.frames) {
        if (!Number.isFinite(b[i])) continue;
        sum += 10 ** (b[i] / 10);
        n += 1;
      }
      bins[i] = n > 0 ? 10 * Math.log10(sum / n) : Number.NaN;
    }
    return { ...first, bins };
  }
}

const FM_LO_HZ = 87.5e6;
const FM_HI_HZ = 108e6;

/**
 * The mode to seek with. Whatever the receiver demodulates, what sits in the broadcast FM band
 * are wide stations: measured as narrow signals, each shows up as its two edges.
 */
function seekMode(mode: string, freqHz: number): string {
  return freqHz >= FM_LO_HZ && freqHz <= FM_HI_HZ ? "WFM" : mode.toUpperCase();
}

/** Channel spacing on which stations of this mode sit, or `null` to keep the measured centre. */
export function seekRasterHz(mode: string, freqHz: number): number | null {
  switch (mode.toUpperCase()) {
    case "WFM":
      return WFM_RASTER_HZ;
    case "NFM":
      return 12_500;
    case "AM":
    case "SAM":
      return freqHz < 30e6 ? 5_000 : 25_000;
    default:
      return null;
  }
}

function median(values: number[]): number {
  const sorted = values.filter(Number.isFinite).sort((a, b) => a - b);
  return sorted.length > 0 ? sorted[Math.floor(sorted.length / 2)] : Number.NaN;
}

/** Linear power per bin, with the DC spike replaced by its neighbours. */
function linearPower(bins: ArrayLike<number>): Float64Array {
  const out = Float64Array.from(bins, (db) => (Number.isFinite(db) ? 10 ** (db / 10) : 0));
  const dc = Math.floor(out.length / 2);
  const side = DC_SKIP_BINS + 1;
  if (out.length > 4 * side) {
    const fill = (out[dc - side] + out[dc + side]) / 2;
    for (let i = dc - DC_SKIP_BINS; i <= dc + DC_SKIP_BINS; i += 1) out[i] = fill;
  }
  return out;
}

/** Centre frequencies (Hz, ascending) of the signals in `spectrum`, for a demodulator mode. */
export function findStations(spectrum: SeekSpectrum, mode: string): number[] {
  const { bins, centerFreqHz, sampleRateHz } = spectrum;
  const count = bins.length;
  if (count === 0 || !Number.isFinite(centerFreqHz) || !(sampleRateHz > 0)) return [];
  const power = linearPower(bins);
  const binHz = sampleRateHz / count;
  const freqOf = (i: number) => centerFreqHz + (i - count / 2) * binHz;
  const binOf = (hz: number) => Math.round((hz - centerFreqHz) / binHz + count / 2);
  const loHz = centerFreqHz - (sampleRateHz * USABLE_SPAN) / 2;
  const hiHz = centerFreqHz + (sampleRateHz * USABLE_SPAN) / 2;

  if (seekMode(mode, centerFreqHz) === "WFM") {
    const channels: { hz: number; db: number }[] = [];
    const half = WFM_CHANNEL_HZ / 2;
    for (
      let hz = Math.ceil((loHz + half) / WFM_RASTER_HZ) * WFM_RASTER_HZ;
      hz <= hiHz - half;
      hz += WFM_RASTER_HZ
    ) {
      let sum = 0;
      const a = binOf(hz - half);
      const b = binOf(hz + half);
      for (let i = a; i <= b; i += 1) sum += power[i] ?? 0;
      channels.push({ hz, db: 10 * Math.log10(sum / (b - a + 1)) });
    }
    // The quietest third stands for the noise: in a city most of the band is occupied.
    const sorted = channels.map((c) => c.db).filter(Number.isFinite).sort((x, y) => x - y);
    const floor = sorted[Math.floor(sorted.length / 3)] ?? Number.NaN;
    return channels
      .filter(
        (c, i) =>
          c.db >= floor + WFM_THRESHOLD_DB &&
          // The skirts of a strong station are not stations.
          [-2, -1, 1, 2].every((d) => (channels[i + d]?.db ?? -Infinity) < c.db),
      )
      .map((c) => c.hz);
  }

  const db = Array.from(power, (p) => (p > 0 ? 10 * Math.log10(p) : Number.NaN));
  const threshold = median(db) + SEEK_THRESHOLD_DB;
  const raster = seekRasterHz(mode, centerFreqHz);
  const gapBins = Math.max(1, Math.round(MERGE_GAP_HZ / binHz));
  const runs: { lo: number; hi: number }[] = [];
  for (let i = Math.max(0, binOf(loHz)); i <= Math.min(count - 1, binOf(hiHz)); i += 1) {
    if (!(db[i] >= threshold)) continue;
    const last = runs[runs.length - 1];
    if (last && i - last.hi <= gapBins) last.hi = i;
    else runs.push({ lo: i, hi: i });
  }
  const stations = runs.map(({ lo, hi }) => {
    let sum = 0;
    let moment = 0;
    for (let i = lo; i <= hi; i += 1) {
      sum += power[i];
      moment += power[i] * i;
    }
    const hz = freqOf(moment / sum);
    return raster ? Math.round(hz / raster) * raster : Math.round(hz);
  });
  return [...new Set(stations)];
}

/** Next station left (`-1`) or right (`1`) of `currentHz` that is not the current one. */
export function nextStation(
  stations: readonly number[],
  currentHz: number,
  direction: -1 | 1,
  guardHz: number,
): number | null {
  const found = stations.filter((f) => (f - currentHz) * direction > guardHz);
  if (found.length === 0) return null;
  return direction > 0 ? Math.min(...found) : Math.max(...found);
}

/**
 * Distance from the current station within which nothing counts as another one. A broadcast
 * station may measure strongest on either of two neighbouring channels.
 */
export function seekGuardHz(mode: string, bandwidthHz: number, freqHz: number): number {
  return seekMode(mode, freqHz) === "WFM" ? WFM_RASTER_HZ * 1.5 : Math.max(bandwidthHz / 2, 1_000);
}

const OTHER_BAND_HOPS = 10;

/**
 * Centres to visit, in order, when the visible span holds nothing more. Broadcast FM wraps
 * around its band once; other modes stop after a fixed distance.
 */
export function seekHops(
  centerHz: number,
  sampleRateHz: number,
  direction: -1 | 1,
): number[] {
  const step = Math.floor((sampleRateHz * 0.8) / 100_000) * 100_000 || sampleRateHz * 0.8;
  if (centerHz >= FM_LO_HZ && centerHz <= FM_HI_HZ) {
    const width = FM_HI_HZ - FM_LO_HZ;
    const hops = Math.ceil(width / step);
    return Array.from({ length: hops }, (_, i) => {
      const rel = centerHz - FM_LO_HZ + direction * step * (i + 1);
      return Math.round(FM_LO_HZ + (((rel % width) + width) % width));
    });
  }
  return Array.from({ length: OTHER_BAND_HOPS }, (_, i) =>
    Math.round(centerHz + direction * step * (i + 1)),
  ).filter((hz) => hz > 0);
}
