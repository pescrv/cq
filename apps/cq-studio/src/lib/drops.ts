/**
 * Data the server or this client's connection lost, read from the `live` counters of
 * `engine.getState`. Older servers send none of them.
 */
import type { BridgeLiveState } from "../bridge/types";

/** Every counter that means something received never reached the screen. */
const COUNTERS = [
  "dspDroppedBlocks",
  "decoderDroppedBlocks",
  "sourceDiscontinuities",
  "clientDroppedEvents",
  "clientDroppedStrips",
] as const;

/** A warning outlasts the gap between two polls, so a steady loss does not blink. */
export const LOSS_HOLD_MS = 6000;

export interface LossState {
  counts: Partial<Record<(typeof COUNTERS)[number], number>>;
  /** When a counter last went up. */
  lossAt: number | null;
  /** The same for the DSP alone, which is what Radio hears. */
  dspAt: number | null;
}

export const NO_LOSS: LossState = { counts: {}, lossAt: null, dspAt: null };

/**
 * Take in one snapshot. Only an increase over the previous one counts: what was lost before
 * connecting, or by a server since restarted, is not being lost now.
 */
export function trackLoss(prev: LossState, live: BridgeLiveState | undefined, nowMs: number): LossState {
  const next: LossState = { counts: {}, lossAt: prev.lossAt, dspAt: prev.dspAt };
  for (const key of COUNTERS) {
    const count = live?.[key];
    if (count === undefined) continue;
    next.counts[key] = count;
    const before = prev.counts[key];
    if (before === undefined || count <= before) continue;
    next.lossAt = nowMs;
    if (key === "dspDroppedBlocks") next.dspAt = nowMs;
  }
  return next;
}

export function isLosing(at: number | null, nowMs: number): boolean {
  return at !== null && nowMs - at < LOSS_HOLD_MS;
}
