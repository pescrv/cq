import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  formatBearing,
  formatDuration,
  formatHeroMhz,
  isThinLink,
  loadPriorLink,
  mapTargets,
  recordingFailure,
  savePriorLink,
} from "../src/lib/field.ts";
import { addFrame } from "../src/lib/tracks.ts";

const row = (ms) => ({ id: String(ms), receivedMs: ms });

describe("Field readouts", () => {
  it("shows kHz, and finer only when the frequency has it", () => {
    assert.equal(formatHeroMhz(145_775_000), "145.775");
    assert.equal(formatHeroMhz(446_006_250), "446.00625");
    assert.equal(formatHeroMhz(Number.NaN), "—");
    assert.equal(formatDuration(75.9), "1:15");
    assert.equal(formatDuration(3725), "1:02:05");
    assert.equal(formatBearing(7.6), "008°");
    assert.equal(formatBearing(359.8), "000°");
  });

  it("reports a recording that ended on its own, once", () => {
    const last = { endReason: "disk full" };
    assert.equal(recordingFailure(true, false, last), "disk full");
    assert.equal(recordingFailure(false, false, last), null);
    assert.equal(recordingFailure(true, false, { endReason: null }), null);
  });
});

describe("spectrum settings from before Field", () => {
  it("are kept per server until put back", () => {
    const stored = new Map();
    const storage = {
      getItem: (k) => stored.get(k) ?? null,
      setItem: (k, v) => stored.set(k, v),
      removeItem: (k) => stored.delete(k),
    };
    savePriorLink(storage, "ws://a", { fftSize: 1024, fftRate: 50 });
    assert.deepEqual(loadPriorLink(storage, "ws://a"), { fftSize: 1024, fftRate: 50 });
    assert.equal(loadPriorLink(storage, "ws://b"), null);
    savePriorLink(storage, "ws://a", null);
    assert.equal(loadPriorLink(storage, "ws://a"), null);
    assert.equal(isThinLink({ fftSize: 1024, fftRate: 50 }), false);
    assert.equal(isThinLink({ fftSize: 1024, fftRate: 15 }), true);
  });
});

describe("the Field map", () => {
  let history = addFrame({}, "adsb", row(1000), { icao: "AAAAAA", lat: 41, lon: 0 });
  history = addFrame(history, "adsb", row(1000), { icao: "BBBBBB", lat: 40.1, lon: 0 });
  history = addFrame(history, "adsb", row(1000), { icao: "CCCCCC" });
  history = addFrame(history, "ais", row(1000), { mmsi: "AAAAAA", lat: 40.2, lon: 0 });
  const qth = { lat: 40, lon: 0 };

  it("merges the layers, nearest first, without unplaced stations", () => {
    const all = mapTargets(history, ["adsb", "ais"], qth, 2000, true);
    assert.deepEqual(all.map((t) => t.id), ["adsb:BBBBBB", "ais:AAAAAA", "adsb:AAAAAA"]);
    assert.ok(all[0].km < all[1].km);
    assert.equal(mapTargets(history, ["ais"], null, 2000, true)[0].km, undefined);
  });

  it("drops the silent only while the receiver runs", () => {
    const later = 1000 + 10 * 60_000;
    assert.equal(mapTargets(history, ["adsb"], qth, later, true).length, 0);
    assert.equal(mapTargets(history, ["adsb"], qth, later, false).length, 2);
  });
});
