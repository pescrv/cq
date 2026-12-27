//! `cq-sentinel mcp` as a client of a running `cq-sentinel serve`: a minimal Bridge
//! WebSocket client, and the MCP tools answered from the daemon's own state.
//!
//! `serve` owns the receiver. Nothing here opens a device, and only the receive-side methods
//! in [`RX_METHODS`] are ever sent: none transmits. What was heard earlier comes from `serve`'s history.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cq_engine::LiveMode;
use cq_protocol::MCP_RESPONSE_BUDGET_BYTES;
use serde_json::{json, Map, Value};

use crate::access::{Token, SUBPROTOCOL, TOKEN_ENV_VAR};
use crate::frontend::format_utc;
use crate::ws::{compute_accept_key, MAX_FRAME_PAYLOAD_BYTES};

/// Every Bridge method this client may send. None transmits or selects another source.
const RX_METHODS: [&str; 22] = [
    "sweep.start",
    "sweep.stop",
    "sweep.status",
    "window.watch",
    "bridge.ping",
    "engine.getState",
    "tuner.setFrequency",
    "radio.setMode",
    "radio.setBandwidth",
    "vfo.setOffset",
    "decoders.setEnabled",
    "history.query",
    "history.picture",
    "radio.setSquelch",
    "source.setParams",
    "recorder.start",
    "recorder.stop",
    "sigmf.start",
    "sigmf.stop",
    "replay.configure",
    "replay.dumpLast",
    "recordings.list",
];

/// Connecting, and waiting for one answer.
const IO_TIMEOUT: Duration = Duration::from_secs(5);

/// The handshake is not a secret, so its key may be fixed.
const KEY: &str = "Y3Etc2VudGluZWwtbWNwIQ==";

/// Distinct decoded messages returned by one `rf_decode` call.
const MAX_FRAMES: usize = 20;

const HISTORY: &str = "rf_history has what was heard before; rf_decode reports only what \
                       arrives while it listens";

/// Where a daemon listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    host: String,
    port: u16,
}

impl Endpoint {
    /// Parse `ws://host:port`. A wildcard address means this machine. The error never quotes
    /// the input, which might carry a credential somebody pasted into it.
    pub fn parse(url: &str) -> Result<Self, String> {
        let bad = || {
            format!(
                "invalid server URL: expected ws://host:port without credentials, path or query \
                 (the token goes in {TOKEN_ENV_VAR}; wss:// is not supported)"
            )
        };
        let authority = url.strip_prefix("ws://").ok_or_else(bad)?;
        let authority = authority.strip_suffix('/').unwrap_or(authority);
        if authority.contains(['@', '/', '?', '#']) {
            return Err(bad());
        }
        let (host, port) = authority.rsplit_once(':').ok_or_else(bad)?;
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let port: u16 = port.parse().map_err(|_| bad())?;
        let legal = |c: char| c.is_ascii_alphanumeric() || "-._:".contains(c);
        if port == 0 || host.is_empty() || !host.chars().all(legal) {
            return Err(bad());
        }
        let host = match host.parse::<IpAddr>() {
            Ok(IpAddr::V4(ip)) if ip.is_unspecified() => "127.0.0.1".to_string(),
            Ok(IpAddr::V6(ip)) if ip.is_unspecified() => "::1".to_string(),
            _ => host.to_string(),
        };
        Ok(Self { host, port })
    }

    fn authority(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    pub fn url(&self) -> String {
        format!("ws://{}", self.authority())
    }
}

/// One Bridge connection, opened for one tool call.
pub struct Client {
    reader: BufReader<TcpStream>,
    next_id: u64,
    /// Server events that arrived while waiting for an answer.
    events: Vec<Value>,
    /// `SIMG` frames received since they were last taken.
    strips: Vec<Vec<u8>>,
    strips_wanted: Option<usize>,
}

impl Endpoint {
    /// Whether the daemon runs on this machine, so that its files can be read.
    pub fn is_local(&self) -> bool {
        (self.host.as_str(), self.port)
            .to_socket_addrs()
            .is_ok_and(|mut addrs| addrs.all(|a| a.ip().is_loopback()))
    }
}

impl Client {
    pub fn connect(endpoint: &Endpoint, token: Option<&Token>) -> Result<Self, String> {
        let url = endpoint.url();
        let fail = |why: String| format!("cannot reach cq-sentinel serve at {url}: {why}");
        let addrs = (endpoint.host.as_str(), endpoint.port)
            .to_socket_addrs()
            .map_err(|e| fail(e.to_string()))?;
        let mut last = "the name resolves to no address".to_string();
        let mut stream = None;
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, IO_TIMEOUT) {
                Ok(s) => {
                    stream = Some(s);
                    break;
                }
                Err(e) => last = e.to_string(),
            }
        }
        let mut stream = stream.ok_or_else(|| fail(last))?;
        let io = |e: std::io::Error| fail(e.to_string());
        stream.set_nodelay(true).map_err(io)?;
        stream.set_read_timeout(Some(IO_TIMEOUT)).map_err(io)?;
        stream.set_write_timeout(Some(IO_TIMEOUT)).map_err(io)?;

