import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  DEFAULT_FPS_WINDOW_SIZE,
  WaterfallFpsEstimator,
  formatFpsLabel,
} from "../src/lib/waterfallStats.ts";

describe("WaterfallFpsEstimator", () => {
  it("returns null before two valid samples are recorded", () => {
    const est = new WaterfallFpsEstimator();
    assert.equal(est.sampleCount, 0);
    assert.equal(est.estimateFps(), null);

    est.recordFrame(1000);
    assert.equal(est.sampleCount, 1);
    assert.equal(est.estimateFps(), null);
  });

  it("estimates steady frame rate accurately", () => {
    const est = new WaterfallFpsEstimator();
    // 25 fps => 40 ms between frames
    for (let i = 0; i < 6; i += 1) {
      est.recordFrame(1000 + i * 40);
    }
    const fps = est.estimateFps();
    assert.ok(fps !== null);
    assert.ok(Math.abs(fps - 25) < 1e-9, `expected 25 fps, got ${fps}`);
    assert.equal(est.sampleCount, 6);
  });

  it("enforces rolling window size and drops oldest samples", () => {
    const est = new WaterfallFpsEstimator(4);
    // Old slow interval: 1000 ms (1 fps)
    est.recordFrame(0);
    est.recordFrame(1000);
    // New fast frames: 20 fps (50 ms spacing)
    est.recordFrame(1050);
    est.recordFrame(1100);
    est.recordFrame(1150);

    // Retained window: [1000, 1050, 1100, 1150] => 3 intervals / 150 ms = 20 fps
    assert.equal(est.sampleCount, 4);
    const fps = est.estimateFps();
    assert.ok(fps !== null);
    assert.ok(Math.abs(fps - 20) < 1e-9, `expected 20 fps, got ${fps}`);
  });

  it("clamps invalid window sizes safely", () => {
    const tooSmall = new WaterfallFpsEstimator(1);
    tooSmall.recordFrame(100);
    tooSmall.recordFrame(200);
    assert.equal(tooSmall.sampleCount, 2);
    assert.equal(tooSmall.estimateFps(), 10);

    const nanWindow = new WaterfallFpsEstimator(Number.NaN);
    for (let i = 0; i < DEFAULT_FPS_WINDOW_SIZE + 5; i += 1) {
      nanWindow.recordFrame(i * 100);
    }
    assert.equal(nanWindow.sampleCount, DEFAULT_FPS_WINDOW_SIZE);
  });

  it("ignores non-finite timestamps (NaN, Infinity, -Infinity)", () => {
    const est = new WaterfallFpsEstimator();
    est.recordFrame(Number.NaN);
    est.recordFrame(Number.POSITIVE_INFINITY);
    est.recordFrame(Number.NEGATIVE_INFINITY);
    assert.equal(est.sampleCount, 0);
    assert.equal(est.estimateFps(), null);

    est.recordFrame(1000);
    est.recordFrame(Number.NaN);
    est.recordFrame(Number.POSITIVE_INFINITY);
    est.recordFrame(1050);
    assert.equal(est.sampleCount, 2);
    assert.equal(est.estimateFps(), 20);
  });

  it("returns null when elapsed span is zero (duplicate timestamps)", () => {
    const est = new WaterfallFpsEstimator();
    est.recordFrame(500);
    est.recordFrame(500);
    est.recordFrame(500);
    assert.equal(est.estimateFps(), null);
  });

  it("recovers cleanly on clock regression by resetting the rolling window", () => {
    const est = new WaterfallFpsEstimator();
    est.recordFrame(1000);
    est.recordFrame(1040);
    est.recordFrame(1080);
    assert.equal(est.estimateFps(), 25);

    // Clock steps backward
    est.recordFrame(200);
    assert.equal(est.sampleCount, 1);
    assert.equal(est.estimateFps(), null);

    // Resumes estimating normally from the new baseline
    est.recordFrame(250);
    est.recordFrame(300);
    assert.equal(est.sampleCount, 3);
    assert.equal(est.estimateFps(), 20);
  });

  it("clears state completely on reset()", () => {
    const est = new WaterfallFpsEstimator();
    est.recordFrame(0);
    est.recordFrame(100);
    assert.equal(est.estimateFps(), 10);

    est.reset();
    assert.equal(est.sampleCount, 0);
    assert.equal(est.estimateFps(), null);

    est.recordFrame(500);
    est.recordFrame(550);
    assert.equal(est.estimateFps(), 20);
  });
});

describe("formatFpsLabel", () => {
  it("formats finite positive FPS values with one decimal place", () => {
    assert.equal(formatFpsLabel(24), "24.0 fps");
    assert.equal(formatFpsLabel(29.97), "30.0 fps");
    assert.equal(formatFpsLabel(12.34), "12.3 fps");
    assert.equal(formatFpsLabel(0.5), "0.5 fps");
  });

  it("returns em-dash for null, undefined, zero, negative, or non-finite values", () => {
    assert.equal(formatFpsLabel(null), "—");
    assert.equal(formatFpsLabel(undefined), "—");
    assert.equal(formatFpsLabel(0), "—");
    assert.equal(formatFpsLabel(-0), "—");
    assert.equal(formatFpsLabel(-15), "—");
    assert.equal(formatFpsLabel(Number.NaN), "—");
    assert.equal(formatFpsLabel(Number.POSITIVE_INFINITY), "—");
    assert.equal(formatFpsLabel(Number.NEGATIVE_INFINITY), "—");
  });
});
