import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { computeSteppedFrequency } from "../src/lib/keyboard.ts";
import {
  DEFAULT_TUNING_STEP_HZ,
  TUNING_STEP_OPTIONS,
  TUNING_STEP_PRESETS,
  formatStepLabel,
  isTuningStepPreset,
  resolveTuningStepHz,
} from "../src/lib/tuningSteps.ts";

describe("tuning step presets", () => {
  it("contains the exact quick-select preset strip in ascending order", () => {
    assert.deepEqual(
      TUNING_STEP_PRESETS.map((p) => p.label),
      ["1 kHz", "5 kHz", "12.5 kHz", "25 kHz", "100 kHz", "1 MHz"],
    );
    assert.deepEqual(
      TUNING_STEP_PRESETS.map((p) => p.hz),
      [1_000, 5_000, 12_500, 25_000, 100_000, 1_000_000],
    );
    assert.equal(DEFAULT_TUNING_STEP_HZ, 25_000);
    assert.equal(isTuningStepPreset(DEFAULT_TUNING_STEP_HZ), true);
  });

  it("includes fine steps and all presets in TUNING_STEP_OPTIONS", () => {
    const hzValues = TUNING_STEP_OPTIONS.map((o) => o.hz);
    assert.ok(hzValues.includes(10));
    assert.ok(hzValues.includes(100));
    for (const preset of TUNING_STEP_PRESETS) {
      assert.ok(hzValues.includes(preset.hz), `missing ${preset.label} in options`);
    }
    for (let i = 1; i < hzValues.length; i += 1) {
      assert.ok(hzValues[i] > hzValues[i - 1], "options must be strictly ascending");
    }
  });

  it("identifies preset membership and resolves valid/invalid step sizes", () => {
    assert.equal(isTuningStepPreset(12_500), true);
    assert.equal(isTuningStepPreset(1_000_000), true);
    assert.equal(isTuningStepPreset(10), false);
    assert.equal(isTuningStepPreset(Number.NaN), false);

    assert.equal(resolveTuningStepHz(5_000), 5_000);
    assert.equal(resolveTuningStepHz(12_500.4), 12_500);
    assert.equal(resolveTuningStepHz(0), DEFAULT_TUNING_STEP_HZ);
    assert.equal(resolveTuningStepHz(-500), DEFAULT_TUNING_STEP_HZ);
    assert.equal(resolveTuningStepHz(Number.NaN, 1_000), 1_000);
    assert.equal(resolveTuningStepHz(null, 5_000), 5_000);
  });

  it("formats step labels cleanly for Hz, kHz, and MHz", () => {
    assert.equal(formatStepLabel(10), "10 Hz");
    assert.equal(formatStepLabel(100), "100 Hz");
    assert.equal(formatStepLabel(1_000), "1 kHz");
    assert.equal(formatStepLabel(5_000), "5 kHz");
    assert.equal(formatStepLabel(12_500), "12.5 kHz");
    assert.equal(formatStepLabel(25_000), "25 kHz");
    assert.equal(formatStepLabel(100_000), "100 kHz");
    assert.equal(formatStepLabel(1_000_000), "1 MHz");
    assert.equal(formatStepLabel(10_000_000), "10 MHz");
    assert.equal(formatStepLabel(2_500_000), "2.5 MHz");
    assert.equal(formatStepLabel(0), "—");
    assert.equal(formatStepLabel(-1000), "—");
    assert.equal(formatStepLabel(Number.NaN), "—");
  });

  it("integrates smoothly with computeSteppedFrequency for 1x and Shift 10x", () => {
    const base = 145_500_000;
    for (const preset of TUNING_STEP_PRESETS) {
      assert.equal(computeSteppedFrequency(base, 1, preset.hz, false), base + preset.hz);
      assert.equal(computeSteppedFrequency(base, -1, preset.hz, false), base - preset.hz);
      assert.equal(computeSteppedFrequency(base, 1, preset.hz, true), base + preset.hz * 10);
      assert.equal(computeSteppedFrequency(base, -1, preset.hz, true), base - preset.hz * 10);
    }
  });
});