        let auth = token.map_or_else(String::new, |t| {
            format!("Authorization: Bearer {}\r\n", t.expose())
        });
        write!(
            stream,
            "GET / HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {KEY}\r\n\
             Sec-WebSocket-Protocol: {SUBPROTOCOL}\r\n{auth}\r\n",
            endpoint.authority()
        )
        .map_err(io)?;

        let mut reader = BufReader::new(stream);
        let mut status = String::new();
        reader.read_line(&mut status).map_err(io)?;
        match status.split_whitespace().nth(1) {
            Some("101") => {}
            Some("401") => {
                return Err(fail(format!(
                    "access refused (401): set {TOKEN_ENV_VAR} to the token the daemon was \
                     started with"
                )))
            }
            _ => return Err(fail(format!("upgrade refused: {}", status.trim()))),
        }
        let mut accepted = false;
        for _ in 0..64 {
            let mut line = String::new();
            if reader.read_line(&mut line).map_err(io)? == 0 {
                break;
            }
            let line = line.trim();
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                accepted |= name.eq_ignore_ascii_case("sec-websocket-accept")
                    && value.trim() == compute_accept_key(KEY);
            }
        }
        if !accepted {
            return Err(fail(
                "it did not answer like a WebSocket server".to_string(),
            ));
        }
        Ok(Self {
            reader,
            next_id: 1,
            events: Vec::new(),
            strips: Vec::new(),
            strips_wanted: None,
        })
    }

    /// Send a masked frame, as a client must.
    fn send(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let mask = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos())
            .to_le_bytes();
        let mut frame = vec![0x80 | opcode];
        match payload.len() {
            n if n <= 125 => frame.push(0x80 | n as u8),
            n => {
                let n = u16::try_from(n).map_err(|_| "request too large".to_string())?;
                frame.push(0xFE);
                frame.extend_from_slice(&n.to_be_bytes());
            }
        }
        frame.extend_from_slice(&mask);
        frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i & 3]));
        self.reader
            .get_mut()
            .write_all(&frame)
            .map_err(|e| format!("lost the connection to serve: {e}"))
    }

    /// The next JSON text message, or `None` if none began before `deadline`.
    fn receive(&mut self, deadline: Instant) -> Result<Option<Value>, String> {
        let lost = |e: std::io::Error| format!("lost the connection to serve: {e}");
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            if self.reader.buffer().is_empty() {
                let socket = self.reader.get_ref();
                socket.set_read_timeout(Some(left)).map_err(lost)?;
                match self.reader.fill_buf() {
                    Ok([]) => return Err("serve closed the connection".to_string()),
                    Ok(_) => {}
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        return Ok(None)
                    }
                    Err(e) => return Err(lost(e)),
                }
            }
            // A frame has started: read all of it, so that the stream stays aligned.
            let socket = self.reader.get_ref();
            socket.set_read_timeout(Some(IO_TIMEOUT)).map_err(lost)?;
            let mut head = [0u8; 2];
            self.reader.read_exact(&mut head).map_err(lost)?;
            let len = match head[1] & 0x7f {
                126 => {
                    let mut ext = [0u8; 2];
                    self.reader.read_exact(&mut ext).map_err(lost)?;
                    u64::from(u16::from_be_bytes(ext))
                }
                127 => {
                    let mut ext = [0u8; 8];
                    self.reader.read_exact(&mut ext).map_err(lost)?;
                    u64::from_be_bytes(ext)
                }
                n => u64::from(n),
            };
            if len > MAX_FRAME_PAYLOAD_BYTES || head[1] & 0x80 != 0 {
                return Err("serve sent an invalid WebSocket frame".to_string());
            }
            let mut payload = vec![0u8; len as usize];
            self.reader.read_exact(&mut payload).map_err(lost)?;
            match head[0] & 0x0f {
                0x1 => {
                    return serde_json::from_slice(&payload)
                        .map(Some)
                        .map_err(|e| format!("serve sent invalid JSON: {e}"))
                }
                0x8 => return Err("serve closed the connection".to_string()),
                0x9 => self.send(0xA, &payload)?,
                // Picture strips are kept; spectrum and audio are of no use here.
                0x2 if payload.starts_with(b"SIMG") => {
                    self.strips.push(payload);
                    if self.strips_wanted == Some(self.strips.len()) {
                        return Ok(None);
                    }
                }
                _ => {}
            }
        }
    }

    /// Call one receive-side method and return its result, or the daemon's own error.
    pub fn call(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        if !RX_METHODS.contains(&method) {
            return Err(format!("{method} is not a receive-only method"));
        }
        let id = self.next_id;
        self.next_id += 1;
        let request = if params.is_null() {
            json!({ "id": id, "method": method })
        } else {
            json!({ "id": id, "method": method, "params": params })
        };
        self.send(0x1, request.to_string().as_bytes())?;
        let deadline = Instant::now() + IO_TIMEOUT;
        loop {
            let Some(mut message) = self.receive(deadline)? else {
                return Err(format!("serve did not answer {method} in time"));
            };
            if message.get("event").is_some() {
                self.events.push(message);
            } else if message["id"] == id {
                return if message["ok"] == true {
                    Ok(message["result"].take())
                } else {
                    Err(message["error"]
                        .as_str()
                        .unwrap_or("request refused")
                        .to_string())
                };
            }
        }
    }

    /// Every server event that arrives within `window`.
    pub fn listen(&mut self, window: Duration) -> Result<Vec<Value>, String> {
        let deadline = Instant::now() + window;
        while let Some(message) = self.receive(deadline)? {
            if message.get("event").is_some() {
                self.events.push(message);
            }
        }
        Ok(std::mem::take(&mut self.events))
    }

    /// The first `count` picture strips that arrive, read for at most `window`.
    pub fn picture_strips(
        &mut self,
        count: usize,
        window: Duration,
    ) -> Result<Vec<Vec<u8>>, String> {
        let deadline = Instant::now() + window;
        // What arrived before the request was answered is not part of the reply.
        self.strips.clear();
        self.strips_wanted = Some(count);
        while self.strips.len() < count {
            match self.receive(deadline)? {
                Some(message) if message.get("event").is_some() => self.events.push(message),
                Some(_) => {}
                // A frame may have arrived without a text message following it.
                None => break,
            }
        }
        self.strips_wanted = None;
        Ok(std::mem::take(&mut self.strips))
    }

    pub fn state(&mut self) -> Result<Value, String> {
        self.call("engine.getState", &Value::Null)
    }
}

