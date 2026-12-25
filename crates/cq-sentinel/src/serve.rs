//! `cq-sentinel serve` — `SDRStudio` Bridge WebSocket backend (`SFFT`, `SAUD`, `SMTR`, `SCON`,
//! `SIMG`, RPC dispatch), Thin-Stream framing, `rigctl` TCP server (`:4532`), and
//! `$XDG_RUNTIME_DIR/cq-sentinel/session.json` registration.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use cq_decoders::DecoderRegistry;
use cq_dsp::{SpectrumConfig, SpectrumEngine, WindowType};
use cq_engine::DeviceArbiter;
use cq_hw::{SdrBackend, SimDevice, TxSafetyInterlock};
use cq_protocol::{
    parse_rigctl_command, BinaryFrameTag, BridgePingResult, BridgeRemoteState, BridgeRpcCall,
    BridgeRpcRequest, BridgeRpcResponse, DecoderStatus, DecodersListResult, ItuRegion,
    LeasePriority, McpSafetyMode, RadioState, RecorderState, ReplayState, RigctlCommand,
    RigctlResponse, RigctlState, SaudFrame, SconFrame, SfftFrame, SigmfState, SimgFrame, SmtrFrame,
    ThinStreamBudget, ThinStreamConfig, ThinStreamPacket, TxBackend, TxModMode, TxState,
    VfoSummary,
};
use serde_json::{json, Value};

use crate::mcp::{default_session_path, SessionInfo};
use crate::ws::{self, WsMessage};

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
    pub decoders: Vec<DecoderStatus>,
    pub replay: ReplayState,
    pub sigmf: SigmfState,
    pub recorder: RecorderState,
    pub rigctl: RigctlState,
    pub tx: TxState,
    pub tx_interlock: TxSafetyInterlock,
    pub thin_stream: ThinStreamConfig,
    pub thin_stream_budget: ThinStreamBudget,
    pub thin_stream_window_start: Instant,
    pub audio_streaming: bool,
    pub audio_vfo: Option<String>,
    #[allow(dead_code)]
    pub arbiter: DeviceArbiter,
    pub sim: SimDevice,
    pub frame_seq: u32,
}

