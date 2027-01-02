//! Native JSON-RPC 2.0 MCP server (stdio here, HTTP in [`crate::mcp_http`]) exposing CQ's curated tool surface, ~4 KB response
//! budgeting and strict RX-only safety enforcement. Without `--device` its RF tools are a
//! client of the running `serve` daemon (see [`crate::daemon`]), found through
//! `$XDG_RUNTIME_DIR/cq-sentinel/session.json` or `--server`.

use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use cq_decoders::{DecoderRegistry, DecoderStatus};
use cq_dsp::{bin_to_freq_hz, identify_with_spectrum, SpectrumConfig, SpectrumEngine, WindowType};
use cq_engine::{predict_passes, AudioFormat, DeviceArbiter, ObserverLocation, WavWriter};
use cq_hw::{run_host_diagnostics, HwError, SdrBackend, SigMfSource, SimDevice, TxSafetyInterlock};
use cq_protocol::{
    curated_mcp_resources, curated_mcp_tools, enforce_response_budget, ItuRegion, LeasePriority,
    McpSafetyMode, MCP_RESPONSE_BUDGET_BYTES, UI_PANEL_MIME, UI_PANEL_URI,
};
use num_complex::Complex32;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::access::{self, Token};
use crate::cli_ops::{
    auto_id_to_json, bandplan_annotation_for_freq, check_tle_age, describe_event, now_unix_s,
    parse_itu_region_value, passes_to_json, select_tle,
};
use crate::daemon::{self, Client, Endpoint};
use crate::daemon_rf::{self, Window};
use crate::daemon_studio::{self, RadioMemory};
use crate::frontend::{
    format_utc, parse_utc, plan_lo_hz, AudioReceiver, DecodeSession, ReceiveMode, TimeBase,
    AUDIO_RATE_HZ,
};
use crate::input::{open_decode_input, open_device, DecodedInput, DeviceUri};
use crate::satellites::SATELLITES;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spectrum_fps: Option<u32>,
    pub safety_mode: McpSafetyMode,
}

/// Maximum accepted `session.json` file size (16 KiB) to guard against
/// corrupted or unexpectedly huge files during discovery.
const MAX_SESSION_FILE_BYTES: usize = 16 * 1024;

/// Maximum accepted stdio JSON-RPC request line size (1 MiB).
const MAX_MCP_LINE_BYTES: usize = 1024 * 1024;

/// Maximum accepted finite frequency parameter (100 GHz) for MCP RF tools.
const MAX_MCP_FREQ_HZ: f64 = 100_000_000_000.0;

/// Default initial center frequency when tuning a live device or simulator.
const DEFAULT_CENTER_FREQ_HZ: u64 = 145_775_000;

/// Default sample rate when none is supplied or embedded in a recording.
const DEFAULT_SAMPLE_RATE_HZ: u32 = 2_048_000;

/// Chunk size for streaming IQ reads.
const STREAM_CHUNK_SAMPLES: usize = 65_536;

/// Capture discarded after tuning a live receiver so old samples/PLL settling clear out.
const SETTLE_SECONDS: f64 = 0.1;

/// FFT size and frame count per hop for `rf_survey_band`.
const SURVEY_FFT_SIZE: usize = 1024;
const SURVEY_FRAMES: usize = 8;

/// Maximum hop count allowed in a single synchronous `rf_survey_band` call.
const MAX_MCP_SURVEY_HOPS: u64 = 64;

/// Maximum samples read in one `rf_identify_signal` call.
const MAX_IDENTIFY_SAMPLES: usize = 131_072;

/// Maximum duration capped for a `SigMF` `rf_decode` call when `durationMs` is omitted.
const MAX_SIGMF_DECODE_MS: u64 = 60_000;

/// Where `rf_picture` hands its image to the response.
const IMAGE_KEY: &str = "_image";

/// Attached to every result computed from the built-in simulator.
pub(crate) const SIMULATED_WARNING: &str =
    "SIMULATED: synthetic signals from the built-in simulator, not a real receiver";

/// Returned when an RF tool is called with no daemon and no `--device`.
const NO_DEVICE_ERROR: &str =
    "no receiver: no running `cq-sentinel serve` was found. Start one with \
     `cq-sentinel serve --device <uri>` (or give --server ws://host:port). To use a receiver \
     without the daemon, start `cq-sentinel mcp` with --device <uri>";

static CLIP_COUNTER: AtomicU64 = AtomicU64::new(1);

fn validate_freq_hz(raw: f64, field: &str) -> Result<f64, String> {
    if !raw.is_finite() || !(0.0..=MAX_MCP_FREQ_HZ).contains(&raw) {
        return Err(format!(
            "invalid {field}: expected finite frequency in 0..={MAX_MCP_FREQ_HZ} Hz"
        ));
    }
    Ok(raw)
}

fn round_to(v: f32, scale: f64) -> f64 {
    if v.is_finite() {
        (f64::from(v) * scale).round() / scale
    } else {
        0.0
    }
}

/// Error result for a tool that is listed but not implemented yet.
fn not_implemented(tool: &str, detail: &str, context: &Value) -> (Value, bool) {
    let mut payload = json!({
        "error": format!("not implemented: {tool}: {detail}"),
        "implemented": false,
    });
    if let (Some(out), Some(extra)) = (payload.as_object_mut(), context.as_object()) {
        out.extend(extra.clone());
    }
    (payload, true)
}

/// The checked arguments of `rf_decode`.
struct DecodeRequest {
    spec: &'static cq_decoders::DecoderSpec,
    freq_hz: Option<f64>,
    duration_ms: Option<u64>,
}

/// Check `rf_decode` arguments, or return the tool result that refuses them.
fn decode_request(args: &Value) -> Result<DecodeRequest, (Value, bool)> {
    let refuse = |err: String| (json!({ "error": err }), true);
    let protocol = args.get("protocol").and_then(Value::as_str).unwrap_or("");
    let spec = DecoderRegistry
        .get(protocol)
        .ok_or_else(|| refuse(format!("unknown protocol: {protocol}")))?;
    let freq_hz = optional_freq_arg(args, "freqHz").map_err(refuse)?;
    if spec.status == DecoderStatus::Planned {
        return Err(not_implemented(
            "rf_decode",
            &format!("decoder '{}' is planned and not yet implemented", spec.id),
            &json!({ "protocol": spec.id }),
        ));
    }
    let duration_ms = match args.get("durationMs") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_u64() {
            Some(ms) if (200..=30_000).contains(&ms) => Some(ms),
            _ => {
                return Err(refuse(
                    "invalid durationMs: expected integer in 200..=30000".to_string(),
                ))
            }
        },
    };
    Ok(DecodeRequest {
        spec,
        freq_hz,
        duration_ms,
    })
}

/// Reads the optional `freqHz` argument.
fn freq_arg(args: &Value, default: f64) -> Result<f64, String> {
    match args.get("freqHz") {
        None => Ok(default),
        Some(v) => validate_freq_hz(
            v.as_f64().ok_or("invalid freqHz: expected number")?,
            "freqHz",
        ),
    }
}

fn optional_freq_arg(args: &Value, field: &str) -> Result<Option<f64>, String> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let raw = v
                .as_f64()
                .ok_or_else(|| format!("invalid {field}: expected number"))?;
            validate_freq_hz(raw, field).map(Some)
        }
    }
}

fn power_of_two_fft_size(sample_len: usize, max_fft: usize) -> Result<usize, String> {
    if sample_len < 64 {
        return Err(format!(
            "insufficient samples ({sample_len}) for spectrum analysis (need at least 64)"
        ));
    }
    let capped = sample_len.min(max_fft);
    let mut size = 64usize;
    while size * 2 <= capped {
        size *= 2;
    }
    Ok(size)
}

fn default_clips_dir() -> PathBuf {
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        PathBuf::from(runtime).join("cq-sentinel").join("clips")
    } else {
        std::env::temp_dir().join("cq-sentinel").join("clips")
    }
}

fn read_exact_from_backend(
    backend: &mut dyn SdrBackend,
    count: usize,
) -> Result<Vec<Complex32>, String> {
    let mut out = Vec::with_capacity(count);
    while out.len() < count {
        let want = (count - out.len()).min(STREAM_CHUNK_SAMPLES);
        match backend.read_block(want) {
            Ok(block) => {
                if block.samples.is_empty() {
                    break;
                }
                let take = block.samples.len().min(count - out.len());
                out.extend_from_slice(&block.samples[..take]);
            }
            Err(HwError::EndOfStream) => break,
            Err(err) => return Err(format!("failed to read IQ samples: {err}")),
        }
    }
    if out.is_empty() {
        return Err("the receiver delivered no samples".to_string());
    }
    Ok(out)
}

fn read_exact_from_sigmf(
    path: &str,
    fallback_sr: u32,
    count: usize,
) -> Result<(Vec<Complex32>, u32, Option<u64>), String> {
    let DecodedInput::Iq(mut reader) = open_decode_input(path, None, fallback_sr)? else {
        return Err(format!("'{path}' is not a SigMF recording"));
    };
    let sr = reader.sample_rate_hz();
    let center = reader.center_freq_hz();
    let mut out = Vec::with_capacity(count.min(STREAM_CHUNK_SAMPLES * 4));
    while out.len() < count {
        let want = (count - out.len()).min(STREAM_CHUNK_SAMPLES);
        let chunk = reader.read_iq(want)?;
        if chunk.is_empty() {
            break;
        }
        out.extend_from_slice(&chunk);
    }
    if out.is_empty() {
        return Err(format!("SigMF recording '{path}' delivered no samples"));
    }
    Ok((out, sr, center))
}

fn sigmf_bounds_check(
    center: Option<u64>,
    sample_rate_hz: u32,
    start_hz: f64,
    end_hz: f64,
) -> Result<(), String> {
    if let Some(c) = center {
        let half = f64::from(sample_rate_hz) * 0.5;
        let low = (c as f64 - half).max(0.0);
        let high = c as f64 + half;
        if start_hz < low || end_hz > high {
            return Err(format!(
                "SigMF recording only covers {low:.0}..={high:.0} Hz, not requested {start_hz:.0}..={end_hz:.0} Hz"
            ));
        }
    }
    Ok(())
}