/// The selected VFO's entry in an `engine.getState` answer.
pub(crate) fn selected_vfo(state: &Value) -> Option<&Value> {
    state["vfos"]
        .as_array()?
        .iter()
        .find(|v| v["name"] == state["selectedVfo"])
}

/// Frequency, mode and labels: what every answer about the receiver carries.
pub(crate) fn tuning(state: &Value) -> Map<String, Value> {
    let center = state["centerFreq"].as_f64().unwrap_or(0.0);
    let offset = selected_vfo(state)
        .and_then(|v| v["offset"].as_f64())
        .unwrap_or(0.0);
    let mut out = Map::new();
    let mut put = |key: &str, value: Value| out.insert(key.to_string(), value);
    put("backend", json!("serve"));
    put("running", state["running"].clone());
    put("source", state["selectedSource"].clone());
    put("centerFreqHz", json!(center.round() as i64));
    put("vfo", state["selectedVfo"].clone());
    put("vfoFreqHz", json!((center + offset).round() as i64));
    put("mode", state["radio"]["mode"].clone());
    put("bandwidthHz", state["radio"]["bandwidth"].clone());
    put("sampleRateHz", state["sampleRate"].clone());
    let simulated = state["live"]["simulated"] == true;
    put("simulated", json!(simulated));
    if simulated {
        put("warning", json!(crate::mcp::SIMULATED_WARNING));
    }
    out
}

pub(crate) fn decoder<'a>(state: &'a Value, id: &str) -> Option<&'a Value> {
    state["decoders"]
        .as_array()?
        .iter()
        .find(|d| d["instance"] == id)
}

