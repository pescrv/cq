//! Native stdio JSON-RPC 2.0 MCP server exposing CQ's curated tool surface,
//! async `JobId` manager, ~4 KB response budgeting, `$XDG_RUNTIME_DIR/cq-sentinel/session.json`
//! auto-attach discovery, and strict RX-only safety enforcement.

use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use cq_decoders::{DecoderRegistry, DecoderStatus};
use cq_dsp::{identify_with_spectrum, SpectrumConfig, SpectrumEngine, WindowType};
use cq_engine::{predict_passes, DeviceArbiter, ObserverLocation, Tle};
use cq_hw::{run_host_diagnostics, SdrBackend, SimDevice, TxSafetyInterlock};
use cq_protocol::{
    curated_mcp_resources, curated_mcp_tools, enforce_response_budget, ItuRegion, JobId, JobState,
    JobStatus, LeasePriority, McpSafetyMode, MCP_RESPONSE_BUDGET_BYTES, UI_PANEL_MIME,
    UI_PANEL_URI,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::cli_ops::{
    auto_id_to_json, bandplan_annotation_for_freq, find_top_peaks, parse_itu_region_value,
    SAMPLE_NOAA19_TLE,
};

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

/// Maximum accepted `session.json` file size (16 KiB) to guard against
/// corrupted or unexpectedly huge files during discovery.
const MAX_SESSION_FILE_BYTES: usize = 16 * 1024;

/// Maximum accepted stdio JSON-RPC request line size (1 MiB).
const MAX_MCP_LINE_BYTES: usize = 1024 * 1024;

/// Maximum accepted finite frequency parameter (100 GHz) for MCP RF tools.
const MAX_MCP_FREQ_HZ: f64 = 100_000_000_000.0;

fn validate_freq_hz(raw: f64, field: &str) -> Result<f64, String> {
    if !raw.is_finite() || !(0.0..=MAX_MCP_FREQ_HZ).contains(&raw) {
        return Err(format!(
            "invalid {field}: expected finite frequency in 0..={MAX_MCP_FREQ_HZ} Hz"
        ));
    }
    Ok(raw)
}

/// Resolve `$XDG_RUNTIME_DIR/cq-sentinel/session.json` with a safe fallback.
pub fn default_session_path() -> PathBuf {
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        PathBuf::from(runtime)
            .join("cq-sentinel")
            .join("session.json")
    } else {
        std::env::temp_dir()
            .join("cq-sentinel")
            .join("session.json")
    }
}

/// Parse and structurally validate a `session.json` payload.
fn parse_session_info(raw: &str) -> Option<SessionInfo> {
    let info: SessionInfo = serde_json::from_str(raw).ok()?;
    if info.version.trim().is_empty() || info.pid == 0 || info.ws_port == 0 {
        return None;
    }
    if info.rigctl_port == Some(0) {
        return None;
    }
    if !(info.ws_url.starts_with("ws://") || info.ws_url.starts_with("wss://")) {
        return None;
    }
    Some(info)
}

/// Best-effort check whether `pid` still refers to a live (non-zombie) process.
fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        if !Path::new("/proc/self").exists() {
            return true;
        }
        let stat_path = format!("/proc/{pid}/stat");
        let Ok(stat) = fs::read_to_string(stat_path) else {
            return false;
        };
        // Format: "<pid> (<comm>) <state> ..."; comm may contain spaces or ')'.
        if let Some((_, rest)) = stat.rsplit_once(')') {
            if let Some(state) = rest.split_whitespace().next() {
                return !matches!(state, "Z" | "X" | "x");
            }
        }
        true
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        true
    }
}

