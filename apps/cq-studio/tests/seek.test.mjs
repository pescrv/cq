import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { findSeekPeak } from "../src/lib/seek.ts";

// 100 bins of 1 kHz: bin i sits at 99.95 MHz + i kHz, centre at bin 50.
function spectrum(peaks) {
  const bins = new Float32Array(100).fill(-100);
  for (const [i, db] of peaks) bins[i] = db;
  return { bins, centerFreqHz: 100_000_000, sampleRateHz: 100_000 };
}
const hz = (i) => 99_950_000 + i * 1000;

describe("findSeekPeak", () => {
  const sp = spectrum([[10, -60], [30, -70], [70, -80], [71, -65], [72, -75], [90, -50]]);

  it("returns the nearest signal peak in each direction", () => {
    assert.equal(findSeekPeak(sp, hz(50), 1), hz(71));
    assert.equal(findSeekPeak(sp, hz(50), -1), hz(30));
  });

  it("walks on from a peak and skips the signal under the VFO", () => {
    assert.equal(findSeekPeak(sp, hz(71), 1), hz(90));
    assert.equal(findSeekPeak(sp, hz(70), 1), hz(90));
    assert.equal(findSeekPeak(sp, hz(30), -1), hz(10));
  });

  it("returns null past the last signal or when nothing clears 8 dB", () => {
    assert.equal(findSeekPeak(sp, hz(90), 1), null);
    assert.equal(findSeekPeak(spectrum([[70, -93]]), hz(50), 1), null);
    assert.equal(findSeekPeak(spectrum([[70, -92]]), hz(50), 1), hz(70));
  });

  it("ignores the DC spike and honours the guard width", () => {
    assert.equal(findSeekPeak(spectrum([[50, -20]]), hz(20), 1), null);
    assert.equal(findSeekPeak(sp, hz(65), 1, { guardHz: 6000 }), hz(90));
  });

  it("rejects empty or invalid input", () => {
    assert.equal(findSeekPeak({ bins: [], centerFreqHz: 1, sampleRateHz: 1 }, 1, 1), null);
    assert.equal(findSeekPeak(sp, Number.NaN, 1), null);
  });
});