/// `rf_status_and_hardware`.
pub fn status(client: &mut Client) -> Result<Map<String, Value>, String> {
    let ping = client.call("bridge.ping", &Value::Null)?;
    let state = client.state()?;
    let mut out = tuning(&state);

    let all = state["decoders"].as_array().cloned().unwrap_or_default();
    let enabled: Vec<Value> = all
        .iter()
        .filter(|d| d["enabled"] == true)
        .map(|d| {
            json!({
                "id": d["instance"],
                "frequenciesHz": d["frequencies"],
                "messageCount": d["messageCount"],
                "droppedBlocks": d["droppedBlocks"],
            })
        })
        .collect();
    let errors: Vec<Value> = all
        .iter()
        .filter(|d| d["lastError"].is_string())
        .map(|d| json!({ "id": d["instance"], "error": d["lastError"] }))
        .collect();
    let available: Vec<&Value> = all.iter().map(|d| &d["instance"]).collect();
    out.insert(
        "decoders".to_string(),
        json!({ "enabled": enabled, "errors": errors, "available": available }),
    );

    let live = &state["live"];
    out.insert("sweep".to_string(), live["sweep"].clone());
    let counters: Map<String, Value> = [
        "measuredSampleRate",
        "capturedBlocks",
        "capturedSamples",
        "dspDroppedBlocks",
        "diskDroppedBlocks",
        "decoderDroppedBlocks",
        "sourceDiscontinuities",
        "vfoReceived",
        "vfoPowerDbfs",
        "vfoSnrDb",
        "squelchOpen",
        "sourceError",
    ]
    .iter()
    .map(|key| ((*key).to_string(), live[*key].clone()))
    .collect();
    out.insert("live".to_string(), Value::Object(counters));
    out.insert("device".to_string(), live["deviceLabel"].clone());
    out.insert("driver".to_string(), live["driver"].clone());
    out.insert(
        "recording".to_string(),
        json!({
            "audio": state["recorder"]["active"] == true,
            "iq": state["sigmf"]["active"] == true,
        }),
    );
    let others = ping["clients"].as_u64().unwrap_or(1).saturating_sub(1);
    out.insert("otherClients".to_string(), json!(others));
    out.insert("daemonUptimeMs".to_string(), ping["uptimeMs"].clone());
    out.insert(
        "activity".to_string(),
        json!(crate::daemon_studio::activity_of(&state)),
    );
    out.insert("history".to_string(), json!(HISTORY));
    Ok(out)
}

/// Entries per list of `rf_history`, and the most a caller may ask for.
const HISTORY_LIMIT: u64 = 8;
const MAX_HISTORY_LIMIT: u64 = 20;

/// `rf_history`: the daemon's history, cut down to fit one tool answer.
pub fn history(client: &mut Client, args: &Value) -> Result<Map<String, Value>, String> {
    let minutes = match args.get("sinceMinutes") {
        None | Some(Value::Null) => 60.0,
        Some(v) => v
            .as_f64()
            .filter(|m| m.is_finite() && *m > 0.0 && *m <= 1_440.0)
            .ok_or("invalid sinceMinutes: expected 0-1440")?,
    };
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(HISTORY_LIMIT)
        .clamp(1, MAX_HISTORY_LIMIT);
    let now = (unix_now() * 1_000.0) as u64;
    let mut params = json!({
        "sinceMs": now.saturating_sub((minutes * 60_000.0) as u64),
        "limit": limit,
    });
    if let Some(kind) = args.get("kind").filter(|k| !k.is_null()) {
        params["kind"] = kind.clone();
    }
    for key in ["startHz", "endHz"] {
        if let Some(hz) = optional_hz(args, key)? {
            params[key] = json!(hz);
        }
    }
    let answer = client.call("history.query", &params)?;
    Ok(compact_history(&answer, limit as usize))
}

fn optional_hz(args: &Value, key: &str) -> Result<Option<u64>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_f64()
            .filter(|f| (0.0..=100e9).contains(f))
            .map(|f| Some(f.round() as u64))
            .ok_or_else(|| format!("invalid {key}: expected a frequency in Hz")),
    }
}

