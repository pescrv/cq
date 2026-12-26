import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  buildDiagnosticsSnapshot,
  formatDiagnosticsText,
  sanitizeEndpointUrl,
} from "../src/lib/sessionDiagnostics.ts";

describe("sanitizeEndpointUrl", () => {
  it("strips query strings, fragments, and user:pass credentials from ws/wss URLs", () => {
    assert.equal(
      sanitizeEndpointUrl("wss://operator:supersecret@sdr.example.com:8443/cq/ws?token=abc123&role=admin#debug"),
      "wss://sdr.example.com:8443/cq/ws",
    );
    assert.equal(
      sanitizeEndpointUrl("ws://alice@127.0.0.1:5259/ws?key=xyz"),
      "ws://127.0.0.1:5259/ws",
    );
    assert.equal(
      sanitizeEndpointUrl("ws://127.0.0.1:5259"),
      "ws://127.0.0.1:5259/",
    );
  });

  it("handles malformed URLs conservatively without leaking secrets", () => {
    assert.equal(
      sanitizeEndpointUrl("wss://user:pw@bad host/ws?token=leak#frag"),
      "wss://bad host/ws",
    );
    assert.equal(
      sanitizeEndpointUrl("   "),
      "",
    );
    assert.equal(
      sanitizeEndpointUrl("not-a-url?secret=123#hash"),
      "not-a-url",
    );
  });

  it("strips credentials and query parameters from http/https URLs too", () => {
    assert.equal(
      sanitizeEndpointUrl("https://admin:pass@hub.example.com/cq-studio/?ws=wss://x?t=1#top"),
      "https://hub.example.com/cq-studio/",
    );
  });
});

describe("buildDiagnosticsSnapshot", () => {
  it("builds a complete, secret-free JSON-serializable snapshot", () => {
    const snap = buildDiagnosticsSnapshot({
      capturedAtMs: Date.UTC(2026, 11, 26, 8, 30, 0),
      endpointUrl: "wss://op:pw@sdr.example.com/ws?token=topsecret#frag",
      connectionState: "connected",
      connectionDetail: "connected to wss://op:pw@sdr.example.com/ws?token=topsecret",
      pingRttMs: 24.7,
      bytesPerSec: 43_520.4,
      uptimeMs: 83_200,
      thinStream: true,
      frameCount: 128.9,
      audio: {
        enabled: true,
        muted: false,
        sampleRateHz: 48_000,
        queuedMs: 62.2,
        underruns: 0,
      },
      centerFreqHz: 145_500_000,
      mode: "nfm",
      selectedSource: "rtlsdr",
      running: true,
      simulated: false,
      activeDecoderCount: 2,
      totalDecoderCount: 5,
      decoderEventCount: 14,
      simgHistory: { count: 3, bytes: 126_976 },
      userAgent: "TestBrowser/1.0",
      viewport: { width: 1440.4, height: 900.1 },
    });

    const serialized = JSON.stringify(snap);
    assert.equal(serialized.includes("topsecret"), false);
    assert.equal(serialized.includes("pw@"), false);
    assert.equal(serialized.includes("#frag"), false);

    assert.equal(snap.capturedAt, "2026-12-26T08:30:00.000Z");
    assert.equal(snap.endpointUrl, "wss://sdr.example.com/ws");
    assert.equal(snap.connection.state, "connected");
    assert.equal(snap.connection.detail, "connected to wss://sdr.example.com/ws");
    assert.equal(snap.connection.rttMs, 25);
    assert.equal(snap.connection.latencyTier, "good");
    assert.equal(snap.connection.uptimeMs, 83_200);
    assert.equal(snap.connection.bytesPerSec, 43_520);
    assert.equal(snap.connection.thinStream, true);
    assert.equal(snap.connection.frameCount, 128);
    assert.deepEqual(snap.radio, {
      centerFreqHz: 145_500_000,
      mode: "NFM",
      source: "rtlsdr",
      running: true,
      simulated: false,
    });
    assert.equal(snap.audio.statusLabel, "AUDIO 48 kHz · 62 ms");
    assert.equal(snap.audio.tier, "good");
    assert.deepEqual(snap.decoders, {
      activeCount: 2,
      totalCount: 5,
      eventCount: 14,
    });
    assert.deepEqual(snap.simgHistory, { count: 3, bytes: 126_976 });
    assert.deepEqual(snap.client, {
      userAgent: "TestBrowser/1.0",
      viewport: { width: 1440, height: 900 },
    });
  });

  it("normalizes missing, negative, and non-finite inputs cleanly", () => {
    const snap = buildDiagnosticsSnapshot({
      capturedAtMs: Date.UTC(2026, 0, 1, 0, 0, 0),
      endpointUrl: "ws://127.0.0.1:5259",
      connectionState: "disconnected",
      connectionDetail: "   ",
      pingRttMs: -10,
      bytesPerSec: Number.NaN,
      uptimeMs: Number.POSITIVE_INFINITY,
      frameCount: -5,
      audio: {
        enabled: false,
        muted: false,
        sampleRateHz: null,
        queuedMs: Number.NaN,
        underruns: -2,
      },
      centerFreqHz: null,
      activeDecoderCount: -1,
      totalDecoderCount: undefined,
      decoderEventCount: Number.NaN,
      simgHistory: { count: -3, bytes: Number.NaN },
      userAgent: "  ",
      viewport: { width: 0, height: 800 },
    });

    assert.equal(snap.connection.detail, null);
    assert.equal(snap.connection.rttMs, null);
    assert.equal(snap.connection.latencyTier, "unknown");
    assert.equal(snap.connection.uptimeMs, null);
    assert.equal(snap.connection.bytesPerSec, 0);
    assert.equal(snap.connection.frameCount, 0);
    assert.equal(snap.audio.statusLabel, "AUDIO OFF");
    assert.equal(snap.audio.tier, "idle");
    assert.equal(snap.audio.queuedMs, null);
    assert.equal(snap.audio.underruns, 0);
    assert.deepEqual(snap.decoders, { activeCount: 0, totalCount: 0, eventCount: 0 });
    assert.deepEqual(snap.simgHistory, { count: 0, bytes: 0 });
    assert.deepEqual(snap.client, { userAgent: null, viewport: null });
  });
});

