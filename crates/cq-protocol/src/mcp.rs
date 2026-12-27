//! Curated MCP tool schemas, async job lifecycle types, and ~4 KB response budgeting.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Maximum serialized MCP tool response size (~4 KB) to protect agent token budgets.
pub const MCP_RESPONSE_BUDGET_BYTES: usize = 4096;

/// MCP App UI resource URI for the interactive `CQ Studio` panel.
pub const UI_PANEL_URI: &str = "ui://cq-studio/panel";

/// MCP App UI MIME type.
pub const UI_PANEL_MIME: &str = "text/html;profile=mcp-app";

/// Safety boundary enforced on the native MCP server.
///
/// Defaults strictly to [`Self::RxOnly`]: real RF transmission can never be triggered
/// by an LLM or untrusted decoded RF payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpSafetyMode {
    #[default]
    RxOnly,
    LoopbackTx,
}

/// Opaque identifier for long-running async MCP jobs (>5 s) so stdio never times out.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct JobId(pub String);

impl JobId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Execution state of an async MCP job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
    Completed,
    Cancelled,
    Failed,
}

/// Status snapshot returned by `rf_job_status` / `rf_job_cancel`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobStatus {
    pub job_id: JobId,
    pub state: JobState,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// MCP tool definition compatible with `tools/list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

/// MCP resource definition compatible with `resources/list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpResourceDefinition {
    pub uri: String,
    pub name: String,
    pub description: String,
    pub mime_type: String,
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

/// Returns the curated MCP resource catalog (`ui://cq-studio/panel`).
pub fn curated_mcp_resources() -> Vec<McpResourceDefinition> {
    vec![McpResourceDefinition {
        uri: UI_PANEL_URI.to_string(),
        name: "CQ Studio Live Control Panel".to_string(),
        description: "Compact interactive spectrum/waterfall, tuning/gain controls, decoder toggles, and decoded target plot.".to_string(),
        mime_type: UI_PANEL_MIME.to_string(),
        meta: Some(json!({
            "ui": {
                "csp": { "resourceDomains": [], "connectDomains": [] },
                "prefersBorder": true
            }
        })),
    }]
}

