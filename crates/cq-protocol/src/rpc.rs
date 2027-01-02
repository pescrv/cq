//! Typed JSON-RPC request/response/event structs for the `SDRStudio` Bridge protocol.
//!
//! Covers all 41 methods exposed by `studio_bridge/src/main.cpp` while keeping
//! wire field names camelCase-compatible with `SdrppBridgeClient.ts`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Top-level JSON-RPC request sent over WebSocket to `studio_bridge` / `cq-sentinel`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BridgeRpcRequest {
    pub id: u64,
    #[serde(flatten)]
    pub call: BridgeRpcCall,
}

/// Top-level JSON-RPC response from `studio_bridge` / `cq-sentinel`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BridgeRpcResponse {
    pub id: Option<u64>,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl BridgeRpcResponse {
    pub fn success(id: Option<u64>, result: impl Serialize) -> Result<Self, serde_json::Error> {
        Ok(Self {
            id,
            ok: true,
            result: Some(serde_json::to_value(result)?),
            error: None,
        })
    }

    pub fn failure(id: Option<u64>, error: impl Into<String>) -> Self {
        Self {
            id,
            ok: false,
            result: None,
            error: Some(error.into()),
        }
    }
}

/// Unsolicited server-pushed event frame over the bridge WebSocket.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BridgeRpcEvent {
    pub event: String,
    pub data: Value,
}

/// All supported `studio_bridge` RPC methods and their typed parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum BridgeRpcCall {
    // Bridge / Engine
    #[serde(rename = "bridge.ping")]
    BridgePing,
    #[serde(rename = "engine.getState")]
    EngineGetState,

    // Tuner
    #[serde(rename = "tuner.setFrequency")]
    TunerSetFrequency(TunerSetFrequencyParams),

    // Source management
    #[serde(rename = "source.select")]
    SourceSelect(SourceSelectParams),
    #[serde(rename = "source.start")]
    SourceStart,
    #[serde(rename = "source.stop")]
    SourceStop,
    #[serde(rename = "source.getSchema")]
    SourceGetSchema(SourceQueryParams),
    #[serde(rename = "source.setParams")]
    SourceSetParams(SourceSetParams),
    #[serde(rename = "source.refreshDevices")]
    SourceRefreshDevices(SourceQueryParams),

    // Audio & Frontend
    #[serde(rename = "audio.configure")]
    AudioConfigure(AudioConfigureParams),
    #[serde(rename = "frontend.configure")]
    FrontendConfigure(FrontendConfigureParams),

    // Instant replay & SigMF
    #[serde(rename = "replay.configure")]
    ReplayConfigure(ReplayConfigureParams),
    #[serde(rename = "replay.dumpLast")]
    ReplayDumpLast(ReplayDumpLastParams),
    #[serde(rename = "sigmf.start")]
    SigmfStart,
    #[serde(rename = "sigmf.stop")]
    SigmfStop,
    #[serde(rename = "sigmf.load")]
    SigmfLoad(SigmfLoadParams),
    /// The recordings and replay dumps in the daemon's data directory.
    #[serde(rename = "recordings.list")]
    RecordingsList,

    // Transmitter (TX)
    #[serde(rename = "tx.getStatus")]
    TxGetStatus,
    #[serde(rename = "tx.configure")]
    TxConfigure(TxConfigureParams),
    #[serde(rename = "tx.setArmed")]
    TxSetArmed(TxSetArmedParams),
    #[serde(rename = "tx.setPtt")]
    TxSetPtt(TxSetPttParams),
    #[serde(rename = "tx.sendCw")]
    TxSendCw(TxSendCwParams),

    // rigctl
    #[serde(rename = "rigctl.getStatus")]
    RigctlGetStatus,
    #[serde(rename = "rigctl.setEnabled")]
    RigctlSetEnabled(RigctlSetEnabledParams),

    // VFO management
    #[serde(rename = "vfo.create")]
    VfoCreate(VfoCreateParams),
    #[serde(rename = "vfo.remove")]
    VfoRemove(VfoRemoveParams),
    #[serde(rename = "vfo.select")]
    VfoSelect(VfoSelectParams),
    #[serde(rename = "vfo.setOffset")]
    VfoSetOffset(VfoSetOffsetParams),
    #[serde(rename = "vfo.setBandwidth")]
    VfoSetBandwidth(VfoSetBandwidthParams),

    // Radio demodulator
    #[serde(rename = "radio.setMode")]
    RadioSetMode(RadioSetModeParams),
    #[serde(rename = "radio.setBandwidth")]
    RadioSetBandwidth(RadioSetBandwidthParams),
    #[serde(rename = "radio.setSquelch")]
    RadioSetSquelch(RadioSetSquelchParams),
    #[serde(rename = "radio.setDeemphasis")]
    RadioSetDeemphasis(RadioSetDeemphasisParams),
    #[serde(rename = "radio.setDsp")]
    RadioSetDsp(RadioSetDspParams),

    // Recorder
    #[serde(rename = "recorder.start")]
    RecorderStart(RecorderControlParams),
    #[serde(rename = "recorder.stop")]
    RecorderStop(RecorderControlParams),

    // FFT display range
    #[serde(rename = "fft.setRange")]
    FftSetRange(FftSetRangeParams),

    // Decoders
    #[serde(rename = "decoders.list")]
    DecodersList,
    #[serde(rename = "decoders.setEnabled")]
    DecodersSetEnabled(DecoderSetEnabledParams),
    #[serde(rename = "decoders.activate")]
    DecodersActivate(DecoderActivateParams),

    // Watching with one receiver. Receive-only; the caller decides when.
    /// Sweep a range until stopped, noting what is heard in `history.query`.
    #[serde(rename = "sweep.start")]
    SweepStart(SweepStartParams),
    /// Stop sweeping and go back to the previous tuning.
    #[serde(rename = "sweep.stop")]
    SweepStop,
    #[serde(rename = "sweep.status")]
    SweepStatus,
    /// Stay on one window, all of whose channels are watched.
    #[serde(rename = "window.watch")]
    WindowWatch(WindowWatchParams),

    // History. Receive-only: what was heard, and what was being listened to.
    #[serde(rename = "history.query")]
    HistoryQuery(HistoryQueryParams),
    /// Send the last received picture to this client as `SIMG` frames.
    #[serde(rename = "history.picture")]
    HistoryPicture,

    // APRS iGate
    /// Pass times over the server's station. Receive-only.
    #[serde(rename = "satellite.passes")]
    SatellitePasses(SatellitePassesParams),

    #[serde(rename = "aprs.igate.getStatus")]
    AprsIgateGetStatus,
    #[serde(rename = "aprs.igate.configure")]
    AprsIgateConfigure(AprsIgateConfigureParams),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HistoryKind {
    Messages,
    Signals,
    Pictures,
    Coverage,
}

