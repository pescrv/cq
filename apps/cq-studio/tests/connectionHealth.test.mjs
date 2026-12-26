import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  classifyLatencyHealth,
  formatAudioStatus,
  formatConnectionBadgeLabel,
  formatReconnectCountdown,
  formatUptime,
  parseRetryDelayMs,
} from "../src/lib/connectionHealth.ts";

describe("classifyLatencyHealth", () => {
  it("classifies good, warn, and poor RTT boundaries", () => {
    assert.equal(classifyLatencyHealth(0), "good");
    assert.equal(classifyLatencyHealth(42), "good");
    assert.equal(classifyLatencyHealth(80), "good");
    assert.equal(classifyLatencyHealth(81), "warn");
    assert.equal(classifyLatencyHealth(250), "warn");
    assert.equal(classifyLatencyHealth(251), "poor");
    assert.equal(classifyLatencyHealth(1500), "poor");
  });

  it("supports custom thresholds", () => {
    const custom = { goodMaxMs: 30, warnMaxMs: 100 };
    assert.equal(classifyLatencyHealth(30, custom), "good");
    assert.equal(classifyLatencyHealth(31, custom), "warn");
    assert.equal(classifyLatencyHealth(101, custom), "poor");
  });

  it("returns unknown for missing or invalid RTT values", () => {
    assert.equal(classifyLatencyHealth(null), "unknown");
    assert.equal(classifyLatencyHealth(undefined), "unknown");
    assert.equal(classifyLatencyHealth(-1), "unknown");
    assert.equal(classifyLatencyHealth(Number.NaN), "unknown");
    assert.equal(classifyLatencyHealth(Number.POSITIVE_INFINITY), "unknown");
  });
});

describe("formatUptime", () => {
  it("formats seconds, minutes, and hours compactly", () => {
    assert.equal(formatUptime(0), "0s");
    assert.equal(formatUptime(999), "0s");
    assert.equal(formatUptime(42_300), "42s");
    assert.equal(formatUptime(65_000), "1m 05s");
    assert.equal(formatUptime(3_599_000), "59m 59s");
    assert.equal(formatUptime(3_600_000), "1h 00m");
    assert.equal(formatUptime(7_445_000), "2h 04m");
  });

  it("returns em dash for invalid values", () => {
    assert.equal(formatUptime(null), "—");
    assert.equal(formatUptime(undefined), "—");
    assert.equal(formatUptime(-500), "—");
    assert.equal(formatUptime(Number.NaN), "—");
  });
});

describe("parseRetryDelayMs", () => {
  it("parses reconnect backoff strings from CqBridgeClient", () => {
    assert.equal(parseRetryDelayMs("retry in 250 ms"), 250);
    assert.equal(parseRetryDelayMs("retry in 8000 ms"), 8000);
    assert.equal(parseRetryDelayMs("RETRY IN 1250ms"), 1250);
  });

  it("returns null for non-matching or empty details", () => {
    assert.equal(parseRetryDelayMs(""), null);
    assert.equal(parseRetryDelayMs(null), null);
    assert.equal(parseRetryDelayMs("ws://127.0.0.1:5259"), null);
    assert.equal(parseRetryDelayMs("closed (1006)"), null);
  });
});

describe("formatReconnectCountdown", () => {
  it("formats milliseconds under 1s and seconds >= 1s", () => {
    assert.equal(formatReconnectCountdown(450.4), "450 ms");
    assert.equal(formatReconnectCountdown(999), "999 ms");
    assert.equal(formatReconnectCountdown(1000), "1.0s");
    assert.equal(formatReconnectCountdown(2450), "2.5s");
  });

  it("handles zero, negative, and non-finite countdowns", () => {
    assert.equal(formatReconnectCountdown(0), "retrying now");
    assert.equal(formatReconnectCountdown(-100), "retrying now");
    assert.equal(formatReconnectCountdown(null), "retrying now");
    assert.equal(formatReconnectCountdown(Number.NaN), "retrying now");
  });
});

describe("formatConnectionBadgeLabel", () => {
  it("uses live countdown when reconnecting with retryRemainingMs", () => {
    assert.equal(
      formatConnectionBadgeLabel("reconnecting", "retry in 2000 ms", 1400),
      "RECONNECTING · 1.4s",
    );
    assert.equal(
      formatConnectionBadgeLabel("reconnecting", "retry in 2000 ms", 0),
      "RECONNECTING · retrying now",
    );
  });

  it("falls back to uppercase state and optional detail", () => {
    assert.equal(formatConnectionBadgeLabel("connected", "ws://127.0.0.1:5259"), "CONNECTED · ws://127.0.0.1:5259");
    assert.equal(formatConnectionBadgeLabel("disconnected", ""), "DISCONNECTED");
    assert.equal(formatConnectionBadgeLabel("reconnecting", "retry in 500 ms"), "RECONNECTING · retry in 500 ms");
  });
});

describe("formatAudioStatus", () => {
  it("handles disabled, muted, and awaiting states", () => {
    assert.deepEqual(
      formatAudioStatus({ enabled: false, muted: false, sampleRateHz: null }),
      { label: "AUDIO OFF", tier: "idle", detail: "Audio output disabled" },
    );
    assert.deepEqual(
      formatAudioStatus({ enabled: false, muted: false, sampleRateHz: 48_000 }),
      { label: "AUDIO OFF", tier: "idle", detail: "Audio disabled (48 kHz available)" },
    );
    assert.deepEqual(
      formatAudioStatus({ enabled: true, muted: true, sampleRateHz: 48_000 }),
      { label: "MUTED · 48 kHz", tier: "muted", detail: "Audio muted (48 kHz)" },
    );
    assert.deepEqual(
      formatAudioStatus({ enabled: true, muted: false, sampleRateHz: null }),
      { label: "AUDIO WAIT", tier: "idle", detail: "Audio enabled — awaiting SAUD frames" },
    );
  });

  it("formats live healthy audio status with queued ms", () => {
    const res = formatAudioStatus({
      enabled: true,
      muted: false,
      sampleRateHz: 48_000,
      queuedMs: 65.4,
      underruns: 0,
    });
    assert.equal(res.label, "AUDIO 48 kHz · 65 ms");
    assert.equal(res.tier, "good");
    assert.equal(res.detail, "Sample rate 48000 Hz, queued 65 ms");
  });

  it("warns on low/high queue depth or occasional underruns", () => {
    assert.equal(
      formatAudioStatus({
        enabled: true,
        muted: false,
        sampleRateHz: 24_000,
        queuedMs: 10,
      }).tier,
      "warn",
    );
    assert.equal(
      formatAudioStatus({
        enabled: true,
        muted: false,
        sampleRateHz: 24_000,
        queuedMs: 200,
      }).tier,
      "warn",
    );
    const underrun = formatAudioStatus({
      enabled: true,
      muted: false,
      sampleRateHz: 44_100,
      queuedMs: 60,
      underruns: 2,
    });
    assert.equal(underrun.tier, "warn");
    assert.equal(underrun.label, "AUDIO 44100 Hz · 60 ms · 2x underrun");
  });

  it("marks poor health on repeated underruns or excessive queue lag", () => {
    assert.equal(
      formatAudioStatus({
        enabled: true,
        muted: false,
        sampleRateHz: 48_000,
        queuedMs: 80,
        underruns: 3,
      }).tier,
      "poor",
    );
    assert.equal(
      formatAudioStatus({
        enabled: true,
        muted: false,
        sampleRateHz: 48_000,
        queuedMs: 300,
        underruns: 0,
      }).tier,
      "poor",
    );
  });
});
