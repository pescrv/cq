import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { S_METER_MIN_DBFS, S_METER_PEAK_DECAY_DB } from "../src/lib/signal.ts";
import {
  DEFAULT_SMETER_DECAY_MODE,
  SMETER_DECAY_PROFILES,
  SMETER_DECAY_PROFILE_LIST,
  getSMeterDecayProfile,
  getSMeterDecayRateDbPerSec,
  isSMeterDecayMode,
  resetPeakHoldDb,
  stepPeakHoldWithProfile,
} from "../src/lib/smeter.ts";

describe("SMeter decay profiles", () => {
  it("defines Fast, Medium, and Slow profiles in strictly descending decay rate", () => {
    assert.deepEqual(
      SMETER_DECAY_PROFILE_LIST.map((p) => p.id),
      ["fast", "medium", "slow"],
    );
    assert.deepEqual(
      SMETER_DECAY_PROFILE_LIST.map((p) => p.label),
      ["Fast", "Medium", "Slow"],
    );
    assert.equal(DEFAULT_SMETER_DECAY_MODE, "medium");
    assert.equal(SMETER_DECAY_PROFILES.medium.decayDbPerTick, S_METER_PEAK_DECAY_DB);

    const fastRate = getSMeterDecayRateDbPerSec("fast");
    const medRate = getSMeterDecayRateDbPerSec("medium");
    const slowRate = getSMeterDecayRateDbPerSec("slow");

    assert.ok(fastRate > medRate, `expected fast (${fastRate}) > medium (${medRate})`);
    assert.ok(medRate > slowRate, `expected medium (${medRate}) > slow (${slowRate})`);
    assert.ok(slowRate > 0);
  });

  it("narrows valid decay modes and falls back to medium for unknown values", () => {
    assert.equal(isSMeterDecayMode("fast"), true);
    assert.equal(isSMeterDecayMode("medium"), true);
    assert.equal(isSMeterDecayMode("slow"), true);
    assert.equal(isSMeterDecayMode("FAST"), false);
    assert.equal(isSMeterDecayMode("turbo"), false);
    assert.equal(isSMeterDecayMode(null), false);
    assert.equal(isSMeterDecayMode(undefined), false);
    assert.equal(isSMeterDecayMode(42), false);

    assert.deepEqual(getSMeterDecayProfile("fast"), SMETER_DECAY_PROFILES.fast);
    assert.deepEqual(getSMeterDecayProfile("slow"), SMETER_DECAY_PROFILES.slow);
    assert.deepEqual(getSMeterDecayProfile("invalid"), SMETER_DECAY_PROFILES.medium);
    assert.deepEqual(getSMeterDecayProfile(null), SMETER_DECAY_PROFILES.medium);
    assert.deepEqual(getSMeterDecayProfile(undefined), SMETER_DECAY_PROFILES.medium);
  });
});

describe("stepPeakHoldWithProfile", () => {
  it("decays held peaks according to the selected profile", () => {
    const start = -50;
    const quiet = -100;

    const fastNext = stepPeakHoldWithProfile(start, quiet, "fast");
    const medNext = stepPeakHoldWithProfile(start, quiet, "medium");
    const slowNext = stepPeakHoldWithProfile(start, quiet, "slow");

    assert.ok(Math.abs(fastNext - (start - SMETER_DECAY_PROFILES.fast.decayDbPerTick)) < 1e-9);
    assert.ok(Math.abs(medNext - (start - SMETER_DECAY_PROFILES.medium.decayDbPerTick)) < 1e-9);
    assert.ok(Math.abs(slowNext - (start - SMETER_DECAY_PROFILES.slow.decayDbPerTick)) < 1e-9);
    assert.ok(fastNext < medNext && medNext < slowNext);
  });

  it("raises immediately on stronger live samples and clamps to minDb", () => {
    assert.equal(stepPeakHoldWithProfile(-75, -42, "slow"), -42);
    assert.equal(stepPeakHoldWithProfile(-119, -120, "fast"), S_METER_MIN_DBFS);
    assert.equal(stepPeakHoldWithProfile(null, -85, "medium"), -85);
    assert.equal(stepPeakHoldWithProfile(null, Number.NaN, "fast"), null);
  });

  it("falls back safely to medium profile when given an unknown mode", () => {
    const next = stepPeakHoldWithProfile(-60, -90, "unknown");
    assert.ok(Math.abs(next - (-60 - SMETER_DECAY_PROFILES.medium.decayDbPerTick)) < 1e-9);
  });
});

describe("resetPeakHoldDb", () => {
  it("resets to current finite sample clamped to minDb, or null otherwise", () => {
    assert.equal(resetPeakHoldDb(-68.5), -68.5);
    assert.equal(resetPeakHoldDb(-140), S_METER_MIN_DBFS);
    assert.equal(resetPeakHoldDb(-140, -100), -100);
    assert.equal(resetPeakHoldDb(null), null);
    assert.equal(resetPeakHoldDb(undefined), null);
    assert.equal(resetPeakHoldDb(Number.NaN), null);
    assert.equal(resetPeakHoldDb(Number.POSITIVE_INFINITY), null);
  });
});
