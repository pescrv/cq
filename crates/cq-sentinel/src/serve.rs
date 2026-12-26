//! `cq-sentinel serve` — `SDRStudio` Bridge WebSocket backend (`SFFT`, `SAUD`, `SMTR`, `SCON`,
//! `SIMG`, RPC dispatch), Thin-Stream framing, `rigctl` TCP server (`:4532`), and
//! `$XDG_RUNTIME_DIR/cq-sentinel/session.json` registration.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cq_decoders::DecoderRegistry;
use cq_dsp::{CwModulator, SpectrumConfig, SpectrumEngine, WindowType};
use cq_engine::{DeviceArbiter, TxPipeline, TxPipelineState};
use cq_hw::{HwError, SdrBackend, SimDevice, TxSafetyInterlock};
use cq_protocol::{
    parse_rigctl_command, AprsIgateStatus, BinaryFrameTag, BridgePingResult, BridgeRemoteState,
    BridgeRpcCall, BridgeRpcEvent, BridgeRpcRequest, BridgeRpcResponse, DecoderStatus,
    DecodersListResult, FftWindow, FrontendConfigureParams, HardwareControlOption,
    HardwareControlSchema, HardwareSourceSchema, ItuRegion, LeasePriority, McpSafetyMode,
    RadioState, RecorderState, ReplayDumpResult, ReplayState, RigctlCommand, RigctlResponse,
    RigctlState, SaudFrame, SconFrame, SfftFrame, SigmfAnnotation, SigmfState, SimgFrame,
    SmtrFrame, ThinStreamBudget, ThinStreamConfig, ThinStreamPacket, TxBackend, TxModMode, TxState,
    VfoSummary,
};
use serde_json::{json, Value};

use crate::cli_ops::open_source;
use crate::input::{resolve_device_uri, DeviceUri};
use crate::mcp::{default_session_path, SessionInfo};
use crate::ws::{self, WsMessage};

/// Normalized IQ component threshold at or above which a sample is counted as clipped.
/// Matches 8-bit `cu8` rail values `0` (`-1.0`) and `255` (`+1.0`).
const CLIP_THRESHOLD: f32 = 0.999;

fn fft_window_to_window_type(window: Option<FftWindow>) -> WindowType {
    match window {
        Some(FftWindow::Rectangular) => WindowType::Rectangular,
        Some(FftWindow::Blackman | FftWindow::Nuttall) => WindowType::BlackmanHarris,
        None => WindowType::Hann,
    }
}

/// Default center frequency in Hz when `serve --freq` is omitted.
pub const DEFAULT_SERVE_FREQ_HZ: u64 = 145_775_000;

/// Default sample rate in Hz when `serve --sample-rate` is omitted.
pub const DEFAULT_SERVE_SAMPLE_RATE_HZ: u32 = 2_048_000;

/// Configuration for `cq-sentinel serve`.
#[derive(Debug, Clone)]
pub struct ServeConfig {
    pub ws_host: String,
    pub ws_port: u16,
    pub rigctl_host: String,
    pub rigctl_port: u16,
    pub enable_rigctl: bool,
    pub thin_stream: bool,
    pub session_path: Option<PathBuf>,
    pub json_ready: bool,
    pub device: Option<String>,
    pub center_freq_hz: Option<u64>,
    pub sample_rate_hz: Option<u32>,
}

/// Handle for triggering deterministic graceful shutdown of [`run_serve_with_shutdown`].
///
/// Wraps a shared [`AtomicBool`] so future OS signal handlers or tests can signal
/// clean teardown without adding external dependencies.
#[derive(Debug, Clone)]
pub struct ServeShutdownHandle {
    flag: Arc<AtomicBool>,
}

impl ServeShutdownHandle {
    /// Create a new un-triggered shutdown handle.
    pub fn new() -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Request graceful shutdown.
    pub fn request_shutdown(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }

    /// Check whether graceful shutdown has been requested.
    pub fn is_requested(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Borrow the underlying shared [`AtomicBool`] shutdown flag.
    pub fn flag(&self) -> &Arc<AtomicBool> {
        &self.flag
    }
}

impl Default for ServeShutdownHandle {
    fn default() -> Self {
        Self::new()
    }
}

/// Shared mutable backend state exposed over WebSocket RPC and `rigctl` TCP.
pub struct ServeState {
    pub started_at: Instant,
    pub ws_port: u16,
    pub clients: usize,
    pub running: bool,
    pub center_freq_hz: f64,
    pub sample_rate_hz: f64,
    pub view_bandwidth: f64,
    pub view_offset: f64,
    pub fft_min: f32,
    pub fft_max: f32,
    pub selected_vfo: String,
    pub vfos: Vec<VfoSummary>,
    pub radio: RadioState,
    pub selected_source: String,
    pub source_params: BTreeMap<String, Value>,
    pub frontend: FrontendConfigureParams,
    pub decoders: Vec<DecoderStatus>,
    pub replay: ReplayState,
    pub sigmf: SigmfState,
    pub last_sigmf: Option<SigmfState>,
    pub sigmf_annotations: Vec<SigmfAnnotation>,
    pub recorder: RecorderState,
    pub rigctl: RigctlState,
    rigctl_clients: usize,
    pub aprs_igate: AprsIgateStatus,
    pub safety_mode: McpSafetyMode,
    pub tx: TxState,
    pub tx_pipeline: TxPipeline,
    pub thin_stream: ThinStreamConfig,
    pub thin_stream_budget: ThinStreamBudget,
    #[cfg_attr(not(test), allow(dead_code))]
    pub thin_stream_window_start: Instant,
    pub audio_streaming: bool,
    pub audio_vfo: Option<String>,
    pub arbiter: DeviceArbiter,
    pub active_lease_id: Option<u64>,
    pub source: Box<dyn SdrBackend>,
    pub last_source_error: Option<String>,
    pub last_vfo_snr_db: f32,
    pub frame_seq: u32,
}

impl ServeState {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(ws_port: u16, rigctl_host: String, rigctl_port: u16, enable_rigctl: bool) -> Self {
        let sim = SimDevice::multi_carrier_preset(
            DEFAULT_SERVE_FREQ_HZ,
            DEFAULT_SERVE_SAMPLE_RATE_HZ,
            cq_hw::DEFAULT_SIM_SEED,
        );
        Self::new_with_source(
            ws_port,
            rigctl_host,
            rigctl_port,
            enable_rigctl,
            Box::new(sim),
            DEFAULT_SERVE_FREQ_HZ,
            DEFAULT_SERVE_SAMPLE_RATE_HZ,
        )
    }

    #[allow(clippy::too_many_lines)]
    pub fn new_with_source(
        ws_port: u16,
        rigctl_host: String,
        rigctl_port: u16,
        enable_rigctl: bool,
        source: Box<dyn SdrBackend>,
        center_freq_hz: u64,
        sample_rate_hz: u32,
    ) -> Self {
        let dev_info = source.info().clone();
        let dev_id = dev_info.id.clone();
        let mut arbiter = DeviceArbiter::new();
        arbiter.register_device(dev_info);
        let active_lease_id = arbiter
            .acquire_lease(
                &dev_id,
                "serve",
                LeasePriority::Ui,
                center_freq_hz,
                sample_rate_hz,
            )
            .ok()
            .map(|(lease, _)| lease.lease_id);

        let decoders = DecoderRegistry
            .all()
            .iter()
            .map(|spec| DecoderStatus {
                instance: spec.id.to_string(),
                module: spec.id.to_string(),
                enabled: false,
            })
            .collect();

        let thin_stream = ThinStreamConfig::default();
        let budget = ThinStreamBudget::new(thin_stream.estimated_bytes_per_sec());

        Self {
            started_at: Instant::now(),
            ws_port,
            clients: 0,
            running: true,
            center_freq_hz: center_freq_hz as f64,
            sample_rate_hz: f64::from(sample_rate_hz),
            view_bandwidth: f64::from(sample_rate_hz),
            view_offset: 0.0,
            fft_min: -110.0,
            fft_max: -10.0,
            selected_vfo: "Radio".to_string(),
            vfos: vec![VfoSummary {
                name: "Radio".to_string(),
                offset: 0.0,
                bandwidth: 12_500.0,
                reference: 0,
            }],
            radio: RadioState {
                available: true,
                instance: Some("Radio".to_string()),
                mode: Some("NFM".to_string()),
                bandwidth: Some(12_500.0),
                squelch_enabled: Some(false),
                squelch_level: Some(-60.0),
                deemphasis_us: Some(50),
                nb_enabled: Some(false),
                fmnr_enabled: Some(false),
                high_pass: Some(false),
            },
            selected_source: dev_id,
            source_params: BTreeMap::new(),
            frontend: FrontendConfigureParams {
                decimation: Some(1),
                dc_blocking: Some(false),
                invert_iq: Some(false),
                fft_size: Some(1024),
                fft_window: Some(FftWindow::Blackman),
                fft_rate: Some(20),
            },
            decoders,
            replay: ReplayState {
                enabled: false,
                seconds: 30,
            },
            sigmf: SigmfState {
                active: false,
                meta_path: None,
                data_path: None,
                samples: None,
            },
            last_sigmf: None,
            sigmf_annotations: Vec::new(),
            recorder: RecorderState { active: false },
            rigctl: RigctlState {
                listening: enable_rigctl,
                client_connected: Some(false),
                host: Some(rigctl_host),
                port: enable_rigctl.then_some(rigctl_port),
            },
            rigctl_clients: 0,
            aprs_igate: AprsIgateStatus {
                enabled: false,
                connected: false,
                host: "rotate.aprs2.net".to_string(),
                port: 14580,
                callsign: String::new(),
                filter: "m/100".to_string(),
                verified_passcode: false,
                forwarded_count: 0,
                dropped_count: 0,
                last_error: String::new(),
                last_frame: String::new(),
            },
            safety_mode: McpSafetyMode::RxOnly,
            tx: TxState {
                available: true,
                armed: false,
                transmitting: false,
                backend: TxBackend::Loopback,
                available_backends: vec![TxBackend::Loopback],
                mode: TxModMode::Cw,
                freq_hz: center_freq_hz as f64,
                sample_rate_hz: f64::from(sample_rate_hz),
                tx_gain_db: 0.0,
                cw_wpm: 20,
                tot_sec: TxSafetyInterlock::DEFAULT_TOT_SECS,
                elapsed_sec: 0.0,
                band_allowed: true,
                samples_emitted: 0,
                loopback_meta_path: None,
                last_error: None,
            },
            tx_pipeline: TxPipeline::new(ItuRegion::ItuR1Es),
            thin_stream,
            thin_stream_budget: budget,
            thin_stream_window_start: Instant::now(),
            audio_streaming: false,
            audio_vfo: Some("Radio".to_string()),
            arbiter,
            active_lease_id,
            source,
            last_source_error: None,
            last_vfo_snr_db: 0.0,
            frame_seq: 0,
        }
    }

    /// Replace the active SDR backend source (primarily for tests or runtime swaps).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn set_source(&mut self, source: Box<dyn SdrBackend>) {
        if let Some(lease_id) = self.active_lease_id.take() {
            let old_id = self.source.info().id.clone();
            self.arbiter.release_lease(&old_id, lease_id);
        }
        let dev_info = source.info().clone();
        let dev_id = dev_info.id.clone();
        self.arbiter.register_device(dev_info);
        self.active_lease_id = self
            .arbiter
            .acquire_lease(
                &dev_id,
                "serve",
                LeasePriority::Ui,
                self.center_freq_hz.max(0.0).round() as u64,
                self.sample_rate_hz.max(1.0).round() as u32,
            )
            .ok()
            .map(|(lease, _)| lease.lease_id);
        self.selected_source = dev_id;
        self.source = source;
        self.last_source_error = None;
        self.last_vfo_snr_db = 0.0;
    }

    /// Record a mid-stream SDR source error or disconnect, fail-safe disarming TX
    /// and stopping active streaming without panicking.
    pub fn record_source_error(&mut self, err: &HwError) {
        let tx_was_active = self.tx.armed || self.tx.transmitting;
        self.running = false;
        self.audio_streaming = false;
        self.last_vfo_snr_db = 0.0;
        self.tx_pipeline.stop(None);
        self.tx.armed = false;
        self.tx.transmitting = false;
        self.tx.elapsed_sec = 0.0;
        let msg = err.to_string();
        if tx_was_active {
            self.tx.last_error = Some(msg.clone());
        }
        self.last_source_error = Some(msg);
    }

    /// Deterministically disarm TX, stop active streaming/recording, and release
    /// any active device lease held by the server. Safe to call multiple times.
    pub fn graceful_teardown(&mut self) {
        self.tx_pipeline.stop(Some(&mut self.arbiter));
        self.tx.armed = false;
        self.tx.transmitting = false;
        self.tx.elapsed_sec = 0.0;
        self.tx.last_error = None;
        self.running = false;
        self.audio_streaming = false;
        self.last_vfo_snr_db = 0.0;
        self.recorder.active = false;
        self.sigmf.active = false;
        self.rigctl.listening = false;
        self.rigctl_clients = 0;
        self.rigctl.client_connected = Some(false);
        if let Some(lease_id) = self.active_lease_id.take() {
            let dev_id = self.source.info().id.clone();
            self.arbiter.release_lease(&dev_id, lease_id);
        }
    }

    fn tx_now_ms(&self) -> u64 {
        self.started_at.elapsed().as_millis() as u64
    }

    pub fn hardware_schema(&self, source_override: Option<&str>) -> HardwareSourceSchema {
        let source = source_override
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.selected_source)
            .to_string();
        let gain_value = self
            .source_params
            .get("gain")
            .cloned()
            .unwrap_or_else(|| json!(20.0));
        let agc_value = self
            .source_params
            .get("agc")
            .cloned()
            .unwrap_or(Value::Bool(false));
        let sample_rate_u64 = self.sample_rate_hz.max(1.0).round() as u64;
        let is_sigmf = source.starts_with("sigmf") || self.sigmf.meta_path.is_some();
        let dev_id = self.source.info().id.clone();
        let mut sample_rates = vec![1_024_000, 2_048_000, 2_400_000];
        if !sample_rates.contains(&sample_rate_u64) {
            sample_rates.push(sample_rate_u64);
            sample_rates.sort_unstable();
        }
        HardwareSourceSchema {
            source: source.clone(),
            running: self.running,
            devices: vec![dev_id.clone()],
            selected_device: dev_id,
            sample_rates,
            sample_rate: sample_rate_u64,
            controls: vec![
                HardwareControlSchema {
                    key: "gain".to_string(),
                    label: "RF Gain".to_string(),
                    control_type: "range".to_string(),
                    value: gain_value,
                    min: Some(0.0),
                    max: Some(49.6),
                    step: Some(0.1),
                    unit: Some("dB".to_string()),
                    disabled: Some(false),
                    requires_stop: Some(false),
                    options: None,
                },
                HardwareControlSchema {
                    key: "agc".to_string(),
                    label: "AGC".to_string(),
                    control_type: "boolean".to_string(),
                    value: agc_value,
                    min: None,
                    max: None,
                    step: None,
                    unit: None,
                    disabled: Some(false),
                    requires_stop: Some(false),
                    options: Some(vec![
                        HardwareControlOption {
                            value: json!(false),
                            label: "Off".to_string(),
                        },
                        HardwareControlOption {
                            value: json!(true),
                            label: "On".to_string(),
                        },
                    ]),
                },
            ],
            is_sigmf: is_sigmf.then_some(true),
            sigmf_meta_path: self.sigmf.meta_path.clone(),
            sigmf_annotations: (!self.sigmf_annotations.is_empty())
                .then(|| self.sigmf_annotations.clone()),
        }
    }

    pub fn snapshot(&self) -> BridgeRemoteState {
        BridgeRemoteState {
            running: self.running,
            center_freq: self.center_freq_hz,
            sample_rate: self.sample_rate_hz,
            view_bandwidth: self.view_bandwidth,
            view_offset: self.view_offset,
            fft_min: self.fft_min,
            fft_max: self.fft_max,
            selected_vfo: self.selected_vfo.clone(),
            sources: vec![self.source.info().id.clone()],
            selected_source: Some(self.selected_source.clone()),
            hardware_schema: Some(self.hardware_schema(None)),
            audio_streaming: Some(self.audio_streaming),
            audio_vfo: self.audio_vfo.clone(),
            vfos: self.vfos.clone(),
            radio: self.radio.clone(),
            decoders: Some(self.decoders.clone()),
            replay: Some(self.replay.clone()),
            sigmf: Some(self.sigmf.clone()),
            last_sigmf: self.last_sigmf.clone(),
            rigctl: Some(self.rigctl.clone()),
            recorder: Some(self.recorder),
            sigmf_annotations: (!self.sigmf_annotations.is_empty())
                .then(|| self.sigmf_annotations.clone()),
            tx: Some(self.tx.clone()),
        }
    }

    /// Generate a real `SFFT` + `SMTR` frame pair from the active SDR source.
    ///
    /// On EOF/timeout/I/O/device error, records structured error state and fails safe
    /// without panicking or poisoning the server mutex.
    pub fn try_sample_sfft_and_smtr(&mut self) -> Result<(SfftFrame, SmtrFrame), HwError> {
        let fft_size = self.thin_stream.fft_bins.clamp(64, 4096) as usize;
        let block = match self.source.read_block(fft_size) {
            Ok(b) => {
                self.last_source_error = None;
                b
            }
            Err(err) => {
                self.record_source_error(&err);
                return Err(err);
            }
        };
        let mut eng = SpectrumEngine::new(SpectrumConfig {
            fft_size,
            window: fft_window_to_window_type(self.frontend.fft_window),
            avg_alpha: 0.0,
            offset_db: 0.0,
        });
        let bins = eng.process_block(&block.samples).to_vec();
        let floor = eng.noise_floor_dbfs();
        let (_, peak_db) = eng.peak_bin();
        let mut peak_mag = 0.0_f32;
        let mut clipped = 0_usize;
        for c in &block.samples {
            if !c.re.is_finite() || !c.im.is_finite() {
                clipped += 1;
                continue;
            }
            if c.re.abs() >= CLIP_THRESHOLD || c.im.abs() >= CLIP_THRESHOLD {
                clipped += 1;
            }
            let mag = c.norm();
            if mag.is_finite() && mag > peak_mag {
                peak_mag = mag;
            }
        }
        let clip_ratio = if block.samples.is_empty() {
            0.0
        } else {
            clipped as f32 / block.samples.len() as f32
        };
        let vfo_snr_db = if peak_db.is_finite() && floor.is_finite() {
            (peak_db - floor).max(0.0)
        } else {
            0.0
        };
        self.last_vfo_snr_db = vfo_snr_db;
        let rms_dbfs = cq_dsp::mean_power_dbfs(&block.samples);
        let sfft = SfftFrame {
            center_freq_hz: self.center_freq_hz,
            sample_rate_hz: self.sample_rate_hz,
            min_db: self.fft_min,
            max_db: self.fft_max,
            bins,
        };
        let smtr = SmtrFrame {
            peak_mag,
            rms_dbfs,
            clip_ratio,
            vfo_snr_db,
        };
        Ok((sfft, smtr))
    }

    /// Generate a silence/test `SAUD` frame, `SCON` sampler, and `SIMG` tile helpers.
    pub fn next_seq(&mut self) -> u32 {
        let seq = self.frame_seq;
        self.frame_seq = self.frame_seq.wrapping_add(1);
        seq
    }

    pub fn build_saud_frame(&mut self, samples: usize) -> SaudFrame {
        let n = samples.clamp(1, 1024);
        SaudFrame {
            sample_rate_hz: 48_000,
            channels: 1,
            frames: n as u16,
            seq: self.next_seq(),
            pcm: vec![0i16; n],
        }
    }

    /// Sample a constellation (`SCON`) frame from the active SDR source without panicking.
    pub fn try_build_scon_frame(&mut self) -> Result<SconFrame, HwError> {
        let block = match self.source.read_block(16) {
            Ok(b) => {
                self.last_source_error = None;
                b
            }
            Err(err) => {
                self.record_source_error(&err);
                return Err(err);
            }
        };
        let points = block
            .samples
            .into_iter()
            .map(|c| cq_protocol::IqPoint { i: c.re, q: c.im })
            .collect();
        Ok(SconFrame {
            snr_db: self.last_vfo_snr_db,
            flags: 0,
            points,
        })
    }

    pub fn build_simg_stub(&mut self) -> SimgFrame {
        SimgFrame {
            width: 8,
            row_index: 0,
            row_count: 1,
            channels: 1,
            flags: SimgFrame::FLAG_FINAL_TILE,
            seq: self.next_seq(),
            timestamp_ms: 0,
            pixels: vec![128u8; 8],
        }
    }

    /// Reset the Thin-Stream accounting window once at least one second has elapsed.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn refresh_thin_stream_window(&mut self) {
        if self.thin_stream_window_start.elapsed() >= Duration::from_secs(1) {
            self.thin_stream_budget.reset_window();
            self.thin_stream_window_start = Instant::now();
        }
    }

    /// Encode a binary frame (optionally wrapped in a Thin-Stream envelope) and account
    /// its byte length against `thin_stream_budget` when `thin_stream` is enabled.
    /// Returns `None` if the raw payload is empty, exceeds `u32::MAX`, or exceeds the
    /// remaining budget.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn encode_frame_with_budget(
        &mut self,
        tag: BinaryFrameTag,
        seq: u32,
        raw: Vec<u8>,
        thin_stream: bool,
    ) -> Option<Vec<u8>> {
        encode_frame_with_budget_state(
            &mut self.thin_stream_budget,
            &mut self.thin_stream_window_start,
            tag,
            seq,
            raw,
            thin_stream,
        )
    }
}

