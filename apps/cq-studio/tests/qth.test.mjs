import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  LEGACY_QTH_STORAGE_KEY,
  distanceBearing,
  dropLegacyQth,
  latLonToGrid,
  stationOf,
} from "../src/lib/qth.ts";

describe("Maidenhead", () => {
  it("knows published locators", () => {
    assert.equal(latLonToGrid(41.714775, -72.727260), "FN31pr"); // W1AW
    assert.equal(latLonToGrid(48.14666, 11.60833), "JN58td"); // Munich
    assert.equal(latLonToGrid(-34.91, -56.21166), "GF15vc"); // Montevideo
    assert.equal(latLonToGrid(0, 0), "JJ00aa");
  });
});

describe("distanceBearing", () => {
  it("measures along the great circle", () => {
    const north = distanceBearing({ lat: 0, lon: 0 }, { lat: 1, lon: 0 });
    assert.ok(Math.abs(north.km - 111.19) < 0.1);
    assert.equal(north.deg, 0);
    const west = distanceBearing({ lat: 0, lon: 0 }, { lat: 0, lon: -1 });
    assert.equal(Math.round(west.deg), 270);
    const acrossDateLine = distanceBearing({ lat: 0, lon: 179.5 }, { lat: 0, lon: -179.5 });
    assert.ok(Math.abs(acrossDateLine.km - 111.19) < 0.1);
    assert.equal(Math.round(acrossDateLine.deg), 90);
  });
});

describe("the server's station", () => {
  it("tells offline, an older server, unset and set apart", () => {
    assert.deepEqual(stationOf(null), { status: "offline", qth: null });
    assert.deepEqual(stationOf({}), { status: "oldServer", qth: null });
    assert.deepEqual(stationOf({ station: null }), { status: "unset", qth: null });
    assert.deepEqual(stationOf({ station: { latDeg: 1.5, lonDeg: -2.5 } }), {
      status: "set",
      qth: { lat: 1.5, lon: -2.5 },
    });
    for (const bad of [{}, { latDeg: 91, lonDeg: 0 }, { latDeg: "1", lonDeg: 2 }]) {
      assert.equal(stationOf({ station: bad }).qth, null);
    }
  });

  it("removes the QTH an earlier version stored, and only that", () => {
    const removed = [];
    dropLegacyQth({ removeItem: (k) => removed.push(k) });
    assert.deepEqual(removed, [LEGACY_QTH_STORAGE_KEY]);
    dropLegacyQth({ removeItem: () => { throw new Error("blocked"); } });
  });
});
