import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { countdown, formatAos, isUnknownMethod, splitTrack, tleNote } from "../src/lib/satellite.ts";

const at = (h, m, day = 27) => new Date(2026, 11, day, h, m).getTime();
const pass = { noradId: 59051, name: "Meteor-M N2-4", freqHz: 137_900_000, aosMs: at(14, 41), losMs: at(14, 55), maxElevationDeg: 46 };

describe("pass rows", () => {
  it("gives local time, with the day when it is not today", () => {
    assert.equal(formatAos(at(14, 41), at(9, 0)), "14:41");
    assert.equal(formatAos(at(1, 38, 28), at(9, 0)), "Mon 01:38");
  });

  it("counts down to AOS and then to LOS", () => {
    assert.equal(countdown(pass, at(12, 28)), "in 2h 13m");
    assert.equal(countdown(pass, at(14, 36)), "in 5:00");
    assert.equal(countdown(pass, at(14, 52)), "3:00 left");
  });
});

describe("elements", () => {
  const sat = { tle: { epochMs: at(0, 0, 20), fetchedMs: 0 }, fetching: false, position: {} };

  it("says nothing while fresh and the age once stale", () => {
    assert.equal(tleNote(sat, at(12, 0, 22)), null);
    assert.equal(tleNote(sat, at(12, 0, 24)), "TLE 4 d old");
    assert.match(tleNote({ ...sat, position: null }, at(12, 0, 24)), /unusable/);
  });

  it("says what to do without any", () => {
    assert.match(tleNote({ ...sat, tle: null }, 0), /internet/);
    assert.match(tleNote({ ...sat, tle: null, fetching: true }, 0), /fetching/);
  });
});

it("recognises an older server", () => {
  assert.equal(isUnknownMethod("unknown or invalid RPC method"), true);
  assert.equal(isUnknownMethod("RPC timeout after 10000ms: satellite.passes"), false);
});

it("cuts a ground track at the antimeridian", () => {
  const parts = splitTrack([[10, 170], [12, 178], [14, -178], [16, -170]]);
  assert.equal(parts.length, 2);
  assert.deepEqual(parts[0].at(-1), [13, 180]);
  assert.deepEqual(parts[1][0], [13, -180]);
  assert.deepEqual(splitTrack([]), []);
});
