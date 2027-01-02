/**
 * CqBridgeClient — WebSocket client for `cq-sentinel serve` (`ws://127.0.0.1:5259`).
 *
 * Implements exact little-endian binary frame decoders matching
 * `docs/studio/BRIDGE_PROTOCOL_VECTORS.md`, typed JSON-RPC calls,
 * unsolicited event dispatch, and exponential reconnect backoff.
 * Zero fake/simulated RF data is ever generated client-side.
 */

import type { SatelliteReport } from "../lib/satellite";
import {
  DEFAULT_MAX_SYNC_BUFFERED_BYTES,
  SYNC_FRAME_BYTES,
  shouldSendSync,
} from "../lib/syncLoop";
import { isValidToken, tokenProtocols } from "../lib/token";
import { LOCAL_DEFAULT_WS_URL, validateWsUrl } from "../lib/wsUrl";
import type {
  BinaryFrameMagic,
  BridgeBinaryFrame,
  BridgePingResult,
  BridgeRemoteState,
  BridgeRpcEvent,
  BridgeRpcRequest,
  BridgeRpcResponse,
  ConnectionState,
  ConstellationPoint,
  SAUD,
  SCON,
  SFFT,
  SIMG,
  SMTR,
  ThinStreamPacket,
  HardwareSourceSchema,
  HistoryAnswer,
  HistoryQuery,
  LoraOptions,
  RadioState,
  RecordingInfo,
  RecordingsList,
  ReplayConfig,
  ReplayDumpResult,
  SigmfLoadResult,
  SigmfState,
  SweepRequest,
  SweepStatus,
  VfoSummary,
  WatchedWindow,
  WindowRequest,
} from "./types";
import { expectShape, type Shape } from "./shape";

const THIN_STREAM_HEADER_LEN = 16;
const THIN_STREAM_VERSION = 1;
const SIMG_FLAG_FINAL_TILE = 0x0001;
const VALID_MAGICS = new Set<BinaryFrameMagic>(["SFFT", "SAUD", "SMTR", "SCON", "SIMG"]);

function readMagic(view: DataView, offset: number): BinaryFrameMagic | null {
  if (offset + 4 > view.byteLength) return null;
  const tag = String.fromCharCode(
    view.getUint8(offset),
    view.getUint8(offset + 1),
    view.getUint8(offset + 2),
    view.getUint8(offset + 3),
  ) as BinaryFrameMagic;
  return VALID_MAGICS.has(tag) ? tag : null;
}

/**
 * Decode a 16-byte `BinaryFrameHeader` Thin-Stream envelope when present.
 * Enforces exact `payloadLen === bytes.byteLength - 16`.
 */
