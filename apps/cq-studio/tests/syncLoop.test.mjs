import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { CqBridgeClient } from "../src/bridge/client.ts";
import {
  DEFAULT_MAX_SYNC_BUFFERED_BYTES,
  DEFAULT_SYNC_RATE_HZ,
  MAX_SYNC_RATE_HZ,
  MIN_SYNC_RATE_HZ,
  SYNC_FRAME_BYTES,
  SYNC_RATE_PRESETS,
  clampSyncRateHz,
  computeSyncIntervalMs,
  isSyncRatePreset,
  shouldSendSync,
} from "../src/lib/syncLoop.ts";

describe("SYNC_FRAME_BYTES", () => {
  it("encodes exact ASCII 'SYNC' magic bytes", () => {
    assert.ok(SYNC_FRAME_BYTES instanceof Uint8Array);
    assert.equal(SYNC_FRAME_BYTES.byteLength, 4);
    assert.deepEqual(Array.from(SYNC_FRAME_BYTES), [0x53, 0x59, 0x4e, 0x43]);
    assert.equal(Buffer.from(SYNC_FRAME_BYTES).toString("ascii"), "SYNC");
  });
});

describe("SYNC_RATE_PRESETS and isSyncRatePreset", () => {
  it("exposes Off, 5 Hz, 10 Hz, and 20 Hz presets with default 10 Hz", () => {
    assert.deepEqual(
      SYNC_RATE_PRESETS.map((p) => p.rateHz),
      [0, 5, 10, 20],
    );
    assert.equal(DEFAULT_SYNC_RATE_HZ, 10);
    assert.equal(isSyncRatePreset(0), true);
    assert.equal(isSyncRatePreset(5), true);
    assert.equal(isSyncRatePreset(10), true);
    assert.equal(isSyncRatePreset(20), true);
    assert.equal(isSyncRatePreset(15), false);
    assert.equal(isSyncRatePreset(-5), false);
    assert.equal(isSyncRatePreset("10"), false);
    assert.equal(isSyncRatePreset(NaN), false);
  });
});

describe("clampSyncRateHz and computeSyncIntervalMs", () => {
  it("returns 0 / null when disabled or non-finite", () => {
    for (const rate of [0, -1, -100, NaN, Infinity, -Infinity]) {
      assert.equal(clampSyncRateHz(rate), 0);
      assert.equal(computeSyncIntervalMs(rate), null);
    }
  });

  it("computes exact intervals for curated live presets", () => {
    assert.equal(computeSyncIntervalMs(5), 200);
    assert.equal(computeSyncIntervalMs(10), 100);
    assert.equal(computeSyncIntervalMs(20), 50);
  });

  it("clamps extremely low and high positive rates safely", () => {
    assert.equal(clampSyncRateHz(0.1), MIN_SYNC_RATE_HZ);
    assert.equal(computeSyncIntervalMs(0.1), 1000);
    assert.equal(clampSyncRateHz(500), MAX_SYNC_RATE_HZ);
    assert.equal(computeSyncIntervalMs(500), Math.max(16, Math.round(1000 / MAX_SYNC_RATE_HZ)));
  });
});

