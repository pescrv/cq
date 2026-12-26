import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { canUseVfo, decodersToStop, planDecoder } from "../src/lib/decoderPlan.ts";

const state = {
  centerFreq: 97_700_000,
  sampleRate: 2_048_000,
  selectedSource: "rtl_tcp:127.0.0.1:1234",
  hardwareSchema: {
    controls: [
      { key: "agc", value: false },
      { key: "gain", value: 19.9, min: 0, max: 49.6 },
    ],
  },
};
const dec = (module, defaultFrequency, extra = {}) => ({
  instance: module,
  module,
  enabled: false,
  defaultFrequency,
  ...extra,
});

describe("planDecoder", () => {
  it("tunes to the service and remembers the station", () => {
    const plan = planDecoder(dec("aprs", 144_800_000), state, false);
    assert.equal(plan.tuneHz, 144_800_000);
    assert.equal(plan.decodeHz, 144_800_000);
    assert.equal(plan.gain, null);
    assert.deepEqual(plan.before, { freqHz: 97_700_000, gain: { key: "gain", value: 19.9 } });
  });

  it("uses automatic gain for ADS-B, or full gain without it, and restores either", () => {
    const adsb = dec("adsb", 1_090_000_000);
    assert.deepEqual(planDecoder(adsb, state, false).gain, { key: "agc", value: true });
    const auto = structuredClone(state);
    auto.hardwareSchema.controls[0].value = true;
    assert.deepEqual(planDecoder(adsb, auto, false).before.gain, { key: "agc", value: true });
    const manual = structuredClone(state);
    manual.hardwareSchema.controls.shift();
    assert.deepEqual(planDecoder(adsb, manual, false).gain, { key: "gain", value: 49.6 });
  });

  it("lets the server pick both AIS channels", () => {
    const plan = planDecoder(dec("ais", 162_000_000), state, false);
    assert.equal(plan.tuneHz, 162_000_000);
    assert.equal(plan.decodeHz, null);
  });

  it("stays put on the VFO, on recordings and with older servers", () => {
    assert.equal(planDecoder(dec("dmr", 438_800_000), state, true).tuneHz, null);
    const file = { ...state, selectedSource: "sigmf:/tmp/x" };
    assert.equal(planDecoder(dec("aprs", 144_800_000), file, false).tuneHz, null);
    assert.equal(planDecoder(dec("aprs", undefined), state, false).tuneHz, null);
  });
});

it("stops only decoders that the new centre leaves behind", () => {
  const on = (m, f) => dec(m, f, { enabled: true, frequencies: [f] });
  const list = [on("aprs", 144_800_000), on("adsb", 1_090_000_000), dec("acars", 131_725_000)];
  assert.deepEqual(decodersToStop(list, 145_000_000, 2_048_000), ["adsb"]);
});

it("offers the VFO only for services without a fixed channel", () => {
  assert.equal(canUseVfo({ module: "dmr" }), true);
  assert.equal(canUseVfo({ module: "adsb" }), false);
});
