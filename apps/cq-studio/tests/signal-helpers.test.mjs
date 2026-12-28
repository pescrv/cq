import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  AUDIO_MAX_LEAD_SEC,
  AUDIO_MIN_BUFFER_SEC,
  clampVolume,
  computeAudioStartTime,
  computeAvailableAudioFrames,
  fillPcm16Channel,
} from "../src/lib/audio.ts";
import {
  SPECTRUM_LEFT_PAD,
  SPECTRUM_TOP_PAD,
  S_METER_MAX_DBFS,
  S_METER_MIN_DBFS,
  S_METER_S9_DBFS,
  WATERFALL_COLOR_LUT,
  buildWaterfallColorLut,
  canvasPointToFreqDb,
  computeSpectrumLayout,
  dbToLutIndex,
  dbToPercent,
  dbToSUnit,
  formatAxisFreqMhz,
  formatBinWidth,
  formatCursorFreqMhz,
  formatDbfs,
  frequencyToX,
  normalizeDb,
  sampleWaterfallRgb,
  stepPeakHoldDb,
  xToFrequency,
} from "../src/lib/signal.ts";
import { SimgRowBuffer, tileToRgba } from "../src/lib/simgBuffer.ts";

/** Build a SIMG frame matching `src/bridge/types.ts`. */
function makeSimg({
  width,
  rowIndex,
  rowCount,
  channels = 1,
  seq = 1,
  timestampMs = 1_700_000_000_000,
  isFinalTile = false,
  pixels,
}) {
  const data =
    pixels ??
    new Uint8Array(Math.max(0, width) * Math.max(0, rowCount) * Math.max(0, channels));
  return {
    magic: "SIMG",
    width,
    rowIndex,
    rowCount,
    channels,
    flags: isFinalTile ? 1 : 0,
    isFinalTile,
    seq,
    timestampMs,
    pixels: data,
  };
}

describe("SMeter signal helpers", () => {
  it("converts dBFS to clamped percentage and rejects non-finite inputs", () => {
    assert.equal(dbToPercent(S_METER_MIN_DBFS), 0);
    assert.equal(dbToPercent(-60), 50);
    assert.equal(dbToPercent(S_METER_MAX_DBFS), 100);
    assert.equal(dbToPercent(-150), 0);
    assert.equal(dbToPercent(12), 100);

    // Non-finite inputs and degenerate ranges collapse safely to 0.
    assert.equal(dbToPercent(Number.NaN), 0);
    assert.equal(dbToPercent(Number.POSITIVE_INFINITY), 0);
    assert.equal(dbToPercent(Number.NEGATIVE_INFINITY), 0);
    assert.equal(dbToPercent(-50, -40, -40), 0);
    assert.equal(dbToPercent(-50, -20, -80), 0);
    assert.equal(dbToPercent(-50, Number.NaN, 0), 0);

    // Custom ranges work linearly.
    assert.equal(dbToPercent(-90, -100, -60), 25);
  });

  it("formats dBm/dBFS values into S-units and S9+dB", () => {
    assert.equal(dbToSUnit(S_METER_S9_DBFS), "S9");
    assert.equal(dbToSUnit(-79), "S8");
    assert.equal(dbToSUnit(-85), "S7");
    assert.equal(dbToSUnit(-97), "S5");
    assert.equal(dbToSUnit(-121), "S1");
    assert.equal(dbToSUnit(-160), "S1");

    // Over S9 rounding boundaries.
    assert.equal(dbToSUnit(-72.6), "S9");
    assert.equal(dbToSUnit(-72.5), "S9+1");
    assert.equal(dbToSUnit(-53), "S9+20");
    assert.equal(dbToSUnit(-33), "S9+40");
    assert.equal(dbToSUnit(0), "S9+73");

    // Non-finite inputs return em-dash.
    assert.equal(dbToSUnit(Number.NaN), "—");
    assert.equal(dbToSUnit(Number.POSITIVE_INFINITY), "—");
    assert.equal(dbToSUnit(Number.NEGATIVE_INFINITY), "—");
  });

  it("formats dBFS labels safely", () => {
    assert.equal(formatDbfs(-73), "-73.0 dBFS");
    assert.equal(formatDbfs(-53.24, 2), "-53.24 dBFS");
    assert.equal(formatDbfs(Number.NaN), "— dBFS");
    assert.equal(formatDbfs(Number.NEGATIVE_INFINITY), "— dBFS");
  });

  it("steps peak-hold decay without letting non-finite samples poison state", () => {
    assert.equal(stepPeakHoldDb(null, null), null);
    assert.equal(stepPeakHoldDb(null, Number.NaN), null);
    assert.equal(stepPeakHoldDb(null, -80), -80);
    assert.equal(stepPeakHoldDb(null, -150), S_METER_MIN_DBFS);

    // Normal decay.
    assert.ok(Math.abs(stepPeakHoldDb(-60, -90, 0.8) - -60.8) < 1e-9);
    // Floor clamp.
    assert.equal(stepPeakHoldDb(-119.5, -120, 0.8), S_METER_MIN_DBFS);
    // Louder finite sample lifts peak.
    assert.equal(stepPeakHoldDb(-70, -45, 0.8), -45);
    // Non-finite sample does not overwrite peak; normal decay continues.
    assert.ok(Math.abs(stepPeakHoldDb(-70, Number.POSITIVE_INFINITY, 0.8) - -70.8) < 1e-9);
    assert.ok(Math.abs(stepPeakHoldDb(-70, Number.NaN, 0.8) - -70.8) < 1e-9);
  });
});

