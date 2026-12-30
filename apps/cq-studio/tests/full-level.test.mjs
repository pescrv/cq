import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import path from "node:path";
import { describe, it } from "node:test";
// By path: the bundled test runs from a temporary directory, away from node_modules.
import { parse } from "../node_modules/smol-toml/dist/index.js";
import { allBands, bandContains, bandTarget, chipLabel, overlaysIn } from "../src/lib/bandplan.ts";
import { dialDigits, latestOnly, planTune, stepDigit } from "../src/lib/fullTune.ts";
import {
  DOM_DELTA_LINE,
  DOM_DELTA_PAGE,
  DOM_DELTA_PIXEL,
  FULL_VIEW,
  caliper,
  clampView,
  clippedWaterfallRect,
  formatDeltaHz,
  formatZoomLabel,
  hzToMinimapFraction,
  minimapFractionToHz,
  minimapHitTest,
  minimapJump,
  minimapRange,
  minimapResizeLens,
  minimapScrub,
  normalizeWheelDelta,
  panWithOverflow,
  reconcileMinimapAnchor,
  snapToBin,
  viewRange,
  wheelZoomFactor,
  zoomAt,
} from "../src/lib/spectrumView.ts";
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

  it("normalizes wheel deltas across pixel, line, and page modes with smooth exponential zoom", () => {
    assert.equal(normalizeWheelDelta(0, DOM_DELTA_PIXEL), 0);
    assert.equal(normalizeWheelDelta(Number.NaN, DOM_DELTA_PIXEL), 0);
    assert.equal(normalizeWheelDelta(45, DOM_DELTA_PIXEL), 45);
    assert.equal(normalizeWheelDelta(3, DOM_DELTA_LINE), 96);
    assert.equal(normalizeWheelDelta(-1, DOM_DELTA_PAGE, 400), -400);
    // Clamps extreme single-tick spikes
    assert.equal(normalizeWheelDelta(5000, DOM_DELTA_PIXEL), 600);
    assert.equal(normalizeWheelDelta(-5000, DOM_DELTA_PIXEL), -600);

    // Wheel up (negative deltaY) zooms in (> 1); wheel down zooms out (< 1); opposite deltas invert cleanly.
    const inF = wheelZoomFactor(-100, DOM_DELTA_PIXEL);
    const outF = wheelZoomFactor(100, DOM_DELTA_PIXEL);
    assert.ok(inF > 1.2 && inF < 1.4);
    assert.ok(Math.abs(inF * outF - 1) < 1e-12);
    assert.equal(wheelZoomFactor(0, DOM_DELTA_PIXEL), 1);

    assert.equal(formatZoomLabel(1), "1.0×");
    assert.equal(formatZoomLabel(2.46), "2.5×");
    assert.equal(formatZoomLabel(16.2), "16×");
  });

  it("pans inside the captured span first and smoothly retunes LO past edges or at 1x", () => {
    // At 1x zoom, any pan retunes LO directly.
    const at1x = panWithOverflow(FULL_VIEW, 150_000, 100_000_000, 2_048_000, 2048);
    assert.deepEqual(at1x, { view: { zoom: 1, panHz: 0 }, centerHz: 100_150_000, retuned: true });

    // At 4x zoom, panLimit = (2_048_000 - 512_000)/2 = 768_000 Hz.
    const zoomed = { zoom: 4, panHz: 0 };
    const inside = panWithOverflow(zoomed, 300_000, 100_000_000, 2_048_000, 2048);
    assert.deepEqual(inside, { view: { zoom: 4, panHz: 300_000 }, centerHz: 100_000_000, retuned: false });

    // Crossing the edge keeps panHz clamped at +768_000 and spills the exact remainder (+232_000) into LO.
    const pastEdge = panWithOverflow(zoomed, 1_000_000, 100_000_000, 2_048_000, 2048);
    assert.deepEqual(pastEdge, { view: { zoom: 4, panHz: 768_000 }, centerHz: 100_232_000, retuned: true });
    // Continuous total center: centerHz + panHz === 100_000_000 + 1_000_000
    assert.equal(pastEdge.centerHz + pastEdge.view.panHz, 101_000_000);

    // Clamps safely at 0 Hz lower bound.
    const floor = panWithOverflow(FULL_VIEW, -5_000_000, 1_000_000, 2_048_000, 2048);
    assert.equal(floor.centerHz, 0);
  });

  it("maps minimap fractions, anchors, jumps, scrubs, lens resizing, and hit testing", () => {
    const r = minimapRange(100_000_000, 2_000_000, 3);
    assert.deepEqual(r, { loHz: 97_000_000, hiHz: 103_000_000, centerHz: 100_000_000, spanHz: 6_000_000 });
    assert.equal(minimapFractionToHz(0.5, r.loHz, r.hiHz), 100_000_000);
    assert.equal(minimapFractionToHz(-0.5, r.loHz, r.hiHz), 97_000_000);
    assert.equal(minimapFractionToHz(1.5, r.loHz, r.hiHz), 103_000_000);
    assert.equal(hzToMinimapFraction(101_500_000, r.loHz, r.hiHz), 0.75);

    // Anchor stays steady for small local pans and recenters on larger jumps.
    assert.equal(reconcileMinimapAnchor(100e6, 100.5e6, 2e6, 3), 100e6);
    assert.equal(reconcileMinimapAnchor(100e6, 102.5e6, 2e6, 3), 102.5e6);

    // Jump inside live capture when zoomed -> moves panHz only; outside -> retunes LO centered.
    const inJump = minimapJump(100_400_000, { zoom: 4, panHz: 0 }, 100_000_000, 2_048_000, 2048);
    assert.deepEqual(inJump, { view: { zoom: 4, panHz: 400_000 }, centerHz: 100_000_000, retuned: false });
    const outJump = minimapJump(102_000_000, { zoom: 4, panHz: 0 }, 100_000_000, 2_048_000, 2048);
    assert.deepEqual(outJump, { view: { zoom: 4, panHz: 0 }, centerHz: 102_000_000, retuned: true });
    const jump1x = minimapJump(101_200_000, FULL_VIEW, 100_000_000, 2_048_000, 2048);
    assert.deepEqual(jump1x, { view: FULL_VIEW, centerHz: 101_200_000, retuned: true });

    // Scrub maintains exact center continuity across the capture boundary.
    const scrub = minimapScrub(101_200_000, { zoom: 4, panHz: 0 }, 100_000_000, 2_048_000, 2048);
    assert.equal(scrub.retuned, true);
    assert.equal(scrub.centerHz + scrub.view.panHz, 101_200_000);

    // Lens edge resize anchors opposite edge cleanly.
    const resized = minimapResizeLens("left", 99_500_000, 99_000_000, 100_000_000, 100_000_000, 2_000_000, 2048);
    const resizedRange = viewRange(100_000_000, 2_000_000, resized);
    assert.ok(Math.abs(resizedRange.loHz - 99_500_000) < 1);
    assert.ok(Math.abs(resizedRange.hiHz - 100_000_000) < 1);

    // Hit testing distinguishes edges, interior lens, and track; disables edge handles on tiny lenses.
    assert.equal(minimapHitTest(100, 100, 200), "left-edge");
    assert.equal(minimapHitTest(202, 100, 200), "right-edge");
    assert.equal(minimapHitTest(150, 100, 200), "lens");
    assert.equal(minimapHitTest(50, 100, 200), "track");
    assert.equal(minimapHitTest(100, 100, 114), "lens");
  });

  it("clips waterfall draw rects cleanly during optimistic off-edge panning", () => {
    // Full overlap (normal 1x view)
    const full = clippedWaterfallRect(99e6, 101e6, 99e6, 101e6, 2048, 46, 800);
    assert.deepEqual(full, { sx: 0, sw: 2048, dx: 46, dw: 800 });

    // Shifted right by 0.5 MHz (half of left side overlaps; right quarter is beyond capture)
    const shifted = clippedWaterfallRect(99.5e6, 101.5e6, 99e6, 101e6, 2048, 46, 800);
    assert.deepEqual(shifted, { sx: 512, sw: 1536, dx: 46, dw: 600 });

    // Disjoint (panned past entire capture before next frame arrives)
    assert.equal(clippedWaterfallRect(102e6, 104e6, 99e6, 101e6, 2048, 46, 800), null);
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