impl ServeState {
    pub fn new(ws_port: u16, rigctl_host: String, rigctl_port: u16, enable_rigctl: bool) -> Self {
        let sim = SimDevice::multi_carrier_preset(145_775_000, 2_048_000, cq_hw::DEFAULT_SIM_SEED);
        let mut arbiter = DeviceArbiter::new();
        arbiter.register_device(sim.info().clone());
        let _ = arbiter.acquire_lease("sim:0", "serve", LeasePriority::Ui, 145_775_000, 2_048_000);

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
            center_freq_hz: 145_775_000.0,
            sample_rate_hz: 2_048_000.0,
            view_bandwidth: 2_048_000.0,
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
            recorder: RecorderState { active: false },
            rigctl: RigctlState {
                listening: enable_rigctl,
                client_connected: Some(false),
                host: Some(rigctl_host),
                port: enable_rigctl.then_some(rigctl_port),
            },
            tx: TxState {
                available: true,
                armed: false,
                transmitting: false,
                backend: TxBackend::Loopback,
                available_backends: vec![TxBackend::Loopback],
                mode: TxModMode::Cw,
                freq_hz: 145_775_000.0,
                sample_rate_hz: 2_048_000.0,
                tx_gain_db: 0.0,
                cw_wpm: 20,
                tot_sec: TxSafetyInterlock::DEFAULT_TOT_SECS,
                elapsed_sec: 0.0,
                band_allowed: true,
                samples_emitted: 0,
                loopback_meta_path: None,
                last_error: None,
            },
            tx_interlock: TxSafetyInterlock::new(ItuRegion::ItuR1Es),
            thin_stream,
            thin_stream_budget: budget,
            thin_stream_window_start: Instant::now(),
            audio_streaming: false,
            audio_vfo: Some("Radio".to_string()),
            arbiter,
            sim,
            frame_seq: 0,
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
            sources: vec!["sim:0".to_string()],
            selected_source: Some("sim:0".to_string()),
            hardware_schema: None,
            audio_streaming: Some(self.audio_streaming),
            audio_vfo: self.audio_vfo.clone(),
            vfos: self.vfos.clone(),
            radio: self.radio.clone(),
            decoders: Some(self.decoders.clone()),
            replay: Some(self.replay.clone()),
            sigmf: Some(self.sigmf.clone()),
            last_sigmf: None,
            rigctl: Some(self.rigctl.clone()),
            recorder: Some(self.recorder),
            sigmf_annotations: None,
            tx: Some(self.tx.clone()),
        }
    }

    /// Generate a real `SFFT` + `SMTR` frame pair from the active `SimDevice`.
    pub fn sample_sfft_and_smtr(&mut self) -> (SfftFrame, SmtrFrame) {
        let fft_size = self.thin_stream.fft_bins.clamp(64, 4096) as usize;
        let block = self
            .sim
            .read_block(fft_size)
            .expect("SimDevice always produces blocks");
        let mut eng = SpectrumEngine::new(SpectrumConfig {
            fft_size,
            window: WindowType::Hann,
            avg_alpha: 0.0,
            offset_db: 0.0,
        });
        let bins = eng.process_block(&block.samples).to_vec();
        let floor = eng.noise_floor_dbfs();
        let (_, peak_db) = eng.peak_bin();
        let peak_mag = block
            .samples
            .iter()
            .map(|c| c.norm())
            .fold(0.0_f32, f32::max);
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
            clip_ratio: 0.0,
            vfo_snr_db: (peak_db - floor).max(0.0),
        };
        (sfft, smtr)
    }

    /// Generate a silence/test `SAUD` frame, `SCON` placeholder, and `SIMG` tile helpers.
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

    pub fn build_scon_frame(&mut self) -> SconFrame {
        let block = self.sim.read_block(16).expect("SimDevice block");
        let points = block
            .samples
            .into_iter()
            .map(|c| cq_protocol::IqPoint { i: c.re, q: c.im })
            .collect();
        SconFrame {
            snr_db: 12.0,
            flags: 0,
            points,
        }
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
    pub fn refresh_thin_stream_window(&mut self) {
        if self.thin_stream_window_start.elapsed() >= Duration::from_secs(1) {
            self.thin_stream_budget.reset_window();
            self.thin_stream_window_start = Instant::now();
        }
    }

    /// Encode a binary frame (optionally wrapped in a Thin-Stream envelope) and account
    /// its byte length against `thin_stream_budget` when `thin_stream` is enabled.
    /// Returns `None` if the encoded frame is empty or exceeds the remaining budget.
    pub fn encode_frame_with_budget(
        &mut self,
        tag: BinaryFrameTag,
        seq: u32,
        raw: Vec<u8>,
        thin_stream: bool,
    ) -> Option<Vec<u8>> {
        let frame = if thin_stream {
            ThinStreamPacket::new(tag, seq, raw)
                .map(|p| p.encode())
                .unwrap_or_default()
        } else {
            raw
        };
        if frame.is_empty() {
            return None;
        }
        if thin_stream {
            self.refresh_thin_stream_window();
            let len = u32::try_from(frame.len()).unwrap_or(u32::MAX);
            if !self.thin_stream_budget.try_consume(len) {
                return None;
            }
        }
        Some(frame)
    }
}

