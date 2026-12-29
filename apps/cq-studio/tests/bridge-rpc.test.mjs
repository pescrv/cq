import assert from "node:assert/strict";
import { after, describe, it, mock } from "node:test";
import { CqBridgeClient } from "../src/bridge/client.ts";

class MockWebSocket {
  static OPEN = 1;
  static instances = [];
  constructor() {
    this.readyState = 0;
    this.sent = [];
    MockWebSocket.instances.push(this);
  }
  send(data) {
    this.sent.push(JSON.parse(data));
  }
  close() {}
  open() {
    this.readyState = 1;
    this.onopen?.({});
  }
  reply(message) {
    this.onmessage?.({ data: JSON.stringify(message) });
  }
}

const originalWebSocket = globalThis.WebSocket;
globalThis.WebSocket = MockWebSocket;
after(() => {
  globalThis.WebSocket = originalWebSocket;
});

function connected(callbacks = {}, options = {}) {
  MockWebSocket.instances = [];
  const client = new CqBridgeClient(callbacks, { url: "ws://127.0.0.1:5259", reconnect: false, ...options });
  client.connect();
  const ws = MockWebSocket.instances[0];
  ws.open();
  return { client, ws };
}

// Results are shaped as `cq-sentinel serve --device sim` answered (scripts/rpc-integration.mjs).
const META = "/data/cq-iq-1.sigmf-meta";
const DATA = "/data/cq-iq-1.sigmf-data";
const RECORDING = {
  active: false,
  dataPath: "/data/cq-audio-1.wav",
  metaPath: null,
  samples: 25920,
  sampleRate: 48000,
  durationSec: 0.54,
  droppedBlocks: 0,
  endReason: null,
};
const SWEEPING = { active: true, startHz: 144000000, endHz: 148000000, dwellMs: 500, windows: 5, hops: 2 };
const IDLE = { active: false, ended: "stopped", restorePending: null };
const WINDOW = {
  centerHz: 145000000,
  sampleRateHz: 2400000,
  loHz: 143992000,
  hiHz: 146008000,
  blindLoHz: 144994000,
  blindHiHz: 145006000,
  previous: { centerHz: 145775000, sampleRateHz: 2048000 },
};
const HISTORY = {
  nowMs: 2,
  sinceMs: 0,
  untilMs: 2,
  monitoredSeconds: 0.5,
  monitored: [],
  monitoredDecoders: [],
  detector: { thresholdDb: 10, blindAroundCenterHz: 6000, lostBlocks: 0 },
  forgottenBeforeMs: { messages: 0, signals: 0, coverage: 0 },
  messageCount: 0,
  messages: [],
  signalCount: 0,
  steadySignalCount: 0,
  signals: [],
  coverage: [],
  lastPicture: null,
};
const SCHEMA = {
  source: "sim:0",
  running: true,
  devices: ["sim:0"],
  selectedDevice: "sim:0",
  sampleRates: [2048000],
  sampleRate: 2048000,
  controls: [],
};

