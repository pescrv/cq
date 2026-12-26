/** Is there anything on the air where the decoder listens? Judged from the spectrum alone. */
import type { SFFT } from "../bridge/types";

/** Occupied bandwidth looked at around each channel, Hz. */
export const CHANNEL_WIDTH_HZ: Readonly<Record<string, number>> = {
  adsb: 1_600_000,
  ais: 18_000,
  aprs: 14_000,
  acars: 9_000,
  pocsag: 16_000,
  vor: 25_000,
  lora: 125_000,
  dmr: 12_500,
  ft8: 3_000,
  ft4: 3_000,
  cw: 2_500,
  "meteor-lrpt": 130_000,
  "noaa-apt": 46_000,
};

/** Excess of the strongest bin over the median noise that noise alone practically never reaches. */
const THRESHOLD_DB = 13;
/** A wide channel has a hundred times more bins, so a hundred times more chances. */
const WIDE_THRESHOLD_DB = 15;
const DC_SKIP_BINS = 2;

/** `null` when the spectrum does not cover any of the channels. */
export function channelHasSignal(
  sfft: Pick<SFFT, "bins" | "centerFreqHz" | "sampleRateHz">,
  freqsHz: readonly number[],
  widthHz: number,
): boolean | null {
  const count = sfft.bins.length;
  if (count < 16) return null;
  const binHz = sfft.sampleRateHz / count;
  const sorted = Float32Array.from(sfft.bins).sort();
  const floor = sorted[Math.floor(count / 2)];
  const threshold = floor + (widthHz > 200_000 ? WIDE_THRESHOLD_DB : THRESHOLD_DB);
  const dc = Math.floor(count / 2);
  let covered = false;
  for (const freq of freqsHz) {
    const mid = (freq - sfft.centerFreqHz) / binHz + count / 2;
    const half = widthHz / 2 / binHz;
    const lo = Math.max(0, Math.floor(mid - half));
    const hi = Math.min(count - 1, Math.ceil(mid + half));
    for (let i = lo; i <= hi; i += 1) {
      covered = true;
      // The receiver's own DC spike is not a signal.
      if (Math.abs(i - dc) > DC_SKIP_BINS && sfft.bins[i] >= threshold) return true;
    }
  }
  return covered ? false : null;
}
