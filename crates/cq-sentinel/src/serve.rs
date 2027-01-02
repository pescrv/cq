//! `cq-sentinel serve` — `SDRStudio` Bridge WebSocket backend (`SFFT`, `SAUD`, `SMTR`, `SCON`,
//! RPC dispatch), Thin-Stream framing, `rigctl` TCP server (`:4532`), and
//! `$XDG_RUNTIME_DIR/cq-sentinel/session.json` registration.
//!
//! The SDR is owned by a [`cq_engine::LivePipeline`]; clients only ever read what it publishes.
//! `SFFT`/`SMTR` answer a binary `SYNC` with the latest live frame, `SAUD` is pushed to clients
//! that enabled `audio.configure`. Features without an implementation return `ok: false`.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::history;
use crate::serve_decoders::{Decoders, EventHub, LoraChoice, Outbox};
use cq_dsp::{CwModulator, DeEmphasis, WindowType};
use cq_engine::{
    AudioChunk, ChannelSettings, DeviceArbiter, LiveError, LiveFrame, LiveHandle, LiveMode,
    LivePipeline, LiveSource, LiveStatus, ObserverLocation, RecordingInfo, SpectrumSettings,
    TxPipeline, TxPipelineState, LIVE_AUDIO_RATE_HZ, MAX_REPLAY_DURATION_SECS,
    MIN_REPLAY_DURATION_SECS, USABLE_PASSBAND_RATIO,
};
use cq_hw::{HwError, SdrBackend, SigMfSource, SimDevice, TxSafetyInterlock};
use cq_protocol::{
    parse_rigctl_command, AprsIgateConfigureParams, AprsIgateStatus, BinaryFrameTag,
    BridgePingResult, BridgeRemoteState, BridgeRpcCall, BridgeRpcEvent, BridgeRpcRequest,
    BridgeRpcResponse, DecodersListResult, FftWindow, FrontendConfigureParams,
    HardwareControlOption, HardwareControlSchema, HardwareSourceSchema, ItuRegion, LeasePriority,
    McpSafetyMode, RadioState, RecorderState, ReplayDumpResult, ReplayState, RigctlCommand,
    RigctlResponse, RigctlState, SaudFrame, SconFrame, SfftEncoding, SfftFrame, SigmfAnnotation,
    SigmfState, SmtrFrame, ThinStreamBudget, ThinStreamConfig, ThinStreamPacket, TxBackend,
    TxModMode, TxState, VfoSummary,
};
use serde_json::{json, Value};

use crate::access::{self, AccessPolicy, Token, TOKEN_ENV_VAR};
use crate::cli_ops::open_source;
use crate::input::{autodetected_device, resolve_device_uri, DeviceUri};
use crate::mcp::{default_session_path, SessionInfo};
use crate::satellites::TleStore;
use crate::station::Station;
use crate::ws::{self, WsMessage};

/// Time allowed for the capture thread to apply a tune/gain/start/stop command.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(2);

/// Time allowed for connecting to a network receiver or opening a recording.
const OPEN_TIMEOUT: Duration = Duration::from_secs(12);

/// How long `SYNC` waits for the first frame after a start or retune.
const FRAME_TIMEOUT: Duration = Duration::from_secs(1);

/// Audio queued per client before the oldest chunk is discarded (240 ms).
const CLIENT_AUDIO_CHUNKS: usize = 12;

/// Raw 48 kHz PCM16 mono plus framing, which the Thin-Stream budget must leave room for.
const SAUD_BITRATE_KBPS: u16 = 800;

/// Maximum number of VFOs a client may create.
const MAX_VFOS: usize = 32;

#[path = "serve_sweep.rs"]
mod sweeping;

/// IQ blocks queued for the signal detector, about 2.5 s.
const HISTORY_IQ_BLOCKS: usize = 256;

/// Overrides the directory for recordings and replay dumps.
const DATA_DIR_ENV: &str = "CQ_SENTINEL_DATA_DIR";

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
/// Offset of the FM carrier in [`SimDevice::multi_carrier_preset`].
const SIM_NFM_OFFSET_HZ: i32 = 12_500;

/// Default spectrum FPS when `--spectrum-fps` is omitted and `--thin-stream` is enabled.
const DEFAULT_THIN_STREAM_SPECTRUM_FPS: u32 = 20;
/// Default spectrum FPS when `--spectrum-fps` is omitted and `--thin-stream` is disabled.
const DEFAULT_SPECTRUM_FPS: u32 = 30;

/// Atomic snapshot of spectrum stream parameters shared between `ServeState` and client push threads
/// so `push_live_data` never contends on `Mutex<ServeState>`.
struct SpectrumStreamParams {
    fft_min_bits: AtomicU32,
    fft_max_bits: AtomicU32,
    fft_rate_hz: AtomicU32,
    thin_limit_bps: AtomicU32,
    thin_dropped_frames: AtomicU64,
}

impl SpectrumStreamParams {
    fn new(min_db: f32, max_db: f32, rate_hz: u32, limit_bps: u32) -> Self {
        Self {
            fft_min_bits: AtomicU32::new(min_db.to_bits()),
            fft_max_bits: AtomicU32::new(max_db.to_bits()),
            fft_rate_hz: AtomicU32::new(rate_hz.clamp(1, 120)),
            thin_limit_bps: AtomicU32::new(limit_bps),
            thin_dropped_frames: AtomicU64::new(0),
        }
    }

    fn range(&self) -> (f32, f32) {
        (
            f32::from_bits(self.fft_min_bits.load(Ordering::Relaxed)),
            f32::from_bits(self.fft_max_bits.load(Ordering::Relaxed)),
        )
    }

    fn set_range(&self, min_db: f32, max_db: f32) {
        self.fft_min_bits.store(min_db.to_bits(), Ordering::Relaxed);
        self.fft_max_bits.store(max_db.to_bits(), Ordering::Relaxed);
    }

    fn rate_hz(&self) -> u32 {
        self.fft_rate_hz.load(Ordering::Relaxed).clamp(1, 120)
    }

    fn set_rate_hz(&self, rate_hz: u32) {
        self.fft_rate_hz
            .store(rate_hz.clamp(1, 120), Ordering::Relaxed);
    }

    fn limit_bps(&self) -> u32 {
        self.thin_limit_bps.load(Ordering::Relaxed)
    }

    fn set_limit_bps(&self, limit_bps: u32) {
        self.thin_limit_bps.store(limit_bps, Ordering::Relaxed);
    }

    fn record_drops(&self, count: u64) {
        if count > 0 {
            self.thin_dropped_frames.fetch_add(count, Ordering::Relaxed);
        }
    }

    fn take_drops(&self) -> u64 {
        self.thin_dropped_frames.swap(0, Ordering::Relaxed)
    }
}

/// Configuration for `cq-sentinel serve`.
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)] // independent command-line switches
pub struct ServeConfig {
    pub ws_host: String,
    pub ws_port: u16,
    pub rigctl_host: String,
    pub rigctl_port: u16,
    pub enable_rigctl: bool,
    pub thin_stream: bool,
    pub spectrum_fps: Option<u32>,
    pub session_path: Option<PathBuf>,
    pub json_ready: bool,
    pub device: Option<String>,
    pub center_freq_hz: Option<u64>,
    pub sample_rate_hz: Option<u32>,
    /// Start a replayed recording again when it ends, instead of stopping.
    pub loop_recordings: bool,
    /// Token clients must present. Required to bind outside loopback.
    pub token: Option<Token>,
    pub allow_origins: Vec<String>,
    pub allow_hosts: Vec<String>,
    /// Accept a non-loopback `rigctl_host` although `rigctl` has no authentication.
    pub allow_unauthenticated_rigctl: bool,
    /// Where the receiver is, if configured.
    pub station: Option<Station>,
}

/// Whether every address `host` resolves to stays on this machine.
fn is_loopback_bind(host: &str, port: u16) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    (host, port)
        .to_socket_addrs()
        .is_ok_and(|mut addrs| addrs.all(|a| a.ip().is_loopback()))
}