/// `rf_sentinel`: sweep a range, hold one window, stop, and say what has been looked at.
/// The receiver moves only when asked to here.
pub fn sentinel(client: &mut Client, args: &Value) -> Result<Map<String, Value>, String> {
    let action = args.get("action").and_then(Value::as_str).unwrap_or("");
    let mut params = Map::new();
    for (key, wanted) in [
        ("startHz", matches!(action, "sweep" | "window")),
        ("endHz", matches!(action, "sweep" | "window")),
        ("centerHz", action == "window"),
    ] {
        if let Some(hz) = optional_hz(args, key)?.filter(|_| wanted) {
            params.insert(key.to_string(), json!(hz));
        }
    }
    let mut out = Map::new();
    match action {
        "sweep" => {
            if let Some(ms) = args.get("dwellMs").filter(|v| !v.is_null()) {
                params.insert("dwellMs".to_string(), ms.clone());
            }
            let started = client.call("sweep.start", &Value::Object(params))?;
            out.insert("sweep".to_string(), sweep_summary(&started));
        }
        "window" => {
            let window = client.call("window.watch", &Value::Object(params))?;
            out.insert("window".to_string(), window);
            out.insert(
                "note".to_string(),
                json!(
                    "every signal in loHz..hiHz outside the blind spot goes to the history; \
                     read it with rf_history (startHz, endHz)"
                ),
            );
        }
        "stop" => {
            let stopped = client.call("sweep.stop", &Value::Null)?;
            out.insert("sweep".to_string(), sweep_summary(&stopped));
        }
        "status" => {
            let status = client.call("sweep.status", &Value::Null)?;
            let mut query = args.clone();
            // By default the range being swept, over the time it has been.
            let now = (unix_now() * 1_000.0) as u64;
            for key in ["startHz", "endHz"] {
                if query.get(key).is_none_or(Value::is_null) && status["active"] == true {
                    query[key] = status[key].clone();
                }
            }
            if query.get("sinceMinutes").is_none_or(Value::is_null) {
                if let Some(started) = status["startedMs"].as_u64() {
                    let minutes = now.saturating_sub(started) as f64 / 60_000.0;
                    query["sinceMinutes"] = json!(minutes.clamp(0.02, 1_440.0));
                }
            }
            query["kind"] = json!("signals");
            out = history(client, &query)?;
            out.insert("sweep".to_string(), sweep_summary(&status));
        }
        _ => {
            return Err(
                "action must be 'status', 'sweep', 'window' or 'stop'; nothing was changed"
                    .to_string(),
            )
        }
    }
    out.insert("backend".to_string(), json!("serve"));
    let state = client.state()?;
    out.insert("centerFreqHz".to_string(), state["centerFreq"].clone());
    out.insert("sampleRateHz".to_string(), state["sampleRate"].clone());
    if state["live"]["simulated"] == true {
        out.insert("simulated".to_string(), json!(true));
        out.insert("warning".to_string(), json!(crate::mcp::SIMULATED_WARNING));
    }
    Ok(out)
}

/// The daemon's sweep status without what only its own clients use.
fn sweep_summary(status: &Value) -> Value {
    let mut status = status.clone();
    if let Some(fields) = status.as_object_mut() {
        fields.remove("startedMs");
        fields.remove("simulated");
        fields.retain(|_, v| !v.is_null());
    }
    status
}

/// The looked-at parts joined where they touch, each with its least recent look; then the
/// parts never looked at. What does not fit is counted, never silently left out.
fn compact_range(range: &Value) -> Value {
    const LISTED: usize = 6;
    let parts = |key: &str| range[key].as_array().cloned().unwrap_or_default();
    let mut looked: Vec<(u64, u64, f64, u64)> = Vec::new();
    for part in parts("looked") {
        let (lo, hi) = (
            part["loHz"].as_u64().unwrap_or(0),
            part["hiHz"].as_u64().unwrap_or(0),
        );
        let seconds = part["seconds"].as_f64().unwrap_or(0.0);
        let last = part["lastMs"].as_u64().unwrap_or(0);
        match looked.last_mut() {
            Some(run) if run.1 == lo => {
                *run = (run.0, hi, run.2.min(seconds), run.3.min(last));
            }
            _ => looked.push((lo, hi, seconds, last)),
        }
    }
    let gaps = parts("notLooked");
    let mut out = json!({
        "startHz": range["startHz"],
        "endHz": range["endHz"],
        "looked": looked
            .iter()
            .take(LISTED)
            .map(|&(lo, hi, seconds, last)| json!({
                "loHz": lo,
                "hiHz": hi,
                "leastSeconds": seconds,
                "everyPartSeenSinceUtc": format_utc(last as f64 / 1_000.0),
            }))
            .collect::<Vec<_>>(),
        "notLooked": gaps.iter().take(LISTED).collect::<Vec<_>>(),
    });
    for (key, total) in [
        ("lookedNotListed", looked.len()),
        ("notLookedNotListed", gaps.len()),
    ] {
        if total > LISTED {
            out[key] = json!(total - LISTED);
        }
    }
    out
}

