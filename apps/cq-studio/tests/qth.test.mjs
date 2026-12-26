import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  QTH_STORAGE_KEY,
  distanceBearing,
  gridToLatLon,
  latLonToGrid,
  loadQth,
  saveQth,
} from "../src/lib/qth.ts";

describe("Maidenhead", () => {
  it("knows published locators", () => {
    assert.equal(latLonToGrid(41.714775, -72.727260), "FN31pr"); // W1AW
    assert.equal(latLonToGrid(48.14666, 11.60833), "JN58td"); // Munich
    assert.equal(latLonToGrid(-34.91, -56.21166), "GF15vc"); // Montevideo
    assert.equal(latLonToGrid(0, 0), "JJ00aa");
    assert.deepEqual(gridToLatLon("JJ00"), { lat: 0.5, lon: 1 });
  });

  it("round trips through the centre of the square", () => {
    for (const grid of ["AA00aa", "RR99xx", "FN31pr", "JJ00aa"]) {
      const at = gridToLatLon(grid);
      assert.equal(latLonToGrid(at.lat, at.lon), grid);
    }
  });

  it("rejects what is not a locator", () => {
    for (const bad of ["", "JN5", "JN58t", "ZZ00", "JN5xtd", "JN58zz", "JN58td99"]) {
      assert.equal(gridToLatLon(bad), null, bad);
    }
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

describe("stored QTH", () => {
  const storage = () => {
    const data = new Map();
    return {
      getItem: (k) => data.get(k) ?? null,
      setItem: (k, v) => data.set(k, v),
      removeItem: (k) => data.delete(k),
    };
  };

  it("has no default, saves and clears", () => {
    const s = storage();
    assert.equal(loadQth(s), null);
    saveQth(s, { lat: 1.5, lon: 2.5 });
    assert.deepEqual(loadQth(s), { lat: 1.5, lon: 2.5 });
    saveQth(s, null);
    assert.equal(s.getItem(QTH_STORAGE_KEY), null);
  });

  it("treats bad data as unset", () => {
    for (const bad of ["{", "null", "[]", '{"lat":"1","lon":2}', '{"lat":91,"lon":0}', '{"lat":0}']) {
      assert.equal(loadQth({ getItem: () => bad }), null, bad);
    }
    assert.equal(loadQth({ getItem: () => { throw new Error("blocked"); } }), null);
  });
});