/// Pass prediction for the satellite asked for, from element text supplied by the caller.
fn predict_for(args: &Value, min_el_deg: f64) -> Result<Value, String> {
    const HOURS: f64 = 24.0;
    let satellite = match args.get("satellite") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_str()
                .map(str::to_string)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
                .ok_or("invalid satellite: expected a name or NORAD ID")?,
        ),
    };
    let coord = |name: &str, limit: f64| match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_f64()
            .filter(|x| x.is_finite() && x.abs() <= limit)
            .map(Some)
            .ok_or_else(|| format!("invalid {name}: expected a number within +/-{limit}")),
    };
    let (Some(lat_deg), Some(lon_deg)) = (coord("latDeg", 90.0)?, coord("lonDeg", 180.0)?) else {
        return Err("no observer location: pass latDeg and lonDeg".to_string());
    };
    let observer = ObserverLocation {
        lat_deg,
        lon_deg,
        alt_m: coord("altM", 9_000.0)?.unwrap_or(0.0),
    };
    // A listed name may be spelled unlike the one in the TLE ("METEOR-M2 3").
    let wanted = satellite.as_deref().map(|wanted| {
        SATELLITES
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(wanted.trim()))
            .map_or_else(|| wanted.to_string(), |s| s.norad_id.to_string())
    });
    let text = args.get("tle").and_then(Value::as_str).ok_or_else(|| {
        format!(
            "no current orbital elements for '{}': this server does not download or store TLEs; \
             pass them in the 'tle' argument (two or three lines)",
            satellite.as_deref().unwrap_or("any satellite")
        )
    })?;
    let tle = select_tle(text, wanted.as_deref())?;
    let listed = SATELLITES
        .iter()
        .find(|s| s.norad_id == tle.norad_id)
        .ok_or_else(|| {
            let known: Vec<String> = SATELLITES
                .iter()
                .map(|s| format!("{} ({})", s.name, s.norad_id))
                .collect();
            format!(
                "NORAD {} is not a satellite CQ receives: {}",
                tle.norad_id,
                known.join(", ")
            )
        })?;
    let start = now_unix_s();
    let warning = check_tle_age(&tle, start)?;
    let passes = predict_passes(
        &tle,
        observer,
        start,
        start + HOURS * 3600.0,
        30.0,
        min_el_deg,
        listed.freq_hz as f64,
    )
    .map_err(|e| format!("prediction failed: {e}"))?;
    Ok(json!({
        "action": "predict",
        "satellite": tle.name.trim(),
        "noradId": tle.norad_id,
        "tleEpochUtc": format_utc(tle.epoch_unix_s),
        "startUtc": format_utc(start),
        "hours": HOURS,
        "observer": observer,
        "warning": warning,
        "passes": passes_to_json(&passes),
    }))
}