/// Dispatch a parsed `BridgeRpcRequest` against shared `ServeState`.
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
            state.center_freq_hz = p.freq.max(0.0);
            let _ = state.sim.tune(state.center_freq_hz.round() as u64);
            BridgeRpcResponse::success(id, json!({ "centerFreq": state.center_freq_hz }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::SourceSelect(_) => {
            BridgeRpcResponse::success(id, json!({ "selected": "sim:0" }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::SourceStart => {
            state.running = true;
            BridgeRpcResponse::success(id, json!({ "running": true }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::SourceStop => {
            state.running = false;
            BridgeRpcResponse::success(id, json!({ "running": false }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::AudioConfigure(p) => {
            state.audio_streaming = p.enabled;
            state.audio_vfo = p.vfo;
            BridgeRpcResponse::success(id, json!({ "enabled": state.audio_streaming }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::FftSetRange(p) => {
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
        BridgeRpcCall::RigctlGetStatus => BridgeRpcResponse::success(id, state.rigctl.clone())
            .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string())),
        BridgeRpcCall::TxGetStatus => BridgeRpcResponse::success(id, state.tx.clone())
            .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string())),
        BridgeRpcCall::TxSetArmed(p) => {
            let allowed = state
                .tx_interlock
                .validate_tx_frequency(state.tx.freq_hz.round() as u64)
                .is_ok();
            state.tx.band_allowed = allowed;
            if p.armed && !allowed {
                return BridgeRpcResponse::failure(id, "TX frequency outside legal ITU band");
            }
            state.tx.armed = p.armed;
            BridgeRpcResponse::success(id, state.tx.clone())
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::TxConfigure(p) => {
            if let Some(freq) = p.freq_hz {
                state.tx.freq_hz = freq;
                state.tx.band_allowed = state
                    .tx_interlock
                    .validate_tx_frequency(freq.round() as u64)
                    .is_ok();
            }
            if let Some(mode) = p.mode {
                state.tx.mode = mode;
            }
            if let Some(wpm) = p.cw_wpm {
                state.tx.cw_wpm = wpm;
            }
            if let Some(tot) = p.tot_sec {
                state.tx.tot_sec = tot;
            }
            // Keep loopback backend enforced for safety in sim mode.
            state.tx.backend = TxBackend::Loopback;
            BridgeRpcResponse::success(id, state.tx.clone())
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::VfoCreate(p) => {
            state.vfos.push(VfoSummary {
                name: p.name.clone(),
                offset: p.offset.unwrap_or(0.0),
                bandwidth: p.bandwidth.unwrap_or(12_500.0),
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
        BridgeRpcCall::RadioSetMode(p) => {
            state.radio.mode = Some(p.mode.clone());
            BridgeRpcResponse::success(id, json!({ "mode": p.mode }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::RadioSetBandwidth(p) => {
            state.radio.bandwidth = Some(p.bandwidth);
            BridgeRpcResponse::success(id, json!({ "bandwidth": p.bandwidth }))
                .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string()))
        }
        BridgeRpcCall::RadioSetSquelch(p) => {
            if let Some(en) = p.enabled {
                state.radio.squelch_enabled = Some(en);
            }
            if let Some(lv) = p.level {
                state.radio.squelch_level = Some(lv);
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
        _ => BridgeRpcResponse::success(id, json!({ "ok": true }))
            .unwrap_or_else(|e| BridgeRpcResponse::failure(id, e.to_string())),
    }
}

/// Process a single `rigctl` command line against shared `ServeState`.
/// Returns `(wire_response, should_close)`.
pub fn handle_rigctl_line(state: &mut ServeState, line: &str) -> (String, bool) {
    let Ok(cmd) = parse_rigctl_command(line) else {
        return (RigctlResponse::Report(-1).format_wire(), false);
    };
    match cmd {
        RigctlCommand::GetFreq => (
            RigctlResponse::Frequency(state.center_freq_hz.round() as u64).format_wire(),
            false,
        ),
        RigctlCommand::SetFreq(hz) => {
            state.center_freq_hz = hz as f64;
            let _ = state.sim.tune(hz);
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
            (RigctlResponse::Report(0).format_wire(), false)
        }
        RigctlCommand::Stop => {
            state.running = false;
            (RigctlResponse::Report(0).format_wire(), false)
        }
        RigctlCommand::Quit => (String::new(), true),
    }
}

#[allow(clippy::too_many_lines)]
fn handle_ws_client(mut stream: TcpStream, state: &Arc<Mutex<ServeState>>, thin_stream: bool) {
    let Ok(mut reader) = ws::server_handshake(&mut stream) else {
        return;
    };

    if let Ok(mut st) = state.lock() {
        st.clients += 1;
    }

    while let Ok(msg) = ws::read_frame(&mut reader) {
        match msg {
            WsMessage::Text(text) => {
                let req: Value = match serde_json::from_str(&text) {
                    Ok(v) => v,
                    Err(err) => {
                        let resp = BridgeRpcResponse::failure(None, format!("invalid JSON: {err}"));
                        let _ = ws::write_text(
                            &mut stream,
                            &serde_json::to_string(&resp).unwrap_or_default(),
                        );
                        continue;
                    }
                };
                let parsed: Result<BridgeRpcRequest, _> = serde_json::from_value(req.clone());
                let (resp, push_frames) = if let Ok(rpc) = parsed {
                    let wants_frames = matches!(rpc.call, BridgeRpcCall::SourceStart);
                    let mut st = state.lock().expect("state lock");
                    let resp = handle_bridge_rpc(&mut st, rpc);
                    (resp, wants_frames)
                } else {
                    let id = req.get("id").and_then(Value::as_u64);
                    (
                        BridgeRpcResponse::failure(id, "unknown or invalid RPC method"),
                        false,
                    )
                };

                if ws::write_text(
                    &mut stream,
                    &serde_json::to_string(&resp).unwrap_or_default(),
                )
                .is_err()
                {
                    break;
                }

                if push_frames {
                    let frames: Vec<Vec<u8>> = {
                        let mut st = state.lock().expect("state lock");
                        let (sfft, smtr) = st.sample_sfft_and_smtr();
                        let seq1 = st.next_seq();
                        let seq2 = st.next_seq();
                        let saud = st.build_saud_frame(64);
                        let scon = st.build_scon_frame();
                        let simg = st.build_simg_stub();
                        let seq3 = st.next_seq();
                        let seq4 = st.next_seq();
                        let seq5 = st.next_seq();
                        [
                            st.encode_frame_with_budget(
                                BinaryFrameTag::Fft,
                                seq1,
                                sfft.encode().unwrap_or_default(),
                                thin_stream,
                            ),
                            st.encode_frame_with_budget(
                                BinaryFrameTag::Meter,
                                seq2,
                                smtr.encode().to_vec(),
                                thin_stream,
                            ),
                            st.encode_frame_with_budget(
                                BinaryFrameTag::Audio,
                                seq3,
                                saud.encode().unwrap_or_default(),
                                thin_stream,
                            ),
                            st.encode_frame_with_budget(
                                BinaryFrameTag::Constellation,
                                seq4,
                                scon.encode().unwrap_or_default(),
                                thin_stream,
                            ),
                            st.encode_frame_with_budget(
                                BinaryFrameTag::SatelliteImage,
                                seq5,
                                simg.encode().unwrap_or_default(),
                                thin_stream,
                            ),
                        ]
                        .into_iter()
                        .flatten()
                        .collect()
                    };
                    for frame in frames {
                        if ws::write_binary(&mut stream, &frame).is_err() {
                            break;
                        }
                    }
                }
            }
            WsMessage::Binary(data) => {
                // Allow clients to request a fresh SFFT+SMTR snapshot with b"SYNC".
                if data == b"SYNC" {
                    let frames: Vec<Vec<u8>> = {
                        let mut st = state.lock().expect("state lock");
                        let (sfft, smtr) = st.sample_sfft_and_smtr();
                        let seq1 = st.next_seq();
                        let seq2 = st.next_seq();
                        [
                            st.encode_frame_with_budget(
                                BinaryFrameTag::Fft,
                                seq1,
                                sfft.encode().unwrap_or_default(),
                                thin_stream,
                            ),
                            st.encode_frame_with_budget(
                                BinaryFrameTag::Meter,
                                seq2,
                                smtr.encode().to_vec(),
                                thin_stream,
                            ),
                        ]
                        .into_iter()
                        .flatten()
                        .collect()
                    };
                    for frame in frames {
                        if ws::write_binary(&mut stream, &frame).is_err() {
                            break;
                        }
                    }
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

    if let Ok(mut st) = state.lock() {
        st.clients = st.clients.saturating_sub(1);
    }
}

fn handle_rigctl_client(mut stream: TcpStream, state: &Arc<Mutex<ServeState>>) {
    let reader = match stream.try_clone() {
        Ok(s) => BufReader::new(s),
        Err(_) => return,
    };
    if let Ok(mut st) = state.lock() {
        st.rigctl.client_connected = Some(true);
    }
    for line in reader.lines() {
        let Ok(line) = line else {
            break;
        };
        let (reply, close) = {
            let mut st = state.lock().expect("state lock");
            handle_rigctl_line(&mut st, &line)
        };
        if !reply.is_empty() && stream.write_all(reply.as_bytes()).is_err() {
            break;
        }
        let _ = stream.flush();
        if close {
            break;
        }
    }
    if let Ok(mut st) = state.lock() {
        st.rigctl.client_connected = Some(false);
    }
}

fn write_session_file(path: &PathBuf, info: &SessionInfo) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(info) {
        let _ = fs::write(path, json);
    }
}

/// Start the WebSocket Bridge + `rigctl` TCP server and block until shutdown.
pub fn run_serve(cfg: ServeConfig) -> ExitCode {
    let ws_addr = format!("{}:{}", cfg.ws_host, cfg.ws_port);
    let ws_listener = match TcpListener::bind(&ws_addr) {
        Ok(l) => l,
        Err(err) => {
            eprintln!("cq-sentinel serve: failed to bind WebSocket {ws_addr}: {err}");
            return ExitCode::FAILURE;
        }
    };
    let bound_ws_port = ws_listener.local_addr().map_or(cfg.ws_port, |a| a.port());

    let rigctl_listener = if cfg.enable_rigctl {
        let addr = format!("{}:{}", cfg.rigctl_host, cfg.rigctl_port);
        match TcpListener::bind(&addr) {
            Ok(l) => Some(l),
            Err(err) => {
                eprintln!("cq-sentinel serve: failed to bind rigctl {addr}: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };
    let bound_rigctl_port = rigctl_listener
        .as_ref()
        .and_then(|l| l.local_addr().ok())
        .map(|a| a.port());

    let state = Arc::new(Mutex::new(ServeState::new(
        bound_ws_port,
        cfg.rigctl_host.clone(),
        bound_rigctl_port.unwrap_or(0),
        cfg.enable_rigctl,
    )));
    let shutdown = Arc::new(AtomicBool::new(false));

    let session_path = cfg.session_path.unwrap_or_else(default_session_path);
    let session_info = SessionInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        pid: std::process::id(),
        ws_url: format!("ws://{}:{bound_ws_port}", cfg.ws_host),
        ws_port: bound_ws_port,
        rigctl_port: bound_rigctl_port,
        thin_stream: cfg.thin_stream,
        safety_mode: McpSafetyMode::RxOnly,
    };
    write_session_file(&session_path, &session_info);

    if cfg.json_ready {
        println!(
            "{}",
            serde_json::to_string(&session_info).unwrap_or_default()
        );
        let _ = std::io::stdout().flush();
    } else {
        println!(
            "cq-sentinel serve: ws={} rigctl={} thin_stream={} session={}",
            session_info.ws_url,
            bound_rigctl_port.map_or_else(
                || "disabled".to_string(),
                |p| format!("{}:{}", cfg.rigctl_host, p)
            ),
            cfg.thin_stream,
            session_path.display()
        );
    }

    if let Some(rig_listener) = rigctl_listener {
        let rig_state = Arc::clone(&state);
        let rig_shutdown = Arc::clone(&shutdown);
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
        });
    }

    for incoming in ws_listener.incoming() {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        if let Ok(stream) = incoming {
            let st = Arc::clone(&state);
            let thin = cfg.thin_stream;
            thread::spawn(move || handle_ws_client(stream, &st, thin));
        }
    }

    shutdown.store(true, Ordering::SeqCst);
    let _ = fs::remove_file(&session_path);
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
        assert_eq!(state.thin_stream_budget.used_bytes_per_sec, 0);
        assert_eq!(state.thin_stream_budget.dropped_frames, 0);
    }
}
