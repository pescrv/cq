import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { addFrame, parseReport, updateTracks } from "../src/lib/tracks.ts";
import { channelHasSignal } from "../src/lib/bandSignal.ts";

// Field names as emitted by cq-decoders/src/{adsb,ais,aprs}.rs.
describe("parseReport", () => {
  it("reads each service's payload", () => {
    assert.deepEqual(
      parseReport("adsb", { icao: "ABC123", callsign: "TEST1 ", altitude_ft: 3000, speed_kt: 200, heading_deg: 90, lat: 1, lon: 2 }),
      { id: "ABC123", name: "TEST1", altitudeFt: 3000, speedKt: 200, headingDeg: 90, lat: 1, lon: 2 },
    );
    assert.deepEqual(
      parseReport("ais", { mmsi: "000000001", name: null, sog_kt: 4.5, cog_deg: 180, lat: 1, lon: 2, vessel_type: "cargo" }),
      { id: "000000001", info: "cargo", speedKt: 4.5, headingDeg: 180, lat: 1, lon: 2 },
    );
    assert.deepEqual(parseReport("aprs", { source: "N0CALL", info: "hi", lat: null, lon: null }), {
      id: "N0CALL",
      info: "hi",
    });
    assert.equal(parseReport("pocsag", { address: 1 }), null);
  });
});

describe("updateTracks", () => {
  const at = (lat) => ({ icao: "A", lat, lon: 0 });

  it("merges frames, keeps a trail of movements and forgets the silent", () => {
    let tracks = updateTracks(new Map(), "adsb", at(1), 0);
    tracks = updateTracks(tracks, "adsb", { icao: "A", callsign: "TEST1" }, 1000);
    tracks = updateTracks(tracks, "adsb", at(1), 2000);
    tracks = updateTracks(tracks, "adsb", at(1.1), 3000);
    const a = tracks.get("A");
    assert.equal(a.name, "TEST1");
    assert.deepEqual(a.trail, [[1, 0], [1.1, 0]]);
    tracks = updateTracks(tracks, "adsb", { icao: "B" }, 3000 + 6 * 60_000);
    assert.deepEqual([...tracks.keys()], ["B"]);
  });

  it("keeps a history per service", () => {
    const row = { id: "1", receivedMs: 0 };
    let h = addFrame({}, "aprs", row, { source: "N0CALL" });
    h = addFrame(h, "dmr", row, {});
    assert.equal(h.aprs.events.length, 1);
    assert.equal(h.aprs.tracks.size, 1);
    assert.equal(h.dmr.tracks.size, 0);
  });
});

describe("channelHasSignal", () => {
  const spectrum = (hotBin) => {
    const bins = new Float32Array(2048).fill(-60);
    if (hotBin !== undefined) bins[hotBin] = -20;
    return { bins, centerFreqHz: 100_000_000, sampleRateHz: 2_048_000 };
  };

  it("looks only at the channel, ignoring the DC spike", () => {
    assert.equal(channelHasSignal(spectrum(), [100_000_000], 14_000), false);
    assert.equal(channelHasSignal(spectrum(1028), [100_000_000], 14_000), true);
    assert.equal(channelHasSignal(spectrum(1024), [100_000_000], 14_000), false);
    assert.equal(channelHasSignal(spectrum(1500), [100_000_000], 14_000), false);
    assert.equal(channelHasSignal(spectrum(), [200_000_000], 14_000), null);
  });
});
