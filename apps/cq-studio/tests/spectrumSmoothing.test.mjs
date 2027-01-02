import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  SpectrumSmoother,
  applySpectrumEma,
  smoothingAlphaForPreset,
} from "../src/lib/spectrumSmoothing.ts";

function makeFrame(bins, centerFreqHz = 145_500_000, sampleRateHz = 2_048_000) {
  return {
    magic: "SFFT",
    binCount: bins.length,
    centerFreqHz,
    sampleRateHz,
    minDb: -110,
    maxDb: -10,
    bins: new Float32Array(bins),
  };
}

describe("applySpectrumEma", () => {
  it("bypasses smoothing exactly for alpha = 1.0", () => {
    const raw = new Float32Array([-100, -80, -40]);
    const prev = new Float32Array([-50, -50, -50]);
    const out = applySpectrumEma(raw, prev, 1.0);
    assert.deepEqual(Array.from(out), [-100, -80, -40]);
  });

  it("converges monotonically for alpha = 0.25 and 0.45", () => {
    for (const alpha of [0.25, 0.45]) {
      let state = applySpectrumEma(new Float32Array([-100]), null, alpha);
      const target = new Float32Array([-60]);
      for (let i = 0; i < 40; i += 1) {
        const before = Math.abs(state[0] - -60);
        state = applySpectrumEma(target, state, alpha);
        const after = Math.abs(state[0] - -60);
        assert.ok(after <= before);
      }
      assert.ok(Math.abs(state[0] - -60) < 0.01, `alpha=${alpha} got ${state[0]}`);
    }
  });
});

describe("SpectrumSmoother", () => {
  it("resets instantly on centerFreqHz, sampleRateHz, or bin count changes", () => {
    const smoother = new SpectrumSmoother();
    assert.equal(smoothingAlphaForPreset("off"), 1.0);
    assert.equal(smoothingAlphaForPreset("light"), 0.45);
    assert.equal(smoothingAlphaForPreset("medium"), 0.25);

    const f1 = makeFrame([-100, -100], 145_500_000, 2_048_000);
    assert.deepEqual(Array.from(smoother.update(f1, "medium")), [-100, -100]);

    // Step on same geometry is smoothed.
    const f2 = makeFrame([-60, -60], 145_500_000, 2_048_000);
    const s2 = smoother.update(f2, "medium");
    assert.ok(Math.abs(s2[0] - -90) < 1e-4);

    // Changing centerFreqHz snaps immediately.
    const f3 = makeFrame([-50, -50], 146_000_000, 2_048_000);
    assert.deepEqual(Array.from(smoother.update(f3, "medium")), [-50, -50]);

    // Changing sampleRateHz snaps immediately.
    const f4 = makeFrame([-40, -40], 146_000_000, 1_024_000);
    assert.deepEqual(Array.from(smoother.update(f4, "medium")), [-40, -40]);

    // Changing bin count snaps immediately.
    const f5 = makeFrame([-30, -30, -30], 146_000_000, 1_024_000);
    assert.deepEqual(Array.from(smoother.update(f5, "medium")), [-30, -30, -30]);

    // Preset "off" returns the raw bins reference untouched.
    const f6 = makeFrame([-70, -70, -70], 146_000_000, 1_024_000);
    assert.equal(smoother.update(f6, "off"), f6.bins);
  });
});
