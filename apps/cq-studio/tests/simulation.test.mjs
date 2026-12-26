import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  formatSimulatedBannerText,
  isSimulatedEngineState,
} from "../src/lib/simulation.ts";

const baseState = {
  running: true,
  centerFreq: 145_775_000,
  sampleRate: 2_048_000,
  viewBandwidth: 2_048_000,
  viewOffset: 0,
  fftMin: -120,
  fftMax: -10,
  selectedVfo: "Radio",
  sources: ["rtl_tcp:127.0.0.1:1234"],
  selectedSource: "rtl_tcp:127.0.0.1:1234",
  vfos: [],
  radio: { available: true },
};

describe("isSimulatedEngineState", () => {
  it("returns false when disconnected or using real hardware / SigMF", () => {
    assert.equal(isSimulatedEngineState(null), false);
    assert.equal(isSimulatedEngineState(undefined), false);
    assert.equal(isSimulatedEngineState(baseState), false);
    assert.equal(
      isSimulatedEngineState({
        ...baseState,
        selectedSource: "sigmf:capture.sigmf-meta",
        live: { simulated: false, driver: "sigmf" },
      }),
      false,
    );
  });

  it("detects top-level simulated flag, live.simulated, live.driver, and sim:* source", () => {
    assert.equal(isSimulatedEngineState({ ...baseState, simulated: true }), true);
    assert.equal(
      isSimulatedEngineState({ ...baseState, live: { simulated: true } }),
      true,
    );
    assert.equal(
      isSimulatedEngineState({ ...baseState, live: { driver: "sim" } }),
      true,
    );
    assert.equal(
      isSimulatedEngineState({ ...baseState, selectedSource: "sim:0" }),
      true,
    );
    assert.equal(
      isSimulatedEngineState({ ...baseState, selectedSource: "sim" }),
      true,
    );
  });
});

describe("formatSimulatedBannerText", () => {
  it("clearly warns that simulated IQ is not live antenna RF data", () => {
    const text = formatSimulatedBannerText("sim:0");
    assert.match(text, /Synthetic IQ/i);
    assert.match(text, /NOT live RF/i);
    assert.match(text, /sim:0/);
    assert.match(text, /--device rtl_tcp:\/\//);
  });
});