describe("SpectrumWaterfall colormap and coordinate helpers", () => {
  it("builds a deterministic 256-entry RGB lookup table", () => {
    const lut = buildWaterfallColorLut();
    assert.equal(lut.length, 256 * 3);
    assert.deepEqual(Array.from(lut), Array.from(WATERFALL_COLOR_LUT));
    // Endpoints match declared deep-navy -> near-white stops.
    assert.deepEqual(Array.from(lut.subarray(0, 3)), [6, 10, 18]);
    assert.deepEqual(Array.from(lut.subarray(255 * 3, 256 * 3)), [255, 251, 235]);
  });

  it("clamps dB normalization, LUT indices, and non-finite inputs", () => {
    assert.equal(normalizeDb(-110, -110, -20), 0);
    assert.equal(normalizeDb(-65, -110, -20), 0.5);
    assert.equal(normalizeDb(-20, -110, -20), 1);
    assert.equal(normalizeDb(-200, -110, -20), 0);
    assert.equal(normalizeDb(40, -110, -20), 1);

    // Non-finite values always map safely to floor (index 0).
    for (const bad of [Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY]) {
      assert.equal(normalizeDb(bad, -110, -20), 0);
      assert.equal(dbToLutIndex(bad, -110, -20), 0);
      assert.deepEqual(sampleWaterfallRgb(bad, -110, -20), [6, 10, 18]);
    }
    assert.equal(normalizeDb(-50, Number.NaN, -20), 0);
    assert.equal(normalizeDb(-50, -110, Number.POSITIVE_INFINITY), 0);

    // Collapsed range floors span to 1 dB.
    assert.equal(normalizeDb(-49.5, -50, -50), 0.5);
    assert.equal(dbToLutIndex(-110, -110, -20), 0);
    assert.equal(dbToLutIndex(-20, -110, -20), 255);
    assert.deepEqual(sampleWaterfallRgb(-20, -110, -20), [255, 251, 235]);
    assert.deepEqual(sampleWaterfallRgb(999, -110, -20), [255, 251, 235]);
    assert.deepEqual(sampleWaterfallRgb(-999, -110, -20), [6, 10, 18]);
  });

  it("maps frequencies and canvas coordinates bidirectionally with bounds checks", () => {
    const layout = computeSpectrumLayout(960, 340);
    assert.equal(layout.plotW, 960 - 46 - 12);
    assert.ok(layout.specH >= 70);
    assert.ok(layout.wfH >= 60);

    // Tiny or non-finite canvas sizes respect minimum layout dimensions.
    const tiny = computeSpectrumLayout(10, 10);
    assert.equal(tiny.plotW, 64);
    assert.equal(tiny.specH, 70);
    assert.equal(tiny.wfH, 60);
    assert.deepEqual(computeSpectrumLayout(Number.NaN, Number.NaN), tiny);

    const center = 145_500_000;
    const rate = 2_000_000;
    const leftX = frequencyToX(144_500_000, center, rate, layout.plotW);
    const midX = frequencyToX(center, center, rate, layout.plotW);
    const rightX = frequencyToX(146_500_000, center, rate, layout.plotW);

    assert.equal(leftX, SPECTRUM_LEFT_PAD);
    assert.equal(midX, SPECTRUM_LEFT_PAD + layout.plotW / 2);
    assert.equal(rightX, SPECTRUM_LEFT_PAD + layout.plotW);

    assert.equal(xToFrequency(leftX, center, rate, layout.plotW), 144_500_000);
    assert.equal(xToFrequency(midX, center, rate, layout.plotW), center);
    assert.equal(xToFrequency(rightX, center, rate, layout.plotW), 146_500_000);

    // Out-of-bounds X and invalid parameters return null.
    assert.equal(xToFrequency(SPECTRUM_LEFT_PAD - 1, center, rate, layout.plotW), null);
    assert.equal(xToFrequency(SPECTRUM_LEFT_PAD + layout.plotW + 1, center, rate, layout.plotW), null);
    assert.equal(xToFrequency(midX, center, 0, layout.plotW), null);
    assert.equal(frequencyToX(center, center, -100, layout.plotW), null);
    assert.equal(frequencyToX(Number.NaN, center, rate, layout.plotW), null);
  });

  it("maps pointer coordinates to freq and optional dBFS inside the spectrum pane", () => {
    const sfft = {
      centerFreqHz: 137_100_000,
      sampleRateHz: 1_000_000,
      minDb: -100,
      maxDb: -20,
    };
    const layout = computeSpectrumLayout(960, 340);
    const midX = SPECTRUM_LEFT_PAD + layout.plotW / 2;

    const topHit = canvasPointToFreqDb(midX, SPECTRUM_TOP_PAD, 960, 340, sfft);
    assert.deepEqual(topHit, { freqHz: 137_100_000, db: -20 });

    const bottomHit = canvasPointToFreqDb(midX, SPECTRUM_TOP_PAD + layout.specH, 960, 340, sfft);
    assert.deepEqual(bottomHit, { freqHz: 137_100_000, db: -100 });

    // Inside waterfall pane -> frequency returned, db is null.
    const wfHit = canvasPointToFreqDb(midX, layout.wfTop + 10, 960, 340, sfft);
    assert.deepEqual(wfHit, { freqHz: 137_100_000, db: null });

    // Outside left pad -> null.
    assert.equal(canvasPointToFreqDb(5, SPECTRUM_TOP_PAD + 5, 960, 340, sfft), null);

    // Degenerate minDb === maxDb floors span to 1 dB consistently with renderer.
    const flatHit = canvasPointToFreqDb(midX, SPECTRUM_TOP_PAD, 960, 340, {
      ...sfft,
      minDb: -50,
      maxDb: -50,
    });
    assert.deepEqual(flatHit, { freqHz: 137_100_000, db: -49 });

    assert.equal(formatAxisFreqMhz(137_100_000), "137.100 MHz");
    assert.equal(formatCursorFreqMhz(137_100_123), "137.100123 MHz");
    assert.equal(formatAxisFreqMhz(Number.NaN), "— MHz");
    assert.equal(formatCursorFreqMhz(Number.POSITIVE_INFINITY), "— MHz");

    assert.equal(formatBinWidth(2_048_000, 2048), "1000 Hz/bin");
    assert.equal(formatBinWidth(2_048_000, 1024), "2000 Hz/bin");
    assert.equal(formatBinWidth(2_400_000, 2048), "1171.9 Hz/bin");
    assert.equal(formatBinWidth(250_000, 4096), "61 Hz/bin");
    assert.equal(formatBinWidth(2_048_000, 0), null);
    assert.equal(formatBinWidth(Number.NaN, 1024), null);
  });
});