/// The access rules, or why this combination of binds and credentials must not start.
fn access_policy(cfg: &ServeConfig) -> Result<AccessPolicy, String> {
    let policy = AccessPolicy::new(cfg.token.clone(), &cfg.allow_origins, &cfg.allow_hosts)?;
    if !policy.has_token() && !is_loopback_bind(&cfg.ws_host, cfg.ws_port) {
        return Err(format!(
            "--host {} is not loopback: set a token in the {TOKEN_ENV_VAR} environment variable",
            cfg.ws_host
        ));
    }
    if cfg.enable_rigctl
        && !cfg.allow_unauthenticated_rigctl
        && !is_loopback_bind(&cfg.rigctl_host, cfg.rigctl_port)
    {
        return Err(format!(
            "--rigctl-host {} is not loopback and rigctl has no authentication: use --no-rigctl, or \
             --allow-unauthenticated-rigctl if everyone on that network may tune the receiver",
            cfg.rigctl_host
        ));
    }
    Ok(policy)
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

/// Opens a source at a center frequency and sample rate. Recordings ignore both.
type SourceFactory = cq_engine::SourceReopener;

/// A source `source.select` can switch to.
struct KnownSource {
    id: String,
    /// `None` for injected sources, which cannot be reopened.
    factory: Option<SourceFactory>,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    recording: Option<LoadedRecording>,
}

/// Metadata of a `SigMF` recording used as the source.
#[derive(Debug, Clone)]
struct LoadedRecording {
    meta_path: String,
    data_path: String,
    samples: u64,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    annotations: Vec<SigmfAnnotation>,
}

/// Shared mutable backend state exposed over WebSocket RPC and `rigctl` TCP.
#[allow(clippy::struct_excessive_bools)]
pub struct ServeState {
    /// Replayed recordings start again when they end.
    loop_recordings: bool,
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
    decoders: Decoders,
    pub replay: ReplayState,
    last_dump: Option<SigmfState>,
    pub rigctl: RigctlState,
    rigctl_clients: usize,
    pub aprs_igate: AprsIgateStatus,
    pub safety_mode: McpSafetyMode,
    pub tx: TxState,
    pub tx_pipeline: TxPipeline,
    pub thin_stream: ThinStreamConfig,
    pub thin_stream_enabled: bool,
    pub thin_stream_budget: ThinStreamBudget,
    stream_params: Arc<SpectrumStreamParams>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub thin_stream_window_start: Instant,
    pub audio_streaming: bool,
    pub audio_vfo: Option<String>,
    pub arbiter: DeviceArbiter,
    pub active_lease_id: Option<u64>,
    pub last_source_error: Option<String>,
    pub live: LivePipeline,
    sources: Vec<KnownSource>,
    active_source: usize,
    source_errors_seen: u64,
    /// Radio settings of the VFOs that are not selected.
    parked_radios: BTreeMap<String, RadioState>,
    audio_clients: usize,
    data_dir: Option<PathBuf>,
    satellites: Arc<TleStore>,
    /// Reported by `engine.getState`; `satellite.passes` is computed for it.
    station: Option<Station>,
    watching: sweeping::Watching,
}

/// `$CQ_SENTINEL_DATA_DIR`, else `$XDG_DATA_HOME/cq-sentinel`, else `~/.local/share/cq-sentinel`.
fn default_data_dir() -> Option<PathBuf> {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    absolute(DATA_DIR_ENV)
        .or_else(|| absolute("XDG_DATA_HOME").map(|p| p.join("cq-sentinel")))
        .or_else(|| absolute("HOME").map(|p| p.join(".local/share/cq-sentinel")))
}

static OUTPUT_SEQ: AtomicU64 = AtomicU64::new(0);

/// Read a recording's metadata without keeping it open.
fn inspect_recording(path: &str) -> Result<LoadedRecording, HwError> {
    let source = SigMfSource::open(path)?;
    let pair = cq_hw::SigMfPathPair::resolve(path);
    let bytes = fs::metadata(&pair.data)
        .map_err(|e| HwError::Io(format!("failed to stat '{}': {e}", pair.data.display())))?
        .len();
    let samples = bytes / source.data_type().bytes_per_sample() as u64;
    if samples == 0 {
        return Err(HwError::InvalidSigMf(format!(
            "'{}' contains no samples",
            pair.data.display()
        )));
    }
    let meta = source.meta();
    let center = meta
        .captures
        .first()
        .and_then(|c| c.frequency)
        .filter(|f| (0.0..=MAX_RPC_FREQ_HZ).contains(f))
        .unwrap_or(0.0);
    let rate = source.info().max_sample_rate_hz;
    let half = f64::from(rate) * 0.5;
    let annotations = meta
        .annotations
        .iter()
        .map(|a| SigmfAnnotation {
            label: a.label.clone().unwrap_or_default(),
            freq_lower_hz: a.freq_lower_edge.unwrap_or(center - half),
            freq_upper_hz: a.freq_upper_edge.unwrap_or(center + half),
            sample_start: Some(a.sample_start),
            sample_count: a.sample_count,
            comment: a.comment.clone(),
        })
        .collect();
    Ok(LoadedRecording {
        meta_path: pair.meta.display().to_string(),
        data_path: pair.data.display().to_string(),
        samples,
        center_freq_hz: center.round() as u64,
        sample_rate_hz: rate,
        annotations,
    })
}

/// Factory replaying a recording from its beginning, labelled with the given parameters.
fn recording_factory(
    path: String,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    looping: bool,
) -> SourceFactory {
    Arc::new(move |_, _| {
        let mut source = SigMfSource::open(&path)?;
        source.set_loop(looping);
        source.tune(center_freq_hz)?;
        source.set_sample_rate(sample_rate_hz)?;
        Ok(LiveSource::new(
            Box::new(source),
            center_freq_hz,
            sample_rate_hz,
        ))
    })
}

fn is_recording(driver: &str) -> bool {
    driver == "sigmf"
}

fn radio_defaults(vfo: &str, mode: &str, bandwidth: f64) -> RadioState {
    RadioState {
        available: true,
        instance: Some(vfo.to_string()),
        mode: Some(mode.to_string()),
        bandwidth: Some(bandwidth as f32),
        squelch_enabled: Some(false),
        squelch_level: Some(-60.0),
        deemphasis_us: Some(50),
        nb_enabled: Some(false),
        fmnr_enabled: Some(false),
        high_pass: Some(false),
    }
}

fn check_mode_bandwidth(mode: LiveMode, bandwidth_hz: f64) -> Result<(), String> {
    let (min, max) = mode.bandwidth_range_hz();
    if (f64::from(min)..=f64::from(max)).contains(&bandwidth_hz) {
        Ok(())
    } else {
        Err(format!(
            "bandwidth {bandwidth_hz} Hz is outside {min}..={max} Hz for this mode"
        ))
    }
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

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new_with_source(
        ws_port: u16,
        rigctl_host: String,
        rigctl_port: u16,
        enable_rigctl: bool,
        source: Box<dyn SdrBackend>,
        center_freq_hz: u64,
        sample_rate_hz: u32,
    ) -> Self {
        Self::new_with_live_source(
            ws_port,
            rigctl_host,
            rigctl_port,
            enable_rigctl,
            LiveSource::new(source, center_freq_hz, sample_rate_hz),
        )
    }

    #[allow(clippy::too_many_lines)]
    fn new_with_live_source(
        ws_port: u16,
        rigctl_host: String,
        rigctl_port: u16,
        enable_rigctl: bool,
        source: LiveSource,
    ) -> Self {
        let (center_freq_hz, sample_rate_hz) = (source.center_freq_hz, source.sample_rate_hz);
        let dev_info = source.backend.info().clone();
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

        let thin_stream = ThinStreamConfig {
            fft_fps: DEFAULT_SPECTRUM_FPS as u8,
            audio_bitrate_kbps: SAUD_BITRATE_KBPS,
            ..ThinStreamConfig::default()
        };
        let limit_bps = thin_stream.estimated_bytes_per_sec();
        let budget = ThinStreamBudget::new(limit_bps);
        let stream_params = Arc::new(SpectrumStreamParams::new(
            -110.0,
            -10.0,
            DEFAULT_SPECTRUM_FPS,
            limit_bps,
        ));

        let sources = vec![KnownSource {
            id: dev_id.clone(),
            factory: None,
            center_freq_hz,
            sample_rate_hz,
            recording: None,
        }];
        let live = LivePipeline::spawn(source, true).expect("spawning the live pipeline threads");

        let state = Self {
            loop_recordings: false,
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
            radio: radio_defaults("Radio", "NFM", 12_500.0),
            selected_source: dev_id,
            source_params: BTreeMap::new(),
            frontend: FrontendConfigureParams {
                decimation: Some(1),
                dc_blocking: Some(false),
                invert_iq: Some(false),
                fft_size: Some(1024),
                fft_window: Some(FftWindow::Blackman),
                fft_rate: Some(DEFAULT_SPECTRUM_FPS),
                spectrum_push: None,
                sfft_encoding: None,
            },
            decoders: Decoders::new(),
            replay: ReplayState {
                enabled: false,
                seconds: 30,
            },
            last_dump: None,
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
            thin_stream_enabled: false,
            thin_stream_budget: budget,
            stream_params,
            thin_stream_window_start: Instant::now(),
            audio_streaming: false,
            audio_vfo: Some("Radio".to_string()),
            arbiter,
            active_lease_id,
            last_source_error: None,
            live,
            sources,
            active_source: 0,
            source_errors_seen: 0,
            parked_radios: BTreeMap::new(),
            audio_clients: 0,
            data_dir: default_data_dir(),
            satellites: Arc::default(),
            station: None,
            watching: sweeping::Watching::default(),
        };
        state.apply_spectrum();
        state.apply_channel();
        state.history().set_replaying(state.driver() == "sigmf");
        if let Err(err) =
            history::watch(state.live.subscribe_iq(HISTORY_IQ_BLOCKS), state.history())
        {
            eprintln!("cq-sentinel serve: warning: no signal history: {err}");
        }
        // A receiver that delivered nothing is not running, from the first answer on.
        let mut state = state;
        state.sync_live();
        state
    }

    fn source(&self) -> &KnownSource {
        &self.sources[self.active_source]
    }

    fn driver(&self) -> String {
        self.live.status().device.driver
    }

    /// `true` when samples are synthesized rather than received or recorded.
    fn is_simulated(&self) -> bool {
        self.driver() == "sim"
    }

    /// Copy the capture thread's state, recording a source failure exactly once.
    fn sync_live(&mut self) {
        let status = self.live.status();
        self.center_freq_hz = status.center_freq_hz as f64;
        self.sample_rate_hz = f64::from(status.sample_rate_hz);
        self.view_bandwidth = self.sample_rate_hz;
        self.running = status.running;
        if status.error_count != self.source_errors_seen {
            self.source_errors_seen = status.error_count;
            if let Some(err) = status.last_error.as_ref() {
                self.record_source_error(err);
            }
        }
        if status.last_error.is_none() {
            self.last_source_error = None;
        }
        let dropped = self.stream_params.take_drops();
        if dropped > 0 {
            self.thin_stream_budget.dropped_frames = self
                .thin_stream_budget
                .dropped_frames
                .saturating_add(dropped);
        }
        self.decoders.follow_source(&self.live);
        self.history().set_listening(self.decoders.listening());
        self.history()
            .set_replaying(status.device.driver == "sigmf");
    }

    fn history(&self) -> &Arc<history::History> {
        &self.decoders.hub.history
    }

    fn apply_spectrum(&self) {
        let rate_hz = self.frontend.fft_rate.unwrap_or(DEFAULT_SPECTRUM_FPS);
        self.stream_params.set_rate_hz(rate_hz);
        self.live.set_spectrum(SpectrumSettings {
            fft_size: usize::from(self.thin_stream.fft_bins.clamp(64, 4096)),
            window: fft_window_to_window_type(self.frontend.fft_window),
            max_rate_hz: rate_hz,
        });
    }

    pub fn recalculate_thin_stream_budget(&mut self) {
        let bins = self.frontend.fft_size.unwrap_or(1024).clamp(64, 4096);
        let default_fps = if self.thin_stream_enabled {
            DEFAULT_THIN_STREAM_SPECTRUM_FPS
        } else {
            DEFAULT_SPECTRUM_FPS
        };
        let rate = self.frontend.fft_rate.unwrap_or(default_fps).clamp(1, 120);
        self.thin_stream.fft_bins = bins as u16;
        self.thin_stream.fft_fps = rate as u8;
        let limit = if self.thin_stream_enabled {
            self.thin_stream.estimated_bytes_per_sec_u8()
        } else {
            self.thin_stream.estimated_bytes_per_sec()
        }
        .min(cq_protocol::THIN_STREAM_MAX_BYTES_PER_SEC);
        self.thin_stream_budget.limit_bytes_per_sec = limit;
        self.stream_params.set_limit_bps(limit);
        self.stream_params.set_rate_hz(rate);
    }

    fn mode(&self) -> LiveMode {
        self.radio
            .mode
            .as_deref()
            .and_then(LiveMode::parse)
            .unwrap_or(LiveMode::Nfm)
    }

    /// Hand the selected VFO's settings to the demodulator.
    fn apply_channel(&self) {
        let settings = self
            .vfos
            .iter()
            .find(|v| v.name == self.selected_vfo)
            .map(|vfo| ChannelSettings {
                offset_hz: vfo.offset,
                mode: self.mode(),
                bandwidth_hz: vfo.bandwidth.round() as u32,
                squelch_dbfs: self
                    .radio
                    .squelch_enabled
                    .unwrap_or(false)
                    .then(|| self.radio.squelch_level.unwrap_or(-60.0)),
                de_emphasis: match self.radio.deemphasis_us {
                    Some(0) => DeEmphasis::Off,
                    Some(75) => DeEmphasis::Us75us,
                    _ => DeEmphasis::Eu50us,
                },
            });
        self.live.set_channel(settings);
    }

    fn check_passband(&self, offset_hz: f64, bandwidth_hz: f64) -> Result<(), String> {
        let usable = self.sample_rate_hz * USABLE_PASSBAND_RATIO;
        if offset_hz.abs() + bandwidth_hz * 0.5 <= usable {
            Ok(())
        } else {
            Err(format!(
                "offset {offset_hz} Hz with bandwidth {bandwidth_hz} Hz exceeds the usable \
                 passband of ±{usable:.0} Hz"
            ))
        }
    }

    fn check_vfo(&self, name: Option<&str>) -> Result<String, String> {
        let name = name.unwrap_or(&self.selected_vfo);
        if self.vfos.iter().any(|v| v.name == name) {
            Ok(name.to_string())
        } else {
            Err(format!("unknown VFO: {name}"))
        }
    }

    fn check_radio(&self, name: Option<&str>) -> Result<(), String> {
        match name {
            Some(n) if self.radio.instance.as_deref() != Some(n) => Err(format!(
                "unknown radio: {n} (only the radio of the selected VFO can be changed)"
            )),
            _ => Ok(()),
        }
    }

    fn reject_recording(&self, what: &str) -> Result<(), String> {
        if is_recording(&self.driver()) {
            Err(format!("{what} is fixed while a recording is the source"))
        } else {
            Ok(())
        }
    }

    fn tune(&mut self, freq_hz: u64) -> Result<(), String> {
        self.reject_recording("the center frequency")?;
        self.end_sweep("retuned by a client");
        self.live
            .tune(freq_hz, COMMAND_TIMEOUT)
            .map_err(|e| format!("source tune failed: {e}"))?;
        self.sync_live();
        Ok(())
    }

    /// Change demodulator mode and bandwidth together, or not at all.
    fn set_radio(&mut self, mode_name: &str, bandwidth_hz: Option<f64>) -> Result<(), String> {
        let name = mode_name.trim().to_ascii_uppercase();
        let mode = LiveMode::parse(&name).ok_or_else(|| {
            format!("unsupported mode '{mode_name}' (NFM, WFM, AM, SAM, USB, LSB, CW)")
        })?;
        let idx = self
            .vfos
            .iter()
            .position(|v| v.name == self.selected_vfo)
            .ok_or("no VFO is selected")?;
        let bandwidth = match bandwidth_hz {
            Some(bw) => bw,
            None if mode == self.mode() => self.vfos[idx].bandwidth,
            None => f64::from(mode.default_bandwidth_hz()),
        };
        check_mode_bandwidth(mode, bandwidth)?;
        self.check_passband(self.vfos[idx].offset, bandwidth)?;
        self.vfos[idx].bandwidth = bandwidth;
        self.radio.mode = Some(name);
        self.radio.bandwidth = Some(bandwidth as f32);
        self.apply_channel();
        Ok(())
    }

    fn select_vfo(&mut self, name: &str) -> Result<(), String> {
        let name = self.check_vfo(Some(name))?;
        if name == self.selected_vfo {
            return Ok(());
        }
        let bandwidth = self
            .vfos
            .iter()
            .find(|v| v.name == name)
            .map_or(12_500.0, |v| v.bandwidth);
        let next = self
            .parked_radios
            .remove(&name)
            .unwrap_or_else(|| radio_defaults(&name, "NFM", bandwidth));
        let previous = std::mem::replace(&mut self.radio, next);
        self.parked_radios
            .insert(std::mem::replace(&mut self.selected_vfo, name), previous);
        self.audio_vfo = Some(self.selected_vfo.clone());
        self.apply_channel();
        Ok(())
    }

    /// Mode of any VFO, selected or not.
    fn mode_of(&self, vfo: &str) -> LiveMode {
        if vfo == self.selected_vfo {
            return self.mode();
        }
        self.parked_radios
            .get(vfo)
            .and_then(|r| r.mode.as_deref())
            .and_then(LiveMode::parse)
            .unwrap_or(LiveMode::Nfm)
    }

    /// Open the known source at `index`, replacing the current one.
    fn open_known(&mut self, index: usize, run: bool) -> Result<(), String> {
        self.end_sweep("another source was opened");
        self.watching = sweeping::Watching::default();
        // Before the first sample of the new source can reach the history.
        if self.sources[index].recording.is_some() {
            self.history().set_replaying(true);
        }
        let Some(known) = self.sources.get(index) else {
            return Err("unknown source".to_string());
        };
        let Some(factory) = known.factory.clone() else {
            return Err(format!("source '{}' cannot be reopened", known.id));
        };
        let (center, rate) = (known.center_freq_hz, known.sample_rate_hz);
        let reopen = known.recording.is_none().then(|| Arc::clone(&factory));
        let connect = move || {
            let source = factory(center, rate)?;
            Ok(match reopen {
                Some(reopen) => source.reopenable(reopen),
                None => source,
            })
        };
        let opened = self.live.open_source(Box::new(connect), run, OPEN_TIMEOUT);
        self.active_source = index;
        // Decoders waiting for the previous source do not move to this one.
        self.decoders.forget_suspended();
        self.sync_live();
        if let Err(err) = opened {
            // A silent receiver is open and being reconnected: it is the selected one now.
            if self.live.status().recovery.is_some() {
                self.adopt_device();
            }
            return Err(format!("failed to open source: {err}"));
        }
        self.adopt_device();
        // A fresh connection starts with device defaults, so restore the client's gain.
        if self.source().recording.is_none() {
            if let Err(err) = self.apply_gain(&self.source_params.clone()) {
                self.last_source_error = Some(format!("failed to restore gain: {err}"));
            }
        }
        Ok(())
    }

    /// Move the device lease to the source that is now open.
    fn adopt_device(&mut self) {
        self.release_lease();
        let device = self.live.status().device;
        let id = device.id.clone();
        self.arbiter.register_device(device);
        self.active_lease_id = self
            .arbiter
            .acquire_lease(
                &id,
                "serve",
                LeasePriority::Ui,
                self.center_freq_hz.round() as u64,
                self.sample_rate_hz.round() as u32,
            )
            .ok()
            .map(|(lease, _)| lease.lease_id);
        self.selected_source.clone_from(&id);
        self.sources[self.active_source].id = id;
        self.apply_channel();
    }

    fn release_lease(&mut self) {
        if let Some(lease_id) = self.active_lease_id.take() {
            self.arbiter.release_lease(&self.selected_source, lease_id);
        }
    }

    /// Start receiving; after a failure or the end of a recording the source is reopened.
    fn start_source(&mut self) -> Result<(), String> {
        let status = self.live.status();
        if status.running {
            return Ok(());
        }
        if status.recovery.is_some() {
            // Try the reconnection now; it keeps the settings the receiver had.
            let started = self.live.start(OPEN_TIMEOUT);
            self.sync_live();
            return started
                .map_err(|e| format!("failed to start source: {e}; reconnection continues"));
        }
        if status.last_error.is_some() && self.source().factory.is_some() {
            // Reconnect where the receiver was, not where the server first opened it.
            self.remember_tuning();
            self.open_known(self.active_source, true)?;
        } else {
            self.live
                .start(COMMAND_TIMEOUT)
                .map_err(|e| format!("failed to start source: {e}"))?;
        }
        self.sync_live();
        Ok(())
    }

    fn stop_source(&mut self) -> Result<(), String> {
        self.end_sweep("the source was stopped");
        self.live
            .stop(COMMAND_TIMEOUT)
            .map_err(|e| format!("failed to stop source: {e}"))?;
        self.decoders.forget_suspended();
        self.sync_live();
        Ok(())
    }

    /// Send the gain described by `params` (`agc`, `gain`) to the device.
    fn apply_gain(&self, params: &BTreeMap<String, Value>) -> Result<(), LiveError> {
        let agc = params.get("agc").and_then(Value::as_bool);
        let gain = params.get("gain").and_then(Value::as_f64);
        let target = match (agc, gain) {
            (Some(true), _) | (None, None) => None,
            (_, gain) => Some(gain.unwrap_or(DEFAULT_GAIN_DB) as f32),
        };
        self.live.set_gain(target, COMMAND_TIMEOUT)
    }

    fn set_source_params(&mut self, requested: Vec<(String, Value)>) -> Result<(), String> {
        let mut rate = None;
        let mut gain_params = self.source_params.clone();
        let mut gain_changed = false;
        let agc_requested = requested.iter().any(|(k, _)| k == "agc");
        for (key, value) in requested {
            match key.as_str() {
                "sample_rate" | "sampleRate" => {
                    rate = Some(validate_rpc_sample_rate(&value)?.round() as u32);
                }
                "gain" => {
                    let gain = value
                        .as_f64()
                        .filter(|g| (-100.0..=100.0).contains(g))
                        .ok_or("gain must be a number in -100..=100 dB")?;
                    gain_params.insert(key, json!(gain));
                    // Choosing a level means manual gain unless AGC is requested as well.
                    if !agc_requested {
                        gain_params.insert("agc".to_string(), json!(false));
                    }
                    gain_changed = true;
                }
                "agc" => {
                    let agc = value.as_bool().ok_or("agc must be a boolean")?;
                    gain_params.insert(key, json!(agc));
                    gain_changed = true;
                }
                _ => return Err(format!("unknown source parameter: {key}")),
            }
        }
        if rate.is_some() {
            self.reject_recording("the sample rate")?;
        }
        if gain_changed {
            self.reject_recording("the gain")?;
        }
        if let Some(rate) = rate {
            self.end_sweep("the sample rate was changed by a client");
            self.live
                .set_sample_rate(rate, COMMAND_TIMEOUT)
                .map_err(|e| format!("source set_sample_rate failed: {e}"))?;
            self.sync_live();
        }
        if gain_changed {
            self.apply_gain(&gain_params)
                .map_err(|e| format!("source set_gain failed: {e}"))?;
            self.source_params = gain_params;
        }
        Ok(())
    }

    /// Reserve a unique output path in the data directory; clients never choose paths.
    fn output_path(&self, kind: &str, extension: &str) -> Result<PathBuf, String> {
        let dir = self
            .data_dir
            .as_ref()
            .ok_or_else(|| format!("no data directory: set {DATA_DIR_ENV} to an absolute path"))?;
        fs::create_dir_all(dir).map_err(|e| format!("cannot create '{}': {e}", dir.display()))?;
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let seq = OUTPUT_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        Ok(dir.join(format!("cq-{kind}-{millis}-{pid}-{seq}{extension}")))
    }

    /// The files this daemon (or an earlier one) recorded, newest first.
    fn list_recordings(&self) -> Result<Value, String> {
        const MAX_LISTED: usize = 50;
        let dir = self
            .data_dir
            .as_ref()
            .ok_or_else(|| format!("no data directory: set {DATA_DIR_ENV} to an absolute path"))?;
        let entries = match fs::read_dir(dir) {
            Ok(entries) => Some(entries),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("cannot read '{}': {e}", dir.display())),
        };
        let mut files: Vec<(u64, String, u64)> = entries
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let ours = ["cq-audio-", "cq-iq-", "cq-replay-"]
                    .iter()
                    .any(|prefix| name.starts_with(prefix));
                let meta = entry.metadata().ok().filter(|m| ours && m.is_file())?;
                let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
                Some((modified.as_millis() as u64, name, meta.len()))
            })
            .collect();
        files.sort_by(|a, b| b.cmp(a));
        let total = files.len();
        let files: Vec<Value> = files
            .into_iter()
            .take(MAX_LISTED)
            .map(|(modified, name, bytes)| {
                json!({ "name": name, "bytes": bytes, "modifiedMs": modified })
            })
            .collect();
        Ok(json!({
            "directory": dir.display().to_string(),
            "total": total,
            "files": files,
        }))
    }

    fn start_recorder(&mut self) -> Result<RecordingInfo, String> {
        self.reject_sweeping("recording")?;
        let path = self.output_path("audio", ".wav")?;
        self.live
            .start_audio_recording(&path)
            .map_err(|e| format!("cannot record audio: {e}"))
    }

    fn stop_recorder(&mut self) -> Result<RecordingInfo, String> {
        self.live
            .stop_audio_recording()
            .map_err(|e| format!("cannot stop recorder: {e}"))
    }

    fn load_recording(&mut self, path: &str, run: bool) -> Result<LoadedRecording, String> {
        let recording =
            inspect_recording(path).map_err(|e| format!("failed to open SigMF '{path}': {e}"))?;
        let known = KnownSource {
            id: format!("sigmf:{}", recording.data_path),
            factory: Some(recording_factory(
                path.to_string(),
                recording.center_freq_hz,
                recording.sample_rate_hz,
                self.loop_recordings,
            )),
            center_freq_hz: recording.center_freq_hz,
            sample_rate_hz: recording.sample_rate_hz,
            recording: Some(recording.clone()),
        };
        self.remember_tuning();
        // The configured source stays first; at most one loaded recording follows it.
        self.sources.truncate(1);
        self.sources.push(known);
        self.open_known(1, run)?;
        Ok(recording)
    }

    /// Save where the active receiver is tuned, for when it is selected again.
    fn remember_tuning(&mut self) {
        // The tuning to remember is the one before a sweep.
        self.end_sweep("another source was selected");
        self.sync_live();
        let (center, rate) = (self.center_freq_hz, self.sample_rate_hz);
        let known = &mut self.sources[self.active_source];
        if known.recording.is_none() {
            known.center_freq_hz = center.round() as u64;
            known.sample_rate_hz = rate.round() as u32;
        }
    }

    fn select_source(&mut self, name: &str) -> Result<(), String> {
        let index = self
            .sources
            .iter()
            .position(|s| s.id == name)
            .ok_or_else(|| format!("unknown source: {name}"))?;
        if index == self.active_source {
            return Ok(());
        }
        let run = self.live.status().running;
        self.remember_tuning();
        self.open_known(index, run)
    }

    fn configure_replay(
        &mut self,
        enabled: Option<bool>,
        seconds: Option<u32>,
    ) -> Result<(), String> {
        let enabled = enabled.unwrap_or(self.replay_enabled());
        let seconds = seconds.unwrap_or(self.replay.seconds);
        if !(MIN_REPLAY_DURATION_SECS..=MAX_REPLAY_DURATION_SECS).contains(&seconds) {
            return Err(format!(
                "replay seconds must be in {MIN_REPLAY_DURATION_SECS}..={MAX_REPLAY_DURATION_SECS}"
            ));
        }
        let wanted = enabled.then_some(seconds);
        // Reallocating would discard the history collected so far.
        if wanted != self.live.disk_status().replay_seconds {
            self.live
                .configure_replay(wanted)
                .map_err(|e| format!("cannot configure replay: {e}"))?;
        }
        self.replay.seconds = seconds;
        Ok(())
    }

    fn replay_enabled(&self) -> bool {
        self.live.disk_status().replay_seconds.is_some()
    }

    /// Enable or disable a decoder, returning the channels it decodes.
    fn set_decoder(
        &mut self,
        id: &str,
        enabled: bool,
        freq_hz: Option<u64>,
        lora: LoraChoice<'_>,
    ) -> Result<Vec<u64>, String> {
        if !enabled {
            return self.decoders.disable(id).map(|()| Vec::new());
        }
        self.reject_sweeping("starting a decoder")?;
        let offset = self
            .vfos
            .iter()
            .find(|v| v.name == self.selected_vfo)
            .map_or(0.0, |v| v.offset);
        let vfo_hz = (self.center_freq_hz + offset).round().max(0.0) as u64;
        self.decoders.enable(id, freq_hz, lora, vfo_hz, &self.live)
    }

    /// Level of the selected VFO, waiting briefly right after a change.
    fn measured_strength_dbfs(&self) -> Option<f32> {
        let deadline = Instant::now() + Duration::from_millis(300);
        loop {
            if let Some(status) = self.live.channel_status() {
                return Some(status.power_dbfs);
            }
            if !self.live.status().running || Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Counters and labels that have no field in the typed protocol structs.
    fn live_report(&self) -> Value {
        let (counters, disk, status) = (
            self.live.stats(),
            self.live.disk_status(),
            self.live.status(),
        );
        let channel = self.live.channel_status();
        json!({
            "sweep": self.sweep_brief(),
            "simulated": self.is_simulated(),
            "spectrumPushSupported": true,
            "spectrumFps": self.frontend.fft_rate.unwrap_or(DEFAULT_SPECTRUM_FPS),
            "thinStream": self.thin_stream_enabled,
            "sfftEncoding": if self.thin_stream_enabled { "u8" } else { "f32" },
            "driver": status.device.driver,
            "deviceLabel": status.device.label,
            "measuredSampleRate": counters.measured_rate_hz,
            "capturedBlocks": counters.captured_blocks,
            "capturedSamples": counters.captured_samples,
            "dspDroppedBlocks": counters.dsp_dropped_blocks,
            "diskDroppedBlocks": counters.disk_dropped_blocks,
            "sourceDiscontinuities": counters.source_discontinuities,
            "settlingBlocks": counters.settling_blocks,
            "pacingSlips": counters.pacing_slips,
            "audioDroppedChunks": counters.audio_dropped_chunks,
            "audioClients": self.audio_clients,
            "decoderDroppedBlocks": counters.decoder_dropped_blocks,
            "clientDroppedEvents": self.decoders.hub.dropped(),
            "clientDroppedStrips": self.decoders.hub.dropped_strips(),
            "vfoReceived": channel.is_some(),
            "vfoPowerDbfs": channel.map(|c| c.power_dbfs),
            "vfoSnrDb": channel.map(|c| c.snr_db),
            "squelchOpen": channel.map(|c| c.squelch_open),
            "sourceError": self.last_source_error,
            "sourceRecovery": status.recovery.as_ref().map(recovery_json),
            "sourceNoRecovery": status.no_recovery,
            "sourceRecoveries": status.recoveries,
            "dataDir": self.data_dir.as_ref().map(|p| p.display().to_string()),
            "audioRecording": disk.audio.as_ref().map(recording_json),
            "lastAudioRecording": disk.last_audio.as_ref().map(recording_json),
            "sigmfRecording": disk.iq.as_ref().map(recording_json),
            "lastSigmfRecording": disk.last_iq.as_ref().map(recording_json),
            "replayBufferedSamples": disk.replay_buffered_samples,
            "replayBufferBytes": disk.replay_capacity_bytes,
            "replayError": disk.replay_error,
        })
    }

    /// Record a mid-stream SDR source error or disconnect, fail-safe disarming TX
    /// and stopping active streaming without panicking.
    pub fn record_source_error(&mut self, err: &HwError) {
        let tx_was_active = self.tx.armed || self.tx.transmitting;
        self.running = false;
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
        self.decoders.shutdown();
        self.history().save_reporting();
        self.tx_pipeline.stop(Some(&mut self.arbiter));
        self.tx.armed = false;
        self.tx.transmitting = false;
        self.tx.elapsed_sec = 0.0;
        self.tx.last_error = None;
        // Finalize files here: client threads may keep the pipeline alive until process exit.
        let _ = self.live.stop_audio_recording();
        let _ = self.live.stop_iq_recording();
        let _ = self.live.configure_replay(None);
        let _ = self.live.stop(Duration::from_millis(500));
        self.running = false;
        self.audio_streaming = false;
        self.rigctl.listening = false;
        self.rigctl_clients = 0;
        self.rigctl.client_connected = Some(false);
        self.release_lease();
    }

    fn tx_now_ms(&self) -> u64 {
        self.started_at.elapsed().as_millis() as u64
    }

    pub fn hardware_schema(&self) -> HardwareSourceSchema {
        let source = self.selected_source.clone();
        let recording = self.source().recording.as_ref();
        let gain_value = self
            .source_params
            .get("gain")
            .cloned()
            .unwrap_or_else(|| json!(DEFAULT_GAIN_DB));
        let agc_value = self
            .source_params
            .get("agc")
            .cloned()
            .unwrap_or(Value::Bool(true));
        let sample_rate_u64 = self.sample_rate_hz.max(1.0).round() as u64;
        let is_sigmf = recording.is_some();
        let dev_id = self.selected_source.clone();
        let mut sample_rates = if is_sigmf {
            Vec::new()
        } else {
            vec![1_024_000, 2_048_000, 2_400_000]
        };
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
                    disabled: Some(is_sigmf),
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
                    disabled: Some(is_sigmf),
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
            sigmf_meta_path: recording.map(|r| r.meta_path.clone()),
            sigmf_annotations: recording
                .map(|r| r.annotations.clone())
                .filter(|a| !a.is_empty()),
        }
    }

    pub fn snapshot(&self) -> BridgeRemoteState {
        let disk = self.live.disk_status();
        let last_sigmf = self
            .last_dump
            .clone()
            .or_else(|| disk.last_iq.as_ref().map(|r| sigmf_state(r, false)));
        BridgeRemoteState {
            running: self.running,
            center_freq: self.center_freq_hz,
            sample_rate: self.sample_rate_hz,
            view_bandwidth: self.view_bandwidth,
            view_offset: self.view_offset,
            fft_min: self.fft_min,
            fft_max: self.fft_max,
            selected_vfo: self.selected_vfo.clone(),
            sources: self.sources.iter().map(|s| s.id.clone()).collect(),
            selected_source: Some(self.selected_source.clone()),
            hardware_schema: Some(self.hardware_schema()),
            audio_streaming: Some(self.audio_streaming),
            audio_vfo: self.audio_vfo.clone(),
            vfos: self.vfos.clone(),
            radio: self.radio.clone(),
            decoders: Some(self.decoders.statuses(&self.live)),
            replay: Some(ReplayState {
                enabled: disk.replay_seconds.is_some(),
                seconds: self.replay.seconds,
            }),
            sigmf: Some(disk.iq.as_ref().map_or(
                SigmfState {
                    active: false,
                    meta_path: None,
                    data_path: None,
                    samples: None,
                },
                |r| sigmf_state(r, true),
            )),
            last_sigmf,
            rigctl: Some(self.rigctl.clone()),
            recorder: Some(RecorderState {
                active: disk.audio.is_some(),
            }),
            sigmf_annotations: self
                .source()
                .recording
                .as_ref()
                .map(|r| r.annotations.clone())
                .filter(|a| !a.is_empty()),
            tx: Some(self.tx.clone()),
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

fn recording_json(info: &RecordingInfo) -> Value {
    json!({
        "dataPath": info.data_path.display().to_string(),
        "metaPath": info.meta_path.as_ref().map(|p| p.display().to_string()),
        "samples": info.samples,
        "sampleRate": info.sample_rate_hz,
        "durationSec": info.samples as f64 / f64::from(info.sample_rate_hz.max(1)),
        "droppedBlocks": info.dropped_blocks,
        "endReason": info.error,
    })
}

fn sigmf_state(info: &RecordingInfo, active: bool) -> SigmfState {
    SigmfState {
        active,
        meta_path: info.meta_path.as_ref().map(|p| p.display().to_string()),
        data_path: Some(info.data_path.display().to_string()),
        samples: Some(info.samples),
    }
}

/// `value` plus the fields of `extra`.
fn with_fields(value: impl serde::Serialize, extra: &Value) -> Value {
    let mut value = serde_json::to_value(value).unwrap_or_default();
    if let (Some(target), Some(fields)) = (value.as_object_mut(), extra.as_object()) {
        for (k, v) in fields {
            target.insert(k.clone(), v.clone());
        }
    }
    value
}

fn sfft_frame(frame: &LiveFrame, min_db: f32, max_db: f32) -> SfftFrame {
    SfftFrame {
        center_freq_hz: frame.center_freq_hz as f64,
        sample_rate_hz: f64::from(frame.sample_rate_hz),
        min_db,
        max_db,
        bins: frame.bins.clone(),
    }
}

fn saud_frame(chunk: &AudioChunk) -> SaudFrame {
    SaudFrame {
        sample_rate_hz: LIVE_AUDIO_RATE_HZ,
        channels: 1,
        frames: chunk.samples.len() as u16,
        // Truncation keeps the sequence consecutive modulo 2^32, so clients can see gaps.
        seq: chunk.seq as u32,
        pcm: chunk
            .samples
            .iter()
            .map(|s| (s.clamp(-1.0, 1.0) * 32_767.0).round() as i16)
            .collect(),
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

fn recovery_json(recovery: &cq_engine::Recovery) -> Value {
    json!({
        "attempts": recovery.attempts,
        "lastAttemptError": recovery.last_attempt_error.as_ref().map(ToString::to_string),
    })
}

fn source_error_event(err: &HwError, status: &LiveStatus) -> BridgeRpcEvent {
    let simulated = status.device.driver == "sim";
    let mut data = json!({
        "kind": source_error_kind(err),
        "message": err.to_string(),
        "running": false,
        "recovering": status.recovery.is_some(),
    });
    if let Some(why) = status.no_recovery {
        data["noRecovery"] = json!(why);
    }
    if simulated {
        data["simulated"] = json!(true);
    }
    BridgeRpcEvent {
        event: "source.error".to_string(),
        data,
    }
}

/// Manual gain used when AGC is switched off before a level was chosen.
const DEFAULT_GAIN_DB: f64 = 20.0;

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
    if !(sr.is_finite() && (1.0..=MAX_RPC_SAMPLE_RATE_HZ).contains(&sr)) {
        return Err("sample rate must be finite and in 1..=u32::MAX");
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

fn respond(id: Option<u64>, result: impl serde::Serialize) -> BridgeRpcResponse {
    BridgeRpcResponse::success(id, result)
        .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
}

/// Answer with `result` once `outcome` succeeded, or with its error.
fn respond_after(
    id: Option<u64>,
    outcome: Result<(), String>,
    result: impl FnOnce() -> Value,
) -> BridgeRpcResponse {
    match outcome {
        Ok(()) => respond(id, result()),
        Err(msg) => BridgeRpcResponse::failure(id, msg),
    }
}

/// Dispatch a parsed `BridgeRpcRequest` against shared `ServeState`.
///
/// Results are labelled `"simulated": true` while the source synthesizes its samples.
pub fn handle_bridge_rpc(state: &mut ServeState, req: BridgeRpcRequest) -> BridgeRpcResponse {
    state.sync_live();
    // Orbits are computed from real elements whatever the source is, and the history labels
    // what was simulated itself.
    let real = matches!(
        req.call,
        BridgeRpcCall::SatellitePasses(_)
            | BridgeRpcCall::HistoryQuery(_)
            | BridgeRpcCall::HistoryPicture
    );
    let mut response = dispatch_rpc(state, req);
    if state.is_simulated() && !real {
        if let Some(result) = response.result.as_mut().and_then(Value::as_object_mut) {
            result.insert("simulated".to_string(), Value::Bool(true));
        }
    }
    response
}

/// Exhaustively matches all 49 `BridgeRpcCall` variants (no catch-all arm).
#[allow(clippy::too_many_lines)]
fn dispatch_rpc(state: &mut ServeState, req: BridgeRpcRequest) -> BridgeRpcResponse {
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
        BridgeRpcCall::EngineGetState => {
            // `station` is `null` when not configured; older servers do not send it at all.
            let extra = json!({ "live": state.live_report(), "station": state.station });
            respond(id, with_fields(state.snapshot(), &extra))
        }
        BridgeRpcCall::TunerSetFrequency(p) => {
            let Some(freq_u64) = parse_rpc_freq_u64(p.freq) else {
                return BridgeRpcResponse::failure(
                    id,
                    "frequency must be finite and in 0..=1_000_000_000_000 Hz",
                );
            };
            // "normal" is the documented tuning mode (move the centre); others name a demodulator.
            let mode = p.mode.as_deref().filter(|m| *m != "normal");
            let outcome = state.check_vfo(p.vfo.as_deref()).and_then(|vfo| {
                if mode.is_some() && vfo != state.selected_vfo {
                    return Err("mode can only be set on the selected VFO".to_string());
                }
                state.reject_recording("the center frequency")?;
                // The mode is validated first so that a bad request changes nothing.
                if let Some(mode) = mode {
                    state.set_radio(mode, None)?;
                }
                state.tune(freq_u64)
            });
            respond_after(
                id,
                outcome,
                || json!({ "centerFreq": state.center_freq_hz }),
            )
        }
        BridgeRpcCall::SourceSelect(p) => {
            let outcome = state.select_source(&p.name);
            respond_after(id, outcome, || json!({ "selected": state.selected_source }))
        }
        BridgeRpcCall::SourceStart => {
            let outcome = state.start_source();
            respond_after(id, outcome, || json!({ "running": state.running }))
        }
        BridgeRpcCall::SourceStop => {
            let outcome = state.stop_source();
            respond_after(id, outcome, || json!({ "running": state.running }))
        }
        BridgeRpcCall::SourceGetSchema(p) | BridgeRpcCall::SourceRefreshDevices(p) => {
            match p.source.as_deref() {
                Some(name) if name != state.selected_source => BridgeRpcResponse::failure(
                    id,
                    format!("source '{name}' is not active; select it first"),
                ),
                _ => respond(id, state.hardware_schema()),
            }
        }
        BridgeRpcCall::SourceSetParams(p) => {
            if let Some(name) = p.source.as_deref().filter(|n| *n != state.selected_source) {
                return BridgeRpcResponse::failure(
                    id,
                    format!("source '{name}' is not active; select it first"),
                );
            }
            let mut requested = Vec::new();
            match (p.key, p.value) {
                (Some(key), Some(value)) => requested.push((key, value)),
                (None, None) => {}
                _ => return BridgeRpcResponse::failure(id, "key and value must come together"),
            }
            match p.params {
                Some(Value::Object(map)) => requested.extend(map),
                None => {}
                Some(_) => return BridgeRpcResponse::failure(id, "params must be an object"),
            }
            let outcome = state.set_source_params(requested);
            respond_after(id, outcome, || {
                let schema = state.hardware_schema();
                json!({
                    "source": schema.source,
                    "params": state.source_params,
                    "schema": schema,
                })
            })
        }
        BridgeRpcCall::AudioConfigure(p) => {
            // The connection that sent this starts or stops receiving `SAUD` frames.
            let outcome = state.check_vfo(p.vfo.as_deref()).and_then(|vfo| {
                if vfo == state.selected_vfo {
                    Ok(())
                } else {
                    Err("only the selected VFO is demodulated; select it first".to_string())
                }
            });
            if outcome.is_ok() {
                state.audio_streaming = p.enabled || state.audio_clients > 0;
            }
            let format = json!({
                "enabled": p.enabled,
                "vfo": state.selected_vfo,
                "sampleRate": LIVE_AUDIO_RATE_HZ,
                "channels": 1,
            });
            respond_after(id, outcome, || format)
        }
        BridgeRpcCall::FrontendConfigure(p) => {
            if p.decimation.is_some_and(|d| d != 1) {
                return BridgeRpcResponse::failure(id, "frontend decimation is not implemented");
            }
            if p.dc_blocking == Some(true) {
                return BridgeRpcResponse::failure(id, "frontend DC blocking is not implemented");
            }
            if p.invert_iq == Some(true) {
                return BridgeRpcResponse::failure(id, "frontend IQ inversion is not implemented");
            }
            let mut budget_dirty = false;
            if let Some(size) = p.fft_size {
                let clamped = size.clamp(64, 4096);
                state.frontend.fft_size = Some(clamped);
                budget_dirty = true;
            }
            if let Some(window) = p.fft_window {
                state.frontend.fft_window = Some(window);
            }
            if let Some(rate) = p.fft_rate {
                state.frontend.fft_rate = Some(rate.clamp(1, 120));
                budget_dirty = true;
            }
            if budget_dirty {
                state.recalculate_thin_stream_budget();
            }
            state.apply_spectrum();
            respond(id, state.frontend.clone())
        }
        BridgeRpcCall::ReplayConfigure(p) => {
            let outcome = state.configure_replay(p.enabled, p.seconds);
            respond_after(id, outcome, || {
                json!({
                    "enabled": state.replay_enabled(),
                    "seconds": state.replay.seconds,
                    "bufferBytes": state.live.disk_status().replay_capacity_bytes,
                })
            })
        }
        BridgeRpcCall::ReplayDumpLast(p) => {
            if !state.replay_enabled() {
                return BridgeRpcResponse::failure(
                    id,
                    "instant replay is disabled; enable it with replay.configure",
                );
            }
            let seconds = p.seconds.unwrap_or(state.replay.seconds);
            if seconds == 0 {
                return BridgeRpcResponse::failure(id, "seconds must be positive");
            }
            let dumped = state.output_path("replay", "").and_then(|stem| {
                state
                    .live
                    .dump_replay(&stem, f64::from(seconds))
                    .map_err(|e| format!("replay dump failed: {e}"))
            });
            match dumped {
                Ok(dump) => {
                    state.last_dump = Some(SigmfState {
                        active: false,
                        meta_path: Some(dump.meta_path.clone()),
                        data_path: Some(dump.data_path.clone()),
                        samples: Some(dump.samples_written),
                    });
                    respond(
                        id,
                        ReplayDumpResult {
                            meta_path: dump.meta_path,
                            data_path: dump.data_path,
                            samples: dump.samples_written,
                            duration_sec: dump.samples_written as f64
                                / f64::from(dump.sample_rate_hz.max(1)),
                        },
                    )
                }
                Err(msg) => BridgeRpcResponse::failure(id, msg),
            }
        }
        BridgeRpcCall::SigmfStart => {
            let started = state.reject_sweeping("recording").and_then(|()| {
                let stem = state.output_path("iq", "")?;
                state
                    .live
                    .start_iq_recording(&stem)
                    .map_err(|e| format!("cannot record IQ: {e}"))
            });
            match started {
                Ok(info) => respond(id, sigmf_state(&info, true)),
                Err(msg) => BridgeRpcResponse::failure(id, msg),
            }
        }
        BridgeRpcCall::SigmfStop => match state.live.stop_iq_recording() {
            Ok(info) => {
                state.last_dump = None;
                respond(
                    id,
                    with_fields(sigmf_state(&info, false), &recording_json(&info)),
                )
            }
            Err(err) => BridgeRpcResponse::failure(id, format!("cannot stop IQ recording: {err}")),
        },
        BridgeRpcCall::SigmfLoad(p) => {
            let path = p.path.trim();
            if path.is_empty() {
                return BridgeRpcResponse::failure(id, "SigMF path must not be empty");
            }
            if path.contains('\0') {
                return BridgeRpcResponse::failure(id, "SigMF path must not contain NUL bytes");
            }
            match state.load_recording(path, p.auto_start.unwrap_or(false)) {
                Ok(rec) => respond(
                    id,
                    json!({
                        // `active` refers to recording; a loaded file is only played back.
                        "active": false,
                        "running": state.running,
                        "source": state.selected_source,
                        "metaPath": rec.meta_path,
                        "dataPath": rec.data_path,
                        "samples": rec.samples,
                        "centerFreq": rec.center_freq_hz,
                        "sampleRate": rec.sample_rate_hz,
                    }),
                ),
                Err(msg) => BridgeRpcResponse::failure(id, msg),
            }
        }
        BridgeRpcCall::RecordingsList => match state.list_recordings() {
            Ok(list) => respond(id, list),
            Err(msg) => BridgeRpcResponse::failure(id, msg),
        },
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
            let same = p.enabled == state.rigctl.listening
                && (p.host.is_none() || p.host == state.rigctl.host)
                && (p.port.is_none() || p.port == state.rigctl.port)
                && p.vfo.as_deref().is_none_or(|v| v == state.selected_vfo);
            if same {
                respond(id, state.rigctl.clone())
            } else {
                BridgeRpcResponse::failure(
                    id,
                    "the rigctl server cannot be changed at runtime; use the serve command line",
                )
            }
        }
        BridgeRpcCall::VfoCreate(p) => {
            let name = p.name.trim();
            if name.is_empty() {
                return BridgeRpcResponse::failure(id, "VFO name must not be empty");
            }
            if state.vfos.iter().any(|v| v.name == name) {
                return BridgeRpcResponse::failure(id, format!("VFO already exists: {name}"));
            }
            if state.vfos.len() >= MAX_VFOS {
                return BridgeRpcResponse::failure(id, format!("at most {MAX_VFOS} VFOs"));
            }
            let mode_name = p
                .mode
                .as_deref()
                .unwrap_or("NFM")
                .trim()
                .to_ascii_uppercase();
            let Some(mode) = LiveMode::parse(&mode_name) else {
                return BridgeRpcResponse::failure(id, format!("unsupported mode '{mode_name}'"));
            };
            let offset = p.offset.unwrap_or(0.0);
            if !offset.is_finite() {
                return BridgeRpcResponse::failure(id, "VFO offset must be finite");
            }
            let bandwidth = p
                .bandwidth
                .unwrap_or_else(|| f64::from(mode.default_bandwidth_hz()));
            let outcome = check_mode_bandwidth(mode, bandwidth)
                .and_then(|()| state.check_passband(offset, bandwidth));
            if outcome.is_ok() {
                state.vfos.push(VfoSummary {
                    name: name.to_string(),
                    offset,
                    bandwidth,
                    reference: 0,
                });
                state.parked_radios.insert(
                    name.to_string(),
                    radio_defaults(name, &mode_name, bandwidth),
                );
            }
            respond_after(id, outcome, || json!({ "name": name }))
        }
        BridgeRpcCall::VfoRemove(p) => {
            let outcome = state.check_vfo(Some(&p.name)).and_then(|name| {
                let other = state
                    .vfos
                    .iter()
                    .find(|v| v.name != name)
                    .map(|v| v.name.clone())
                    .ok_or("the last VFO cannot be removed")?;
                if name == state.selected_vfo {
                    state.select_vfo(&other)?;
                }
                state.vfos.retain(|v| v.name != name);
                state.parked_radios.remove(&name);
                Ok(())
            });
            respond_after(
                id,
                outcome,
                || json!({ "removed": p.name, "selected": state.selected_vfo }),
            )
        }
        BridgeRpcCall::VfoSelect(p) => {
            let outcome = match p.vfo.or(p.name) {
                Some(name) => state.select_vfo(&name),
                None => Err("vfo.select requires a VFO name".to_string()),
            };
            respond_after(id, outcome, || json!({ "selected": state.selected_vfo }))
        }
        BridgeRpcCall::VfoSetOffset(p) => {
            if !p.offset.is_finite() {
                return BridgeRpcResponse::failure(id, "VFO offset must be finite");
            }
            let updated = state.check_vfo(p.vfo.as_deref()).and_then(|name| {
                let idx = state.vfos.iter().position(|v| v.name == name);
                let idx = idx.ok_or("unknown VFO")?;
                state.check_passband(p.offset, state.vfos[idx].bandwidth)?;
                state.vfos[idx].offset = p.offset;
                Ok(state.vfos[idx].clone())
            });
            match updated {
                Ok(vfo) => {
                    state.apply_channel();
                    respond(id, vfo)
                }
                Err(msg) => BridgeRpcResponse::failure(id, msg),
            }
        }
        BridgeRpcCall::VfoSetBandwidth(p) => {
            let updated = state.check_vfo(p.vfo.as_deref()).and_then(|name| {
                if name == state.selected_vfo {
                    let mode = state.radio.mode.clone().unwrap_or_default();
                    state.set_radio(&mode, Some(p.bandwidth))?;
                } else {
                    check_mode_bandwidth(state.mode_of(&name), p.bandwidth)?;
                }
                let idx = state.vfos.iter().position(|v| v.name == name);
                let idx = idx.ok_or("unknown VFO")?;
                state.check_passband(state.vfos[idx].offset, p.bandwidth)?;
                state.vfos[idx].bandwidth = p.bandwidth;
                if let Some(radio) = state.parked_radios.get_mut(&name) {
                    radio.bandwidth = Some(p.bandwidth as f32);
                }
                Ok(state.vfos[idx].clone())
            });
            match updated {
                Ok(vfo) => respond(id, vfo),
                Err(msg) => BridgeRpcResponse::failure(id, msg),
            }
        }
        BridgeRpcCall::RadioSetMode(p) => {
            let outcome = state
                .check_radio(p.radio_name.as_deref())
                .and_then(|()| state.set_radio(&p.mode, None));
            respond_after(
                id,
                outcome,
                || json!({ "mode": state.radio.mode, "bandwidth": state.radio.bandwidth }),
            )
        }
        BridgeRpcCall::RadioSetBandwidth(p) => {
            let mode = state.radio.mode.clone().unwrap_or_default();
            let outcome = state
                .check_radio(p.radio_name.as_deref())
                .and_then(|()| state.set_radio(&mode, Some(f64::from(p.bandwidth))));
            respond_after(
                id,
                outcome,
                || json!({ "bandwidth": state.radio.bandwidth }),
            )
        }
        BridgeRpcCall::RadioSetSquelch(p) => {
            if p.level.is_some_and(|l| !l.is_finite()) {
                return BridgeRpcResponse::failure(id, "squelch level must be finite");
            }
            if let Err(msg) = state.check_radio(p.radio_name.as_deref()) {
                return BridgeRpcResponse::failure(id, msg);
            }
            state.radio.squelch_enabled = p.enabled.or(state.radio.squelch_enabled);
            state.radio.squelch_level = p.level.or(state.radio.squelch_level);
            state.apply_channel();
            respond(id, state.radio.clone())
        }
        BridgeRpcCall::RadioSetDeemphasis(p) => {
            if ![0, 50, 75].contains(&p.us) {
                return BridgeRpcResponse::failure(id, "de-emphasis must be 0 (off), 50 or 75 us");
            }
            if let Err(msg) = state.check_radio(p.radio_name.as_deref()) {
                return BridgeRpcResponse::failure(id, msg);
            }
            state.radio.deemphasis_us = Some(p.us);
            state.apply_channel();
            respond(id, state.radio.clone())
        }
        BridgeRpcCall::RadioSetDsp(p) => {
            if let Err(msg) = state.check_radio(p.radio_name.as_deref()) {
                return BridgeRpcResponse::failure(id, msg);
            }
            for (requested, name) in [
                (p.nb_enabled, "noise blanker"),
                (p.fmnr_enabled, "FM noise reduction"),
                (p.high_pass, "audio high-pass"),
            ] {
                if requested == Some(true) {
                    return BridgeRpcResponse::failure(id, format!("{name} is not implemented"));
                }
            }
            respond(id, state.radio.clone())
        }
        BridgeRpcCall::RecorderStart(p) => {
            if let Some(mode) = p
                .mode
                .as_deref()
                .filter(|m| !m.eq_ignore_ascii_case("audio"))
            {
                return BridgeRpcResponse::failure(
                    id,
                    format!("recorder mode '{mode}' is not supported; use sigmf.start for IQ"),
                );
            }
            match state.start_recorder() {
                Ok(info) => respond(
                    id,
                    with_fields(json!({ "active": true }), &recording_json(&info)),
                ),
                Err(msg) => BridgeRpcResponse::failure(id, msg),
            }
        }
        BridgeRpcCall::RecorderStop(_) => match state.stop_recorder() {
            Ok(info) => respond(
                id,
                with_fields(json!({ "active": false }), &recording_json(&info)),
            ),
            Err(msg) => BridgeRpcResponse::failure(id, msg),
        },
        BridgeRpcCall::FftSetRange(p) => {
            if !(p.min.is_finite() && p.max.is_finite() && p.min < p.max) {
                return BridgeRpcResponse::failure(id, "FFT range requires finite min < max");
            }
            state.fft_min = p.min;
            state.fft_max = p.max;
            state.stream_params.set_range(p.min, p.max);
            BridgeRpcResponse::success(id, json!({ "min": p.min, "max": p.max }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::DecodersList => BridgeRpcResponse::success(
            id,
            DecodersListResult {
                decoders: state.decoders.statuses(&state.live),
            },
        )
        .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string())),
        BridgeRpcCall::DecodersSetEnabled(p) => {
            let outcome = state.set_decoder(
                &p.instance,
                p.enabled,
                p.freq_hz,
                LoraChoice {
                    sync_word: p.sync_word.as_deref(),
                    spreading_factor: p.spreading_factor,
                    bandwidth_hz: p.bandwidth_hz,
                },
            );
            respond_after(
                id,
                outcome.as_ref().map(|_| ()).map_err(Clone::clone),
                || {
                    json!({
                        "instance": p.instance,
                        "enabled": p.enabled,
                        "frequencies": outcome.clone().unwrap_or_default(),
                    })
                },
            )
        }
        BridgeRpcCall::DecodersActivate(p) => {
            if p.instance.as_ref().is_some_and(|i| *i != p.module) {
                return BridgeRpcResponse::failure(
                    id,
                    "there is one instance per module, named like it",
                );
            }
            let enabled = p.enabled.unwrap_or(true);
            let outcome = state.set_decoder(
                &p.module,
                enabled,
                p.freq_hz,
                LoraChoice {
                    sync_word: p.sync_word.as_deref(),
                    spreading_factor: p.spreading_factor,
                    bandwidth_hz: p.bandwidth_hz,
                },
            );
            respond_after(
                id,
                outcome.as_ref().map(|_| ()).map_err(Clone::clone),
                || {
                    json!({
                        "module": p.module,
                        "enabled": enabled,
                        "frequencies": outcome.clone().unwrap_or_default(),
                    })
                },
            )
        }
        BridgeRpcCall::SweepStart(p) => match state.start_sweep(&p) {
            Ok(status) => respond(id, status),
            Err(msg) => BridgeRpcResponse::failure(id, msg),
        },
        BridgeRpcCall::SweepStop => match state.stop_sweep() {
            Ok(status) => respond(id, status),
            Err(msg) => BridgeRpcResponse::failure(id, msg),
        },
        BridgeRpcCall::SweepStatus => respond(id, state.sweep_status()),
        BridgeRpcCall::WindowWatch(p) => match state.watch_window(&p) {
            Ok(window) => respond(id, window),
            Err(msg) => BridgeRpcResponse::failure(id, msg),
        },
        BridgeRpcCall::HistoryQuery(p) => match state.history().query(&p) {
            Ok(answer) => respond(id, answer),
            Err(msg) => BridgeRpcResponse::failure(id, msg),
        },
        // The frames follow the answer, on connections that can carry them.
        BridgeRpcCall::HistoryPicture => respond(id, state.history().picture_summary()),
        BridgeRpcCall::SatellitePasses(_) => satellite_passes(
            id,
            &state.satellites,
            state.data_dir.as_deref(),
            state.station,
        ),
        BridgeRpcCall::AprsIgateGetStatus => {
            BridgeRpcResponse::success(id, state.aprs_igate.clone())
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::AprsIgateConfigure(p) => {
            // Switching off what never runs is the only request that can be honoured.
            let only_disable = AprsIgateConfigureParams {
                enabled: Some(false),
                ..AprsIgateConfigureParams::default()
            };
            if p == only_disable {
                respond(id, state.aprs_igate.clone())
            } else {
                BridgeRpcResponse::failure(
                    id,
                    "the APRS IGate is not implemented in serve; nothing was changed",
                )
            }
        }
    }
}

/// Passes over the server's station. Coordinates a client sends, as older ones do, are
/// ignored.
fn satellite_passes(
    id: Option<u64>,
    store: &Arc<TleStore>,
    data_dir: Option<&Path>,
    station: Option<Station>,
) -> BridgeRpcResponse {
    let Some(station) = station else {
        return BridgeRpcResponse::failure(
            id,
            "no station location: start serve with --lat and --lon or --locator, or set it in \
             its --config file",
        );
    };
    let observer = ObserverLocation {
        lat_deg: station.lat_deg,
        lon_deg: station.lon_deg,
        alt_m: 0.0,
    };
    respond(id, store.report(observer, data_dir))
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
    let report = |ok: bool| {
        (
            RigctlResponse::Report(if ok { 0 } else { -1 }).format_wire(),
            false,
        )
    };
    let Ok(cmd) = parse_rigctl_command(line) else {
        return report(false);
    };
    state.sync_live();
    match cmd {
        RigctlCommand::GetFreq => (
            RigctlResponse::Frequency(state.center_freq_hz.round() as u64).format_wire(),
            false,
        ),
        RigctlCommand::SetFreq(hz) => {
            let in_range = (RIGCTL_MIN_FREQ_HZ..=RIGCTL_MAX_FREQ_HZ).contains(&hz);
            report(in_range && state.tune(hz).is_ok())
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
            let bandwidth = match passband_hz {
                0 => LiveMode::parse(&mode).map(|m| f64::from(m.default_bandwidth_hz())),
                hz if hz > 0 => Some(f64::from(hz)),
                // Hamlib uses -1 for "leave the passband alone".
                _ => None,
            };
            report(state.set_radio(&mode, bandwidth).is_ok())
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
            // Hamlib clients address the only receiver as VFOA/currVFO.
            let current = ["VFOA", "currVFO"].contains(&name.as_str());
            report(current || state.select_vfo(&name).is_ok())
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
        RigctlCommand::SetSplitVfo { split, .. } => report(!split),
        RigctlCommand::GetLevel(name) => {
            // STRENGTH is the measured in-channel power in dBFS; receivers are uncalibrated.
            let level = match name.to_ascii_uppercase().as_str() {
                "STRENGTH" => state.measured_strength_dbfs().map(f64::from),
                "SQL" => state.radio.squelch_level.map(f64::from),
                _ => None,
            };
            match level {
                Some(v) => (RigctlResponse::Level(v).format_wire(), false),
                None => report(false),
            }
        }
        RigctlCommand::SetLevel { name, value } => {
            let level = value as f32;
            if !level.is_finite() || !name.eq_ignore_ascii_case("SQL") {
                return report(false);
            }
            state.radio.squelch_level = Some(level);
            state.apply_channel();
            report(true)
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
        RigctlCommand::Aos => report(state.start_recorder().is_ok()),
        RigctlCommand::Los => report(state.stop_recorder().is_ok()),
        RigctlCommand::Start => report(state.start_source().is_ok()),
        RigctlCommand::Stop => report(state.stop_source().is_ok()),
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

/// What a connection must do after its RPC has been answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FollowUp {
    None,
    /// `source.start`: send one spectrum, meter and constellation frame.
    Burst,
    /// `audio.configure`: start or stop pushing `SAUD` to this client.
    Audio(bool),
    /// `frontend.configure`: update per-connection spectrum push / encoding.
    Frontend {
        spectrum_push: Option<bool>,
        sfft_encoding: Option<SfftEncoding>,
    },
    /// Send the kept picture.
    Picture,
}

/// Parse a request; `params` may be omitted or `{}` when no parameter is required.
fn parse_rpc(mut req: Value) -> Option<BridgeRpcRequest> {
    if let Ok(rpc) = serde_json::from_value(req.clone()) {
        return Some(rpc);
    }
    let fields = req.as_object_mut()?;
    match fields.get("params") {
        None => {
            fields.insert("params".to_string(), json!({}));
        }
        // Methods without parameters are unit variants, which serde only accepts bare.
        Some(Value::Object(p)) if p.is_empty() => {
            fields.remove("params");
        }
        Some(_) => return None,
    }
    serde_json::from_value(req).ok()
}

fn handle_ws_text(
    state: &Arc<Mutex<ServeState>>,
    text: &str,
) -> Result<(BridgeRpcResponse, FollowUp), BridgeRpcResponse> {
    if text.len() > MAX_WS_TEXT_PAYLOAD_BYTES {
        return Err(BridgeRpcResponse::failure(
            None,
            format!("WebSocket text payload exceeds {MAX_WS_TEXT_PAYLOAD_BYTES}-byte limit"),
        ));
    }
    let fail = |id, msg: &str| Ok((BridgeRpcResponse::failure(id, msg), FollowUp::None));
    let req: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(err) => return fail(None, &format!("invalid JSON: {err}")),
    };
    let fallback_id = req.get("id").and_then(Value::as_u64);
    let Some(rpc) = parse_rpc(req) else {
        return fail(fallback_id, "unknown or invalid RPC method");
    };
    let follow_up = match &rpc.call {
        BridgeRpcCall::SourceStart => FollowUp::Burst,
        BridgeRpcCall::AudioConfigure(p) => FollowUp::Audio(p.enabled),
        BridgeRpcCall::FrontendConfigure(p) => FollowUp::Frontend {
            spectrum_push: p.spectrum_push,
            sfft_encoding: p.sfft_encoding,
        },
        BridgeRpcCall::HistoryPicture => FollowUp::Picture,
        _ => FollowUp::None,
    };
    let Ok(mut st) = state.lock() else {
        return fail(fallback_id, "internal server state lock poisoned");
    };
    // Predicting takes a while and needs nothing from the receiver: do not hold its lock.
    if let BridgeRpcCall::SatellitePasses(_) = &rpc.call {
        let (store, data_dir) = (Arc::clone(&st.satellites), st.data_dir.clone());
        let station = st.station;
        drop(st);
        let resp = satellite_passes(Some(rpc.id), &store, data_dir.as_deref(), station);
        return Ok((resp, FollowUp::None));
    }
    let resp = handle_bridge_rpc(&mut st, rpc);
    let follow_up = if resp.ok { follow_up } else { FollowUp::None };
    Ok((resp, follow_up))
}

fn handle_ws_client(
    stream: TcpStream,
    state: &Arc<Mutex<ServeState>>,
    thin_stream: bool,
    access: &AccessPolicy,
) {
    handle_ws_client_with_timeouts(
        stream,
        state,
        thin_stream,
        WS_HANDSHAKE_TIMEOUT,
        WS_WRITE_TIMEOUT,
        access,
    );
}

/// Outgoing half of a WebSocket connection, shared by its reader and pusher threads.
struct ClientLink {
    socket: Mutex<TcpStream>,
    thin: Option<Mutex<ClientThinStream>>,
    live: LiveHandle,
    stream_params: Arc<SpectrumStreamParams>,
    hub: Arc<EventHub>,
    events: Arc<Outbox>,
    frame_seq: AtomicU32,
    last_frame: Mutex<Option<u64>>,
    /// Source errors already reported to this client.
    errors_seen: AtomicU64,
    /// Reconnections already reported to this client.
    recoveries_seen: AtomicU64,
    audio: AtomicBool,
    spectrum_push: AtomicBool,
    sfft_u8: AtomicBool,
    closed: AtomicBool,
}

impl ClientLink {
    /// Write under the socket lock; a failed or timed-out write ends the connection because
    /// the peer may have received half a frame.
    fn write(&self, send: impl FnOnce(&mut TcpStream) -> io::Result<()>) -> bool {
        let Ok(mut socket) = self.socket.lock() else {
            return false;
        };
        if self.closed.load(Ordering::SeqCst) {
            return false;
        }
        let ok = send(&mut socket).is_ok();
        if !ok {
            self.closed.store(true, Ordering::SeqCst);
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
        ok
    }

    fn send_text(&self, value: &impl serde::Serialize) -> bool {
        let text = serde_json::to_string(value).unwrap_or_default();
        self.write(|s| ws::write_text(s, &text))
    }

    /// Send a binary frame unless the Thin-Stream budget is exhausted.
    fn send_frame(&self, tag: BinaryFrameTag, raw: Vec<u8>) -> bool {
        let frame = match self.thin.as_ref() {
            None => Some(raw).filter(|r| !r.is_empty()),
            Some(thin) => {
                let seq = self.frame_seq.fetch_add(1, Ordering::Relaxed);
                let Ok(mut thin) = thin.lock() else {
                    return false;
                };
                thin.encode_frame(tag, seq, raw, true)
            }
        };
        frame.is_none_or(|f| self.write(|s| ws::write_binary(s, &f)))
    }

    /// Send a frame the client asked for: it is not live data, so none of it is dropped.
    fn send_asked_frame(&self, tag: BinaryFrameTag, raw: Vec<u8>) -> bool {
        let frame = if self.thin.is_none() {
            raw
        } else {
            let seq = self.frame_seq.fetch_add(1, Ordering::Relaxed);
            let Ok(packet) = ThinStreamPacket::new(tag, seq, raw) else {
                return false;
            };
            packet.encode()
        };
        self.write(|s| ws::write_binary(s, &frame))
    }

    fn dropped_by_budget(&self) -> u64 {
        self.thin
            .as_ref()
            .and_then(|t| t.lock().ok())
            .map_or(0, |t| t.budget.dropped_frames)
    }

    /// Send the decoder events and strips of pictures queued for this client.
    fn send_events(&self) -> bool {
        while let Some(text) = self.events.pop_event() {
            if !self.write(|s| ws::write_text(s, &text)) {
                return false;
            }
        }
        while let Some(strip) = self.events.pop_replay() {
            if !self.send_asked_frame(BinaryFrameTag::SatelliteImage, strip.to_vec()) {
                return false;
            }
        }
        while let Some(strip) = self.events.pop_strip() {
            if !self.send_frame(BinaryFrameTag::SatelliteImage, strip.to_vec()) {
                return false;
            }
        }
        true
    }

    /// Report a source failure this client has not heard about yet.
    fn send_new_source_error(&self) -> bool {
        let status = self.live.status();
        if self.errors_seen.swap(status.error_count, Ordering::SeqCst) != status.error_count {
            if let Some(err) = status.last_error.as_ref() {
                if !self.send_text(&source_error_event(err, &status)) {
                    return false;
                }
            }
        }
        if self
            .recoveries_seen
            .swap(status.recoveries, Ordering::SeqCst)
            == status.recoveries
        {
            return true;
        }
        self.send_text(&BridgeRpcEvent {
            event: "source.recovered".to_string(),
            data: json!({
                "running": status.running,
                "centerFreq": status.center_freq_hz,
                "sampleRate": status.sample_rate_hz,
            }),
        })
    }

    /// Answer `SYNC` or `source.start` with the latest live frame, never an older tuning.
    fn send_live_frame(&self, (min_db, max_db): (f32, f32), constellation: bool) -> bool {
        let after = self.last_frame.lock().ok().and_then(|seq| *seq);
        let frame = match self.live.latest_frame(after, FRAME_TIMEOUT) {
            Ok(frame) => frame,
            Err(LiveError::Source(err)) => {
                let status = self.live.status();
                self.errors_seen.store(status.error_count, Ordering::SeqCst);
                return self.send_text(&source_error_event(&err, &status));
            }
            Err(err) => {
                let status = self.live.status();
                let running = status.running;
                let mut data = json!({ "message": err.to_string(), "running": running });
                if status.device.driver == "sim" {
                    data["simulated"] = json!(true);
                }
                return self.send_text(&BridgeRpcEvent {
                    event: if running {
                        "source.stalled"
                    } else {
                        "source.stopped"
                    }
                    .to_string(),
                    data,
                });
            }
        };
        if let Ok(mut last) = self.last_frame.lock() {
            *last = Some(frame.seq);
        }
        let snr_db = self.live.channel_status().map_or(0.0, |c| c.snr_db);
        self.send_spectrum_frame(&frame, (min_db, max_db), snr_db, constellation)
    }

    fn send_spectrum_frame(
        &self,
        frame: &LiveFrame,
        (min_db, max_db): (f32, f32),
        snr_db: f32,
        constellation: bool,
    ) -> bool {
        let meter = SmtrFrame {
            peak_mag: frame.peak_mag,
            rms_dbfs: frame.rms_dbfs,
            clip_ratio: frame.clip_ratio,
            vfo_snr_db: snr_db,
        };
        let spectrum = sfft_frame(frame, min_db, max_db);
        let encoded_sfft = if self.sfft_u8.load(Ordering::Relaxed) {
            spectrum.encode_u8().unwrap_or_default()
        } else {
            spectrum.encode().unwrap_or_default()
        };
        let mut ok = self.send_frame(BinaryFrameTag::Fft, encoded_sfft)
            && self.send_frame(BinaryFrameTag::Meter, meter.encode().to_vec());
        if ok && constellation && !frame.constellation.is_empty() {
            let points = frame
                .constellation
                .iter()
                .map(|c| cq_protocol::IqPoint { i: c.re, q: c.im })
                .collect();
            let scon = SconFrame {
                snr_db,
                flags: 0,
                points,
            };
            ok = self.send_frame(
                BinaryFrameTag::Constellation,
                scon.encode().unwrap_or_default(),
            );
        }
        ok
    }

    /// Non-blocking live spectrum push for `push_live_data`.
    fn push_spectrum_if_ready(&self) -> bool {
        let after = self.last_frame.lock().ok().and_then(|seq| *seq);
        let frame = match self.live.latest_frame(after, Duration::ZERO) {
            Ok(frame) => frame,
            Err(
                LiveError::Timeout
                | LiveError::Stopped
                | LiveError::Closed
                | LiveError::Rejected(_),
            ) => return true,
            Err(LiveError::Source(_)) => return self.send_new_source_error(),
        };
        if after == Some(frame.seq) {
            return true;
        }
        if let Ok(mut last) = self.last_frame.lock() {
            *last = Some(frame.seq);
        }
        if let Some(Ok(mut thin)) = self.thin.as_ref().map(Mutex::lock) {
            thin.sync_limit(self.stream_params.limit_bps());
        }
        let before = self.dropped_by_budget();
        let range = self.stream_params.range();
        let snr_db = self.live.channel_status().map_or(0.0, |c| c.snr_db);
        let ok = self.send_spectrum_frame(&frame, range, snr_db, false);
        let dropped = self.dropped_by_budget().saturating_sub(before);
        if dropped > 0 {
            self.stream_params.record_drops(dropped);
        }
        ok
    }
}

/// Push audio, spectrum (when opted in), and source errors to one client until its connection closes.
///
/// The subscription queue is bounded: while this thread is blocked on a slow socket the
/// pipeline discards that client's oldest audio and everybody else is unaffected.
fn push_live_data(link: &ClientLink) {
    let mut subscription = None;
    let mut next_spectrum_at = Instant::now();
    link.events.set_waker(thread::current());
    while !link.closed.load(Ordering::SeqCst) {
        if !link.send_new_source_error() || !link.send_events() {
            return;
        }
        let audio_on = link.audio.load(Ordering::SeqCst);
        let push_on = link.spectrum_push.load(Ordering::SeqCst);
        if !audio_on && !push_on {
            subscription = None;
            thread::park_timeout(Duration::from_millis(100));
            next_spectrum_at = Instant::now();
            continue;
        }

        let period = Duration::from_secs_f64(1.0 / f64::from(link.stream_params.rate_hz()));
        if audio_on {
            let audio =
                subscription.get_or_insert_with(|| link.live.subscribe_audio(CLIENT_AUDIO_CHUNKS));
            let wait = if push_on {
                next_spectrum_at
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(15))
            } else {
                Duration::from_millis(100)
            };
            if let Some(chunk) = audio.recv_timeout(wait) {
                let frame = saud_frame(&chunk).encode().unwrap_or_default();
                if link.audio.load(Ordering::SeqCst)
                    && !link.send_frame(BinaryFrameTag::Audio, frame)
                {
                    return;
                }
            }
        } else {
            subscription = None;
        }

        if push_on {
            let now = Instant::now();
            if now >= next_spectrum_at {
                if !link.push_spectrum_if_ready() {
                    return;
                }
                next_spectrum_at = Instant::now() + period;
            }
            if !audio_on {
                let sleep_for = next_spectrum_at.saturating_duration_since(Instant::now());
                if !sleep_for.is_zero() {
                    thread::park_timeout(sleep_for);
                }
            }
        }
    }
}

fn handle_ws_client_with_timeouts(
    mut stream: TcpStream,
    state: &Arc<Mutex<ServeState>>,
    thin_stream: bool,
    handshake_timeout: Duration,
    write_timeout: Duration,
    access: &AccessPolicy,
) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(write_timeout));
    let _ = stream.set_read_timeout(Some(handshake_timeout));
    let Ok((mut reader, upgrade)) = ws::read_upgrade(&mut stream) else {
        return;
    };
    if let Err(refusal) = access.check(&upgrade) {
        let peer = stream
            .peer_addr()
            .map_or_else(|_| "unknown peer".to_string(), |a| a.to_string());
        eprintln!(
            "cq-sentinel serve: refused WebSocket from {peer}: {}",
            refusal.reason
        );
        let _ = ws::reject(&mut stream, refusal.status);
        return;
    }
    if ws::accept(&mut stream, &upgrade, access::SUBPROTOCOL).is_err() {
        return;
    }
    let _ = stream.set_read_timeout(None);

    let (link, _client_guard) = {
        let Ok(mut st) = state.lock() else {
            return;
        };
        st.clients = st.clients.saturating_add(1);
        let limit = st.thin_stream_budget.limit_bytes_per_sec;
        let link = Arc::new(ClientLink {
            socket: Mutex::new(stream),
            thin: thin_stream.then(|| Mutex::new(ClientThinStream::new(limit))),
            live: st.live.handle(),
            stream_params: Arc::clone(&st.stream_params),
            hub: Arc::clone(&st.decoders.hub),
            events: st.decoders.hub.register(),
            frame_seq: AtomicU32::new(0),
            last_frame: Mutex::new(None),
            errors_seen: AtomicU64::new(st.live.status().error_count),
            recoveries_seen: AtomicU64::new(st.live.status().recoveries),
            audio: AtomicBool::new(false),
            spectrum_push: AtomicBool::new(false),
            sfft_u8: AtomicBool::new(thin_stream),
            closed: AtomicBool::new(false),
        });
        (link, WsClientGuard { state })
    };
    let pusher_link = Arc::clone(&link);
    let Ok(pusher) = thread::Builder::new()
        .name("cq-ws-push".to_string())
        .spawn(move || push_live_data(&pusher_link))
    else {
        link.hub.unregister(&link.events);
        return;
    };

    serve_ws_requests(&mut reader, state, &link, pusher.thread());

    link.closed.store(true, Ordering::SeqCst);
    if let Ok(socket) = link.socket.lock() {
        let _ = socket.shutdown(std::net::Shutdown::Write);
    }
    if link.audio.load(Ordering::SeqCst) {
        set_client_audio(state, &link, false);
    }
    link.hub.unregister(&link.events);
    pusher.thread().unpark();
    let _ = pusher.join();
}

/// Switch audio for one client and keep the shared "anybody listening" flag in step.
fn set_client_audio(state: &Arc<Mutex<ServeState>>, link: &ClientLink, enabled: bool) {
    if link.audio.swap(enabled, Ordering::SeqCst) == enabled {
        return;
    }
    if let Ok(mut st) = state.lock() {
        st.audio_clients = if enabled {
            st.audio_clients.saturating_add(1)
        } else {
            st.audio_clients.saturating_sub(1)
        };
        st.audio_streaming = st.audio_clients > 0;
    }
}

/// Handle one client's messages until it disconnects or misbehaves.
fn serve_ws_requests(
    reader: &mut BufReader<TcpStream>,
    state: &Arc<Mutex<ServeState>>,
    link: &ClientLink,
    pusher: &thread::Thread,
) {
    // Fetch what a frame reply needs without holding the state lock while waiting for data.
    let send_frame = |constellation: bool| {
        let before = link.dropped_by_budget();
        let range = {
            let Ok(st) = state.lock() else {
                return false;
            };
            if let Some(Ok(mut thin)) = link.thin.as_ref().map(Mutex::lock) {
                thin.sync_limit(st.thin_stream_budget.limit_bytes_per_sec);
            }
            (st.fft_min, st.fft_max)
        };
        let ok = link.send_live_frame(range, constellation);
        let dropped = link.dropped_by_budget().saturating_sub(before);
        if dropped > 0 {
            if let Ok(mut st) = state.lock() {
                let total = &mut st.thin_stream_budget.dropped_frames;
                *total = total.saturating_add(dropped);
            }
        }
        ok
    };

    while let Ok(msg) = ws::read_frame(reader) {
        let ok = match msg {
            WsMessage::Text(text) => match handle_ws_text(state, &text) {
                Ok((mut resp, follow_up)) => {
                    // Audio stops before and starts after the reply that announces it.
                    if follow_up == FollowUp::Audio(false) {
                        set_client_audio(state, link, false);
                    }
                    if let FollowUp::Frontend {
                        spectrum_push,
                        sfft_encoding,
                    } = follow_up
                    {
                        // Stop push before sending the reply; start push only after the reply.
                        if spectrum_push == Some(false) {
                            link.spectrum_push.store(false, Ordering::SeqCst);
                        }
                        if let Some(enc) = sfft_encoding {
                            link.sfft_u8
                                .store(enc == SfftEncoding::U8, Ordering::Relaxed);
                        }
                        let effective_push = spectrum_push
                            .unwrap_or_else(|| link.spectrum_push.load(Ordering::SeqCst));
                        if let Some(Value::Object(map)) = resp.result.as_mut() {
                            map.insert("spectrumPush".to_string(), Value::Bool(effective_push));
                            map.insert(
                                "sfftEncoding".to_string(),
                                Value::String(
                                    if link.sfft_u8.load(Ordering::Relaxed) {
                                        "u8"
                                    } else {
                                        "f32"
                                    }
                                    .to_string(),
                                ),
                            );
                        }
                    }
                    link.send_text(&resp)
                        && match follow_up {
                            FollowUp::Burst => send_frame(true),
                            FollowUp::Picture => {
                                link.hub.replay_picture(&link.events);
                                true
                            }
                            FollowUp::Audio(true) => {
                                set_client_audio(state, link, true);
                                pusher.unpark();
                                true
                            }
                            FollowUp::Frontend {
                                spectrum_push: Some(true),
                                ..
                            } => {
                                link.spectrum_push.store(true, Ordering::SeqCst);
                                pusher.unpark();
                                true
                            }
                            FollowUp::Audio(false) | FollowUp::Frontend { .. } | FollowUp::None => {
                                true
                            }
                        }
                }
                Err(resp) => {
                    let _ = link.send_text(&resp) && link.write(ws::write_close);
                    false
                }
            },
            WsMessage::Binary(data) => data != b"SYNC" || send_frame(false),
            WsMessage::Ping(payload) => link.write(|s| ws::write_pong(s, &payload)),
            WsMessage::Pong(_) => true,
            WsMessage::Close => {
                let _ = link.write(ws::write_close);
                false
            }
        };
        if !ok {
            return;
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
        // A web page can POST to this port: hang up before its body is read as commands.
        if trimmed.ends_with(" HTTP/1.1") || trimmed.ends_with(" HTTP/1.0") {
            eprintln!("cq-sentinel serve: refused an HTTP request on the rigctl port");
            break;
        }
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

/// Source parameters that match how `uri` opens its device; empty means automatic gain.
fn initial_source_params(uri: &DeviceUri) -> BTreeMap<String, Value> {
    let mut params = BTreeMap::new();
    if let DeviceUri::RtlSdr(spec) = uri {
        if let Some(gain) = spec.gain_tenth_db {
            params.insert("agc".to_string(), json!(false));
            params.insert("gain".to_string(), json!(f64::from(gain) / 10.0));
        }
    }
    params
}

/// Describe the source given on the command line.
///
/// A recording keeps its own frequency and rate unless they were overridden explicitly.
fn configured_source(uri: &DeviceUri, cfg: &ServeConfig) -> Result<KnownSource, String> {
    if let DeviceUri::SigMf { path } = uri {
        let mut recording =
            inspect_recording(path).map_err(|e| format!("failed to open SigMF '{path}': {e}"))?;
        recording.center_freq_hz = cfg.center_freq_hz.unwrap_or(recording.center_freq_hz);
        recording.sample_rate_hz = cfg.sample_rate_hz.unwrap_or(recording.sample_rate_hz);
        return Ok(KnownSource {
            id: String::new(),
            factory: Some(recording_factory(
                path.clone(),
                recording.center_freq_hz,
                recording.sample_rate_hz,
                cfg.loop_recordings,
            )),
            center_freq_hz: recording.center_freq_hz,
            sample_rate_hz: recording.sample_rate_hz,
            recording: Some(recording),
        });
    }
    let device = cfg.device.clone();
    // Without a gain on the command line, set one so that the reported AGC state is true.
    let automatic_gain = initial_source_params(uri).is_empty();
    Ok(KnownSource {
        id: String::new(),
        factory: Some(Arc::new(move |center, rate| {
            let mut backend =
                open_source(device.as_deref(), None, center, rate).map_err(HwError::Unavailable)?;
            if automatic_gain {
                if let Err(err) = backend.set_gain(None) {
                    eprintln!("cq-sentinel serve: warning: cannot enable automatic gain: {err}");
                }
            }
            Ok(LiveSource::new(backend, center, rate))
        })),
        center_freq_hz: cfg.center_freq_hz.unwrap_or(DEFAULT_SERVE_FREQ_HZ),
        sample_rate_hz: cfg.sample_rate_hz.unwrap_or(DEFAULT_SERVE_SAMPLE_RATE_HZ),
        recording: None,
    })
}

/// Start the WebSocket Bridge + `rigctl` TCP server and block until SIGTERM or Ctrl-C.
pub fn run_serve(cfg: ServeConfig) -> ExitCode {
    let shutdown = ServeShutdownHandle::new();
    if let Err(err) = crate::signals::install(shutdown.flag()) {
        return emit_serve_err(
            &format!("cannot install signal handlers: {err}"),
            cfg.json_ready,
        );
    }
    run_serve_with_shutdown(cfg, &shutdown)
}

pub fn emit_serve_err(message: &str, json_ready: bool) -> ExitCode {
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

    let mut cfg = cfg;
    if cfg.device.is_none() {
        cfg.device = autodetected_device();
    }
    let Some(device_arg) = cfg.device.as_deref() else {
        return emit_serve_err(
            "no RTL-SDR dongle found and no --device given (e.g. --device rtl_tcp://127.0.0.1:1234, --device sigmf:///path/to/capture.sigmf-meta, or --device sim for synthetic test data)",
            cfg.json_ready,
        );
    };
    let uri = match resolve_device_uri(Some(device_arg), None) {
        Ok(u) => u,
        Err(err) => return emit_serve_err(&err, cfg.json_ready),
    };
    let known = match configured_source(&uri, &cfg) {
        Ok(known) => known,
        Err(err) => return emit_serve_err(&err, cfg.json_ready),
    };
    let access = match access_policy(&cfg) {
        Ok(access) => Arc::new(access),
        Err(err) => return emit_serve_err(&err, cfg.json_ready),
    };
    let source = match known
        .factory
        .as_ref()
        .ok_or_else(|| HwError::Unavailable("no source factory".to_string()))
        .and_then(|open| open(known.center_freq_hz, known.sample_rate_hz))
    {
        Ok(src) => match known.factory.as_ref() {
            Some(factory) if known.recording.is_none() => src.reopenable(Arc::clone(factory)),
            _ => src,
        },
        Err(err) => return emit_serve_err(&err.to_string(), cfg.json_ready),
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

    let mut state = ServeState::new_with_live_source(
        bound_ws_port,
        cfg.rigctl_host.clone(),
        bound_rigctl_port.unwrap_or(0),
        cfg.enable_rigctl,
        source,
    );
    state.sources = vec![KnownSource {
        id: state.selected_source.clone(),
        ..known
    }];
    state.source_params = initial_source_params(&uri);
    state.loop_recordings = cfg.loop_recordings;
    state.station = cfg.station;
    state.thin_stream_enabled = cfg.thin_stream;
    let effective_spectrum_fps = cfg
        .spectrum_fps
        .unwrap_or(if cfg.thin_stream {
            DEFAULT_THIN_STREAM_SPECTRUM_FPS
        } else {
            DEFAULT_SPECTRUM_FPS
        })
        .clamp(1, 120);
    state.frontend.fft_rate = Some(effective_spectrum_fps);
    state.recalculate_thin_stream_budget();
    state.apply_spectrum();
    if let Some(dir) = state.data_dir.clone() {
        state.decoders.hub.persist_history_in(dir);
    }
    let is_simulated = state.is_simulated();
    let selected_source = state.selected_source.clone();
    if is_simulated {
        eprintln!(
            "cq-sentinel serve: SIMULATED source. Its NFM test carrier is at centre +{SIM_NFM_OFFSET_HZ} Hz; \
             the default VFO is at the centre and hears only noise, which the NFM demodulator mutes, \
             so audio and recordings are silent until the VFO moves there (vfo.setOffset)."
        );
    } else if selected_source.starts_with("rtlsdr") {
        eprintln!(
            "cq-sentinel serve: native rtlsdr-nusb source ({selected_source}). \
             If UHF gain on a Blog V4 / V4 Lite reads lower than expected, try rtl_tcp:// (rtl-sdr-blog)."
        );
    }
    let state = Arc::new(Mutex::new(state));

    let session_path = cfg.session_path.unwrap_or_else(default_session_path);
    let session_info = SessionInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        pid: std::process::id(),
        ws_url: format!("ws://{}", format_socket_addr(&cfg.ws_host, bound_ws_port)),
        ws_port: bound_ws_port,
        rigctl_port: bound_rigctl_port,
        thin_stream: cfg.thin_stream,
        spectrum_fps: Some(effective_spectrum_fps),
        safety_mode: McpSafetyMode::RxOnly,
    };
    if let Err(err) = write_session_file(&session_path, &session_info) {
        eprintln!(
            "cq-sentinel serve: warning: failed to write session file {}: {err}",
            session_path.display()
        );
    }

    if cfg.json_ready {
        let mut ready = serde_json::to_value(&session_info).unwrap_or_else(|_| json!({}));
        if is_simulated {
            if let Some(obj) = ready.as_object_mut() {
                obj.insert("simulated".to_string(), Value::Bool(true));
            }
        }
        let _ = crate::stdout_writeln(&ready.to_string());
    } else {
        let sim_suffix = if is_simulated { " simulated=true" } else { "" };
        let _ = crate::stdout_writeln(&format!(
            "cq-sentinel serve v{}: source={} ws={} rigctl={} thin_stream={} session={}{}",
            session_info.version,
            selected_source,
            session_info.ws_url,
            bound_rigctl_port.map_or_else(
                || "disabled".to_string(),
                |p| format!("{}:{}", cfg.rigctl_host, p)
            ),
            cfg.thin_stream,
            session_path.display(),
            sim_suffix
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

    let mut last_sync = Instant::now();
    while !shutdown.is_requested() {
        if last_sync.elapsed() >= Duration::from_millis(100) {
            last_sync = Instant::now();
            // Disarm TX promptly after a source failure even when no client is asking.
            if let Ok(mut st) = state.lock() {
                st.sync_live();
            }
        }
        if let Ok(mut st) = state.lock() {
            st.sweep_tick();
        }
        match ws_listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let st = Arc::clone(&state);
                let thin = cfg.thin_stream;
                let access = Arc::clone(&access);
                thread::spawn(move || handle_ws_client(stream, &st, thin, &access));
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
    fn rtlsdr_uri_gain_is_reported_and_kept_as_manual_gain() {
        let uri = DeviceUri::parse("rtlsdr://0?gain=28").unwrap();
        assert_eq!(
            json!(initial_source_params(&uri)),
            json!({"agc": false, "gain": 28.0})
        );
        for automatic in ["rtlsdr://0", "rtl_tcp://127.0.0.1:1234", "sim"] {
            let uri = DeviceUri::parse(automatic).unwrap();
            assert!(initial_source_params(&uri).is_empty(), "{automatic}");
        }
    }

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
    fn empty_params_are_the_same_as_none() {
        for method in ["sigmf.start", "engine.getState", "recorder.start"] {
            for req in [
                json!({ "id": 1, "method": method }),
                json!({ "id": 1, "method": method, "params": {} }),
            ] {
                assert!(parse_rpc(req.clone()).is_some(), "{req}");
            }
        }
        assert!(
            parse_rpc(json!({ "id": 1, "method": "tuner.setFrequency", "params": {} })).is_none()
        );
        assert!(parse_rpc(json!({ "id": 1, "method": "sigmf.start", "params": [1] })).is_none());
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
        assert_eq!(push, FollowUp::None);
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

    /// Call a method the way a client does, returning its result or error message.
    fn rpc(st: &mut ServeState, method: &str, params: Value) -> Result<Value, String> {
        let mut req = json!({ "id": 7, "method": method });
        if !params.is_null() {
            req["params"] = params;
        }
        let parsed = parse_rpc(req).unwrap_or_else(|| panic!("{method} does not parse"));
        let resp = handle_bridge_rpc(st, parsed);
        assert_eq!(resp.id, Some(7));
        if resp.ok {
            Ok(resp.result.expect("result"))
        } else {
            Err(resp.error.expect("error message"))
        }
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let seq = OUTPUT_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("cq-serve-test-{}-{seq}", std::process::id()));
            fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Simulated receiver whose data directory is a temporary one.
    fn sim_state(dir: &TempDir) -> ServeState {
        let mut st = ServeState::new(5259, "127.0.0.1".to_string(), 4532, true);
        st.data_dir = Some(dir.0.join("out"));
        st
    }

    fn files_in(dir: &Path) -> usize {
        fs::read_dir(dir).map_or(0, Iterator::count)
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one table row per case
    fn every_method_either_works_or_says_that_it_does_not() {
        let dir = TempDir::new();
        let mut st = sim_state(&dir);
        let null = Value::Null;
        // Methods with their own tests below: sigmf.load, sigmf/recorder/replay effects, tx.*.
        let cases = [
            (
                "tuner.setFrequency",
                json!({"freq": 145_500_000.0, "vfo": "Radio", "mode": "normal"}),
                true,
            ),
            ("bridge.ping", null.clone(), true),
            ("engine.getState", null.clone(), true),
            (
                "tuner.setFrequency",
                json!({"freq": 145_500_000.0, "vfo": "Radio"}),
                true,
            ),
            (
                "tuner.setFrequency",
                json!({"freq": 145_500_000.0, "vfo": "Nope"}),
                false,
            ),
            (
                "tuner.setFrequency",
                json!({"freq": 145_500_000.0, "mode": "DRM"}),
                false,
            ),
            ("source.select", json!({"name": "sim:0"}), true),
            ("source.select", json!({"name": "rtl_tcp:elsewhere"}), false),
            ("source.stop", null.clone(), true),
            ("source.start", null.clone(), true),
            ("source.getSchema", json!({}), true),
            ("source.getSchema", json!({"source": "nope"}), false),
            ("source.refreshDevices", json!({}), true),
            (
                "source.setParams",
                json!({"key": "gain", "value": 20}),
                true,
            ),
            (
                "source.setParams",
                json!({"key": "bias_tee", "value": true}),
                false,
            ),
            (
                "source.setParams",
                json!({"key": "gain", "value": "max"}),
                false,
            ),
            (
                "audio.configure",
                json!({"enabled": true, "vfo": "Radio"}),
                true,
            ),
            (
                "audio.configure",
                json!({"enabled": true, "vfo": "Nope"}),
                false,
            ),
            (
                "frontend.configure",
                json!({"fftSize": 2048, "fftRate": 30}),
                true,
            ),
            ("frontend.configure", json!({"decimation": 2}), false),
            ("frontend.configure", json!({"dcBlocking": true}), false),
            ("frontend.configure", json!({"invertIQ": true}), false),
            ("replay.dumpLast", json!({"seconds": 5}), false),
            (
                "replay.configure",
                json!({"enabled": true, "seconds": 5}),
                false,
            ),
            ("replay.configure", json!({"seconds": 20}), true),
            ("sigmf.stop", null.clone(), false),
            ("recorder.stop", null.clone(), false),
            ("recorder.start", json!({"mode": "baseband"}), false),
            ("sigmf.load", json!({"path": "   "}), false),
            (
                "sigmf.load",
                json!({"path": "/nonexistent/capture.sigmf-meta"}),
                false,
            ),
            ("tx.getStatus", null.clone(), true),
            ("rigctl.getStatus", null.clone(), true),
            ("rigctl.setEnabled", json!({"enabled": true}), true),
            ("rigctl.setEnabled", json!({"enabled": false}), false),
            (
                "rigctl.setEnabled",
                json!({"enabled": true, "port": 4999}),
                false,
            ),
            ("vfo.remove", json!({"name": "Radio"}), false),
            ("vfo.remove", json!({"name": "Nope"}), false),
            ("vfo.select", json!({"vfo": "Nope"}), false),
            ("vfo.create", json!({"name": "Radio"}), false),
            (
                "vfo.create",
                json!({"name": "A", "offset": 5_000_000.0}),
                false,
            ),
            ("vfo.create", json!({"name": "A", "mode": "DRM"}), false),
            ("radio.setMode", json!({"mode": "DRM"}), false),
            (
                "radio.setMode",
                json!({"mode": "AM", "radioName": "Nope"}),
                false,
            ),
            ("radio.setBandwidth", json!({"bandwidth": 200_000.0}), false),
            ("radio.setDeemphasis", json!({"us": 60}), false),
            ("radio.setDsp", json!({"nbEnabled": false}), true),
            ("radio.setDsp", json!({"nbEnabled": true}), false),
            ("radio.setDsp", json!({"fmnrEnabled": true}), false),
            ("radio.setDsp", json!({"highPass": true}), false),
            ("fft.setRange", json!({"min": -125.0, "max": -15.0}), true),
            ("decoders.list", null.clone(), true),
            (
                "decoders.setEnabled",
                json!({"instance": "aprs", "enabled": true}),
                true,
            ),
            (
                "decoders.setEnabled",
                json!({"instance": "aprs", "enabled": false}),
                true,
            ),
            (
                "decoders.setEnabled",
                json!({"instance": "nope", "enabled": false}),
                false,
            ),
            ("decoders.activate", json!({"module": "cw"}), true),
            ("decoders.activate", json!({"module": "meteor-lrpt"}), true),
            (
                "decoders.activate",
                json!({"module": "aprs", "freqHz": 1_000_000}),
                false,
            ),
            (
                "decoders.activate",
                json!({"module": "cw", "enabled": false}),
                true,
            ),
            ("aprs.igate.getStatus", null.clone(), true),
            ("aprs.igate.configure", json!({"enabled": false}), true),
            ("aprs.igate.configure", json!({"enabled": true}), false),
            ("aprs.igate.configure", json!({"passcode": 12345}), false),
            // The state has no station location.
            ("satellite.passes", json!({}), false),
        ];
        for (method, params, works) in cases {
            let outcome = rpc(&mut st, method, params.clone());
            assert_eq!(outcome.is_ok(), works, "{method} {params}: {outcome:?}");
            if let Ok(result) = outcome {
                assert_eq!(result["simulated"], true, "{method} must be labelled");
            }
        }
        rpc(
            &mut st,
            "decoders.setEnabled",
            json!({"instance": "meteor-lrpt", "enabled": false}),
        )
        .expect("meteor off");
        // Nothing that failed left a trace.
        let snap = rpc(&mut st, "engine.getState", Value::Null).expect("state");
        assert_eq!(snap["centerFreq"], json!(145_500_000.0));
        assert_eq!(snap["radio"]["mode"], "NFM");
        assert_eq!(snap["radio"]["nbEnabled"], false);
        assert_eq!(snap["rigctl"]["listening"], true);
        assert_eq!(snap["vfos"].as_array().map(Vec::len), Some(1));
        assert_eq!(snap["recorder"]["active"], false);
        assert_eq!(snap["sigmf"]["active"], false);
        assert_eq!(snap["replay"]["enabled"], false);
        assert!(snap["decoders"]
            .as_array()
            .expect("decoders")
            .iter()
            .all(|d| d["enabled"] == false));
        assert_eq!(files_in(&dir.0.join("out")), 0);
    }

    #[test]
    fn satellite_passes_are_real_data_even_on_a_simulated_source() {
        let dir = TempDir::new();
        let mut st = sim_state(&dir);
        st.satellites = Arc::new(TleStore::new(Box::new(|_| Err("offline".to_string()))));
        st.station = Some(Station {
            lat_deg: 40.4169,
            lon_deg: -3.7035,
        });
        let result = rpc(&mut st, "satellite.passes", json!({})).expect("report");
        assert_eq!(result.get("simulated"), None);
        assert_eq!(result["satellites"].as_array().map(Vec::len), Some(2));
        assert_eq!(result["passes"], json!([]));
    }

    #[test]
    fn the_station_is_the_servers_and_clients_cannot_change_it() {
        let dir = TempDir::new();
        let mut st = sim_state(&dir);
        st.satellites = Arc::new(TleStore::new(Box::new(|_| Err("offline".to_string()))));
        // What an older client sends: its own location.
        let theirs = json!({"latDeg": 10.0, "lonDeg": 20.0});

        let snap = rpc(&mut st, "engine.getState", Value::Null).expect("state");
        assert_eq!(snap.get("station"), Some(&Value::Null));
        for params in [json!({}), theirs.clone()] {
            let err = rpc(&mut st, "satellite.passes", params).expect_err("no station");
            assert!(err.contains("no station location"), "{err}");
        }

        st.station = Some(Station {
            lat_deg: 40.0,
            lon_deg: -3.0,
        });
        let snap = rpc(&mut st, "engine.getState", Value::Null).expect("state");
        assert_eq!(snap["station"], json!({"latDeg": 40.0, "lonDeg": -3.0}));
        // Accepted and ignored, even if it would not be a place.
        for params in [theirs, json!({"latDeg": 91, "lonDeg": 0})] {
            rpc(&mut st, "satellite.passes", params).expect("report");
        }
        let snap = rpc(&mut st, "engine.getState", Value::Null).expect("state");
        assert_eq!(snap["station"]["latDeg"], 40.0);
    }

    #[test]
    fn tx_stays_on_loopback_whatever_backend_is_requested() {
        let dir = TempDir::new();
        let mut st = sim_state(&dir);
        rpc(&mut st, "tx.getStatus", Value::Null).expect("status");
        rpc(
            &mut st,
            "tx.configure",
            json!({"backend": "hackrf", "mode": "CW", "freqHz": 145_500_000.0, "txGainDb": -10.0}),
        )
        .expect("configure");
        assert_eq!(st.tx.backend, TxBackend::Loopback);
        assert_eq!(st.tx.tx_gain_db, -10.0);
        // RX-only is the default: even an armed state cannot transmit.
        rpc(&mut st, "tx.setArmed", json!({"armed": true})).expect("arm");
        assert!(rpc(&mut st, "tx.setPtt", json!({"ptt": true})).is_err());
        assert!(rpc(&mut st, "tx.sendCw", json!({"text": "CQ"})).is_err());
        assert_eq!(st.tx.samples_emitted, 0);

        st.safety_mode = McpSafetyMode::LoopbackTx;
        rpc(&mut st, "tx.setPtt", json!({"ptt": true})).expect("ptt on");
        assert!(st.tx.transmitting);
        rpc(&mut st, "tx.sendCw", json!({"text": "CQ", "wpm": 25})).expect("cw");
        assert!(st.tx.samples_emitted > 0);
        assert_eq!(st.tx.backend, TxBackend::Loopback);
        rpc(&mut st, "tx.setPtt", json!({"ptt": false})).expect("ptt off");
        assert!(!st.tx.transmitting);
    }

    #[test]
    fn vfo_and_radio_settings_stay_consistent() {
        let dir = TempDir::new();
        let mut st = sim_state(&dir);
        // A mode change picks a usable bandwidth and both views agree on it.
        let r = rpc(&mut st, "radio.setMode", json!({"mode": "wfm"})).expect("wfm");
        assert_eq!(r["bandwidth"], json!(200_000.0));
        assert_eq!(st.vfos[0].bandwidth, 200_000.0);
        rpc(&mut st, "vfo.setBandwidth", json!({"bandwidth": 180_000.0})).expect("bandwidth");
        assert_eq!(st.radio.bandwidth, Some(180_000.0));
        rpc(
            &mut st,
            "radio.setSquelch",
            json!({"enabled": true, "level": -48.0}),
        )
        .expect("sql");
        rpc(&mut st, "radio.setDeemphasis", json!({"us": 75})).expect("deemphasis");

        // Each VFO keeps its own radio settings.
        rpc(
            &mut st,
            "vfo.create",
            json!({"name": "SSB", "offset": 10_000.0, "mode": "USB"}),
        )
        .expect("create");
        assert_eq!(st.vfos[1].bandwidth, 2_700.0);
        rpc(&mut st, "vfo.select", json!({"name": "SSB"})).expect("select");
        assert_eq!(st.radio.mode.as_deref(), Some("USB"));
        assert_eq!(st.radio.instance.as_deref(), Some("SSB"));
        assert_eq!(st.radio.squelch_enabled, Some(false));
        rpc(
            &mut st,
            "vfo.setBandwidth",
            json!({"vfo": "Radio", "bandwidth": 150_000.0}),
        )
        .expect("other VFO");
        assert!(rpc(&mut st, "vfo.setOffset", json!({"offset": 900_000.0})).is_err());
        assert_eq!(st.vfos[1].offset, 10_000.0);

        // Removing the selected VFO falls back to the remaining one with its settings.
        let r = rpc(&mut st, "vfo.remove", json!({"name": "SSB"})).expect("remove");
        assert_eq!(r["selected"], "Radio");
        assert_eq!(st.radio.mode.as_deref(), Some("WFM"));
        assert_eq!(st.radio.bandwidth, Some(150_000.0));
        assert_eq!(st.radio.squelch_level, Some(-48.0));
        assert_eq!(st.radio.deemphasis_us, Some(75));
    }

    /// `serve --device sim` records FM hiss until the VFO is moved to the test carrier.
    #[test]
    fn sim_audio_is_hiss_at_the_centre_and_a_tone_on_the_carrier() {
        let dir = TempDir::new();
        let mut st = sim_state(&dir);
        let record = |st: &mut ServeState| {
            thread::sleep(Duration::from_millis(300));
            rpc(st, "recorder.start", Value::Null).expect("recorder.start");
            thread::sleep(Duration::from_millis(800));
            let wav = rpc(st, "recorder.stop", Value::Null).expect("recorder.stop");
            let bytes = fs::read(wav["dataPath"].as_str().expect("path")).expect("wav");
            bytes[44..]
                .chunks_exact(2)
                .map(|b| f64::from(i16::from_le_bytes([b[0], b[1]])) / 32_767.0)
                .collect::<Vec<f64>>()
        };

        let centre = record(&mut st);
        assert!(centre.len() > 10_000, "{}", centre.len());
        let loud = centre.iter().filter(|x| x.abs() > 0.01).count();
        assert!(loud * 10 > centre.len() * 9, "{loud} of {}", centre.len());

        rpc(
            &mut st,
            "vfo.setOffset",
            json!({ "offset": SIM_NFM_OFFSET_HZ }),
        )
        .expect("vfo.setOffset");
        let carrier = record(&mut st);
        assert!(carrier.len() > 10_000, "{}", carrier.len());
        // Share of the audio power at the carrier's 1 kHz modulation.
        let (mut re, mut im, mut total) = (0.0, 0.0, 0.0);
        for (i, &x) in carrier.iter().enumerate() {
            let p = std::f64::consts::TAU * 1_000.0 * i as f64 / 48_000.0;
            re += x * p.cos();
            im += x * p.sin();
            total += x * x;
        }
        let tone = 2.0 * (re * re + im * im) / carrier.len() as f64;
        assert!(total / carrier.len() as f64 > 0.01, "silent: {total}");
        assert!(tone / total > 0.8, "purity {}", tone / total);
    }

    #[test]
    fn recordings_and_replay_dumps_match_the_files_on_disk() {
        let dir = TempDir::new();
        let mut st = sim_state(&dir);
        rpc(
            &mut st,
            "source.setParams",
            json!({"key": "sampleRate", "value": 1_024_000}),
        )
        .expect("rate");
        rpc(
            &mut st,
            "replay.configure",
            json!({"enabled": true, "seconds": 15}),
        )
        .expect("replay");
        let started = rpc(&mut st, "recorder.start", Value::Null).expect("recorder.start");
        assert!(rpc(&mut st, "recorder.start", Value::Null).is_err());
        rpc(&mut st, "sigmf.start", Value::Null).expect("sigmf.start");
        thread::sleep(Duration::from_millis(2_500));
        let snap = rpc(&mut st, "engine.getState", Value::Null).expect("state");
        assert_eq!(snap["recorder"]["active"], true);
        assert_eq!(snap["sigmf"]["active"], true);
        assert_eq!(snap["replay"]["enabled"], true);

        let size = |v: &Value| {
            fs::metadata(v.as_str().expect("path"))
                .expect("reported file exists")
                .len()
        };
        let wav = rpc(&mut st, "recorder.stop", Value::Null).expect("recorder.stop");
        assert_eq!(wav["dataPath"], started["dataPath"]);
        let frames = wav["samples"].as_u64().expect("samples");
        assert!(frames > 30_000, "{wav}");
        assert_eq!(size(&wav["dataPath"]), 44 + 2 * frames);

        let iq = rpc(&mut st, "sigmf.stop", Value::Null).expect("sigmf.stop");
        let samples = iq["samples"].as_u64().expect("samples");
        assert!(samples > 500_000, "{iq}");
        assert_eq!(size(&iq["dataPath"]), 8 * samples);
        assert!(size(&iq["metaPath"]) > 0);

        let dump = rpc(&mut st, "replay.dumpLast", json!({"seconds": 1})).expect("dump");
        assert_eq!(dump["samples"], json!(1_024_000));
        assert_eq!(dump["durationSec"], json!(1.0));
        assert_eq!(size(&dump["dataPath"]), 4 * 1_024_000);
        let snap = rpc(&mut st, "engine.getState", Value::Null).expect("state");
        assert_eq!(snap["lastSigmf"]["dataPath"], dump["dataPath"]);
        assert_eq!(snap["live"]["lastAudioRecording"]["samples"], json!(frames));

        // Everything went to the data directory under server-chosen names.
        assert_eq!(files_in(&dir.0.join("out")), 5);
        rpc(&mut st, "source.stop", Value::Null).expect("stop");
        assert!(rpc(&mut st, "recorder.start", Value::Null).is_err());
        assert!(rpc(&mut st, "sigmf.start", Value::Null).is_err());
        assert_eq!(files_in(&dir.0.join("out")), 5);
    }

    #[test]
    fn a_looping_replay_runs_past_the_end_of_its_recording() {
        let dir = TempDir::new();
        let stem = dir.0.join("short");
        let mut sim = SimDevice::multi_carrier_preset(433_500_000, 256_000, 3);
        let mut sink =
            cq_hw::SigMfSink::create(&stem, cq_hw::SigMfDataType::Ci16Le, 256_000, 433_500_000)
                .expect("sink");
        sink.write_block(&sim.read_block(25_600).expect("samples"), None)
            .expect("write");
        sink.finish().expect("finish");

        let mut st = sim_state(&dir);
        st.loop_recordings = true;
        let path = stem.display().to_string();
        rpc(
            &mut st,
            "sigmf.load",
            json!({"path": path, "autoStart": true}),
        )
        .expect("sigmf.load");

        // A tenth of a second of samples, watched for half a second.
        thread::sleep(Duration::from_millis(500));
        let status = st.live.status();
        assert!(status.running);
        assert_eq!(status.last_error, None);
        // Starting again is not a gap in what was received.
        assert_eq!(st.live.stats().source_discontinuities, 0);
        st.live
            .latest_frame(None, Duration::from_secs(2))
            .expect("still sending frames");
    }

    #[test]
    fn a_loaded_recording_replaces_the_source_and_replays_after_its_end() {
        let dir = TempDir::new();
        let stem = dir.0.join("tone");
        let mut sim = SimDevice::multi_carrier_preset(433_500_000, 256_000, 3);
        let mut sink =
            cq_hw::SigMfSink::create(&stem, cq_hw::SigMfDataType::Ci16Le, 256_000, 433_500_000)
                .expect("sink");
        sink.write_block(&sim.read_block(128_000).expect("samples"), None)
            .expect("write");
        sink.finish().expect("finish");

        let mut st = sim_state(&dir);
        let factory: SourceFactory = Arc::new(|center, rate| {
            let sim = SimDevice::multi_carrier_preset(center, rate, 1);
            Ok(LiveSource::new(Box::new(sim), center, rate))
        });
        st.sources[0].factory = Some(factory);
        rpc(
            &mut st,
            "tuner.setFrequency",
            json!({"freq": 144_800_000.0}),
        )
        .expect("tune");

        let path = stem.display().to_string();
        let loaded = rpc(
            &mut st,
            "sigmf.load",
            json!({"path": path, "autoStart": true}),
        )
        .expect("sigmf.load");
        assert_eq!(loaded["samples"], json!(128_000));
        assert_eq!(loaded["running"], true);
        assert_eq!(st.center_freq_hz, 433_500_000.0);
        assert_eq!(st.sample_rate_hz, 256_000.0);
        assert!(loaded.get("simulated").is_none());
        let frame = st
            .live
            .latest_frame(None, Duration::from_secs(2))
            .expect("frame from file");
        assert_eq!(frame.center_freq_hz, 433_500_000);
        for (method, params) in [
            ("tuner.setFrequency", json!({"freq": 1.0e8})),
            ("source.setParams", json!({"key": "gain", "value": 10})),
            (
                "source.setParams",
                json!({"key": "sampleRate", "value": 1_024_000}),
            ),
        ] {
            assert!(rpc(&mut st, method, params).is_err(), "{method}");
        }

        // Half a second of samples takes about half a second, then the source stops.
        let waited = Instant::now();
        while st.live.status().running && waited.elapsed() < Duration::from_secs(5) {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(waited.elapsed() < Duration::from_secs(3));
        let snap = rpc(&mut st, "engine.getState", Value::Null).expect("state");
        assert_eq!(snap["running"], false);
        assert_eq!(snap["live"]["sourceError"], "end of IQ stream");
        rpc(&mut st, "source.start", Value::Null).expect("replay from the beginning");
        st.live
            .latest_frame(None, Duration::from_secs(2))
            .expect("frame after restart");

        // Going back restores the receiver where it was tuned.
        assert_eq!(snap["sources"].as_array().map(Vec::len), Some(2));
        rpc(&mut st, "source.select", json!({"name": "sim:0"})).expect("select");
        assert_eq!(st.center_freq_hz, 144_800_000.0);
        assert_eq!(st.sample_rate_hz, 2_048_000.0);
        assert!(st.arbiter.active_lease("sim:0").is_some());

        // A broken file leaves the running receiver alone.
        fs::write(dir.0.join("bad.sigmf-meta"), "{").expect("write");
        let bad = dir.0.join("bad").display().to_string();
        assert!(rpc(&mut st, "sigmf.load", json!({"path": bad})).is_err());
        assert!(st.live.status().running);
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
        let dir = TempDir::new();
        let mut st = sim_state(&dir);
        st.safety_mode = McpSafetyMode::LoopbackTx;
        st.audio_streaming = true;
        st.start_recorder().expect("recorder");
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
        let disk = st.live.disk_status();
        assert!(disk.audio.is_none());
        let wav = disk.last_audio.expect("recording was finalized");
        assert_eq!(
            fs::metadata(&wav.data_path).expect("wav").len(),
            44 + 2 * wav.samples
        );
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
            spectrum_fps: None,
            session_path: Some(session_path.clone()),
            json_ready: false,
            device: Some("sim".to_string()),
            center_freq_hz: None,
            sample_rate_hz: None,
            token: None,
            allow_origins: Vec::new(),
            allow_hosts: Vec::new(),
            allow_unauthenticated_rigctl: false,
            station: None,
            loop_recordings: false,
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
    fn run_serve_without_device_fails_and_creates_no_session() {
        let dir = std::env::temp_dir().join(format!(
            "cq-sentinel-serve-no-device-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let session_path = dir.join("session.json");
        let cfg = ServeConfig {
            ws_host: "127.0.0.1".to_string(),
            ws_port: 0,
            rigctl_host: "127.0.0.1".to_string(),
            rigctl_port: 0,
            enable_rigctl: false,
            thin_stream: false,
            spectrum_fps: None,
            session_path: Some(session_path.clone()),
            json_ready: false,
            device: None,
            center_freq_hz: None,
            sample_rate_hz: None,
            token: None,
            allow_origins: Vec::new(),
            allow_hosts: Vec::new(),
            allow_unauthenticated_rigctl: false,
            station: None,
            loop_recordings: false,
        };
        let exit = run_serve_with_shutdown(cfg, &ServeShutdownHandle::new());
        assert_eq!(exit, ExitCode::FAILURE);
        assert!(
            !session_path.exists(),
            "session.json must not be created when --device is omitted"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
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
            spectrum_fps: None,
            session_path: Some(session_path.clone()),
            json_ready: false,
            device: Some("sim".to_string()),
            center_freq_hz: None,
            sample_rate_hz: None,
            token: None,
            allow_origins: Vec::new(),
            allow_hosts: Vec::new(),
            allow_unauthenticated_rigctl: false,
            station: None,
            loop_recordings: false,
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
            spectrum_fps: None,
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
            spectrum_fps: None,
            session_path: Some(session_path.clone()),
            json_ready: false,
            device: Some("sim".to_string()),
            center_freq_hz: None,
            sample_rate_hz: None,
            token: None,
            allow_origins: Vec::new(),
            allow_hosts: Vec::new(),
            allow_unauthenticated_rigctl: false,
            station: None,
            loop_recordings: false,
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

    fn healthy() -> MockSourceBehavior {
        MockSourceBehavior::Healthy(SimDevice::multi_carrier_preset(145_775_000, 256_000, 1))
    }

    fn mock_state() -> (ServeState, Arc<Mutex<MockSourceBehavior>>) {
        let behavior = Arc::new(Mutex::new(healthy()));
        let source = MockSdrSource::new(Arc::clone(&behavior));
        let st = ServeState::new_with_source(
            0,
            "127.0.0.1".to_string(),
            0,
            false,
            Box::new(source),
            145_775_000,
            256_000,
        );
        (st, behavior)
    }

    fn wait_until_stopped(st: &ServeState) {
        let since = Instant::now();
        while st.live.status().running {
            assert!(since.elapsed() < Duration::from_secs(3), "still running");
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// Serve `clients` connections on an ephemeral port until they disconnect.
    fn serve_clients(
        state: &Arc<Mutex<ServeState>>,
        clients: usize,
        thin: bool,
    ) -> (u16, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let state = Arc::clone(state);
        let server = thread::spawn(move || {
            let mut handles = Vec::new();
            for _ in 0..clients {
                let (stream, _) = listener.accept().expect("accept");
                let st = Arc::clone(&state);
                handles.push(thread::spawn(move || {
                    let limit = Duration::from_secs(2);
                    handle_ws_client_with_timeouts(
                        stream,
                        &st,
                        thin,
                        limit,
                        limit,
                        &AccessPolicy::default(),
                    );
                }));
            }
            for h in handles {
                h.join().expect("client thread exited cleanly");
            }
        });
        (port, server)
    }

    fn read_json(rx: &mut BufReader<TcpStream>) -> Value {
        let (op, body) = ws_test_read_frame(rx);
        assert_eq!(op, 0x1, "expected a text frame");
        serde_json::from_slice(&body).expect("json")
    }

    /// Read frames until one starts with `tag`.
    fn read_tagged(rx: &mut BufReader<TcpStream>, tag: &[u8]) -> Vec<u8> {
        loop {
            let (_, body) = ws_test_read_frame(rx);
            if body.starts_with(tag) {
                return body;
            }
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn source_error_classification_and_fail_safe_state_transitions() {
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

        let (mut st, behavior) = mock_state();
        st.safety_mode = McpSafetyMode::LoopbackTx;
        for (method, params) in [
            ("tx.setArmed", json!({"armed": true})),
            ("tx.setPtt", json!({"ptt": true})),
        ] {
            rpc(&mut st, method, params).expect(method);
        }

        // A failure on the capture thread disarms TX without any client asking for data.
        *behavior.lock().unwrap() = MockSourceBehavior::FailRead(HwError::EndOfStream);
        wait_until_stopped(&st);
        st.sync_live();
        assert!(!st.running);
        assert!(!st.tx.armed);
        assert!(!st.tx.transmitting);
        assert_eq!(st.tx_pipeline.state(), TxPipelineState::Disarmed);
        for message in [&st.last_source_error, &st.tx.last_error] {
            assert!(message
                .as_deref()
                .unwrap_or_default()
                .contains("end of IQ stream"));
        }

        // Restarting a source that works again resumes live data and clears the error.
        *behavior.lock().unwrap() = healthy();
        rpc(&mut st, "source.start", Value::Null).expect("start");
        st.live
            .latest_frame(None, Duration::from_secs(2))
            .expect("live frame");
        assert!(st.last_source_error.is_none());

        // Refused commands are reported and change nothing.
        let before = st.center_freq_hz;
        *behavior.lock().unwrap() =
            MockSourceBehavior::FailTune(HwError::DeviceError("PLL not locked".to_string()));
        let err = rpc(
            &mut st,
            "tuner.setFrequency",
            json!({"freq": 145_500_000.0}),
        )
        .expect_err("tune must fail");
        assert!(err.contains("PLL not locked"), "{err}");
        assert_eq!(
            handle_rigctl_line(&mut st, "F 145500000"),
            ("RPRT -1\n".to_string(), false)
        );
        let err = rpc(
            &mut st,
            "source.setParams",
            json!({"key": "sampleRate", "value": 999_999}),
        )
        .expect_err("rate must fail");
        assert!(err.contains("PLL not locked"), "{err}");
        assert!(rpc(
            &mut st,
            "source.setParams",
            json!({"key": "gain", "value": 1})
        )
        .is_err());
        assert!(st.source_params.is_empty());
        assert_eq!(st.center_freq_hz, before);
        assert_eq!(st.sample_rate_hz, 256_000.0);
    }

    #[test]
    fn ws_clients_hear_about_source_errors_once_and_can_recover() {
        let (st, behavior) = mock_state();
        let state = Arc::new(Mutex::new(st));
        let (port, server) = serve_clients(&state, 1, false);
        let (mut tx, mut rx) = ws_test_connect(port);
        ws_test_send_masked(&mut tx, 0x2, b"SYNC");
        assert!(ws_test_read_frame(&mut rx).1.starts_with(b"SFFT"));
        assert!(ws_test_read_frame(&mut rx).1.starts_with(b"SMTR"));

        // The failure is pushed without the client asking.
        *behavior.lock().unwrap() =
            MockSourceBehavior::FailRead(HwError::Io("connection timed out".to_string()));
        let event = read_json(&mut rx);
        assert_eq!(event["event"], "source.error");
        assert_eq!(event["data"]["kind"], "timeout");
        assert_eq!(event["data"]["running"], false);

        // SYNC explains why there is no frame instead of serving a stale one.
        ws_test_send_masked(&mut tx, 0x2, b"SYNC");
        assert_eq!(read_json(&mut rx)["event"], "source.error");

        *behavior.lock().unwrap() = healthy();
        ws_test_send_masked(&mut tx, 0x1, br#"{"id":1,"method":"source.start"}"#);
        assert_eq!(read_json(&mut rx)["ok"], true);
        assert!(ws_test_read_frame(&mut rx).1.starts_with(b"SFFT"));

        ws_test_send_masked(&mut tx, 0x8, &[]);
        server.join().expect("server");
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
                &AccessPolicy::default(),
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
        // One SYNC reply in thin-stream mode: SFFT u8 (32 + 1024 * 1) and SMTR (20), each in a 16-byte envelope.
        state.lock().unwrap().thin_stream_budget = ThinStreamBudget::new(1056 + 20 + 2 * 16);
        let (port, server_thread) = serve_clients(&state, 2, true);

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
    fn frontend_configure_recalculates_thin_stream_budget_on_fft_rate_change() {
        let mut st = ServeState::new(0, "127.0.0.1".to_string(), 0, false);
        st.thin_stream_enabled = true;
        st.frontend.fft_size = Some(1024);
        st.frontend.fft_rate = Some(30);
        st.recalculate_thin_stream_budget();
        let limit_30 = st.thin_stream_budget.limit_bytes_per_sec;
        assert_eq!(st.thin_stream.fft_fps, 30);
        assert_eq!(limit_30, st.thin_stream.estimated_bytes_per_sec_u8());

        let resp = handle_bridge_rpc(
            &mut st,
            BridgeRpcRequest {
                id: 1,
                call: BridgeRpcCall::FrontendConfigure(FrontendConfigureParams {
                    fft_rate: Some(60),
                    ..FrontendConfigureParams::default()
                }),
            },
        );
        assert!(resp.ok);
        assert_eq!(st.thin_stream.fft_fps, 60);
        assert_eq!(st.stream_params.rate_hz(), 60);
        assert_eq!(
            st.thin_stream_budget.limit_bytes_per_sec,
            st.thin_stream.estimated_bytes_per_sec_u8()
        );
        assert!(st.thin_stream_budget.limit_bytes_per_sec > limit_30);
        assert_eq!(
            st.stream_params.limit_bps(),
            st.thin_stream_budget.limit_bytes_per_sec
        );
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

    /// Receiver double: delivers a tone in real time and logs the commands it gets.
    struct TestRadio {
        info: cq_protocol::DeviceInfo,
        tone: Arc<Mutex<(f64, f32)>>,
        log: Arc<Mutex<Vec<String>>>,
        center: u64,
        rate: u32,
        phase: f64,
        due: Instant,
    }

    impl SdrBackend for TestRadio {
        fn info(&self) -> &cq_protocol::DeviceInfo {
            &self.info
        }
        fn tune(&mut self, hz: u64) -> Result<(), HwError> {
            self.log.lock().unwrap().push(format!("tune {hz}"));
            self.center = hz;
            Ok(())
        }
        fn set_sample_rate(&mut self, rate: u32) -> Result<(), HwError> {
            self.log.lock().unwrap().push(format!("rate {rate}"));
            self.rate = rate;
            Ok(())
        }
        fn set_gain(&mut self, gain: Option<f32>) -> Result<(), HwError> {
            self.log.lock().unwrap().push(format!("gain {gain:?}"));
            Ok(())
        }
        fn read_block(&mut self, n: usize) -> Result<cq_dsp::IqBlock, HwError> {
            self.due += Duration::from_secs_f64(n as f64 / f64::from(self.rate));
            thread::sleep(self.due.saturating_duration_since(Instant::now()));
            let (offset_hz, amp) = *self.tone.lock().unwrap();
            let step = std::f64::consts::TAU * offset_hz / f64::from(self.rate);
            let samples = (0..n)
                .map(|_| {
                    self.phase = (self.phase + step) % std::f64::consts::TAU;
                    let mut s = cq_hw::cu8_to_complex(128, 128);
                    s.re = amp * self.phase.cos() as f32;
                    s.im = amp * self.phase.sin() as f32;
                    s
                })
                .collect();
            Ok(cq_dsp::IqBlock::new(
                samples,
                self.center,
                self.rate,
                0,
                0,
                false,
            ))
        }
    }

    const RADIO_ID: &str = "rtl_tcp:127.0.0.1:1234";

    type SharedTone = Arc<Mutex<(f64, f32)>>;

    fn radio_state(offset_hz: f64, amp: f32) -> (ServeState, SharedTone, Arc<Mutex<Vec<String>>>) {
        let tone = Arc::new(Mutex::new((offset_hz, amp)));
        let log = Arc::new(Mutex::new(Vec::new()));
        let radio = TestRadio {
            info: cq_protocol::DeviceInfo {
                id: RADIO_ID.to_string(),
                label: "test radio".to_string(),
                driver: "rtl_tcp".to_string(),
                min_freq_hz: 24_000_000,
                max_freq_hz: 1_766_000_000,
                max_sample_rate_hz: 3_200_000,
                role: cq_protocol::DeviceRole::Shared,
                can_tx: false,
            },
            tone: Arc::clone(&tone),
            log: Arc::clone(&log),
            center: 100_000_000,
            rate: 256_000,
            phase: 0.0,
            due: Instant::now(),
        };
        let st = ServeState::new_with_source(
            0,
            "127.0.0.1".to_string(),
            0,
            false,
            Box::new(radio),
            100_000_000,
            256_000,
        );
        (st, tone, log)
    }

    #[test]
    fn decoders_report_where_to_tune_and_what_the_receiver_cannot_reach() {
        let (mut st, _, _) = radio_state(0.0, 0.1);
        let list = rpc(&mut st, "decoders.list", Value::Null).expect("list");
        let get = |id: &str| {
            list["decoders"]
                .as_array()
                .expect("decoders")
                .iter()
                .find(|d| d["instance"] == id)
                .cloned()
                .expect("decoder")
        };
        assert_eq!(get("adsb")["defaultFrequency"], 1_090_000_000);
        assert_eq!(get("ais")["defaultFrequency"], 162_000_000);
        assert!(get("adsb").get("unavailable").is_none());
        assert_eq!(
            get("ft8")["unavailable"],
            "7.074 MHz is outside this receiver's range (24-1766 MHz)"
        );
    }

    #[test]
    fn source_params_reach_the_device() {
        let (mut st, _, log) = radio_state(0.0, 0.1);
        let r = rpc(
            &mut st,
            "source.setParams",
            json!({"key": "gain", "value": 28.0}),
        )
        .expect("gain");
        assert_eq!(r["params"], json!({"agc": false, "gain": 28.0}));
        assert!(r.get("simulated").is_none());
        rpc(
            &mut st,
            "source.setParams",
            json!({"params": {"agc": true}}),
        )
        .expect("agc on");
        rpc(
            &mut st,
            "source.setParams",
            json!({"key": "agc", "value": false}),
        )
        .expect("agc off");
        rpc(
            &mut st,
            "source.setParams",
            json!({"key": "sampleRate", "value": 1_024_000}),
        )
        .expect("rate");
        assert_eq!(
            *log.lock().unwrap(),
            [
                "gain Some(28.0)",
                "gain None",
                "gain Some(28.0)",
                "rate 1024000"
            ]
        );
        assert_eq!(st.view_bandwidth, 1_024_000.0);
        let schema = rpc(&mut st, "source.getSchema", json!({})).expect("schema");
        assert_eq!(schema["controls"][0]["value"], json!(28.0));
        assert_eq!(schema["sampleRate"], json!(1_024_000));
    }

    #[test]
    fn rigctl_reports_the_measured_level_and_controls_the_real_recorder() {
        let dir = TempDir::new();
        let (mut st, tone, _) = radio_state(1_000.0, 0.1);
        st.data_dir = Some(dir.0.clone());
        let strength = |st: &mut ServeState| -> f64 {
            thread::sleep(Duration::from_millis(100));
            let (reply, _) = handle_rigctl_line(st, "l STRENGTH");
            reply.trim().parse().unwrap_or_else(|_| panic!("{reply}"))
        };
        assert!((strength(&mut st) + 20.0).abs() < 0.5);
        tone.lock().unwrap().1 = 0.01;
        assert!((strength(&mut st) + 40.0).abs() < 0.5);
        // A strong station outside the VFO bandwidth does not count.
        *tone.lock().unwrap() = (60_000.0, 0.5);
        assert!(strength(&mut st) < -70.0);

        let mut line = |cmd: &str| handle_rigctl_line(&mut st, cmd).0;
        assert_eq!(line("LOS"), "RPRT -1\n");
        assert_eq!(line("AOS"), "RPRT 0\n");
        assert_eq!(line("AOS"), "RPRT -1\n");
        thread::sleep(Duration::from_millis(200));
        assert_eq!(line("LOS"), "RPRT 0\n");
        assert_eq!(files_in(&dir.0), 1);
        assert_eq!(line("M USB 2400"), "RPRT 0\n");
        assert_eq!(line("m"), "USB\n2400\n");
        assert_eq!(line("M DRM 0"), "RPRT -1\n");
        assert_eq!(line("V nope"), "RPRT -1\n");
        assert_eq!(line("l AF"), "RPRT -1\n");
        assert_eq!(line("\\stop"), "RPRT 0\n");
        assert_eq!(line("l STRENGTH"), "RPRT -1\n");
        assert!(!st.running);
    }

    #[test]
    fn ws_stream_follows_the_live_signal_and_stops_with_the_source() {
        let (st, tone, _) = radio_state(-64_000.0, 0.25);
        let state = Arc::new(Mutex::new(st));
        let (port, server) = serve_clients(&state, 1, false);
        let (mut tx, mut rx) = ws_test_connect(port);
        let peak_hz = |frame: &SfftFrame| {
            let (bin, _) = frame
                .bins
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .expect("bins");
            (bin as f64 - 512.0) * 250.0
        };

        ws_test_send_masked(&mut tx, 0x1, br#"{"id":1,"method":"source.start"}"#);
        assert_eq!(read_json(&mut rx)["result"]["running"], true);
        // The burst carries real measurements only: no silent audio, no made-up image.
        let sfft = SfftFrame::decode(&ws_test_read_frame(&mut rx).1).expect("SFFT");
        let smtr = SmtrFrame::decode(&ws_test_read_frame(&mut rx).1).expect("SMTR");
        let scon = SconFrame::decode(&ws_test_read_frame(&mut rx).1).expect("SCON");
        assert_eq!(peak_hz(&sfft), -64_000.0);
        assert!((smtr.peak_mag - 0.25).abs() < 0.01);
        assert_eq!(scon.points.len(), 64);

        *tone.lock().unwrap() = (32_000.0, 0.7);
        thread::sleep(Duration::from_millis(100));
        ws_test_send_masked(&mut tx, 0x2, b"SYNC");
        let sfft = SfftFrame::decode(&ws_test_read_frame(&mut rx).1).expect("SFFT");
        let smtr = SmtrFrame::decode(&ws_test_read_frame(&mut rx).1).expect("SMTR");
        assert_eq!(peak_hz(&sfft), 32_000.0);
        assert!((smtr.peak_mag - 0.7).abs() < 0.01);
        assert!((smtr.rms_dbfs + 3.1).abs() < 0.2);

        ws_test_send_masked(&mut tx, 0x1, br#"{"id":2,"method":"source.stop"}"#);
        assert_eq!(read_json(&mut rx)["result"]["running"], false);
        ws_test_send_masked(&mut tx, 0x2, b"SYNC");
        assert_eq!(read_json(&mut rx)["event"], "source.stopped");

        ws_test_send_masked(&mut tx, 0x8, &[]);
        server.join().expect("server");
    }

    #[test]
    fn audio_goes_only_to_clients_that_enabled_it() {
        // A carrier 1 kHz above the VFO is a 1 kHz tone in USB.
        let (mut st, _, _) = radio_state(1_000.0, 0.1);
        rpc(&mut st, "radio.setMode", json!({"mode": "USB"})).expect("usb");
        let state = Arc::new(Mutex::new(st));
        let (port, server) = serve_clients(&state, 2, false);
        let (mut a_tx, mut a_rx) = ws_test_connect(port);
        let (mut b_tx, mut b_rx) = ws_test_connect(port);
        let enable = br#"{"id":1,"method":"audio.configure","params":{"enabled":true}}"#;
        ws_test_send_masked(&mut a_tx, 0x1, enable);
        assert_eq!(read_json(&mut a_rx)["ok"], true);

        let mut seq = None;
        let mut crossings = 0;
        let mut last = 0_i16;
        let mut peak = 0;
        for i in 0..60 {
            let frame = SaudFrame::decode(&read_tagged(&mut a_rx, b"SAUD")).expect("SAUD");
            assert_eq!(
                (frame.sample_rate_hz, frame.channels, frame.frames),
                (48_000, 1, 960)
            );
            if let Some(prev) = seq.replace(frame.seq) {
                assert_eq!(frame.seq, prev + 1);
            }
            if i >= 10 {
                for x in frame.pcm {
                    crossings += u32::from(last < 0 && x >= 0);
                    last = x;
                    peak = peak.max(x.unsigned_abs());
                }
            }
        }
        // 50 chunks are one second.
        assert!((990..=1_010).contains(&crossings), "{crossings} Hz");
        assert!(peak > 8_000, "{peak}");

        // The other client got nothing but its own reply.
        ws_test_send_masked(&mut b_tx, 0x1, br#"{"id":9,"method":"engine.getState"}"#);
        let snap = read_json(&mut b_rx);
        assert_eq!(snap["result"]["audioStreaming"], true);
        assert_eq!(snap["result"]["live"]["audioClients"], 1);

        // Disabling stops the stream (one frame may already be on its way).
        let disable = br#"{"id":2,"method":"audio.configure","params":{"enabled":false}}"#;
        ws_test_send_masked(&mut a_tx, 0x1, disable);
        let reply = read_tagged(&mut a_rx, b"{");
        assert!(String::from_utf8_lossy(&reply).contains("\"ok\":true"));
        thread::sleep(Duration::from_millis(150));
        ws_test_send_masked(&mut a_tx, 0x9, b"x");
        let extra = (0..3)
            .take_while(|_| ws_test_read_frame(&mut a_rx).0 == 0x2)
            .count();
        assert!(extra <= 1, "{extra} audio frames after disabling");

        ws_test_send_masked(&mut a_tx, 0x8, &[]);
        ws_test_send_masked(&mut b_tx, 0x8, &[]);
        server.join().expect("server");
        assert!(!state.lock().unwrap().audio_streaming);
    }
}
