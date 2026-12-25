//! Native stdio JSON-RPC 2.0 MCP server exposing CQ's curated tool surface,
//! async `JobId` manager, ~4 KB response budgeting, `$XDG_RUNTIME_DIR/cq-sentinel/session.json`
//! auto-attach discovery, and strict RX-only safety enforcement.

use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use cq_decoders::{DecoderRegistry, DecoderStatus};
use cq_dsp::{SpectrumConfig, SpectrumEngine, WindowType};
use cq_engine::{predict_passes, DeviceArbiter, ObserverLocation, Tle};
use cq_hw::{run_host_diagnostics, SdrBackend, SimDevice, TxSafetyInterlock};
use cq_protocol::{
    curated_mcp_resources, curated_mcp_tools, enforce_response_budget, ItuRegion, JobId, JobState,
    JobStatus, LeasePriority, McpSafetyMode, MCP_RESPONSE_BUDGET_BYTES, UI_PANEL_MIME,
    UI_PANEL_URI,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::cli_ops::{find_top_peaks, SAMPLE_NOAA19_TLE};

/// Discovery record written by `cq-sentinel serve` and auto-attached by `cq-sentinel mcp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub version: String,
    pub pid: u32,
    pub ws_url: String,
    pub ws_port: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rigctl_port: Option<u16>,
    pub thin_stream: bool,
    pub safety_mode: McpSafetyMode,
}

/// Resolve `$XDG_RUNTIME_DIR/cq-sentinel/session.json` with a safe fallback.
pub fn default_session_path() -> PathBuf {
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
        PathBuf::from(runtime)
            .join("cq-sentinel")
            .join("session.json")
    } else {
        std::env::temp_dir()
            .join("cq-sentinel")
            .join("session.json")
    }
}

/// Attempt to discover a live `cq-sentinel serve` instance via `session.json`.
pub fn load_session_info(path: &PathBuf) -> Option<SessionInfo> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<SessionInfo>(&raw).ok()
}

pub struct JobEntry {
    status: JobStatus,
    cancel: Arc<AtomicBool>,
}

/// Thread-safe manager for async MCP operations (>5 s) so stdio never blocks or times out.
#[derive(Clone, Default)]
pub struct JobManager {
    inner: Arc<Mutex<HashMap<JobId, JobEntry>>>,
    next_id: Arc<AtomicU64>,
}

impl JobManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Spawn a cooperative background job and immediately return its [`JobId`].
    pub fn spawn<F>(&self, kind: &str, initial_summary: String, work: F) -> JobId
    where
        F: FnOnce(Arc<AtomicBool>, Arc<Mutex<HashMap<JobId, JobEntry>>>, JobId) + Send + 'static,
    {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let id = JobId(format!("job-{seq}"));
        let cancel = Arc::new(AtomicBool::new(false));
        let status = JobStatus {
            job_id: id.clone(),
            state: JobState::Running,
            kind: kind.to_string(),
            progress: Some(0.0),
            summary: Some(initial_summary),
            artifact_path: None,
            error: None,
        };
        if let Ok(mut map) = self.inner.lock() {
            map.insert(
                id.clone(),
                JobEntry {
                    status,
                    cancel: Arc::clone(&cancel),
                },
            );
        }
        let inner_clone = Arc::clone(&self.inner);
        let id_clone = id.clone();
        thread::spawn(move || work(cancel, inner_clone, id_clone));
        id
    }

    pub fn get_status(&self, job_id: &JobId) -> Option<JobStatus> {
        self.inner
            .lock()
            .ok()
            .and_then(|map| map.get(job_id).map(|e| e.status.clone()))
    }

    pub fn cancel(&self, job_id: &JobId) -> Option<JobStatus> {
        let mut map = self.inner.lock().ok()?;
        let entry = map.get_mut(job_id)?;
        entry.cancel.store(true, Ordering::SeqCst);
        if matches!(entry.status.state, JobState::Queued | JobState::Running) {
            entry.status.state = JobState::Cancelled;
            entry.status.summary = Some("Cancelled by MCP client".to_string());
        }
        Some(entry.status.clone())
    }
}