/** name, call, wire method, wire params (undefined: none), result */
const CASES = [
  ["selectSource", (c) => c.selectSource("sim:0"), "source.select", { name: "sim:0" }, { selected: "sim:0" }],
  ["refreshDevices", (c) => c.refreshDevices(), "source.refreshDevices", {}, SCHEMA],
  ["refreshDevices(source)", (c) => c.refreshDevices("sim:0"), "source.refreshDevices", { source: "sim:0" }, SCHEMA],
  [
    "vfoCreate",
    (c) => c.vfoCreate("B", { offset: 50000, mode: "NFM", bandwidth: 10000 }),
    "vfo.create",
    { name: "B", offset: 50000, mode: "NFM", bandwidth: 10000 },
    { name: "B" },
  ],
  ["vfoRemove", (c) => c.vfoRemove("B"), "vfo.remove", { name: "B" }, { removed: "B", selected: "Radio" }],
  ["vfoSelect", (c) => c.vfoSelect("B"), "vfo.select", { name: "B" }, { selected: "B" }],
  [
    "vfoSetBandwidth",
    (c) => c.vfoSetBandwidth(10000, "B"),
    "vfo.setBandwidth",
    { bandwidth: 10000, vfo: "B" },
    { name: "B", offset: 50000, bandwidth: 10000, reference: 0 },
  ],
  ["setDeemphasis", (c) => c.setDeemphasis(50), "radio.setDeemphasis", { us: 50 }, { available: true, deemphasisUs: 50 }],
  ["recorderStart", (c) => c.recorderStart(), "recorder.start", undefined, { ...RECORDING, active: true, samples: 0 }],
  ["recorderStop", (c) => c.recorderStop(), "recorder.stop", undefined, RECORDING],
  ["sigmfStart", (c) => c.sigmfStart(), "sigmf.start", undefined, { active: true, metaPath: META, dataPath: DATA, samples: 0 }],
  ["sigmfStop", (c) => c.sigmfStop(), "sigmf.stop", undefined, { ...RECORDING, metaPath: META, dataPath: DATA }],
  [
    "sigmfLoad",
    (c) => c.sigmfLoad(META, true),
    "sigmf.load",
    { path: META, autoStart: true },
    {
      active: false,
      running: true,
      source: `sigmf:${DATA}`,
      metaPath: META,
      dataPath: DATA,
      samples: 1024000,
      centerFreq: 145775000,
      sampleRate: 2048000,
    },
  ],
  [
    "recordingsList",
    (c) => c.recordingsList(),
    "recordings.list",
    undefined,
    { directory: "/data", total: 1, files: [{ name: "cq-iq-1.sigmf-meta", bytes: 360, modifiedMs: 1 }] },
  ],
  [
    "replayConfigure",
    (c) => c.replayConfigure({ enabled: true, seconds: 15 }),
    "replay.configure",
    { enabled: true, seconds: 15 },
    { enabled: true, seconds: 15, bufferBytes: 122880000 },
  ],
  [
    "replayDumpLast",
    (c) => c.replayDumpLast(1),
    "replay.dumpLast",
    { seconds: 1 },
    { metaPath: META, dataPath: DATA, samples: 2048000, durationSec: 1 },
  ],
  [
    "sweepStart",
    (c) => c.sweepStart({ startHz: 144000000.4, endHz: 148000000, dwellMs: 500, sampleRateHz: 2400000 }),
    "sweep.start",
    { startHz: 144000000, endHz: 148000000, dwellMs: 500, sampleRateHz: 2400000 },
    SWEEPING,
  ],
  ["sweepStatus", (c) => c.sweepStatus(), "sweep.status", undefined, IDLE],
  ["stopSweep", (c) => c.stopSweep(), "sweep.stop", undefined, IDLE],
  ["windowWatch", (c) => c.windowWatch({ centerHz: 144999999.6 }), "window.watch", { centerHz: 145000000 }, WINDOW],
  ["historyQuery", (c) => c.historyQuery(), "history.query", {}, HISTORY],
  [
    "historyQuery(filters)",
    (c) => c.historyQuery({ kind: "coverage", limit: 2, sinceMs: 1.2, untilMs: 5, startHz: 144e6, endHz: 148e6 }),
    "history.query",
    { kind: "coverage", limit: 2, sinceMs: 1, untilMs: 5, startHz: 144000000, endHz: 148000000 },
    { ...HISTORY, range: { startHz: 144000000, endHz: 148000000, looked: [], notLooked: [] }, simulated: true },
  ],
];

