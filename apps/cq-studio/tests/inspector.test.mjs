import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { renameBookmark } from "../src/lib/bookmarks.ts";
import {
  bandwidthRangeForMode,
  clampBandwidthForMode,
  clampFftRange,
  clampReplaySeconds,
  computeSpectrumMetrics,
  formatBandwidthLabel,
  formatBinWidth,
  formatBytes,
  formatSampleRateMsps,
  nextVfoName,
  totalDrops,
  validateSweepRange,
  validateWindowWatch,
} from "../src/lib/inspector.ts";

describe("inspector bandwidth helpers", () => {
  it("clamps bandwidth to exact server mode bounds", () => {
    assert.deepEqual(bandwidthRangeForMode("NFM"), { min: 5_000, max: 50_000, step: 500, defaultHz: 12_500 });
    assert.equal(clampBandwidthForMode("WFM", 50_000), 100_000);
    assert.equal(clampBandwidthForMode("WFM", 300_000), 250_000);
    assert.equal(clampBandwidthForMode("CW", 300), 300);
    assert.equal(clampBandwidthForMode("CW", 5_000), 2_400);
    assert.equal(clampBandwidthForMode("USB", 100), 500);
    assert.equal(clampBandwidthForMode("AM", Number.NaN), 10_000);
  });

  it("formats bandwidth labels concisely", () => {
    assert.equal(formatBandwidthLabel(12_500), "12.5 kHz");
    assert.equal(formatBandwidthLabel(180_000), "180 kHz");
    assert.equal(formatBandwidthLabel(500), "500 Hz");
    assert.equal(formatBandwidthLabel(0), "—");
  });
});

describe("inspector range, replay and VFO helpers", () => {
  it("clamps FFT dBFS range with minimum 10 dB span", () => {
    assert.deepEqual(clampFftRange(-120, -20), { min: -120, max: -20 });
    assert.deepEqual(clampFftRange(-180, -175), { min: -160, max: -150 });
    assert.deepEqual(clampFftRange(15, 25), { min: 10, max: 20 });
    assert.deepEqual(clampFftRange(-50, -55), { min: -50, max: -40 });
  });

  it("clamps instant replay duration to 15..60 s", () => {
    assert.equal(clampReplaySeconds(5), 15);
    assert.equal(clampReplaySeconds(30), 30);
    assert.equal(clampReplaySeconds(120), 60);
    assert.equal(clampReplaySeconds(Number.NaN), 30);
  });

  it("generates sequential non-colliding VFO names", () => {
    assert.equal(nextVfoName([{ name: "Radio" }]), "VFO 2");
    assert.equal(nextVfoName([{ name: "Radio" }, { name: "VFO 2" }]), "VFO 3");
    assert.equal(nextVfoName([{ name: "vfo 2" }]), "VFO 3");
  });
});

describe("spectrum and status bar metrics", () => {
  it("computes peak, floor and bin width from SFFT", () => {
    assert.deepEqual(computeSpectrumMetrics(null), { peakDbfs: null, floorDbfs: null, binWidthHz: null });
    const sfft = {
      magic: "SFFT",
      binCount: 4,
      centerFreqHz: 145_500_000,
      sampleRateHz: 2_048_000,
      minDb: -120,
      maxDb: -20,
      bins: new Float32Array([-95, -90, -85, -40]),
    };
    const m = computeSpectrumMetrics(sfft);
    assert.equal(m.peakDbfs, -40);
    assert.equal(m.floorDbfs, -90);
    assert.equal(m.binWidthHz, 512_000);
  });

  it("sums drop counters and formats rates/sizes", () => {
    assert.equal(totalDrops(undefined), 0);
    assert.equal(
      totalDrops({
        dspDroppedBlocks: 2,
        decoderDroppedBlocks: 3,
        sourceDiscontinuities: 1,
        clientDroppedEvents: 4,
        clientDroppedStrips: 5,
      }),
      15,
    );
    assert.equal(formatSampleRateMsps(2_048_000), "2.048 MSPS");
    assert.equal(formatBinWidth(1000), "1.00 kHz/bin");
    assert.equal(formatBinWidth(500), "500 Hz/bin");
    assert.equal(formatBytes(512), "512 B");
    assert.equal(formatBytes(2048), "2.0 KB");
    assert.equal(formatBytes(3 * 1024 * 1024), "3.0 MB");
  });
});

describe("sweep, window watch and bookmark rename validation", () => {
  it("validates sweep requests", () => {
    assert.deepEqual(validateSweepRange("88", "108", "1000"), {
      ok: true,
      request: { startHz: 88_000_000, endHz: 108_000_000, dwellMs: 1000 },
    });
    assert.equal(validateSweepRange("108", "88", "1000").ok, false);
    assert.equal(validateSweepRange("88", "108", "100").ok, false);
    assert.equal(validateSweepRange("abc", "108", "1000").ok, false);
  });

  it("validates window watch center frequency", () => {
    assert.deepEqual(validateWindowWatch("145.5"), { ok: true, centerHz: 145_500_000 });
    assert.equal(validateWindowWatch("-5").ok, false);
    assert.equal(validateWindowWatch("9999").ok, false);
  });

  it("renames a bookmark while ignoring empty labels", () => {
    const list = [{ id: "a", label: "Old", freqHz: 145_500_000, mode: "NFM" }];
    assert.equal(renameBookmark(list, "a", "  New Name  ")[0].label, "New Name");
    assert.equal(renameBookmark(list, "a", "   ")[0].label, "Old");
  });
});
