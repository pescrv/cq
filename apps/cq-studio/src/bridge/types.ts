/**
 * Exact TypeScript wire types matching `docs/studio/BRIDGE_PROTOCOL_VECTORS.md`
 * and `crates/cq-protocol` (little-endian binary frames + camelCase JSON-RPC).
 */

export type BinaryFrameMagic = "SFFT" | "SAUD" | "SMTR" | "SCON" | "SIMG";

/** SFFT — Spectrum FFT line (32 B header + `binCount` * `f32` or quantized `u8`). */
export interface SFFT {
  magic: "SFFT";
  binCount: number;
  centerFreqHz: number;
  sampleRateHz: number;
  minDb: number;
  maxDb: number;
  bins: Float32Array;
  encoding?: "f32" | "u8";
}

/** SAUD — Interleaved PCM16 audio (16 B header + frames * channels * i16). */
export interface SAUD {
  magic: "SAUD";
  sampleRateHz: number;
  channels: number;
  frames: number;
  seq: number;
  pcm: Int16Array;
}

/** SMTR — RF meter telemetry (fixed 20 B). */
export interface SMTR {
  magic: "SMTR";
  peakMag: number;
  rmsDbfs: number;
  clipRatio: number;
  vfoSnrDb: number;
}

/** Constellation I/Q sample point. */
export interface ConstellationPoint {
  i: number;
  q: number;
}

/** SCON — Constellation / symbol scatter plot (16 B header + count * 8 B). */
export interface SCON {
  magic: "SCON";
  count: number;
  snrDb: number;
  flags: number;
  points: ConstellationPoint[];
}

/** SIMG — Progressive satellite imagery tile (32 B header + W * R * C u8). */
export interface SIMG {
  magic: "SIMG";
  width: number;
  rowIndex: number;
  rowCount: number;
  channels: number;
  flags: number;
  isFinalTile: boolean;
  seq: number;
  timestampMs: number;
  pixels: Uint8Array;
}

export type BridgeBinaryFrame = SFFT | SAUD | SMTR | SCON | SIMG;

/**
 * 16-byte Thin-Stream envelope (`BinaryFrameHeader`) prepended when
 * `cq-sentinel serve --thin-stream` is enabled.
 */
export interface ThinStreamPacket {
  tag: BinaryFrameMagic;
  version: number;
  flags: number;
  sequence: number;
  payloadLen: number;
  payload: Uint8Array;
}

export type McpSafetyMode = "rx_only" | "loopback_tx";

/** Discovery descriptor written to `$XDG_RUNTIME_DIR/cq-sentinel/session.json`. */
export interface SessionInfo {
  version: string;
  pid: number;
  wsUrl: string;
  wsPort: number;
  rigctlPort?: number;
  thinStream: boolean;
  spectrumFps?: number;
  safetyMode: McpSafetyMode;
  simulated?: boolean;
}

export interface BridgePingResult {
  pong: boolean;
  clients: number;
  uptimeMs: number;
  port: number;
}

export interface VfoSummary {
  name: string;
  offset: number;
  bandwidth: number;
  reference: number;
}

export interface RadioState {
  available: boolean;
  instance?: string;
  mode?: string;
  bandwidth?: number;
  squelchEnabled?: boolean;
  squelchLevel?: number;
  deemphasisUs?: number;
  nbEnabled?: boolean;
  fmnrEnabled?: boolean;
  highPass?: boolean;
}

export interface DecoderStatus {
  instance: string;
  module: string;
  enabled: boolean;
  frequencies?: number[];
  messageCount?: number;
  droppedBlocks?: number;
  lastError?: string;
  defaultFrequency?: number;
  unavailable?: string;
  /** LoRa only. */
  spreadingFactor?: number;
  bandwidthHz?: number;
}

export interface LoraModulation {
  spreadingFactor: number;
  bandwidthHz: number;
}

/** What `decoders.setEnabled` takes for `lora`; what is left out stays as it was. */
export interface LoraOptions extends Partial<LoraModulation> {
  /** `0x12` (the server's default), `0x34`, another `0xNN`, or `any`. */
  syncWord?: string;
}

export interface ReplayState {
  enabled: boolean;
  seconds: number;
}

export interface SigmfState {
  active: boolean;
  metaPath?: string;
  dataPath?: string;
  samples?: number;
}

export interface SigmfAnnotation {
  label: string;
  freqLowerHz: number;
  freqUpperHz: number;
  sampleStart?: number;
  sampleCount?: number;
  comment?: string;
}

export interface RigctlState {
  listening: boolean;
  clientConnected?: boolean;
  host?: string;
  port?: number;
}

export interface RecorderState {
  active: boolean;
}

export type TxBackend = "loopback" | "soapy" | "pluto" | "hackrf" | string;
export type TxModMode = "CW" | "FM" | "NFM" | "AM" | "USB" | "LSB" | string;