describe("formatDiagnosticsText", () => {
  it("formats a compact bug-report summary with client metadata when present", () => {
    const snap = buildDiagnosticsSnapshot({
      capturedAtMs: Date.UTC(2026, 11, 26, 8, 30, 0),
      endpointUrl: "wss://user:secret@sdr.example.com/ws?token=abc",
      connectionState: "connected",
      pingRttMs: 42,
      bytesPerSec: 20_480,
      uptimeMs: 65_000,
      thinStream: false,
      frameCount: 512,
      audio: {
        enabled: true,
        muted: false,
        sampleRateHz: 48_000,
        queuedMs: 55,
        underruns: 0,
      },
      centerFreqHz: 137_100_000,
      mode: "apt",
      selectedSource: "rtlsdr",
      running: true,
      activeDecoderCount: 1,
      totalDecoderCount: 4,
      decoderEventCount: 7,
      simgHistory: { count: 1, bytes: 1024 },
      userAgent: "Mozilla/5.0",
      viewport: { width: 1280, height: 720 },
    });

    const text = formatDiagnosticsText(snap);
    assert.equal(text.includes("secret"), false);
    assert.equal(text.includes("token=abc"), false);
    assert.match(text, /CQ Studio Diagnostics \(2026-12-26T08:30:00\.000Z\)/);
    assert.match(text, /Endpoint:\s+wss:\/\/sdr\.example\.com\/ws/);
    assert.match(text, /RTT 42 ms \[good\]/);
    assert.match(text, /up 1m 05s/);
    assert.match(text, /Stream:\s+full, 512 frames/);
    assert.match(text, /Radio:\s+137\.100000 MHz APT \(source: rtlsdr, running\)/);
    assert.match(text, /Audio:\s+AUDIO 48 kHz · 55 ms \(good\)/);
    assert.match(text, /Decoders:\s+1\/4 active, 7 events/);
    assert.match(text, /SIMG Hist:\s+1 item \(1\.0 KB\)/);
    assert.match(text, /Client:\s+1280×720 · Mozilla\/5\.0/);
  });

  it("labels simulated radio state explicitly in diagnostics output", () => {
    const snap = buildDiagnosticsSnapshot({
      capturedAtMs: Date.UTC(2026, 11, 26, 8, 30, 0),
      endpointUrl: "ws://127.0.0.1:5259",
      connectionState: "connected",
      audio: { enabled: false, muted: false, sampleRateHz: null },
      centerFreqHz: 145_775_000,
      selectedSource: "sim:0",
      running: true,
      simulated: true,
    });
    assert.equal(snap.radio.simulated, true);
    assert.match(formatDiagnosticsText(snap), /SIMULATED/);
  });

  it("omits the client line when viewport and userAgent are absent and formats kHz/Hz frequencies", () => {
    const khzSnap = buildDiagnosticsSnapshot({
      capturedAtMs: Date.UTC(2026, 11, 26, 9, 0, 0),
      endpointUrl: "ws://127.0.0.1:5259",
      connectionState: "disconnected",
      audio: { enabled: false, muted: false, sampleRateHz: null },
      centerFreqHz: 7074_000,
    });
    assert.match(formatDiagnosticsText(khzSnap), /7\.074000 MHz/);
    assert.equal(formatDiagnosticsText(khzSnap).includes("Client:"), false);

    const lowSnap = buildDiagnosticsSnapshot({
      capturedAtMs: Date.UTC(2026, 11, 26, 9, 0, 0),
      endpointUrl: "ws://127.0.0.1:5259",
      connectionState: "disconnected",
      audio: { enabled: false, muted: false, sampleRateHz: null },
      centerFreqHz: 472_500,
    });
    assert.match(formatDiagnosticsText(lowSnap), /472\.500 kHz/);
  });
});
