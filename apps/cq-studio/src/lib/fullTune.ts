/**
 * Tuning as the Full level does it: what is read on the dial is the VFO, and inside the
 * captured span only the VFO moves, so whatever else runs on that span keeps running.
 */
import type { BridgeRemoteState } from "../bridge/types";
import type { CqBridgeClient } from "../bridge/client";
import { MAX_FREQ_HZ } from "./bookmarks";

/** Share of the sample rate on each side of the centre the server accepts a passband in. */
export const PASSBAND_RATIO = 0.42;

export function selectedVfo(state: BridgeRemoteState) {
  return state.vfos.find((v) => v.name === state.selectedVfo);
}

export const stationHz = (state: BridgeRemoteState): number => state.centerFreq + (selectedVfo(state)?.offset ?? 0);

/** Offset a VFO of `bandwidthHz` can take, nearest to `offsetHz`. */
export function clampOffset(offsetHz: number, bandwidthHz: number, sampleRateHz: number): number {
  const limit = Math.max(0, sampleRateHz * PASSBAND_RATIO - bandwidthHz / 2);
  return Math.min(limit, Math.max(-limit, offsetHz));
}

export type TunePlan = { type: "offset"; offsetHz: number } | { type: "center"; freqHz: number };

export function planTune(state: BridgeRemoteState, targetHz: number): TunePlan {
  const vfo = selectedVfo(state);
  const offsetHz = targetHz - state.centerFreq;
  if (vfo && clampOffset(offsetHz, vfo.bandwidth, state.sampleRate) === offsetHz) {
    return { type: "offset", offsetHz };
  }
  // Out of the span: move the centre and leave the VFO where it is on screen.
  const freqHz = targetHz - (vfo?.offset ?? 0);
  return { type: "center", freqHz: freqHz >= 0 ? freqHz : targetHz };
}

/** Put the selected VFO on exactly `targetHz`, going by what the server says now. */
export async function tuneStation(client: CqBridgeClient, targetHz: number): Promise<void> {
  const state = await client.getState();
  const plan = planTune(state, Math.round(targetHz));
  if (plan.type === "offset") await client.setVfoOffset(plan.offsetHz, state.selectedVfo);
  else await client.tune(plan.freqHz, state.selectedVfo);
}

/**
 * Run one request at a time, keeping only the last value asked for meanwhile: a wheel
 * or a drag asks far faster than the server answers, and the last one is what counts.
 */
export function latestOnly<T>(run: (value: T) => Promise<void>, idle: () => void): (value: T) => void {
  let next: { value: T } | null = null;
  let busy = false;
  const drain = async () => {
    busy = true;
    while (next) {
      const { value } = next;
      next = null;
      // `run` reports its own errors.
      await run(value).catch(() => undefined);
    }
    busy = false;
    idle();
  };
  return (value) => {
    next = { value };
    if (!busy) void drain();
  };
}

/** Digits of the dial, GHz to Hz: `00.145.775.000`. */
export const DIAL_DIGITS = 11;

export const dialDigits = (hz: number): string =>
  String(Math.max(0, Math.round(hz))).padStart(DIAL_DIGITS, "0").slice(-DIAL_DIGITS);

/** `hz` after turning the digit worth `10^power` by `steps`. */
export function stepDigit(hz: number, power: number, steps: number): number {
  return Math.min(MAX_FREQ_HZ, Math.max(0, hz + steps * 10 ** power));
}
