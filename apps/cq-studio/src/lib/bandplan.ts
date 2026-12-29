/** Reading a bandplan as the Full level shows it. The data is `bandplans/*.toml`, untouched. */
import type { DemodMode } from "../bridge/types";

export interface BandSegment {
  start_hz: number;
  end_hz: number;
  mode: string;
  label?: string;
}

export interface Band {
  name: string;
  start_hz: number;
  end_hz: number;
  mode?: string;
  segments?: BandSegment[];
}

export interface Bandplan {
  id: string;
  name: string;
  bands: Band[];
  utility: Band[];
}

export const DEFAULT_BANDPLAN_ID = "itu-r1-es";

export const allBands = (plan: Bandplan): Band[] => [...plan.bands, ...plan.utility];

/** `"VHF Airband (AM)"` reads `VHF Airband` on a chip. */
export const chipLabel = (band: Band): string => band.name.replace(/\s*\(.*\)$/, "");

/** A spot frequency such as ADS-B is given as a range of zero width. */
const HALF_SPOT_HZ = 1_000_000;

export function bandContains(band: Band, hz: number): boolean {
  if (band.start_hz === band.end_hz) return Math.abs(hz - band.start_hz) <= HALF_SPOT_HZ;
  return hz >= band.start_hz && hz <= band.end_hz;
}

const DEMOD: Record<string, DemodMode> = { CW: "CW", USB: "USB", LSB: "LSB", AM: "AM", FM: "NFM", NFM: "NFM" };

/** Where a band chip goes: the middle of the band, with the demodulator the plan names there. */
export function bandTarget(band: Band): { freqHz: number; mode: DemodMode | null } {
  const freqHz = Math.round((band.start_hz + band.end_hz) / 2);
  const segment = band.segments?.find((s) => freqHz >= s.start_hz && freqHz <= s.end_hz);
  const mode = segment?.mode ?? band.mode;
  return { freqHz, mode: (mode !== undefined && DEMOD[mode]) || null };
}

export interface Overlay {
  loHz: number;
  hiHz: number;
  label: string;
}

/** The labelled stretches of the plan that fall inside `[loHz, hiHz]`. */
export function overlaysIn(plan: Bandplan, loHz: number, hiHz: number): Overlay[] {
  const out: Overlay[] = [];
  for (const band of allBands(plan)) {
    const parts = band.segments?.length
      ? band.segments.map((s) => ({ lo: s.start_hz, hi: s.end_hz, label: s.label ?? `${band.name} ${s.mode}` }))
      : [{ lo: band.start_hz, hi: band.end_hz, label: chipLabel(band) }];
    for (const part of parts) {
      // A zero-width spot still gets a visible mark.
      const lo = part.lo === part.hi ? part.lo - HALF_SPOT_HZ : part.lo;
      const hi = part.lo === part.hi ? part.hi + HALF_SPOT_HZ : part.hi;
      if (hi > loHz && lo < hiHz) out.push({ loHz: lo, hiHz: hi, label: part.label });
    }
  }
  return out;
}
