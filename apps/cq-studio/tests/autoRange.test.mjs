import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { computeAutoDbRange } from "../src/lib/autoRange.ts";

describe("computeAutoDbRange", () => {
  it("spans the 5th..99th percentiles with margins", () => {
    const bins = Array.from({ length: 101 }, (_, i) => -110 + i * 0.5);
    // p5 = -107.5, p99 = -60.5
    assert.deepEqual(computeAutoDbRange(bins), { minDb: -113, maxDb: -50 });
  });

  it("enforces a minimum span on a flat floor", () => {
    assert.deepEqual(computeAutoDbRange(new Float32Array(64).fill(-100)), {
      minDb: -105,
      maxDb: -75,
    });
  });

  it("clamps to sane bounds and ignores non-finite bins", () => {
    assert.deepEqual(computeAutoDbRange([-500, -500, Number.NaN]), { minDb: -160, maxDb: -130 });
    assert.deepEqual(computeAutoDbRange([500, 500, -Infinity]), { minDb: -10, maxDb: 20 });
    assert.equal(computeAutoDbRange([]), null);
    assert.equal(computeAutoDbRange([Number.NaN]), null);
  });
});