export interface TxState {
  available: boolean;
  armed: boolean;
  transmitting: boolean;
  backend: TxBackend;
  availableBackends: TxBackend[];
  mode: TxModMode;
  freqHz: number;
  sampleRateHz: number;
  txGainDb: number;
  cwWpm: number;
  totSec: number;
  elapsedSec: number;
  bandAllowed: boolean;
  samplesEmitted: number;
  loopbackMetaPath?: string;
  lastError: string | null;
}

export interface HardwareControlOption {
  value: unknown;
  label: string;
}

export interface HardwareControlSchema {
  key: string;
  label: string;
  type: string;
  value: unknown;
  min?: number;
  max?: number;
  step?: number;
  unit?: string;
  disabled?: boolean;
  requiresStop?: boolean;
  options?: HardwareControlOption[];
}

export interface HardwareSourceSchema {
  source: string;
  running: boolean;
  devices: string[];
  selectedDevice: string;
  sampleRates: number[];
  sampleRate: number;
  controls: HardwareControlSchema[];
  isSigmf?: boolean;
  sigmfMetaPath?: string;
  sigmfAnnotations?: SigmfAnnotation[];
}

export interface BridgeLiveState {
  simulated?: boolean;
  driver?: string;
  deviceLabel?: string;
  /** Server supports opt-in continuous `SFFT` + `SMTR` push via `frontend.configure`. */
  spectrumPushSupported?: boolean;
  /** Effective server spectrum push cadence in FPS. */
  spectrumFps?: number;
  /** Whether the server wraps binary frames in Thin-Stream envelopes. */
  thinStream?: boolean;
  /** Default server `SFFT` encoding (`"u8"` in thin-stream mode, `"f32"` otherwise). */
  sfftEncoding?: "f32" | "u8";
  /** Counts of what was lost since the server started. Older servers send none. */
  dspDroppedBlocks?: number;
  decoderDroppedBlocks?: number;
  sourceDiscontinuities?: number;
  clientDroppedEvents?: number;
  clientDroppedStrips?: number;
  /** A sweep is moving the receiver over this range. Older servers send none. */
  sweep?: { active: boolean; startHz?: number; endHz?: number };
  /** The IQ recording in progress, and the one that last ended. */
  sigmfRecording?: SourceRecordingInfo | null;
  lastSigmfRecording?: SourceRecordingInfo | null;
  /** Present while the server is reconnecting a receiver that failed. */
  sourceRecovery?: { attempts: number; lastAttemptError?: string | null } | null;
}

export type SourceRecordingInfo = Omit<RecordingInfo, "active">;

/** Full snapshot returned by `engine.getState`. */
export interface BridgeRemoteState {
  running: boolean;
  simulated?: boolean;
  live?: BridgeLiveState;
  /** The server's configured location; `null` when it has none. Older servers omit it. */
  station?: { latDeg: number; lonDeg: number } | null;
  centerFreq: number;
  sampleRate: number;
  viewBandwidth: number;
  viewOffset: number;
  fftMin: number;
  fftMax: number;
  selectedVfo: string;
  sources: string[];
  selectedSource?: string;
  hardwareSchema?: HardwareSourceSchema;
  audioStreaming?: boolean;
  audioVfo?: string;
  vfos: VfoSummary[];
  radio: RadioState;
  decoders?: DecoderStatus[];
  replay?: ReplayState;
  sigmf?: SigmfState;
  lastSigmf?: SigmfState;
  rigctl?: RigctlState;
  recorder?: RecorderState;
  sigmfAnnotations?: SigmfAnnotation[];
  tx?: TxState;
}

export interface BridgeRpcRequest {
  id: number;
  method: string;
  params?: Record<string, unknown>;
}

export interface BridgeRpcResponse<T = unknown> {
  id: number | null;
  ok: boolean;
  result?: T;
  error?: string;
}

export interface BridgeRpcEvent<T = unknown> {
  event: string;
  data: T;
}

/** Supported demodulation modes exposed by `VfoControls` and `rigctl`. */
export type DemodMode = "NFM" | "WFM" | "AM" | "SAM" | "USB" | "LSB" | "CW";

/** One decoded message as listed by an activity view. */
export interface DecoderEventRow {
  id: string;
  timestampMs: number;
  decoderId: string;
  freqHz?: number;
  message: string;
  snrDb?: number;
  source: "event";
  simulated?: boolean;
  /** What the decoder reported, for the JSONL export. */
  payload?: unknown;
  /** Browser clock when it arrived, for ages: the server's clock may differ. */
  receivedMs: number;
}

export type ConnectionState =
  | "disconnected"
  | "connecting"
  | "connected"
  | "reconnecting"
  | "error";

/** A finished or running recording, as `recorder.*` and `sigmf.stop` report it. */
export interface RecordingInfo {
  active: boolean;
  dataPath: string;
  /** `null` for WAV audio, which has no metadata file. */
  metaPath?: string | null;
  samples: number;
  sampleRate: number;
  durationSec: number;
  droppedBlocks: number;
  /** Why it ended on its own, if it did. */
  endReason?: string | null;
}