describe("SIMG progressive row/channel reassembly buffer", () => {
  it("expands 1ch, 3ch, and 4ch tiles into RGBA and validates arguments", () => {
    const g = tileToRgba(makeSimg({ width: 2, rowIndex: 0, rowCount: 1, channels: 1, pixels: new Uint8Array([10, 200]) }));
    assert.deepEqual(Array.from(g), [10, 10, 10, 255, 200, 200, 200, 255]);

    const rgb = tileToRgba(
      makeSimg({ width: 2, rowIndex: 0, rowCount: 1, channels: 3, pixels: new Uint8Array([1, 2, 3, 4, 5, 6]) }),
    );
    assert.deepEqual(Array.from(rgb), [1, 2, 3, 255, 4, 5, 6, 255]);

    const rgba = tileToRgba(
      makeSimg({ width: 1, rowIndex: 0, rowCount: 1, channels: 4, pixels: new Uint8Array([11, 22, 33, 44]) }),
    );
    assert.deepEqual(Array.from(rgba), [11, 22, 33, 44]);

    assert.throws(() => tileToRgba(makeSimg({ width: 0, rowIndex: 0, rowCount: 1, channels: 1 })), RangeError);
    assert.throws(() => tileToRgba(makeSimg({ width: 1, rowIndex: 0, rowCount: 1, channels: 2 })), RangeError);
    assert.throws(
      () => tileToRgba(makeSimg({ width: 2, rowIndex: 0, rowCount: 1, channels: 1 }), new Uint8Array(4)),
      RangeError,
    );
    assert.throws(
      () => tileToRgba(makeSimg({ width: 2, rowIndex: 0, rowCount: 1, channels: 3, pixels: new Uint8Array(5) })),
      RangeError,
    );
  });

  it("reassembles out-of-order rows without clobbering existing data or final flag", () => {
    const buf = new SimgRowBuffer();

    // Rows 2..3 arrive first (marked final).
    const r1 = buf.push(
      makeSimg({
        width: 2,
        rowIndex: 2,
        rowCount: 2,
        channels: 1,
        seq: 20,
        isFinalTile: true,
        pixels: new Uint8Array([20, 21, 30, 31]),
      }),
    );
    assert.equal(r1.accepted, true);
    assert.equal(r1.height, 4);
    assert.equal(r1.writtenRows, 2);
    assert.equal(buf.hasRow(0), false);
    assert.equal(buf.hasRow(2), true);
    assert.equal(buf.hasRow(3), true);
    assert.equal(buf.isFinal, true);

    // Rows 0..1 arrive later (not final) and fill the top without clearing bottom or isFinal.
    const r2 = buf.push(
      makeSimg({
        width: 2,
        rowIndex: 0,
        rowCount: 2,
        channels: 1,
        seq: 10,
        isFinalTile: false,
        pixels: new Uint8Array([1, 2, 10, 11]),
      }),
    );
    assert.equal(r2.accepted, true);
    assert.equal(r2.height, 4);
    assert.equal(r2.writtenRows, 2);
    assert.equal(buf.receivedRows, 4);
    assert.equal(buf.isFinal, true);

    // Verify exact pixel placement across all 4 rows.
    const rowValues = [];
    for (let r = 0; r < 4; r += 1) {
      rowValues.push([buf.rgba[r * 8], buf.rgba[r * 8 + 4]]);
    }
    assert.deepEqual(rowValues, [
      [1, 2],
      [10, 11],
      [20, 21],
      [30, 31],
    ]);
  });

  it("rejects duplicate sequence numbers, duplicate rows, and preserves rows on partial overlap", () => {
    const buf = new SimgRowBuffer();
    const first = buf.push(
      makeSimg({
        width: 2,
        rowIndex: 0,
        rowCount: 2,
        channels: 1,
        seq: 1,
        pixels: new Uint8Array([10, 11, 20, 21]),
      }),
    );
    assert.equal(first.accepted, true);

    // Same seq rejected.
    const dupSeq = buf.push(
      makeSimg({
        width: 2,
        rowIndex: 2,
        rowCount: 1,
        channels: 1,
        seq: 1,
        pixels: new Uint8Array([99, 99]),
      }),
    );
    assert.deepEqual(dupSeq, { accepted: false, reason: "duplicate_seq", duplicate: true });

    // New seq covering already-populated rows rejected in strict mode.
    const dupRows = buf.push(
      makeSimg({
        width: 2,
        rowIndex: 0,
        rowCount: 2,
        channels: 1,
        seq: 2,
        pixels: new Uint8Array([255, 255, 255, 255]),
      }),
    );
    assert.deepEqual(dupRows, { accepted: false, reason: "duplicate_rows", duplicate: true });
    assert.equal(buf.rgba[0], 10);

    // Partial overlap writes only row 2 while preserving row 1.
    const partial = buf.push(
      makeSimg({
        width: 2,
        rowIndex: 1,
        rowCount: 2,
        channels: 1,
        seq: 3,
        pixels: new Uint8Array([250, 251, 30, 31]),
      }),
    );
    assert.equal(partial.accepted, true);
    assert.equal(partial.writtenRows, 1);
    assert.equal(buf.rgba[1 * 8], 20);
    assert.equal(buf.rgba[2 * 8], 30);
    assert.equal(buf.duplicateCount, 2);
  });

  it("enforces bounds, channel, payload length, and format consistency without corrupting state", () => {
    const buf = new SimgRowBuffer({ maxWidth: 8, maxHeight: 16 });
    const seed = buf.push(
      makeSimg({
        width: 4,
        rowIndex: 0,
        rowCount: 2,
        channels: 3,
        seq: 1,
      }),
    );
    assert.equal(seed.accepted, true);

    assert.deepEqual(
      buf.push(makeSimg({ width: 0, rowIndex: 2, rowCount: 1, channels: 3, seq: 2 })),
      { accepted: false, reason: "invalid_width", duplicate: false },
    );
    assert.deepEqual(
      buf.push(makeSimg({ width: 9, rowIndex: 2, rowCount: 1, channels: 3, seq: 3 })),
      { accepted: false, reason: "invalid_width", duplicate: false },
    );
    assert.deepEqual(
      buf.push(makeSimg({ width: 4, rowIndex: 2, rowCount: 0, channels: 3, seq: 4 })),
      { accepted: false, reason: "invalid_row_count", duplicate: false },
    );
    assert.deepEqual(
      buf.push(makeSimg({ width: 4, rowIndex: -1, rowCount: 1, channels: 3, seq: 5 })),
      { accepted: false, reason: "invalid_row_index", duplicate: false },
    );
    assert.deepEqual(
      buf.push(makeSimg({ width: 4, rowIndex: 15, rowCount: 2, channels: 3, seq: 6 })),
      { accepted: false, reason: "row_out_of_bounds", duplicate: false },
    );
    assert.deepEqual(
      buf.push(makeSimg({ width: 4, rowIndex: 2, rowCount: 1, channels: 2, seq: 7 })),
      { accepted: false, reason: "invalid_channels", duplicate: false },
    );
    assert.deepEqual(
      buf.push(makeSimg({ width: 4, rowIndex: 2, rowCount: 1, channels: 3, seq: 8, pixels: new Uint8Array(5) })),
      { accepted: false, reason: "truncated_pixels", duplicate: false },
    );
    assert.deepEqual(
      buf.push(makeSimg({ width: 2, rowIndex: 2, rowCount: 1, channels: 3, seq: 9 })),
      { accepted: false, reason: "width_mismatch", duplicate: false },
    );
    assert.deepEqual(
      buf.push(makeSimg({ width: 4, rowIndex: 2, rowCount: 1, channels: 1, seq: 10 })),
      { accepted: false, reason: "channel_mismatch", duplicate: false },
    );

    const stats = buf.snapshot();
    assert.ok(stats);
    assert.equal(stats.width, 4);
    assert.equal(stats.height, 2);
    assert.equal(stats.channels, 3);
    assert.equal(stats.tiles, 1);
    assert.equal(stats.rejected, 9);
  });

  it("supports resetOnFormatChange, allowOverwrite, resetSeenSeqs, and bounded seq history", () => {
    const buf = new SimgRowBuffer({
      allowOverwrite: true,
      resetOnFormatChange: true,
      maxSeqHistory: 2,
    });

    assert.equal(
      buf.push(makeSimg({ width: 2, rowIndex: 0, rowCount: 1, channels: 1, seq: 1, pixels: new Uint8Array([10, 20]) })).accepted,
      true,
    );
    // Overwrite same row with a new seq.
    const overwrite = buf.push(
      makeSimg({ width: 2, rowIndex: 0, rowCount: 1, channels: 1, seq: 2, pixels: new Uint8Array([30, 40]) }),
    );
    assert.equal(overwrite.accepted, true);
    assert.equal(buf.rgba[0], 30);

    // Format change with valid tile resets cleanly; invalid tile must NOT reset.
    const bad = buf.push(makeSimg({ width: 4, rowIndex: 0, rowCount: 1, channels: 2, seq: 3 }));
    assert.equal(bad.accepted, false);
    assert.equal(buf.width, 2);

    // seq=1 was pushed 2 entries ago -> still evicted only after seq=3 (valid) is stored.
    const fmtChange = buf.push(
      makeSimg({ width: 1, rowIndex: 0, rowCount: 1, channels: 3, seq: 4, pixels: new Uint8Array([9, 8, 7]) }),
    );
    assert.equal(fmtChange.accepted, true);
    assert.equal(fmtChange.didReset, true);
    assert.deepEqual(Array.from(buf.rgba), [9, 8, 7, 255]);

    // Clearing seen seqs allows replay after reconnect without wiping pixels.
    assert.equal(buf.push(makeSimg({ width: 1, rowIndex: 0, rowCount: 1, channels: 3, seq: 4 })).accepted, false);
    buf.resetSeenSeqs();
    assert.equal(buf.width, 1);
    assert.equal(
      buf.push(makeSimg({ width: 1, rowIndex: 0, rowCount: 1, channels: 3, seq: 4, pixels: new Uint8Array([1, 2, 3]) })).accepted,
      true,
    );
    assert.deepEqual(Array.from(buf.rgba), [1, 2, 3, 255]);
  });
});

