import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { LOSS_HOLD_MS, NO_LOSS, isLosing, trackLoss } from "../src/lib/drops.ts";

const live = (over = {}) => ({
  dspDroppedBlocks: 0,
  decoderDroppedBlocks: 0,
  sourceDiscontinuities: 0,
  clientDroppedEvents: 0,
  clientDroppedStrips: 0,
  ...over,
});

const feed = (...snapshots) => snapshots.reduce((s, [l, t]) => trackLoss(s, l, t), NO_LOSS);

describe("data loss warning", () => {
  it("says nothing about what was lost before the first snapshot", () => {
    const s = feed([live({ decoderDroppedBlocks: 500 }), 0], [live({ decoderDroppedBlocks: 500 }), 2000]);
    assert.equal(s.lossAt, null);
  });
  it("warns while a counter goes up, and stops after the hold", () => {
    for (const key of Object.keys(live())) {
      const s = feed([live(), 0], [live({ [key]: 3 }), 2000], [live({ [key]: 3 }), 4000]);
      assert.equal(isLosing(s.lossAt, 4000), true, key);
      assert.equal(isLosing(s.lossAt, 2000 + LOSS_HOLD_MS), false, key);
      assert.equal(isLosing(s.dspAt, 4000), key === "dspDroppedBlocks", key);
    }
  });
  it("takes a counter that went back as a new server", () => {
    assert.equal(feed([live({ dspDroppedBlocks: 9 }), 0], [live(), 2000]).lossAt, null);
  });
  it("shows nothing for a server without the counters", () => {
    const old = { simulated: true, driver: "sim" };
    assert.equal(feed([old, 0], [old, 2000], [undefined, 4000]).lossAt, null);
  });
});
