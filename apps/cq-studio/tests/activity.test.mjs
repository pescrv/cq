import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  activeModule,
  centreFor,
  compatibility,
  inSpan,
  loadRadio,
  readRadio,
  restoreSteps,
  saveRadio,
  switchActivity,
  switchSteps,
  tabOf,
  tunerOwnership,
  viewOf,
} from "../src/lib/activity.ts";

const DEFAULTS = {
  adsb: 1_090_000_000,
  ais: 162_000_000,
  aprs: 144_800_000,
  dmr: 438_800_000,
  "meteor-lrpt": 137_900_000,
};

function makeState({ on = [], center = 97_700_000, rate = 2_048_000, gain = 19.9, agc = false, mode = "WFM", source = "rtl_tcp:x" } = {}) {
  return {
    centerFreq: center,
    sampleRate: rate,
    selectedSource: source,
    selectedVfo: "Radio",
    vfos: [{ name: "Radio", offset: 0 }],
    radio: { mode, instance: "Radio" },
    hardwareSchema: { controls: [{ key: "gain", value: gain, max: 49.6 }, { key: "agc", value: agc }] },
    decoders: Object.entries(DEFAULTS).map(([m, f]) => ({
      instance: m,
      module: m,
      enabled: on.includes(m),
      defaultFrequency: f,
    })),
  };
}

const station = readRadio(makeState());
const off = (instance) => ({ type: "decoder", instance, enabled: false });

describe("which tab", () => {
  it("follows the server's enabled decoders", () => {
    assert.equal(activeModule(makeState().decoders), null);
    assert.equal(tabOf(null), "radio");
    for (const [m, tab] of [["adsb", "planes"], ["ais", "ships"], ["aprs", "aprs"], ["meteor-lrpt", "satellite"], ["dmr", "more"]]) {
      assert.equal(tabOf(activeModule(makeState({ on: [m] }).decoders)), tab);
    }
  });

  it("picks one when another client runs several", () => {
    assert.equal(activeModule(makeState({ on: ["dmr", "ais"] }).decoders), "ais");
  });
});

describe("what each switch sends", () => {
  it("Planes: tunes, turns AGC on, enables", () => {
    assert.deepEqual(switchSteps(makeState(), { module: "adsb" }, station), [
      { type: "tune", hz: 1_090_000_000 },
      { type: "gain", key: "agc", value: true },
      { type: "decoder", instance: "adsb", enabled: true, freqHz: 1_090_000_000 },
    ]);
  });

  it("raises a sample rate too low for ADS-B", () => {
    const low = makeState({ rate: 1_024_000 });
    assert.deepEqual(switchSteps(low, { module: "adsb" }, readRadio(low))[0], { type: "sampleRate", hz: 2_048_000 });
  });

  it("Planes to Ships: stops ADS-B, goes back to the radio's gain, lets the server pick both AIS channels", () => {
    const planes = makeState({ on: ["adsb"], center: 1_090_000_000, agc: true });
    assert.deepEqual(switchSteps(planes, { module: "ais" }, station), [
      off("adsb"),
      { type: "tune", hz: 162_000_000 },
      { type: "gain", key: "gain", value: 19.9 },
      { type: "decoder", instance: "ais", enabled: true },
    ]);
  });

  it("tunes a quarter of the rate above the channel, off the dongle's DC spike", () => {
    for (const rate of [1_024_000, 2_048_000, 2_400_000]) {
      const state = makeState({ rate });
      assert.deepEqual(switchSteps(state, { module: "aprs" }, readRadio(state)), [
        { type: "tune", hz: 144_800_000 + rate / 4 },
        { type: "offset", hz: -rate / 4 },
        { type: "decoder", instance: "aprs", enabled: true, freqHz: 144_800_000 },
      ]);
    }
  });

  it("stays on the channel when the rate leaves no room beside it", () => {
    assert.equal(centreFor("meteor-lrpt", 137_900_000, 256_000), 137_900_000);
    assert.equal(centreFor("meteor-lrpt", 137_900_000, 1_024_000), 138_156_000);
    assert.equal(centreFor("adsb", 1_090_000_000, 2_048_000), 1_090_000_000);
  });

  it("decoding this signal keeps the station as the channel and moves the centre aside", () => {
    assert.deepEqual(switchSteps(makeState(), { module: "dmr", onVfo: true }, station), [
      { type: "tune", hz: 98_212_000 },
      { type: "offset", hz: -512_000 },
      { type: "decoder", instance: "dmr", enabled: true, freqHz: 97_700_000 },
    ]);
  });

  it("does not try to tune a recording", () => {
    const file = makeState({ source: "sigmf:/tmp/x" });
    assert.equal(switchSteps(file, { module: "aprs" }, station).length, 1);
    assert.deepEqual(restoreSteps(file, { ...station, freqHz: 1 }), []);
  });
});