/// Times become UTC text, and lists are shortened until the whole answer fits.
#[allow(clippy::too_many_lines)] // one answer, field by field
fn compact_history(answer: &Value, limit: usize) -> Map<String, Value> {
    let utc = |v: &Value| v.as_u64().map(|ms| format_utc(ms as f64 / 1_000.0));
    let list = |key: &str| answer[key].as_array().cloned().unwrap_or_default();
    let mhz_range = |w: &Value| {
        json!({
            "loHz": w["loHz"],
            "hiHz": w["hiHz"],
            "seconds": w["seconds"],
            "lastUtc": utc(&w["lastMs"]),
        })
    };
    let mut windows = list("monitored");
    windows.sort_by(|a, b| {
        b["seconds"]
            .as_f64()
            .unwrap_or(0.0)
            .total_cmp(&a["seconds"].as_f64().unwrap_or(0.0))
    });
    let channels = list("monitoredDecoders");
    let messages: Vec<Value> = list("messages")
        .iter()
        .map(|m| {
            let text = m["message"].as_str().unwrap_or_default();
            let mut out = json!({
                "utc": utc(&m["timestampMs"]),
                "decoder": m["decoder"],
                "freqHz": m["freqHz"],
                "message": text.chars().take(160).collect::<String>(),
            });
            if m["simulated"] == true {
                out["simulated"] = json!(true);
            }
            out
        })
        .collect();
    let signals: Vec<Value> = list("signals")
        .iter()
        .map(|s| {
            let ms = s["endMs"]
                .as_u64()
                .unwrap_or(0)
                .saturating_sub(s["startMs"].as_u64().unwrap_or(0));
            let mut out = json!({
                "startUtc": utc(&s["startMs"]),
                "seconds": (ms as f64 / 100.0).round() / 10.0,
                "freqHz": s["freqHz"],
                "bandwidthHz": s["bandwidthHz"],
                "snrDb": s["snrDb"],
                "powerDbfs": s["powerDbfs"],
            });
            // Seen by a sweep: time on the air is what was observed, not start to end.
            if let Some(looks) = s["looks"].as_u64() {
                out["seconds"] =
                    json!((s["onAirMs"].as_u64().unwrap_or(0) as f64 / 100.0).round() / 10.0);
                out["seenOnLooks"] = json!(looks);
                out["lastSeenUtc"] = json!(utc(&s["endMs"]));
            }
            for (flag, name) in [
                ("ongoing", "ongoing"),
                ("steady", "steadyCarrierMaybeSpur"),
                ("cut", "mayHaveLastedLonger"),
                ("simulated", "simulated"),
            ] {
                if s[flag] == true {
                    out[name] = json!(true);
                }
            }
            out
        })
        .collect();
    let coverage: Vec<Value> = list("coverage")
        .iter()
        .map(|c| {
            json!({
                "startUtc": utc(&c["startMs"]),
                "endUtc": utc(&c["endMs"]),
                "loHz": c["loHz"],
                "hiHz": c["hiHz"],
                "decoders": c["decoders"],
            })
        })
        .collect();
    let picture = &answer["lastPicture"];
    let picture = picture.is_object().then(|| {
        json!({
            "decoder": picture["decoder"],
            "startUtc": utc(&picture["startMs"]),
            "endUtc": utc(&picture["endMs"]),
            "width": picture["width"],
            "height": picture["height"],
            "complete": picture["complete"],
            "simulated": picture["simulated"],
            "view": "open CQ Studio on the daemon to see it; MCP does not return the image",
        })
    });

    let mut kept = limit;
    loop {
        let shown = |items: &[Value]| items.iter().take(kept).cloned().collect::<Vec<_>>();
        let mut out = Map::new();
        let mut put = |key: &str, value: Value| out.insert(key.to_string(), value);
        put("backend", json!("serve"));
        put("sinceUtc", json!(utc(&answer["sinceMs"])));
        put("untilUtc", json!(utc(&answer["untilMs"])));
        put("monitoredSeconds", answer["monitoredSeconds"].clone());
        put(
            "monitored",
            json!(windows.iter().take(8).map(mhz_range).collect::<Vec<_>>()),
        );
        if windows.len() > 8 {
            put("monitoredRangesNotListed", json!(windows.len() - 8));
        }
        put(
            "monitoredDecoders",
            json!(channels.iter().take(8).collect::<Vec<_>>()),
        );
        if answer["range"].is_object() {
            put("range", compact_range(&answer["range"]));
        }
        if answer["monitoredSeconds"].as_f64().unwrap_or(0.0) == 0.0 {
            put(
                "note",
                json!("nothing was being received: this says nothing about activity"),
            );
        }
        put("messageCount", answer["messageCount"].clone());
        put("messages", json!(shown(&messages)));
        put("signalCount", answer["signalCount"].clone());
        put("steadySignalCount", answer["steadySignalCount"].clone());
        put("signals", json!(shown(&signals)));
        if !coverage.is_empty() {
            put("coverage", json!(shown(&coverage)));
        }
        put("lastPicture", json!(picture));
        put(
            "blindAroundCenterHz",
            answer["detector"]["blindAroundCenterHz"].clone(),
        );
        if answer["simulated"] == true {
            put("simulated", json!(true));
            put("warning", json!(crate::mcp::SIMULATED_WARNING));
        }
        // The daemon's address is added afterwards.
        if kept == 0 || json!(out).to_string().len() <= MCP_RESPONSE_BUDGET_BYTES - 200 {
            return out;
        }
        kept -= 1;
    }
}