/// Selects what `history.query` returns. Everything is optional: by default the last 24 h.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryQueryParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<HistoryKind>,
    /// Entries per list, 50 by default and at most 500.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// With `endHz`: also report when each part of this range was looked at, and list only
    /// the signals inside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_hz: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_hz: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SweepStartParams {
    pub start_hz: u64,
    pub end_hz: u64,
    /// Time on each window, 500..=60000, 1000 by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dwell_ms: Option<u32>,
    /// 2400000 by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate_hz: Option<u32>,
}

/// Either `centerHz`, or `startHz` and `endHz` to fit in one window.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WindowWatchParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub center_hz: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_hz: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_hz: Option<u64>,
    /// 2400000 by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate_hz: Option<u32>,
}

/// Parameters of `satellite.passes`. Older clients send their own location here; it is
/// still accepted and ignored, as `serve` computes for its configured station.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SatellitePassesParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat_deg: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lon_deg: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_m: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunerSetFrequencyParams {
    pub freq: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vfo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceSelectParams {
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceQueryParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceSetParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioConfigureParams {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vfo: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FftWindow {
    Rectangular,
    Blackman,
    Nuttall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SfftEncoding {
    F32,
    U8,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrontendConfigureParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decimation: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dc_blocking: Option<bool>,
    #[serde(rename = "invertIQ", skip_serializing_if = "Option::is_none")]
    pub invert_iq: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fft_size: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fft_window: Option<FftWindow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fft_rate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spectrum_push: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sfft_encoding: Option<SfftEncoding>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayConfigureParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayDumpLastParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SigmfLoadParams {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_start: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TxBackend {
    Loopback,
    Hackrf,
    Pluto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TxModMode {
    Cw,
    Tone,
    Nfm,
    Usb,
    Lsb,
    SigmfReplay,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TxConfigureParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<TxBackend>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<TxModMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub freq_hz: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tx_gain_db: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cw_wpm: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tot_sec: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TxSetArmedParams {
    pub armed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TxSetPttParams {
    pub ptt: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TxSendCwParams {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RigctlSetEnabledParams {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vfo: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VfoCreateParams {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bandwidth: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VfoRemoveParams {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VfoSelectParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vfo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VfoSetOffsetParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vfo: Option<String>,
    pub offset: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VfoSetBandwidthParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vfo: Option<String>,
    pub bandwidth: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RadioSetModeParams {
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radio_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RadioSetBandwidthParams {
    pub bandwidth: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radio_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RadioSetSquelchParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radio_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RadioSetDeemphasisParams {
    pub us: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radio_name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RadioSetDspParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nb_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fmnr_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub high_pass: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radio_name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecorderControlParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FftSetRangeParams {
    pub min: f32,
    pub max: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecoderSetEnabledParams {
    pub instance: String,
    pub enabled: bool,
    /// Frequency to decode; the selected VFO when absent.
    #[serde(default, alias = "freq", skip_serializing_if = "Option::is_none")]
    pub freq_hz: Option<u64>,
    /// `lora` only: `0x12` (default), `0x34`, another `0xNN`, or `any`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_word: Option<String>,
    /// `lora` only: 7 (default) to 12. Kept until changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spreading_factor: Option<u8>,
    /// `lora` only: 31250, 62500, 125000 (default), 250000 or 500000. Kept until changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bandwidth_hz: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecoderActivateParams {
    pub module: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Frequency to decode; the selected VFO when absent.
    #[serde(default, alias = "freq", skip_serializing_if = "Option::is_none")]
    pub freq_hz: Option<u64>,
    /// As in [`DecoderSetEnabledParams::sync_word`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_word: Option<String>,
    /// As in [`DecoderSetEnabledParams::spreading_factor`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spreading_factor: Option<u8>,
    /// As in [`DecoderSetEnabledParams::bandwidth_hz`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bandwidth_hz: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AprsIgateConfigureParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callsign: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passcode: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
}

// --- Response payloads ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgePingResult {
    pub pong: bool,
    pub clients: usize,
    pub uptime_ms: u64,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayDumpResult {
    pub meta_path: String,
    pub data_path: String,
    pub samples: u64,
    pub duration_sec: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VfoSummary {
    pub name: String,
    pub offset: f64,
    pub bandwidth: f64,
    pub reference: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RadioState {
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bandwidth: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub squelch_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub squelch_level: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deemphasis_us: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nb_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fmnr_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub high_pass: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecoderStatus {
    pub instance: String,
    pub module: String,
    pub enabled: bool,
    /// Channels being decoded, or decoded last.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub frequencies: Vec<u64>,
    /// Messages since the decoder was last enabled.
    #[serde(default)]
    pub message_count: u64,
    /// IQ blocks lost since the decoder was last enabled because it was too slow.
    #[serde(default)]
    pub dropped_blocks: u64,
    /// Why the decoder could not be enabled or stopped on its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// Where this service is normally found (ITU region 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_frequency: Option<u64>,
    /// Why the current receiver cannot receive the default frequency, if it cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    /// `lora` only: what it is, or would be, received with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spreading_factor: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bandwidth_hz: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodersListResult {
    pub decoders: Vec<DecoderStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayState {
    pub enabled: bool,
    pub seconds: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SigmfState {
    pub active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub samples: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SigmfAnnotation {
    pub label: String,
    pub freq_lower_hz: f64,
    pub freq_upper_hz: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_start: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RigctlState {
    pub listening: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_connected: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecorderState {
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)]
pub struct TxState {
    pub available: bool,
    pub armed: bool,
    pub transmitting: bool,
    pub backend: TxBackend,
    pub available_backends: Vec<TxBackend>,
    pub mode: TxModMode,
    pub freq_hz: f64,
    pub sample_rate_hz: f64,
    pub tx_gain_db: f32,
    pub cw_wpm: u16,
    pub tot_sec: u32,
    pub elapsed_sec: f64,
    pub band_allowed: bool,
    pub samples_emitted: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loopback_meta_path: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AprsIgateStatus {
    pub enabled: bool,
    pub connected: bool,
    pub host: String,
    pub port: u16,
    pub callsign: String,
    pub filter: String,
    pub verified_passcode: bool,
    pub forwarded_count: u64,
    pub dropped_count: u64,
    pub last_error: String,
    pub last_frame: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HardwareControlOption {
    pub value: Value,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HardwareControlSchema {
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub control_type: String,
    pub value: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requires_stop: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<HardwareControlOption>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HardwareSourceSchema {
    pub source: String,
    pub running: bool,
    pub devices: Vec<String>,
    pub selected_device: String,
    pub sample_rates: Vec<u64>,
    pub sample_rate: u64,
    pub controls: Vec<HardwareControlSchema>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_sigmf: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sigmf_meta_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sigmf_annotations: Option<Vec<SigmfAnnotation>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecoderFrameEvent {
    pub decoder: String,
    pub instance: String,
    pub payload: Value,
}

/// Full engine state snapshot matching `BridgeRemoteState` in `SdrppBridgeClient.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeRemoteState {
    pub running: bool,
    pub center_freq: f64,
    pub sample_rate: f64,
    pub view_bandwidth: f64,
    pub view_offset: f64,
    pub fft_min: f32,
    pub fft_max: f32,
    pub selected_vfo: String,
    pub sources: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hardware_schema: Option<HardwareSourceSchema>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_streaming: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_vfo: Option<String>,
    pub vfos: Vec<VfoSummary>,
    pub radio: RadioState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decoders: Option<Vec<DecoderStatus>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay: Option<ReplayState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sigmf: Option<SigmfState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_sigmf: Option<SigmfState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rigctl: Option<RigctlState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recorder: Option<RecorderState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sigmf_annotations: Option<Vec<SigmfAnnotation>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tx: Option<TxState>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rpc_request_round_trips_wire_format() {
        let req = BridgeRpcRequest {
            id: 7,
            call: BridgeRpcCall::TunerSetFrequency(TunerSetFrequencyParams {
                freq: 145_500_000.0,
                vfo: Some("Radio".to_string()),
                mode: Some("normal".to_string()),
            }),
        };
        let json = serde_json::to_string(&req).expect("serialize");
        assert!(json.contains("\"method\":\"tuner.setFrequency\""));
        assert!(json.contains("\"freq\":145500000.0"));
        let parsed: BridgeRpcRequest = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, req);
    }

    #[test]
    fn rpc_response_success_and_failure() {
        let ok = BridgeRpcResponse::success(
            Some(1),
            BridgePingResult {
                pong: true,
                clients: 2,
                uptime_ms: 1234,
                port: 5259,
            },
        )
        .expect("ok");
        assert!(ok.ok);
        assert!(ok.error.is_none());

        let err = BridgeRpcResponse::failure(Some(2), "unknown method");
        assert!(!err.ok);
        assert_eq!(err.error.as_deref(), Some("unknown method"));
    }

    #[test]
    fn rpc_unit_methods_serialize_cleanly() {
        let json = r#"{"id":42,"method":"engine.getState"}"#;
        let req: BridgeRpcRequest = serde_json::from_str(json).expect("parse");
        assert_eq!(req.id, 42);
        assert_eq!(req.call, BridgeRpcCall::EngineGetState);
    }

    fn rpc_core_and_source_cases() -> Vec<(&'static str, BridgeRpcCall)> {
        vec![
            ("bridge.ping", BridgeRpcCall::BridgePing),
            ("engine.getState", BridgeRpcCall::EngineGetState),
            (
                "tuner.setFrequency",
                BridgeRpcCall::TunerSetFrequency(TunerSetFrequencyParams {
                    freq: 144_800_000.0,
                    vfo: Some("APRS".to_string()),
                    mode: Some("center".to_string()),
                }),
            ),
            (
                "source.select",
                BridgeRpcCall::SourceSelect(SourceSelectParams {
                    name: "RTL-SDR".to_string(),
                }),
            ),
            ("source.start", BridgeRpcCall::SourceStart),
            ("source.stop", BridgeRpcCall::SourceStop),
            (
                "source.getSchema",
                BridgeRpcCall::SourceGetSchema(SourceQueryParams {
                    source: Some("RTL-SDR".to_string()),
                }),
            ),
            (
                "source.setParams",
                BridgeRpcCall::SourceSetParams(SourceSetParams {
                    source: Some("RTL-SDR".to_string()),
                    key: Some("gain".to_string()),
                    value: Some(serde_json::json!(28.0)),
                    params: Some(serde_json::json!({"agc": false})),
                }),
            ),
            (
                "source.refreshDevices",
                BridgeRpcCall::SourceRefreshDevices(SourceQueryParams::default()),
            ),
            (
                "audio.configure",
                BridgeRpcCall::AudioConfigure(AudioConfigureParams {
                    enabled: true,
                    vfo: Some("Radio".to_string()),
                }),
            ),
            (
                "frontend.configure",
                BridgeRpcCall::FrontendConfigure(FrontendConfigureParams {
                    decimation: Some(2),
                    dc_blocking: Some(true),
                    invert_iq: Some(false),
                    fft_size: Some(4096),
                    fft_window: Some(FftWindow::Nuttall),
                    fft_rate: Some(20),
                    spectrum_push: None,
                    sfft_encoding: None,
                }),
            ),
            (
                "replay.configure",
                BridgeRpcCall::ReplayConfigure(ReplayConfigureParams {
                    enabled: Some(true),
                    seconds: Some(30),
                }),
            ),
            (
                "replay.dumpLast",
                BridgeRpcCall::ReplayDumpLast(ReplayDumpLastParams { seconds: Some(10) }),
            ),
            ("sigmf.start", BridgeRpcCall::SigmfStart),
            ("sigmf.stop", BridgeRpcCall::SigmfStop),
            (
                "sigmf.load",
                BridgeRpcCall::SigmfLoad(SigmfLoadParams {
                    path: "/tmp/capture.sigmf-meta".to_string(),
                    auto_start: Some(true),
                }),
            ),
        ]
    }

    fn rpc_tx_rigctl_and_vfo_cases() -> Vec<(&'static str, BridgeRpcCall)> {
        vec![
            ("tx.getStatus", BridgeRpcCall::TxGetStatus),
            (
                "tx.configure",
                BridgeRpcCall::TxConfigure(TxConfigureParams {
                    backend: Some(TxBackend::Loopback),
                    mode: Some(TxModMode::SigmfReplay),
                    freq_hz: Some(433_920_000.0),
                    tx_gain_db: Some(-10.0),
                    cw_wpm: Some(18),
                    tot_sec: Some(60),
                    replay_path: Some("/tmp/tx.sigmf-meta".to_string()),
                }),
            ),
            (
                "tx.setArmed",
                BridgeRpcCall::TxSetArmed(TxSetArmedParams { armed: false }),
            ),
            (
                "tx.setPtt",
                BridgeRpcCall::TxSetPtt(TxSetPttParams { ptt: true }),
            ),
            (
                "tx.sendCw",
                BridgeRpcCall::TxSendCw(TxSendCwParams {
                    text: "CQ DE EA1TEST".to_string(),
                }),
            ),
            ("rigctl.getStatus", BridgeRpcCall::RigctlGetStatus),
            (
                "rigctl.setEnabled",
                BridgeRpcCall::RigctlSetEnabled(RigctlSetEnabledParams {
                    enabled: true,
                    host: Some("127.0.0.1".to_string()),
                    port: Some(4532),
                    vfo: Some("Radio".to_string()),
                }),
            ),
            (
                "vfo.create",
                BridgeRpcCall::VfoCreate(VfoCreateParams {
                    name: "WX".to_string(),
                    offset: Some(12_500.0),
                    mode: Some("NFM".to_string()),
                    bandwidth: Some(12_500.0),
                }),
            ),
            (
                "vfo.remove",
                BridgeRpcCall::VfoRemove(VfoRemoveParams {
                    name: "WX".to_string(),
                }),
            ),
            (
                "vfo.select",
                BridgeRpcCall::VfoSelect(VfoSelectParams {
                    vfo: Some("WX".to_string()),
                    name: None,
                }),
            ),
            (
                "vfo.setOffset",
                BridgeRpcCall::VfoSetOffset(VfoSetOffsetParams {
                    vfo: Some("WX".to_string()),
                    offset: -25_000.0,
                }),
            ),
            (
                "vfo.setBandwidth",
                BridgeRpcCall::VfoSetBandwidth(VfoSetBandwidthParams {
                    vfo: None,
                    bandwidth: 40_000.0,
                }),
            ),
        ]
    }

    fn rpc_radio_decoder_and_aprs_cases() -> Vec<(&'static str, BridgeRpcCall)> {
        vec![
            (
                "radio.setMode",
                BridgeRpcCall::RadioSetMode(RadioSetModeParams {
                    mode: "WFM".to_string(),
                    radio_name: Some("Radio".to_string()),
                }),
            ),
            (
                "radio.setBandwidth",
                BridgeRpcCall::RadioSetBandwidth(RadioSetBandwidthParams {
                    bandwidth: 200_000.0,
                    radio_name: None,
                }),
            ),
            (
                "radio.setSquelch",
                BridgeRpcCall::RadioSetSquelch(RadioSetSquelchParams {
                    enabled: Some(true),
                    level: Some(-45.5),
                    radio_name: Some("Radio".to_string()),
                }),
            ),
            (
                "radio.setDeemphasis",
                BridgeRpcCall::RadioSetDeemphasis(RadioSetDeemphasisParams {
                    us: 50,
                    radio_name: None,
                }),
            ),
            (
                "radio.setDsp",
                BridgeRpcCall::RadioSetDsp(RadioSetDspParams {
                    nb_enabled: Some(true),
                    fmnr_enabled: Some(false),
                    high_pass: Some(true),
                    radio_name: None,
                }),
            ),
            (
                "recorder.start",
                BridgeRpcCall::RecorderStart(RecorderControlParams {
                    instance: Some("rec0".to_string()),
                    mode: Some("audio".to_string()),
                }),
            ),
            ("recordings.list", BridgeRpcCall::RecordingsList),
            (
                "recorder.stop",
                BridgeRpcCall::RecorderStop(RecorderControlParams::default()),
            ),
            (
                "fft.setRange",
                BridgeRpcCall::FftSetRange(FftSetRangeParams {
                    min: -120.0,
                    max: -10.0,
                }),
            ),
            ("decoders.list", BridgeRpcCall::DecodersList),
            (
                "decoders.setEnabled",
                BridgeRpcCall::DecodersSetEnabled(DecoderSetEnabledParams {
                    instance: "aprs0".to_string(),
                    enabled: true,
                    freq_hz: Some(144_800_000),
                    sync_word: None,
                    spreading_factor: None,
                    bandwidth_hz: None,
                }),
            ),
            (
                "decoders.activate",
                BridgeRpcCall::DecodersActivate(DecoderActivateParams {
                    module: "aprs".to_string(),
                    instance: Some("aprs0".to_string()),
                    enabled: Some(true),
                    freq_hz: None,
                    sync_word: None,
                    spreading_factor: None,
                    bandwidth_hz: None,
                }),
            ),
            ("aprs.igate.getStatus", BridgeRpcCall::AprsIgateGetStatus),
            (
                "aprs.igate.configure",
                BridgeRpcCall::AprsIgateConfigure(AprsIgateConfigureParams {
                    enabled: Some(true),
                    host: Some("rotate.aprs2.net".to_string()),
                    port: Some(14580),
                    callsign: Some("EA1TEST-10".to_string()),
                    passcode: Some(-1),
                    filter: Some("r/40.4/-3.7/100".to_string()),
                }),
            ),
        ]
    }

    #[test]
    fn rpc_variants_round_trip_with_exact_method_names() {
        let mut cases = rpc_core_and_source_cases();
        cases.extend(rpc_tx_rigctl_and_vfo_cases());
        cases.extend(rpc_radio_decoder_and_aprs_cases());

        assert_eq!(cases.len(), 42);
        for (idx, (expected_method, call)) in cases.into_iter().enumerate() {
            let value = serde_json::to_value(&call).expect("serialize call to value");
            assert_eq!(
                value.get("method").and_then(Value::as_str),
                Some(expected_method),
                "unexpected wire method for case {idx}"
            );
            let round_tripped_call: BridgeRpcCall =
                serde_json::from_value(value).expect("deserialize call from value");
            assert_eq!(round_tripped_call, call);

            let req = BridgeRpcRequest {
                id: idx as u64,
                call,
            };
            let json = serde_json::to_string(&req).expect("serialize request");
            let parsed: BridgeRpcRequest =
                serde_json::from_str(&json).expect("deserialize request");
            assert_eq!(parsed, req);
        }
    }

    #[test]
    fn rpc_rejects_unknown_methods_and_malformed_json_cleanly() {
        let invalid_inputs = [
            "",
            "not json",
            "null",
            "[]",
            "42",
            r#"{"id":1,"method":"unknown.method"}"#,
            r#"{"id":1,"method":""}"#,
            r#"{"id":1}"#,
            r#"{"method":"bridge.ping"}"#,
            r#"{"id":"one","method":"bridge.ping"}"#,
            r#"{"id":1,"method":"tuner.setFrequency"}"#,
            r#"{"id":1,"method":"tuner.setFrequency","params":{}}"#,
            r#"{"id":1,"method":"tuner.setFrequency","params":{"freq":"145M"}}"#,
            r#"{"id":1,"method":"tuner.setFrequency","params":{"freq":NaN}}"#,
            r#"{"id":1,"method":"tx.setArmed","params":{"armed":"true"}}"#,
            r#"{"id":1,"method":"tx.configure","params":{"backend":"sdrplay"}}"#,
            r#"{"id":1,"method":"tx.configure","params":{"mode":"am"}}"#,
            r#"{"id":1,"method":"frontend.configure","params":{"fftWindow":"hann"}}"#,
            r#"{"id":1,"method":"bridge.ping","params":{"unexpected":true}}"#,
            r#"{"id":1,"method":"engine.getState""#,
        ];

        for raw in invalid_inputs {
            assert!(
                serde_json::from_str::<BridgeRpcRequest>(raw).is_err(),
                "expected error for malformed RPC input: {raw}"
            );
        }
    }

    #[test]
    fn rpc_response_and_event_serde_round_trip() {
        let ok = BridgeRpcResponse::success(Some(9), serde_json::json!({"ok": true})).unwrap();
        let ok_json = serde_json::to_string(&ok).expect("serialize ok response");
        assert!(!ok_json.contains("\"error\""));
        assert_eq!(
            serde_json::from_str::<BridgeRpcResponse>(&ok_json).expect("parse ok"),
            ok
        );

        let err = BridgeRpcResponse::failure(None, "bad request");
        let err_json = serde_json::to_string(&err).expect("serialize err response");
        assert!(!err_json.contains("\"result\""));
        assert_eq!(
            serde_json::from_str::<BridgeRpcResponse>(&err_json).expect("parse err"),
            err
        );

        let ev = BridgeRpcEvent {
            event: "decoder.frame".to_string(),
            data: serde_json::json!({"decoder": "aprs", "payload": {"from": "EA1TEST"}}),
        };
        let ev_json = serde_json::to_string(&ev).expect("serialize event");
        assert_eq!(
            serde_json::from_str::<BridgeRpcEvent>(&ev_json).expect("parse event"),
            ev
        );
    }

    #[test]
    fn rpc_invert_iq_and_enum_wire_casing() {
        let fe = FrontendConfigureParams {
            invert_iq: Some(true),
            fft_window: Some(FftWindow::Blackman),
            spectrum_push: Some(true),
            sfft_encoding: Some(SfftEncoding::U8),
            ..FrontendConfigureParams::default()
        };
        let fe_json = serde_json::to_string(&fe).expect("serialize frontend");
        assert!(fe_json.contains("\"invertIQ\":true"));
        assert!(fe_json.contains("\"fftWindow\":\"blackman\""));
        assert!(fe_json.contains("\"spectrumPush\":true"));
        assert!(fe_json.contains("\"sfftEncoding\":\"u8\""));
        assert_eq!(
            serde_json::from_str::<FrontendConfigureParams>(&fe_json).expect("parse frontend"),
            fe
        );
        let legacy: FrontendConfigureParams =
            serde_json::from_str(r#"{"fftSize":1024}"#).expect("parse legacy frontend");
        assert_eq!(legacy.fft_size, Some(1024));
        assert_eq!(legacy.spectrum_push, None);
        assert_eq!(legacy.sfft_encoding, None);

        let tx_cfg = TxConfigureParams {
            backend: Some(TxBackend::Hackrf),
            mode: Some(TxModMode::SigmfReplay),
            ..TxConfigureParams::default()
        };
        let tx_json = serde_json::to_string(&tx_cfg).expect("serialize tx");
        assert!(tx_json.contains("\"backend\":\"hackrf\""));
        assert!(tx_json.contains("\"mode\":\"SIGMF_REPLAY\""));
        assert_eq!(
            serde_json::from_str::<TxConfigureParams>(&tx_json).expect("parse tx"),
            tx_cfg
        );
    }

    #[test]
    fn rpc_rejects_extreme_overflowing_and_non_finite_numbers() {
        let extreme_invalid = [
            // Non-finite JSON extensions rejected strictly
            r#"{"id":1,"method":"tuner.setFrequency","params":{"freq":Infinity}}"#,
            r#"{"id":1,"method":"tuner.setFrequency","params":{"freq":-Infinity}}"#,
            r#"{"id":1,"method":"fft.setRange","params":{"min":-Infinity,"max":-10}}"#,
            r#"{"id":1,"method":"fft.setRange","params":{"min":-100,"max":NaN}}"#,
            r#"{"id":1,"method":"radio.setBandwidth","params":{"bandwidth":NaN}}"#,
            // Overflowing integer bounds
            r#"{"id":18446744073709551616,"method":"bridge.ping"}"#,
            r#"{"id":-1,"method":"bridge.ping"}"#,
            r#"{"id":1,"method":"rigctl.setEnabled","params":{"enabled":true,"port":65536}}"#,
            r#"{"id":1,"method":"rigctl.setEnabled","params":{"enabled":true,"port":-1}}"#,
            r#"{"id":1,"method":"radio.setDeemphasis","params":{"us":65536}}"#,
            r#"{"id":1,"method":"frontend.configure","params":{"fftSize":-1}}"#,
            r#"{"id":1,"method":"frontend.configure","params":{"fftSize":4294967296}}"#,
            r#"{"id":1,"method":"tx.configure","params":{"cwWpm":65536}}"#,
            r#"{"id":1,"method":"aprs.igate.configure","params":{"passcode":2147483648}}"#,
            r#"{"id":1,"method":"aprs.igate.configure","params":{"passcode":-2147483649}}"#,
            // f64 overflow
            r#"{"id":1,"method":"tuner.setFrequency","params":{"freq":1e309}}"#,
            r#"{"id":1,"method":"vfo.setOffset","params":{"offset":-1e309}}"#,
        ];

        for raw in extreme_invalid {
            assert!(
                serde_json::from_str::<BridgeRpcRequest>(raw).is_err(),
                "expected deserialization error for {raw}"
            );
        }

        // Valid extreme integer boundaries deserialize accurately.
        let max_id: BridgeRpcRequest =
            serde_json::from_str(r#"{"id":18446744073709551615,"method":"bridge.ping"}"#)
                .expect("u64::MAX id");
        assert_eq!(max_id.id, u64::MAX);

        let aprs_min: BridgeRpcRequest = serde_json::from_str(
            r#"{"id":1,"method":"aprs.igate.configure","params":{"passcode":-2147483648}}"#,
        )
        .expect("i32::MIN passcode");
        assert_eq!(
            aprs_min.call,
            BridgeRpcCall::AprsIgateConfigure(AprsIgateConfigureParams {
                passcode: Some(i32::MIN),
                ..AprsIgateConfigureParams::default()
            })
        );

        // Verify f32 overflow behavior on finite f64 JSON numbers (`1e39`).
        let f32_ovf: Result<BridgeRpcRequest, _> =
            serde_json::from_str(r#"{"id":1,"method":"tx.configure","params":{"txGainDb":1e39}}"#);
        match f32_ovf {
            Err(_) => {}
            Ok(req) => {
                if let BridgeRpcCall::TxConfigure(p) = req.call {
                    assert!(
                        p.tx_gain_db.is_some_and(f32::is_infinite),
                        "expected f32 error or infinity, got {:?}",
                        p.tx_gain_db
                    );
                }
            }
        }
    }

    #[test]
    fn rpc_event_and_response_reject_malformed_shapes() {
        for bad_ev in [
            "{}",
            r#"{"event":"decoder.frame"}"#,
            r#"{"data":{}}"#,
            r#"{"event":123,"data":{}}"#,
        ] {
            assert!(
                serde_json::from_str::<BridgeRpcEvent>(bad_ev).is_err(),
                "expected BridgeRpcEvent error for {bad_ev}"
            );
        }

        for bad_resp in [
            "{}",
            r#"{"id":1}"#,
            r#"{"id":1,"ok":"yes"}"#,
            r#"{"id":-1,"ok":true}"#,
            r#"{"id":18446744073709551616,"ok":true}"#,
            r#"{"id":1,"ok":false,"error":123}"#,
        ] {
            assert!(
                serde_json::from_str::<BridgeRpcResponse>(bad_resp).is_err(),
                "expected BridgeRpcResponse error for {bad_resp}"
            );
        }
    }
}