/// Attempt to discover a live `cq-sentinel serve` instance via `session.json`.
///
/// Gracefully returns `None` if the file is missing, not a regular file (e.g. a
/// directory or FIFO), oversized, unreadable, corrupted, structurally invalid,
/// or points to a dead PID.
pub fn load_session_info(path: &Path) -> Option<SessionInfo> {
    // Reject directories, FIFOs, sockets, and device nodes before opening so
    // discovery cannot block or hang.
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_SESSION_FILE_BYTES as u64 {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(meta.len().min(MAX_SESSION_FILE_BYTES as u64) as usize);
    file.take(MAX_SESSION_FILE_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > MAX_SESSION_FILE_BYTES {
        return None;
    }
    let raw = std::str::from_utf8(&buf).ok()?;
    let info = parse_session_info(raw)?;
    if !is_pid_alive(info.pid) {
        return None;
    }
    Some(info)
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

fn jsonrpc_error(id: &Value, code: i64, message: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
    .to_string()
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
                return Some(jsonrpc_error(
                    &Value::Null,
                    -32700,
                    &format!("Parse error: {err}"),
                ));
            }
        };

        if !req.is_object() {
            return Some(jsonrpc_error(
                &Value::Null,
                -32600,
                "Invalid Request: expected JSON object",
            ));
        }

        let id = req.get("id").cloned();
        let Some(method) = req.get("method").and_then(Value::as_str) else {
            return Some(jsonrpc_error(
                &id.unwrap_or(Value::Null),
                -32600,
                "Invalid Request: missing or non-string method",
            ));
        };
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
                let start = match args.get("startHz").and_then(Value::as_f64) {
                    Some(v) => match validate_freq_hz(v, "startHz") {
                        Ok(f) => f,
                        Err(err) => {
                            return Self::wrap_tool_result(id, &json!({ "error": err }), true);
                        }
                    },
                    None if args.get("startHz").is_some() => {
                        return Self::wrap_tool_result(
                            id,
                            &json!({ "error": "invalid startHz: expected number" }),
                            true,
                        );
                    }
                    None => 144_000_000.0,
                };
                let end = match args.get("endHz").and_then(Value::as_f64) {
                    Some(v) => match validate_freq_hz(v, "endHz") {
                        Ok(f) => f,
                        Err(err) => {
                            return Self::wrap_tool_result(id, &json!({ "error": err }), true);
                        }
                    },
                    None if args.get("endHz").is_some() => {
                        return Self::wrap_tool_result(
                            id,
                            &json!({ "error": "invalid endHz: expected number" }),
                            true,
                        );
                    }
                    None => 146_000_000.0,
                };
                if end <= start {
                    return Self::wrap_tool_result(
                        id,
                        &json!({ "error": "invalid band range: endHz must be greater than startHz" }),
                        true,
                    );
                }
                let top_k = args.get("topK").and_then(Value::as_u64).unwrap_or(8) as usize;
                let region = parse_itu_region_value(
                    args.get("region").or_else(|| args.get("ituRegion")),
                    self.region,
                );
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
                let report =
                    identify_with_spectrum(&block.samples, self.sample_rate_hz as f32, &mut eng);
                let floor = eng.noise_floor_dbfs();
                let peaks = find_top_peaks(
                    eng.last_dbfs(),
                    floor,
                    center as f64,
                    f64::from(self.sample_rate_hz),
                    top_k.clamp(1, 20),
                );
                let auto_id = auto_id_to_json(&report);
                let mut obj = json!({
                    "startHz": start,
                    "endHz": end,
                    "noiseFloorDbfs": (floor * 100.0).round() / 100.0,
                    "peaks": peaks,
                    "autoId": auto_id,
                    "source": "sim:0",
                });
                if let Some(bp) = bandplan_annotation_for_freq(center, region) {
                    if let Some(map) = obj.as_object_mut() {
                        map.insert("bandplan".to_string(), bp);
                    }
                }
                (obj, false)
            }
            "rf_identify_signal" => {
                let freq = match args.get("freqHz").and_then(Value::as_f64) {
                    Some(v) => match validate_freq_hz(v, "freqHz") {
                        Ok(f) => f,
                        Err(err) => {
                            return Self::wrap_tool_result(id, &json!({ "error": err }), true);
                        }
                    },
                    None if args.get("freqHz").is_some() => {
                        return Self::wrap_tool_result(
                            id,
                            &json!({ "error": "invalid freqHz: expected number" }),
                            true,
                        );
                    }
                    None => self.center_freq_hz as f64,
                };
                let region = parse_itu_region_value(
                    args.get("region").or_else(|| args.get("ituRegion")),
                    self.region,
                );
                let center = freq.round().max(0.0) as u64;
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
                let report =
                    identify_with_spectrum(&block.samples, self.sample_rate_hz as f32, &mut eng);
                let auto_id = auto_id_to_json(&report);
                let top = report.top_candidate();
                let mut obj = json!({
                    "freqHz": freq,
                    "sampleRateHz": self.sample_rate_hz,
                    "modulation": top.mode.as_str(),
                    "confidence": auto_id["confidence"],
                    "estimatedObwHz": auto_id["obw99Hz"],
                    "obw99Hz": auto_id["obw99Hz"],
                    "paprDb": auto_id["paprDb"],
                    "spectralFlatness": auto_id["spectralFlatness"],
                    "envelopeVariation": auto_id["envelopeVariation"],
                    "constantEnvelopeScore": auto_id["constantEnvelopeScore"],
                    "carrierPresent": report.features.carrier_present,
                    "carrierScore": auto_id["carrierScore"],
                    "snrDb": auto_id["snrDb"],
                    "centerOffsetHz": auto_id["centerOffsetHz"],
                    "peakOffsetHz": auto_id["peakOffsetHz"],
                    "spectralSymmetry": auto_id["spectralSymmetry"],
                    "freqDevRmsHz": auto_id["freqDevRmsHz"],
                    "fskBimodalityScore": auto_id["fskBimodalityScore"],
                    "decoderHints": top.decoders,
                    "candidates": auto_id["candidates"],
                    "source": "sim:0",
                });
                if let Some(bp) = bandplan_annotation_for_freq(center, region) {
                    if let Some(map) = obj.as_object_mut() {
                        map.insert("bandplan".to_string(), bp);
                    }
                }
                (obj, false)
            }
            "rf_decode" => {
                let protocol = args.get("protocol").and_then(Value::as_str).unwrap_or("");
                let reg = DecoderRegistry;
                if let Some(spec) = reg.get(protocol) {
                    let freq = match args.get("freqHz").and_then(Value::as_f64) {
                        Some(v) => match validate_freq_hz(v, "freqHz") {
                            Ok(f) => f.round() as u64,
                            Err(err) => {
                                return Self::wrap_tool_result(id, &json!({ "error": err }), true);
                            }
                        },
                        None if args.get("freqHz").is_some() => {
                            return Self::wrap_tool_result(
                                id,
                                &json!({ "error": "invalid freqHz: expected number" }),
                                true,
                            );
                        }
                        None => spec.default_freq_hz(self.region),
                    };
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
                                            if cancel.load(Ordering::SeqCst)
                                                || entry.status.state == JobState::Cancelled
                                            {
                                                return;
                                            }
                                            entry.status.progress = Some(i as f32 / steps as f32);
                                        }
                                    }
                                }
                                if let Ok(mut guard) = map.lock() {
                                    if let Some(entry) = guard.get_mut(&jid) {
                                        if cancel.load(Ordering::SeqCst)
                                            || entry.status.state == JobState::Cancelled
                                        {
                                            return;
                                        }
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
                let freq = match args.get("freqHz").and_then(Value::as_f64) {
                    Some(v) => match validate_freq_hz(v, "freqHz") {
                        Ok(f) => f,
                        Err(err) => {
                            return Self::wrap_tool_result(id, &json!({ "error": err }), true);
                        }
                    },
                    None if args.get("freqHz").is_some() => {
                        return Self::wrap_tool_result(
                            id,
                            &json!({ "error": "invalid freqHz: expected number" }),
                            true,
                        );
                    }
                    None => self.center_freq_hz as f64,
                };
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
                                        if cancel.load(Ordering::SeqCst)
                                            || entry.status.state == JobState::Cancelled
                                        {
                                            return;
                                        }
                                        entry.status.progress = Some(i as f32 / 5.0);
                                    }
                                }
                            }
                            if let Ok(mut guard) = map.lock() {
                                if let Some(entry) = guard.get_mut(&jid) {
                                    if cancel.load(Ordering::SeqCst)
                                        || entry.status.state == JobState::Cancelled
                                    {
                                        return;
                                    }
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
                    if !min_el.is_finite() || !(0.0..=90.0).contains(&min_el) {
                        return Self::wrap_tool_result(
                            id,
                            &json!({ "error": "invalid minElevationDeg: expected finite angle in 0..=90" }),
                            true,
                        );
                    }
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
                let freq = match args.get("freqHz").and_then(Value::as_f64) {
                    Some(v) => match validate_freq_hz(v, "freqHz") {
                        Ok(f) => f.round() as u64,
                        Err(err) => {
                            return Self::wrap_tool_result(id, &json!({ "error": err }), true);
                        }
                    },
                    None if args.get("freqHz").is_some() => {
                        return Self::wrap_tool_result(
                            id,
                            &json!({ "error": "invalid freqHz: expected number" }),
                            true,
                        );
                    }
                    None => self.center_freq_hz,
                };
                if let Some(m) = args.get("mode").and_then(Value::as_str) {
                    self.mode = m.to_string();
                }
                if let Some(bw_val) = args.get("bandwidthHz") {
                    let Some(bw) = bw_val.as_f64() else {
                        return Self::wrap_tool_result(
                            id,
                            &json!({ "error": "invalid bandwidthHz: expected number" }),
                            true,
                        );
                    };
                    if !bw.is_finite() || !(1.0..=100_000_000.0).contains(&bw) {
                        return Self::wrap_tool_result(
                            id,
                            &json!({ "error": "invalid bandwidthHz: expected finite value in 1..=100000000 Hz" }),
                            true,
                        );
                    }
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

        Self::wrap_tool_result(id, &payload, is_error)
    }

    fn wrap_tool_result(id: &Value, payload: &Value, is_error: bool) -> Value {
        let budgeted = enforce_response_budget(payload, MCP_RESPONSE_BUDGET_BYTES);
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

fn drain_to_newline(reader: &mut impl BufRead) {
    loop {
        let consume_len = match reader.fill_buf() {
            Ok([]) | Err(_) => break,
            Ok(buf) => {
                if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                    reader.consume(pos + 1);
                    break;
                }
                buf.len()
            }
        };
        reader.consume(consume_len);
    }
}

/// Process a bounded stdio JSON-RPC stream against `server` until EOF.
pub fn serve_mcp_reader_writer(
    server: &mut McpServer,
    reader: &mut impl BufRead,
    writer: &mut impl Write,
) -> io::Result<()> {
    let mut buf = Vec::with_capacity(256);
    loop {
        buf.clear();
        let n = reader
            .by_ref()
            .take(MAX_MCP_LINE_BYTES as u64 + 1)
            .read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        if buf.len() > MAX_MCP_LINE_BYTES && !buf.ends_with(b"\n") {
            drain_to_newline(reader);
            let err = jsonrpc_error(
                &Value::Null,
                -32600,
                "Invalid Request: line exceeds maximum allowed size",
            );
            writeln!(writer, "{err}")?;
            writer.flush()?;
            continue;
        }
        let Ok(line) = std::str::from_utf8(&buf) else {
            let err = jsonrpc_error(&Value::Null, -32700, "Parse error: invalid UTF-8");
            writeln!(writer, "{err}")?;
            writer.flush()?;
            continue;
        };
        if let Some(reply) = server.handle_line(line) {
            writeln!(writer, "{reply}")?;
            writer.flush()?;
        }
    }
    Ok(())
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
    let mut in_reader = stdin.lock();
    let mut out = io::BufWriter::new(stdout.lock());

    match serve_mcp_reader_writer(&mut server, &mut in_reader, &mut out) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call_line(server: &mut McpServer, raw: &str) -> Value {
        let reply = server.handle_line(raw).expect("expected JSON-RPC reply");
        serde_json::from_str(&reply).expect("valid JSON-RPC response")
    }

    fn call_tool(
        server: &mut McpServer,
        id: u64,
        name: &str,
        args: &Value,
    ) -> (Value, Value, bool) {
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        });
        let resp = call_line(server, &req.to_string());
        let is_err = resp["result"]["isError"].as_bool().expect("isError bool");
        let text = resp["result"]["content"][0]["text"]
            .as_str()
            .expect("text content");
        assert!(
            text.len() <= MCP_RESPONSE_BUDGET_BYTES,
            "tool {name} exceeded budget: {} > {MCP_RESPONSE_BUDGET_BYTES}",
            text.len()
        );
        let payload: Value = serde_json::from_str(text).expect("valid tool JSON payload");
        (resp, payload, is_err)
    }

    #[test]
    fn handle_line_handles_malformed_invalid_unknown_and_notifications() {
        let mut server = McpServer::new(McpSafetyMode::RxOnly, None);

        // Blank lines and notifications produce no output.
        assert!(server.handle_line("").is_none());
        assert!(server.handle_line("   \t  ").is_none());
        assert!(server
            .handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .is_none());

        // Malformed JSON -> -32700 Parse error.
        let parse_err = call_line(&mut server, "{not valid json");
        assert_eq!(parse_err["id"], Value::Null);
        assert_eq!(parse_err["error"]["code"], -32700);

        // Valid JSON but not an object -> -32600 Invalid Request.
        for non_obj in ["[]", "42", "\"hello\"", "null"] {
            let err = call_line(&mut server, non_obj);
            assert_eq!(err["id"], Value::Null);
            assert_eq!(err["error"]["code"], -32600, "for input {non_obj}");
        }

        // Missing or non-string method -> -32600 Invalid Request preserving id.
        let missing_method = call_line(&mut server, r#"{"jsonrpc":"2.0","id":7}"#);
        assert_eq!(missing_method["id"], 7);
        assert_eq!(missing_method["error"]["code"], -32600);

        let non_str_method = call_line(&mut server, r#"{"jsonrpc":"2.0","id":8,"method":123}"#);
        assert_eq!(non_str_method["id"], 8);
        assert_eq!(non_str_method["error"]["code"], -32600);

        // Unknown string method -> -32601 Method not found.
        let unknown_method = call_line(
            &mut server,
            r#"{"jsonrpc":"2.0","id":9,"method":"no/suchMethod"}"#,
        );
        assert_eq!(unknown_method["id"], 9);
        assert_eq!(unknown_method["error"]["code"], -32601);

        // Unknown resource -> -32002.
        let missing_res = call_line(
            &mut server,
            r#"{"jsonrpc":"2.0","id":10,"method":"resources/read","params":{"uri":"ui://missing"}}"#,
        );
        assert_eq!(missing_res["id"], 10);
        assert_eq!(missing_res["error"]["code"], -32002);

        // Valid UI panel resource.
        let ok_res = call_line(
            &mut server,
            &json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "resources/read",
                "params": { "uri": UI_PANEL_URI }
            })
            .to_string(),
        );
        assert_eq!(ok_res["result"]["contents"][0]["uri"], UI_PANEL_URI);
        assert_eq!(ok_res["result"]["contents"][0]["mimeType"], UI_PANEL_MIME);
    }

    #[test]
    fn handle_tool_call_rejects_unknown_tools_and_invalid_or_missing_arguments() {
        let mut server = McpServer::new(McpSafetyMode::RxOnly, None);

        // Completely missing params on tools/call.
        let no_params = call_line(
            &mut server,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call"}"#,
        );
        assert_eq!(no_params["result"]["isError"], true);
        let no_params_text = no_params["result"]["content"][0]["text"]
            .as_str()
            .expect("text");
        assert!(no_params_text.contains("unknown tool"));

        // Unknown tool name.
        let (_, unknown_payload, is_err) = call_tool(&mut server, 2, "rf_nonexistent", &json!({}));
        assert!(is_err);
        assert!(unknown_payload["error"]
            .as_str()
            .unwrap_or("")
            .contains("unknown tool"));

        // Missing and unknown protocol on rf_decode.
        let (_, missing_proto, is_err) = call_tool(&mut server, 3, "rf_decode", &json!({}));
        assert!(is_err);
        assert!(missing_proto["error"]
            .as_str()
            .unwrap_or("")
            .contains("unknown protocol"));

        let (_, bad_proto, is_err) =
            call_tool(&mut server, 4, "rf_decode", &json!({ "protocol": "bogus" }));
        assert!(is_err);
        assert!(bad_proto["error"].as_str().unwrap_or("").contains("bogus"));

        // Missing and unknown jobId on rf_job_status / rf_job_cancel.
        let (_, st_missing, is_err) = call_tool(&mut server, 5, "rf_job_status", &json!({}));
        assert!(is_err);
        assert!(st_missing["error"]
            .as_str()
            .unwrap_or("")
            .contains("unknown jobId"));

        let (_, cancel_unknown, is_err) = call_tool(
            &mut server,
            6,
            "rf_job_cancel",
            &json!({ "jobId": "job-999" }),
        );
        assert!(is_err);
        assert!(cancel_unknown["error"]
            .as_str()
            .unwrap_or("")
            .contains("job-999"));

        // Non-object arguments must not panic and fall back cleanly.
        let non_obj_args = call_line(
            &mut server,
            r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"rf_tx_loopback","arguments":"invalid"}}"#,
        );
        assert_eq!(non_obj_args["result"]["isError"], false);
        let text = non_obj_args["result"]["content"][0]["text"]
            .as_str()
            .expect("text");
        let parsed: Value = serde_json::from_str(text).expect("valid json");
        assert_eq!(parsed["realRfTxAllowed"], false);
    }

    #[test]
    fn mcp_enforces_4kb_response_budget_on_oversized_payloads() {
        let mut server = McpServer::new(McpSafetyMode::RxOnly, None);
        let huge = "x".repeat(8_192);

        let (resp, payload, is_err) =
            call_tool(&mut server, 1, "rf_decode", &json!({ "protocol": huge }));
        assert!(is_err);
        assert_eq!(resp["result"]["_meta"]["truncated"], true);
        assert_eq!(
            resp["result"]["_meta"]["budgetBytes"],
            MCP_RESPONSE_BUDGET_BYTES
        );
        assert_eq!(payload["truncated"], true);

        let (resp_job, _, is_err) =
            call_tool(&mut server, 2, "rf_job_status", &json!({ "jobId": huge }));
        assert!(is_err);
        assert_eq!(resp_job["result"]["_meta"]["truncated"], true);

        // Normal satellite prediction also stays strictly within the 4 KB cap.
        let (_sat_resp, sat_payload, is_err) = call_tool(
            &mut server,
            3,
            "rf_satellite",
            &json!({ "action": "predict", "minElevationDeg": 10.0 }),
        );
        assert!(!is_err);
        assert_eq!(sat_payload["action"], "predict");
    }

    #[test]
    fn async_job_lifecycle_spawn_status_cancel_stays_cancelled() {
        let mut server = McpServer::new(McpSafetyMode::RxOnly, None);

        // Spawn satellite capture job.
        let (_, cap, is_err) = call_tool(
            &mut server,
            1,
            "rf_satellite",
            &json!({ "action": "capture", "satellite": "NOAA 19" }),
        );
        assert!(!is_err);
        assert_eq!(cap["async"], true);
        let sat_job_id = cap["jobId"].as_str().expect("jobId").to_string();

        // Status immediately shows active/running job.
        let (_, status_before, is_err) = call_tool(
            &mut server,
            2,
            "rf_job_status",
            &json!({ "jobId": sat_job_id }),
        );
        assert!(!is_err);
        assert_eq!(status_before["jobId"], sat_job_id);
        assert!(matches!(
            status_before["state"].as_str(),
            Some("running" | "queued")
        ));

        // Cancel job and wait longer than the worker's 5*50ms duration to ensure
        // the worker never overwrites Cancelled back to Completed.
        let (_, cancelled, is_err) = call_tool(
            &mut server,
            3,
            "rf_job_cancel",
            &json!({ "jobId": sat_job_id }),
        );
        assert!(!is_err);
        assert_eq!(cancelled["state"], "cancelled");

        thread::sleep(Duration::from_millis(320));
        let (_, status_after, is_err) = call_tool(
            &mut server,
            4,
            "rf_job_status",
            &json!({ "jobId": sat_job_id }),
        );
        assert!(!is_err);
        assert_eq!(status_after["state"], "cancelled");

        // Async rf_decode (> 5 s) also spawns a cancellable job.
        let (_, dec_job, is_err) = call_tool(
            &mut server,
            5,
            "rf_decode",
            &json!({ "protocol": "aprs", "durationMs": 6_000 }),
        );
        assert!(!is_err);
        assert_eq!(dec_job["async"], true);
        let dec_job_id = dec_job["jobId"].as_str().expect("dec jobId").to_string();

        let (_, dec_cancelled, is_err) = call_tool(
            &mut server,
            6,
            "rf_job_cancel",
            &json!({ "jobId": dec_job_id }),
        );
        assert!(!is_err);
        assert_eq!(dec_cancelled["state"], "cancelled");
    }

    #[test]
    fn tx_safety_blocks_real_rf_in_both_rx_only_and_loopback_modes() {
        let mut rx_only = McpServer::new(McpSafetyMode::RxOnly, None);

        // Status reports no TX allowed and every device has canTx == false.
        let (_, hw_status, is_err) =
            call_tool(&mut rx_only, 1, "rf_status_and_hardware", &json!({}));
        assert!(!is_err);
        assert_eq!(hw_status["realRfTxAllowed"], false);
        assert_eq!(hw_status["safetyMode"], "rx_only");
        for dev in hw_status["devices"].as_array().expect("devices") {
            assert_eq!(dev["canTx"], false);
        }

        // RX-only blocks every non-status action regardless of spoofed backend arguments.
        for action in ["arm", "disarm", "send_cw", "bogus"] {
            let (_, payload, is_err) = call_tool(
                &mut rx_only,
                2,
                "rf_tx_loopback",
                &json!({ "action": action, "backend": "pluto", "realRf": true }),
            );
            assert!(is_err, "action {action} must be blocked in RxOnly");
            assert_eq!(payload["realRfTxAllowed"], false);
            assert_eq!(payload["safetyMode"], "rx_only");
        }

        // LoopbackTx mode allows only loopback actions and never permits real RF TX.
        let mut loopback = McpServer::new(McpSafetyMode::LoopbackTx, None);
        let (_, lb_status, is_err) = call_tool(
            &mut loopback,
            3,
            "rf_tx_loopback",
            &json!({ "action": "status" }),
        );
        assert!(!is_err);
        assert_eq!(lb_status["realRfTxAllowed"], false);
        assert_eq!(lb_status["loopbackTxAllowed"], true);

        for action in ["arm", "send_cw", "disarm"] {
            let (_, payload, is_err) = call_tool(
                &mut loopback,
                4,
                "rf_tx_loopback",
                &json!({ "action": action, "backend": "hackrf", "realRf": true }),
            );
            assert!(!is_err, "loopback action {action} should succeed");
            assert_eq!(payload["backend"], "loopback");
            assert_eq!(payload["realRfTxAllowed"], false);
        }

        let (_, bad_action, is_err) = call_tool(
            &mut loopback,
            5,
            "rf_tx_loopback",
            &json!({ "action": "real_tx" }),
        );
        assert!(is_err);
        assert!(bad_action["error"]
            .as_str()
            .unwrap_or("")
            .contains("unknown rf_tx_loopback action"));
    }

    fn assert_valid_auto_id_fields(v: &Value, context: &str) {
        assert!(
            v["obw99Hz"].as_f64().is_some_and(f64::is_finite),
            "{context}: obw99Hz missing/non-finite: {v}"
        );
        assert!(
            v["paprDb"].as_f64().is_some_and(f64::is_finite),
            "{context}: paprDb missing/non-finite: {v}"
        );
        let flatness = v["spectralFlatness"]
            .as_f64()
            .expect("spectralFlatness float");
        assert!(
            flatness.is_finite() && (0.0..=1.0).contains(&flatness),
            "{context}: bad spectralFlatness: {flatness}"
        );
        let env_var = v["envelopeVariation"]
            .as_f64()
            .expect("envelopeVariation float");
        assert!(
            env_var.is_finite() && env_var >= 0.0,
            "{context}: bad envelopeVariation: {env_var}"
        );
        let const_env = v["constantEnvelopeScore"]
            .as_f64()
            .expect("constantEnvelopeScore float");
        assert!(
            const_env.is_finite() && (0.0..=1.0).contains(&const_env),
            "{context}: bad constantEnvelopeScore: {const_env}"
        );
        assert!(
            v["carrierPresent"].is_boolean(),
            "{context}: carrierPresent missing/non-bool: {v}"
        );
        assert!(
            v["decoderHints"].is_array(),
            "{context}: decoderHints missing: {v}"
        );

        let candidates = v["candidates"].as_array().expect("candidates array");
        assert!(
            !candidates.is_empty(),
            "{context}: candidates must not be empty"
        );
        let mut prev_conf = f64::INFINITY;
        let mut conf_sum = 0.0_f64;
        for cand in candidates {
            assert!(
                cand["mode"].as_str().is_some_and(|s| !s.is_empty()),
                "{context}: candidate mode missing: {cand}"
            );
            let conf = cand["confidence"].as_f64().expect("candidate confidence");
            assert!(
                conf.is_finite() && (0.0..=1.0).contains(&conf),
                "{context}: bad candidate confidence: {conf}"
            );
            assert!(
                conf <= prev_conf + 1.0e-6,
                "{context}: candidates not sorted descending"
            );
            prev_conf = conf;
            conf_sum += conf;
            assert!(
                cand["decoders"].is_array(),
                "{context}: candidate decoders missing: {cand}"
            );
        }
        assert!(
            (conf_sum - 1.0).abs() < 0.01,
            "{context}: candidate confidences should sum to ~1.0, got {conf_sum}"
        );
    }

    #[test]
    fn rf_identify_signal_uses_real_deterministic_auto_id() {
        let mut server = McpServer::new(McpSafetyMode::RxOnly, None);
        let (resp1, payload1, is_err1) = call_tool(
            &mut server,
            1,
            "rf_identify_signal",
            &json!({ "freqHz": 145_775_000.0 }),
        );
        assert!(!is_err1);
        assert_eq!(resp1["result"]["_meta"]["truncated"], false);
        assert_valid_auto_id_fields(&payload1, "rf_identify_signal");
        assert_eq!(payload1["estimatedObwHz"], payload1["obw99Hz"]);
        assert_eq!(payload1["modulation"], payload1["candidates"][0]["mode"]);

        let (_resp2, payload2, is_err2) = call_tool(
            &mut server,
            2,
            "rf_identify_signal",
            &json!({ "freqHz": 145_775_000.0 }),
        );
        assert!(!is_err2);
        assert_eq!(payload1, payload2, "auto-id output must be deterministic");
    }

    #[test]
    fn rf_survey_band_includes_auto_id_within_budget() {
        let mut server = McpServer::new(McpSafetyMode::RxOnly, None);
        let (resp, payload, is_err) = call_tool(
            &mut server,
            1,
            "rf_survey_band",
            &json!({ "startHz": 144_000_000.0, "endHz": 146_000_000.0, "topK": 20 }),
        );
        assert!(!is_err);
        assert_eq!(resp["result"]["_meta"]["truncated"], false);
        assert!(payload["noiseFloorDbfs"]
            .as_f64()
            .is_some_and(f64::is_finite));
        assert!(payload["peaks"].is_array());
        assert_valid_auto_id_fields(&payload["autoId"], "rf_survey_band.autoId");
        assert_eq!(payload["bandplan"]["bandName"], "2m");
        assert_eq!(payload["bandplan"]["txAllowed"], true);
        assert!(payload["bandplan"]["allowedModes"].is_array());
        assert!(payload["bandplan"]["primaryUse"].is_string());
    }

    #[test]
    fn rf_identify_and_survey_bandplan_in_band_out_of_band_and_regions() {
        let mut server = McpServer::new(McpSafetyMode::RxOnly, None);

        // In-band ITU R1 (Spain) 2m repeater frequency: 145.775 MHz.
        let (resp_2m, id_2m, is_err) = call_tool(
            &mut server,
            1,
            "rf_identify_signal",
            &json!({ "freqHz": 145_775_000.0 }),
        );
        assert!(!is_err);
        assert_eq!(resp_2m["result"]["_meta"]["truncated"], false);
        assert_eq!(id_2m["bandplan"]["region"], 1);
        assert_eq!(id_2m["bandplan"]["bandName"], "2m");
        assert_eq!(id_2m["bandplan"]["txAllowed"], true);

        // 7.250 MHz is out-of-band in ITU R1 (ES), but in-band 40m in ITU R2 (US).
        let (_r1_resp, id_r1_oob, is_err) = call_tool(
            &mut server,
            2,
            "rf_identify_signal",
            &json!({ "freqHz": 7_250_000.0, "region": 1 }),
        );
        assert!(!is_err);
        assert!(
            id_r1_oob.get("bandplan").is_none(),
            "7.250 MHz should not match ITU R1 ES: {id_r1_oob}"
        );

        let (_r2_resp, id_r2_in, is_err) = call_tool(
            &mut server,
            3,
            "rf_identify_signal",
            &json!({ "freqHz": 7_250_000.0, "region": "itu-r2-us" }),
        );
        assert!(!is_err);
        assert_eq!(id_r2_in["bandplan"]["region"], 2);
        assert_eq!(id_r2_in["bandplan"]["bandName"], "40m");

        // Unallocated out-of-band frequency omits `bandplan` cleanly.
        let (_oob_resp, survey_oob, is_err) = call_tool(
            &mut server,
            4,
            "rf_survey_band",
            &json!({ "startHz": 500_000_000.0, "endHz": 502_000_000.0 }),
        );
        assert!(!is_err);
        assert!(
            survey_oob.get("bandplan").is_none(),
            "501 MHz should have no bandplan annotation: {survey_oob}"
        );

        // Utility receive-only frequency (ADS-B 1090 MHz) marks txAllowed == false.
        let (_util_resp, id_adsb, is_err) = call_tool(
            &mut server,
            5,
            "rf_identify_signal",
            &json!({ "freqHz": 1_090_000_000.0 }),
        );
        assert!(!is_err);
        assert_eq!(id_adsb["bandplan"]["txAllowed"], false);
        assert_eq!(id_adsb["bandplan"]["primaryUse"], "utility");
    }

    fn sample_session_info(pid: u32) -> SessionInfo {
        SessionInfo {
            version: env!("CARGO_PKG_VERSION").to_string(),
            pid,
            ws_url: "ws://127.0.0.1:5259".to_string(),
            ws_port: 5259,
            rigctl_port: Some(4532),
            thin_stream: false,
            safety_mode: McpSafetyMode::RxOnly,
        }
    }

    fn temp_session_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "cq-sentinel-mcp-session-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn load_session_info_rejects_corrupted_invalid_oversized_and_stale_files() {
        let dir = temp_session_dir("reject");

        // Missing file and directory path both yield None.
        assert!(load_session_info(&dir.join("missing.json")).is_none());
        assert!(load_session_info(&dir).is_none());

        let path = dir.join("session.json");

        // Empty, whitespace-only, truncated JSON, and invalid UTF-8.
        for bad_bytes in [
            b"".as_slice(),
            b"   \n\t  ".as_slice(),
            br#"{"version":"0.1","pid":"#.as_slice(),
            &[0xff, 0xfe, 0xfd],
        ] {
            fs::write(&path, bad_bytes).expect("write bad bytes");
            assert!(
                load_session_info(&path).is_none(),
                "expected None for malformed session bytes"
            );
        }

        // Oversized file (> MAX_SESSION_FILE_BYTES).
        fs::write(&path, vec![b' '; MAX_SESSION_FILE_BYTES + 1]).expect("write oversized");
        assert!(load_session_info(&path).is_none());

        // Structurally invalid SessionInfo payloads.
        let live_pid = std::process::id();
        let invalid_cases = [
            SessionInfo {
                pid: 0,
                ..sample_session_info(live_pid)
            },
            SessionInfo {
                ws_port: 0,
                ..sample_session_info(live_pid)
            },
            SessionInfo {
                rigctl_port: Some(0),
                ..sample_session_info(live_pid)
            },
            SessionInfo {
                version: "   ".to_string(),
                ..sample_session_info(live_pid)
            },
            SessionInfo {
                ws_url: "http://127.0.0.1:5259".to_string(),
                ..sample_session_info(live_pid)
            },
        ];
        for bad in &invalid_cases {
            fs::write(&path, serde_json::to_string(bad).expect("serialize"))
                .expect("write invalid");
            assert!(
                load_session_info(&path).is_none(),
                "expected None for structurally invalid session: {bad:?}"
            );
        }

        // Stale PID (guaranteed non-existent on Linux).
        #[cfg(target_os = "linux")]
        {
            let stale = sample_session_info(u32::MAX);
            fs::write(&path, serde_json::to_string(&stale).expect("serialize"))
                .expect("write stale");
            assert!(
                load_session_info(&path).is_none(),
                "stale PID session must be ignored"
            );
        }

        // Valid live SessionInfo succeeds.
        let valid = sample_session_info(live_pid);
        fs::write(&path, serde_json::to_string(&valid).expect("serialize")).expect("write valid");
        assert_eq!(load_session_info(&path), Some(valid));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_server_falls_back_gracefully_on_corrupted_or_stale_session() {
        let dir = temp_session_dir("fallback");
        let path = dir.join("session.json");

        // Corrupted JSON -> MCP server initializes cleanly with attached == false.
        fs::write(&path, "{not valid json").expect("write corrupted");
        let mut corrupt_server = McpServer::new(McpSafetyMode::RxOnly, Some(path.clone()));
        let init = call_line(
            &mut corrupt_server,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
        );
        assert_eq!(init["result"]["serverInfo"]["attached"], false);
        let (_, status, is_err) =
            call_tool(&mut corrupt_server, 2, "rf_status_and_hardware", &json!({}));
        assert!(!is_err);
        assert!(status["attachedSession"].is_null());
        let (_, sentinel, is_err) = call_tool(&mut corrupt_server, 3, "rf_sentinel", &json!({}));
        assert!(!is_err);
        assert_eq!(sentinel["running"], false);
        let (_, panel, is_err) = call_tool(&mut corrupt_server, 4, "rf_panel", &json!({}));
        assert!(!is_err);
        assert_eq!(panel["wsUrl"], "ws://127.0.0.1:5259");

        // Valid live SessionInfo -> attached == true and rf_panel inherits wsUrl.
        let mut valid = sample_session_info(std::process::id());
        valid.ws_url = "ws://127.0.0.1:6123".to_string();
        valid.ws_port = 6123;
        fs::write(&path, serde_json::to_string(&valid).expect("serialize")).expect("write valid");
        let mut attached_server = McpServer::new(McpSafetyMode::RxOnly, Some(path));
        let init_ok = call_line(
            &mut attached_server,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
        );
        assert_eq!(init_ok["result"]["serverInfo"]["attached"], true);
        let (_, panel_ok, is_err) = call_tool(&mut attached_server, 2, "rf_panel", &json!({}));
        assert!(!is_err);
        assert_eq!(panel_ok["wsUrl"], "ws://127.0.0.1:6123");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_rejects_invalid_and_extreme_frequency_span_and_angle_params() {
        let mut server = McpServer::new(McpSafetyMode::RxOnly, None);

        // Inverted or equal band range.
        for args in [
            json!({ "startHz": 146_000_000.0, "endHz": 144_000_000.0 }),
            json!({ "startHz": 145_000_000.0, "endHz": 145_000_000.0 }),
            json!({ "startHz": -1.0, "endHz": 146_000_000.0 }),
            json!({ "startHz": 144_000_000.0, "endHz": 1e308 }),
            json!({ "startHz": "not-a-number", "endHz": 146_000_000.0 }),
        ] {
            let (_, payload, is_err) = call_tool(&mut server, 1, "rf_survey_band", &args);
            assert!(is_err, "expected error for rf_survey_band args {args}");
            assert!(payload.get("error").is_some());
        }

        // Negative / extreme / non-numeric freqHz.
        for tool in ["rf_identify_signal", "rf_listen", "rf_tune"] {
            for bad_freq in [json!(-100.0), json!(1e300), json!("bad")] {
                let (_, _, is_err) =
                    call_tool(&mut server, 2, tool, &json!({ "freqHz": bad_freq }));
                assert!(is_err, "expected error for {tool} freqHz={bad_freq}");
            }
        }

        // Bad bandwidthHz on rf_tune.
        for bad_bw in [json!(0.0), json!(-500.0), json!(1e12), json!("wide")] {
            let (_, _, is_err) =
                call_tool(&mut server, 3, "rf_tune", &json!({ "bandwidthHz": bad_bw }));
            assert!(is_err, "expected error for rf_tune bandwidthHz={bad_bw}");
        }

        // Out-of-range minElevationDeg on rf_satellite.
        for bad_el in [json!(-5.0), json!(95.0)] {
            let (_, _, is_err) = call_tool(
                &mut server,
                4,
                "rf_satellite",
                &json!({ "action": "predict", "minElevationDeg": bad_el }),
            );
            assert!(
                is_err,
                "expected error for rf_satellite minElevationDeg={bad_el}"
            );
        }
    }

    #[test]
    fn serve_mcp_reader_writer_recovers_from_invalid_utf8_and_oversized_lines() {
        let mut server = McpServer::new(McpSafetyMode::RxOnly, None);
        let mut input = Vec::new();
        // 1. Invalid UTF-8 line -> -32700 Parse error, server continues.
        input.extend_from_slice(&[0xff, 0xfe, b'\n']);
        // 2. Oversized line -> -32600 Invalid Request, drained cleanly.
        input.extend(std::iter::repeat_n(b'a', MAX_MCP_LINE_BYTES + 64));
        input.push(b'\n');
        // 3. Valid ping still succeeds right afterward.
        input.extend_from_slice(br#"{"jsonrpc":"2.0","id":42,"method":"ping"}"#);
        input.push(b'\n');

        let mut reader = io::Cursor::new(input);
        let mut output = Vec::new();
        serve_mcp_reader_writer(&mut server, &mut reader, &mut output)
            .expect("reader/writer loop should succeed");

        let out_str = String::from_utf8(output).expect("valid utf8 output");
        let lines: Vec<Value> = out_str
            .lines()
            .map(|l| serde_json::from_str(l).expect("valid json line"))
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["error"]["code"], -32700);
        assert_eq!(lines[1]["error"]["code"], -32600);
        assert_eq!(lines[2]["id"], 42);
        assert_eq!(lines[2]["result"], json!({}));
    }
}
