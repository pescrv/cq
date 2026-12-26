import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  ADSB_TRACK_TTL_MS,
  parseAdsbReport,
  projectRadar,
  updateAircraftTracks,
} from "../src/lib/adsbRadar.ts";
import { activeVisualDecoders } from "../src/lib/decoderFilter.ts";

const frame = (payload) => ({ decoder: "adsb", payload });

describe("parseAdsbReport", () => {
  it("reads the engine payload and drops null fields", () => {
    assert.deepEqual(
      parseAdsbReport(
        frame({ icao: "34510A", callsign: "IBE3412 ", altitude_ft: 36000, lat: null, lon: null }),
      ),
      { icao: "34510A", callsign: "IBE3412", altitudeFt: 36000 },
    );
  });

  it("rejects other decoders, missing icao and out-of-range positions", () => {
    assert.equal(parseAdsbReport({ decoder: "ais", payload: { icao: "A" } }), null);
    assert.equal(parseAdsbReport(frame({})), null);
    assert.equal(parseAdsbReport(null), null);
    assert.deepEqual(parseAdsbReport(frame({ icao: "A", lat: 91, lon: 0 })), { icao: "A" });
  });
});

describe("radar tracks and projection", () => {
  it("stays empty until a position arrives", () => {
    assert.equal(projectRadar(new Map(), 0), null);
    const tracks = updateAircraftTracks(new Map(), { icao: "A", callsign: "X1" }, 0);
    assert.equal(projectRadar(tracks, 0), null);
  });

  it("merges partial reports and expires silent aircraft", () => {
    let tracks = updateAircraftTracks(new Map(), { icao: "A", callsign: "X1" }, 0);
    tracks = updateAircraftTracks(tracks, { icao: "A", lat: 40, lon: -3 }, 1000);
    assert.equal(tracks.get("A").callsign, "X1");
    assert.equal(tracks.get("A").lat, 40);
    assert.equal(projectRadar(tracks, 1001 + ADSB_TRACK_TTL_MS), null);
    tracks = updateAircraftTracks(tracks, { icao: "B" }, 1001 + ADSB_TRACK_TTL_MS);
    assert.deepEqual([...tracks.keys()], ["B"]);
  });

  it("projects north up and east right around the bounding box", () => {
    let tracks = updateAircraftTracks(new Map(), { icao: "SW", lat: 40, lon: -4 }, 0);
    tracks = updateAircraftTracks(tracks, { icao: "NE", lat: 41, lon: -3 }, 0);
    const radar = projectRadar(tracks, 0);
    assert.equal(radar.centerLat, 40.5);
    assert.equal(radar.centerLon, -3.5);
    const [sw, ne] = radar.points;
    assert.ok(sw.x < 0 && sw.y > 0 && ne.x > 0 && ne.y < 0);
    assert.ok(radar.points.every((p) => Math.hypot(p.x, p.y) < 1));
  });

  it("handles the antimeridian and a single aircraft", () => {
    let tracks = updateAircraftTracks(new Map(), { icao: "A", lat: 0, lon: 179.9 }, 0);
    assert.deepEqual(projectRadar(tracks, 0).points.map((p) => Math.hypot(p.x, p.y)), [0]);
    tracks = updateAircraftTracks(tracks, { icao: "B", lat: 0, lon: -179.9 }, 0);
    assert.equal(projectRadar(tracks, 0).rangeKm, 20);
  });
});

describe("activeVisualDecoders", () => {
  it("follows only enabled visual decoders", () => {
    assert.deepEqual(
      activeVisualDecoders([
        { module: "adsb", enabled: true },
        { module: "meteor-lrpt", enabled: false },
        { module: "noaa-apt", enabled: true },
      ]),
      { adsb: true, meteor: false },
    );
    assert.deepEqual(activeVisualDecoders([]), { adsb: false, meteor: false });
  });
});
