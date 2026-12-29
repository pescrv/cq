import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import path from "node:path";
import { describe, it } from "node:test";
// By path: the bundled test runs from a temporary directory, away from node_modules.
import { parse } from "../node_modules/smol-toml/dist/index.js";
import { allBands, bandContains, bandTarget, chipLabel, overlaysIn } from "../src/lib/bandplan.ts";
import { dialDigits, latestOnly, planTune, stepDigit } from "../src/lib/fullTune.ts";
import { FULL_VIEW, caliper, clampView, formatDeltaHz, snapToBin, viewRange, zoomAt } from "../src/lib/spectrumView.ts";
import { clearRows, pushRow, rowAt, rowCount } from "../src/lib/waterfallHistory.ts";

// Tests run from the package root.
const dir = path.resolve("../../bandplans");
const plans = readdirSync(dir)
  .filter((f) => f.endsWith(".toml"))
  .map((f) => parse(readFileSync(path.join(dir, f), "utf8")))
  .map(({ meta, bands = [], utility = [] }) => ({ id: meta.id, name: meta.name, bands, utility }));

describe("bandplans of the repository", () => {
  it("every band has a chip that tunes inside it", () => {
    assert.ok(plans.length >= 4);
    for (const plan of plans) {
      for (const band of allBands(plan)) {
        assert.ok(chipLabel(band).length > 0);
        assert.ok(bandContains(band, bandTarget(band).freqHz), `${plan.id} ${band.name}`);
      }
    }
  });

  it("overlays carry the labels of the file", () => {
    const es = plans.find((p) => p.id === "itu-r1-es");
    const labels = overlaysIn(es, 144_750_000, 146_800_000).map((o) => o.label);
    assert.ok(labels.includes("Simplex FM (calling 145.500 MHz)"));
    assert.ok(labels.includes("APRS Europe 144.800 MHz (1200 AFSK)"));
    assert.ok(!labels.some((l) => l.includes("70cm")));
    assert.deepEqual(bandTarget(es.utility.find((b) => b.mode === "AM")).mode, "AM");
  });
});

describe("dial", () => {
  it("shows GHz to Hz and steps one digit exactly", () => {
    assert.equal(dialDigits(145_775_000), "00145775000");
    assert.equal(stepDigit(145_775_000, 3, 1), 145_776_000);
    assert.equal(stepDigit(145_999_000, 3, 1), 146_000_000);
    assert.equal(stepDigit(500, 6, -1), 0);
  });

  it("moves the VFO inside the span and the centre outside it", () => {
    const state = {
      centerFreq: 145_775_000,
      sampleRate: 2_048_000,
      selectedVfo: "Radio",
      vfos: [{ name: "Radio", offset: 25_000, bandwidth: 12_500, reference: 0 }],
    };
    assert.deepEqual(planTune(state, 145_500_000), { type: "offset", offsetHz: -275_000 });
    assert.deepEqual(planTune(state, 100_000_000), { type: "center", freqHz: 99_975_000 });
  });

  it("sends only the last of the values asked for while busy", async () => {
    const sent = [];
    await new Promise((idle) => {
      const send = latestOnly(async (v) => void sent.push(v), idle);
      send(1);
      send(2);
      send(3);
    });
    assert.deepEqual(sent, [1, 3]);
  });
});

describe("view and caliper", () => {
  it("zooms around the pointer and stays inside the capture", () => {
    const view = zoomAt(FULL_VIEW, 0.75, 4, 2_048_000, 2048);
    const before = viewRange(100e6, 2_048_000, FULL_VIEW);
    const after = viewRange(100e6, 2_048_000, view);
    assert.equal(after.loHz + 0.75 * (after.hiHz - after.loHz), before.loHz + 0.75 * (before.hiHz - before.loHz));
    assert.deepEqual(clampView({ zoom: 0.2, panHz: 9e9 }, 2_048_000, 2048), { zoom: 1, panHz: 0 });
    assert.equal(clampView({ zoom: 1e9, panHz: 0 }, 2_048_000, 2048).zoom, 64);
  });

  it("gives exact differences on the bin grid", () => {
    const hz = (f) => snapToBin(f, 145_775_000, 2_048_000, 2048);
    const d = caliper({ hz: hz(145_500_200), timeMs: 1000 }, { hz: hz(145_775_300), timeMs: 3500 });
    assert.deepEqual(d, { df: 275_000, dt: 2.5 });
    assert.equal(caliper({ hz: 1, timeMs: null }, { hz: 2, timeMs: 5 }).dt, null);
    assert.equal(formatDeltaHz(275_000), "275 000 Hz");
  });
});

describe("waterfall history", () => {
  it("keeps rows newest first and forgets on clear", () => {
    clearRows();
    for (let i = 0; i < 1100; i += 1) pushRow(Float32Array.of(i), i);
    assert.equal(rowCount(), 1024);
    assert.equal(rowAt(0).timeMs, 1099);
    assert.equal(rowAt(1023).timeMs, 76);
    clearRows();
    assert.equal(rowAt(0), null);
  });
});