/// Returns the curated CQ MCP tool schemas.
#[allow(clippy::too_many_lines)]
pub fn curated_mcp_tools() -> Vec<McpToolDefinition> {
    vec![
        McpToolDefinition {
            name: "rf_status_and_hardware".to_string(),
            description: "Report the receiver: from the running `cq-sentinel serve` daemon, its frequency, mode, running state, decoders and live counters; with --device, that standalone backend. Also safety mode, ITU region and optional host USB/driver health. See rf_history for what was heard before now.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "includeHealth": { "type": "boolean", "description": "Include detailed USB/driver health checks." }
                }
            }),
            meta: None,
        },
        McpToolDefinition {
            name: "rf_history".to_string(),
            description: "What the running `cq-sentinel serve` daemon heard recently (up to 24 h): decoded messages, detected signals (frequency, strength, start, duration) and the last picture's details, newest first. `monitored` lists the only frequency ranges received in the period and `monitoredDecoders` the only channels decoded: silence anywhere else is unknown, not quiet. Needs serve.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "sinceMinutes": { "type": "number", "exclusiveMinimum": 0, "maximum": 1440, "description": "How far back to look (default 60)." },
                    "startHz": { "type": "number", "description": "With endHz: also say when each part of this range was looked at, and list only its signals." },
                    "endHz": { "type": "number" },
                    "kind": { "type": "string", "enum": ["messages", "signals", "pictures", "coverage"], "description": "Only this list (default: messages, signals and picture)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 20, "description": "Entries per list (default 8)." }
                }
            }),
            meta: None,
        },
        McpToolDefinition {
            name: "rf_survey_band".to_string(),
            description: "Sweep a frequency range on the configured --device (multi-hop on live/sim, single capture window on SigMF), estimate noise floor, and return top-K peaks with bandplan labels and deterministic Auto-ID. Through the serve daemon it covers one window (at most 80% of the sample rate) per call and retunes only if the range is outside the current one, refusing while something is decoding or recording; needs mcp on serve's machine.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "startHz": { "type": "number", "description": "Range start frequency in Hz." },
                    "endHz": { "type": "number", "description": "Range end frequency in Hz." },
                    "topK": { "type": "integer", "minimum": 1, "maximum": 20, "description": "Max peaks to return (default 8)." },
                    "region": { "description": "Optional ITU region override (1/2/3 or itu-r1-es/itu-r2-us/itu-r3-jp)." }
                },
                "required": ["startHz", "endHz"]
            }),
            meta: None,
        },
        McpToolDefinition {
            name: "rf_identify_signal".to_string(),
            description: "Measure OBW, PAPR, spectral flatness, envelope/carrier/FSK features, SNR, and run deterministic Auto-ID with candidate decoder suggestions of the receiver centred on freqHz. The whole captured window is analysed, so the strongest signal wins: centerOffsetHz says where it is, which may not be freqHz. Through the serve daemon it retunes there and back if needed (refused while something is decoding or recording) and needs mcp on serve's machine.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "freqHz": { "type": "number", "description": "Target frequency in Hz." },
                    "dwellMs": { "type": "integer", "minimum": 200, "maximum": 10000, "description": "Observation window in ms." },
                    "region": { "description": "Optional ITU region override (1/2/3 or itu-r1-es/itu-r2-us/itu-r3-jp)." }
                },
                "required": ["freqHz"]
            }),
            meta: None,
        },
        McpToolDefinition {
            name: "rf_decode".to_string(),
            description: "Listen for a window and return deduplicated frames (<=4 KB). Through the serve daemon it uses the daemon's decoder (enabled for the window if nobody else had) within the captured spectrum, and does not retune; with --device it decodes that backend. Only what arrives during the window is reported. meteor-lrpt is not yet working.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "protocol": { "type": "string", "description": "Decoder id (adsb, ais, aprs, acars, cw, dmr, lora, pocsag, vor, ft8, ft4, noaa-apt; meteor-lrpt returns not implemented)." },
                    "freqHz": { "type": "number", "description": "Optional override frequency in Hz (omitting tunes standard protocol freq, or both AIS channels)." },
                    "durationMs": { "type": "integer", "minimum": 200, "maximum": 30000, "description": "Listen window in ms (default 2000 for streaming, 15000 for ft8/ft4; SigMF reads full file unless capped)." }
                },
                "required": ["protocol"]
            }),
            meta: None,
        },
        McpToolDefinition {
            name: "rf_listen".to_string(),
            description: "Demodulate a frequency on the configured --device to a local 48 kHz mono PCM16 WAV clip with measured in-channel power, noise floor, SNR, audio RMS/peak, and NFM CTCSS. Only WAV is implemented (no Opus or RDS). Through the serve daemon the clip is its demodulated audio, saved in its data directory, without CTCSS; the receiver (which an open Studio shows) moves to freqHz for that long and is then put back.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "freqHz": { "type": "number", "description": "Target frequency in Hz." },
                    "mode": { "type": "string", "enum": ["wfm", "wfm_us", "nfm", "am", "sam", "usb", "lsb", "cw"] },
                    "durationSec": { "type": "number", "minimum": 0.5, "maximum": 60.0 },
                    "format": { "type": "string", "enum": ["wav"], "description": "Output clip format (only 'wav' is implemented)." }
                },
                "required": ["freqHz"]
            }),
            meta: None,
        },
        McpToolDefinition {
            name: "rf_satellite".to_string(),
            description: "Compute SGP4 pass predictions for Meteor-M N2-3 (57166) or N2-4 (59051), 137.9 MHz, from caller-supplied TLE elements (current within 14 days) and location. action='capture' is not yet implemented over MCP.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["predict", "capture"] },
                    "satellite": { "type": "string", "description": "Satellite name or NORAD ID to select from tle (e.g. METEOR-M2 3, 59051)." },
                    "tle": { "type": "string", "description": "Required for predict: two- or three-line TLE text (this server does not download or store TLEs)." },
                    "latDeg": { "type": "number", "minimum": -90, "maximum": 90, "description": "Observer latitude in degrees. Required for predict." },
                    "lonDeg": { "type": "number", "minimum": -180, "maximum": 180, "description": "Observer longitude in degrees. Required for predict." },
                    "altM": { "type": "number", "minimum": -9000, "maximum": 9000, "description": "Observer altitude in meters (default 0)." },
                    "minElevationDeg": { "type": "number", "minimum": 0, "maximum": 90, "description": "Minimum pass elevation in degrees (default 10)." }
                },
                "required": ["action"]
            }),
            meta: None,
        },
        McpToolDefinition {
            name: "rf_job_status".to_string(),
            description: "Poll status of an async RF job. Note: no MCP tool currently launches background jobs, so unknown jobId errors are returned.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "jobId": { "type": "string", "description": "Async job identifier." }
                },
                "required": ["jobId"]
            }),
            meta: None,
        },
        McpToolDefinition {
            name: "rf_job_cancel".to_string(),
            description: "Cancel a running async RF job. Note: no MCP tool currently launches background jobs, so unknown jobId errors are returned.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "jobId": { "type": "string", "description": "Async job identifier to cancel." }
                },
                "required": ["jobId"]
            }),
            meta: None,
        },
        McpToolDefinition {
            name: "rf_tune".to_string(),
            description: "Tune, and set mode and bandwidth; through the serve daemon also squelch and gain. Through the daemon this changes the shared receiver (every client, including an open Studio, sees it) and puts the selected VFO on freqHz. With --device it tunes that backend. SigMF recordings cannot be retuned outside their passband. Receive only.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "freqHz": { "type": "number", "description": "Target frequency in Hz." },
                    "mode": { "type": "string", "enum": ["wfm", "wfm_us", "nfm", "am", "sam", "usb", "lsb", "cw", "raw"] },
                    "bandwidthHz": { "type": "number", "description": "Channel filter bandwidth in Hz." },
                    "vfo": { "type": "string", "description": "Optional VFO slice name." },
                    "squelch": { "type": "boolean", "description": "Squelch on or off (daemon only)." },
                    "squelchDb": { "type": "number", "minimum": -160, "maximum": 0, "description": "Squelch threshold in dBFS (daemon only)." },
                    "gainDb": { "type": "number", "minimum": 0, "maximum": 60, "description": "Manual RF gain; turns AGC off (daemon only)." },
                    "agc": { "type": "boolean", "description": "Automatic gain (daemon only)." }
                }
            }),
            meta: None,
        },
        McpToolDefinition {
            name: "rf_vfo".to_string(),
            description: "List the VFOs of the serve daemon, or the DeviceArbiter slices of --device (action='list'). Slice creation/selection/update/removal are not yet implemented over MCP.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "select", "update", "remove"] },
                    "name": { "type": "string" },
                    "offsetHz": { "type": "number" },
                    "bandwidthHz": { "type": "number" },
                    "mode": { "type": "string" }
                },
                "required": ["action"]
            }),
            meta: None,
        },
        McpToolDefinition {
            name: "rf_record_replay".to_string(),
            description: "The serve daemon's recordings (an open Studio shows that it is recording): status, list the files, start/stop IQ (SigMF) or audio (WAV), and the instant-replay buffer (replay_start, replay_dump the last seconds, replay_stop). Files stay in the daemon's data directory; nothing is deleted. Needs serve.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["status", "list", "sigmf_start", "sigmf_stop", "audio_start", "audio_stop", "replay_start", "replay_stop", "replay_dump"] },
                    "seconds": { "type": "integer", "minimum": 1, "maximum": 60, "description": "Replay buffer length (15-60 for replay_start), or how much of it to dump." }
                },
                "required": ["action"]
            }),
            meta: None,
        },
        McpToolDefinition {
            name: "rf_activity".to_string(),
            description: "What the receiver is on, as CQ Studio shows it: \"radio\" or a decoder. action 'get' also returns that activity's recent messages. action 'set' switches it (stopping other decoders and tuning to the decoder's channel, or back to radio), which an open Studio follows. Needs serve.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["get", "set"] },
                    "activity": { "type": "string", "enum": ["radio", "adsb", "ais", "aprs", "meteor-lrpt", "acars", "pocsag", "vor", "lora", "dmr", "ft8", "ft4", "cw"] },
                    "freqHz": { "type": "number", "description": "Channel to decode instead of the service's own." },
                    "sinceMinutes": { "type": "number", "exclusiveMinimum": 0, "maximum": 1440, "description": "How far back the messages go (default 10)." }
                }
            }),
            meta: None,
        },
        McpToolDefinition {
            name: "rf_picture".to_string(),
            description: "The last picture the serve daemon received (weather satellite), as a PNG image with its time, shrunk to fit. Needs serve.".to_string(),
            input_schema: json!({ "type": "object", "properties": {} }),
            meta: None,
        },
        McpToolDefinition {
            name: "rf_sentinel".to_string(),
            description: "Watch with the serve daemon's one receiver. 'sweep' hops across startHz..endHz (each part is only listened to part of the time, so short transmissions can be missed); 'window' stays on about 2 MHz and catches every signal in it; 'stop' ends a sweep and restores the previous tuning; 'status' says what was looked at and when, what was not, and the signals. Nothing is scheduled: you decide when to move. Refused while decoding or recording. A part not looked at is unknown, not quiet. Needs serve; receive only.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["status", "sweep", "window", "stop"] },
                    "startHz": { "type": "number", "description": "Range for sweep, window (at most 2 MHz) or status." },
                    "endHz": { "type": "number" },
                    "centerHz": { "type": "number", "description": "window: centre, instead of a range." },
                    "dwellMs": { "type": "integer", "minimum": 500, "maximum": 60000, "description": "sweep: time on each window (default 1000)." },
                    "sinceMinutes": { "type": "number", "exclusiveMinimum": 0, "maximum": 1440, "description": "status: how far back (default: since the sweep started, else 60)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 20, "description": "status: signals listed (default 8)." }
                },
                "required": ["action"]
            }),
            meta: None,
        },
        McpToolDefinition {
            name: "rf_panel".to_string(),
            description: "Return the CQ Studio MCP App panel resource URI and connected cq-sentinel serve WebSocket URL.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "wsUrl": { "type": "string", "description": "Optional WebSocket URL for CQ Studio / cq-sentinel." }
                }
            }),
            meta: Some(json!({
                "ui": { "resourceUri": UI_PANEL_URI }
            })),
        },
        McpToolDefinition {
            name: "rf_tx_loopback".to_string(),
            description: "Safety-gated TX status only: real RF TX is always blocked over MCP by TxSafetyInterlock. Loopback TX actions (arm/disarm/send_cw) are not yet implemented.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["status", "arm", "disarm", "send_cw"] },
                    "text": { "type": "string", "description": "CW text for loopback send_cw." }
                },
                "required": ["action"]
            }),
            meta: None,
        },
    ]
}