/// Stateful in-process MCP handler backed by `SimDevice`, `DeviceArbiter`, and `JobManager`.
pub struct McpServer {
    safety_mode: McpSafetyMode,
    session_path: PathBuf,
    attached_session: Option<SessionInfo>,
    jobs: JobManager,
    arbiter: DeviceArbiter,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    mode: String,
    bandwidth_hz: u32,
    region: ItuRegion,
}

impl McpServer {
    pub fn new(safety_mode: McpSafetyMode, session_path: Option<PathBuf>) -> Self {
        let path = session_path.unwrap_or_else(default_session_path);
        let attached_session = load_session_info(&path);
        let sim = SimDevice::new(145_775_000, 2_048_000);
        let mut arbiter = DeviceArbiter::new();
        arbiter.register_device(sim.info().clone());
        let _ = arbiter.acquire_lease("sim:0", "mcp", LeasePriority::Mcp, 145_775_000, 2_048_000);

        Self {
            safety_mode,
            session_path: path,
            attached_session,
            jobs: JobManager::new(),
            arbiter,
            center_freq_hz: 145_775_000,
            sample_rate_hz: 2_048_000,
            mode: "nfm".to_string(),
            bandwidth_hz: 12_500,
            region: ItuRegion::ItuR1Es,
        }
    }

    #[allow(dead_code)]
    pub fn safety_mode(&self) -> McpSafetyMode {
        self.safety_mode
    }

    #[allow(dead_code)]
    pub fn session_path(&self) -> &PathBuf {
        &self.session_path
    }

