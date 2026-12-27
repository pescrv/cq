import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { extractEventRow, mergeHistory } from "../src/lib/history.ts";
import { restoreRadio } from "../src/lib/activity.ts";
import { addFrame } from "../src/lib/tracks.ts";

const message = (timestampMs, source, extra = {}) => ({
  decoder: "aprs",
  freqHz: 144_800_000,
  timestampMs,
  message: `${source} heard`,
  payload: { source, lat: 40, lon: -3 },
  ...extra,
});

describe("history from the server", () => {
  it("shows what was heard before connecting, newest first, with its own age", () => {
    const merged = mergeHistory({}, [message(2_000, "EA4BBB"), message(1_000, "EA4AAA")]);
    assert.deepEqual(merged.aprs.events.map((e) => e.timestampMs), [2_000, 1_000]);
    assert.deepEqual(merged.aprs.events.map((e) => e.receivedMs), [2_000, 1_000]);
    assert.equal(merged.aprs.tracks.get("EA4AAA").lastSeenMs, 1_000);
  });

  it("does not repeat what already arrived live", () => {
    const live = message(2_000, "EA4BBB");
    const row = extractEventRow({ event: "decoder.frame", data: live });
    const had = addFrame({}, "aprs", row, live.payload);
    const merged = mergeHistory(had, [live, message(1_000, "EA4AAA")]);
    assert.equal(merged.aprs.events.length, 2);
    assert.equal(mergeHistory(merged, [live]), merged);
  });

  it("keeps the simulated label and ignores what is not a message", () => {
    const merged = mergeHistory({}, [null, { message: "?" }, message(1, "X", { simulated: true })]);
    assert.equal(merged.aprs.events.length, 1);
    assert.equal(merged.aprs.events[0].simulated, true);
  });
});

describe("restoring after the server reconnected by itself", () => {
  it("leaves the radio alone while a decoder is running again", async () => {
    const sent = [];
    const port = new Proxy(
      {
        getState: async () => ({
          centerFreq: 144_800_000,
          sampleRate: 2_048_000,
          selectedSource: "rtl_tcp:x",
          selectedVfo: "Radio",
          vfos: [{ name: "Radio", offset: 0 }],
          radio: { mode: "NFM" },
          decoders: [{ instance: "aprs", module: "aprs", enabled: true }],
        }),
      },
      { get: (target, name) => target[name] ?? (async () => void sent.push(name)) },
    );
    await restoreRadio(port, {
      freqHz: 97_700_000,
      stationHz: 97_700_000,
      mode: "WFM",
      gain: null,
      sampleRateHz: 2_048_000,
    });
    assert.deepEqual(sent, []);
  });
});