/// `rf_vfo` with `action: list`.
pub fn vfos(client: &mut Client) -> Result<Map<String, Value>, String> {
    let state = client.state()?;
    let mut out = tuning(&state);
    out.insert("action".to_string(), json!("list"));
    out.insert("vfos".to_string(), state["vfos"].clone());
    Ok(out)
}

/// `rf_tune`. The arguments are checked before anything is changed.
#[allow(clippy::too_many_lines)]
pub fn tune(client: &mut Client, args: &Value) -> Result<Map<String, Value>, String> {
    let freq = match args.get("freqHz") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_f64()
                .filter(|f| f.is_finite() && (0.0..=100e9).contains(f))
                .ok_or("invalid freqHz: expected a frequency in Hz")?
                .round() as u64,
        ),
    };
    let mode = match args.get("mode") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let name = v.as_str().unwrap_or_default();
            LiveMode::parse(name).ok_or_else(|| {
                format!("unknown mode '{name}': serve has nfm, wfm, am, sam, usb, lsb and cw")
            })?;
            Some(name.trim().to_ascii_uppercase())
        }
    };
    let bandwidth = match args.get("bandwidthHz") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_f64()
                .filter(|b| b.is_finite() && (1.0..=1e8).contains(b))
                .ok_or("invalid bandwidthHz: expected a width in Hz")?
                .round() as u32,
        ),
    };
    let settings = crate::daemon_studio::Settings::parse(args)?;
    if freq.is_none() && mode.is_none() && bandwidth.is_none() && settings.is_empty() {
        return Err(
            "nothing to change: pass freqHz, mode, bandwidthHz, squelch, squelchDb, gainDb or agc"
                .to_string(),
        );
    }

    let before = client.state()?;
    if let Some(name) = args.get("vfo").and_then(Value::as_str) {
        if before["selectedVfo"] != name {
            return Err(format!(
                "only the selected VFO ({}) can be tuned over MCP",
                before["selectedVfo"].as_str().unwrap_or("?")
            ));
        }
    }
    if let Some(bandwidth) = bandwidth {
        let current = before["radio"]["mode"].as_str().unwrap_or_default();
        if let Some(mode) = LiveMode::parse(mode.as_deref().unwrap_or(current)) {
            let (min, max) = mode.bandwidth_range_hz();
            if !(min..=max).contains(&bandwidth) {
                return Err(format!(
                    "bandwidthHz for this mode must be within {min}..={max}; nothing was changed"
                ));
            }
        }
    }

    let mut offset_reset = None;
    if let Some(freq) = freq {
        let mut params = json!({ "freq": freq });
        if let Some(mode) = &mode {
            params["mode"] = json!(mode);
        }
        client.call("tuner.setFrequency", &params)?;
        // The caller asked to hear `freq`, so the VFO must sit on it.
        let offset = selected_vfo(&before)
            .and_then(|v| v["offset"].as_f64())
            .unwrap_or(0.0);
        if offset.abs() > 0.5 {
            client
                .call("vfo.setOffset", &json!({ "offset": 0.0 }))
                .map_err(|e| format!("tuned, but the VFO offset stayed at {offset} Hz: {e}"))?;
            offset_reset = Some(offset);
        }
    } else if let Some(mode) = &mode {
        client.call("radio.setMode", &json!({ "mode": mode }))?;
    }
    if let Some(bandwidth) = bandwidth {
        client
            .call("radio.setBandwidth", &json!({ "bandwidth": bandwidth }))
            .map_err(|e| {
                if freq.is_some() || mode.is_some() {
                    format!("frequency/mode applied, bandwidth not: {e}")
                } else {
                    e
                }
            })?;
    }

    settings.apply(
        client,
        freq.is_some() || mode.is_some() || bandwidth.is_some(),
    )?;

    let after = client.state()?;
    let mut out = tuning(&after);
    settings.report(&after, &mut out);
    crate::daemon_studio::report_stopped_decoders(&before, &after, &mut out);
    if before["live"]["sweep"]["active"] == true && after["live"]["sweep"]["active"] != true {
        out.insert("sweepEnded".to_string(), json!(true));
    }
    let previous = tuning(&before);
    out.insert(
        "previous".to_string(),
        json!({
            "vfoFreqHz": previous["vfoFreqHz"],
            "mode": previous["mode"],
            "bandwidthHz": previous["bandwidthHz"],
        }),
    );
    if let Some(offset) = offset_reset {
        out.insert("vfoOffsetResetFromHz".to_string(), json!(offset));
    }
    if after["running"] != true {
        out.insert(
            "note".to_string(),
            json!("the source is stopped: nothing is being received"),
        );
    }
    Ok(out)
}