describe("restore", () => {
  it("puts back frequency, mode, gain and sample rate", () => {
    const low = makeState({ rate: 1_024_000, mode: "NFM" });
    const away = makeState({ on: ["adsb"], center: 1_090_000_000, agc: true, mode: "AM" });
    assert.deepEqual(switchSteps(away, null, readRadio(low)), [
      off("adsb"),
      { type: "sampleRate", hz: 1_024_000 },
      { type: "tune", hz: 97_700_000 },
      { type: "mode", mode: "NFM" },
      { type: "gain", key: "gain", value: 19.9 },
    ]);
  });

  it("brings the VFO back with the station", () => {
    const away = makeState({ on: ["aprs"], center: 145_312_000 });
    away.vfos[0].offset = -512_000;
    const steps = switchSteps(away, null, station);
    assert.deepEqual(steps.find((s) => s.type === "offset"), { type: "offset", hz: 0 });
  });

  it("only stops the decoder when this browser never saw the radio", () => {
    assert.deepEqual(switchSteps(makeState({ on: ["aprs"] }), null, null), [off("aprs")]);
  });

  it("survives a reload, and ignores bad stored data", () => {
    const data = new Map();
    const storage = { getItem: (k) => data.get(k) ?? null, setItem: (k, v) => data.set(k, v) };
    saveRadio(storage, "ws://a", station);
    assert.deepEqual(loadRadio(storage, "ws://a"), station);
    assert.equal(loadRadio(storage, "ws://b"), null);
    for (const bad of ["{", "null", "3", '{"freqHz":"x"}']) {
      assert.equal(loadRadio({ getItem: () => bad }, "ws://a"), null);
    }
  });
});

describe("switchActivity", () => {
  function port(state, failOn) {
    const calls = [];
    const record = (name) => async (...args) => {
      calls.push([name, ...args]);
      if (name === failOn && args[1] === true) throw new Error("refused");
    };
    return {
      calls,
      getState: async () => state,
      stopSweep: record("stopSweep"),
      setDecoderEnabled: record("decoder"),
      setSourceParam: record("param"),
      tune: record("tune"),
      setRadioMode: record("mode"),
      setVfoOffset: record("offset"),
    };
  }

  it("remembers the station when leaving Radio", async () => {
    const p = port(makeState());
    let saved = null;
    await switchActivity(p, { module: "aprs" }, null, (r) => (saved = r));
    assert.deepEqual(saved, station);
    assert.deepEqual(p.calls, [
      ["tune", 145_312_000, "Radio"],
      ["offset", -512_000, "Radio"],
      ["decoder", "aprs", true, 144_800_000],
    ]);
  });

  it("ends a sweep first, so it is not a hop that gets remembered", async () => {
    const hop = { ...makeState({ center: 143_990_000, rate: 2_400_000 }), live: { sweep: { active: true } } };
    const p = port(hop);
    let states = 0;
    p.getState = async () => (states++ ? makeState() : hop);
    let saved = null;
    await switchActivity(p, { module: "aprs" }, null, (r) => (saved = r));
    assert.deepEqual(p.calls[0], ["stopSweep"]);
    assert.deepEqual(saved, station);
  });

  it("keeps the earlier station when switching between activities", async () => {
    let saved = null;
    await switchActivity(port(makeState({ on: ["adsb"] })), { module: "aprs" }, station, (r) => (saved = r));
    assert.equal(saved, null);
  });

  it("puts the radio back and reports the error when the decoder is refused", async () => {
    const before = makeState();
    const p = port(before, "decoder");
    let states = 0;
    p.getState = async () => (states++ ? makeState({ center: 144_800_000 }) : before);
    await assert.rejects(switchActivity(p, { module: "aprs" }, null, () => {}), /refused/);
    assert.deepEqual(p.calls.at(-1), ["tune", 97_700_000, "Radio"]);
  });
});

describe("looking at passes", () => {
  it("shows the satellite view whatever the radio is doing, without becoming the activity", () => {
    assert.equal(viewOf(null, null), null);
    assert.equal(viewOf(null, "meteor-lrpt"), "meteor-lrpt");
    assert.equal(viewOf("adsb", "meteor-lrpt"), "meteor-lrpt");
    assert.equal(viewOf("adsb", null), "adsb");
  });
  it("leaves a running satellite decoder on screen as running", () => {
    assert.equal(viewOf("meteor-lrpt", "meteor-lrpt"), "meteor-lrpt");
    assert.equal(viewOf("noaa-apt", "meteor-lrpt"), "noaa-apt");
  });
  it("shows what was heard once the source has stopped", () => {
    assert.equal(viewOf(null, "adsb"), "adsb");
  });
});