/** One file of `recordings.list`. `name` is relative to `directory`. */
export interface RecordingFile {
  name: string;
  bytes: number;
  modifiedMs: number;
}

export interface RecordingsList {
  directory: string;
  /** All files there; `files` holds the newest 50. */
  total: number;
  files: RecordingFile[];
}

/** `sigmf.load`: the recording is now the source. `active` (recording) is always false. */
export interface SigmfLoadResult {
  active: boolean;
  running: boolean;
  source: string;
  metaPath: string;
  dataPath: string;
  samples: number;
  centerFreq: number;
  sampleRate: number;
}

export interface ReplayConfig {
  enabled: boolean;
  seconds: number;
  bufferBytes: number;
}

export interface ReplayDumpResult {
  metaPath: string;
  dataPath: string;
  samples: number;
  durationSec: number;
}

export interface SweepRequest {
  startHz: number;
  endHz: number;
  /** 500..=60000, 1000 by default. */
  dwellMs?: number;
  /** 2400000 by default. */
  sampleRateHz?: number;
}

export interface SavedTuning {
  centerHz: number;
  sampleRateHz: number;
}

/** `sweep.start`, `sweep.status` and `sweep.stop`. */
export interface SweepStatus {
  active: boolean;
  /** Present while `active`. */
  startHz?: number;
  endHz?: number;
  dwellMs?: number;
  sampleRateHz?: number;
  windows?: number;
  passSeconds?: number;
  startedMs?: number;
  hops?: number;
  centerHz?: number;
  previous?: SavedTuning;
  note?: string;
  /** Present while not `active`. */
  ended?: string | null;
  restorePending?: SavedTuning | null;
}

/** Either `centerHz`, or `startHz` and `endHz` that fit in one window. */
export interface WindowRequest {
  centerHz?: number;
  startHz?: number;
  endHz?: number;
  sampleRateHz?: number;
}

export interface WatchedWindow {
  centerHz: number;
  sampleRateHz: number;
  loHz: number;
  hiHz: number;
  /** The strip around the centre that is not received. */
  blindLoHz: number;
  blindHiHz: number;
  previous: SavedTuning;
}

export type HistoryKind = "messages" | "signals" | "pictures" | "coverage";

/** Everything is optional: by default the last 24 h. */
export interface HistoryQuery {
  sinceMs?: number;
  untilMs?: number;
  /** All but `coverage` when left out. */
  kind?: HistoryKind;
  /** Per list, 50 by default and at most 500. */
  limit?: number;
  /** With `endHz`: adds `range` and lists only the signals inside it. */
  startHz?: number;
  endHz?: number;
}

/** What the receiver was set to when something arrived. */
export interface HistoryContext {
  centerHz: number;
  sampleRateHz: number;
  decoders: string[];
}

/** A kept `decoder.frame` event. */
export interface HistoryMessage {
  decoder: string;
  instance: string;
  freqHz?: number;
  timestampUtc?: string;
  timestampMs: number;
  message: string;
  payload?: unknown;
  snrDb?: number;
  simulated?: boolean;
  context: HistoryContext;
}

export interface HistorySignal extends HistoryContext {
  id: number;
  startMs: number;
  endMs: number;
  freqHz: number;
  bandwidthHz: number;
  snrDb: number;
  powerDbfs: number;
  ongoing: boolean;
  steady: boolean;
  cut: boolean;
  simulated: boolean;
  /** Sweeps only. */
  looks?: number;
  onAirMs?: number;
}

export interface HistoryCoverage {
  startMs: number;
  endMs: number;
  centerHz: number;
  sampleRateHz: number;
  loHz: number;
  hiHz: number;
  decoders: { id: string; frequencies: number[] }[];
  simulated: boolean;
  lostBlocks: number;
  /** Sweeps only: how many looks the span holds. */
  looks?: number;
}

export interface HistoryPictureInfo {
  decoder: string;
  startMs: number;
  endMs: number;
  width: number;
  height: number;
  channels: number;
  complete: boolean;
  truncated: boolean;
  simulated: boolean;
  centerHz: number;
  sampleRateHz: number;
  decoders: string[];
}

export interface HistoryAnswer {
  nowMs: number;
  sinceMs: number;
  untilMs: number;
  monitoredSeconds: number;
  monitored: { loHz: number; hiHz: number; seconds: number; firstMs: number; lastMs: number }[];
  monitoredDecoders: { id: string; freqHz: number; seconds: number }[];
  detector: { thresholdDb: number; blindAroundCenterHz: number; lostBlocks: number };
  forgottenBeforeMs: { messages: number; signals: number; coverage: number };
  messageCount: number;
  messages: HistoryMessage[];
  signalCount: number;
  steadySignalCount: number;
  signals: HistorySignal[];
  coverage: HistoryCoverage[];
  lastPicture: HistoryPictureInfo | null;
  range?: {
    startHz: number;
    endHz: number;
    looked: { loHz: number; hiHz: number; seconds: number; lastMs: number }[];
    notLooked: { loHz: number; hiHz: number }[];
  };
  simulated?: boolean;
}