describe("Audio player helpers", () => {
  it("clamps volume and handles non-finite inputs", () => {
    assert.equal(clampVolume(-0.5), 0);
    assert.equal(clampVolume(0.42), 0.42);
    assert.equal(clampVolume(1.5), 1);
    assert.equal(clampVolume(Number.NaN), 0);
    assert.equal(clampVolume(Number.POSITIVE_INFINITY), 0);
  });

  it("computes safe available frames and deinterleaves PCM16 channels", () => {
    assert.equal(
      computeAvailableAudioFrames({
        channels: 2,
        frames: 4,
        sampleRateHz: 48_000,
        pcm: new Int16Array([100, -100, 200, -200, 300]),
      }),
      2,
    );
    assert.equal(
      computeAvailableAudioFrames({
        channels: 0,
        frames: 4,
        sampleRateHz: 48_000,
        pcm: new Int16Array(8),
      }),
      0,
    );
    assert.equal(
      computeAvailableAudioFrames({
        channels: 1,
        frames: 4,
        sampleRateHz: Number.NaN,
        pcm: new Int16Array(4),
      }),
      0,
    );

    const pcm = new Int16Array([16384, -16384, -32768, 0]);
    const left = new Float32Array(2);
    const right = new Float32Array(2);
    assert.equal(fillPcm16Channel(pcm, 2, 0, 2, left), 2);
    assert.equal(fillPcm16Channel(pcm, 2, 1, 2, right), 2);
    assert.equal(left[0], 0.5);
    assert.equal(left[1], -1);
    assert.equal(right[0], -0.5);
    assert.equal(right[1], 0);
    assert.equal(fillPcm16Channel(pcm, 2, 2, 2, left), 0);
  });

  it("schedules audio frames with underrun and excess-lead re-anchoring", () => {
    assert.deepEqual(computeAudioStartTime(10, 10.05, 0.02), {
      startTimeSec: 10.05,
      nextTimeSec: 10.07,
    });
    // Underrun re-anchors to now + AUDIO_MIN_BUFFER_SEC.
    assert.deepEqual(computeAudioStartTime(10, 9.9, 0.02), {
      startTimeSec: 10 + AUDIO_MIN_BUFFER_SEC,
      nextTimeSec: 10 + AUDIO_MIN_BUFFER_SEC + 0.02,
    });
    // Excess lead re-anchors.
    assert.deepEqual(computeAudioStartTime(10, 10 + AUDIO_MAX_LEAD_SEC + 0.1, 0.02), {
      startTimeSec: 10 + AUDIO_MIN_BUFFER_SEC,
      nextTimeSec: 10 + AUDIO_MIN_BUFFER_SEC + 0.02,
    });
    // Non-finite inputs return zeros.
    assert.deepEqual(computeAudioStartTime(Number.NaN, 1, 0.02), {
      startTimeSec: 0,
      nextTimeSec: 0,
    });
    // Negative / non-finite buffer and lead settings fall back to safe defaults.
    assert.deepEqual(computeAudioStartTime(10, 9.9, 0.02, -1, Number.NaN), {
      startTimeSec: 10 + AUDIO_MIN_BUFFER_SEC,
      nextTimeSec: 10 + AUDIO_MIN_BUFFER_SEC + 0.02,
    });
  });
});