/// Result of applying [`enforce_response_budget`] to a JSON payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetedJson {
    pub text: String,
    pub truncated: bool,
}

/// Serialize `value` as compact JSON strictly within `max_bytes` (~4 KB default).
///
/// If the serialized payload exceeds `max_bytes`, arrays are progressively trimmed
/// and long strings shortened while attaching `"truncated": true` when possible.
pub fn enforce_response_budget(value: &Value, max_bytes: usize) -> BudgetedJson {
    if let Ok(compact) = serde_json::to_string(value) {
        if compact.len() <= max_bytes {
            return BudgetedJson {
                text: compact,
                truncated: false,
            };
        }
    }

    let mut current = value.clone();
    for limit in [32usize, 16, 8, 4, 2, 1, 0] {
        shrink_arrays(&mut current, limit);
        mark_truncated(&mut current);
        if let Ok(compact) = serde_json::to_string(&current) {
            if compact.len() <= max_bytes {
                return BudgetedJson {
                    text: compact,
                    truncated: true,
                };
            }
        }
    }

    for str_limit in [256usize, 128, 64, 32] {
        shrink_strings(&mut current, str_limit);
        mark_truncated(&mut current);
        if let Ok(compact) = serde_json::to_string(&current) {
            if compact.len() <= max_bytes {
                return BudgetedJson {
                    text: compact,
                    truncated: true,
                };
            }
        }
    }

    let fallback = r#"{"truncated":true,"error":"response exceeded MCP byte budget"}"#;
    let compact_fallback = r#"{"truncated":true}"#;
    let text = if fallback.len() <= max_bytes {
        fallback.to_string()
    } else if compact_fallback.len() <= max_bytes {
        compact_fallback.to_string()
    } else {
        compact_fallback[..max_bytes].to_string()
    };
    BudgetedJson {
        text,
        truncated: true,
    }
}