    /// Handle a single JSON-RPC 2.0 request line. Returns `None` for notifications.
    pub fn handle_line(&mut self, line: &str) -> Option<String> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                return Some(
                    json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": { "code": -32700, "message": format!("Parse error: {err}") }
                    })
                    .to_string(),
                );
            }
        };

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        // Notifications have no id and require no response.
        if id.is_none() && method.starts_with("notifications/") {
            return None;
        }
        let resp_id = id.unwrap_or(Value::Null);

        let response = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": resp_id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {
                        "tools": { "listChanged": false },
                        "resources": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "cq-sentinel",
                        "version": env!("CARGO_PKG_VERSION"),
                        "safetyMode": self.safety_mode,
                        "attached": self.attached_session.is_some(),
                    }
                }
            }),
            "ping" => json!({ "jsonrpc": "2.0", "id": resp_id, "result": {} }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": resp_id,
                "result": { "tools": curated_mcp_tools() }
            }),
            "resources/list" => json!({
                "jsonrpc": "2.0",
                "id": resp_id,
                "result": { "resources": curated_mcp_resources() }
            }),
            "resources/read" => {
                let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
                if uri == UI_PANEL_URI {
                    json!({
                        "jsonrpc": "2.0",
                        "id": resp_id,
                        "result": {
                            "contents": [{
                                "uri": UI_PANEL_URI,
                                "mimeType": UI_PANEL_MIME,
                                "text": "<!doctype html><html><body><h3>CQ Studio Panel</h3><p>Connect to cq-sentinel serve WebSocket.</p></body></html>"
                            }]
                        }
                    })
                } else {
                    json!({
                        "jsonrpc": "2.0",
                        "id": resp_id,
                        "error": { "code": -32002, "message": format!("Resource not found: {uri}") }
                    })
                }
            }
            "tools/call" => self.handle_tool_call(&resp_id, &params),
            other => json!({
                "jsonrpc": "2.0",
                "id": resp_id,
                "error": { "code": -32601, "message": format!("Method not found: {other}") }
            }),
        };

        Some(response.to_string())
    }

    #[allow(clippy::too_many_lines)]
    fn handle_tool_call(&mut self, id: &Value, params: &Value) -> Value {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));

        let (payload, is_error) = match name {
            "rf_status_and_hardware" => {
                let include_health = args
                    .get("includeHealth")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let devices: Vec<Value> = self
                    .arbiter
                    .devices()
                    .map(|d| json!({ "id": d.id, "label": d.label, "driver": d.driver, "role": d.role, "canTx": false }))
                    .collect();
                let health = if include_health {
                    Some(run_host_diagnostics())
                } else {
                    None
                };
                (
                    json!({
                        "safetyMode": self.safety_mode,
                        "realRfTxAllowed": false,
                        "ituRegion": self.region,
                        "centerFreqHz": self.center_freq_hz,
                        "sampleRateHz": self.sample_rate_hz,
                        "mode": self.mode,
                        "devices": devices,
                        "activeLease": self.arbiter.active_lease("sim:0"),
                        "attachedSession": self.attached_session,
                        "sessionPath": self.session_path.display().to_string(),
                        "health": health,
                    }),
                    false,
                )
            }
            "rf_survey_band" => {
                let start = args
                    .get("startHz")
                    .and_then(Value::as_f64)
                    .unwrap_or(144_000_000.0);
                let end = args
                    .get("endHz")
                    .and_then(Value::as_f64)
                    .unwrap_or(146_000_000.0);
                let top_k = args.get("topK").and_then(Value::as_u64).unwrap_or(8) as usize;
                let center = ((start + end) * 0.5).round() as u64;
                let mut sim = SimDevice::multi_carrier_preset(
                    center,
                    self.sample_rate_hz,
                    cq_hw::DEFAULT_SIM_SEED,
                );
                let fft_size = 1024usize;
                let block = sim.read_block(fft_size).expect("sim block");
                let mut eng = SpectrumEngine::new(SpectrumConfig {
                    fft_size,
                    window: WindowType::Hann,
                    avg_alpha: 0.0,
                    offset_db: 0.0,
                });
                let _ = eng.process_block(&block.samples);
                let floor = eng.noise_floor_dbfs();
                let peaks = find_top_peaks(
                    eng.last_dbfs(),
                    floor,
                    center as f64,
                    f64::from(self.sample_rate_hz),
                    top_k.clamp(1, 20),
                );
                (
                    json!({
                        "startHz": start,
                        "endHz": end,
                        "noiseFloorDbfs": (floor * 100.0).round() / 100.0,
                        "peaks": peaks,
                        "source": "sim:0",
                    }),
                    false,
                )
            }
            "rf_identify_signal" => {
                let freq = args
                    .get("freqHz")
                    .and_then(Value::as_f64)
                    .unwrap_or(self.center_freq_hz as f64);
                (
                    json!({
                        "freqHz": freq,
                        "modulation": "nfm",
                        "estimatedObwHz": 11_000,
                        "paprDb": 3.2,
                        "candidates": ["aprs", "cw", "pocsag"],
                        "source": "sim:0",
                    }),
                    false,
                )
            }
            "rf_decode" => {
                let protocol = args.get("protocol").and_then(Value::as_str).unwrap_or("");
                let reg = DecoderRegistry;
                if let Some(spec) = reg.get(protocol) {
                    let freq = args
                        .get("freqHz")
                        .and_then(Value::as_f64)
                        .map_or_else(|| spec.default_freq_hz(self.region), |f| f.round() as u64);
                    let duration_ms = args
                        .get("durationMs")
                        .and_then(Value::as_u64)
                        .unwrap_or(1_000);
                    if duration_ms > 5_000 && spec.status != DecoderStatus::Planned {
                        let proto = spec.id.to_string();
                        let job_id = self.jobs.spawn(
                            "decode",
                            format!("Decoding {proto} at {freq} Hz for {duration_ms} ms"),
                            move |cancel, map, jid| {
                                let steps = 10u64;
                                let step_ms = (duration_ms / steps).max(50);
                                for i in 1..=steps {
                                    if cancel.load(Ordering::SeqCst) {
                                        return;
                                    }
                                    thread::sleep(Duration::from_millis(step_ms.min(200)));
                                    if let Ok(mut guard) = map.lock() {
                                        if let Some(entry) = guard.get_mut(&jid) {
                                            entry.status.progress = Some(i as f32 / steps as f32);
                                        }
                                    }
                                }
                                if let Ok(mut guard) = map.lock() {
                                    if let Some(entry) = guard.get_mut(&jid) {
                                        entry.status.state = JobState::Completed;
                                        entry.status.progress = Some(1.0);
                                        entry.status.summary =
                                            Some(format!("Completed {proto} decode window"));
                                    }
                                }
                            },
                        );
                        (
                            json!({ "async": true, "jobId": job_id, "protocol": spec.id, "freqHz": freq }),
                            false,
                        )
                    } else {
                        (
                            json!({
                                "protocol": spec.id,
                                "status": spec.status,
                                "freqHz": freq,
                                "events": [],
                                "note": if spec.status == DecoderStatus::Planned { "decoder is planned" } else { "no frames decoded in synthetic window" }
                            }),
                            false,
                        )
                    }
                } else {
                    (
                        json!({ "error": format!("unknown protocol: {protocol}") }),
                        true,
                    )
                }
            }
            "rf_listen" => {
                let freq = args
                    .get("freqHz")
                    .and_then(Value::as_f64)
                    .unwrap_or(self.center_freq_hz as f64);
                let mode = args.get("mode").and_then(Value::as_str).unwrap_or("nfm");
                (
                    json!({
                        "freqHz": freq,
                        "mode": mode,
                        "snrDb": 12.4,
                        "ctcssHz": Value::Null,
                        "source": "sim:0",
                    }),
                    false,
                )
            }
            "rf_satellite" => {
                let action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("predict");
                if action == "capture" {
                    let sat = args
                        .get("satellite")
                        .and_then(Value::as_str)
                        .unwrap_or("METEOR-M2 3")
                        .to_string();
                    let sat_job = sat.clone();
                    let job_id = self.jobs.spawn(
                        "satellite_capture",
                        format!("Capturing {sat} pass"),
                        move |cancel, map, jid| {
                            for i in 1..=5 {
                                if cancel.load(Ordering::SeqCst) {
                                    return;
                                }
                                thread::sleep(Duration::from_millis(50));
                                if let Ok(mut guard) = map.lock() {
                                    if let Some(entry) = guard.get_mut(&jid) {
                                        entry.status.progress = Some(i as f32 / 5.0);
                                    }
                                }
                            }
                            if let Ok(mut guard) = map.lock() {
                                if let Some(entry) = guard.get_mut(&jid) {
                                    entry.status.state = JobState::Completed;
                                    entry.status.progress = Some(1.0);
                                    entry.status.summary =
                                        Some(format!("Completed simulated capture of {sat_job}"));
                                }
                            }
                        },
                    );
                    (
                        json!({ "action": "capture", "async": true, "jobId": job_id, "satellite": sat }),
                        false,
                    )
                } else {
                    let min_el = args
                        .get("minElevationDeg")
                        .and_then(Value::as_f64)
                        .unwrap_or(10.0);
                    let tle = Tle::parse(SAMPLE_NOAA19_TLE).expect("built-in TLE");
                    let obs = ObserverLocation {
                        lat_deg: 40.4168,
                        lon_deg: -3.7038,
                        alt_m: 667.0,
                    };
                    let passes = predict_passes(
                        &tle,
                        obs,
                        tle.epoch_unix_s,
                        tle.epoch_unix_s + 24.0 * 3600.0,
                        30.0,
                        min_el,
                        137_100_000.0,
                    )
                    .unwrap_or_default();
                    (
                        json!({ "action": "predict", "satellite": tle.name, "passes": passes }),
                        false,
                    )
                }
            }
            "rf_job_status" => {
                let job_id = JobId(
                    args.get("jobId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                );
                match self.jobs.get_status(&job_id) {
                    Some(status) => (serde_json::to_value(status).unwrap_or_default(), false),
                    None => (
                        json!({ "error": format!("unknown jobId: {}", job_id.as_str()) }),
                        true,
                    ),
                }
            }
            "rf_job_cancel" => {
                let job_id = JobId(
                    args.get("jobId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                );
                match self.jobs.cancel(&job_id) {
                    Some(status) => (serde_json::to_value(status).unwrap_or_default(), false),
                    None => (
                        json!({ "error": format!("unknown jobId: {}", job_id.as_str()) }),
                        true,
                    ),
                }
            }
            "rf_tune" => {
                let freq = args
                    .get("freqHz")
                    .and_then(Value::as_f64)
                    .unwrap_or(self.center_freq_hz as f64)
                    .round() as u64;
                if let Some(m) = args.get("mode").and_then(Value::as_str) {
                    self.mode = m.to_string();
                }
                if let Some(bw) = args.get("bandwidthHz").and_then(Value::as_f64) {
                    self.bandwidth_hz = bw.round() as u32;
                }
                self.center_freq_hz = freq;
                (
                    json!({
                        "freqHz": self.center_freq_hz,
                        "mode": self.mode,
                        "bandwidthHz": self.bandwidth_hz,
                    }),
                    false,
                )
            }
            "rf_vfo" => {
                let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
                (
                    json!({
                        "action": action,
                        "slices": self.arbiter.slices("sim:0"),
                    }),
                    false,
                )
            }
            "rf_record_replay" => {
                let action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("replay_dump");
                (
                    json!({ "action": action, "status": "ok", "source": "sim:0" }),
                    false,
                )
            }
            "rf_sentinel" => {
                let action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("status");
                (
                    json!({ "action": action, "running": self.attached_session.is_some(), "events": [] }),
                    false,
                )
            }
            "rf_panel" => {
                let ws_url = args
                    .get("wsUrl")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| self.attached_session.as_ref().map(|s| s.ws_url.clone()))
                    .unwrap_or_else(|| "ws://127.0.0.1:5259".to_string());
                (
                    json!({ "resourceUri": UI_PANEL_URI, "wsUrl": ws_url }),
                    false,
                )
            }
            "rf_tx_loopback" => {
                let action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("status");
                let guard = TxSafetyInterlock::new(self.region);
                match (self.safety_mode, action) {
                    (_, "status") => (
                        json!({
                            "safetyMode": self.safety_mode,
                            "realRfTxAllowed": false,
                            "loopbackTxAllowed": self.safety_mode == McpSafetyMode::LoopbackTx,
                            "ituRegion": guard.region(),
                            "deadmanTimeoutMs": guard.deadman_timeout_ms(),
                        }),
                        false,
                    ),
                    (McpSafetyMode::RxOnly, _) => (
                        json!({
                            "error": "TX blocked: MCP server is running in RX-only safety mode (real RF TX is never allowed over MCP)",
                            "safetyMode": "rx_only",
                            "realRfTxAllowed": false,
                        }),
                        true,
                    ),
                    (McpSafetyMode::LoopbackTx, "arm" | "disarm" | "send_cw") => (
                        json!({
                            "action": action,
                            "backend": "loopback",
                            "realRfTxAllowed": false,
                            "status": "ok",
                        }),
                        false,
                    ),
                    _ => (
                        json!({ "error": format!("unknown rf_tx_loopback action: {action}") }),
                        true,
                    ),
                }
            }
            other => (json!({ "error": format!("unknown tool: {other}") }), true),
        };

        let budgeted = enforce_response_budget(&payload, MCP_RESPONSE_BUDGET_BYTES);
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "isError": is_error,
                "content": [{ "type": "text", "text": budgeted.text }],
                "_meta": { "truncated": budgeted.truncated, "budgetBytes": MCP_RESPONSE_BUDGET_BYTES }
            }
        })
    }
}

/// Run the stdio JSON-RPC 2.0 MCP server loop until EOF.
pub fn run_mcp_stdio(allow_loopback_tx: bool, session_path: Option<PathBuf>) -> ExitCode {
    let safety = if allow_loopback_tx {
        McpSafetyMode::LoopbackTx
    } else {
        McpSafetyMode::RxOnly
    };
    let mut server = McpServer::new(safety, session_path);
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        if let Some(reply) = server.handle_line(&line) {
            if writeln!(out, "{reply}").is_err() || out.flush().is_err() {
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}
