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

    // APRS iGate
    #[serde(rename = "aprs.igate.getStatus")]
    AprsIgateGetStatus,
    #[serde(rename = "aprs.igate.configure")]
    AprsIgateConfigure(AprsIgateConfigureParams),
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecoderActivateParams {
    pub module: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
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
}