/// Resolve `$XDG_RUNTIME_DIR/cq-sentinel/session.json` with a safe fallback.
pub fn default_session_path() -> PathBuf {
    // Tests must never attach to a daemon that happens to run on this machine.
    if cfg!(test) {
        return std::env::temp_dir()
            .join(format!("cq-sentinel-test-{}", std::process::id()))
            .join("session.json");
    }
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
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_SESSION_FILE_BYTES as u64 {
        return None;
    }
    // The token is sent to whatever this file names, so another user's file is not believed.
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        if fs::metadata("/proc/self").is_ok_and(|own| own.uid() != meta.uid()) {
            return None;
        }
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

fn jsonrpc_error(id: &Value, code: i64, message: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
    .to_string()
}

/// The `capabilities` this server declares, on every transport.
pub(crate) fn server_capabilities() -> Value {
    json!({
        "tools": { "listChanged": false },
        "resources": { "listChanged": false }
    })
}

/// Configured IQ source for the MCP server.
enum McpSource {
    None,
    Sim {
        device_id: String,
    },
    SigMf {
        path: String,
        device_id: String,
        sample_rate_hz: u32,
        center_freq_hz: Option<u64>,
    },
    Live {
        uri: DeviceUri,
        device_id: String,
        backend: Box<dyn SdrBackend>,
        sample_rate_hz: u32,
        tuned_freq_hz: Option<u64>,
    },
}

impl McpSource {
    fn is_configured(&self) -> bool {
        !matches!(self, Self::None)
    }

    fn is_simulated(&self) -> bool {
        matches!(self, Self::Sim { .. })
    }

    fn device_id(&self) -> Option<&str> {
        match self {
            Self::None => None,
            Self::Sim { device_id }
            | Self::SigMf { device_id, .. }
            | Self::Live { device_id, .. } => Some(device_id.as_str()),
        }
    }

    fn uri_label(&self) -> Option<String> {
        match self {
            Self::None => None,
            Self::Sim { .. } => Some("sim".to_string()),
            Self::SigMf { path, .. } => Some(format!("sigmf://{path}")),
            Self::Live { uri, .. } => Some(uri.to_string()),
        }
    }
}

/// Stateful in-process MCP handler backed by an explicit `--device` backend (or unconfigured)
/// and `DeviceArbiter`. Never silently falls back to the built-in simulator.
pub struct McpServer {
    safety_mode: McpSafetyMode,
    session_path: PathBuf,
    attached_session: Option<SessionInfo>,
    /// `--server`: the daemon to use instead of the one in the session file.
    server_url: Option<Endpoint>,
    token: Option<Token>,
    arbiter: DeviceArbiter,
    source: McpSource,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    mode: String,
    bandwidth_hz: u32,
    region: ItuRegion,
    /// What the daemon's receiver was doing before `rf_activity` gave it to a decoder.
    radio_memory: Option<RadioMemory>,
}

impl McpServer {
    /// Construct an MCP server with no RF device configured.
    /// Non-RF tools remain available; RF tools return an explicit error until `--device` is set.
    #[allow(dead_code)]
    pub fn new(safety_mode: McpSafetyMode, session_path: Option<PathBuf>) -> Self {
        Self::with_device(safety_mode, session_path, None, DEFAULT_SAMPLE_RATE_HZ)
            .expect("unconfigured MCP server initialization cannot fail")
    }

    /// Construct an MCP server wired to an explicit `--device` URI (`sim`, `rtl_tcp://...`,
    /// `pluto://...`, `spyserver://...`, `sigmf://...`), or `None` to leave RF tools disabled.
    #[allow(clippy::too_many_lines)]
    pub fn with_device(
        safety_mode: McpSafetyMode,
        session_path: Option<PathBuf>,
        device: Option<&str>,
        sample_rate_hz: u32,
    ) -> Result<Self, String> {
        if sample_rate_hz == 0 {
            return Err("invalid --sample-rate: must be greater than 0".to_string());
        }
        let path = session_path.unwrap_or_else(default_session_path);
        let attached_session = load_session_info(&path);
        let mut arbiter = DeviceArbiter::new();
        let mut center_freq_hz = DEFAULT_CENTER_FREQ_HZ;
        let mut effective_sr = sample_rate_hz;

        let source = match device {
            None => McpSource::None,
            Some(raw) => {
                let uri = DeviceUri::parse(raw)?;
                match uri {
                    DeviceUri::Sim => {
                        let sim = SimDevice::new(center_freq_hz, effective_sr);
                        let info = sim.info().clone();
                        let device_id = info.id.clone();
                        arbiter.register_device(info);
                        let _ = arbiter.acquire_lease(
                            &device_id,
                            "mcp",
                            LeasePriority::Mcp,
                            center_freq_hz,
                            effective_sr,
                        );
                        McpSource::Sim { device_id }
                    }
                    DeviceUri::SigMf { path } => {
                        let src = SigMfSource::open(&path)
                            .map_err(|e| format!("failed to open SigMF '{path}': {e}"))?;
                        let info = src.info().clone();
                        let device_id = info.id.clone();
                        let meta_sr = src
                            .meta()
                            .global
                            .sample_rate
                            .filter(|r| r.is_finite() && *r > 0.0)
                            .map_or(effective_sr, |r| r.round() as u32);
                        let meta_center = src
                            .meta()
                            .captures
                            .first()
                            .and_then(|c| c.frequency)
                            .filter(|f| f.is_finite() && *f >= 0.0)
                            .map(|f| f.round() as u64);
                        effective_sr = meta_sr;
                        if let Some(c) = meta_center {
                            center_freq_hz = c;
                        }
                        arbiter.register_device(info);
                        let _ = arbiter.acquire_lease(
                            &device_id,
                            "mcp",
                            LeasePriority::Mcp,
                            center_freq_hz,
                            effective_sr,
                        );
                        McpSource::SigMf {
                            path,
                            device_id,
                            sample_rate_hz: meta_sr,
                            center_freq_hz: meta_center,
                        }
                    }
                    live_uri => {
                        let backend = open_device(&live_uri, center_freq_hz, effective_sr)?;
                        let info = backend.info().clone();
                        let device_id = info.id.clone();
                        arbiter.register_device(info);
                        let _ = arbiter.acquire_lease(
                            &device_id,
                            "mcp",
                            LeasePriority::Mcp,
                            center_freq_hz,
                            effective_sr,
                        );
                        McpSource::Live {
                            uri: live_uri,
                            device_id,
                            backend,
                            sample_rate_hz: effective_sr,
                            tuned_freq_hz: None,
                        }
                    }
                }
            }
        };

        Ok(Self {
            safety_mode,
            session_path: path,
            attached_session,
            server_url: None,
            token: None,
            arbiter,
            source,
            center_freq_hz,
            sample_rate_hz: effective_sr,
            mode: "nfm".to_string(),
            bandwidth_hz: 16_000,
            region: ItuRegion::ItuR1Es,
            radio_memory: None,
        })
    }

    #[allow(dead_code)]
    pub fn safety_mode(&self) -> McpSafetyMode {
        self.safety_mode
    }

    #[allow(dead_code)]
    pub fn session_path(&self) -> &PathBuf {
        &self.session_path
    }

    /// The daemon the RF tools talk to, looked up on every call so that one started (or
    /// restarted) after this server is found. `None` with `--device` or with no daemon.
    fn daemon_endpoint(&self) -> Option<Result<Endpoint, String>> {
        if self.source.is_configured() {
            return None;
        }
        if let Some(endpoint) = &self.server_url {
            return Some(Ok(endpoint.clone()));
        }
        load_session_info(&self.session_path).map(|s| Endpoint::parse(&s.ws_url))
    }

    fn connect(&self, endpoint: Result<Endpoint, String>) -> Result<(Endpoint, Client), String> {
        let endpoint = endpoint?;
        let client = Client::connect(&endpoint, self.token.as_ref())?;
        Ok((endpoint, client))
    }

    /// Answer a receiver tool from the daemon. Nothing here opens a device.
    fn daemon_tool(
        &mut self,
        endpoint: Result<Endpoint, String>,
        name: &str,
        args: &Value,
    ) -> (Value, bool) {
        // Arguments that need no daemon are checked first.
        let mut decode = None;
        match name {
            "rf_survey_band" | "rf_identify_signal" => {
                return match self.daemon_analysis(endpoint, name, args) {
                    Ok(out) => (out, false),
                    Err(err) => (json!({ "error": err, "backend": "serve" }), true),
                };
            }
            "rf_vfo" => {
                if let Some(action) = args.get("action").and_then(Value::as_str) {
                    if action != "list" {
                        return not_implemented(
                            "rf_vfo",
                            "only action 'list' exists; no slice was changed",
                            &json!({ "action": action }),
                        );
                    }
                }
            }
            "rf_decode" => match decode_request(args) {
                Ok(request) => decode = Some(request),
                Err(refusal) => return refusal,
            },
            _ => {}
        }
        let mut memory = self.radio_memory.take();
        let outcome = self.connect(endpoint).and_then(|(endpoint, mut client)| {
            let mut out = match (name, decode) {
                ("rf_status_and_hardware", _) => daemon::status(&mut client),
                ("rf_tune", _) => daemon::tune(&mut client, args),
                ("rf_history", _) => daemon::history(&mut client, args),
                ("rf_sentinel", _) => daemon::sentinel(&mut client, args),
                ("rf_activity", _) => daemon_studio::activity(&mut client, args, &mut memory),
                ("rf_record_replay", _) => daemon_studio::record(&mut client, args),
                ("rf_listen", _) => daemon_rf::listen(&mut client, args),
                ("rf_picture", _) => daemon_rf::picture(&mut client).map(|(mut out, png)| {
                    out.insert(IMAGE_KEY.to_string(), json!(png));
                    out
                }),
                (_, Some(request)) => daemon::decode(
                    &mut client,
                    request.spec.id,
                    request.freq_hz.map(|f| f.round() as u64),
                    Duration::from_millis(request.duration_ms.unwrap_or(match request.spec.id {
                        "ft8" | "ft4" => 15_000,
                        _ => 2_000,
                    })),
                ),
                _ => daemon::vfos(&mut client),
            }?;
            out.insert("daemon".to_string(), json!(endpoint.url()));
            Ok(out)
        });
        self.radio_memory = memory;
        match outcome {
            Ok(mut out) => {
                if name == "rf_status_and_hardware" {
                    out.insert("deviceConfigured".to_string(), json!(true));
                    out.insert("safetyMode".to_string(), json!(self.safety_mode));
                    out.insert("realRfTxAllowed".to_string(), json!(false));
                    out.insert("ituRegion".to_string(), json!(self.region));
                    if args.get("includeHealth").and_then(Value::as_bool) == Some(true) {
                        out.insert("health".to_string(), json!(run_host_diagnostics()));
                    }
                }
                (Value::Object(out), false)
            }
            Err(err) => (json!({ "error": err, "backend": "serve" }), true),
        }
    }

    /// Survey and identify through the daemon: it records IQ, and the same analysis as with
    /// `--device` reads the file, which is then deleted.
    fn daemon_analysis(
        &self,
        endpoint: Result<Endpoint, String>,
        name: &str,
        args: &Value,
    ) -> Result<Value, String> {
        let survey = name == "rf_survey_band";
        let required = |field: &str| {
            optional_freq_arg(args, field)?
                .map(|f| f.round() as u64)
                .ok_or_else(|| format!("{name} needs {field}"))
        };
        let (window, dwell_ms) = if survey {
            let (start, end) = (required("startHz")?, required("endHz")?);
            if end <= start {
                return Err("invalid band range: endHz must be greater than startHz".to_string());
            }
            (Window::Range(start, end), 200.0)
        } else {
            let dwell = match args.get("dwellMs") {
                None | Some(Value::Null) => 200.0,
                Some(v) => v
                    .as_f64()
                    .filter(|d| (200.0..=10_000.0).contains(d))
                    .ok_or("invalid dwellMs: expected number in 200..=10000")?,
            };
            (Window::Centred(required("freqHz")?), dwell)
        };
        let (endpoint, mut client) = self.connect(endpoint)?;
        let capture = daemon_rf::capture(
            &mut client,
            &endpoint,
            &window,
            Duration::from_secs_f64(dwell_ms / 1_000.0),
        )?;
        let analysed = Self::with_device(
            self.safety_mode,
            Some(self.session_path.clone()),
            Some(&format!("sigmf://{}", capture.meta_path)),
            capture.sample_rate_hz,
        )
        .and_then(|mut file| {
            file.region = self.region;
            if survey {
                file.handle_survey_band(args)
            } else {
                file.handle_identify_signal(args)
            }
        });
        capture.delete();
        let mut out = analysed?;
        if let Some(obj) = out.as_object_mut() {
            // The file is only how the samples travelled: label them as the daemon does.
            obj.remove("warning");
            for key in [
                "backend",
                "source",
                "simulated",
                "warning",
                "tuningNotRestored",
            ] {
                if let Some(value) = capture.labels.get(key) {
                    obj.insert(key.to_string(), value.clone());
                }
            }
            obj.insert("retuned".to_string(), json!(capture.retuned));
            obj.insert("daemon".to_string(), json!(endpoint.url()));
        }
        Ok(out)
    }

    fn require_device(&self) -> Result<(), String> {
        if self.source.is_configured() {
            Ok(())
        } else {
            Err(NO_DEVICE_ERROR.to_string())
        }
    }

    fn attach_source_meta(&self, obj: &mut Map<String, Value>) {
        if let Some(id) = self.source.device_id() {
            obj.insert("source".to_string(), json!(id));
        }
        let simulated = self.source.is_simulated();
        obj.insert("simulated".to_string(), json!(simulated));
        if simulated {
            obj.insert("warning".to_string(), json!(SIMULATED_WARNING));
        }
    }

    fn ensure_live_tuned(
        backend: &mut dyn SdrBackend,
        tuned_freq_hz: &mut Option<u64>,
        sample_rate_hz: u32,
        target_center_hz: u64,
    ) -> Result<(), String> {
        if *tuned_freq_hz != Some(target_center_hz) {
            backend
                .tune(target_center_hz)
                .map_err(|e| format!("failed to tune receiver to {target_center_hz} Hz: {e}"))?;
            *tuned_freq_hz = Some(target_center_hz);
            let settle_samples =
                ((SETTLE_SECONDS * f64::from(sample_rate_hz)).round() as usize).max(256);
            let _ = read_exact_from_backend(backend, settle_samples)?;
        }
        Ok(())
    }

    /// Handle a single JSON-RPC 2.0 request line. Returns `None` for notifications.
    #[allow(clippy::too_many_lines)]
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
                    "capabilities": server_capabilities(),
                    "serverInfo": self.initialize_info()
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

    /// `serverInfo` as of now: asks the daemon, if one is in use.
    pub(crate) fn initialize_info(&mut self) -> Value {
        let mut info = self.server_info();
        if let Some(endpoint) = self.daemon_endpoint() {
            let state = self
                .connect(endpoint)
                .and_then(|(e, mut c)| Ok((e, c.state()?)));
            info["attached"] = json!(state.is_ok());
            info["deviceConfigured"] = json!(state.is_ok());
            match state {
                Ok((endpoint, state)) => {
                    info["device"] = json!(format!("serve {}", endpoint.url()));
                    info["simulated"] = json!(state["live"]["simulated"] == true);
                }
                Err(err) => info["daemonError"] = json!(err),
            }
        }
        info
    }

    /// `serverInfo` of a server that is not using a daemon.
    fn server_info(&self) -> Value {
        json!({
            "name": "cq-sentinel",
            "version": env!("CARGO_PKG_VERSION"),
            "safetyMode": self.safety_mode,
            "attached": false,
            "deviceConfigured": self.source.is_configured(),
            "device": self.source.uri_label(),
            "simulated": self.source.is_simulated(),
        })
    }

    #[allow(clippy::too_many_lines)]
    fn handle_survey_band(&mut self, args: &Value) -> Result<Value, String> {
        self.require_device()?;
        let start = match args.get("startHz") {
            Some(v) => validate_freq_hz(
                v.as_f64().ok_or("invalid startHz: expected number")?,
                "startHz",
            )?,
            None => 144_000_000.0,
        };
        let end = match args.get("endHz") {
            Some(v) => {
                validate_freq_hz(v.as_f64().ok_or("invalid endHz: expected number")?, "endHz")?
            }
            None => 146_000_000.0,
        };
        if end <= start {
            return Err("invalid band range: endHz must be greater than startHz".to_string());
        }
        let top_k = args
            .get("topK")
            .and_then(Value::as_u64)
            .unwrap_or(8)
            .clamp(1, 20) as usize;
        let region = parse_itu_region_value(
            args.get("region").or_else(|| args.get("ituRegion")),
            self.region,
        );

        let sr = self.sample_rate_hz;
        let fs = f64::from(sr);
        let live = matches!(self.source, McpSource::Live { .. });
        let mid_center = ((start + end) * 0.5).round() as u64;

        let mut all_peaks: Vec<(f32, f32, Value)> = Vec::new();
        let mut floor_sum = 0.0_f64;
        let mut hops_run = 0usize;
        let mut best_report = None;
        let mut best_peak_snr = f32::NEG_INFINITY;

        if let McpSource::SigMf {
            path,
            sample_rate_hz: meta_sr,
            center_freq_hz: meta_center,
            ..
        } = &self.source
        {
            sigmf_bounds_check(*meta_center, *meta_sr, start, end)?;
            let want = SURVEY_FFT_SIZE * SURVEY_FRAMES;
            let (samples, actual_sr, actual_center) = read_exact_from_sigmf(path, *meta_sr, want)?;
            let center = actual_center.unwrap_or(mid_center);
            let fft_size = power_of_two_fft_size(samples.len(), SURVEY_FFT_SIZE)?;
            let mut eng = SpectrumEngine::new(SpectrumConfig {
                fft_size,
                window: WindowType::Hann,
                avg_alpha: 0.0,
                offset_db: 0.0,
            });
            let mut held = vec![f32::NEG_INFINITY; fft_size];
            let mut hop_floor_sum = 0.0_f32;
            let mut frames = 0u32;
            let mut hop_report = None;
            for frame in samples.chunks_exact(fft_size) {
                hop_report = Some(identify_with_spectrum(frame, actual_sr as f32, &mut eng));
                for (h, &x) in held.iter_mut().zip(eng.last_dbfs()) {
                    *h = h.max(x);
                }
                hop_floor_sum += eng.noise_floor_dbfs();
                frames += 1;
            }
            let floor = hop_floor_sum / frames as f32;
            floor_sum += f64::from(floor);
            hops_run = 1;
            best_report = hop_report;
            for (i, &db) in held.iter().enumerate() {
                let left = i.checked_sub(1).map_or(f32::NEG_INFINITY, |j| held[j]);
                let right = held.get(i + 1).copied().unwrap_or(f32::NEG_INFINITY);
                if db > floor + 6.0 && db >= left && db >= right {
                    let freq = bin_to_freq_hz(i, fft_size, center as f64, f64::from(actual_sr));
                    if freq >= start && freq <= end {
                        let snr = db - floor;
                        all_peaks.push((
                            snr,
                            db,
                            json!({
                                "bin": i,
                                "freqHz": freq.round(),
                                "powerDbfs": round_to(db, 100.0),
                                "snrDb": round_to(snr, 100.0),
                            }),
                        ));
                    }
                }
            }
        } else {
            let step = (u64::from(sr) * 4 / 5).max(1);
            let span = (end - start).max(1.0).ceil() as u64;
            let hops = span.div_ceil(step).max(1);
            if hops > MAX_MCP_SURVEY_HOPS {
                return Err(format!(
                    "{start:.0}..={end:.0} Hz needs {hops} hops at {sr} Hz sample rate \
                     (MCP limit {MAX_MCP_SURVEY_HOPS}); narrow the range or use `cq-sentinel scan`"
                ));
            }
            let half_span = step as f64 * 0.5;
            let start_u64 = start.round() as u64;
            let want = SURVEY_FFT_SIZE * SURVEY_FRAMES;

            for hop_idx in 0..hops {
                let center = start_u64
                    .saturating_add(step / 2)
                    .saturating_add(hop_idx * step);
                let samples = match &mut self.source {
                    McpSource::Sim { .. } => {
                        let mut sim =
                            SimDevice::multi_carrier_preset(center, sr, cq_hw::DEFAULT_SIM_SEED);
                        read_exact_from_backend(&mut sim, want)?
                    }
                    McpSource::Live {
                        backend,
                        tuned_freq_hz,
                        sample_rate_hz: live_sr,
                        ..
                    } => {
                        Self::ensure_live_tuned(backend.as_mut(), tuned_freq_hz, *live_sr, center)?;
                        self.center_freq_hz = center;
                        read_exact_from_backend(backend.as_mut(), want)?
                    }
                    McpSource::None | McpSource::SigMf { .. } => unreachable!(),
                };
                let fft_size = power_of_two_fft_size(samples.len(), SURVEY_FFT_SIZE)?;
                let mut eng = SpectrumEngine::new(SpectrumConfig {
                    fft_size,
                    window: WindowType::Hann,
                    avg_alpha: 0.0,
                    offset_db: 0.0,
                });
                let mut held = vec![f32::NEG_INFINITY; fft_size];
                let mut hop_floor_sum = 0.0_f32;
                let mut frames = 0u32;
                let mut hop_report = None;
                for frame in samples.chunks_exact(fft_size) {
                    hop_report = Some(identify_with_spectrum(frame, sr as f32, &mut eng));
                    for (h, &x) in held.iter_mut().zip(eng.last_dbfs()) {
                        *h = h.max(x);
                    }
                    hop_floor_sum += eng.noise_floor_dbfs();
                    frames += 1;
                }
                let floor = hop_floor_sum / frames as f32;
                floor_sum += f64::from(floor);
                hops_run += 1;

                let mut hop_best_snr = f32::NEG_INFINITY;
                for (i, &db) in held.iter().enumerate() {
                    let left = i.checked_sub(1).map_or(f32::NEG_INFINITY, |j| held[j]);
                    let right = held.get(i + 1).copied().unwrap_or(f32::NEG_INFINITY);
                    if db > floor + 6.0 && db >= left && db >= right {
                        let freq = bin_to_freq_hz(i, fft_size, center as f64, fs);
                        if freq >= start && freq <= end && (freq - center as f64).abs() <= half_span
                        {
                            let snr = db - floor;
                            hop_best_snr = hop_best_snr.max(snr);
                            let mut peak = json!({
                                "bin": i,
                                "freqHz": freq.round(),
                                "powerDbfs": round_to(db, 100.0),
                                "snrDb": round_to(snr, 100.0),
                            });
                            if live && i.abs_diff(fft_size / 2) <= 2 {
                                peak["dcSpikeSuspect"] = json!(true);
                            }
                            all_peaks.push((snr, db, peak));
                        }
                    }
                }
                if hop_best_snr > best_peak_snr || best_report.is_none() {
                    best_peak_snr = hop_best_snr;
                    best_report = hop_report;
                }
            }
        }

        all_peaks.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| b.1.total_cmp(&a.1)));
        let peaks: Vec<Value> = all_peaks
            .into_iter()
            .take(top_k)
            .map(|(_, _, p)| p)
            .collect();
        let noise_floor = (floor_sum / hops_run.max(1) as f64) as f32;
        let auto_id = best_report
            .as_ref()
            .map_or_else(|| json!({}), auto_id_to_json);

        let mut obj = Map::new();
        obj.insert("startHz".to_string(), json!(start));
        obj.insert("endHz".to_string(), json!(end));
        obj.insert("sampleRateHz".to_string(), json!(self.sample_rate_hz));
        obj.insert("hops".to_string(), json!(hops_run));
        obj.insert(
            "noiseFloorDbfs".to_string(),
            json!(round_to(noise_floor, 100.0)),
        );
        obj.insert("peaks".to_string(), json!(peaks));
        obj.insert("autoId".to_string(), auto_id);
        if let Some(bp) = bandplan_annotation_for_freq(mid_center, region) {
            obj.insert("bandplan".to_string(), bp);
        }
        self.attach_source_meta(&mut obj);
        Ok(Value::Object(obj))
    }

    #[allow(clippy::too_many_lines)]
    fn handle_identify_signal(&mut self, args: &Value) -> Result<Value, String> {
        self.require_device()?;
        let freq = match optional_freq_arg(args, "freqHz")? {
            Some(f) => f,
            None => self.center_freq_hz as f64,
        };
        let dwell_ms = match args.get("dwellMs") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let d = v
                    .as_f64()
                    .filter(|x| x.is_finite() && (200.0..=10_000.0).contains(x))
                    .ok_or("invalid dwellMs: expected number in 200..=10000")?;
                Some(d)
            }
        };
        let region = parse_itu_region_value(
            args.get("region").or_else(|| args.get("ituRegion")),
            self.region,
        );
        let requested_center = freq.round().max(0.0) as u64;
        let sr = self.sample_rate_hz;
        let want_samples = match dwell_ms {
            Some(ms) => ((ms / 1_000.0) * f64::from(sr))
                .round()
                .clamp(SURVEY_FFT_SIZE as f64, MAX_IDENTIFY_SAMPLES as f64)
                as usize,
            None => SURVEY_FFT_SIZE,
        };

        let (samples, actual_sr, actual_center) = match &mut self.source {
            McpSource::None => return Err(NO_DEVICE_ERROR.to_string()),
            McpSource::Sim { .. } => {
                let mut sim =
                    SimDevice::multi_carrier_preset(requested_center, sr, cq_hw::DEFAULT_SIM_SEED);
                let iq = read_exact_from_backend(&mut sim, want_samples)?;
                (iq, sr, requested_center)
            }
            McpSource::SigMf {
                path,
                sample_rate_hz: meta_sr,
                center_freq_hz: meta_center,
                ..
            } => {
                if args.get("freqHz").is_some() {
                    sigmf_bounds_check(*meta_center, *meta_sr, freq, freq)?;
                }
                let (iq, rec_sr, rec_center) = read_exact_from_sigmf(path, *meta_sr, want_samples)?;
                (iq, rec_sr, rec_center.unwrap_or(requested_center))
            }
            McpSource::Live {
                backend,
                tuned_freq_hz,
                sample_rate_hz: live_sr,
                ..
            } => {
                Self::ensure_live_tuned(
                    backend.as_mut(),
                    tuned_freq_hz,
                    *live_sr,
                    requested_center,
                )?;
                self.center_freq_hz = requested_center;
                let iq = read_exact_from_backend(backend.as_mut(), want_samples)?;
                (iq, *live_sr, requested_center)
            }
        };

        let fft_size = power_of_two_fft_size(samples.len(), SURVEY_FFT_SIZE)?;
        let mut eng = SpectrumEngine::new(SpectrumConfig {
            fft_size,
            window: WindowType::Hann,
            avg_alpha: 0.0,
            offset_db: 0.0,
        });
        let report = identify_with_spectrum(&samples, actual_sr as f32, &mut eng);
        let auto_id = auto_id_to_json(&report);
        let top = report.top_candidate();

        let mut obj = Map::new();
        obj.insert("freqHz".to_string(), json!(freq));
        obj.insert("centerFreqHz".to_string(), json!(actual_center));
        obj.insert("sampleRateHz".to_string(), json!(actual_sr));
        obj.insert("samplesProcessed".to_string(), json!(samples.len()));
        obj.insert("modulation".to_string(), json!(top.mode.as_str()));
        obj.insert("confidence".to_string(), auto_id["confidence"].clone());
        obj.insert("estimatedObwHz".to_string(), auto_id["obw99Hz"].clone());
        obj.insert("obw99Hz".to_string(), auto_id["obw99Hz"].clone());
        obj.insert("paprDb".to_string(), auto_id["paprDb"].clone());
        obj.insert(
            "spectralFlatness".to_string(),
            auto_id["spectralFlatness"].clone(),
        );
        obj.insert(
            "envelopeVariation".to_string(),
            auto_id["envelopeVariation"].clone(),
        );
        obj.insert(
            "constantEnvelopeScore".to_string(),
            auto_id["constantEnvelopeScore"].clone(),
        );
        obj.insert(
            "carrierPresent".to_string(),
            json!(report.features.carrier_present),
        );
        obj.insert("carrierScore".to_string(), auto_id["carrierScore"].clone());
        obj.insert("snrDb".to_string(), auto_id["snrDb"].clone());
        obj.insert(
            "centerOffsetHz".to_string(),
            auto_id["centerOffsetHz"].clone(),
        );
        obj.insert("peakOffsetHz".to_string(), auto_id["peakOffsetHz"].clone());
        obj.insert(
            "spectralSymmetry".to_string(),
            auto_id["spectralSymmetry"].clone(),
        );
        obj.insert("freqDevRmsHz".to_string(), auto_id["freqDevRmsHz"].clone());
        obj.insert(
            "fskBimodalityScore".to_string(),
            auto_id["fskBimodalityScore"].clone(),
        );
        obj.insert("decoderHints".to_string(), json!(top.decoders));
        obj.insert("candidates".to_string(), auto_id["candidates"].clone());
        if let Some(bp) = bandplan_annotation_for_freq(requested_center, region) {
            obj.insert("bandplan".to_string(), bp);
        }
        self.attach_source_meta(&mut obj);
        Ok(Value::Object(obj))
    }

    fn handle_decode(&mut self, args: &Value) -> (Value, bool) {
        let request = match decode_request(args) {
            Ok(request) => request,
            Err(refusal) => return refusal,
        };
        let spec = request.spec;
        if let Err(err) = self.require_device() {
            return (json!({ "error": err, "protocol": spec.id }), true);
        }
        match self.run_decode_on_source(spec, request.freq_hz, request.duration_ms) {
            Ok(payload) => (payload, false),
            Err(err) => (json!({ "error": err, "protocol": spec.id }), true),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn run_decode_on_source(
        &mut self,
        spec: &cq_decoders::DecoderSpec,
        requested_freq: Option<f64>,
        duration_ms: Option<u64>,
    ) -> Result<Value, String> {
        let default_ms = match spec.id {
            "ft8" | "ft4" => 15_000,
            _ => 2_000,
        };
        let mut warnings = Vec::new();
        let mut events = Vec::new();
        let mut samples_processed = 0u64;
        let actual_sr;
        let center_freq_hz;
        let channels_hz;

        let slots = match &mut self.source {
            McpSource::None => return Err(NO_DEVICE_ERROR.to_string()),
            McpSource::SigMf {
                path,
                sample_rate_hz: meta_sr,
                center_freq_hz: meta_center,
                ..
            } => {
                let DecodedInput::Iq(mut reader) = open_decode_input(path, None, *meta_sr)? else {
                    return Err(format!("'{path}' is not a SigMF recording"));
                };
                actual_sr = reader.sample_rate_hz();
                let target_hz = requested_freq.map(|f| f.round() as u64);
                center_freq_hz = reader
                    .center_freq_hz()
                    .or(*meta_center)
                    .or(target_hz)
                    .unwrap_or_else(|| spec.default_freq_hz(self.region));
                let time = reader
                    .start_utc()
                    .and_then(parse_utc)
                    .map_or(TimeBase::Relative, TimeBase::Utc);
                let mut session =
                    DecodeSession::for_iq(spec, actual_sr, center_freq_hz, target_hz, time)
                        .map_err(|e| e.to_string())?;
                channels_hz = session.channel_freqs_hz();
                let cap_ms = duration_ms.unwrap_or(MAX_SIGMF_DECODE_MS);
                let mut remaining =
                    ((cap_ms as f64 / 1_000.0) * f64::from(actual_sr)).round() as u64;
                let mut hit_cap = false;
                while remaining > 0 {
                    let take = remaining.min(STREAM_CHUNK_SAMPLES as u64) as usize;
                    let chunk = reader.read_iq(take)?;
                    if chunk.is_empty() {
                        break;
                    }
                    remaining -= chunk.len() as u64;
                    samples_processed += chunk.len() as u64;
                    events.extend(session.push_iq(&chunk));
                    if remaining == 0 && duration_ms.is_none() {
                        hit_cap = true;
                    }
                }
                if samples_processed == 0 {
                    return Err(format!("SigMF recording '{path}' delivered no samples"));
                }
                if hit_cap {
                    warnings.push(format!(
                        "stopped after {MAX_SIGMF_DECODE_MS} ms cap on SigMF recording"
                    ));
                }
                events.extend(session.finish());
                session.slot_stats()
            }
            McpSource::Sim { .. } => {
                actual_sr = self.sample_rate_hz;
                let freq = requested_freq
                    .map_or_else(|| spec.default_freq_hz(self.region), |f| f.round() as u64);
                let (target, lo_center) = if spec.id == "ais" && requested_freq.is_none() {
                    (None, 162_000_000)
                } else {
                    (Some(freq), freq)
                };
                center_freq_hz = lo_center;
                let mut session = DecodeSession::for_iq(
                    spec,
                    actual_sr,
                    center_freq_hz,
                    target,
                    TimeBase::Relative,
                )
                .map_err(|e| e.to_string())?;
                channels_hz = session.channel_freqs_hz();
                let mut sim = SimDevice::multi_carrier_preset(
                    center_freq_hz,
                    actual_sr,
                    cq_hw::DEFAULT_SIM_SEED,
                );
                let ms = duration_ms.unwrap_or(default_ms);
                let mut remaining = ((ms as f64 / 1_000.0) * f64::from(actual_sr)).round() as u64;
                let block_len = u64::from((actual_sr / 50).max(256));
                while remaining > 0 {
                    let take = remaining.min(block_len) as usize;
                    let block = sim
                        .read_block(take)
                        .map_err(|e| format!("failed to read simulated IQ: {e}"))?;
                    if block.samples.is_empty() {
                        break;
                    }
                    remaining -= block.samples.len() as u64;
                    samples_processed += block.samples.len() as u64;
                    events.extend(session.push_iq(&block.samples));
                }
                events.extend(session.finish());
                session.slot_stats()
            }
            McpSource::Live {
                backend,
                tuned_freq_hz,
                sample_rate_hz: live_sr,
                ..
            } => {
                actual_sr = *live_sr;
                let freq = requested_freq
                    .map_or_else(|| spec.default_freq_hz(self.region), |f| f.round() as u64);
                let (target, lo_target, bw) = if spec.id == "ais" && requested_freq.is_none() {
                    (None, 162_000_000, 75_000.0)
                } else {
                    (Some(freq), freq, spec.input().rf_bandwidth_hz())
                };
                center_freq_hz = plan_lo_hz(lo_target, actual_sr, bw);
                // Validate tuning/passband before settling or reading samples.
                let mut session = DecodeSession::for_iq(
                    spec,
                    actual_sr,
                    center_freq_hz,
                    target,
                    TimeBase::Utc(now_unix_s()),
                )
                .map_err(|e| e.to_string())?;
                channels_hz = session.channel_freqs_hz();
                Self::ensure_live_tuned(
                    backend.as_mut(),
                    tuned_freq_hz,
                    actual_sr,
                    center_freq_hz,
                )?;
                self.center_freq_hz = center_freq_hz;
                // Rebuild with the actual capture start time for UTC-windowed decoders.
                if let Ok(live_session) = DecodeSession::for_iq(
                    spec,
                    actual_sr,
                    center_freq_hz,
                    target,
                    TimeBase::Utc(now_unix_s()),
                ) {
                    session = live_session;
                }
                let ms = duration_ms.unwrap_or(default_ms);
                let mut remaining = ((ms as f64 / 1_000.0) * f64::from(actual_sr)).round() as u64;
                let block_len = u64::from((actual_sr / 50).max(256));
                while remaining > 0 {
                    let take = remaining.min(block_len) as usize;
                    match backend.read_block(take) {
                        Ok(block) => {
                            if block.samples.is_empty() {
                                break;
                            }
                            remaining -= block.samples.len() as u64;
                            samples_processed += block.samples.len() as u64;
                            events.extend(session.push_iq(&block.samples));
                        }
                        Err(HwError::EndOfStream) => break,
                        Err(err) => return Err(format!("failed to read IQ samples: {err}")),
                    }
                }
                if samples_processed == 0 {
                    return Err("the receiver delivered no samples".to_string());
                }
                events.extend(session.finish());
                session.slot_stats()
            }
        };

        if slots.is_some_and(|s| s.decoded == 0) {
            warnings.push(format!(
                "no complete {} slot was captured, so nothing could be decoded",
                spec.id.to_uppercase()
            ));
        }

        let formatted_events: Vec<Value> = events
            .iter()
            .map(|e| {
                json!({
                    "decoder": e.decoder_id,
                    "freqHz": e.freq_hz,
                    "timestampUtc": e.timestamp_utc,
                    "snrDb": e.snr_db_x10.map(|x| f64::from(x) / 10.0),
                    "summary": describe_event(e),
                    "payload": e.payload,
                })
            })
            .collect();

        let mut obj = Map::new();
        obj.insert("protocol".to_string(), json!(spec.id));
        obj.insert("status".to_string(), json!(spec.status));
        obj.insert("freqHz".to_string(), json!(channels_hz.first()));
        obj.insert("channelsHz".to_string(), json!(channels_hz));
        obj.insert("centerFreqHz".to_string(), json!(center_freq_hz));
        obj.insert("sampleRateHz".to_string(), json!(actual_sr));
        obj.insert("samplesProcessed".to_string(), json!(samples_processed));
        obj.insert("decodedCount".to_string(), json!(events.len()));
        if let Some(s) = slots {
            obj.insert("slotsDecoded".to_string(), json!(s.decoded));
            obj.insert("slotsPartial".to_string(), json!(s.partial));
        }
        if !warnings.is_empty() {
            obj.insert("warnings".to_string(), json!(warnings));
        }
        obj.insert("events".to_string(), json!(formatted_events));
        self.attach_source_meta(&mut obj);
        Ok(Value::Object(obj))
    }

    fn handle_listen(&mut self, args: &Value) -> (Value, bool) {
        let freq = match freq_arg(args, self.center_freq_hz as f64) {
            Ok(f) => f,
            Err(err) => return (json!({ "error": err }), true),
        };
        if let Err(err) = self.require_device() {
            return (json!({ "error": err, "freqHz": freq }), true);
        }
        let format = args
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("wav")
            .to_ascii_lowercase();
        if format == "opus" {
            return not_implemented(
                "rf_listen",
                "ogg-opus encoding requires a linked Opus encoder; use format 'wav'",
                &json!({ "freqHz": freq, "format": "opus" }),
            );
        }
        if format != "wav" {
            return (
                json!({ "error": format!("unsupported format '{format}': expected 'wav'") }),
                true,
            );
        }
        let mode_str = args
            .get("mode")
            .and_then(Value::as_str)
            .map_or_else(|| self.mode.clone(), str::to_string);
        if mode_str.eq_ignore_ascii_case("raw") || mode_str.eq_ignore_ascii_case("raw_iq") {
            return (
                json!({ "error": "raw mode has no audio; use `cq-sentinel record` to capture IQ" }),
                true,
            );
        }
        let Some(receive_mode) = ReceiveMode::parse(&mode_str) else {
            return (
                json!({ "error": format!("unknown mode '{mode_str}' (expected wfm, wfm_us, nfm, am, sam, usb, lsb, or cw)") }),
                true,
            );
        };
        let duration_s = match args.get("durationSec") {
            None | Some(Value::Null) => 1.0,
            Some(v) => match v.as_f64() {
                Some(d) if d.is_finite() && (0.5..=60.0).contains(&d) => d,
                _ => {
                    return (
                        json!({ "error": "invalid durationSec: expected finite value in 0.5..=60.0" }),
                        true,
                    );
                }
            },
        };

        match self.run_listen_on_source(freq.round() as u64, receive_mode, &mode_str, duration_s) {
            Ok(payload) => (payload, false),
            Err(err) => (json!({ "error": err, "freqHz": freq }), true),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn run_listen_on_source(
        &mut self,
        target_freq_hz: u64,
        receive_mode: ReceiveMode,
        mode_str: &str,
        duration_s: f64,
    ) -> Result<Value, String> {
        let clips_dir = default_clips_dir();
        fs::create_dir_all(&clips_dir)
            .map_err(|e| format!("failed to create clips dir '{}': {e}", clips_dir.display()))?;
        let seq = CLIP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let wav_path = clips_dir.join(format!(
            "cq-mcp-{}-{}-{target_freq_hz}-{seq}.wav",
            std::process::id(),
            (now_unix_s() * 1_000.0) as u64
        ));

        let mut writer = WavWriter::create(&wav_path, AUDIO_RATE_HZ, 1, AudioFormat::WavPcm16)
            .map_err(|e| format!("failed to create WAV '{}': {e}", wav_path.display()))?;

        let mut noise_floor_dbfs: Option<f32> = None;
        let mut audio_buf = Vec::new();
        let mut all_audio_stats_sq = 0.0_f64;
        let mut all_audio_peak = 0.0_f32;
        let mut audio_frames = 0u64;
        let mut samples_processed = 0u64;

        let mut measure_floor = |iq: &[Complex32]| {
            if noise_floor_dbfs.is_none() && iq.len() >= 64 {
                if let Ok(fft_size) = power_of_two_fft_size(iq.len(), SURVEY_FFT_SIZE) {
                    let mut eng = SpectrumEngine::new(SpectrumConfig {
                        fft_size,
                        window: WindowType::Hann,
                        avg_alpha: 0.0,
                        offset_db: 0.0,
                    });
                    eng.process_block(&iq[..fft_size]);
                    let nf = eng.noise_floor_dbfs();
                    if nf.is_finite() {
                        noise_floor_dbfs = Some(nf);
                    }
                }
            }
        };

        let mut write_audio = |chunk: &[f32]| -> Result<(), String> {
            for &s in chunk {
                if s.is_finite() {
                    all_audio_stats_sq += f64::from(s) * f64::from(s);
                    all_audio_peak = all_audio_peak.max(s.abs());
                }
            }
            audio_frames += chunk.len() as u64;
            writer
                .write_samples(chunk)
                .map_err(|e| format!("failed to write WAV audio: {e}"))
        };

        let (actual_sr, center_freq_hz, ctcss_hz, power_dbfs) = match &mut self.source {
            McpSource::None => {
                let _ = fs::remove_file(&wav_path);
                return Err(NO_DEVICE_ERROR.to_string());
            }
            McpSource::SigMf {
                path,
                sample_rate_hz: meta_sr,
                center_freq_hz: meta_center,
                ..
            } => {
                let mut reader = match open_decode_input(path, None, *meta_sr) {
                    Ok(DecodedInput::Iq(r)) => r,
                    Ok(DecodedInput::Audio { .. }) => {
                        let _ = fs::remove_file(&wav_path);
                        return Err(format!("'{path}' is not a SigMF recording"));
                    }
                    Err(e) => {
                        let _ = fs::remove_file(&wav_path);
                        return Err(e);
                    }
                };
                let sr = reader.sample_rate_hz();
                let center = reader
                    .center_freq_hz()
                    .or(*meta_center)
                    .unwrap_or(target_freq_hz);
                let mut receiver =
                    match AudioReceiver::new(receive_mode, sr, center, target_freq_hz) {
                        Ok(r) => r,
                        Err(e) => {
                            let _ = fs::remove_file(&wav_path);
                            return Err(e.to_string());
                        }
                    };
                let mut remaining = (duration_s * f64::from(sr)).round() as u64;
                while remaining > 0 {
                    let take = remaining.min(STREAM_CHUNK_SAMPLES as u64) as usize;
                    let chunk = match reader.read_iq(take) {
                        Ok(c) => c,
                        Err(e) => {
                            let _ = fs::remove_file(&wav_path);
                            return Err(e);
                        }
                    };
                    if chunk.is_empty() {
                        break;
                    }
                    measure_floor(&chunk);
                    remaining -= chunk.len() as u64;
                    samples_processed += chunk.len() as u64;
                    audio_buf.clear();
                    receiver.process(&chunk, &mut audio_buf);
                    if let Err(e) = write_audio(&audio_buf) {
                        let _ = fs::remove_file(&wav_path);
                        return Err(e);
                    }
                }
                (sr, center, receiver.ctcss_hz(), receiver.mean_power_dbfs())
            }
            McpSource::Sim { .. } => {
                let sr = self.sample_rate_hz;
                let center = target_freq_hz;
                let mut receiver =
                    match AudioReceiver::new(receive_mode, sr, center, target_freq_hz) {
                        Ok(r) => r,
                        Err(e) => {
                            let _ = fs::remove_file(&wav_path);
                            return Err(e.to_string());
                        }
                    };
                let mut sim = SimDevice::multi_carrier_preset(center, sr, cq_hw::DEFAULT_SIM_SEED);
                let mut remaining = (duration_s * f64::from(sr)).round() as u64;
                let block_len = u64::from((sr / 50).max(256));
                while remaining > 0 {
                    let take = remaining.min(block_len) as usize;
                    let block = match sim.read_block(take) {
                        Ok(b) => b,
                        Err(e) => {
                            let _ = fs::remove_file(&wav_path);
                            return Err(format!("failed to read simulated IQ: {e}"));
                        }
                    };
                    if block.samples.is_empty() {
                        break;
                    }
                    measure_floor(&block.samples);
                    remaining -= block.samples.len() as u64;
                    samples_processed += block.samples.len() as u64;
                    audio_buf.clear();
                    receiver.process(&block.samples, &mut audio_buf);
                    if let Err(e) = write_audio(&audio_buf) {
                        let _ = fs::remove_file(&wav_path);
                        return Err(e);
                    }
                }
                (sr, center, receiver.ctcss_hz(), receiver.mean_power_dbfs())
            }
            McpSource::Live {
                backend,
                tuned_freq_hz,
                sample_rate_hz: live_sr,
                ..
            } => {
                let sr = *live_sr;
                let center = plan_lo_hz(target_freq_hz, sr, f64::from(receive_mode.bandwidth_hz()));
                let mut receiver =
                    match AudioReceiver::new(receive_mode, sr, center, target_freq_hz) {
                        Ok(r) => r,
                        Err(e) => {
                            let _ = fs::remove_file(&wav_path);
                            return Err(e.to_string());
                        }
                    };
                if let Err(e) = Self::ensure_live_tuned(backend.as_mut(), tuned_freq_hz, sr, center)
                {
                    let _ = fs::remove_file(&wav_path);
                    return Err(e);
                }
                self.center_freq_hz = center;
                let mut remaining = (duration_s * f64::from(sr)).round() as u64;
                let block_len = u64::from((sr / 50).max(256));
                while remaining > 0 {
                    let take = remaining.min(block_len) as usize;
                    match backend.read_block(take) {
                        Ok(block) => {
                            if block.samples.is_empty() {
                                break;
                            }
                            measure_floor(&block.samples);
                            remaining -= block.samples.len() as u64;
                            samples_processed += block.samples.len() as u64;
                            audio_buf.clear();
                            receiver.process(&block.samples, &mut audio_buf);
                            if let Err(e) = write_audio(&audio_buf) {
                                let _ = fs::remove_file(&wav_path);
                                return Err(e);
                            }
                        }
                        Err(HwError::EndOfStream) => break,
                        Err(e) => {
                            let _ = fs::remove_file(&wav_path);
                            return Err(format!("failed to read IQ samples: {e}"));
                        }
                    }
                }
                (sr, center, receiver.ctcss_hz(), receiver.mean_power_dbfs())
            }
        };

        if let Err(e) = writer.finalize() {
            let _ = fs::remove_file(&wav_path);
            return Err(format!(
                "failed to finalize WAV '{}': {e}",
                wav_path.display()
            ));
        }
        if audio_frames == 0 || samples_processed == 0 {
            let _ = fs::remove_file(&wav_path);
            return Err("the source delivered no demodulated audio frames".to_string());
        }

        let rms = (all_audio_stats_sq / audio_frames as f64).sqrt() as f32;
        let audio_rms_dbfs = if rms > 1.0e-12 {
            20.0 * rms.log10()
        } else {
            cq_dsp::DBFS_FLOOR
        };
        let audio_peak_dbfs = if all_audio_peak > 1.0e-12 {
            20.0 * all_audio_peak.log10()
        } else {
            cq_dsp::DBFS_FLOOR
        };
        let snr_db = noise_floor_dbfs.and_then(|nf| {
            let diff = power_dbfs - nf;
            diff.is_finite().then(|| round_to(diff, 100.0))
        });

        let mut obj = Map::new();
        obj.insert("freqHz".to_string(), json!(target_freq_hz));
        obj.insert("centerFreqHz".to_string(), json!(center_freq_hz));
        obj.insert("mode".to_string(), json!(mode_str));
        obj.insert(
            "bandwidthHz".to_string(),
            json!(receive_mode.bandwidth_hz()),
        );
        obj.insert("sampleRateHz".to_string(), json!(actual_sr));
        obj.insert("audioRateHz".to_string(), json!(AUDIO_RATE_HZ));
        obj.insert(
            "durationSec".to_string(),
            json!((audio_frames as f64 / f64::from(AUDIO_RATE_HZ) * 1000.0).round() / 1000.0),
        );
        obj.insert("audioFrames".to_string(), json!(audio_frames));
        obj.insert("samplesProcessed".to_string(), json!(samples_processed));
        obj.insert("wavPath".to_string(), json!(wav_path.display().to_string()));
        obj.insert("format".to_string(), json!("wav"));
        obj.insert("powerDbfs".to_string(), json!(round_to(power_dbfs, 100.0)));
        obj.insert(
            "noiseFloorDbfs".to_string(),
            json!(noise_floor_dbfs.map(|nf| round_to(nf, 100.0))),
        );
        obj.insert("snrDb".to_string(), json!(snr_db));
        obj.insert(
            "audioRmsDbfs".to_string(),
            json!(round_to(audio_rms_dbfs, 100.0)),
        );
        obj.insert(
            "audioPeakDbfs".to_string(),
            json!(round_to(audio_peak_dbfs, 100.0)),
        );
        obj.insert("ctcssHz".to_string(), json!(ctcss_hz));
        self.attach_source_meta(&mut obj);
        Ok(Value::Object(obj))
    }

    fn handle_tune(&mut self, args: &Value) -> (Value, bool) {
        let freq = match optional_freq_arg(args, "freqHz") {
            Ok(Some(f)) => f.round() as u64,
            Ok(None) => self.center_freq_hz,
            Err(err) => return (json!({ "error": err }), true),
        };
        if let Err(err) = self.require_device() {
            return (json!({ "error": err }), true);
        }

        let mut next_mode = self.mode.clone();
        let mut next_bw = self.bandwidth_hz;
        if let Some(m) = args.get("mode").and_then(Value::as_str) {
            if m.eq_ignore_ascii_case("raw") || m.eq_ignore_ascii_case("raw_iq") {
                next_mode = "raw".to_string();
            } else if let Some(rm) = ReceiveMode::parse(m) {
                next_mode = m.to_ascii_lowercase();
                next_bw = rm.bandwidth_hz();
            } else {
                return (
                    json!({
                        "error": format!("unknown mode '{m}' (expected wfm, wfm_us, nfm, am, sam, usb, lsb, cw, or raw)")
                    }),
                    true,
                );
            }
        }
        if let Some(bw_val) = args.get("bandwidthHz") {
            let Some(bw) = bw_val.as_f64() else {
                return (
                    json!({ "error": "invalid bandwidthHz: expected number" }),
                    true,
                );
            };
            if !bw.is_finite() || !(1.0..=100_000_000.0).contains(&bw) {
                return (
                    json!({ "error": "invalid bandwidthHz: expected finite value in 1..=100000000 Hz" }),
                    true,
                );
            }
            next_bw = bw.round() as u32;
        }

        let (hardware_tuned, warning) = match &mut self.source {
            McpSource::None => return (json!({ "error": NO_DEVICE_ERROR }), true),
            McpSource::Sim { .. } => (false, Some(SIMULATED_WARNING.to_string())),
            McpSource::SigMf {
                sample_rate_hz: meta_sr,
                center_freq_hz: meta_center,
                ..
            } => {
                if let Err(err) =
                    sigmf_bounds_check(*meta_center, *meta_sr, freq as f64, freq as f64)
                {
                    return (json!({ "error": err }), true);
                }
                (
                    false,
                    Some("SigMF recordings cannot be retuned; updated target frequency within capture passband".to_string()),
                )
            }
            McpSource::Live {
                backend,
                tuned_freq_hz,
                ..
            } => {
                if let Err(err) = backend.tune(freq) {
                    return (
                        json!({ "error": format!("failed to tune receiver to {freq} Hz: {err}") }),
                        true,
                    );
                }
                *tuned_freq_hz = Some(freq);
                (true, None)
            }
        };

        self.center_freq_hz = freq;
        self.mode = next_mode;
        self.bandwidth_hz = next_bw;

        let mut obj = Map::new();
        obj.insert("freqHz".to_string(), json!(self.center_freq_hz));
        obj.insert("mode".to_string(), json!(self.mode));
        obj.insert("bandwidthHz".to_string(), json!(self.bandwidth_hz));
        obj.insert("hardwareTuned".to_string(), json!(hardware_tuned));
        if let Some(id) = self.source.device_id() {
            obj.insert("source".to_string(), json!(id));
        }
        obj.insert("simulated".to_string(), json!(self.source.is_simulated()));
        if let Some(w) = warning {
            obj.insert("warning".to_string(), json!(w));
        }
        (Value::Object(obj), false)
    }

    #[allow(clippy::too_many_lines)]
    fn handle_tool_call(&mut self, id: &Value, params: &Value) -> Value {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));

        if matches!(
            name,
            "rf_status_and_hardware"
                | "rf_survey_band"
                | "rf_identify_signal"
                | "rf_decode"
                | "rf_listen"
                | "rf_tune"
                | "rf_vfo"
                | "rf_history"
                | "rf_picture"
                | "rf_activity"
                | "rf_record_replay"
                | "rf_sentinel"
        ) {
            if let Some(endpoint) = self.daemon_endpoint() {
                let (mut payload, is_error) = self.daemon_tool(endpoint, name, &args);
                // The image travels in its own content block, outside the text budget.
                let image = payload.as_object_mut().and_then(|o| o.remove(IMAGE_KEY));
                let mut response = Self::wrap_tool_result(id, &payload, is_error);
                if let (Some(data), Some(content)) =
                    (image, response["result"]["content"].as_array_mut())
                {
                    content.push(json!({ "type": "image", "mimeType": "image/png", "data": data }));
                }
                return response;
            }
        }

        let (payload, is_error) = match name {
            // Without a daemon there is nobody who has been listening.
            "rf_history" => (
                json!({ "error": "no history: it is kept by a running `cq-sentinel serve` daemon, and none was found" }),
                true,
            ),
            "rf_picture" | "rf_activity" => (
                json!({ "error": format!("{name} needs a running `cq-sentinel serve` daemon, and none is in use") }),
                true,
            ),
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
                let active_lease = self
                    .source
                    .device_id()
                    .and_then(|dev_id| self.arbiter.active_lease(dev_id));
                let health = if include_health {
                    Some(run_host_diagnostics())
                } else {
                    None
                };
                let mut obj = Map::new();
                let backend = if self.source.is_configured() {
                    "standalone"
                } else {
                    "none"
                };
                obj.insert("backend".to_string(), json!(backend));
                if !self.source.is_configured() {
                    obj.insert("note".to_string(), json!(NO_DEVICE_ERROR));
                }
                obj.insert("safetyMode".to_string(), json!(self.safety_mode));
                obj.insert("realRfTxAllowed".to_string(), json!(false));
                obj.insert("ituRegion".to_string(), json!(self.region));
                obj.insert(
                    "deviceConfigured".to_string(),
                    json!(self.source.is_configured()),
                );
                obj.insert("device".to_string(), json!(self.source.uri_label()));
                obj.insert("simulated".to_string(), json!(self.source.is_simulated()));
                obj.insert("centerFreqHz".to_string(), json!(self.center_freq_hz));
                obj.insert("sampleRateHz".to_string(), json!(self.sample_rate_hz));
                obj.insert("mode".to_string(), json!(self.mode));
                obj.insert("bandwidthHz".to_string(), json!(self.bandwidth_hz));
                obj.insert("devices".to_string(), json!(devices));
                obj.insert("activeLease".to_string(), json!(active_lease));
                obj.insert("attachedSession".to_string(), json!(self.attached_session));
                obj.insert(
                    "sessionPath".to_string(),
                    json!(self.session_path.display().to_string()),
                );
                obj.insert("health".to_string(), json!(health));
                if self.source.is_simulated() {
                    obj.insert("warning".to_string(), json!(SIMULATED_WARNING));
                }
                (Value::Object(obj), false)
            }
            "rf_survey_band" => match self.handle_survey_band(&args) {
                Ok(payload) => (payload, false),
                Err(err) => (json!({ "error": err }), true),
            },
            "rf_identify_signal" => match self.handle_identify_signal(&args) {
                Ok(payload) => (payload, false),
                Err(err) => (json!({ "error": err }), true),
            },
            "rf_decode" => self.handle_decode(&args),
            "rf_listen" => self.handle_listen(&args),
            "rf_satellite" => {
                let action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("predict");
                if action == "capture" {
                    not_implemented(
                        "rf_satellite capture",
                        "nothing is received or recorded",
                        &json!({ "action": "capture", "satellite": args.get("satellite") }),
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
                    match predict_for(&args, min_el) {
                        Ok(payload) => (payload, false),
                        Err(err) => (json!({ "action": "predict", "error": err }), true),
                    }
                }
            }
            "rf_job_status" | "rf_job_cancel" => {
                let job_id = args.get("jobId").and_then(Value::as_str).unwrap_or("");
                (
                    json!({
                        "error": format!("unknown jobId: {job_id}"),
                        "note": "no MCP tool starts background jobs in this version",
                    }),
                    true,
                )
            }
            "rf_tune" => self.handle_tune(&args),
            "rf_vfo" => match args.get("action").and_then(Value::as_str) {
                None | Some("list") => match self.source.device_id() {
                    Some(dev_id) => {
                        let mut obj = Map::new();
                        obj.insert("action".to_string(), json!("list"));
                        obj.insert("slices".to_string(), json!(self.arbiter.slices(dev_id)));
                        self.attach_source_meta(&mut obj);
                        (Value::Object(obj), false)
                    }
                    None => (json!({ "error": NO_DEVICE_ERROR }), true),
                },
                Some(action) => not_implemented(
                    "rf_vfo",
                    "only action 'list' exists; no slice was changed",
                    &json!({ "action": action }),
                ),
            },
            "rf_record_replay" => not_implemented(
                "rf_record_replay",
                "nothing was recorded or replayed; it works through a running `cq-sentinel serve`",
                &json!({ "action": args.get("action") }),
            ),
            "rf_sentinel" => not_implemented(
                "rf_sentinel",
                "nothing was changed; it works through a running `cq-sentinel serve`",
                &json!({ "action": args.get("action") }),
            ),
            "rf_panel" => {
                let ws_url = args
                    .get("wsUrl")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| self.server_url.as_ref().map(Endpoint::url))
                    .or_else(|| load_session_info(&self.session_path).map(|s| s.ws_url))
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
                            "loopbackTxImplemented": false,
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
                    (McpSafetyMode::LoopbackTx, "arm" | "disarm" | "send_cw") => not_implemented(
                        "rf_tx_loopback",
                        "nothing was armed or sent, not even in loopback",
                        &json!({
                            "action": action,
                            "backend": "loopback",
                            "realRfTxAllowed": false,
                        }),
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

/// The command-line settings of `cq-sentinel mcp`, whatever the transport.
pub struct McpOptions<'a> {
    pub allow_loopback_tx: bool,
    pub session_path: Option<PathBuf>,
    pub server_url: Option<&'a str>,
    pub device: Option<&'a str>,
    pub sample_rate_hz: u32,
}

/// Build the server that a transport runs.
pub fn open_server(options: McpOptions) -> Result<McpServer, String> {
    let safety = if options.allow_loopback_tx {
        McpSafetyMode::LoopbackTx
    } else {
        McpSafetyMode::RxOnly
    };
    let url = options.server_url.map(Endpoint::parse).transpose()?;
    let token = access::token_from_env()?;
    // No dongle is looked for here: without --device the receiver belongs to `serve`.
    let mut server = McpServer::with_device(
        safety,
        options.session_path,
        options.device,
        options.sample_rate_hz,
    )?;
    server.server_url = url;
    server.token = token;
    if let (Some(_), Some(session)) = (options.device, &server.attached_session) {
        eprintln!(
            "cq-sentinel mcp: standalone on --device; the running daemon at {} is not used",
            session.ws_url
        );
    }
    Ok(server)
}

/// Run the stdio JSON-RPC 2.0 MCP server loop until EOF.
pub fn run_mcp_stdio(options: McpOptions) -> ExitCode {
    let mut server = match open_server(options) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("cq-sentinel mcp: {err}");
            return ExitCode::FAILURE;
        }
    };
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
    use crate::cli_ops::sample_tle_at;

    fn sim_server(safety: McpSafetyMode) -> McpServer {
        McpServer::with_device(safety, None, Some("sim"), DEFAULT_SAMPLE_RATE_HZ)
            .expect("sim server")
    }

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

        assert!(server.handle_line("").is_none());
        assert!(server.handle_line("   \t  ").is_none());
        assert!(server
            .handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .is_none());

        let parse_err = call_line(&mut server, "{not valid json");
        assert_eq!(parse_err["id"], Value::Null);
        assert_eq!(parse_err["error"]["code"], -32700);

        for non_obj in ["[]", "42", "\"hello\"", "null"] {
            let err = call_line(&mut server, non_obj);
            assert_eq!(err["id"], Value::Null);
            assert_eq!(err["error"]["code"], -32600, "for input {non_obj}");
        }

        let missing_method = call_line(&mut server, r#"{"jsonrpc":"2.0","id":7}"#);
        assert_eq!(missing_method["id"], 7);
        assert_eq!(missing_method["error"]["code"], -32600);

        let non_str_method = call_line(&mut server, r#"{"jsonrpc":"2.0","id":8,"method":123}"#);
        assert_eq!(non_str_method["id"], 8);
        assert_eq!(non_str_method["error"]["code"], -32600);

        let unknown_method = call_line(
            &mut server,
            r#"{"jsonrpc":"2.0","id":9,"method":"no/suchMethod"}"#,
        );
        assert_eq!(unknown_method["id"], 9);
        assert_eq!(unknown_method["error"]["code"], -32601);

        let missing_res = call_line(
            &mut server,
            r#"{"jsonrpc":"2.0","id":10,"method":"resources/read","params":{"uri":"ui://missing"}}"#,
        );
        assert_eq!(missing_res["id"], 10);
        assert_eq!(missing_res["error"]["code"], -32002);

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
    fn no_device_never_silently_uses_simulator() {
        let mut server = McpServer::new(McpSafetyMode::RxOnly, None);

        let (_, status, is_err) = call_tool(&mut server, 1, "rf_status_and_hardware", &json!({}));
        assert!(!is_err);
        assert_eq!(status["deviceConfigured"], false);
        assert_eq!(status["simulated"], false);
        assert_eq!(status["devices"], json!([]));

        for (tool, args) in [
            (
                "rf_survey_band",
                json!({ "startHz": 144_000_000.0, "endHz": 146_000_000.0 }),
            ),
            ("rf_identify_signal", json!({ "freqHz": 145_775_000.0 })),
            ("rf_decode", json!({ "protocol": "aprs" })),
            (
                "rf_listen",
                json!({ "freqHz": 145_775_000.0, "mode": "nfm" }),
            ),
            ("rf_tune", json!({ "freqHz": 145_775_000.0 })),
            ("rf_vfo", json!({ "action": "list" })),
        ] {
            let (_, payload, is_err) = call_tool(&mut server, 2, tool, &args);
            assert!(is_err, "{tool} must error without --device: {payload}");
            assert!(
                payload["error"].as_str().unwrap_or("").contains("--device"),
                "{tool}: {payload}"
            );
        }

        // Invalid device URIs fail immediately.
        assert!(McpServer::with_device(
            McpSafetyMode::RxOnly,
            None,
            Some("bad://host"),
            DEFAULT_SAMPLE_RATE_HZ
        )
        .is_err());
        assert!(McpServer::with_device(
            McpSafetyMode::RxOnly,
            None,
            Some("sigmf:///nonexistent-file-for-cq-test.sigmf-meta"),
            DEFAULT_SAMPLE_RATE_HZ
        )
        .is_err());
    }

    #[test]
    fn handle_tool_call_rejects_unknown_tools_and_invalid_or_missing_arguments() {
        let mut server = sim_server(McpSafetyMode::RxOnly);

        let no_params = call_line(
            &mut server,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call"}"#,
        );
        assert_eq!(no_params["result"]["isError"], true);
        let no_params_text = no_params["result"]["content"][0]["text"]
            .as_str()
            .expect("text");
        assert!(no_params_text.contains("unknown tool"));

        let (_, unknown_payload, is_err) = call_tool(&mut server, 2, "rf_nonexistent", &json!({}));
        assert!(is_err);
        assert!(unknown_payload["error"]
            .as_str()
            .unwrap_or("")
            .contains("unknown tool"));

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

        let (_sat_resp, sat_payload, is_err) = call_tool(
            &mut server,
            3,
            "rf_satellite",
            &json!({
                "action": "predict",
                "minElevationDeg": 0.0,
                "latDeg": 40.0,
                "lonDeg": -3.7,
                "tle": meteor_tle_at(now_unix_s()),
            }),
        );
        assert!(!is_err);
        assert_eq!(sat_payload["action"], "predict");
        assert_ne!(sat_payload["passes"], json!([]));
    }

    #[test]
    fn unsupported_tools_and_options_say_not_implemented() {
        let mut server = sim_server(McpSafetyMode::LoopbackTx);
        for (tool, args) in [
            (
                "rf_listen",
                json!({ "freqHz": 145_775_000.0, "mode": "nfm", "format": "opus" }),
            ),
            (
                "rf_satellite",
                json!({ "action": "capture", "satellite": "NOAA 19" }),
            ),
            ("rf_record_replay", json!({ "action": "sigmf_start" })),
            ("rf_record_replay", json!({})),
            ("rf_sentinel", json!({ "action": "start" })),
            ("rf_sentinel", json!({})),
            ("rf_vfo", json!({ "action": "create" })),
            ("rf_tx_loopback", json!({ "action": "arm" })),
            (
                "rf_tx_loopback",
                json!({ "action": "send_cw", "text": "CQ" }),
            ),
            ("rf_tx_loopback", json!({ "action": "disarm" })),
        ] {
            let (_, payload, is_err) = call_tool(&mut server, 1, tool, &args);
            assert!(is_err, "{tool} {args} must be an error: {payload}");
            assert_eq!(payload["implemented"], false, "{tool} {args}");
            let error = payload["error"].as_str().unwrap_or("");
            assert!(
                error.starts_with("not implemented"),
                "{tool} {args}: {error}"
            );
            for fabricated in ["snrDb", "jobId", "events", "status", "running", "async"] {
                assert!(payload.get(fabricated).is_none(), "{tool}: {fabricated}");
            }
        }
    }

    /// The sample orbit under the catalogue number and name of Meteor-M N2-3.
    fn meteor_tle_at(epoch_unix_s: f64) -> String {
        let sample = sample_tle_at(epoch_unix_s);
        let lines = sample.lines().skip(1).map(|line| {
            let body = line[..68].replacen("33591", "57166", 1);
            let sum: u32 = body
                .chars()
                .map(|c| c.to_digit(10).unwrap_or(u32::from(c == '-')))
                .sum();
            format!("{body}{}", sum % 10)
        });
        std::iter::once("METEOR-M2 3".to_string())
            .chain(lines)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn satellite_prediction_honours_the_requested_satellite_and_location() {
        let mut server = McpServer::new(McpSafetyMode::RxOnly, None);
        let mut predict = |mut args: Value, at: Option<(f64, f64)>| {
            args["action"] = json!("predict");
            if let Some((lat, lon)) = at {
                args["latDeg"] = json!(lat);
                args["lonDeg"] = json!(lon);
            }
            call_tool(&mut server, 1, "rf_satellite", &args)
        };
        let here = Some((40.0, -3.7));
        let fresh = meteor_tle_at(now_unix_s());
        let error = |payload: &Value| payload["error"].as_str().unwrap_or("").to_string();

        for at in [None, Some((40.0, f64::NAN))] {
            let (_, payload, is_err) = predict(json!({ "tle": fresh }), at);
            assert!(is_err);
            assert!(error(&payload).contains("latDeg and lonDeg"), "{payload}");
        }

        let (_, payload, is_err) = predict(json!({ "satellite": "METEOR-M2 3" }), here);
        assert!(is_err);
        assert!(error(&payload).contains("METEOR-M2 3"), "{payload}");

        let (_, payload, is_err) = predict(json!({ "satellite": "NOAA 19", "tle": fresh }), here);
        assert!(is_err, "{payload}");

        let (_, payload, is_err) = predict(json!({ "tle": sample_tle_at(now_unix_s()) }), here);
        assert!(is_err);
        assert!(error(&payload).contains("Meteor-M N2-4"), "{payload}");

        let stale = meteor_tle_at(now_unix_s() - 60.0 * 86_400.0);
        let (_, payload, is_err) = predict(json!({ "tle": stale }), here);
        assert!(is_err);
        assert!(error(&payload).contains("epoch"), "{payload}");

        let before = now_unix_s();
        for name in ["meteor-m2 3", "Meteor-M N2-3", "57166"] {
            let (_, payload, is_err) = predict(
                json!({ "satellite": name, "tle": fresh, "minElevationDeg": 0.0 }),
                here,
            );
            assert!(!is_err, "{payload}");
            assert_eq!(payload["noradId"], 57_166);
            assert_eq!(payload["observer"]["lat_deg"], 40.0);
            let passes = payload["passes"].as_array().expect("passes");
            assert_ne!(passes, &[] as &[Value]);
            for pass in passes {
                assert_eq!(pass["downlink_freq_hz"], 137_900_000.0, "{pass}");
                let los = pass["los_unix_s"].as_f64().expect("los_unix_s");
                assert!(
                    los >= before - 1.0 && los <= before + 25.0 * 3_600.0,
                    "{pass}"
                );
            }
        }
    }

    #[test]
    fn simulator_results_are_labelled_and_multi_hop_survey_works() {
        let mut server = sim_server(McpSafetyMode::RxOnly);
        for (tool, args) in [
            ("rf_identify_signal", json!({ "freqHz": 145_775_000.0 })),
            (
                "rf_survey_band",
                json!({ "startHz": 144e6, "endHz": 146e6 }),
            ),
            (
                "rf_decode",
                json!({ "protocol": "aprs", "durationMs": 200 }),
            ),
        ] {
            let (_, payload, is_err) = call_tool(&mut server, 1, tool, &args);
            assert!(!is_err, "{tool}: {payload}");
            assert_eq!(payload["simulated"], true, "{tool}");
            let warning = payload["warning"].as_str().unwrap_or("");
            assert!(warning.contains("SIMULATED"), "{tool}: {payload}");
        }

        // Multi-hop survey covers 88..108 MHz across >1 hop cleanly.
        let fm_band = json!({ "startHz": 88e6, "endHz": 108e6 });
        let (_, payload, is_err) = call_tool(&mut server, 2, "rf_survey_band", &fm_band);
        assert!(!is_err, "{payload}");
        assert!(payload["hops"].as_u64().unwrap_or(0) > 1, "{payload}");
        assert_eq!(payload["simulated"], true);

        // Excessively wide range hits the MCP hop limit honestly.
        let huge = json!({ "startHz": 1e6, "endHz": 500e6 });
        let (_, payload, is_err) = call_tool(&mut server, 3, "rf_survey_band", &huge);
        assert!(is_err, "{payload}");
        assert!(payload["error"].as_str().unwrap_or("").contains("hops"));

        let (_, tuned, is_err) =
            call_tool(&mut server, 4, "rf_tune", &json!({ "freqHz": 7_074_000.0 }));
        assert!(!is_err);
        assert_eq!(tuned["hardwareTuned"], false);
        assert_eq!(tuned["simulated"], true);

        // rf_listen writes a real WAV file with measured SNR.
        let (_, listen, is_err) = call_tool(
            &mut server,
            5,
            "rf_listen",
            &json!({ "freqHz": 145_775_000.0, "mode": "nfm", "durationSec": 0.5 }),
        );
        assert!(!is_err, "{listen}");
        assert_eq!(listen["simulated"], true);
        let wav_path = listen["wavPath"].as_str().expect("wavPath");
        let meta = fs::metadata(wav_path).expect("wav clip must exist on disk");
        assert!(meta.len() > 44, "wav clip must contain PCM samples");
        assert!(listen["audioFrames"].as_u64().unwrap_or(0) > 0);
        assert!(listen["snrDb"].as_f64().is_some_and(f64::is_finite));
        let _ = fs::remove_file(wav_path);
    }

    #[test]
    fn tx_safety_blocks_real_rf_in_both_rx_only_and_loopback_modes() {
        let mut rx_only = sim_server(McpSafetyMode::RxOnly);

        let (_, hw_status, is_err) =
            call_tool(&mut rx_only, 1, "rf_status_and_hardware", &json!({}));
        assert!(!is_err);
        assert_eq!(hw_status["realRfTxAllowed"], false);
        assert_eq!(hw_status["safetyMode"], "rx_only");
        for dev in hw_status["devices"].as_array().expect("devices") {
            assert_eq!(dev["canTx"], false);
        }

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

        let mut loopback = sim_server(McpSafetyMode::LoopbackTx);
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
            assert!(is_err, "loopback action {action} does nothing yet");
            assert_eq!(payload["implemented"], false);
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
        let mut server = sim_server(McpSafetyMode::RxOnly);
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
        let mut server = sim_server(McpSafetyMode::RxOnly);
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
        let mut server = sim_server(McpSafetyMode::RxOnly);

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
            spectrum_fps: None,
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

        assert!(load_session_info(&dir.join("missing.json")).is_none());
        assert!(load_session_info(&dir).is_none());

        let path = dir.join("session.json");

        for bad_bytes in [
            b"".as_slice(),
            b"   \n\t  ".as_slice(),
            br#"{"version":"0.1","pid":"#.as_slice(),
            &[0xff, 0xfe, 0xfd],
        ] {
            fs::write(&path, bad_bytes).expect("write bad bytes");
            assert!(load_session_info(&path).is_none());
        }

        fs::write(&path, vec![b' '; MAX_SESSION_FILE_BYTES + 1]).expect("write oversized");
        assert!(load_session_info(&path).is_none());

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
            assert!(load_session_info(&path).is_none());
        }

        #[cfg(target_os = "linux")]
        {
            let stale = sample_session_info(u32::MAX);
            fs::write(&path, serde_json::to_string(&stale).expect("serialize"))
                .expect("write stale");
            assert!(load_session_info(&path).is_none());
        }

        let valid = sample_session_info(live_pid);
        fs::write(&path, serde_json::to_string(&valid).expect("serialize")).expect("write valid");
        assert_eq!(load_session_info(&path), Some(valid));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_server_falls_back_gracefully_on_corrupted_or_stale_session() {
        let dir = temp_session_dir("fallback");
        let path = dir.join("session.json");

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
        let (_, panel, is_err) = call_tool(&mut corrupt_server, 4, "rf_panel", &json!({}));
        assert!(!is_err);
        assert_eq!(panel["wsUrl"], "ws://127.0.0.1:5259");

        let mut valid = sample_session_info(std::process::id());
        valid.ws_url = "ws://127.0.0.1:6123".to_string();
        valid.ws_port = 6123;
        fs::write(&path, serde_json::to_string(&valid).expect("serialize")).expect("write valid");
        let mut attached_server = McpServer::new(McpSafetyMode::RxOnly, Some(path));
        let init_ok = call_line(
            &mut attached_server,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
        );
        // Nothing listens there, so nothing is attached, and the RF tools say why.
        assert_eq!(init_ok["result"]["serverInfo"]["attached"], false);
        assert!(init_ok["result"]["serverInfo"]["daemonError"].is_string());
        let (_, down, is_err) = call_tool(
            &mut attached_server,
            3,
            "rf_status_and_hardware",
            &json!({}),
        );
        assert!(is_err, "{down}");
        assert!(down["error"].as_str().is_some_and(|e| e.contains("6123")));
        let (_, panel_ok, is_err) = call_tool(&mut attached_server, 2, "rf_panel", &json!({}));
        assert!(!is_err);
        assert_eq!(panel_ok["wsUrl"], "ws://127.0.0.1:6123");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_rejects_invalid_and_extreme_frequency_span_and_angle_params() {
        let mut server = sim_server(McpSafetyMode::RxOnly);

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

        for tool in ["rf_identify_signal", "rf_listen", "rf_tune"] {
            for bad_freq in [json!(-100.0), json!(1e300), json!("bad")] {
                let (_, _, is_err) =
                    call_tool(&mut server, 2, tool, &json!({ "freqHz": bad_freq }));
                assert!(is_err, "expected error for {tool} freqHz={bad_freq}");
            }
        }

        for bad_bw in [json!(0.0), json!(-500.0), json!(1e12), json!("wide")] {
            let (_, _, is_err) =
                call_tool(&mut server, 3, "rf_tune", &json!({ "bandwidthHz": bad_bw }));
            assert!(is_err, "expected error for rf_tune bandwidthHz={bad_bw}");
        }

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
        input.extend_from_slice(&[0xff, 0xfe, b'\n']);
        input.extend(std::iter::repeat_n(b'a', MAX_MCP_LINE_BYTES + 64));
        input.push(b'\n');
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