/// `rf_decode`: listen to the daemon's decoder for `window`, enabling it for that long if
/// nobody else had.
pub fn decode(
    client: &mut Client,
    id: &str,
    freq_hz: Option<u64>,
    window: Duration,
) -> Result<Map<String, Value>, String> {
    let before = client.state()?;
    let current = decoder(&before, id).ok_or_else(|| format!("serve has no decoder {id}"))?;
    let already = current["enabled"] == true;
    let frequencies = if already {
        let running = current["frequencies"].clone();
        if freq_hz.is_some_and(|f| running != json!([f])) {
            return Err(format!(
                "{id} is already running for another client on {running} Hz; omit freqHz to \
                 listen to it"
            ));
        }
        running
    } else {
        let mut params = json!({ "instance": id, "enabled": true });
        if let Some(f) = freq_hz {
            params["freqHz"] = json!(f);
        }
        client.call("decoders.setEnabled", &params)?["frequencies"].take()
    };

    let started = unix_now();
    let listened = Instant::now();
    let heard = client.listen(window);
    let listened_ms = listened.elapsed().as_millis() as u64;
    let after = client.state();
    // Leave the daemon as it was found, whatever happened while listening.
    let restored = if already {
        Ok(())
    } else {
        client
            .call(
                "decoders.setEnabled",
                &json!({ "instance": id, "enabled": false }),
            )
            .map(drop)
    };
    let (heard, after) = (heard?, after?);

    let mut frames: Vec<Value> = Vec::new();
    // Repeats are told apart by content: the rendered message carries its own time.
    let mut payloads: Vec<&Value> = Vec::new();
    let mut total = 0u64;
    let mut interrupted = None;
    for event in &heard {
        let data = &event["data"];
        match event["event"].as_str() {
            Some("decoder.frame") if data["decoder"] == id => {
                total += 1;
                if let Some(seen) = payloads.iter().position(|p| **p == data["payload"]) {
                    let count = frames[seen]["count"].as_u64().unwrap_or(1);
                    frames[seen]["count"] = json!(count + 1);
                } else if frames.len() < MAX_FRAMES {
                    payloads.push(&data["payload"]);
                    frames.push(json!({
                        "timestampUtc": data["timestampUtc"],
                        "freqHz": data["freqHz"],
                        "snrDb": data["snrDb"],
                        "message": data["message"],
                        "count": 1,
                    }));
                }
            }
            Some("decoder.status") if data["decoder"] == id => {
                interrupted = Some(data["reason"].clone());
            }
            _ => {}
        }
    }

    let mut out = tuning(&after);
    let mut put = |key: &str, value: Value| out.insert(key.to_string(), value);
    put("protocol", json!(id));
    put("frequenciesHz", frequencies);
    put("listenStartUtc", json!(format_utc(started)));
    put("listenedMs", json!(listened_ms));
    put("decoderWasAlreadyEnabled", json!(already));
    put("frameCount", json!(total));
    put("frames", json!(frames));
    put(
        "scope",
        json!("only what arrived during this window on these frequencies"),
    );
    if let Some(reason) = interrupted {
        put("interrupted", reason);
    }
    if before["centerFreq"] != after["centerFreq"] {
        put("retunedDuringWindow", json!(true));
    }
    if let Err(why) = restored {
        put("decoderLeftEnabled", json!(why));
    }
    Ok(out)
}

pub(crate) fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_urls_are_checked_and_wildcards_mean_this_machine() {
        let url = |raw: &str| Endpoint::parse(raw).map(|e| e.url());
        assert_eq!(url("ws://0.0.0.0:5259").unwrap(), "ws://127.0.0.1:5259");
        assert_eq!(url("ws://[::]:5259/").unwrap(), "ws://[::1]:5259");
        assert_eq!(url("ws://pi.local:80").unwrap(), "ws://pi.local:80");
        for bad in [
            "wss://pi:1",
            "http://pi:1",
            "ws://pi",
            "ws://:1",
            "ws://pi:0",
            "ws://s3cret@pi:1",
            "ws://pi:1/?token=s3cret",
        ] {
            let err = url(bad).expect_err(bad);
            assert!(!err.contains("s3cret"), "{err}");
        }
    }
}