fn encode_frame_with_budget_state(
    budget: &mut ThinStreamBudget,
    window_start: &mut Instant,
    tag: BinaryFrameTag,
    seq: u32,
    raw: Vec<u8>,
    thin_stream: bool,
) -> Option<Vec<u8>> {
    if raw.is_empty() {
        return None;
    }
    let frame = if thin_stream {
        ThinStreamPacket::new(tag, seq, raw).ok()?.encode()
    } else {
        raw
    };
    if thin_stream {
        if window_start.elapsed() >= Duration::from_secs(1) {
            budget.reset_window();
            *window_start = Instant::now();
        }
        let Ok(len) = u32::try_from(frame.len()) else {
            budget.dropped_frames = budget.dropped_frames.saturating_add(1);
            return None;
        };
        if !budget.try_consume(len) {
            return None;
        }
    }
    Some(frame)
}

/// Per-client Thin-Stream rate limiter so one noisy or stalled client cannot
/// exhaust the byte budget for healthy WebSocket peers.
struct ClientThinStream {
    budget: ThinStreamBudget,
    window_start: Instant,
}

impl ClientThinStream {
    fn new(max_bytes_per_sec: u32) -> Self {
        Self {
            budget: ThinStreamBudget::new(max_bytes_per_sec),
            window_start: Instant::now(),
        }
    }

    fn sync_limit(&mut self, limit_bytes_per_sec: u32) {
        if self.budget.limit_bytes_per_sec != limit_bytes_per_sec {
            self.budget.limit_bytes_per_sec = limit_bytes_per_sec;
        }
    }

    fn encode_frame(
        &mut self,
        tag: BinaryFrameTag,
        seq: u32,
        raw: Vec<u8>,
        thin_stream: bool,
    ) -> Option<Vec<u8>> {
        encode_frame_with_budget_state(
            &mut self.budget,
            &mut self.window_start,
            tag,
            seq,
            raw,
            thin_stream,
        )
    }
}

fn source_error_kind(err: &HwError) -> &'static str {
    match err {
        HwError::EndOfStream => "eof",
        HwError::Io(msg) => {
            let lower = msg.to_ascii_lowercase();
            if lower.contains("timed out")
                || lower.contains("timeout")
                || lower.contains("would block")
            {
                "timeout"
            } else {
                "io_error"
            }
        }
        HwError::Unavailable(_) => "unavailable",
        HwError::DeviceError(_) => "device_error",
        HwError::Protocol(_) => "protocol_error",
        HwError::InvalidSigMf(_) => "invalid_sigmf",
        HwError::InvalidSampleRate(_) => "invalid_sample_rate",
        HwError::TxOutOfBand { .. }
        | HwError::TxTimeoutExceeded { .. }
        | HwError::DeadmanExpired { .. } => "tx_interlock",
    }
}

fn source_error_event(err: &HwError) -> BridgeRpcEvent {
    BridgeRpcEvent {
        event: "source.error".to_string(),
        data: json!({
            "kind": source_error_kind(err),
            "message": err.to_string(),
            "running": false,
        }),
    }
}

/// Upper bound for Bridge RPC frequency parameters (1 THz, safely fits in `u64`).
const MAX_RPC_FREQ_HZ: f64 = 1_000_000_000_000.0;

/// Upper bound for Bridge RPC sample rate parameters (`u32::MAX`).
const MAX_RPC_SAMPLE_RATE_HZ: f64 = u32::MAX as f64;

/// Read timeout enforced during the initial WebSocket HTTP upgrade handshake.
const WS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// Write timeout enforced on WebSocket client sockets so stalled readers cannot wedge threads.
const WS_WRITE_TIMEOUT: Duration = Duration::from_secs(2);

/// Write timeout enforced on `rigctl` client sockets so stalled readers cannot wedge threads.
const RIGCTL_WRITE_TIMEOUT: Duration = Duration::from_secs(2);

/// Maximum accepted inbound WebSocket text payload size for JSON-RPC requests (256 KiB).
const MAX_WS_TEXT_PAYLOAD_BYTES: usize = 256 * 1024;

const MAX_CW_LOOPBACK_SAMPLES: usize = 12_000 * 30;
const CW_LOOPBACK_SAMPLE_RATE_HZ: f32 = 12_000.0;

fn parse_rpc_freq_u64(freq: f64) -> Option<u64> {
    if freq.is_finite() && (0.0..=MAX_RPC_FREQ_HZ).contains(&freq) {
        Some(freq.round() as u64)
    } else {
        None
    }
}

fn validate_rpc_sample_rate(val: &Value) -> Result<f64, &'static str> {
    let Some(sr) = val.as_f64() else {
        return Err("sample rate must be a positive finite number");
    };
    if !(sr.is_finite() && sr > 0.0 && sr <= MAX_RPC_SAMPLE_RATE_HZ) {
        return Err("sample rate must be finite and in (0, u32::MAX]");
    }
    Ok(sr)
}

fn check_tx_loopback_ready(state: &mut ServeState) -> Result<(), &'static str> {
    let Some(freq_u64) = parse_rpc_freq_u64(state.tx.freq_hz) else {
        state.tx.band_allowed = false;
        let msg = "TX frequency must be finite and non-negative";
        state.tx.last_error = Some(msg.to_string());
        return Err(msg);
    };
    let allowed = state
        .tx_pipeline
        .interlock()
        .validate_tx_frequency(freq_u64)
        .is_ok();
    state.tx.band_allowed = allowed;
    if state.tx.backend != TxBackend::Loopback {
        let msg = "only loopback TX backend is allowed";
        state.tx.last_error = Some(msg.to_string());
        return Err(msg);
    }
    if !state.tx.armed {
        let msg = "TX is not armed";
        state.tx.last_error = Some(msg.to_string());
        return Err(msg);
    }
    if !allowed {
        let msg = "TX frequency outside legal ITU band";
        state.tx.last_error = Some(msg.to_string());
        return Err(msg);
    }
    if state.safety_mode == McpSafetyMode::RxOnly {
        let msg = "TX blocked: server is running in RX-only safety mode";
        state.tx.last_error = Some(msg.to_string());
        return Err(msg);
    }
    Ok(())
}