describe("bridge RPC methods", () => {
  for (const [name, call, method, params, result] of CASES) {
    describe(name, () => {
      it("sends the method and parameters serve expects, and returns its result", async () => {
        const { client, ws } = connected();
        const pending = call(client);
        assert.deepEqual(ws.sent[0], params === undefined ? { id: 1, method } : { id: 1, method, params });
        ws.reply({ id: 1, ok: true, result });
        assert.deepEqual(await pending, result);
        client.disconnect();
      });

      it("rejects with the server's error", async () => {
        const { client, ws } = connected();
        const pending = call(client);
        ws.reply({ id: 1, ok: false, error: "the receiver is in use" });
        await assert.rejects(pending, { message: "the receiver is in use" });
        client.disconnect();
      });

      it("rejects a result of the wrong shape", async () => {
        const { client, ws } = connected();
        for (const [index, wrong] of [null, [], {}].entries()) {
          const pending = call(client);
          ws.reply({ id: index + 1, ok: true, result: wrong });
          await assert.rejects(pending, new RegExp(`Unexpected ${method.replace(".", "\\.")} result`));
        }
        client.disconnect();
      });

      it("rejects when not connected", async () => {
        const client = new CqBridgeClient();
        await assert.rejects(call(client), new RegExp(`Cannot send ${method.replace(".", "\\.")}`));
      });
    });
  }

  it("names the field that has the wrong type", async () => {
    const { client, ws } = connected();
    const pending = client.vfoSelect("B");
    ws.reply({ id: 1, ok: true, result: { selected: 3 } });
    await assert.rejects(pending, { message: "Unexpected vfo.select result: selected is number, not string" });
    client.disconnect();
  });

  it("gives opening a source and writing files longer than other calls", async () => {
    mock.timers.enable({ apis: ["setTimeout"] });
    try {
      const { client } = connected({}, { rpcTimeoutMs: 100 });
      const quick = assert.rejects(client.sweepStatus(), /timeout after 100ms: sweep\.status/);
      const slow = [
        assert.rejects(client.selectSource("sim:0"), /timeout after 20000ms: source\.select/),
        assert.rejects(client.sigmfLoad(META), /timeout after 20000ms: sigmf\.load/),
        assert.rejects(client.replayDumpLast(), /timeout after 20000ms: replay\.dumpLast/),
      ];
      mock.timers.tick(100);
      await quick;
      mock.timers.tick(19_900);
      await Promise.all(slow);
      client.disconnect();
    } finally {
      mock.timers.reset();
    }
  });
});

describe("LoRa sync word", () => {
  it("goes with decoders.setEnabled, alone or with the modulation", () => {
    const { client, ws } = connected();
    void client.setDecoderEnabled("lora", true, 868100000, { syncWord: "0x34" }).catch(() => {});
    void client
      .setDecoderEnabled("lora", true, undefined, { syncWord: "any", spreadingFactor: 9, bandwidthHz: 125000 })
      .catch(() => {});
    assert.deepEqual(
      ws.sent.map((request) => request.params),
      [
        { instance: "lora", enabled: true, freqHz: 868100000, syncWord: "0x34" },
        { instance: "lora", enabled: true, syncWord: "any", spreadingFactor: 9, bandwidthHz: 125000 },
      ],
    );
    client.disconnect();
  });

  it("rejects with the server's error", async () => {
    const { client, ws } = connected();
    const pending = client.setDecoderEnabled("lora", true, undefined, { syncWord: "zz" });
    ws.reply({ id: 1, ok: false, error: "cannot enable lora: invalid sync word 'zz'" });
    await assert.rejects(pending, /invalid sync word/);
    client.disconnect();
  });
});

describe("onConstellation", () => {
  const scon = () => {
    const bytes = new Uint8Array(24);
    bytes.set([0x53, 0x43, 0x4f, 0x4e]); // "SCON"
    const view = new DataView(bytes.buffer);
    view.setUint32(4, 1, true);
    view.setFloat32(8, 21.5, true);
    view.setFloat32(16, 0.5, true);
    view.setFloat32(20, -0.25, true);
    return bytes;
  };

  it("receives decoded SCON frames, which onFrame still gets", () => {
    const constellations = [];
    const frames = [];
    const { client, ws } = connected({
      onConstellation: (frame) => constellations.push(frame),
      onFrame: (frame) => frames.push(frame),
    });
    ws.onmessage({ data: scon().buffer });
    assert.equal(constellations.length, 1);
    assert.deepEqual(constellations[0].points, [{ i: 0.5, q: -0.25 }]);
    assert.equal(constellations[0].snrDb, 21.5);
    assert.deepEqual(frames, constellations);
    client.disconnect();
  });

  it("is not called for a truncated frame, which reaches onError", () => {
    const constellations = [];
    const errors = [];
    const { client, ws } = connected({
      onConstellation: (frame) => constellations.push(frame),
      onError: (error) => errors.push(error.message),
    });
    ws.onmessage({ data: scon().slice(0, 20).buffer });
    assert.equal(constellations.length, 0);
    assert.match(errors[0], /SCON payload truncated/);
    client.disconnect();
  });
});
