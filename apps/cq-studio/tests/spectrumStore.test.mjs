import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { SpectrumStore } from "../src/lib/spectrumStore.ts";

describe("SpectrumStore", () => {
  it("tracks latest frames, notifies subscribers, increments counters, and resets cleanly", () => {
    const store = new SpectrumStore();
    const seen = [];
    const unsubscribe = store.subscribeSfft((frame, seq) => {
      seen.push({ center: frame.centerFreqHz, seq });
    });

    const f1 = {
      magic: "SFFT",
      binCount: 2,
      centerFreqHz: 145_000_000,
      sampleRateHz: 2_048_000,
      minDb: -110,
      maxDb: -10,
      bins: new Float32Array([-90, -80]),
    };
    const m1 = {
      magic: "SMTR",
      peakMag: 0.5,
      rmsDbfs: -20,
      clipRatio: 0,
      vfoSnrDb: 12,
    };

    assert.equal(store.pushSfft(f1, 1000), 1);
    store.pushSmtr(m1);
    assert.equal(store.incrementFrameCount(), 1);
    assert.equal(store.incrementFrameCount(), 2);

    assert.equal(store.getLatestSfft(), f1);
    assert.equal(store.getLatestSmtr(), m1);
    assert.equal(store.getSfftSeq(), 1);
    assert.equal(store.getFrameCount(), 2);
    assert.equal(store.getLastSfftAtMs(), 1000);
    assert.deepEqual(seen, [{ center: 145_000_000, seq: 1 }]);

    unsubscribe();
    store.pushSfft({ ...f1, centerFreqHz: 146_000_000 }, 2000);
    assert.equal(seen.length, 1);
    assert.equal(store.getSfftSeq(), 2);

    store.reset();
    assert.equal(store.getLatestSfft(), null);
    assert.equal(store.getLatestSmtr(), null);
    assert.equal(store.getSfftSeq(), 0);
    assert.equal(store.getFrameCount(), 0);
    assert.equal(store.getLastSfftAtMs(), 0);
  });
});