fn shrink_arrays(val: &mut Value, max_items: usize) {
    match val {
        Value::Array(items) => {
            if items.len() > max_items {
                items.truncate(max_items);
            }
            for item in items.iter_mut() {
                shrink_arrays(item, max_items);
            }
        }
        Value::Object(map) => {
            for v in map.values_mut() {
                shrink_arrays(v, max_items);
            }
        }
        _ => {}
    }
}

fn shrink_strings(val: &mut Value, max_chars: usize) {
    match val {
        Value::String(s) => {
            if s.chars().count() > max_chars {
                let mut shortened: String = s.chars().take(max_chars).collect();
                shortened.push('…');
                *s = shortened;
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                shrink_strings(item, max_chars);
            }
        }
        Value::Object(map) => {
            for v in map.values_mut() {
                shrink_strings(v, max_chars);
            }
        }
        _ => {}
    }
}

fn mark_truncated(val: &mut Value) {
    if let Value::Object(map) = val {
        map.insert("truncated".to_string(), Value::Bool(true));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safety_mode_defaults_to_rx_only() {
        assert_eq!(McpSafetyMode::default(), McpSafetyMode::RxOnly);
    }

    #[test]
    fn curated_tools_contain_expected_surface() {
        let tools = curated_mcp_tools();
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        for expected in [
            "rf_status_and_hardware",
            "rf_survey_band",
            "rf_identify_signal",
            "rf_decode",
            "rf_listen",
            "rf_satellite",
            "rf_job_status",
            "rf_job_cancel",
            "rf_tune",
            "rf_vfo",
            "rf_record_replay",
            "rf_sentinel",
            "rf_panel",
            "rf_tx_loopback",
            "rf_history",
            "rf_activity",
            "rf_picture",
        ] {
            assert!(names.contains(&expected), "missing MCP tool {expected}");
        }
    }

    #[test]
    fn response_budget_truncates_oversized_payloads() {
        let big_rows: Vec<Value> = (0..120)
            .map(|i| json!({ "idx": i, "call": "EA4URE", "msg": "0123456789abcdef0123456789" }))
            .collect();
        let payload = json!({ "protocol": "aprs", "events": big_rows });
        let out = enforce_response_budget(&payload, MCP_RESPONSE_BUDGET_BYTES);
        assert!(out.truncated);
        assert!(out.text.len() <= MCP_RESPONSE_BUDGET_BYTES);
        let parsed: Value = serde_json::from_str(&out.text).expect("valid json");
        assert_eq!(parsed["truncated"], Value::Bool(true));
    }

    #[test]
    fn job_status_serializes_cleanly() {
        let status = JobStatus {
            job_id: JobId("sat-42".to_string()),
            state: JobState::Running,
            kind: "satellite_capture".to_string(),
            progress: Some(0.45),
            summary: Some("METEOR-M2 3 at 38 deg".to_string()),
            artifact_path: None,
            error: None,
        };
        let json = serde_json::to_string(&status).expect("serialize");
        let parsed: JobStatus = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, status);
    }

    #[test]
    fn curated_tool_and_resource_schemas_are_internally_consistent() {
        use std::collections::HashSet;

        let resources = curated_mcp_resources();
        assert_eq!(resources.len(), 1);
        assert_eq!(resources[0].uri, UI_PANEL_URI);
        assert_eq!(resources[0].mime_type, UI_PANEL_MIME);
        let csp = &resources[0].meta.as_ref().expect("meta")["ui"]["csp"];
        assert_eq!(csp["resourceDomains"], json!([]));
        assert_eq!(csp["connectDomains"], json!([]));

        let tools = curated_mcp_tools();
        let mut seen = HashSet::new();
        for tool in tools {
            assert!(
                seen.insert(tool.name.clone()),
                "duplicate tool name {}",
                tool.name
            );
            assert_eq!(tool.input_schema["type"], "object");
            let props = tool.input_schema["properties"]
                .as_object()
                .expect("properties object");
            if let Some(required) = tool.input_schema.get("required").and_then(Value::as_array) {
                for req in required {
                    let key = req.as_str().expect("required key string");
                    assert!(
                        props.contains_key(key),
                        "tool {} requires missing property {key}",
                        tool.name
                    );
                }
            }
            for (prop_name, spec) in props {
                if let (Some(min), Some(max)) = (
                    spec.get("minimum").and_then(Value::as_f64),
                    spec.get("maximum").and_then(Value::as_f64),
                ) {
                    assert!(
                        min.is_finite() && max.is_finite() && min <= max,
                        "tool {} prop {prop_name} invalid range {min}..={max}",
                        tool.name
                    );
                }
            }
        }
    }

    #[test]
    fn response_budget_handles_exact_utf8_and_tiny_limits() {
        // Exact boundary does not truncate.
        let exact = json!({"k": "value"});
        let exact_len = serde_json::to_string(&exact).unwrap().len();
        let fit = enforce_response_budget(&exact, exact_len);
        assert!(!fit.truncated);
        assert_eq!(fit.text.len(), exact_len);

        // One byte shorter triggers truncation and stays valid JSON.
        let tight = enforce_response_budget(&exact, exact_len.max(18));
        assert!(tight.text.len() <= exact_len.max(18));
        let _: Value = serde_json::from_str(&tight.text).expect("valid json");

        // Multi-byte UTF-8 long string shrinks without invalid UTF-8 slices.
        let unicode = json!({"msg": "📡日本語テスト".repeat(400)});
        let out_utf8 = enforce_response_budget(&unicode, 256);
        assert!(out_utf8.truncated);
        assert!(out_utf8.text.len() <= 256);
        let parsed_utf8: Value = serde_json::from_str(&out_utf8.text).expect("valid json");
        assert_eq!(parsed_utf8["truncated"], Value::Bool(true));

        // Unshrinkable wide object hits fallback and still obeys max_bytes.
        let mut wide = serde_json::Map::new();
        for i in 0..80 {
            wide.insert(format!("field_{i:03}"), json!(i));
        }
        let wide_val = Value::Object(wide);
        for limit in [0usize, 5, 18, 40, 61, 62, 128] {
            let out = enforce_response_budget(&wide_val, limit);
            assert!(out.truncated);
            assert!(
                out.text.len() <= limit,
                "limit {limit} got {}",
                out.text.len()
            );
            if limit >= 18 {
                let parsed: Value = serde_json::from_str(&out.text).expect("valid json");
                assert_eq!(parsed["truncated"], Value::Bool(true));
            }
        }
    }

    #[test]
    fn mcp_enums_and_job_status_reject_invalid_values() {
        for bad_mode in [r#""tx""#, r#""full_tx""#, r#""armed""#, r#""""#] {
            assert!(
                serde_json::from_str::<McpSafetyMode>(bad_mode).is_err(),
                "expected McpSafetyMode error for {bad_mode}"
            );
        }
        assert!(serde_json::from_str::<JobState>(r#""unknown""#).is_err());

        let nan_status = JobStatus {
            job_id: JobId("j1".to_string()),
            state: JobState::Running,
            kind: "scan".to_string(),
            progress: Some(f32::NAN),
            summary: None,
            artifact_path: None,
            error: None,
        };
        // serde_json emits `null` for non-finite floats (never invalid JSON `NaN`),
        // and strictly rejects literal `NaN`/`Infinity` tokens on deserialization.
        let encoded = serde_json::to_string(&nan_status).expect("valid RFC 8259 json");
        assert!(encoded.contains(r#""progress":null"#), "got {encoded}");
        let round_tripped: JobStatus = serde_json::from_str(&encoded).expect("valid round-trip");
        assert_eq!(round_tripped.progress, None);
        assert!(serde_json::from_str::<JobStatus>(
            r#"{"jobId":"j1","state":"running","kind":"scan","progress":NaN}"#
        )
        .is_err());
        assert!(serde_json::from_str::<JobStatus>(
            r#"{"jobId":"j1","state":"running","kind":"scan","progress":Infinity}"#
        )
        .is_err());
    }
}