describe("tuner ownership", () => {
  const ask = (state, more = {}) =>
    tunerOwnership(state, { connected: true, level: "simple", browsing: null, ...more });
  const radio = { owner: "radio", module: null, locked: false, view: null, browsing: null };

  it("is the radio's when nothing else holds it, or without a connection", () => {
    assert.deepEqual(ask(makeState()), radio);
    assert.deepEqual(ask(null), radio);
    assert.deepEqual(ask(makeState({ on: ["adsb"] }), { connected: false, browsing: "ais" }), radio);
  });

  it("is a decoder's, locked except in Full", () => {
    const planes = makeState({ on: ["adsb"] });
    const owned = { owner: "decoder", module: "adsb", locked: true, view: "adsb", browsing: null };
    assert.deepEqual(ask(planes), owned);
    assert.deepEqual(ask(planes, { level: "field" }), owned);
    assert.deepEqual(ask(planes, { level: "full" }), { ...owned, locked: false });
  });

  it("is a sweep's at every level", () => {
    const sweeping = { ...makeState(), live: { sweep: { active: true } } };
    for (const level of ["full", "simple", "field"]) {
      assert.deepEqual(ask(sweeping, { level }), { ...radio, owner: "sweep", locked: true });
    }
  });

  it("follows the switch in progress before the server does", () => {
    assert.equal(ask(makeState(), { pending: "aprs" }).module, "aprs");
    assert.equal(ask(makeState({ on: ["aprs"] }), { pending: null }).owner, "radio");
    const sweeping = { ...makeState(), live: { sweep: { active: true } } };
    assert.equal(ask(sweeping, { pending: "aprs" }).owner, "decoder");
  });

  it("separates looking from receiving", () => {
    assert.deepEqual(ask(makeState(), { browsing: "meteor-lrpt" }), {
      ...radio,
      view: "meteor-lrpt",
      browsing: "meteor-lrpt",
    });
    const planes = ask(makeState({ on: ["adsb"] }), { browsing: "meteor-lrpt" });
    assert.equal(planes.module, "adsb");
    assert.equal(planes.browsing, "meteor-lrpt");
    assert.equal(ask(makeState({ on: ["meteor-lrpt"] }), { browsing: "meteor-lrpt" }).browsing, null);
  });
});

describe("in span or retune", () => {
  const at = (centerFreq, sampleRate = 2_048_000) => ({ centerFreq, sampleRate });
  const aprs = { module: "aprs", defaultFrequency: 144_800_000 };

  it("needs the whole channel within 0.42 of the sample rate from the centre", () => {
    const edge = 0.42 * 2_048_000 - 7_000;
    assert.equal(inSpan(aprs, at(144_800_000 + edge - 1)), true);
    assert.equal(inSpan(aprs, at(144_800_000 - edge + 1)), true);
    assert.equal(inSpan(aprs, at(144_800_000 + edge + 1)), false);
    assert.equal(inSpan({ module: "dmr" }, at(438_800_000)), false);
  });

  it("uses the width the decoder reports", () => {
    const lora = { module: "lora", defaultFrequency: 868_100_000, bandwidthHz: 500_000 };
    assert.equal(inSpan(lora, at(868_800_000)), false);
    assert.equal(inSpan({ ...lora, bandwidthHz: 125_000 }, at(868_800_000)), true);
  });

  it("needs both AIS channels and a rate that holds Mode S", () => {
    const ais = { module: "ais", defaultFrequency: 162_000_000 };
    assert.equal(inSpan(ais, at(162_000_000)), true);
    assert.equal(inSpan(ais, at(162_000_000 - 830_000)), false);
    const adsb = { module: "adsb", defaultFrequency: 1_090_000_000 };
    assert.equal(inSpan(adsb, at(1_090_000_000)), true);
    assert.equal(inSpan(adsb, at(1_090_000_000, 1_024_000)), false);
  });

  it("names what starting a decoder would take", () => {
    const dec = { instance: "aprs", enabled: false, ...aprs };
    assert.equal(compatibility(dec, at(145_000_000)), "in-span");
    assert.equal(compatibility(dec, at(97_700_000)), "retune");
    assert.equal(compatibility({ ...dec, enabled: true }, at(97_700_000)), "on");
    assert.equal(compatibility({ ...dec, unavailable: "out of range" }, at(145_000_000)), "out-of-range");
  });
});