/// Dispatch a parsed `BridgeRpcRequest` against shared `ServeState`.
///
/// Exhaustively matches all 41 `BridgeRpcCall` variants (no catch-all arm).
#[allow(clippy::too_many_lines)]
pub fn handle_bridge_rpc(state: &mut ServeState, req: BridgeRpcRequest) -> BridgeRpcResponse {
    let id = Some(req.id);
    match req.call {
        BridgeRpcCall::BridgePing => BridgeRpcResponse::success(
            id,
            BridgePingResult {
                pong: true,
                clients: state.clients,
                uptime_ms: state.started_at.elapsed().as_millis() as u64,
                port: state.ws_port,
            },
        )
        .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string())),
        BridgeRpcCall::EngineGetState => BridgeRpcResponse::success(id, state.snapshot())
            .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string())),
        BridgeRpcCall::TunerSetFrequency(p) => {
            let Some(freq_u64) = parse_rpc_freq_u64(p.freq) else {
                return BridgeRpcResponse::failure(
                    id,
                    "frequency must be finite and in 0..=1_000_000_000_000 Hz",
                );
            };
            if let Err(err) = state.source.tune(freq_u64) {
                state.record_source_error(&err);
                return BridgeRpcResponse::failure(id, format!("source tune failed: {err}"));
            }
            state.center_freq_hz = p.freq;
            state.last_source_error = None;
            BridgeRpcResponse::success(id, json!({ "centerFreq": state.center_freq_hz }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::SourceSelect(p) => {
            if !p.name.trim().is_empty() {
                state.selected_source = p.name;
            }
            BridgeRpcResponse::success(id, json!({ "selected": state.selected_source }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::SourceStart => {
            state.running = true;
            state.last_source_error = None;
            BridgeRpcResponse::success(id, json!({ "running": true }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::SourceStop => {
            state.running = false;
            BridgeRpcResponse::success(id, json!({ "running": false }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::SourceGetSchema(p) => {
            BridgeRpcResponse::success(id, state.hardware_schema(p.source.as_deref()))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::SourceSetParams(p) => {
            let mut staged: Vec<(String, Value)> = Vec::new();
            let mut new_sample_rate: Option<f64> = None;

            let mut collect = |key: &str, val: Value| -> Result<(), &'static str> {
                if key == "sample_rate" || key == "sampleRate" {
                    let sr = validate_rpc_sample_rate(&val)?;
                    new_sample_rate = Some(sr);
                }
                staged.push((key.to_string(), val));
                Ok(())
            };

            if let Some(key) = p.key.as_deref() {
                if let Some(val) = p.value {
                    if let Err(msg) = collect(key, val) {
                        return BridgeRpcResponse::failure(id, msg);
                    }
                }
            }
            if let Some(Value::Object(map)) = p.params {
                for (k, v) in map {
                    if let Err(msg) = collect(&k, v) {
                        return BridgeRpcResponse::failure(id, msg);
                    }
                }
            }
            if let Some(sr) = new_sample_rate {
                let sr_u32 = sr.round() as u32;
                if let Err(err) = state.source.set_sample_rate(sr_u32) {
                    state.record_source_error(&err);
                    return BridgeRpcResponse::failure(
                        id,
                        format!("source set_sample_rate failed: {err}"),
                    );
                }
                state.sample_rate_hz = sr;
                state.view_bandwidth = sr;
                state.last_source_error = None;
            }
            for (k, v) in staged {
                state.source_params.insert(k, v);
            }
            let schema = state.hardware_schema(p.source.as_deref());
            BridgeRpcResponse::success(
                id,
                json!({
                    "source": schema.source,
                    "params": state.source_params,
                    "schema": schema,
                }),
            )
            .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::SourceRefreshDevices(p) => {
            BridgeRpcResponse::success(id, state.hardware_schema(p.source.as_deref()))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::AudioConfigure(p) => {
            state.audio_streaming = p.enabled;
            state.audio_vfo = p.vfo;
            BridgeRpcResponse::success(id, json!({ "enabled": state.audio_streaming }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::FrontendConfigure(p) => {
            if let Some(d) = p.decimation {
                state.frontend.decimation = Some(d.max(1));
            }
            if let Some(dc) = p.dc_blocking {
                state.frontend.dc_blocking = Some(dc);
            }
            if let Some(inv) = p.invert_iq {
                state.frontend.invert_iq = Some(inv);
            }
            if let Some(sz) = p.fft_size {
                let clamped = sz.clamp(64, 4096);
                state.frontend.fft_size = Some(clamped);
                state.thin_stream.fft_bins = clamped as u16;
            }
            if let Some(win) = p.fft_window {
                state.frontend.fft_window = Some(win);
            }
            if let Some(rate) = p.fft_rate {
                state.frontend.fft_rate = Some(rate.clamp(1, 120));
            }
            BridgeRpcResponse::success(id, state.frontend.clone())
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::ReplayConfigure(p) => {
            if let Some(en) = p.enabled {
                state.replay.enabled = en;
            }
            if let Some(s) = p.seconds {
                state.replay.seconds = s;
            }
            BridgeRpcResponse::success(id, state.replay.clone())
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::ReplayDumpLast(p) => {
            let seconds = p.seconds.unwrap_or(state.replay.seconds).max(1);
            let samples =
                (state.sample_rate_hz.max(1.0).round() as u64).saturating_mul(u64::from(seconds));
            let stem = format!("cq-replay-{seconds}s");
            let meta_path = std::env::temp_dir()
                .join(format!("{stem}.sigmf-meta"))
                .display()
                .to_string();
            let data_path = std::env::temp_dir()
                .join(format!("{stem}.sigmf-data"))
                .display()
                .to_string();
            let dump = ReplayDumpResult {
                meta_path: meta_path.clone(),
                data_path: data_path.clone(),
                samples,
                duration_sec: f64::from(seconds),
            };
            state.last_sigmf = Some(SigmfState {
                active: false,
                meta_path: Some(meta_path),
                data_path: Some(data_path),
                samples: Some(samples),
            });
            BridgeRpcResponse::success(id, dump)
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::SigmfStart => {
            state.sigmf.active = true;
            BridgeRpcResponse::success(id, state.sigmf.clone())
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::SigmfStop => {
            state.sigmf.active = false;
            if state.sigmf.meta_path.is_some() {
                state.last_sigmf = Some(state.sigmf.clone());
            }
            BridgeRpcResponse::success(id, state.sigmf.clone())
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::SigmfLoad(p) => {
            let trimmed = p.path.trim();
            if trimmed.is_empty() {
                return BridgeRpcResponse::failure(id, "SigMF path must not be empty");
            }
            if trimmed.contains('\0') {
                return BridgeRpcResponse::failure(id, "SigMF path must not contain NUL bytes");
            }
            let data_path = if let Some(stem) = trimmed.strip_suffix(".sigmf-meta") {
                format!("{stem}.sigmf-data")
            } else if trimmed.ends_with(".sigmf-data") {
                trimmed.to_string()
            } else {
                format!("{trimmed}.sigmf-data")
            };
            state.sigmf = SigmfState {
                active: p.auto_start.unwrap_or(false),
                meta_path: Some(trimmed.to_string()),
                data_path: Some(data_path),
                samples: Some(0),
            };
            BridgeRpcResponse::success(id, state.sigmf.clone())
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::TxGetStatus => BridgeRpcResponse::success(id, state.tx.clone())
            .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string())),
        BridgeRpcCall::TxConfigure(p) => {
            let validated_freq = if let Some(freq) = p.freq_hz {
                let Some(freq_u64) = parse_rpc_freq_u64(freq) else {
                    return BridgeRpcResponse::failure(
                        id,
                        "TX frequency must be finite and in 0..=1_000_000_000_000 Hz",
                    );
                };
                Some((freq, freq_u64))
            } else {
                None
            };
            if let Some(gain) = p.tx_gain_db {
                if !gain.is_finite() {
                    return BridgeRpcResponse::failure(id, "TX gain must be finite");
                }
            }
            if let Some((freq, freq_u64)) = validated_freq {
                state.tx.freq_hz = freq;
                let allowed = state
                    .tx_pipeline
                    .interlock()
                    .validate_tx_frequency(freq_u64)
                    .is_ok();
                state.tx.band_allowed = allowed;
                if !allowed {
                    state.tx_pipeline.stop(None);
                    state.tx.armed = false;
                    state.tx.transmitting = false;
                }
            }
            if let Some(mode) = p.mode {
                state.tx.mode = mode;
            }
            if let Some(gain) = p.tx_gain_db {
                state.tx.tx_gain_db = gain;
            }
            if let Some(wpm) = p.cw_wpm {
                state.tx.cw_wpm = wpm;
            }
            if let Some(tot) = p.tot_sec {
                state.tx.tot_sec = tot;
            }
            if let Some(replay_path) = p.replay_path {
                state.tx.loopback_meta_path = Some(replay_path);
            }
            // Keep loopback backend enforced for safety in sim mode.
            state.tx.backend = TxBackend::Loopback;
            BridgeRpcResponse::success(id, state.tx.clone())
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::TxSetArmed(p) => {
            let Some(freq_u64) = parse_rpc_freq_u64(state.tx.freq_hz) else {
                state.tx_pipeline.stop(None);
                state.tx.band_allowed = false;
                state.tx.armed = false;
                state.tx.transmitting = false;
                let msg = "TX frequency must be finite and non-negative";
                state.tx.last_error = Some(msg.to_string());
                return BridgeRpcResponse::failure(id, msg);
            };
            let allowed = state
                .tx_pipeline
                .interlock()
                .validate_tx_frequency(freq_u64)
                .is_ok();
            state.tx.band_allowed = allowed;
            if p.armed {
                if !allowed || state.tx_pipeline.arm(freq_u64).is_err() {
                    state.tx_pipeline.stop(None);
                    state.tx.armed = false;
                    state.tx.transmitting = false;
                    let msg = "TX frequency outside legal ITU band";
                    state.tx.last_error = Some(msg.to_string());
                    return BridgeRpcResponse::failure(id, msg);
                }
                state.tx.armed = true;
            } else {
                state.tx_pipeline.stop(None);
                state.tx.armed = false;
                state.tx.transmitting = false;
                state.tx.elapsed_sec = 0.0;
            }
            state.tx.last_error = None;
            BridgeRpcResponse::success(id, state.tx.clone())
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::TxSetPtt(p) => {
            if !p.ptt {
                state.tx_pipeline.stop(None);
                if state.tx.armed {
                    let _ = state.tx_pipeline.arm(state.tx.freq_hz.round() as u64);
                }
                state.tx.transmitting = false;
                state.tx.elapsed_sec = 0.0;
                state.tx.last_error = None;
                return BridgeRpcResponse::success(id, state.tx.clone())
                    .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()));
            }
            if let Err(msg) = check_tx_loopback_ready(state) {
                return BridgeRpcResponse::failure(id, msg);
            }
            let freq_u64 = state.tx.freq_hz.round() as u64;
            let now_ms = state.tx_now_ms();
            let res = match state.tx_pipeline.state() {
                TxPipelineState::Transmitting { .. } => state.tx_pipeline.heartbeat(now_ms),
                TxPipelineState::Armed { .. } => state.tx_pipeline.start_tx(now_ms, None),
                TxPipelineState::Disarmed | TxPipelineState::Aborted => state
                    .tx_pipeline
                    .arm(freq_u64)
                    .and_then(|()| state.tx_pipeline.start_tx(now_ms, None)),
            };
            if let Err(err) = res {
                let msg = err.to_string();
                state.tx.transmitting = false;
                if matches!(state.tx_pipeline.state(), TxPipelineState::Aborted) {
                    state.tx.armed = false;
                }
                state.tx.last_error = Some(msg.clone());
                return BridgeRpcResponse::failure(id, msg);
            }
            state.tx.transmitting = true;
            state.tx.last_error = None;
            BridgeRpcResponse::success(id, state.tx.clone())
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::TxSendCw(p) => {
            let trimmed = p.text.trim();
            if trimmed.is_empty() {
                let msg = "CW text must not be empty";
                state.tx.last_error = Some(msg.to_string());
                return BridgeRpcResponse::failure(id, msg);
            }
            if let Err(msg) = check_tx_loopback_ready(state) {
                return BridgeRpcResponse::failure(id, msg);
            }
            let freq_u64 = state.tx.freq_hz.round() as u64;
            let now_ms = state.tx_now_ms();
            let was_transmitting = matches!(
                state.tx_pipeline.state(),
                TxPipelineState::Transmitting { .. }
            );
            if !was_transmitting {
                if matches!(state.tx_pipeline.state(), TxPipelineState::Aborted) {
                    let msg = state
                        .tx_pipeline
                        .abort_reason()
                        .unwrap_or("TX safety interlock aborted")
                        .to_string();
                    state.tx.transmitting = false;
                    state.tx.armed = false;
                    state.tx.last_error = Some(msg.clone());
                    return BridgeRpcResponse::failure(id, msg);
                }
                if !matches!(state.tx_pipeline.state(), TxPipelineState::Armed { .. }) {
                    if let Err(err) = state.tx_pipeline.arm(freq_u64) {
                        let msg = err.to_string();
                        state.tx.last_error = Some(msg.clone());
                        return BridgeRpcResponse::failure(id, msg);
                    }
                }
                if let Err(err) = state.tx_pipeline.start_tx(now_ms, None) {
                    let msg = err.to_string();
                    state.tx.last_error = Some(msg.clone());
                    return BridgeRpcResponse::failure(id, msg);
                }
            }
            let wpm = f32::from(state.tx.cw_wpm.max(1));
            let mut cw = CwModulator::standard(CW_LOOPBACK_SAMPLE_RATE_HZ, wpm);
            let sample_len = cw
                .morse_sample_len(trimmed)
                .clamp(1, MAX_CW_LOOPBACK_SAMPLES);
            #[allow(clippy::default_trait_access)]
            let mut iq = std::iter::repeat_n(Default::default(), sample_len).collect::<Vec<_>>();
            let generated = state
                .tx_pipeline
                .generate_cw_loopback(now_ms, &mut cw, trimmed, &mut iq);
            if !was_transmitting {
                state.tx_pipeline.stop(None);
                let _ = state.tx_pipeline.arm(freq_u64);
            }
            let written = match generated {
                Ok(n) => n,
                Err(err) => {
                    let msg = err.to_string();
                    if matches!(state.tx_pipeline.state(), TxPipelineState::Aborted) {
                        state.tx.transmitting = false;
                        state.tx.armed = false;
                    }
                    state.tx.last_error = Some(msg.clone());
                    return BridgeRpcResponse::failure(id, msg);
                }
            };
            state.tx.samples_emitted = state.tx.samples_emitted.saturating_add(written as u64);
            state.tx.last_error = None;
            BridgeRpcResponse::success(
                id,
                json!({
                    "queued": true,
                    "text": trimmed,
                    "backend": state.tx.backend,
                    "samplesEmitted": state.tx.samples_emitted,
                    "generatedSamples": written,
                    "sampleRateHz": CW_LOOPBACK_SAMPLE_RATE_HZ,
                    "cwWpm": state.tx.cw_wpm,
                }),
            )
            .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::RigctlGetStatus => BridgeRpcResponse::success(id, state.rigctl.clone())
            .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string())),
        BridgeRpcCall::RigctlSetEnabled(p) => {
            state.rigctl.listening = p.enabled;
            if let Some(host) = p.host {
                state.rigctl.host = Some(host);
            }
            if let Some(port) = p.port {
                state.rigctl.port = Some(port);
            } else if !p.enabled {
                state.rigctl.port = None;
            }
            BridgeRpcResponse::success(id, state.rigctl.clone())
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::VfoCreate(p) => {
            if p.name.trim().is_empty() {
                return BridgeRpcResponse::failure(id, "VFO name must not be empty");
            }
            let offset = p.offset.unwrap_or(0.0);
            if !offset.is_finite() {
                return BridgeRpcResponse::failure(id, "VFO offset must be finite");
            }
            let bandwidth = p.bandwidth.unwrap_or(12_500.0);
            if !(bandwidth.is_finite() && bandwidth > 0.0) {
                return BridgeRpcResponse::failure(id, "VFO bandwidth must be finite and positive");
            }
            state.vfos.push(VfoSummary {
                name: p.name.clone(),
                offset,
                bandwidth,
                reference: 0,
            });
            BridgeRpcResponse::success(id, json!({ "name": p.name }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::VfoRemove(p) => {
            state.vfos.retain(|v| v.name != p.name);
            BridgeRpcResponse::success(id, json!({ "removed": p.name }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::VfoSelect(p) => {
            if let Some(name) = p.vfo.or(p.name) {
                state.selected_vfo = name;
            }
            BridgeRpcResponse::success(id, json!({ "selected": state.selected_vfo }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::VfoSetOffset(p) => {
            if !p.offset.is_finite() {
                return BridgeRpcResponse::failure(id, "VFO offset must be finite");
            }
            let target = p.vfo.unwrap_or_else(|| state.selected_vfo.clone());
            let Some(vfo) = state.vfos.iter_mut().find(|v| v.name == target) else {
                return BridgeRpcResponse::failure(id, format!("unknown VFO: {target}"));
            };
            vfo.offset = p.offset;
            let updated = vfo.clone();
            BridgeRpcResponse::success(id, updated)
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::VfoSetBandwidth(p) => {
            if !(p.bandwidth.is_finite() && p.bandwidth > 0.0) {
                return BridgeRpcResponse::failure(id, "VFO bandwidth must be positive");
            }
            let target = p.vfo.unwrap_or_else(|| state.selected_vfo.clone());
            let Some(vfo) = state.vfos.iter_mut().find(|v| v.name == target) else {
                return BridgeRpcResponse::failure(id, format!("unknown VFO: {target}"));
            };
            vfo.bandwidth = p.bandwidth;
            let updated = vfo.clone();
            BridgeRpcResponse::success(id, updated)
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::RadioSetMode(p) => {
            state.radio.mode = Some(p.mode.clone());
            BridgeRpcResponse::success(id, json!({ "mode": p.mode }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::RadioSetBandwidth(p) => {
            if !(p.bandwidth.is_finite() && p.bandwidth > 0.0) {
                return BridgeRpcResponse::failure(
                    id,
                    "radio bandwidth must be finite and positive",
                );
            }
            state.radio.bandwidth = Some(p.bandwidth);
            BridgeRpcResponse::success(id, json!({ "bandwidth": p.bandwidth }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::RadioSetSquelch(p) => {
            if let Some(lv) = p.level {
                if !lv.is_finite() {
                    return BridgeRpcResponse::failure(id, "squelch level must be finite");
                }
            }
            if let Some(en) = p.enabled {
                state.radio.squelch_enabled = Some(en);
            }
            if let Some(lv) = p.level {
                state.radio.squelch_level = Some(lv);
            }
            BridgeRpcResponse::success(id, state.radio.clone())
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::RadioSetDeemphasis(p) => {
            state.radio.deemphasis_us = Some(p.us);
            if let Some(name) = p.radio_name {
                state.radio.instance = Some(name);
            }
            BridgeRpcResponse::success(id, state.radio.clone())
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::RadioSetDsp(p) => {
            if let Some(nb) = p.nb_enabled {
                state.radio.nb_enabled = Some(nb);
            }
            if let Some(fmnr) = p.fmnr_enabled {
                state.radio.fmnr_enabled = Some(fmnr);
            }
            if let Some(hp) = p.high_pass {
                state.radio.high_pass = Some(hp);
            }
            if let Some(name) = p.radio_name {
                state.radio.instance = Some(name);
            }
            BridgeRpcResponse::success(id, state.radio.clone())
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::RecorderStart(_) => {
            state.recorder.active = true;
            BridgeRpcResponse::success(id, state.recorder)
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::RecorderStop(_) => {
            state.recorder.active = false;
            BridgeRpcResponse::success(id, state.recorder)
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::FftSetRange(p) => {
            if !(p.min.is_finite() && p.max.is_finite() && p.min < p.max) {
                return BridgeRpcResponse::failure(id, "FFT range requires finite min < max");
            }
            state.fft_min = p.min;
            state.fft_max = p.max;
            BridgeRpcResponse::success(id, json!({ "min": p.min, "max": p.max }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::DecodersList => BridgeRpcResponse::success(
            id,
            DecodersListResult {
                decoders: state.decoders.clone(),
            },
        )
        .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string())),
        BridgeRpcCall::DecodersSetEnabled(p) => {
            if let Some(d) = state.decoders.iter_mut().find(|d| d.instance == p.instance) {
                d.enabled = p.enabled;
            }
            BridgeRpcResponse::success(id, json!({ "instance": p.instance, "enabled": p.enabled }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::DecodersActivate(p) => {
            let enabled = p.enabled.unwrap_or(true);
            if let Some(d) = state.decoders.iter_mut().find(|d| d.module == p.module) {
                d.enabled = enabled;
            }
            BridgeRpcResponse::success(id, json!({ "module": p.module, "enabled": enabled }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::AprsIgateGetStatus => {
            BridgeRpcResponse::success(id, state.aprs_igate.clone())
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::AprsIgateConfigure(p) => {
            if p.port == Some(0) {
                return BridgeRpcResponse::failure(id, "APRS IGate port must be in 1..=65535");
            }
            if let Some(en) = p.enabled {
                state.aprs_igate.enabled = en;
            }
            if let Some(host) = p.host {
                state.aprs_igate.host = host;
            }
            if let Some(port) = p.port {
                state.aprs_igate.port = port;
            }
            if let Some(call) = p.callsign {
                state.aprs_igate.callsign = call;
            }
            if let Some(passcode) = p.passcode {
                state.aprs_igate.verified_passcode = passcode > 0;
            }
            if let Some(filter) = p.filter {
                state.aprs_igate.filter = filter;
            }
            BridgeRpcResponse::success(id, state.aprs_igate.clone())
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
    }
}

/// Frequency range advertised by `\dump_state` and enforced by `rigctl` `F`/`\set_freq`.
const RIGCTL_MIN_FREQ_HZ: u64 = 100_000;
const RIGCTL_MAX_FREQ_HZ: u64 = 6_000_000_000;

/// Maximum accepted `rigctl` TCP command line length before disconnecting.
const MAX_RIGCTL_LINE_BYTES: usize = 4096;

/// Process a single `rigctl` command line against shared `ServeState`.
/// Returns `(wire_response, should_close)`.
#[allow(clippy::too_many_lines)]
pub fn handle_rigctl_line(state: &mut ServeState, line: &str) -> (String, bool) {
    if line.trim().is_empty() {
        return (String::new(), false);
    }
    let Ok(cmd) = parse_rigctl_command(line) else {
        return (RigctlResponse::Report(-1).format_wire(), false);
    };
    match cmd {
        RigctlCommand::GetFreq => (
            RigctlResponse::Frequency(state.center_freq_hz.round() as u64).format_wire(),
            false,
        ),
        RigctlCommand::SetFreq(hz) => {
            if !(RIGCTL_MIN_FREQ_HZ..=RIGCTL_MAX_FREQ_HZ).contains(&hz) {
                return (RigctlResponse::Report(-1).format_wire(), false);
            }
            if let Err(err) = state.source.tune(hz) {
                state.record_source_error(&err);
                return (RigctlResponse::Report(-1).format_wire(), false);
            }
            state.center_freq_hz = hz as f64;
            state.last_source_error = None;
            (RigctlResponse::Report(0).format_wire(), false)
        }
        RigctlCommand::GetMode => {
            let mode = state.radio.mode.clone().unwrap_or_else(|| "FM".to_string());
            let pb = state.radio.bandwidth.unwrap_or(12_500.0).round() as i32;
            (
                RigctlResponse::Mode {
                    mode,
                    passband_hz: pb,
                }
                .format_wire(),
                false,
            )
        }
        RigctlCommand::SetMode { mode, passband_hz } => {
            if mode.trim().is_empty() {
                return (RigctlResponse::Report(-1).format_wire(), false);
            }
            state.radio.mode = Some(mode);
            if passband_hz > 0 {
                state.radio.bandwidth = Some(passband_hz as f32);
            }
            (RigctlResponse::Report(0).format_wire(), false)
        }
        RigctlCommand::QueryModes => (
            RigctlResponse::ModesList("FM WFM AM SAM USB LSB CW".to_string()).format_wire(),
            false,
        ),
        RigctlCommand::GetVfo => (
            RigctlResponse::Vfo(state.selected_vfo.clone()).format_wire(),
            false,
        ),
        RigctlCommand::SetVfo(name) => {
            if name.trim().is_empty() {
                return (RigctlResponse::Report(-1).format_wire(), false);
            }
            state.selected_vfo = name;
            (RigctlResponse::Report(0).format_wire(), false)
        }
        RigctlCommand::QueryVfos => (RigctlResponse::Vfo("VFOA".to_string()).format_wire(), false),
        RigctlCommand::ChkVfo => (RigctlResponse::ChkVfo(false).format_wire(), false),
        RigctlCommand::GetSplitVfo => (
            RigctlResponse::SplitVfo {
                split: false,
                tx_vfo: "VFOA".to_string(),
            }
            .format_wire(),
            false,
        ),
        RigctlCommand::SetSplitVfo { .. } => (RigctlResponse::Report(0).format_wire(), false),
        RigctlCommand::GetLevel(name) => {
            let val = match name.to_ascii_uppercase().as_str() {
                "STRENGTH" => -45.0,
                "SQL" => f64::from(state.radio.squelch_level.unwrap_or(-60.0)),
                _ => 0.0,
            };
            (RigctlResponse::Level(val).format_wire(), false)
        }
        RigctlCommand::SetLevel { name, value } => {
            if !value.is_finite() || !(value as f32).is_finite() {
                return (RigctlResponse::Report(-1).format_wire(), false);
            }
            if name.eq_ignore_ascii_case("SQL") {
                state.radio.squelch_level = Some(value as f32);
            }
            (RigctlResponse::Report(0).format_wire(), false)
        }
        RigctlCommand::GetPowerStat => (
            RigctlResponse::PowerStat(u8::from(state.running)).format_wire(),
            false,
        ),
        RigctlCommand::DumpState => (
            RigctlResponse::Raw(
                "1\n2\n0\n100000 6000000000 0x1ff -1 -1 0x1 0x1\n0 0 0 0 0 0 0\n".to_string(),
            )
            .format_wire(),
            false,
        ),
        RigctlCommand::Aos => {
            state.recorder.active = true;
            (RigctlResponse::Report(0).format_wire(), false)
        }
        RigctlCommand::Los => {
            state.recorder.active = false;
            (RigctlResponse::Report(0).format_wire(), false)
        }
        RigctlCommand::Start => {
            state.running = true;
            state.last_source_error = None;
            (RigctlResponse::Report(0).format_wire(), false)
        }
        RigctlCommand::Stop => {
            state.running = false;
            (RigctlResponse::Report(0).format_wire(), false)
        }
        RigctlCommand::Quit => (String::new(), true),
    }
}

struct WsClientGuard<'a> {
    state: &'a Arc<Mutex<ServeState>>,
}

impl Drop for WsClientGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut st) = self.state.lock() {
            st.clients = st.clients.saturating_sub(1);
        }
    }
}

struct RigctlClientGuard<'a> {
    state: &'a Arc<Mutex<ServeState>>,
}

impl Drop for RigctlClientGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut st) = self.state.lock() {
            st.rigctl_clients = st.rigctl_clients.saturating_sub(1);
            st.rigctl.client_connected = Some(st.rigctl_clients > 0);
        }
    }
}

fn format_socket_addr(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn handle_ws_text(
    state: &Arc<Mutex<ServeState>>,
    text: &str,
) -> Result<(BridgeRpcResponse, bool), BridgeRpcResponse> {
    if text.len() > MAX_WS_TEXT_PAYLOAD_BYTES {
        return Err(BridgeRpcResponse::failure(
            None,
            format!("WebSocket text payload exceeds {MAX_WS_TEXT_PAYLOAD_BYTES}-byte limit"),
        ));
    }
    let req: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(err) => {
            return Ok((
                BridgeRpcResponse::failure(None, format!("invalid JSON: {err}")),
                false,
            ));
        }
    };
    let fallback_id = req.get("id").and_then(Value::as_u64);
    let parsed: Result<BridgeRpcRequest, _> = serde_json::from_value(req);
    if let Ok(rpc) = parsed {
        let wants_frames = matches!(rpc.call, BridgeRpcCall::SourceStart);
        let Ok(mut st) = state.lock() else {
            return Ok((
                BridgeRpcResponse::failure(fallback_id, "internal server state lock poisoned"),
                false,
            ));
        };
        let resp = handle_bridge_rpc(&mut st, rpc);
        Ok((resp, wants_frames))
    } else {
        Ok((
            BridgeRpcResponse::failure(fallback_id, "unknown or invalid RPC method"),
            false,
        ))
    }
}

fn handle_ws_client(stream: TcpStream, state: &Arc<Mutex<ServeState>>, thin_stream: bool) {
    handle_ws_client_with_timeouts(
        stream,
        state,
        thin_stream,
        WS_HANDSHAKE_TIMEOUT,
        WS_WRITE_TIMEOUT,
    );
}

#[allow(clippy::too_many_lines)]
fn handle_ws_client_with_timeouts(
    mut stream: TcpStream,
    state: &Arc<Mutex<ServeState>>,
    thin_stream: bool,
    handshake_timeout: Duration,
    write_timeout: Duration,
) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(write_timeout));
    let _ = stream.set_read_timeout(Some(handshake_timeout));
    let Ok(mut reader) = ws::server_handshake(&mut stream) else {
        return;
    };
    let _ = stream.set_read_timeout(None);

    let initial_limit = {
        let Ok(mut st) = state.lock() else {
            return;
        };
        st.clients = st.clients.saturating_add(1);
        st.thin_stream_budget.limit_bytes_per_sec
    };
    let mut client_thin = ClientThinStream::new(initial_limit);
    let _client_guard = WsClientGuard { state };

    let push_burst =
        |stream: &mut TcpStream, client_thin: &mut ClientThinStream, full_burst: bool| -> bool {
            let outcome: Result<Vec<Vec<u8>>, HwError> = {
                let Ok(mut st) = state.lock() else {
                    return false;
                };
                client_thin.sync_limit(st.thin_stream_budget.limit_bytes_per_sec);
                let before_dropped = client_thin.budget.dropped_frames;
                let res = match st.try_sample_sfft_and_smtr() {
                    Err(err) => Err(err),
                    Ok((sfft, smtr)) => {
                        let seq1 = st.next_seq();
                        let seq2 = st.next_seq();
                        if full_burst {
                            match st.try_build_scon_frame() {
                                Err(err) => Err(err),
                                Ok(scon) => {
                                    let saud = st.build_saud_frame(64);
                                    let simg = st.build_simg_stub();
                                    let seq3 = st.next_seq();
                                    let seq4 = st.next_seq();
                                    let seq5 = st.next_seq();
                                    Ok([
                                        client_thin.encode_frame(
                                            BinaryFrameTag::Fft,
                                            seq1,
                                            sfft.encode().unwrap_or_default(),
                                            thin_stream,
                                        ),
                                        client_thin.encode_frame(
                                            BinaryFrameTag::Meter,
                                            seq2,
                                            smtr.encode().to_vec(),
                                            thin_stream,
                                        ),
                                        client_thin.encode_frame(
                                            BinaryFrameTag::Audio,
                                            seq3,
                                            saud.encode().unwrap_or_default(),
                                            thin_stream,
                                        ),
                                        client_thin.encode_frame(
                                            BinaryFrameTag::Constellation,
                                            seq4,
                                            scon.encode().unwrap_or_default(),
                                            thin_stream,
                                        ),
                                        client_thin.encode_frame(
                                            BinaryFrameTag::SatelliteImage,
                                            seq5,
                                            simg.encode().unwrap_or_default(),
                                            thin_stream,
                                        ),
                                    ]
                                    .into_iter()
                                    .flatten()
                                    .collect())
                                }
                            }
                        } else {
                            Ok([
                                client_thin.encode_frame(
                                    BinaryFrameTag::Fft,
                                    seq1,
                                    sfft.encode().unwrap_or_default(),
                                    thin_stream,
                                ),
                                client_thin.encode_frame(
                                    BinaryFrameTag::Meter,
                                    seq2,
                                    smtr.encode().to_vec(),
                                    thin_stream,
                                ),
                            ]
                            .into_iter()
                            .flatten()
                            .collect())
                        }
                    }
                };
                let delta_dropped = client_thin
                    .budget
                    .dropped_frames
                    .saturating_sub(before_dropped);
                if delta_dropped > 0 {
                    st.thin_stream_budget.dropped_frames = st
                        .thin_stream_budget
                        .dropped_frames
                        .saturating_add(delta_dropped);
                }
                res
            };
            match outcome {
                Ok(frames) => {
                    for frame in frames {
                        if ws::write_binary(stream, &frame).is_err() {
                            return false;
                        }
                    }
                    true
                }
                Err(err) => {
                    let evt = source_error_event(&err);
                    ws::write_text(stream, &serde_json::to_string(&evt).unwrap_or_default()).is_ok()
                }
            }
        };

    while let Ok(msg) = ws::read_frame(&mut reader) {
        match msg {
            WsMessage::Text(text) => {
                let (resp, push_frames, close_after) = match handle_ws_text(state, &text) {
                    Ok((resp, push_frames)) => (resp, push_frames, false),
                    Err(resp) => (resp, false, true),
                };

                if ws::write_text(
                    &mut stream,
                    &serde_json::to_string(&resp).unwrap_or_default(),
                )
                .is_err()
                {
                    break;
                }
                if close_after {
                    let _ = ws::write_close(&mut stream);
                    break;
                }

                if push_frames && !push_burst(&mut stream, &mut client_thin, true) {
                    break;
                }
            }
            WsMessage::Binary(data) => {
                // `source.start` emits one 5-frame burst and `source.stop` sets `running = false`
                // with no further unsolicited emission. Binary `b"SYNC"` remains an explicit
                // on-demand SFFT+SMTR snapshot/recovery probe even while `running == false`.
                if data == b"SYNC" && !push_burst(&mut stream, &mut client_thin, false) {
                    break;
                }
            }
            WsMessage::Ping(payload) => {
                if ws::write_pong(&mut stream, &payload).is_err() {
                    break;
                }
            }
            WsMessage::Pong(_) => {}
            WsMessage::Close => {
                let _ = ws::write_close(&mut stream);
                break;
            }
        }
    }
}

fn handle_rigctl_client(stream: TcpStream, state: &Arc<Mutex<ServeState>>) {
    handle_rigctl_client_with_timeout(stream, state, RIGCTL_WRITE_TIMEOUT);
}

fn handle_rigctl_client_with_timeout(
    mut stream: TcpStream,
    state: &Arc<Mutex<ServeState>>,
    write_timeout: Duration,
) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(write_timeout));
    let mut reader = match stream.try_clone() {
        Ok(s) => BufReader::new(s),
        Err(_) => return,
    };
    if let Ok(mut st) = state.lock() {
        st.rigctl_clients = st.rigctl_clients.saturating_add(1);
        st.rigctl.client_connected = Some(true);
    }
    let _rigctl_guard = RigctlClientGuard { state };
    let mut buf = Vec::with_capacity(128);
    loop {
        buf.clear();
        let read_res = reader
            .by_ref()
            .take(MAX_RIGCTL_LINE_BYTES as u64 + 1)
            .read_until(b'\n', &mut buf);
        match read_res {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if buf.len() > MAX_RIGCTL_LINE_BYTES && !buf.ends_with(b"\n") {
            let err_reply = RigctlResponse::Report(-1).format_wire();
            let _ = stream.write_all(err_reply.as_bytes());
            let _ = stream.flush();
            break;
        }
        let Ok(line) = std::str::from_utf8(&buf) else {
            let err_reply = RigctlResponse::Report(-1).format_wire();
            if stream.write_all(err_reply.as_bytes()).is_err() || stream.flush().is_err() {
                break;
            }
            continue;
        };
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let (reply, close) = {
            let Ok(mut st) = state.lock() else {
                break;
            };
            handle_rigctl_line(&mut st, trimmed)
        };
        if !reply.is_empty()
            && (stream.write_all(reply.as_bytes()).is_err() || stream.flush().is_err())
        {
            break;
        }
        if close {
            break;
        }
    }
}

static SESSION_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Atomically write `session.json` via a uniquely named sibling temp file
/// (restricted to `0o600` on Unix), synced to disk, and renamed into place.
pub fn write_session_file(path: &Path, info: &SessionInfo) -> io::Result<()> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => {
            fs::create_dir_all(p)?;
            p
        }
        _ => Path::new("."),
    };
    let json = serde_json::to_string_pretty(info)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;

    let seq = SESSION_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("session.json");
    let tmp_path = parent.join(format!(
        ".{file_name}.{}.{nanos}.{seq}.tmp",
        std::process::id()
    ));

    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let mut file = opts.open(&tmp_path)?;
    let write_res = (|| -> io::Result<()> {
        file.write_all(json.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, path)?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

/// Remove `session.json` idempotently.
///
/// Returns `Ok(true)` if the file was removed, `Ok(false)` if it was already absent,
/// or an I/O error if removal failed for another reason.
pub fn remove_session_file(path: &std::path::Path) -> std::io::Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

/// Start the WebSocket Bridge + `rigctl` TCP server and block until shutdown.
pub fn run_serve(cfg: ServeConfig) -> ExitCode {
    run_serve_with_shutdown(cfg, &ServeShutdownHandle::new())
}

fn emit_serve_err(message: &str, json_ready: bool) -> ExitCode {
    if json_ready {
        let _ = crate::stdout_writeln(&json!({ "command": "serve", "error": message }).to_string());
    } else {
        eprintln!("cq-sentinel serve: {message}");
    }
    ExitCode::FAILURE
}

/// Start the WebSocket Bridge + `rigctl` TCP server and stop cleanly once `shutdown`
/// is triggered.
#[allow(clippy::too_many_lines)]
pub fn run_serve_with_shutdown(cfg: ServeConfig, shutdown: &ServeShutdownHandle) -> ExitCode {
    if cfg.sample_rate_hz == Some(0) {
        return emit_serve_err("--sample-rate must be greater than 0", cfg.json_ready);
    }

    let uri = match resolve_device_uri(cfg.device.as_deref(), None) {
        Ok(u) => u,
        Err(err) => return emit_serve_err(&err, cfg.json_ready),
    };
    let is_sigmf = matches!(uri, DeviceUri::SigMf { .. });
    let initial_freq_hz = cfg.center_freq_hz.unwrap_or(DEFAULT_SERVE_FREQ_HZ);
    let initial_rate_hz = cfg.sample_rate_hz.unwrap_or(DEFAULT_SERVE_SAMPLE_RATE_HZ);

    let mut source = match open_source(
        cfg.device.as_deref(),
        None,
        initial_freq_hz,
        initial_rate_hz,
    ) {
        Ok(src) => src,
        Err(err) => return emit_serve_err(&err, cfg.json_ready),
    };

    let effective_rate_hz = if let Some(sr) = cfg.sample_rate_hz {
        if is_sigmf {
            if let Err(err) = source.set_sample_rate(sr) {
                return emit_serve_err(
                    &format!("failed to set sample rate {sr} Hz: {err}"),
                    cfg.json_ready,
                );
            }
        }
        sr
    } else if is_sigmf && source.info().max_sample_rate_hz > 0 {
        source.info().max_sample_rate_hz
    } else {
        DEFAULT_SERVE_SAMPLE_RATE_HZ
    };

    let ws_addr = format_socket_addr(&cfg.ws_host, cfg.ws_port);
    let ws_listener = match TcpListener::bind(&ws_addr) {
        Ok(l) => l,
        Err(err) => {
            return emit_serve_err(
                &format!("failed to bind WebSocket {ws_addr}: {err}"),
                cfg.json_ready,
            );
        }
    };
    let bound_ws_port = ws_listener.local_addr().map_or(cfg.ws_port, |a| a.port());
    if let Err(err) = ws_listener.set_nonblocking(true) {
        return emit_serve_err(
            &format!("failed to set WebSocket listener nonblocking: {err}"),
            cfg.json_ready,
        );
    }

    let rigctl_listener = if cfg.enable_rigctl {
        let addr = format_socket_addr(&cfg.rigctl_host, cfg.rigctl_port);
        match TcpListener::bind(&addr) {
            Ok(l) => Some(l),
            Err(err) => {
                return emit_serve_err(
                    &format!("failed to bind rigctl {addr}: {err}"),
                    cfg.json_ready,
                );
            }
        }
    } else {
        None
    };
    let bound_rigctl_port = rigctl_listener
        .as_ref()
        .and_then(|l| l.local_addr().ok())
        .map(|a| a.port());

    let state = Arc::new(Mutex::new(ServeState::new_with_source(
        bound_ws_port,
        cfg.rigctl_host.clone(),
        bound_rigctl_port.unwrap_or(0),
        cfg.enable_rigctl,
        source,
        initial_freq_hz,
        effective_rate_hz,
    )));

    let session_path = cfg.session_path.unwrap_or_else(default_session_path);
    let session_info = SessionInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        pid: std::process::id(),
        ws_url: format!("ws://{}", format_socket_addr(&cfg.ws_host, bound_ws_port)),
        ws_port: bound_ws_port,
        rigctl_port: bound_rigctl_port,
        thin_stream: cfg.thin_stream,
        safety_mode: McpSafetyMode::RxOnly,
    };
    if let Err(err) = write_session_file(&session_path, &session_info) {
        eprintln!(
            "cq-sentinel serve: warning: failed to write session file {}: {err}",
            session_path.display()
        );
    }

    if cfg.json_ready {
        let _ = crate::stdout_writeln(&serde_json::to_string(&session_info).unwrap_or_default());
    } else {
        let _ = crate::stdout_writeln(&format!(
            "cq-sentinel serve: ws={} rigctl={} thin_stream={} session={}",
            session_info.ws_url,
            bound_rigctl_port.map_or_else(
                || "disabled".to_string(),
                |p| format!("{}:{}", cfg.rigctl_host, p)
            ),
            cfg.thin_stream,
            session_path.display()
        ));
    }

    let rigctl_handle = rigctl_listener.map(|rig_listener| {
        let rig_state = Arc::clone(&state);
        let rig_shutdown = Arc::clone(shutdown.flag());
        let _ = rig_listener.set_nonblocking(true);
        thread::spawn(move || {
            while !rig_shutdown.load(Ordering::SeqCst) {
                match rig_listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let st = Arc::clone(&rig_state);
                        thread::spawn(move || handle_rigctl_client(stream, &st));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
        })
    });

    while !shutdown.is_requested() {
        match ws_listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let st = Arc::clone(&state);
                let thin = cfg.thin_stream;
                thread::spawn(move || handle_ws_client(stream, &st, thin));
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break,
        }
    }

    shutdown.request_shutdown();
    drop(ws_listener);
    if let Some(handle) = rigctl_handle {
        let _ = handle.join();
    }
    if let Ok(mut st) = state.lock() {
        st.graceful_teardown();
    }
    let _ = remove_session_file(&session_path);
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_frame_with_budget_accounts_and_drops_when_thin_stream_enabled() {
        let mut state = ServeState::new(0, "127.0.0.1".to_string(), 0, false);
        state.thin_stream_budget = ThinStreamBudget::new(32);

        // First 20-byte payload wrapped in 16-byte header = 36 bytes > 32-byte limit.
        let dropped = state.encode_frame_with_budget(BinaryFrameTag::Meter, 1, vec![0u8; 20], true);
        assert!(dropped.is_none());
        assert_eq!(state.thin_stream_budget.dropped_frames, 1);
        assert_eq!(state.thin_stream_budget.used_bytes_per_sec, 0);

        // 8-byte payload wrapped in 16-byte header = 24 bytes <= 32-byte limit.
        let accepted = state
            .encode_frame_with_budget(BinaryFrameTag::Meter, 2, vec![1u8; 8], true)
            .expect("frame within budget");
        assert_eq!(accepted.len(), 24);
        assert_eq!(state.thin_stream_budget.used_bytes_per_sec, 24);
        assert_eq!(state.thin_stream_budget.remaining_bytes(), 8);

        // Window resets after >= 1s has elapsed.
        state.thin_stream_window_start = Instant::now()
            .checked_sub(Duration::from_secs(2))
            .expect("instant subtraction");
        state.refresh_thin_stream_window();
        assert_eq!(state.thin_stream_budget.used_bytes_per_sec, 0);
        assert_eq!(state.thin_stream_budget.remaining_bytes(), 32);
    }

    #[test]
    fn encode_frame_with_budget_bypasses_accounting_when_thin_stream_disabled() {
        let mut state = ServeState::new(0, "127.0.0.1".to_string(), 0, false);
        state.thin_stream_budget = ThinStreamBudget::new(4);

        let raw = vec![42u8; 20];
        let frame = state
            .encode_frame_with_budget(BinaryFrameTag::Meter, 1, raw.clone(), false)
            .expect("raw frame bypasses budget");
        assert_eq!(frame, raw);
        assert_eq!(state.thin_stream_budget.used_bytes_per_sec, 0);
        assert_eq!(state.thin_stream_budget.dropped_frames, 0);
    }

    #[test]
    fn encode_frame_with_budget_rolls_over_window_and_tracks_exact_boundary() {
        let mut state = ServeState::new(0, "127.0.0.1".to_string(), 0, false);
        // Header is 16 bytes, so 4-byte payload = 20 bytes/frame; 40 bytes allows exactly 2 frames.
        state.thin_stream_budget = ThinStreamBudget::new(40);

        let f1 = state
            .encode_frame_with_budget(BinaryFrameTag::Meter, 1, vec![1u8; 4], true)
            .expect("first 20-byte frame fits");
        assert_eq!(f1.len(), 20);
        let f2 = state
            .encode_frame_with_budget(BinaryFrameTag::Meter, 2, vec![2u8; 4], true)
            .expect("second 20-byte frame hits exact limit");
        assert_eq!(f2.len(), 20);
        assert_eq!(state.thin_stream_budget.used_bytes_per_sec, 40);
        assert_eq!(state.thin_stream_budget.remaining_bytes(), 0);

        // Consecutive over-budget frames within the same window are dropped without changing usage.
        assert!(state
            .encode_frame_with_budget(BinaryFrameTag::Meter, 3, vec![3u8; 4], true)
            .is_none());
        assert!(state
            .encode_frame_with_budget(BinaryFrameTag::Meter, 4, vec![4u8; 4], true)
            .is_none());
        assert_eq!(state.thin_stream_budget.used_bytes_per_sec, 40);
        assert_eq!(state.thin_stream_budget.dropped_frames, 2);

        // Window does NOT reset before 1 second has elapsed.
        state.thin_stream_window_start = Instant::now()
            .checked_sub(Duration::from_millis(500))
            .expect("instant subtraction");
        assert!(state
            .encode_frame_with_budget(BinaryFrameTag::Meter, 5, vec![5u8; 4], true)
            .is_none());
        assert_eq!(state.thin_stream_budget.dropped_frames, 3);

        // Once >= 1s elapses, encode_frame_with_budget rolls over the window automatically.
        state.thin_stream_window_start = Instant::now()
            .checked_sub(Duration::from_millis(1_100))
            .expect("instant subtraction");
        let after_rollover = state
            .encode_frame_with_budget(BinaryFrameTag::Meter, 6, vec![6u8; 4], true)
            .expect("frame accepted after window rollover");
        assert_eq!(after_rollover.len(), 20);
        assert_eq!(state.thin_stream_budget.used_bytes_per_sec, 20);
        assert_eq!(state.thin_stream_budget.remaining_bytes(), 20);
        // Cumulative drop counter is preserved across window resets.
        assert_eq!(state.thin_stream_budget.dropped_frames, 3);

        // Oversized single frame after rollover is still rejected in the fresh window.
        assert!(state
            .encode_frame_with_budget(BinaryFrameTag::Meter, 7, vec![7u8; 16], true)
            .is_none());
        assert_eq!(state.thin_stream_budget.used_bytes_per_sec, 20);
        assert_eq!(state.thin_stream_budget.dropped_frames, 4);
    }

    #[test]
    fn encode_frame_with_budget_rejects_empty_raw_frame() {
        let mut state = ServeState::new(0, "127.0.0.1".to_string(), 0, false);
        assert!(state
            .encode_frame_with_budget(BinaryFrameTag::Meter, 1, Vec::new(), false)
            .is_none());
        assert!(state
            .encode_frame_with_budget(BinaryFrameTag::Meter, 2, Vec::new(), true)
            .is_none());
        assert_eq!(state.thin_stream_budget.used_bytes_per_sec, 0);
        assert_eq!(state.thin_stream_budget.dropped_frames, 0);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn handle_bridge_rpc_rejects_boundary_and_non_finite_params() {
        use cq_protocol::{
            AprsIgateConfigureParams, FftSetRangeParams, RadioSetBandwidthParams,
            RadioSetSquelchParams, SigmfLoadParams, SourceSetParams, TunerSetFrequencyParams,
            TxConfigureParams, VfoCreateParams, VfoSetOffsetParams,
        };

        let mut st = ServeState::new(5259, "127.0.0.1".to_string(), 4532, true);
        let init_freq = st.center_freq_hz;
        let init_sr = st.sample_rate_hz;
        let init_tx_freq = st.tx.freq_hz;

        // NaN, negative, infinite, and extreme frequencies are rejected without mutating state.
        for bad_freq in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, 1.0e15] {
            let r = call(
                &mut st,
                1,
                BridgeRpcCall::TunerSetFrequency(TunerSetFrequencyParams {
                    freq: bad_freq,
                    vfo: None,
                    mode: None,
                }),
            );
            assert!(!r.ok, "expected failure for freq {bad_freq:?}");
            assert_eq!(st.center_freq_hz, init_freq);

            let tx = call(
                &mut st,
                2,
                BridgeRpcCall::TxConfigure(TxConfigureParams {
                    freq_hz: Some(bad_freq),
                    ..TxConfigureParams::default()
                }),
            );
            assert!(!tx.ok, "expected failure for tx freq {bad_freq:?}");
            assert_eq!(st.tx.freq_hz, init_tx_freq);
        }

        // Non-finite TX gain rejected without mutating state.
        assert!(
            !call(
                &mut st,
                3,
                BridgeRpcCall::TxConfigure(TxConfigureParams {
                    tx_gain_db: Some(f32::NAN),
                    ..TxConfigureParams::default()
                }),
            )
            .ok
        );

        // Invalid / zero / overflow / non-numeric sample rates rejected atomically.
        for bad_sr in [
            json!(0),
            json!(-1024),
            json!(1.0e15),
            json!("fast"),
            json!(null),
        ] {
            let r = call(
                &mut st,
                4,
                BridgeRpcCall::SourceSetParams(SourceSetParams {
                    source: None,
                    key: Some("gain".to_string()),
                    value: Some(json!(99.0)),
                    params: Some(json!({ "sampleRate": bad_sr })),
                }),
            );
            assert!(!r.ok, "expected failure for sampleRate {bad_sr}");
            assert_eq!(st.sample_rate_hz, init_sr);
            assert!(
                !st.source_params.contains_key("gain"),
                "staged params must not commit on validation failure"
            );
        }

        // SigMF NUL byte rejected.
        assert!(
            !call(
                &mut st,
                5,
                BridgeRpcCall::SigmfLoad(SigmfLoadParams {
                    path: "/tmp/bad\0.sigmf-meta".to_string(),
                    auto_start: None,
                }),
            )
            .ok
        );

        // VFO empty name, non-finite offset, non-positive bandwidth rejected.
        assert!(
            !call(
                &mut st,
                6,
                BridgeRpcCall::VfoCreate(VfoCreateParams {
                    name: "  ".to_string(),
                    offset: None,
                    mode: None,
                    bandwidth: None,
                }),
            )
            .ok
        );
        assert!(
            !call(
                &mut st,
                7,
                BridgeRpcCall::VfoCreate(VfoCreateParams {
                    name: "Bad".to_string(),
                    offset: Some(f64::NAN),
                    mode: None,
                    bandwidth: None,
                }),
            )
            .ok
        );
        assert!(
            !call(
                &mut st,
                8,
                BridgeRpcCall::VfoCreate(VfoCreateParams {
                    name: "Bad".to_string(),
                    offset: None,
                    mode: None,
                    bandwidth: Some(0.0),
                }),
            )
            .ok
        );
        assert!(
            !call(
                &mut st,
                9,
                BridgeRpcCall::VfoSetOffset(VfoSetOffsetParams {
                    vfo: Some("Radio".to_string()),
                    offset: f64::INFINITY,
                }),
            )
            .ok
        );

        // Radio bandwidth and squelch level validation.
        assert!(
            !call(
                &mut st,
                10,
                BridgeRpcCall::RadioSetBandwidth(RadioSetBandwidthParams {
                    bandwidth: f32::NAN,
                    radio_name: None,
                }),
            )
            .ok
        );
        assert!(
            !call(
                &mut st,
                11,
                BridgeRpcCall::RadioSetBandwidth(RadioSetBandwidthParams {
                    bandwidth: -10.0,
                    radio_name: None,
                }),
            )
            .ok
        );
        assert!(
            !call(
                &mut st,
                12,
                BridgeRpcCall::RadioSetSquelch(RadioSetSquelchParams {
                    enabled: Some(true),
                    level: Some(f32::NEG_INFINITY),
                    radio_name: None,
                }),
            )
            .ok
        );

        // FFT range requires finite min < max.
        for (min, max) in [(-10.0, -10.0), (0.0, -50.0), (f32::NAN, 0.0)] {
            assert!(
                !call(
                    &mut st,
                    13,
                    BridgeRpcCall::FftSetRange(FftSetRangeParams { min, max }),
                )
                .ok
            );
        }

        // APRS IGate port 0 rejected.
        assert!(
            !call(
                &mut st,
                14,
                BridgeRpcCall::AprsIgateConfigure(AprsIgateConfigureParams {
                    port: Some(0),
                    ..AprsIgateConfigureParams::default()
                }),
            )
            .ok
        );
    }

    #[test]
    fn handle_ws_text_rejects_oversized_payload_and_format_socket_addr_brackets_ipv6() {
        let state = Arc::new(Mutex::new(ServeState::new(
            5259,
            "127.0.0.1".to_string(),
            4532,
            false,
        )));
        let oversized = "x".repeat(MAX_WS_TEXT_PAYLOAD_BYTES + 1);
        let err = handle_ws_text(&state, &oversized)
            .expect_err("oversized WS text payload must be rejected");
        assert!(!err.ok);
        assert!(err.error.unwrap_or_default().contains("limit"));

        // Exact boundary passes size guard (and fails as invalid JSON, not size limit).
        let exact = "x".repeat(MAX_WS_TEXT_PAYLOAD_BYTES);
        let (resp, push) = handle_ws_text(&state, &exact).expect("exact limit passes size guard");
        assert!(!push);
        assert!(!resp.ok);
        assert!(resp.error.unwrap_or_default().starts_with("invalid JSON:"));

        assert_eq!(format_socket_addr("127.0.0.1", 5259), "127.0.0.1:5259");
        assert_eq!(format_socket_addr("::1", 5259), "[::1]:5259");
        assert_eq!(format_socket_addr("[::1]", 5259), "[::1]:5259");
    }

    #[test]
    fn client_drop_guards_clean_up_counters_accurately() {
        let state = Arc::new(Mutex::new(ServeState::new(
            5259,
            "127.0.0.1".to_string(),
            4532,
            true,
        )));
        {
            state.lock().unwrap().clients = 2;
            let _g1 = WsClientGuard { state: &state };
            {
                let _g2 = WsClientGuard { state: &state };
            }
            assert_eq!(state.lock().unwrap().clients, 1);
        }
        assert_eq!(state.lock().unwrap().clients, 0);

        {
            let mut st = state.lock().unwrap();
            st.rigctl_clients = 2;
            st.rigctl.client_connected = Some(true);
            drop(st);
            let _r1 = RigctlClientGuard { state: &state };
            {
                let _r2 = RigctlClientGuard { state: &state };
            }
            let st = state.lock().unwrap();
            assert_eq!(st.rigctl_clients, 1);
            assert_eq!(st.rigctl.client_connected, Some(true));
        }
        let st = state.lock().unwrap();
        assert_eq!(st.rigctl_clients, 0);
        assert_eq!(st.rigctl.client_connected, Some(false));
    }

    fn call(state: &mut ServeState, id: u64, call: BridgeRpcCall) -> BridgeRpcResponse {
        handle_bridge_rpc(state, BridgeRpcRequest { id, call })
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn handle_bridge_rpc_covers_all_41_variants_and_persists_state() {
        use cq_protocol::{
            AprsIgateConfigureParams, AudioConfigureParams, DecoderActivateParams,
            DecoderSetEnabledParams, FftSetRangeParams, RadioSetBandwidthParams,
            RadioSetDeemphasisParams, RadioSetDspParams, RadioSetModeParams, RadioSetSquelchParams,
            RecorderControlParams, ReplayConfigureParams, ReplayDumpLastParams,
            RigctlSetEnabledParams, SigmfLoadParams, SourceQueryParams, SourceSelectParams,
            SourceSetParams, TunerSetFrequencyParams, TxConfigureParams, TxSendCwParams,
            TxSetArmedParams, TxSetPttParams, VfoCreateParams, VfoRemoveParams, VfoSelectParams,
            VfoSetBandwidthParams, VfoSetOffsetParams,
        };

        let mut st = ServeState::new(5259, "127.0.0.1".to_string(), 4532, true);

        // 1. bridge.ping
        assert!(call(&mut st, 1, BridgeRpcCall::BridgePing).ok);
        // 2. engine.getState
        assert!(call(&mut st, 2, BridgeRpcCall::EngineGetState).ok);
        // 3. tuner.setFrequency
        let r = call(
            &mut st,
            3,
            BridgeRpcCall::TunerSetFrequency(TunerSetFrequencyParams {
                freq: 145_500_000.0,
                vfo: Some("Radio".to_string()),
                mode: Some("NFM".to_string()),
            }),
        );
        assert!(r.ok);
        // 4-9. source.*
        assert!(
            call(
                &mut st,
                4,
                BridgeRpcCall::SourceSelect(SourceSelectParams {
                    name: "sim:0".to_string()
                })
            )
            .ok
        );
        assert!(call(&mut st, 5, BridgeRpcCall::SourceStop).ok);
        assert!(!st.running);
        assert!(call(&mut st, 6, BridgeRpcCall::SourceStart).ok);
        assert!(st.running);
        let schema = call(
            &mut st,
            7,
            BridgeRpcCall::SourceGetSchema(SourceQueryParams::default()),
        );
        assert!(schema.ok);
        assert_eq!(schema.result.unwrap()["source"], "sim:0");
        let set_p = call(
            &mut st,
            8,
            BridgeRpcCall::SourceSetParams(SourceSetParams {
                source: Some("sim:0".to_string()),
                key: Some("gain".to_string()),
                value: Some(json!(32.5)),
                params: Some(json!({ "agc": true, "sampleRate": 2_400_000 })),
            }),
        );
        assert!(set_p.ok);
        assert_eq!(st.sample_rate_hz, 2_400_000.0);
        assert_eq!(st.source_params.get("gain"), Some(&json!(32.5)));
        let refresh = call(
            &mut st,
            9,
            BridgeRpcCall::SourceRefreshDevices(SourceQueryParams::default()),
        );
        assert!(refresh.ok);
        assert_eq!(refresh.result.unwrap()["devices"], json!(["sim:0"]));

        // 10-11. audio.configure & frontend.configure
        assert!(
            call(
                &mut st,
                10,
                BridgeRpcCall::AudioConfigure(AudioConfigureParams {
                    enabled: true,
                    vfo: Some("Radio".to_string()),
                })
            )
            .ok
        );
        let fe = call(
            &mut st,
            11,
            BridgeRpcCall::FrontendConfigure(FrontendConfigureParams {
                decimation: Some(2),
                dc_blocking: Some(true),
                invert_iq: Some(true),
                fft_size: Some(2048),
                fft_window: Some(FftWindow::Nuttall),
                fft_rate: Some(30),
            }),
        );
        assert!(fe.ok);
        assert_eq!(st.frontend.decimation, Some(2));
        assert_eq!(st.frontend.fft_size, Some(2048));
        assert_eq!(st.thin_stream.fft_bins, 2048);

        // 12-16. replay.* & sigmf.*
        assert!(
            call(
                &mut st,
                12,
                BridgeRpcCall::ReplayConfigure(ReplayConfigureParams {
                    enabled: Some(true),
                    seconds: Some(15),
                })
            )
            .ok
        );
        let dump = call(
            &mut st,
            13,
            BridgeRpcCall::ReplayDumpLast(ReplayDumpLastParams { seconds: Some(10) }),
        );
        assert!(dump.ok);
        assert_eq!(dump.result.unwrap()["durationSec"], json!(10.0));
        assert!(st.last_sigmf.is_some());

        let sig_err = call(
            &mut st,
            14,
            BridgeRpcCall::SigmfLoad(SigmfLoadParams {
                path: "   ".to_string(),
                auto_start: None,
            }),
        );
        assert!(!sig_err.ok);

        let sig_load = call(
            &mut st,
            15,
            BridgeRpcCall::SigmfLoad(SigmfLoadParams {
                path: "/tmp/capture.sigmf-meta".to_string(),
                auto_start: Some(false),
            }),
        );
        assert!(sig_load.ok);
        assert_eq!(
            sig_load.result.unwrap()["dataPath"],
            "/tmp/capture.sigmf-data"
        );
        assert!(call(&mut st, 16, BridgeRpcCall::SigmfStart).ok);
        assert!(st.sigmf.active);
        assert!(call(&mut st, 17, BridgeRpcCall::SigmfStop).ok);
        assert!(!st.sigmf.active);

        // 18-22. tx.*
        assert!(call(&mut st, 18, BridgeRpcCall::TxGetStatus).ok);
        let tx_cfg = call(
            &mut st,
            19,
            BridgeRpcCall::TxConfigure(TxConfigureParams {
                backend: Some(TxBackend::Hackrf),
                mode: Some(TxModMode::Cw),
                freq_hz: Some(145_500_000.0),
                tx_gain_db: Some(-10.0),
                cw_wpm: Some(25),
                tot_sec: Some(120),
                replay_path: Some("/tmp/tx.sigmf-meta".to_string()),
            }),
        );
        assert!(tx_cfg.ok);
        assert_eq!(st.tx.backend, TxBackend::Loopback);
        assert_eq!(st.tx.tx_gain_db, -10.0);
        // Enable loopback TX mode and arm to exercise happy paths (RX-only/unarmed tested separately).
        st.safety_mode = McpSafetyMode::LoopbackTx;
        assert!(
            call(
                &mut st,
                20,
                BridgeRpcCall::TxSetArmed(TxSetArmedParams { armed: true })
            )
            .ok
        );
        assert!(
            call(
                &mut st,
                21,
                BridgeRpcCall::TxSetPtt(TxSetPttParams { ptt: true })
            )
            .ok
        );
        assert!(st.tx.transmitting);
        let cw = call(
            &mut st,
            22,
            BridgeRpcCall::TxSendCw(TxSendCwParams {
                text: "CQ DE EA4TEST".to_string(),
            }),
        );
        assert!(cw.ok);
        assert!(st.tx.samples_emitted > 0);
        assert!(
            call(
                &mut st,
                23,
                BridgeRpcCall::TxSetPtt(TxSetPttParams { ptt: false })
            )
            .ok
        );
        assert!(!st.tx.transmitting);

        // 24-25. rigctl.*
        assert!(call(&mut st, 24, BridgeRpcCall::RigctlGetStatus).ok);
        let rig_off = call(
            &mut st,
            25,
            BridgeRpcCall::RigctlSetEnabled(RigctlSetEnabledParams {
                enabled: false,
                host: Some("127.0.0.1".to_string()),
                port: None,
                vfo: None,
            }),
        );
        assert!(rig_off.ok);
        assert!(!st.rigctl.listening);
        assert_eq!(st.rigctl.port, None);

        // 26-30. vfo.*
        assert!(
            call(
                &mut st,
                26,
                BridgeRpcCall::VfoCreate(VfoCreateParams {
                    name: "APRS".to_string(),
                    offset: Some(10_000.0),
                    mode: None,
                    bandwidth: Some(12_500.0),
                })
            )
            .ok
        );
        assert!(
            call(
                &mut st,
                27,
                BridgeRpcCall::VfoSelect(VfoSelectParams {
                    vfo: None,
                    name: Some("APRS".to_string()),
                })
            )
            .ok
        );
        let off = call(
            &mut st,
            28,
            BridgeRpcCall::VfoSetOffset(VfoSetOffsetParams {
                vfo: Some("APRS".to_string()),
                offset: -12_500.0,
            }),
        );
        assert!(off.ok);
        assert_eq!(off.result.unwrap()["offset"], json!(-12_500.0));
        let bw = call(
            &mut st,
            29,
            BridgeRpcCall::VfoSetBandwidth(VfoSetBandwidthParams {
                vfo: None,
                bandwidth: 25_000.0,
            }),
        );
        assert!(bw.ok);
        assert_eq!(bw.result.unwrap()["bandwidth"], json!(25_000.0));
        assert!(
            !call(
                &mut st,
                30,
                BridgeRpcCall::VfoSetBandwidth(VfoSetBandwidthParams {
                    vfo: None,
                    bandwidth: 0.0,
                })
            )
            .ok
        );
        assert!(
            !call(
                &mut st,
                31,
                BridgeRpcCall::VfoSetOffset(VfoSetOffsetParams {
                    vfo: Some("MISSING".to_string()),
                    offset: 1.0,
                })
            )
            .ok
        );
        assert!(
            call(
                &mut st,
                32,
                BridgeRpcCall::VfoRemove(VfoRemoveParams {
                    name: "APRS".to_string(),
                })
            )
            .ok
        );

        // 33-37. radio.*
        assert!(
            call(
                &mut st,
                33,
                BridgeRpcCall::RadioSetMode(RadioSetModeParams {
                    mode: "WFM".to_string(),
                    radio_name: None,
                })
            )
            .ok
        );
        assert!(
            call(
                &mut st,
                34,
                BridgeRpcCall::RadioSetBandwidth(RadioSetBandwidthParams {
                    bandwidth: 180_000.0,
                    radio_name: None,
                })
            )
            .ok
        );
        assert!(
            call(
                &mut st,
                35,
                BridgeRpcCall::RadioSetSquelch(RadioSetSquelchParams {
                    enabled: Some(true),
                    level: Some(-48.0),
                    radio_name: None,
                })
            )
            .ok
        );
        assert!(
            call(
                &mut st,
                36,
                BridgeRpcCall::RadioSetDeemphasis(RadioSetDeemphasisParams {
                    us: 75,
                    radio_name: None,
                })
            )
            .ok
        );
        assert_eq!(st.radio.deemphasis_us, Some(75));
        assert!(
            call(
                &mut st,
                37,
                BridgeRpcCall::RadioSetDsp(RadioSetDspParams {
                    nb_enabled: Some(true),
                    fmnr_enabled: Some(true),
                    high_pass: Some(true),
                    radio_name: None,
                })
            )
            .ok
        );
        assert_eq!(st.radio.nb_enabled, Some(true));
        assert_eq!(st.radio.fmnr_enabled, Some(true));
        assert_eq!(st.radio.high_pass, Some(true));

        // 38-39. recorder.*
        assert!(
            call(
                &mut st,
                38,
                BridgeRpcCall::RecorderStart(RecorderControlParams::default())
            )
            .ok
        );
        assert!(st.recorder.active);
        assert!(
            call(
                &mut st,
                39,
                BridgeRpcCall::RecorderStop(RecorderControlParams::default())
            )
            .ok
        );
        assert!(!st.recorder.active);

        // 40. fft.setRange
        assert!(
            call(
                &mut st,
                40,
                BridgeRpcCall::FftSetRange(FftSetRangeParams {
                    min: -125.0,
                    max: -15.0,
                })
            )
            .ok
        );

        // 41-43. decoders.*
        assert!(call(&mut st, 41, BridgeRpcCall::DecodersList).ok);
        assert!(
            call(
                &mut st,
                42,
                BridgeRpcCall::DecodersSetEnabled(DecoderSetEnabledParams {
                    instance: "aprs".to_string(),
                    enabled: true,
                })
            )
            .ok
        );
        assert!(
            call(
                &mut st,
                43,
                BridgeRpcCall::DecodersActivate(DecoderActivateParams {
                    module: "cw".to_string(),
                    instance: None,
                    enabled: Some(true),
                })
            )
            .ok
        );

        // 44-45. aprs.igate.*
        let ig0 = call(&mut st, 44, BridgeRpcCall::AprsIgateGetStatus);
        assert!(ig0.ok);
        assert_eq!(ig0.result.unwrap()["enabled"], false);
        let ig1 = call(
            &mut st,
            45,
            BridgeRpcCall::AprsIgateConfigure(AprsIgateConfigureParams {
                enabled: Some(true),
                host: Some("euro.aprs2.net".to_string()),
                port: Some(14580),
                callsign: Some("EA4TEST-10".to_string()),
                passcode: Some(12345),
                filter: Some("m/50".to_string()),
            }),
        );
        assert!(ig1.ok);
        let ig_val = ig1.result.unwrap();
        assert_eq!(ig_val["enabled"], true);
        assert_eq!(ig_val["host"], "euro.aprs2.net");
        assert_eq!(ig_val["callsign"], "EA4TEST-10");
        assert_eq!(ig_val["verifiedPasscode"], true);

        // Verify persisted state in engine.getState
        let snap = call(&mut st, 46, BridgeRpcCall::EngineGetState)
            .result
            .unwrap();
        assert_eq!(snap["centerFreq"], json!(145_500_000.0));
        assert_eq!(snap["sampleRate"], json!(2_400_000.0));
        assert_eq!(snap["radio"]["deemphasisUs"], 75);
        assert_eq!(snap["radio"]["nbEnabled"], true);
        assert_eq!(snap["sigmf"]["metaPath"], "/tmp/capture.sigmf-meta");
        assert!(snap["lastSigmf"]["metaPath"].is_string());
        assert_eq!(snap["rigctl"]["listening"], false);
        assert_eq!(snap["hardwareSchema"]["source"], "sim:0");
    }

    #[test]
    fn tx_set_ptt_and_send_cw_enforce_safety_interlocks() {
        use cq_protocol::{TxConfigureParams, TxSendCwParams, TxSetArmedParams, TxSetPttParams};

        let mut st = ServeState::new(5259, "127.0.0.1".to_string(), 4532, false);
        assert_eq!(st.safety_mode, McpSafetyMode::RxOnly);
        assert!(!st.tx.armed);
        assert_eq!(st.tx.backend, TxBackend::Loopback);

        // 1. Default state (unarmed + RX-only): both MUST reject.
        let ptt_unarmed = call(
            &mut st,
            1,
            BridgeRpcCall::TxSetPtt(TxSetPttParams { ptt: true }),
        );
        assert!(!ptt_unarmed.ok);
        assert!(!st.tx.transmitting);
        assert!(!st.tx.armed);

        let cw_unarmed = call(
            &mut st,
            2,
            BridgeRpcCall::TxSendCw(TxSendCwParams {
                text: "CQ".to_string(),
            }),
        );
        assert!(!cw_unarmed.ok);
        assert_eq!(st.tx.samples_emitted, 0);

        // 2. Even when armed in-band, RX-only mode MUST reject PTT and CW.
        assert!(
            call(
                &mut st,
                3,
                BridgeRpcCall::TxSetArmed(TxSetArmedParams { armed: true })
            )
            .ok
        );
        let ptt_rx_only = call(
            &mut st,
            4,
            BridgeRpcCall::TxSetPtt(TxSetPttParams { ptt: true }),
        );
        assert!(!ptt_rx_only.ok);
        assert!(ptt_rx_only.error.unwrap_or_default().contains("RX-only"));
        let cw_rx_only = call(
            &mut st,
            5,
            BridgeRpcCall::TxSendCw(TxSendCwParams {
                text: "CQ".to_string(),
            }),
        );
        assert!(!cw_rx_only.ok);
        assert!(cw_rx_only.error.unwrap_or_default().contains("RX-only"));

        // 3. Out-of-band frequency automatically disarms and rejects arming/PTT/CW.
        st.safety_mode = McpSafetyMode::LoopbackTx;
        let oob = call(
            &mut st,
            6,
            BridgeRpcCall::TxConfigure(TxConfigureParams {
                freq_hz: Some(147_000_000.0),
                backend: Some(TxBackend::Pluto),
                ..TxConfigureParams::default()
            }),
        );
        assert!(oob.ok);
        assert!(!st.tx.band_allowed);
        assert!(!st.tx.armed);
        assert_eq!(st.tx.backend, TxBackend::Loopback);

        // Force armed=true with out-of-band freq to verify check_tx_loopback_ready rejects !band_allowed directly.
        st.tx.armed = true;
        let ptt_oob = call(
            &mut st,
            7,
            BridgeRpcCall::TxSetPtt(TxSetPttParams { ptt: true }),
        );
        assert!(!ptt_oob.ok);
        assert!(ptt_oob.error.unwrap_or_default().contains("ITU band"));
        let cw_oob = call(
            &mut st,
            8,
            BridgeRpcCall::TxSendCw(TxSendCwParams {
                text: "CQ".to_string(),
            }),
        );
        assert!(!cw_oob.ok);
        assert!(cw_oob.error.unwrap_or_default().contains("ITU band"));

        // 4. Empty CW text is rejected even when LoopbackTx + armed + in-band.
        st.tx.freq_hz = 145_500_000.0;
        st.tx.band_allowed = true;
        let cw_empty = call(
            &mut st,
            9,
            BridgeRpcCall::TxSendCw(TxSendCwParams {
                text: "   ".to_string(),
            }),
        );
        assert!(!cw_empty.ok);
    }

    #[test]
    fn tx_pipeline_cw_loopback_generates_samples_and_enforces_deadman() {
        use cq_protocol::{TxSendCwParams, TxSetArmedParams, TxSetPttParams};

        let mut st = ServeState::new(5259, "127.0.0.1".to_string(), 4532, false);
        st.safety_mode = McpSafetyMode::LoopbackTx;
        assert_eq!(st.tx_pipeline.state(), TxPipelineState::Disarmed);

        // Arming in legal ItuR1Es 2m band transitions TxPipeline to Armed.
        assert!(
            call(
                &mut st,
                1,
                BridgeRpcCall::TxSetArmed(TxSetArmedParams { armed: true })
            )
            .ok
        );
        assert_eq!(
            st.tx_pipeline.state(),
            TxPipelineState::Armed {
                freq_hz: 145_775_000
            }
        );

        // Keying PTT transitions TxPipeline to Transmitting.
        assert!(
            call(
                &mut st,
                2,
                BridgeRpcCall::TxSetPtt(TxSetPttParams { ptt: true })
            )
            .ok
        );
        assert_eq!(
            st.tx_pipeline.state(),
            TxPipelineState::Transmitting {
                freq_hz: 145_775_000
            }
        );

        // Sending CW generates real IQ samples via TxPipeline::generate_cw_loopback.
        let cw = call(
            &mut st,
            3,
            BridgeRpcCall::TxSendCw(TxSendCwParams {
                text: "CQ".to_string(),
            }),
        );
        assert!(cw.ok, "unexpected error: {:?}", cw.error);
        let res = cw.result.expect("cw result");
        assert_eq!(res["backend"], "loopback");
        let generated = res["generatedSamples"].as_u64().expect("generatedSamples");
        assert!(generated > 0);
        assert_eq!(st.tx.samples_emitted, generated);

        // Simulate expired 500 ms dead-man's switch by waiting past deadman_timeout_ms.
        thread::sleep(Duration::from_millis(520));
        let expired = call(
            &mut st,
            4,
            BridgeRpcCall::TxSendCw(TxSendCwParams {
                text: "DE".to_string(),
            }),
        );
        assert!(!expired.ok, "expired dead-man's switch must reject CW");
        assert_eq!(st.tx_pipeline.state(), TxPipelineState::Aborted);
        assert!(!st.tx.transmitting);
        assert!(!st.tx.armed);

        // Re-arming clears the abort latch and returns to Armed.
        assert!(
            call(
                &mut st,
                5,
                BridgeRpcCall::TxSetArmed(TxSetArmedParams { armed: true })
            )
            .ok
        );
        assert_eq!(
            st.tx_pipeline.state(),
            TxPipelineState::Armed {
                freq_hz: 145_775_000
            }
        );
    }

    #[test]
    fn graceful_teardown_disarms_tx_and_releases_lease() {
        use cq_protocol::{TxSetArmedParams, TxSetPttParams};

        let mut st = ServeState::new(5259, "127.0.0.1".to_string(), 4532, true);
        st.safety_mode = McpSafetyMode::LoopbackTx;
        st.audio_streaming = true;
        st.recorder.active = true;
        st.sigmf.active = true;
        assert!(st.active_lease_id.is_some());
        assert!(st.arbiter.active_lease("sim:0").is_some());

        assert!(
            call(
                &mut st,
                1,
                BridgeRpcCall::TxSetArmed(TxSetArmedParams { armed: true })
            )
            .ok
        );
        assert!(
            call(
                &mut st,
                2,
                BridgeRpcCall::TxSetPtt(TxSetPttParams { ptt: true })
            )
            .ok
        );
        assert!(st.tx.armed);
        assert!(st.tx.transmitting);
        assert!(matches!(
            st.tx_pipeline.state(),
            TxPipelineState::Transmitting { .. }
        ));

        st.graceful_teardown();
        assert_eq!(st.tx_pipeline.state(), TxPipelineState::Disarmed);
        assert!(!st.tx.armed);
        assert!(!st.tx.transmitting);
        assert_eq!(st.tx.elapsed_sec, 0.0);
        assert!(!st.running);
        assert!(!st.audio_streaming);
        assert!(!st.recorder.active);
        assert!(!st.sigmf.active);
        assert!(!st.rigctl.listening);
        assert_eq!(st.rigctl.client_connected, Some(false));
        assert!(st.active_lease_id.is_none());
        assert!(st.arbiter.active_lease("sim:0").is_none());

        // Calling teardown again is idempotent and must not panic.
        st.graceful_teardown();
        assert_eq!(st.tx_pipeline.state(), TxPipelineState::Disarmed);
    }

    #[test]
    fn run_serve_with_shutdown_exits_cleanly_and_removes_session_file() {
        let dir = std::env::temp_dir().join(format!(
            "cq-sentinel-serve-shutdown-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let session_path = dir.join("session.json");
        let shutdown = ServeShutdownHandle::new();
        let trigger = shutdown.clone();
        let cfg = ServeConfig {
            ws_host: "127.0.0.1".to_string(),
            ws_port: 0,
            rigctl_host: "127.0.0.1".to_string(),
            rigctl_port: 0,
            enable_rigctl: true,
            thin_stream: false,
            session_path: Some(session_path.clone()),
            json_ready: false,
            device: None,
            center_freq_hz: None,
            sample_rate_hz: None,
        };

        let handle = thread::spawn(move || run_serve_with_shutdown(cfg, &shutdown));

        let deadline = Instant::now() + Duration::from_secs(2);
        while !session_path.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            session_path.exists(),
            "session.json should be created on startup"
        );
        let raw = fs::read_to_string(&session_path).expect("read session.json");
        let info: SessionInfo = serde_json::from_str(&raw).expect("valid SessionInfo JSON");
        assert!(info.ws_port > 0);
        assert!(info.rigctl_port.is_some());

        trigger.request_shutdown();
        let exit = handle.join().expect("serve thread exits without panicking");
        assert_eq!(exit, ExitCode::SUCCESS);
        assert!(
            !session_path.exists(),
            "session.json must be removed on graceful shutdown"
        );
        assert!(!remove_session_file(&session_path).expect("idempotent remove"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_serve_with_shutdown_live_clients_exits_cleanly_and_removes_session() {
        let dir = std::env::temp_dir().join(format!(
            "cq-sentinel-serve-live-shutdown-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let session_path = dir.join("session.json");
        let shutdown = ServeShutdownHandle::new();
        let trigger = shutdown.clone();
        let cfg = ServeConfig {
            ws_host: "127.0.0.1".to_string(),
            ws_port: 0,
            rigctl_host: "127.0.0.1".to_string(),
            rigctl_port: 0,
            enable_rigctl: true,
            thin_stream: true,
            session_path: Some(session_path.clone()),
            json_ready: false,
            device: None,
            center_freq_hz: None,
            sample_rate_hz: None,
        };

        let handle = thread::spawn(move || run_serve_with_shutdown(cfg, &shutdown));

        let deadline = Instant::now() + Duration::from_secs(2);
        while !session_path.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let raw = fs::read_to_string(&session_path).expect("read session.json");
        let info: SessionInfo = serde_json::from_str(&raw).expect("valid SessionInfo JSON");

        let connect_client = |port: u16| -> (TcpStream, BufReader<TcpStream>) {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect ws");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("set timeout");
            write!(
                stream,
                "GET / HTTP/1.1\r\n\
                 Host: 127.0.0.1:{port}\r\n\
                 Upgrade: websocket\r\n\
                 Connection: Upgrade\r\n\
                 Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                 Sec-WebSocket-Version: 13\r\n\r\n"
            )
            .expect("upgrade");
            stream.flush().expect("flush");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).expect("read hdr");
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            (stream, reader)
        };

        let send_masked_text = |stream: &mut TcpStream, text: &str| {
            let payload = text.as_bytes();
            let mask = [0x11u8, 0x22, 0x33, 0x44];
            let mut frame = Vec::with_capacity(payload.len() + 6);
            frame.push(0x81);
            frame.push(0x80 | (payload.len() as u8));
            frame.extend_from_slice(&mask);
            for (i, &b) in payload.iter().enumerate() {
                frame.push(b ^ mask[i & 3]);
            }
            stream.write_all(&frame).expect("write ws text");
            stream.flush().expect("flush ws text");
        };

        // Keep two live clients connected across shutdown.
        let (mut c1_tx, mut c1_rx) = connect_client(info.ws_port);
        let (c2_tx, c2_rx) = connect_client(info.ws_port);

        let wait_deadline = Instant::now() + Duration::from_secs(2);
        let mut seen_two = false;
        while Instant::now() < wait_deadline {
            send_masked_text(&mut c1_tx, r#"{"id":1,"method":"bridge.ping"}"#);
            let mut hdr = [0u8; 2];
            std::io::Read::read_exact(&mut c1_rx, &mut hdr).expect("read ws hdr");
            let len = usize::from(hdr[1] & 0x7f);
            let mut payload = vec![0u8; len];
            std::io::Read::read_exact(&mut c1_rx, &mut payload).expect("read ws body");
            let v: Value = serde_json::from_slice(&payload).expect("valid ping json");
            if v["result"]["clients"].as_u64() == Some(2) {
                seen_two = true;
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        assert!(seen_two, "expected both live clients registered");

        // Trigger graceful shutdown while both clients are still connected.
        trigger.request_shutdown();
        let exit = handle.join().expect("serve thread exits cleanly");
        assert_eq!(exit, ExitCode::SUCCESS);
        assert!(
            !session_path.exists(),
            "session.json must be removed on shutdown with live clients"
        );

        drop(c1_rx);
        drop(c1_tx);
        drop(c2_rx);
        drop(c2_tx);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_session_file_is_atomic_restrictive_and_leaves_no_temp_files() {
        let dir = std::env::temp_dir().join(format!(
            "cq-sentinel-atomic-session-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let session_path = dir.join("nested").join("session.json");
        let make_info = |port: u16| SessionInfo {
            version: env!("CARGO_PKG_VERSION").to_string(),
            pid: std::process::id(),
            ws_url: format!("ws://127.0.0.1:{port}"),
            ws_port: port,
            rigctl_port: Some(4532),
            thin_stream: false,
            safety_mode: McpSafetyMode::RxOnly,
        };

        let first = make_info(5259);
        write_session_file(&session_path, &first).expect("initial atomic write");
        assert_eq!(
            crate::mcp::load_session_info(&session_path),
            Some(first.clone())
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&session_path)
                .expect("stat session.json")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "session.json must have 0o600 permissions");
        }

        // No leftover .tmp files in parent directory.
        let parent = session_path.parent().expect("parent");
        let entries: Vec<_> = fs::read_dir(parent)
            .expect("read_dir")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(entries, vec!["session.json".to_string()]);

        // Failed rename (target is a directory) returns Err and cleans up temp file.
        assert!(write_session_file(parent, &first).is_err());
        let after_fail: Vec<_> = fs::read_dir(dir.as_path())
            .expect("read_dir parent")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(after_fail, vec!["nested".to_string()]);

        // Concurrent writer + reader never observe empty or partial JSON.
        let done = Arc::new(AtomicBool::new(false));
        let reader_done = Arc::clone(&done);
        let reader_path = session_path.clone();
        let reader = thread::spawn(move || {
            let mut reads = 0usize;
            while !reader_done.load(Ordering::Relaxed) {
                match fs::read_to_string(&reader_path) {
                    Ok(raw) => {
                        let parsed: SessionInfo =
                            serde_json::from_str(&raw).expect("never observe partial JSON");
                        assert!(parsed.ws_port == 5259 || parsed.ws_port == 5260);
                        reads += 1;
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                    Err(err) => panic!("unexpected read error: {err}"),
                }
            }
            reads
        });

        for i in 0..80u16 {
            let port = if i % 2 == 0 { 5259 } else { 5260 };
            write_session_file(&session_path, &make_info(port)).expect("atomic overwrite");
        }
        done.store(true, Ordering::Relaxed);
        let reads = reader.join().expect("reader thread");
        assert!(reads > 0, "expected reader to observe session.json");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn handle_rigctl_line_handles_empty_malformed_and_out_of_range_frequencies() {
        let mut st = ServeState::new(5259, "127.0.0.1".to_string(), 4532, true);
        let initial_freq = st.center_freq_hz;

        // Empty / whitespace-only lines emit no reply and keep connection open.
        for blank in ["", "   ", "\t"] {
            assert_eq!(handle_rigctl_line(&mut st, blank), (String::new(), false));
        }

        // Malformed commands return RPRT -1\n without closing or mutating state.
        for bad in [
            "Z",
            "M FM",
            "F",
            "F not_a_num",
            "F -145000000",
            "F NaN",
            "F inf",
            "S 2 VFOA",
            "L SQL abc",
            "L SQL NaN",
            "L SQL inf",
            "l",
        ] {
            assert_eq!(
                handle_rigctl_line(&mut st, bad),
                ("RPRT -1\n".to_string(), false),
                "for command {bad:?}"
            );
            assert_eq!(st.center_freq_hz, initial_freq);
        }

        // Out-of-range frequencies outside \dump_state bounds [100 kHz, 6 GHz] are rejected.
        for oob in ["F 0", "F 99999", "F 6000000001", "F 1e20"] {
            assert_eq!(
                handle_rigctl_line(&mut st, oob),
                ("RPRT -1\n".to_string(), false),
                "for out-of-range command {oob:?}"
            );
            assert_eq!(st.center_freq_hz, initial_freq);
        }

        // Exact lower and upper advertised boundaries are accepted.
        assert_eq!(
            handle_rigctl_line(&mut st, "F 100000"),
            ("RPRT 0\n".to_string(), false)
        );
        assert_eq!(st.center_freq_hz, 100_000.0);
        assert_eq!(
            handle_rigctl_line(&mut st, "F 6000000000"),
            ("RPRT 0\n".to_string(), false)
        );
        assert_eq!(st.center_freq_hz, 6_000_000_000.0);

        // Both short and long quit forms request clean disconnect.
        assert_eq!(handle_rigctl_line(&mut st, "q"), (String::new(), true));
        assert_eq!(handle_rigctl_line(&mut st, "\\quit"), (String::new(), true));
    }

    #[test]
    fn rigctl_tcp_handles_burst_empty_lines_malformed_invalid_utf8_and_clean_disconnect() {
        let dir = std::env::temp_dir().join(format!(
            "cq-sentinel-rigctl-edge-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let session_path = dir.join("session.json");
        let shutdown = ServeShutdownHandle::new();
        let trigger = shutdown.clone();
        let cfg = ServeConfig {
            ws_host: "127.0.0.1".to_string(),
            ws_port: 0,
            rigctl_host: "127.0.0.1".to_string(),
            rigctl_port: 0,
            enable_rigctl: true,
            thin_stream: false,
            session_path: Some(session_path.clone()),
            json_ready: false,
            device: None,
            center_freq_hz: None,
            sample_rate_hz: None,
        };

        let handle = thread::spawn(move || run_serve_with_shutdown(cfg, &shutdown));
        let deadline = Instant::now() + Duration::from_secs(2);
        let info = loop {
            if let Some(info) = crate::mcp::load_session_info(&session_path) {
                break info;
            }
            assert!(Instant::now() < deadline, "timed out waiting for serve");
            thread::sleep(Duration::from_millis(10));
        };
        let rigctl_port = info.rigctl_port.expect("rigctl port");

        // 1. Multi-command burst with blank lines, CRLF, out-of-range F, malformed cmd, valid ops, and q.
        let mut s1 = TcpStream::connect(("127.0.0.1", rigctl_port)).expect("connect rigctl 1");
        s1.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        s1.write_all(
            b"\n   \r\nF 99999\r\nZ\nF 145500000\nf\nM FM 12500\r\nm\nF 6000000001\nf\nq\n",
        )
        .expect("write burst");
        s1.flush().expect("flush burst");
        let mut out1 = String::new();
        s1.read_to_string(&mut out1).expect("read burst until EOF");
        assert_eq!(
            out1,
            "RPRT -1\nRPRT -1\nRPRT 0\n145500000\nRPRT 0\nFM\n12500\nRPRT -1\n145500000\n"
        );

        // 2. Invalid UTF-8 line returns RPRT -1 and leaves connection usable for follow-up commands.
        let mut s2 = TcpStream::connect(("127.0.0.1", rigctl_port)).expect("connect rigctl 2");
        s2.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        let mut r2 = BufReader::new(s2.try_clone().expect("clone"));
        s2.write_all(&[0xff, 0xfe, b'\n']).expect("write bad utf8");
        s2.flush().expect("flush");
        let mut line = String::new();
        r2.read_line(&mut line).expect("read utf8 err");
        assert_eq!(line, "RPRT -1\n");
        s2.write_all(b"f\nq\n").expect("write follow-up");
        s2.flush().expect("flush");
        line.clear();
        r2.read_line(&mut line).expect("read freq");
        assert_eq!(line, "145500000\n");
        line.clear();
        assert_eq!(r2.read_line(&mut line).expect("read eof"), 0);

        // 3. Oversized line (> MAX_RIGCTL_LINE_BYTES) returns RPRT -1 and closes cleanly.
        let mut s3 = TcpStream::connect(("127.0.0.1", rigctl_port)).expect("connect rigctl 3");
        s3.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        s3.write_all(&vec![b'A'; MAX_RIGCTL_LINE_BYTES + 128])
            .expect("write oversized");
        s3.flush().expect("flush");
        let mut out3 = String::new();
        s3.read_to_string(&mut out3).expect("read oversized reply");
        assert_eq!(out3, "RPRT -1\n");

        trigger.request_shutdown();
        let exit = handle.join().expect("serve thread exits cleanly");
        assert_eq!(exit, ExitCode::SUCCESS);
        assert!(!session_path.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    enum MockSourceBehavior {
        Healthy(SimDevice),
        FailRead(HwError),
        FailTune(HwError),
    }

    struct MockSdrSource {
        info: cq_protocol::DeviceInfo,
        behavior: Arc<Mutex<MockSourceBehavior>>,
    }

    impl MockSdrSource {
        fn new(behavior: Arc<Mutex<MockSourceBehavior>>) -> Self {
            let info =
                SimDevice::multi_carrier_preset(145_775_000, 2_048_000, cq_hw::DEFAULT_SIM_SEED)
                    .info()
                    .clone();
            Self { info, behavior }
        }
    }

    fn clone_hw_error(err: &HwError) -> HwError {
        match err {
            HwError::TxOutOfBand { region, freq_hz } => HwError::TxOutOfBand {
                region: *region,
                freq_hz: *freq_hz,
            },
            HwError::TxTimeoutExceeded {
                elapsed_secs,
                max_secs,
            } => HwError::TxTimeoutExceeded {
                elapsed_secs: *elapsed_secs,
                max_secs: *max_secs,
            },
            HwError::DeadmanExpired {
                idle_ms,
                timeout_ms,
            } => HwError::DeadmanExpired {
                idle_ms: *idle_ms,
                timeout_ms: *timeout_ms,
            },
            HwError::InvalidSampleRate(sr) => HwError::InvalidSampleRate(*sr),
            HwError::Unavailable(m) => HwError::Unavailable(m.clone()),
            HwError::Io(m) => HwError::Io(m.clone()),
            HwError::InvalidSigMf(m) => HwError::InvalidSigMf(m.clone()),
            HwError::Protocol(m) => HwError::Protocol(m.clone()),
            HwError::EndOfStream => HwError::EndOfStream,
            HwError::DeviceError(m) => HwError::DeviceError(m.clone()),
        }
    }

    impl SdrBackend for MockSdrSource {
        fn info(&self) -> &cq_protocol::DeviceInfo {
            &self.info
        }

        fn tune(&mut self, center_freq_hz: u64) -> Result<(), HwError> {
            let mut b = self.behavior.lock().unwrap();
            match &mut *b {
                MockSourceBehavior::Healthy(sim) => sim.tune(center_freq_hz),
                MockSourceBehavior::FailTune(err) | MockSourceBehavior::FailRead(err) => {
                    Err(clone_hw_error(err))
                }
            }
        }

        fn set_sample_rate(&mut self, sample_rate_hz: u32) -> Result<(), HwError> {
            let mut b = self.behavior.lock().unwrap();
            match &mut *b {
                MockSourceBehavior::Healthy(sim) => sim.set_sample_rate(sample_rate_hz),
                MockSourceBehavior::FailTune(err) | MockSourceBehavior::FailRead(err) => {
                    Err(clone_hw_error(err))
                }
            }
        }

        fn set_gain(&mut self, gain_db: Option<f32>) -> Result<(), HwError> {
            let mut b = self.behavior.lock().unwrap();
            match &mut *b {
                MockSourceBehavior::Healthy(sim) => sim.set_gain(gain_db),
                MockSourceBehavior::FailTune(err) | MockSourceBehavior::FailRead(err) => {
                    Err(clone_hw_error(err))
                }
            }
        }

        fn read_block(&mut self, num_samples: usize) -> Result<cq_dsp::IqBlock, HwError> {
            let mut b = self.behavior.lock().unwrap();
            match &mut *b {
                MockSourceBehavior::Healthy(sim) => sim.read_block(num_samples),
                MockSourceBehavior::FailRead(err) | MockSourceBehavior::FailTune(err) => {
                    Err(clone_hw_error(err))
                }
            }
        }
    }

    fn ws_test_connect(port: u16) -> (TcpStream, BufReader<TcpStream>) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect ws");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set read timeout");
        write!(
            stream,
            "GET / HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        )
        .expect("write upgrade");
        stream.flush().expect("flush upgrade");
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).expect("read hdr");
            if line == "\r\n" || line.is_empty() {
                break;
            }
        }
        (stream, reader)
    }

    fn ws_test_send_masked(stream: &mut TcpStream, opcode: u8, payload: &[u8]) {
        let mask = [0x11u8, 0x22, 0x33, 0x44];
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x80 | (opcode & 0x0f));
        if payload.len() <= 125 {
            frame.push(0x80 | (payload.len() as u8));
        } else if payload.len() <= 65_535 {
            frame.push(0x80 | 0x7e);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 0x7f);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, &b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i & 3]);
        }
        stream.write_all(&frame).expect("write ws frame");
        stream.flush().expect("flush ws frame");
    }

    fn ws_test_read_frame(reader: &mut BufReader<TcpStream>) -> (u8, Vec<u8>) {
        let mut hdr = [0u8; 2];
        reader.read_exact(&mut hdr).expect("read ws hdr");
        let opcode = hdr[0] & 0x0f;
        let len_code = hdr[1] & 0x7f;
        let len = if len_code == 126 {
            let mut ext = [0u8; 2];
            reader.read_exact(&mut ext).expect("read ws len16");
            usize::from(u16::from_be_bytes(ext))
        } else if len_code == 127 {
            let mut ext = [0u8; 8];
            reader.read_exact(&mut ext).expect("read ws len64");
            u64::from_be_bytes(ext) as usize
        } else {
            usize::from(len_code)
        };
        let mut payload = vec![0u8; len];
        reader.read_exact(&mut payload).expect("read ws payload");
        (opcode, payload)
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn source_error_classification_and_fail_safe_state_transitions() {
        use cq_protocol::{TxSetArmedParams, TxSetPttParams};

        assert_eq!(source_error_kind(&HwError::EndOfStream), "eof");
        assert_eq!(
            source_error_kind(&HwError::Io("connection timed out".to_string())),
            "timeout"
        );
        assert_eq!(
            source_error_kind(&HwError::Io("Resource would block".to_string())),
            "timeout"
        );
        assert_eq!(
            source_error_kind(&HwError::Io("broken pipe".to_string())),
            "io_error"
        );
        assert_eq!(
            source_error_kind(&HwError::Unavailable("no dongle".to_string())),
            "unavailable"
        );
        assert_eq!(
            source_error_kind(&HwError::DeviceError("USB disconnect".to_string())),
            "device_error"
        );
        assert_eq!(
            source_error_kind(&HwError::Protocol("bad header".to_string())),
            "protocol_error"
        );
        assert_eq!(
            source_error_kind(&HwError::InvalidSigMf("truncated".to_string())),
            "invalid_sigmf"
        );
        assert_eq!(
            source_error_kind(&HwError::InvalidSampleRate(0)),
            "invalid_sample_rate"
        );

        let behavior = Arc::new(Mutex::new(MockSourceBehavior::Healthy(
            SimDevice::multi_carrier_preset(145_775_000, 2_048_000, cq_hw::DEFAULT_SIM_SEED),
        )));
        let mut st = ServeState::new(5259, "127.0.0.1".to_string(), 4532, true);
        st.set_source(Box::new(MockSdrSource::new(Arc::clone(&behavior))));
        st.safety_mode = McpSafetyMode::LoopbackTx;
        st.audio_streaming = true;
        assert!(
            call(
                &mut st,
                1,
                BridgeRpcCall::TxSetArmed(TxSetArmedParams { armed: true })
            )
            .ok
        );
        assert!(
            call(
                &mut st,
                2,
                BridgeRpcCall::TxSetPtt(TxSetPttParams { ptt: true })
            )
            .ok
        );

        // Inject mid-stream EOF error: must fail cleanly, disarm TX, and clear running.
        *behavior.lock().unwrap() = MockSourceBehavior::FailRead(HwError::EndOfStream);
        assert_eq!(
            st.try_sample_sfft_and_smtr().unwrap_err(),
            HwError::EndOfStream
        );
        assert!(!st.running);
        assert!(!st.audio_streaming);
        assert!(!st.tx.armed);
        assert!(!st.tx.transmitting);
        assert_eq!(st.tx_pipeline.state(), TxPipelineState::Disarmed);
        assert!(st
            .last_source_error
            .as_deref()
            .unwrap_or_default()
            .contains("end of IQ stream"));
        assert!(st
            .tx
            .last_error
            .as_deref()
            .unwrap_or_default()
            .contains("end of IQ stream"));

        // SCON read failure also returns Err cleanly.
        *behavior.lock().unwrap() =
            MockSourceBehavior::FailRead(HwError::Io("read timed out".to_string()));
        assert!(st.try_build_scon_frame().is_err());
        assert!(st
            .last_source_error
            .as_deref()
            .unwrap_or_default()
            .contains("timed out"));

        // Tune failures reject RPC and rigctl without mutating center_freq_hz.
        let orig_freq = st.center_freq_hz;
        *behavior.lock().unwrap() =
            MockSourceBehavior::FailTune(HwError::DeviceError("USB disconnect".to_string()));
        let rpc_err = call(
            &mut st,
            3,
            BridgeRpcCall::TunerSetFrequency(cq_protocol::TunerSetFrequencyParams {
                freq: 145_500_000.0,
                vfo: None,
                mode: None,
            }),
        );
        assert!(!rpc_err.ok);
        assert!(rpc_err.error.unwrap_or_default().contains("USB disconnect"));
        assert_eq!(st.center_freq_hz, orig_freq);
        assert_eq!(
            handle_rigctl_line(&mut st, "F 145500000"),
            ("RPRT -1\n".to_string(), false)
        );
        assert_eq!(st.center_freq_hz, orig_freq);

        // Recovery clears last_source_error and restores normal streaming.
        *behavior.lock().unwrap() = MockSourceBehavior::Healthy(SimDevice::multi_carrier_preset(
            145_775_000,
            2_048_000,
            cq_hw::DEFAULT_SIM_SEED,
        ));
        let (sfft, _smtr) = st
            .try_sample_sfft_and_smtr()
            .expect("source recovered cleanly");
        assert_eq!(sfft.bins.len(), st.thin_stream.fft_bins as usize);
        assert!(st.last_source_error.is_none());
    }

    #[test]
    fn ws_client_emits_structured_source_error_without_poisoning_mutex() {
        let behavior = Arc::new(Mutex::new(MockSourceBehavior::FailRead(
            HwError::EndOfStream,
        )));
        let state = Arc::new(Mutex::new(ServeState::new(
            0,
            "127.0.0.1".to_string(),
            0,
            false,
        )));
        state
            .lock()
            .unwrap()
            .set_source(Box::new(MockSdrSource::new(Arc::clone(&behavior))));

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ws test");
        let port = listener.local_addr().unwrap().port();
        let st_clone = Arc::clone(&state);
        let server_thread = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            handle_ws_client_with_timeouts(
                stream,
                &st_clone,
                false,
                Duration::from_secs(2),
                Duration::from_secs(2),
            );
        });

        let (mut tx, mut rx) = ws_test_connect(port);

        // 1. source.start hits EndOfStream -> returns RPC ok then structured source.error event.
        ws_test_send_masked(&mut tx, 0x1, br#"{"id":1,"method":"source.start"}"#);
        let (op1, body1) = ws_test_read_frame(&mut rx);
        assert_eq!(op1, 0x1);
        let rpc_resp: Value = serde_json::from_slice(&body1).expect("rpc json");
        assert_eq!(rpc_resp["ok"], true);
        let (op2, body2) = ws_test_read_frame(&mut rx);
        assert_eq!(op2, 0x1);
        let evt1: Value = serde_json::from_slice(&body2).expect("event json");
        assert_eq!(evt1["event"], "source.error");
        assert_eq!(evt1["data"]["kind"], "eof");
        assert_eq!(evt1["data"]["running"], false);

        // 2. b"SYNC" hits timeout -> emits structured timeout source.error event.
        *behavior.lock().unwrap() =
            MockSourceBehavior::FailRead(HwError::Io("connection timed out".to_string()));
        ws_test_send_masked(&mut tx, 0x2, b"SYNC");
        let (op3, body3) = ws_test_read_frame(&mut rx);
        assert_eq!(op3, 0x1);
        let evt2: Value = serde_json::from_slice(&body3).expect("timeout event json");
        assert_eq!(evt2["event"], "source.error");
        assert_eq!(evt2["data"]["kind"], "timeout");
        assert_eq!(evt2["data"]["running"], false);

        // 3. Recovery on the same live connection works without mutex poisoning.
        *behavior.lock().unwrap() = MockSourceBehavior::Healthy(SimDevice::multi_carrier_preset(
            145_775_000,
            2_048_000,
            cq_hw::DEFAULT_SIM_SEED,
        ));
        ws_test_send_masked(&mut tx, 0x2, b"SYNC");
        let (sfft_op, sfft_bytes) = ws_test_read_frame(&mut rx);
        assert_eq!(sfft_op, 0x2);
        assert!(sfft_bytes.starts_with(b"SFFT"));
        let (smtr_op, smtr_bytes) = ws_test_read_frame(&mut rx);
        assert_eq!(smtr_op, 0x2);
        assert!(smtr_bytes.starts_with(b"SMTR"));

        ws_test_send_masked(&mut tx, 0x8, &[]);
        server_thread
            .join()
            .expect("ws server thread exited cleanly");
        assert!(!state.is_poisoned());
        assert_eq!(state.lock().unwrap().clients, 0);
    }

    #[test]
    fn ws_slowloris_handshake_times_out_without_leaking_client_count() {
        let state = Arc::new(Mutex::new(ServeState::new(
            0,
            "127.0.0.1".to_string(),
            0,
            false,
        )));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind slowloris listener");
        let port = listener.local_addr().unwrap().port();
        let st_clone = Arc::clone(&state);
        let server_thread = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            handle_ws_client_with_timeouts(
                stream,
                &st_clone,
                false,
                Duration::from_millis(120),
                Duration::from_millis(120),
            );
        });

        let mut slow_client = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        slow_client
            .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n")
            .expect("partial handshake");
        slow_client.flush().expect("flush partial");

        server_thread
            .join()
            .expect("stalled handshake timed out cleanly");
        assert_eq!(state.lock().unwrap().clients, 0);
        drop(slow_client);
    }

    #[test]
    fn ws_thin_stream_budget_isolates_noisy_client_from_healthy_client() {
        let state = Arc::new(Mutex::new(ServeState::new(
            0,
            "127.0.0.1".to_string(),
            0,
            false,
        )));
        // Compute exact byte budget for one Thin-Stream SFFT+SMTR SYNC burst.
        let one_burst_bytes = {
            let mut st = state.lock().unwrap();
            let (sfft, smtr) = st.try_sample_sfft_and_smtr().expect("sample");
            let sfft_len =
                ThinStreamPacket::new(BinaryFrameTag::Fft, 0, sfft.encode().expect("encode sfft"))
                    .expect("wrap sfft")
                    .encode()
                    .len();
            let smtr_len = ThinStreamPacket::new(BinaryFrameTag::Meter, 1, smtr.encode().to_vec())
                .expect("wrap smtr")
                .encode()
                .len();
            let budget_bytes = (sfft_len + smtr_len) as u32;
            st.thin_stream_budget = ThinStreamBudget::new(budget_bytes);
            budget_bytes
        };
        assert!(one_burst_bytes > 0);

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind isolation listener");
        let port = listener.local_addr().unwrap().port();
        let st_clone = Arc::clone(&state);
        let server_thread = thread::spawn(move || {
            let mut handles = Vec::new();
            for _ in 0..2 {
                let (stream, _) = listener.accept().expect("accept");
                let st = Arc::clone(&st_clone);
                handles.push(thread::spawn(move || {
                    handle_ws_client_with_timeouts(
                        stream,
                        &st,
                        true,
                        Duration::from_secs(2),
                        Duration::from_secs(2),
                    );
                }));
            }
            for h in handles {
                h.join().expect("client thread exited cleanly");
            }
        });

        let (mut a_tx, mut a_rx) = ws_test_connect(port);
        let (mut b_tx, mut b_rx) = ws_test_connect(port);

        // Client A exhausts its own budget on the first SYNC.
        ws_test_send_masked(&mut a_tx, 0x2, b"SYNC");
        assert_eq!(ws_test_read_frame(&mut a_rx).0, 0x2);
        assert_eq!(ws_test_read_frame(&mut a_rx).0, 0x2);

        // Client A sends a second SYNC within the same 1s window; both frames are dropped.
        ws_test_send_masked(&mut a_tx, 0x2, b"SYNC");
        // Follow with a ping so we know the server processed the second SYNC without sending frames.
        ws_test_send_masked(&mut a_tx, 0x9, b"p");
        let (op_after_drop, body_after_drop) = ws_test_read_frame(&mut a_rx);
        assert_eq!(
            op_after_drop, 0xA,
            "Client A's over-budget SYNC must be dropped before pong"
        );
        assert_eq!(body_after_drop, b"p");

        // Healthy Client B MUST still receive its full SFFT + SMTR frames unimpeded!
        ws_test_send_masked(&mut b_tx, 0x2, b"SYNC");
        let (b_op1, b_body1) = ws_test_read_frame(&mut b_rx);
        let (b_op2, b_body2) = ws_test_read_frame(&mut b_rx);
        assert_eq!(b_op1, 0x2);
        assert_eq!(b_op2, 0x2);
        let pkt1 = ThinStreamPacket::decode(&b_body1).expect("valid thin SFFT");
        let pkt2 = ThinStreamPacket::decode(&b_body2).expect("valid thin SMTR");
        assert_eq!(pkt1.header.tag, BinaryFrameTag::Fft);
        assert_eq!(pkt2.header.tag, BinaryFrameTag::Meter);

        assert!(state.lock().unwrap().thin_stream_budget.dropped_frames >= 2);

        ws_test_send_masked(&mut a_tx, 0x8, &[]);
        ws_test_send_masked(&mut b_tx, 0x8, &[]);
        server_thread.join().expect("server thread exited cleanly");
        assert_eq!(state.lock().unwrap().clients, 0);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn rigctl_handles_split_commands_partial_eof_rapid_burst_and_concurrent_disconnect() {
        let mut unit_st = ServeState::new(5259, "127.0.0.1".to_string(), 4532, true);
        // Finite f64 overflowing f32 must be rejected cleanly.
        assert_eq!(
            handle_rigctl_line(&mut unit_st, "L SQL 1e40"),
            ("RPRT -1\n".to_string(), false)
        );
        assert!(unit_st.radio.squelch_level.unwrap().is_finite());

        let state = Arc::new(Mutex::new(ServeState::new(
            0,
            "127.0.0.1".to_string(),
            0,
            true,
        )));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind rigctl edge");
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let st_srv = Arc::clone(&state);
        listener.set_nonblocking(true).expect("nonblocking");
        let server_thread = thread::spawn(move || {
            let mut handles = Vec::new();
            while !stop_srv.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let st = Arc::clone(&st_srv);
                        handles.push(thread::spawn(move || {
                            handle_rigctl_client_with_timeout(
                                stream,
                                &st,
                                Duration::from_millis(500),
                            );
                        }));
                    }
                    Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
            for h in handles {
                let _ = h.join();
            }
        });

        // 1. Zero-byte connect + immediate EOF leaves client_connected false.
        {
            let probe = TcpStream::connect(("127.0.0.1", port)).expect("probe connect");
            drop(probe);
        }

        // 2. Command split across multiple TCP writes (including between \r and \n).
        let mut s_split = TcpStream::connect(("127.0.0.1", port)).expect("split connect");
        s_split
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        let mut r_split = BufReader::new(s_split.try_clone().expect("clone"));
        s_split.write_all(b"F 145").expect("part 1");
        s_split.flush().expect("flush 1");
        thread::sleep(Duration::from_millis(15));
        s_split.write_all(b"250000\r").expect("part 2");
        s_split.flush().expect("flush 2");
        thread::sleep(Duration::from_millis(15));
        s_split.write_all(b"\n").expect("part 3");
        s_split.flush().expect("flush 3");
        let mut line = String::new();
        r_split.read_line(&mut line).expect("read split reply");
        assert_eq!(line, "RPRT 0\n");

        // 3. Partial final command with NO trailing newline followed immediately by EOF.
        let mut s_eof = TcpStream::connect(("127.0.0.1", port)).expect("eof connect");
        s_eof
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        s_eof.write_all(b"f").expect("write partial final cmd");
        s_eof.flush().expect("flush");
        s_eof
            .shutdown(std::net::Shutdown::Write)
            .expect("shutdown write");
        let mut eof_out = String::new();
        s_eof
            .read_to_string(&mut eof_out)
            .expect("read partial reply until EOF");
        assert_eq!(eof_out, "145250000\n");

        // 4. Rapid burst of 100 commands + trailing command after q\n ignored.
        let mut s_burst = TcpStream::connect(("127.0.0.1", port)).expect("burst connect");
        s_burst
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        let mut payload = "f\n".repeat(100);
        payload.push_str("q\nF 145999000\n");
        s_burst.write_all(payload.as_bytes()).expect("write burst");
        s_burst.flush().expect("flush burst");
        let mut burst_out = String::new();
        s_burst
            .read_to_string(&mut burst_out)
            .expect("read burst output");
        assert_eq!(burst_out, "145250000\n".repeat(100));
        assert_eq!(state.lock().unwrap().center_freq_hz, 145_250_000.0);

        // Close remaining split client and confirm clean teardown.
        s_split.write_all(b"q\n").expect("quit split");
        s_split.flush().expect("flush quit");
        drop(r_split);
        drop(s_split);

        let deadline = Instant::now() + Duration::from_secs(2);
        while state.lock().unwrap().rigctl_clients != 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        {
            let st = state.lock().unwrap();
            assert_eq!(st.rigctl_clients, 0);
            assert_eq!(st.rigctl.client_connected, Some(false));
        }

        stop.store(true, Ordering::SeqCst);
        server_thread.join().expect("rigctl server joined");
    }

    #[test]
    fn serve_state_new_with_source_seeds_device_metadata_and_releases_lease() {
        let custom_freq = 433_920_000u64;
        let custom_rate = 1_536_000u32;
        let dev_id = "custom:mock0";
        let sim =
            SimDevice::multi_carrier_preset(custom_freq, custom_rate, 7).with_device_id(dev_id);
        let mut st = ServeState::new_with_source(
            5259,
            "127.0.0.1".to_string(),
            4532,
            true,
            Box::new(sim),
            custom_freq,
            custom_rate,
        );

        let snap = st.snapshot();
        assert_eq!(snap.center_freq, custom_freq as f64);
        assert_eq!(snap.sample_rate, f64::from(custom_rate));
        assert_eq!(snap.view_bandwidth, f64::from(custom_rate));
        assert_eq!(snap.selected_source.as_deref(), Some(dev_id));
        assert_eq!(snap.sources, vec![dev_id.to_string()]);
        let schema = snap.hardware_schema.expect("hardware schema present");
        assert_eq!(schema.source, dev_id);
        assert_eq!(schema.selected_device, dev_id);
        assert_eq!(schema.devices, vec![dev_id.to_string()]);
        assert_eq!(schema.sample_rate, u64::from(custom_rate));
        assert!(schema.sample_rates.contains(&u64::from(custom_rate)));
        assert!(st.active_lease_id.is_some());

        st.graceful_teardown();
        assert!(st.active_lease_id.is_none());
        assert!(!st.running);
        assert!(st.arbiter.active_lease(dev_id).is_none());
    }

    #[test]
    fn source_set_params_propagates_sample_rate_errors_without_mutating_state() {
        struct RejectRateSource {
            inner: SimDevice,
        }
        impl SdrBackend for RejectRateSource {
            fn info(&self) -> &cq_protocol::DeviceInfo {
                self.inner.info()
            }
            fn tune(&mut self, hz: u64) -> Result<(), HwError> {
                self.inner.tune(hz)
            }
            fn set_sample_rate(&mut self, rate: u32) -> Result<(), HwError> {
                Err(HwError::InvalidSampleRate(rate))
            }
            fn set_gain(&mut self, g: Option<f32>) -> Result<(), HwError> {
                self.inner.set_gain(g)
            }
            fn read_block(&mut self, n: usize) -> Result<cq_dsp::IqBlock, HwError> {
                self.inner.read_block(n)
            }
        }

        let sim = SimDevice::multi_carrier_preset(145_775_000, 1_024_000, 9)
            .with_device_id("mock:reject-rate");
        let mut st = ServeState::new_with_source(
            5259,
            "127.0.0.1".to_string(),
            4532,
            false,
            Box::new(RejectRateSource { inner: sim }),
            145_775_000,
            1_024_000,
        );
        let resp = handle_bridge_rpc(
            &mut st,
            BridgeRpcRequest {
                id: 1,
                call: BridgeRpcCall::SourceSetParams(cq_protocol::SourceSetParams {
                    source: None,
                    key: Some("sampleRate".to_string()),
                    value: Some(json!(999_999)),
                    params: None,
                }),
            },
        );
        assert!(!resp.ok);
        assert_eq!(st.sample_rate_hz, 1_024_000.0);
        assert_eq!(st.view_bandwidth, 1_024_000.0);
        assert!(!st.running);
        assert!(st.last_source_error.is_some());
    }

    struct DynamicToneSource {
        info: cq_protocol::DeviceInfo,
        tone_bin_frac: Arc<Mutex<f32>>,
        amp: Arc<Mutex<f32>>,
        clip_half: Arc<AtomicBool>,
        inject_nan: Arc<AtomicBool>,
        center_freq_hz: u64,
        sample_rate_hz: u32,
        phase_cursor: u64,
        seq: u64,
    }

    impl DynamicToneSource {
        #[allow(clippy::too_many_arguments)]
        fn new(
            id: &str,
            driver: &str,
            center_freq_hz: u64,
            sample_rate_hz: u32,
            tone_bin_frac: Arc<Mutex<f32>>,
            amp: Arc<Mutex<f32>>,
            clip_half: Arc<AtomicBool>,
            inject_nan: Arc<AtomicBool>,
        ) -> Self {
            Self {
                info: cq_protocol::DeviceInfo {
                    id: id.to_string(),
                    label: format!("{driver} mock"),
                    driver: driver.to_string(),
                    min_freq_hz: 24_000_000,
                    max_freq_hz: 1_766_000_000,
                    max_sample_rate_hz: 3_200_000,
                    role: cq_protocol::DeviceRole::Shared,
                    can_tx: false,
                },
                tone_bin_frac,
                amp,
                clip_half,
                inject_nan,
                center_freq_hz,
                sample_rate_hz,
                phase_cursor: 0,
                seq: 0,
            }
        }
    }

    impl SdrBackend for DynamicToneSource {
        fn info(&self) -> &cq_protocol::DeviceInfo {
            &self.info
        }

        fn tune(&mut self, center_freq_hz: u64) -> Result<(), HwError> {
            self.center_freq_hz = center_freq_hz;
            Ok(())
        }

        fn set_sample_rate(&mut self, sample_rate_hz: u32) -> Result<(), HwError> {
            self.sample_rate_hz = sample_rate_hz;
            Ok(())
        }

        fn set_gain(&mut self, _gain_db: Option<f32>) -> Result<(), HwError> {
            Ok(())
        }

        fn read_block(&mut self, num_samples: usize) -> Result<cq_dsp::IqBlock, HwError> {
            let frac = *self.tone_bin_frac.lock().unwrap();
            let amp = *self.amp.lock().unwrap();
            let clip_half = self.clip_half.load(Ordering::Relaxed);
            let inject_nan = self.inject_nan.load(Ordering::Relaxed);
            let mut samples = Vec::with_capacity(num_samples);
            for i in 0..num_samples {
                if inject_nan && i == 0 {
                    let mut s = cq_hw::cu8_to_complex(128, 128);
                    s.re = f32::NAN;
                    samples.push(s);
                    self.phase_cursor = self.phase_cursor.wrapping_add(1);
                    continue;
                }
                if clip_half && i % 2 == 0 {
                    samples.push(cq_hw::cu8_to_complex(255, 128));
                    self.phase_cursor = self.phase_cursor.wrapping_add(1);
                    continue;
                }
                let phase = std::f32::consts::TAU * frac * (self.phase_cursor as f32);
                let mut s = cq_hw::cu8_to_complex(128, 128);
                s.re = amp * phase.cos();
                s.im = amp * phase.sin();
                samples.push(s);
                self.phase_cursor = self.phase_cursor.wrapping_add(1);
            }
            let seq = self.seq;
            self.seq = self.seq.wrapping_add(1);
            Ok(cq_dsp::IqBlock::new(
                samples,
                self.center_freq_hz,
                self.sample_rate_hz,
                0,
                seq,
                false,
            ))
        }
    }

    fn peak_bin_of(bins: &[f32]) -> (usize, f32) {
        bins.iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, &v)| (i, v))
            .expect("non-empty bins")
    }

    #[test]
    fn try_sample_sfft_and_smtr_tracks_live_iq_clip_ratio_window_and_scon_snr() {
        let tone_frac = Arc::new(Mutex::new(-0.25_f32)); // -fs/4 -> FFT-shifted bin 256
        let amp = Arc::new(Mutex::new(0.2_f32));
        let clip_half = Arc::new(AtomicBool::new(false));
        let inject_nan = Arc::new(AtomicBool::new(false));

        let src = DynamicToneSource::new(
            "rtl_tcp:127.0.0.1:1234",
            "rtl_tcp",
            100_000_000,
            2_048_000,
            Arc::clone(&tone_frac),
            Arc::clone(&amp),
            Arc::clone(&clip_half),
            Arc::clone(&inject_nan),
        );
        let mut st = ServeState::new_with_source(
            0,
            "127.0.0.1".to_string(),
            0,
            false,
            Box::new(src),
            100_000_000,
            2_048_000,
        );

        // 1. Low-amplitude tone at -fs/4 (bin 256).
        let (sfft1, smtr1) = st.try_sample_sfft_and_smtr().expect("sample 1");
        let (peak1, _) = peak_bin_of(&sfft1.bins);
        assert!(peak1.abs_diff(256) <= 1, "expected ~256, got {peak1}");
        assert!((smtr1.peak_mag - 0.2).abs() < 0.01);
        assert_eq!(smtr1.clip_ratio, 0.0);
        let scon1 = st.try_build_scon_frame().expect("scon 1");
        assert_eq!(scon1.snr_db, smtr1.vfo_snr_db);

        // 2. Shift input IQ to stronger tone at +fs/8 (bin 640).
        *tone_frac.lock().unwrap() = 0.125;
        *amp.lock().unwrap() = 0.6;
        let (sfft2, smtr2) = st.try_sample_sfft_and_smtr().expect("sample 2");
        let (peak2, _) = peak_bin_of(&sfft2.bins);
        assert!(peak2.abs_diff(640) <= 1, "expected ~640, got {peak2}");
        assert!(smtr2.peak_mag > smtr1.peak_mag + 0.35);
        assert!(smtr2.rms_dbfs > smtr1.rms_dbfs + 8.0);
        assert!(smtr2.vfo_snr_db > 15.0);
        assert_eq!(smtr2.clip_ratio, 0.0);
        let scon2 = st.try_build_scon_frame().expect("scon 2");
        assert_eq!(scon2.snr_db, smtr2.vfo_snr_db);

        // 3. Window selection in frontend.configure affects sidelobe leakage on non-bin tone.
        *tone_frac.lock().unwrap() = 0.125 + 0.5 / 1024.0;
        st.frontend.fft_window = Some(FftWindow::Blackman);
        let (sfft_bh, _) = st.try_sample_sfft_and_smtr().expect("sample blackman");
        st.frontend.fft_window = Some(FftWindow::Rectangular);
        let (sfft_rect, _) = st.try_sample_sfft_and_smtr().expect("sample rect");
        assert!(
            sfft_rect.bins[200] > sfft_bh.bins[200] + 15.0,
            "expected higher spectral leakage with Rectangular window than BlackmanHarris: rect={}, bh={}",
            sfft_rect.bins[200],
            sfft_bh.bins[200]
        );

        // 4. Clipped samples report accurate clip_ratio.
        *tone_frac.lock().unwrap() = 0.125;
        *amp.lock().unwrap() = 0.4;
        clip_half.store(true, Ordering::Relaxed);
        let (_, smtr_clip) = st.try_sample_sfft_and_smtr().expect("sample clipped");
        assert!(
            (smtr_clip.clip_ratio - 0.5).abs() < 0.01,
            "expected clip_ratio ~0.5, got {}",
            smtr_clip.clip_ratio
        );
        assert!(smtr_clip.peak_mag >= 0.999);

        // 5. Non-finite sample yields finite peak_mag/clip_ratio and valid encoded SMTR frame.
        clip_half.store(false, Ordering::Relaxed);
        inject_nan.store(true, Ordering::Relaxed);
        let (_, smtr_nan) = st.try_sample_sfft_and_smtr().expect("sample nan");
        assert!(smtr_nan.peak_mag.is_finite());
        assert!(smtr_nan.rms_dbfs.is_finite());
        assert!(smtr_nan.clip_ratio.is_finite());
        assert!(smtr_nan.vfo_snr_db.is_finite());
        assert!(smtr_nan.clip_ratio > 0.0);
        assert!(SmtrFrame::decode(&smtr_nan.encode()).is_ok());

        // 6. set_source updates selected_source, swaps arbiter lease, and clears last_vfo_snr_db.
        let replacement = SimDevice::multi_carrier_preset(100_000_000, 2_048_000, 42)
            .with_device_id("mock:swapped");
        st.set_source(Box::new(replacement));
        assert_eq!(st.selected_source, "mock:swapped");
        assert_eq!(st.last_vfo_snr_db, 0.0);
        assert!(st.arbiter.active_lease("rtl_tcp:127.0.0.1:1234").is_none());
        assert!(st.arbiter.active_lease("mock:swapped").is_some());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn ws_source_start_stream_stop_lifecycle_and_device_exposure() {
        let tone_frac = Arc::new(Mutex::new(-0.25_f32));
        let amp = Arc::new(Mutex::new(0.25_f32));
        let clip_half = Arc::new(AtomicBool::new(false));
        let inject_nan = Arc::new(AtomicBool::new(false));
        let dev_id = "rtl_tcp:127.0.0.1:1234";

        let src = DynamicToneSource::new(
            dev_id,
            "rtl_tcp",
            100_000_000,
            2_048_000,
            Arc::clone(&tone_frac),
            Arc::clone(&amp),
            Arc::clone(&clip_half),
            Arc::clone(&inject_nan),
        );
        let state = Arc::new(Mutex::new(ServeState::new_with_source(
            0,
            "127.0.0.1".to_string(),
            0,
            false,
            Box::new(src),
            100_000_000,
            2_048_000,
        )));

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind lifecycle listener");
        let port = listener.local_addr().unwrap().port();
        let st_clone = Arc::clone(&state);
        let server_thread = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            handle_ws_client_with_timeouts(
                stream,
                &st_clone,
                false,
                Duration::from_secs(2),
                Duration::from_secs(2),
            );
        });

        let (mut tx, mut rx) = ws_test_connect(port);

        // engine.getState exposes active rtl_tcp device URI cleanly.
        ws_test_send_masked(&mut tx, 0x1, br#"{"id":1,"method":"engine.getState"}"#);
        let (op, body) = ws_test_read_frame(&mut rx);
        assert_eq!(op, 0x1);
        let st_json: Value = serde_json::from_slice(&body).expect("state json");
        assert_eq!(st_json["result"]["selectedSource"], dev_id);
        assert_eq!(st_json["result"]["sources"], json!([dev_id]));
        assert_eq!(st_json["result"]["hardwareSchema"]["source"], dev_id);
        assert_eq!(
            st_json["result"]["hardwareSchema"]["selectedDevice"],
            dev_id
        );
        assert_eq!(
            st_json["result"]["hardwareSchema"]["devices"],
            json!([dev_id])
        );

        // source.start emits RPC ok + 5 binary frames reflecting live IQ.
        ws_test_send_masked(&mut tx, 0x1, br#"{"id":2,"method":"source.start"}"#);
        let (op, body) = ws_test_read_frame(&mut rx);
        assert_eq!(op, 0x1);
        let start_json: Value = serde_json::from_slice(&body).expect("start json");
        assert_eq!(start_json["result"]["running"], true);

        let (op1, f1) = ws_test_read_frame(&mut rx);
        let (op2, f2) = ws_test_read_frame(&mut rx);
        let (op3, f3) = ws_test_read_frame(&mut rx);
        let (op4, f4) = ws_test_read_frame(&mut rx);
        let (op5, f5) = ws_test_read_frame(&mut rx);
        assert_eq!([op1, op2, op3, op4, op5], [0x2; 5]);
        assert_eq!(
            [f1.len(), f2.len(), f3.len(), f4.len(), f5.len()],
            [4128, 20, 144, 144, 40]
        );

        let sfft1 = SfftFrame::decode(&f1).expect("sfft1");
        let smtr1 = SmtrFrame::decode(&f2).expect("smtr1");
        let scon1 = SconFrame::decode(&f4).expect("scon1");
        let (peak1, _) = peak_bin_of(&sfft1.bins);
        assert!(
            peak1.abs_diff(256) <= 1,
            "expected peak near 256, got {peak1}"
        );
        assert_eq!(scon1.snr_db, smtr1.vfo_snr_db);

        // Mutate live IQ input and pull SYNC snapshot: spectrum and power must update.
        *tone_frac.lock().unwrap() = 0.25; // +fs/4 -> bin 768
        *amp.lock().unwrap() = 0.7;
        ws_test_send_masked(&mut tx, 0x2, b"SYNC");
        let (sop1, sf1) = ws_test_read_frame(&mut rx);
        let (sop2, sf2) = ws_test_read_frame(&mut rx);
        assert_eq!([sop1, sop2], [0x2, 0x2]);
        let sfft2 = SfftFrame::decode(&sf1).expect("sfft2");
        let smtr2 = SmtrFrame::decode(&sf2).expect("smtr2");
        let (peak2, _) = peak_bin_of(&sfft2.bins);
        assert!(
            peak2.abs_diff(768) <= 1,
            "expected peak near 768, got {peak2}"
        );
        assert!(smtr2.peak_mag > smtr1.peak_mag + 0.3);
        assert!(smtr2.rms_dbfs > smtr1.rms_dbfs + 6.0);

        // source.stop halts further emission while keeping RPC immediately responsive.
        ws_test_send_masked(&mut tx, 0x1, br#"{"id":3,"method":"source.stop"}"#);
        let (stop_op, stop_body) = ws_test_read_frame(&mut rx);
        assert_eq!(stop_op, 0x1);
        let stop_json: Value = serde_json::from_slice(&stop_body).expect("stop json");
        assert_eq!(stop_json["ok"], true);
        assert_eq!(stop_json["result"]["running"], false);

        ws_test_send_masked(&mut tx, 0x1, br#"{"id":4,"method":"bridge.ping"}"#);
        let (ping_op, ping_body) = ws_test_read_frame(&mut rx);
        assert_eq!(
            ping_op, 0x1,
            "RPC after source.stop must not be preceded by stray binary frames"
        );
        let ping_json: Value = serde_json::from_slice(&ping_body).expect("ping json");
        assert_eq!(ping_json["result"]["pong"], true);

        ws_test_send_masked(&mut tx, 0x1, br#"{"id":5,"method":"engine.getState"}"#);
        let (gs_op, gs_body) = ws_test_read_frame(&mut rx);
        assert_eq!(gs_op, 0x1);
        let gs_json: Value = serde_json::from_slice(&gs_body).expect("getState after stop");
        assert_eq!(gs_json["result"]["running"], false);
        assert_eq!(gs_json["result"]["hardwareSchema"]["running"], false);

        // Clean restart via source.start resumes fresh frames with advancing seq.
        let seq_before = SimgFrame::decode(&f5).expect("simg1").seq;
        ws_test_send_masked(&mut tx, 0x1, br#"{"id":6,"method":"source.start"}"#);
        let (restart_op, restart_body) = ws_test_read_frame(&mut rx);
        assert_eq!(restart_op, 0x1);
        let restart_json: Value = serde_json::from_slice(&restart_body).expect("restart json");
        assert_eq!(restart_json["result"]["running"], true);
        for _ in 0..4 {
            assert_eq!(ws_test_read_frame(&mut rx).0, 0x2);
        }
        let (r5_op, r5) = ws_test_read_frame(&mut rx);
        assert_eq!(r5_op, 0x2);
        assert!(SimgFrame::decode(&r5).expect("simg2").seq > seq_before);

        ws_test_send_masked(&mut tx, 0x8, &[]);
        server_thread.join().expect("lifecycle server joined");
        let st = state.lock().unwrap();
        assert_eq!(st.clients, 0);
        assert!(st.last_source_error.is_none());
        assert!(st.arbiter.active_lease(dev_id).is_some());
    }
}