export function decodeThinStreamPacket(buffer: ArrayBuffer | Uint8Array): ThinStreamPacket {
  const bytes = buffer instanceof Uint8Array ? buffer : new Uint8Array(buffer);
  if (bytes.byteLength < THIN_STREAM_HEADER_LEN) {
    throw new Error(`Thin-Stream packet too short: ${bytes.byteLength} B`);
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const tag = readMagic(view, 0);
  if (!tag) {
    throw new Error("Invalid Thin-Stream frame magic");
  }
  const version = view.getUint16(4, true);
  if (version !== THIN_STREAM_VERSION) {
    throw new Error(`Unsupported Thin-Stream header version: ${version}`);
  }
  const flags = view.getUint16(6, true);
  const sequence = view.getUint32(8, true);
  const payloadLen = view.getUint32(12, true);
  const remaining = bytes.byteLength - THIN_STREAM_HEADER_LEN;
  if (remaining !== payloadLen) {
    throw new Error(`Thin-Stream payload length mismatch: expected ${payloadLen} B, got ${remaining} B`);
  }
  const payload = bytes.slice(THIN_STREAM_HEADER_LEN, THIN_STREAM_HEADER_LEN + payloadLen);
  return { tag, version, flags, sequence, payloadLen, payload };
}

const SFFT_FLAG_U8 = 0x8000_0000;
const SFFT_BIN_COUNT_MASK = 0x7fff_ffff;

/** Decode an `SFFT` frame (32 B header + `binCount * f32` LE or quantized `binCount * u8`). */
export function decodeSfft(bytes: Uint8Array): SFFT {
  if (bytes.byteLength < 32) {
    throw new Error(`SFFT header truncated: ${bytes.byteLength} B`);
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (readMagic(view, 0) !== "SFFT") {
    throw new Error("Expected SFFT magic");
  }
  const rawCount = view.getUint32(4, true);
  const isU8 = (rawCount & SFFT_FLAG_U8) !== 0;
  const binCount = rawCount & SFFT_BIN_COUNT_MASK;
  if (binCount === 0) {
    throw new Error("SFFT binCount must be > 0");
  }
  const needed = 32 + (isU8 ? binCount : binCount * 4);
  if (bytes.byteLength < needed) {
    throw new Error(`SFFT payload truncated: need ${needed} B, got ${bytes.byteLength} B`);
  }
  const centerFreqHz = view.getFloat64(8, true);
  const sampleRateHz = view.getFloat64(16, true);
  const minDb = view.getFloat32(24, true);
  const maxDb = view.getFloat32(28, true);
  if (!Number.isFinite(centerFreqHz) || !Number.isFinite(sampleRateHz) || sampleRateHz <= 0) {
    throw new Error("SFFT frequency metadata must be finite with sampleRateHz > 0");
  }
  if (!Number.isFinite(minDb) || !Number.isFinite(maxDb)) {
    throw new Error("SFFT dB range metadata must be finite");
  }
  const bins = new Float32Array(binCount);
  if (isU8) {
    if (maxDb <= minDb) {
      throw new Error("SFFT u8 requires maxDb > minDb");
    }
    const scale = (maxDb - minDb) / 255;
    for (let i = 0; i < binCount; i += 1) {
      bins[i] = minDb + bytes[bytes.byteOffset + 32 + i] * scale;
    }
    return { magic: "SFFT", binCount, centerFreqHz, sampleRateHz, minDb, maxDb, bins, encoding: "u8" };
  }
  for (let i = 0; i < binCount; i += 1) {
    bins[i] = view.getFloat32(32 + i * 4, true);
  }
  return { magic: "SFFT", binCount, centerFreqHz, sampleRateHz, minDb, maxDb, bins, encoding: "f32" };
}

/** Decode an `SAUD` frame (16 B header + `frames * channels * i16` LE). */
export function decodeSaud(bytes: Uint8Array): SAUD {
  if (bytes.byteLength < 16) {
    throw new Error(`SAUD header truncated: ${bytes.byteLength} B`);
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (readMagic(view, 0) !== "SAUD") {
    throw new Error("Expected SAUD magic");
  }
  const sampleRateHz = view.getUint32(4, true);
  const channels = view.getUint16(8, true);
  const frames = view.getUint16(10, true);
  const seq = view.getUint32(12, true);
  const sampleCount = frames * channels;
  if (sampleCount === 0) {
    throw new Error("SAUD frames * channels must be > 0");
  }
  const needed = 16 + sampleCount * 2;
  if (bytes.byteLength < needed) {
    throw new Error(`SAUD payload truncated: need ${needed} B, got ${bytes.byteLength} B`);
  }
  if (sampleRateHz === 0) {
    throw new Error("SAUD sampleRateHz must be > 0");
  }
  const pcm = new Int16Array(sampleCount);
  for (let i = 0; i < sampleCount; i += 1) {
    pcm[i] = view.getInt16(16 + i * 2, true);
  }
  return { magic: "SAUD", sampleRateHz, channels, frames, seq, pcm };
}

/** Decode an `SMTR` frame (fixed 20 B LE). */
export function decodeSmtr(bytes: Uint8Array): SMTR {
  if (bytes.byteLength < 20) {
    throw new Error(`SMTR frame truncated: ${bytes.byteLength} B`);
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (readMagic(view, 0) !== "SMTR") {
    throw new Error("Expected SMTR magic");
  }
  return {
    magic: "SMTR",
    peakMag: view.getFloat32(4, true),
    rmsDbfs: view.getFloat32(8, true),
    clipRatio: view.getFloat32(12, true),
    vfoSnrDb: view.getFloat32(16, true),
  };
}

/** Decode an `SCON` frame (16 B header + `count * 8` B of `(i, q)` f32 LE pairs). */
export function decodeScon(bytes: Uint8Array): SCON {
  if (bytes.byteLength < 16) {
    throw new Error(`SCON header truncated: ${bytes.byteLength} B`);
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (readMagic(view, 0) !== "SCON") {
    throw new Error("Expected SCON magic");
  }
  const count = view.getUint32(4, true);
  if (count === 0) {
    throw new Error("SCON count must be > 0");
  }
  const needed = 16 + count * 8;
  if (bytes.byteLength < needed) {
    throw new Error(`SCON payload truncated: need ${needed} B, got ${bytes.byteLength} B`);
  }
  const snrDb = view.getFloat32(8, true);
  const flags = view.getUint32(12, true);
  const points: ConstellationPoint[] = new Array(count);
  for (let idx = 0; idx < count; idx += 1) {
    const base = 16 + idx * 8;
    points[idx] = {
      i: view.getFloat32(base, true),
      q: view.getFloat32(base + 4, true),
    };
  }
  return { magic: "SCON", count, snrDb, flags, points };
}

/** Decode an `SIMG` frame (32 B header + exact `width * rowCount * channels` u8 pixels). */
export function decodeSimg(bytes: Uint8Array): SIMG {
  if (bytes.byteLength < 32) {
    throw new Error(`SIMG header truncated: ${bytes.byteLength} B`);
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (readMagic(view, 0) !== "SIMG") {
    throw new Error("Expected SIMG magic");
  }
  const width = view.getUint32(4, true);
  const rowIndex = view.getUint32(8, true);
  const rowCount = view.getUint32(12, true);
  const channels = view.getUint16(16, true);
  const flags = view.getUint16(18, true);
  const seq = view.getUint32(20, true);
  const timestampMs = Number(view.getBigUint64(24, true));
  const expectedPixels = width * rowCount * channels;
  if (expectedPixels === 0) {
    throw new Error("SIMG dimensions must produce > 0 pixels");
  }
  const actualPixels = bytes.byteLength - 32;
  if (actualPixels !== expectedPixels) {
    throw new Error(`SIMG pixel length mismatch: expected ${expectedPixels} B, got ${actualPixels} B`);
  }
  return {
    magic: "SIMG",
    width,
    rowIndex,
    rowCount,
    channels,
    flags,
    isFinalTile: (flags & SIMG_FLAG_FINAL_TILE) !== 0,
    seq,
    timestampMs,
    pixels: bytes.slice(32),
  };
}

/**
 * Decode either a raw `SFFT`/`SAUD`/`SMTR`/`SCON`/`SIMG` binary frame or a
 * `--thin-stream` frame wrapped in the 16-byte `BinaryFrameHeader`.
 */
export function decodeBridgeBinaryFrame(buffer: ArrayBuffer | Uint8Array): BridgeBinaryFrame {
  const bytes = buffer instanceof Uint8Array ? buffer : new Uint8Array(buffer);
  if (bytes.byteLength < 4) {
    throw new Error(`Binary frame too short: ${bytes.byteLength} B`);
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const outerTag = readMagic(view, 0);
  if (!outerTag) {
    throw new Error("Unknown binary frame magic");
  }

  let inner = bytes;
  if (
    bytes.byteLength >= THIN_STREAM_HEADER_LEN + 4 &&
    view.getUint16(4, true) === THIN_STREAM_VERSION &&
    readMagic(view, THIN_STREAM_HEADER_LEN) === outerTag &&
    view.getUint32(12, true) === bytes.byteLength - THIN_STREAM_HEADER_LEN
  ) {
    inner = decodeThinStreamPacket(bytes).payload;
  }

  switch (outerTag) {
    case "SFFT":
      return decodeSfft(inner);
    case "SAUD":
      return decodeSaud(inner);
    case "SMTR":
      return decodeSmtr(inner);
    case "SCON":
      return decodeScon(inner);
    case "SIMG":
      return decodeSimg(inner);
  }
}

export interface CqBridgeClientCallbacks {
  onConnectionState?: (state: ConnectionState, detail?: string) => void;
  onFrame?: (frame: BridgeBinaryFrame) => void;
  /** `SCON` frames, which also reach `onFrame`. `serve` sends one after `source.start` only. */
  onConstellation?: (frame: SCON) => void;
  onBinaryBytes?: (byteLength: number) => void;
  onEvent?: (event: BridgeRpcEvent) => void;
  onError?: (error: Error) => void;
}

export interface CqBridgeClientOptions {
  url?: string;
  /** Sent as a subprotocol to a server that requires it. */
  token?: string;
  reconnect?: boolean;
  initialBackoffMs?: number;
  maxBackoffMs?: number;
  rpcTimeoutMs?: number;
}

interface PendingRpc {
  resolve: (value: unknown) => void;
  reject: (reason: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

const DEFAULT_WS_URL = LOCAL_DEFAULT_WS_URL;

/** Opening a source takes the server up to 12 s, and writing a replay dump can be slow. */
const SLOW_RPC_TIMEOUT_MS = 20_000;

const RECORDING_SHAPE: Shape = {
  active: "boolean",
  dataPath: "string",
  metaPath: "string?",
  samples: "number",
  sampleRate: "number",
  durationSec: "number",
  droppedBlocks: "number",
  endReason: "string?",
};
const SWEEP_SHAPE: Shape = { active: "boolean", startHz: "number?", endHz: "number?" };
const VFO_SHAPE: Shape = { name: "string", offset: "number", bandwidth: "number", reference: "number" };

/** The server takes whole hertz and milliseconds, and refuses fields it does not know. */
function whole(request: object): Record<string, unknown> {
  return Object.fromEntries(
    Object.entries(request).map(([key, value]) => [key, typeof value === "number" ? Math.round(value) : value]),
  );
}

export class CqBridgeClient {
  private ws: WebSocket | null = null;
  private readonly url: string;
  private readonly token: string;
  private readonly shouldReconnect: boolean;
  private readonly initialBackoffMs: number;
  private readonly maxBackoffMs: number;
  private readonly rpcTimeoutMs: number;
  private readonly callbacks: CqBridgeClientCallbacks;

  private nextRpcId = 1;
  private readonly pending = new Map<number, PendingRpc>();
  private reconnectAttempt = 0;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private manuallyClosed = false;

  constructor(callbacks: CqBridgeClientCallbacks = {}, options: CqBridgeClientOptions = {}) {
    this.callbacks = callbacks;
    this.url = options.url ?? DEFAULT_WS_URL;
    this.token = options.token ?? "";
    this.shouldReconnect = options.reconnect ?? true;
    this.initialBackoffMs =
      options.initialBackoffMs !== undefined && Number.isFinite(options.initialBackoffMs)
        ? Math.max(0, options.initialBackoffMs)
        : 250;
    const rawMaxBackoff =
      options.maxBackoffMs !== undefined && Number.isFinite(options.maxBackoffMs)
        ? Math.max(0, options.maxBackoffMs)
        : 8000;
    this.maxBackoffMs = Math.max(this.initialBackoffMs, rawMaxBackoff);
    this.rpcTimeoutMs =
      options.rpcTimeoutMs !== undefined && Number.isFinite(options.rpcTimeoutMs) && options.rpcTimeoutMs > 0
        ? options.rpcTimeoutMs
        : 5000;
  }

  connect(): void {
    this.clearReconnectTimer();
    this.manuallyClosed = false;
    if (this.ws && (this.ws.readyState === WebSocket.OPEN || this.ws.readyState === WebSocket.CONNECTING)) {
      return;
    }

    const validUrl = validateWsUrl(this.url);
    if (!validUrl) {
      const err = new Error(`Invalid WebSocket URL: ${this.url}`);
      this.callbacks.onConnectionState?.("error", "invalid URL");
      this.callbacks.onError?.(err);
      return;
    }

    if (this.token && !isValidToken(this.token)) {
      this.callbacks.onConnectionState?.("error", "invalid token");
      this.callbacks.onError?.(new Error("Invalid token: use only A-Z a-z 0-9 - . _ ~"));
      return;
    }

    this.callbacks.onConnectionState?.(
      this.reconnectAttempt > 0 ? "reconnecting" : "connecting",
      validUrl,
    );

    let ws: WebSocket;
    try {
      ws = new WebSocket(validUrl, tokenProtocols(this.token));
    } catch (err) {
      const error = err instanceof Error ? err : new Error(String(err));
      this.callbacks.onConnectionState?.("error", error.message);
      this.callbacks.onError?.(error);
      return;
    }
    ws.binaryType = "arraybuffer";
    this.ws = ws;

    ws.onopen = () => {
      if (this.ws !== ws) return;
      this.reconnectAttempt = 0;
      this.callbacks.onConnectionState?.("connected", this.url);
    };

    ws.onmessage = (event: MessageEvent) => {
      if (this.ws !== ws) return;
      if (event.data instanceof ArrayBuffer || event.data instanceof Uint8Array) {
        this.callbacks.onBinaryBytes?.(event.data.byteLength);
        try {
          const frame = decodeBridgeBinaryFrame(event.data);
          this.callbacks.onFrame?.(frame);
          if (frame.magic === "SCON") this.callbacks.onConstellation?.(frame);
        } catch (err) {
          this.callbacks.onError?.(err instanceof Error ? err : new Error(String(err)));
        }
        return;
      }

      if (typeof event.data === "string") {
        this.handleTextMessage(event.data);
      }
    };

    ws.onerror = () => {
      if (this.ws !== ws) return;
      this.callbacks.onError?.(new Error(`WebSocket error on ${this.url}`));
    };

    ws.onclose = (event: CloseEvent) => {
      if (this.ws !== ws) return;
      this.ws = null;
      this.rejectAllPending(new Error(`WebSocket closed (code ${event.code})`));
      if (this.manuallyClosed) {
        this.callbacks.onConnectionState?.("disconnected");
        return;
      }
      if (this.shouldReconnect) {
        this.scheduleReconnect();
      } else {
        this.callbacks.onConnectionState?.("disconnected", `closed (${event.code})`);
      }
    };
  }

  disconnect(): void {
    this.manuallyClosed = true;
    this.reconnectAttempt = 0;
    this.clearReconnectTimer();
    this.rejectAllPending(new Error("Client disconnected"));
    const ws = this.ws;
    this.ws = null;
    if (ws) {
      ws.onopen = null;
      ws.onmessage = null;
      ws.onerror = null;
      ws.onclose = null;
      try {
        ws.close();
      } catch {
        // Ignore close errors on already-closed sockets
      }
    }
    this.callbacks.onConnectionState?.("disconnected");
  }

  /**
   * Send a binary `"SYNC"` frame to request a fresh `SFFT` + `SMTR` snapshot.
   * Returns `false` (no-op) when disconnected or when send-buffer backpressure
   * exceeds `maxBufferedBytes`.
   */
  sendSync(maxBufferedBytes = DEFAULT_MAX_SYNC_BUFFERED_BYTES): boolean {
    const ws = this.ws;
    const connected = ws !== null && ws.readyState === WebSocket.OPEN;
    const bufferedAmount =
      ws && typeof ws.bufferedAmount === "number" ? ws.bufferedAmount : 0;
    if (
      !shouldSendSync({
        connected,
        running: true,
        frozen: false,
        bufferedAmount,
        maxBufferedBytes,
      })
    ) {
      return false;
    }
    try {
      ws!.send(SYNC_FRAME_BYTES);
      return true;
    } catch (err) {
      this.callbacks.onError?.(err instanceof Error ? err : new Error(String(err)));
      return false;
    }
  }

  /** Send a typed JSON-RPC request over the active WebSocket. */
  call<T = unknown>(
    method: string,
    params?: Record<string, unknown>,
    timeoutMs = this.rpcTimeoutMs,
  ): Promise<T> {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      return Promise.reject(new Error(`Cannot send ${method}: WebSocket is not open`));
    }

    const id = this.nextRpcId;
    this.nextRpcId += 1;

    const payload: BridgeRpcRequest = params ? { id, method, params } : { id, method };

    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`RPC timeout after ${timeoutMs}ms: ${method}`));
      }, timeoutMs);

      this.pending.set(id, {
        resolve: (value) => resolve(value as T),
        reject,
        timer,
      });

      try {
        this.ws?.send(JSON.stringify(payload));
      } catch (err) {
        clearTimeout(timer);
        this.pending.delete(id);
        reject(err instanceof Error ? err : new Error(String(err)));
      }
    });
  }

  ping(): Promise<BridgePingResult> {
    return this.call<BridgePingResult>("bridge.ping");
  }

  getState(): Promise<BridgeRemoteState> {
    return this.call<BridgeRemoteState>("engine.getState");
  }

  startSource(): Promise<{ running: boolean }> {
    return this.call<{ running: boolean }>("source.start");
  }

  /** Decoded messages the server kept, newest first. */
  async historyMessages(): Promise<unknown[]> {
    const answer = await this.call<{ messages?: unknown }>("history.query", { kind: "messages", limit: 500 });
    return Array.isArray(answer.messages) ? answer.messages : [];
  }

  /** Ask for the last picture the server received; it follows as `SIMG` frames. */
  historyPicture(): Promise<unknown> {
    return this.call("history.picture");
  }

  /** Pass times over the server's station. */
  satellitePasses(): Promise<SatelliteReport> {
    return this.call<SatelliteReport>("satellite.passes");
  }

  stopSource(): Promise<{ running: boolean }> {
    return this.call<{ running: boolean }>("source.stop");
  }

  stopSweep(): Promise<SweepStatus> {
    return this.request("sweep.stop", SWEEP_SHAPE);
  }

  tune(freq: number, vfo?: string, mode?: string): Promise<{ centerFreq: number }> {
    const params: Record<string, unknown> = { freq };
    if (vfo !== undefined) params.vfo = vfo;
    if (mode !== undefined) params.mode = mode;
    return this.call<{ centerFreq: number }>("tuner.setFrequency", params);
  }

  setSourceParam(key: string, value: unknown, source?: string): Promise<unknown> {
    const params: Record<string, unknown> = { key, value };
    if (source !== undefined) params.source = source;
    return this.call("source.setParams", params);
  }

  setVfoOffset(offset: number, vfo?: string): Promise<unknown> {
    return this.call("vfo.setOffset", vfo === undefined ? { offset } : { offset, vfo });
  }

  setRadioMode(mode: string, radioName?: string): Promise<unknown> {
    const params: Record<string, unknown> = { mode };
    if (radioName !== undefined) params.radioName = radioName;
    return this.call("radio.setMode", params);
  }

  setRadioBandwidth(bandwidth: number, radioName?: string): Promise<unknown> {
    const params: Record<string, unknown> = { bandwidth };
    if (radioName !== undefined) params.radioName = radioName;
    return this.call("radio.setBandwidth", params);
  }

  setSquelch(enabled?: boolean, level?: number, radioName?: string): Promise<unknown> {
    const params: Record<string, unknown> = {};
    if (enabled !== undefined) params.enabled = enabled;
    if (level !== undefined) params.level = level;
    if (radioName !== undefined) params.radioName = radioName;
    return this.call("radio.setSquelch", params);
  }

  configureAudio(enabled: boolean, vfo?: string): Promise<unknown> {
    const params: Record<string, unknown> = { enabled };
    if (vfo !== undefined) params.vfo = vfo;
    return this.call("audio.configure", params);
  }

  setFftRange(min: number, max: number): Promise<unknown> {
    return this.call("fft.setRange", { min, max });
  }

  setDecoderEnabled(
    instance: string,
    enabled: boolean,
    freqHz?: number,
    lora?: LoraOptions,
  ): Promise<unknown> {
    const params: Record<string, unknown> = { instance, enabled, ...lora };
    if (freqHz !== undefined) params.freqHz = freqHz;
    return this.call("decoders.setEnabled", params);
  }

  activateDecoder(module: string, enabled: boolean, instance?: string): Promise<unknown> {
    const params: Record<string, unknown> = { module, enabled };
    if (instance !== undefined) params.instance = instance;
    return this.call("decoders.activate", params);
  }

  configureFrontend(params: {
    decimation?: number;
    dcBlocking?: boolean;
    invertIQ?: boolean;
    fftSize?: number;
    fftWindow?: "rectangular" | "blackman" | "nuttall";
    fftRate?: number;
    spectrumPush?: boolean;
    sfftEncoding?: "f32" | "u8";
  }): Promise<unknown> {
    return this.call("frontend.configure", params);
  }

  /** Make another source the receiver. `name` is one of `engine.getState().sources`. */
  selectSource(name: string): Promise<{ selected: string }> {
    return this.request("source.select", { selected: "string" }, { name }, SLOW_RPC_TIMEOUT_MS);
  }

  /** The active source's controls. `serve` does not scan for new devices. */
  refreshDevices(source?: string): Promise<HardwareSourceSchema> {
    return this.request(
      "source.refreshDevices",
      { source: "string", running: "boolean", devices: "array", sampleRates: "array", controls: "array" },
      { source },
    );
  }

  /** `offset` in Hz from the centre; NFM and the mode's bandwidth by default. */
  vfoCreate(name: string, options: { offset?: number; mode?: string; bandwidth?: number } = {}): Promise<{ name: string }> {
    return this.request("vfo.create", { name: "string" }, { name, ...options });
  }

  vfoRemove(name: string): Promise<{ removed: string; selected: string }> {
    return this.request("vfo.remove", { removed: "string", selected: "string" }, { name });
  }

  vfoSelect(name: string): Promise<{ selected: string }> {
    return this.request("vfo.select", { selected: "string" }, { name });
  }

  /** The selected VFO when `vfo` is left out. */
  vfoSetBandwidth(bandwidth: number, vfo?: string): Promise<VfoSummary> {
    return this.request("vfo.setBandwidth", VFO_SHAPE, { bandwidth, vfo });
  }

  /** 0 (off), 50 or 75 microseconds. */
  setDeemphasis(us: 0 | 50 | 75, radioName?: string): Promise<RadioState> {
    return this.request("radio.setDeemphasis", { available: "boolean", deemphasisUs: "number" }, { us, radioName });
  }

  /** Record the demodulated audio to a WAV file in the server's data directory. */
  recorderStart(): Promise<RecordingInfo> {
    return this.request("recorder.start", RECORDING_SHAPE);
  }

  recorderStop(): Promise<RecordingInfo> {
    return this.request("recorder.stop", RECORDING_SHAPE, undefined, SLOW_RPC_TIMEOUT_MS);
  }

  /** Record IQ as SigMF in the server's data directory. */
  sigmfStart(): Promise<SigmfState> {
    return this.request("sigmf.start", { active: "boolean", metaPath: "string?", dataPath: "string?", samples: "number?" });
  }

  sigmfStop(): Promise<SigmfState & RecordingInfo> {
    return this.request("sigmf.stop", RECORDING_SHAPE, undefined, SLOW_RPC_TIMEOUT_MS);
  }

  /** Replay a recording on the server as its source. `path` is a path on the server. */
  sigmfLoad(path: string, autoStart?: boolean): Promise<SigmfLoadResult> {
    return this.request(
      "sigmf.load",
      {
        active: "boolean",
        running: "boolean",
        source: "string",
        metaPath: "string",
        dataPath: "string",
        samples: "number",
        centerFreq: "number",
        sampleRate: "number",
      },
      { path, autoStart },
      SLOW_RPC_TIMEOUT_MS,
    );
  }

  recordingsList(): Promise<RecordingsList> {
    return this.request("recordings.list", { directory: "string", total: "number", files: "array" });
  }

  /** `seconds` is 15..=60. */
  replayConfigure(config: { enabled?: boolean; seconds?: number }): Promise<ReplayConfig> {
    return this.request("replay.configure", { enabled: "boolean", seconds: "number", bufferBytes: "number" }, whole(config));
  }

  /** Write the last `seconds` of the replay buffer as SigMF. */
  replayDumpLast(seconds?: number): Promise<ReplayDumpResult> {
    return this.request(
      "replay.dumpLast",
      { metaPath: "string", dataPath: "string", samples: "number", durationSec: "number" },
      whole({ seconds }),
      SLOW_RPC_TIMEOUT_MS,
    );
  }

  sweepStart(request: SweepRequest): Promise<SweepStatus> {
    return this.request("sweep.start", SWEEP_SHAPE, whole(request));
  }

  sweepStatus(): Promise<SweepStatus> {
    return this.request("sweep.status", SWEEP_SHAPE);
  }

  windowWatch(request: WindowRequest): Promise<WatchedWindow> {
    return this.request(
      "window.watch",
      {
        centerHz: "number",
        sampleRateHz: "number",
        loHz: "number",
        hiHz: "number",
        blindLoHz: "number",
        blindHiHz: "number",
        previous: "object",
      },
      whole(request),
    );
  }

  historyQuery(query: HistoryQuery = {}): Promise<HistoryAnswer> {
    return this.request(
      "history.query",
      {
        nowMs: "number",
        sinceMs: "number",
        untilMs: "number",
        monitoredSeconds: "number",
        monitored: "array",
        monitoredDecoders: "array",
        detector: "object",
        forgottenBeforeMs: "object",
        messageCount: "number",
        messages: "array",
        signalCount: "number",
        steadySignalCount: "number",
        signals: "array",
        coverage: "array",
        lastPicture: "object?",
        range: "object?",
        simulated: "boolean?",
      },
      whole(query),
    );
  }

  /** `call`, rejecting an answer that lacks what the caller is typed to get. */
  private async request<T>(
    method: string,
    shape: Shape,
    params?: Record<string, unknown>,
    timeoutMs?: number,
  ): Promise<T> {
    return expectShape<T>(method, shape, await this.call(method, params, timeoutMs));
  }

  private handleTextMessage(raw: string): void {
    let parsed: unknown;
    try {
      parsed = JSON.parse(raw);
    } catch (err) {
      this.callbacks.onError?.(
        new Error(`Malformed JSON frame: ${err instanceof Error ? err.message : String(err)}`),
      );
      return;
    }

    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
      return;
    }

    if ("event" in parsed && typeof (parsed as BridgeRpcEvent).event === "string") {
      this.callbacks.onEvent?.(parsed as BridgeRpcEvent);
      return;
    }

    if (!("id" in parsed) || !("ok" in parsed) || typeof (parsed as BridgeRpcResponse).ok !== "boolean") {
      return;
    }

    const response = parsed as BridgeRpcResponse;
    if (response.id !== null && typeof response.id === "number" && this.pending.has(response.id)) {
      const entry = this.pending.get(response.id);
      if (!entry) return;
      clearTimeout(entry.timer);
      this.pending.delete(response.id);
      if (response.ok) {
        entry.resolve(response.result);
      } else {
        entry.reject(new Error(typeof response.error === "string" ? response.error : "Unknown bridge RPC error"));
      }
    } else if (!response.ok && typeof response.error === "string" && response.error.length > 0) {
      this.callbacks.onError?.(new Error(response.error));
    }
  }

  private scheduleReconnect(): void {
    this.clearReconnectTimer();
    const delayMs = Math.min(
      this.initialBackoffMs * 2 ** this.reconnectAttempt,
      this.maxBackoffMs,
    );
    this.reconnectAttempt += 1;
    this.callbacks.onConnectionState?.("reconnecting", `retry in ${delayMs} ms`);
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      this.connect();
    }, delayMs);
  }

  private clearReconnectTimer(): void {
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
  }

  private rejectAllPending(error: Error): void {
    for (const [id, entry] of this.pending.entries()) {
      clearTimeout(entry.timer);
      entry.reject(error);
      this.pending.delete(id);
    }
  }
}
