import {
  S_METER_MIN_DBFS,
  S_METER_PEAK_DECAY_DB,
  stepPeakHoldDb,
} from "./signal";

export type SMeterDecayMode = "fast" | "medium" | "slow";

export interface SMeterDecayProfile {
  id: SMeterDecayMode;
  label: string;
  /** dB subtracted from the held peak on each decay tick. */
  decayDbPerTick: number;
  /** Interval between decay ticks in milliseconds. */
  tickIntervalMs: number;
  /** Human-readable description for accessible tooltips. */
  description: string;
}

export const DEFAULT_SMETER_DECAY_MODE: SMeterDecayMode = "medium";

export const SMETER_DECAY_PROFILES: Record<SMeterDecayMode, SMeterDecayProfile> = {
  fast: {
    id: "fast",
    label: "Fast",
    decayDbPerTick: 2.4,
    tickIntervalMs: 120,
    description: "Fast peak decay (20.0 dB/s)",
  },
  medium: {
    id: "medium",
    label: "Medium",
    decayDbPerTick: S_METER_PEAK_DECAY_DB,
    tickIntervalMs: 150,
    description: "Medium peak decay (5.3 dB/s)",
  },
  slow: {
    id: "slow",
    label: "Slow",
    decayDbPerTick: 0.25,
    tickIntervalMs: 200,
    description: "Slow peak decay (1.3 dB/s)",
  },
};

export const SMETER_DECAY_PROFILE_LIST: readonly SMeterDecayProfile[] = [
  SMETER_DECAY_PROFILES.fast,
  SMETER_DECAY_PROFILES.medium,
  SMETER_DECAY_PROFILES.slow,
];

/** Narrow an unknown value to a supported `SMeterDecayMode`. */
export function isSMeterDecayMode(value: unknown): value is SMeterDecayMode {
  return value === "fast" || value === "medium" || value === "slow";
}

/** Resolve a decay profile by mode, falling back safely to `medium`. */
export function getSMeterDecayProfile(
  mode: SMeterDecayMode | string | null | undefined,
): SMeterDecayProfile {
  if (isSMeterDecayMode(mode)) {
    return SMETER_DECAY_PROFILES[mode];
  }
  return SMETER_DECAY_PROFILES[DEFAULT_SMETER_DECAY_MODE];
}

/**
 * Compute the effective decay rate in dB per second for a decay profile.
 */
export function getSMeterDecayRateDbPerSec(
  mode: SMeterDecayMode | string | null | undefined,
): number {
  const profile = getSMeterDecayProfile(mode);
  return profile.decayDbPerTick * (1000 / profile.tickIntervalMs);
}

/**
 * Advance peak-hold decay by one tick according to the selected decay profile.
 */
export function stepPeakHoldWithProfile(
  currentPeakDb: number | null,
  sampleDb: number | null | undefined,
  mode: SMeterDecayMode | string | null | undefined,
  minDb = S_METER_MIN_DBFS,
): number | null {
  const profile = getSMeterDecayProfile(mode);
  return stepPeakHoldDb(currentPeakDb, sampleDb, profile.decayDbPerTick, minDb);
}

/**
 * Reset the held peak to the current finite live sample (clamped to `minDb`),
 * or `null` when no finite sample is currently available.
 */
export function resetPeakHoldDb(
  sampleDb: number | null | undefined,
  minDb = S_METER_MIN_DBFS,
): number | null {
  if (sampleDb === null || sampleDb === undefined || !Number.isFinite(sampleDb)) {
    return null;
  }
  return Math.max(minDb, sampleDb);
}