describe("shouldSendSync", () => {
  it("allows sending only when connected, running, not frozen, and below backpressure limit", () => {
    assert.equal(
      shouldSendSync({ connected: true, running: true, frozen: false, bufferedAmount: 0 }),
      true,
    );
    assert.equal(
      shouldSendSync({
        connected: true,
        running: true,
        frozen: false,
        bufferedAmount: DEFAULT_MAX_SYNC_BUFFERED_BYTES - 1,
      }),
      true,
    );
  });

  it("blocks sending when disconnected, stopped, or frozen", () => {
    assert.equal(shouldSendSync({ connected: false, running: true, frozen: false }), false);
    assert.equal(shouldSendSync({ connected: true, running: false, frozen: false }), false);
    assert.equal(shouldSendSync({ connected: true, running: true, frozen: true }), false);
  });

  it("blocks sending when bufferedAmount reaches or exceeds maxBufferedBytes", () => {
    assert.equal(
      shouldSendSync({
        connected: true,
        running: true,
        frozen: false,
        bufferedAmount: 1024,
        maxBufferedBytes: 1024,
      }),
      false,
    );
    assert.equal(
      shouldSendSync({
        connected: true,
        running: true,
        frozen: false,
        bufferedAmount: 2048,
        maxBufferedBytes: 1024,
      }),
      false,
    );
  });

  it("fails closed on invalid bufferedAmount or maxBufferedBytes values", () => {
    assert.equal(
      shouldSendSync({
        connected: true,
        running: true,
        frozen: false,
        bufferedAmount: -1,
        maxBufferedBytes: 1024,
      }),
      false,
    );
    assert.equal(
      shouldSendSync({
        connected: true,
        running: true,
        frozen: false,
        bufferedAmount: NaN,
        maxBufferedBytes: 1024,
      }),
      false,
    );
    assert.equal(
      shouldSendSync({
        connected: true,
        running: true,
        frozen: false,
        bufferedAmount: 0,
        maxBufferedBytes: 0,
      }),
      false,
    );
    assert.equal(
      shouldSendSync({
        connected: true,
        running: true,
        frozen: false,
        bufferedAmount: 0,
        maxBufferedBytes: Infinity,
      }),
      false,
    );
  });
});

describe("CqBridgeClient.sendSync", () => {
  it("returns false when disconnected", () => {
    const client = new CqBridgeClient({}, { reconnect: false });
    assert.equal(client.sendSync(), false);
  });

  it("sends SYNC_FRAME_BYTES when open and respects bufferedAmount backpressure", () => {
    const originalWs = globalThis.WebSocket;
    const sent = [];
    const errors = [];
    let activeSocket = null;

    class MockWebSocket {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;

      constructor(url) {
        this.url = url;
        this.readyState = MockWebSocket.CONNECTING;
        this.binaryType = "arraybuffer";
        this.bufferedAmount = 0;
        this.onopen = null;
        this.onmessage = null;
        this.onerror = null;
        this.onclose = null;
        activeSocket = this;
      }

      send(data) {
        sent.push(data);
      }

      close() {
        this.readyState = MockWebSocket.CLOSED;
      }
    }

    globalThis.WebSocket = MockWebSocket;
    try {
      const client = new CqBridgeClient(
        { onError: (err) => errors.push(err) },
        { url: "ws://127.0.0.1:5259", reconnect: false },
      );
      client.connect();
      assert.ok(activeSocket);

      // Still CONNECTING -> no-op returning false
      assert.equal(client.sendSync(), false);
      assert.equal(sent.length, 0);

      // OPEN with zero backlog -> sends exact SYNC bytes
      activeSocket.readyState = MockWebSocket.OPEN;
      activeSocket.onopen?.();
      assert.equal(client.sendSync(1024), true);
      assert.equal(sent.length, 1);
      assert.deepEqual(Array.from(sent[0]), Array.from(SYNC_FRAME_BYTES));

      // Backpressured -> no-op returning false
      activeSocket.bufferedAmount = 1024;
      assert.equal(client.sendSync(1024), false);
      assert.equal(sent.length, 1);

      // Backlog drained -> resumes sending
      activeSocket.bufferedAmount = 100;
      assert.equal(client.sendSync(1024), true);
      assert.equal(sent.length, 2);

      // Socket send throws -> reports error and returns false
      activeSocket.send = () => {
        throw new Error("boom");
      };
      assert.equal(client.sendSync(1024), false);
      assert.equal(errors.length, 1);
      assert.equal(errors[0].message, "boom");

      client.disconnect();
    } finally {
      globalThis.WebSocket = originalWs;
    }
  });
});
