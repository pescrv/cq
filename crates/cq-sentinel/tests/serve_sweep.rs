//! Sweeping and the fixed window, with the real `serve` binary against a mock `rtl_tcp` that
//! obeys tuning and sample rate, and transmits carriers at known frequencies.

#![allow(clippy::many_single_char_names)] // IQ arithmetic

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

/// In every window of the sweep that reaches it.
const STATION_A: u64 = 144_300_000;
const STATION_B: u64 = 145_500_000;
/// Exactly at the centre of the sweep's second window, where that window is blind.
const AT_A_CENTRE: u64 = 144_988_000;
/// Far outside everything swept.
const ELSEWHERE: u64 = 150_000_000;
const HOME_HZ: u64 = 100_000_000;
const HOME_RATE: u32 = 2_048_000;

#[derive(Default)]
struct Air {
    frequency: AtomicU32,
    rate: AtomicU32,
    a_silent: AtomicBool,
    stop: AtomicBool,
    commands: Mutex<Vec<(u8, u32)>>,
}

/// 64 ms of what a receiver at `center` and `rate` sees, repeated for as long as it stays.
fn capture(center: u32, rate: u32, a_silent: bool) -> Vec<u8> {
    let samples = rate as usize * 64 / 1_000;
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut uniform = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let stations: Vec<f64> = [STATION_A, STATION_B, AT_A_CENTRE, ELSEWHERE]
        .into_iter()
        .filter(|&f| !(a_silent && f == STATION_A))
        .map(|f| f as f64 - f64::from(center))
        .filter(|off| off.abs() < f64::from(rate) / 2.0)
        .collect();
    let mut out = Vec::with_capacity(samples * 2);
    for n in 0..samples {
        let t = n as f64 / f64::from(rate);
        let r = 0.02 * (-uniform().max(1e-300).ln()).sqrt();
        let (mut q, mut i) = (std::f64::consts::TAU * uniform()).sin_cos();
        (i, q) = (i * r, q * r);
        for off in &stations {
            let (s, c) = (std::f64::consts::TAU * (off * t).fract()).sin_cos();
            i += 0.15 * c;
            q += 0.15 * s;
        }
        out.extend([i, q].map(|x| (x * 127.5 + 127.5).round().clamp(0.0, 255.0) as u8));
    }
    out
}

struct Radio {
    port: u16,
    air: Arc<Air>,
}

impl Radio {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock rtl_tcp");
        let port = listener.local_addr().expect("addr").port();
        let air = Arc::new(Air::default());
        let shared = Arc::clone(&air);
        thread::spawn(move || {
            for conn in listener.incoming() {
                if shared.stop.load(Ordering::Relaxed) {
                    return;
                }
                Self::serve(conn.expect("accept"), &shared);
            }
        });
        Self { port, air }
    }

    fn serve(mut conn: TcpStream, air: &Arc<Air>) {
        conn.write_all(b"RTL0\0\0\0\x05\0\0\0\x1d").expect("header");
        let mut commands = conn.try_clone().expect("clone");
        let log = Arc::clone(air);
        thread::spawn(move || {
            let mut cmd = [0u8; 5];
            while commands.read_exact(&mut cmd).is_ok() {
                let arg = u32::from_be_bytes([cmd[1], cmd[2], cmd[3], cmd[4]]);
                match cmd[0] {
                    1 => log.frequency.store(arg, Ordering::Relaxed),
                    2 => log.rate.store(arg, Ordering::Relaxed),
                    _ => {}
                }
                log.commands.lock().unwrap().push((cmd[0], arg));
            }
        });
        let mut made: HashMap<(u32, u32, bool), Vec<u8>> = HashMap::new();
        let mut start = Instant::now();
        let mut sent_ms = 0u128;
        while !air.stop.load(Ordering::Relaxed) {
            let key = (
                air.frequency.load(Ordering::Relaxed),
                air.rate.load(Ordering::Relaxed).max(250_000),
                air.a_silent.load(Ordering::Relaxed),
            );
            let block = made
                .entry(key)
                .or_insert_with(|| capture(key.0, key.1, key.2));
            let ms = key.1 as usize / 1_000 * 2;
            if start.elapsed().as_millis() > sent_ms + 500 {
                (start, sent_ms) = (Instant::now(), 0);
            }
            while sent_ms < start.elapsed().as_millis() {
                let at = (sent_ms % 64) as usize * ms;
                if conn.write_all(&block[at..at + ms]).is_err() {
                    return;
                }
                sent_ms += 1;
            }
            thread::sleep(Duration::from_millis(4));
        }
    }

    fn last(&self, command: u8) -> u32 {
        let commands = self.air.commands.lock().unwrap();
        let found = commands.iter().rev().find(|c| c.0 == command);
        found.expect("command").1
    }
}

impl Drop for Radio {
    fn drop(&mut self) {
        self.air.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

struct Server {
    child: Child,
    port: u16,
    dir: PathBuf,
}

impl Server {
    fn start(radio: &Radio) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("cq-serve-sweep-{nanos}-{}", radio.port));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let mut child = Command::new(env!("CARGO_BIN_EXE_cq-sentinel"))
            .args(["serve", "--port", "0", "--no-rigctl", "--json", "--freq"])
            .arg(HOME_HZ.to_string())
            .args(["--rate", &HOME_RATE.to_string(), "--device"])
            .arg(format!("rtl_tcp://127.0.0.1:{}", radio.port))
            .arg("--session")
            .arg(dir.join("session.json"))
            .env("CQ_SENTINEL_DATA_DIR", dir.join("data"))
            .env_remove("CQ_SERVE_TOKEN")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn serve");
        let mut line = String::new();
        BufReader::new(child.stdout.take().expect("stdout"))
            .read_line(&mut line)
            .expect("ready line");
        let ready: Value = serde_json::from_str(&line).expect("ready json");
        let port = ready["wsPort"].as_u64().expect("port") as u16;
        Self { child, port, dir }
    }

    /// Run `cq-sentinel sentinel` against this daemon.
    fn cli(&self, args: &[&str]) -> (bool, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_cq-sentinel"))
            .arg("sentinel")
            .args(args)
            .arg("--session")
            .arg(self.dir.join("session.json"))
            .env_remove("CQ_SERVE_TOKEN")
            .output()
            .expect("run sentinel");
        let text = if out.status.success() {
            out.stdout
        } else {
            out.stderr
        };
        (out.status.success(), String::from_utf8_lossy(&text).into())
    }

    /// One MCP tool call, over stdio, attached to this daemon.
    fn mcp(&self, name: &str, args: &Value) -> Value {
        let mut child = Command::new(env!("CARGO_BIN_EXE_cq-sentinel"))
            .args(["mcp", "--session"])
            .arg(self.dir.join("session.json"))
            .env_remove("CQ_SERVE_TOKEN")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn mcp");
        let request = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": name, "arguments": args } });
        writeln!(child.stdin.take().expect("stdin"), "{request}").expect("write");
        let mut line = String::new();
        BufReader::new(child.stdout.take().expect("stdout"))
            .read_line(&mut line)
            .expect("answer");
        let _ = child.wait();
        let response: Value = serde_json::from_str(&line).expect("json");
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .expect("text");
        assert!(text.len() <= cq_protocol::MCP_RESPONSE_BUDGET_BYTES);
        serde_json::from_str(text).expect("payload")
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Client {
    tx: TcpStream,
    rx: BufReader<TcpStream>,
}

impl Client {
    fn connect(server: &Server) -> Self {
        let mut tx = TcpStream::connect(("127.0.0.1", server.port)).expect("connect");
        tx.set_read_timeout(Some(Duration::from_secs(10)))
            .expect("timeout");
        write!(
            tx,
            "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        )
        .expect("upgrade");
        let mut rx = BufReader::new(tx.try_clone().expect("clone"));
        let mut line = String::new();
        while line != "\r\n" {
            line.clear();
            assert!(rx.read_line(&mut line).expect("header") > 0);
        }
        Self { tx, rx }
    }

    fn rpc(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let mut req = json!({ "id": 1, "method": method });
        if !params.is_null() {
            req["params"] = params;
        }
        let payload = req.to_string();
        let mut frame = vec![0x81];
        if payload.len() < 126 {
            frame.push(0x80 | payload.len() as u8);
        } else {
            frame.push(0xfe);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        frame.extend_from_slice(&[0; 4]);
        frame.extend_from_slice(payload.as_bytes());
        self.tx.write_all(&frame).expect("send");
        loop {
            let mut head = [0u8; 2];
            self.rx.read_exact(&mut head).expect("frame header");
            let len = match head[1] {
                126 => {
                    let mut ext = [0u8; 2];
                    self.rx.read_exact(&mut ext).expect("length");
                    usize::from(u16::from_be_bytes(ext))
                }
                127 => {
                    let mut ext = [0u8; 8];
                    self.rx.read_exact(&mut ext).expect("length");
                    u64::from_be_bytes(ext) as usize
                }
                n => usize::from(n),
            };
            let mut body = vec![0; len];
            self.rx.read_exact(&mut body).expect("payload");
            if body.starts_with(b"{\"id\"") {
                let resp: Value = serde_json::from_slice(&body).expect("json");
                return if resp["ok"] == true {
                    Ok(resp["result"].clone())
                } else {
                    Err(resp["error"].as_str().expect("error").to_string())
                };
            }
        }
    }

    fn ok(&mut self, method: &str, params: Value) -> Value {
        self.rpc(method, params)
            .unwrap_or_else(|e| panic!("{method}: {e}"))
    }

    fn signals(&mut self, since: u64, lo: u64, hi: u64) -> Value {
        self.ok(
            "history.query",
            json!({ "sinceMs": since, "kind": "signals", "limit": 500, "startHz": lo, "endHz": hi }),
        )
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_millis() as u64
}

fn near(answer: &Value, freq: u64) -> Vec<Value> {
    answer["signals"]
        .as_array()
        .expect("signals")
        .iter()
        .filter(|s| s["freqHz"].as_u64().expect("freq").abs_diff(freq) <= 2_000)
        .cloned()
        .collect()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let give_up = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < give_up, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
#[allow(clippy::too_many_lines)] // one daemon, one story
fn a_sweep_maps_the_range_says_what_it_did_not_look_at_and_goes_back() {
    let radio = Radio::start();
    let server = Server::start(&radio);
    let mut client = Client::connect(&server);
    let since = now_ms();

    let started = client.ok(
        "sweep.start",
        json!({ "startHz": 144_000_000, "endHz": 146_000_000, "dwellMs": 600 }),
    );
    assert_eq!(started["windows"], 3, "{started}");
    assert_eq!(started["previous"]["centerHz"], HOME_HZ);
    assert_eq!(started["previous"]["sampleRateHz"], HOME_RATE);
    for (method, params) in [
        (
            "decoders.setEnabled",
            json!({ "instance": "aprs", "enabled": true }),
        ),
        ("recorder.start", json!({})),
        ("sigmf.start", Value::Null),
    ] {
        let refused = client.rpc(method, params).expect_err(method);
        assert!(refused.contains("sweep"), "{method}: {refused}");
    }

    // Three passes: every window looked at again and again.
    wait_for("three passes", || {
        client.ok("sweep.status", Value::Null)["hops"].as_u64() >= Some(10)
    });
    let found = client.signals(since, 144_000_000, 146_000_000);
    for freq in [STATION_A, STATION_B, AT_A_CENTRE] {
        let records = near(&found, freq);
        assert_eq!(
            records.len(),
            1,
            "one record of a steady station at {freq}: {found}"
        );
        assert!(records[0]["looks"].as_u64() >= Some(2), "{records:?}");
        // Observed on the air only while looked at, not from first to last sighting.
        let span = records[0]["endMs"].as_u64().unwrap() - records[0]["startMs"].as_u64().unwrap();
        assert!(
            records[0]["onAirMs"].as_u64().unwrap() < span * 3 / 4,
            "{records:?}"
        );
    }
    assert_eq!(found["range"]["notLooked"], json!([]), "{found}");
    assert!(found["range"]["looked"].as_array().unwrap().len() >= 3);

    // What was never looked at is reported as such, not as quiet.
    let elsewhere = client.signals(since, 149_500_000, 150_500_000);
    assert_eq!(elsewhere["signalCount"], 0, "{elsewhere}");
    assert_eq!(elsewhere["range"]["looked"], json!([]));
    assert_eq!(
        elsewhere["range"]["notLooked"],
        json!([{ "loHz": 149_500_000, "hiHz": 150_500_000 }])
    );
    // Partly swept: the part above the sweep's last window is listed.
    let partly = client.signals(since, 146_000_000, 148_000_000);
    let gaps = partly["range"]["notLooked"].as_array().unwrap();
    assert_eq!(gaps.len(), 1, "{partly}");
    assert_eq!(gaps[0]["hiHz"], 148_000_000);

    // The CLI and MCP say the same.
    let (ok, text) = server.cli(&["status"]);
    assert!(ok, "{text}");
    assert!(text.contains("sweeping 144.0000-146.0000 MHz"), "{text}");
    assert!(
        text.contains("145.500") && !text.contains("NOT looked"),
        "{text}"
    );
    let status = server.mcp("rf_sentinel", &json!({ "action": "status" }));
    assert_eq!(status["sweep"]["active"], true, "{status}");
    assert_eq!(status["range"]["notLooked"], json!([]), "{status}");
    assert!(status["signalCount"].as_u64() >= Some(3), "{status}");
    let history = server.mcp(
        "rf_history",
        &json!({ "startHz": 149_500_000, "endHz": 150_500_000 }),
    );
    assert_eq!(history["range"]["looked"], json!([]), "{history}");
    assert_eq!(history["signalCount"], 0);
    let survey = server.mcp(
        "rf_survey_band",
        &json!({ "startHz": 430_000_000, "endHz": 431_000_000 }),
    );
    assert!(
        survey["error"].as_str().unwrap().contains("sweep"),
        "{survey}"
    );
    assert_eq!(client.ok("sweep.status", Value::Null)["active"], true);

    // A station that stops and starts again is a new record.
    radio.air.a_silent.store(true, Ordering::Relaxed);
    let hops = |c: &mut Client| c.ok("sweep.status", Value::Null)["hops"].as_u64().unwrap();
    let quiet_from = hops(&mut client);
    wait_for("two passes without A", || {
        hops(&mut client) >= quiet_from + 7
    });
    radio.air.a_silent.store(false, Ordering::Relaxed);
    wait_for("A again", || {
        near(&client.signals(since, 144_000_000, 146_000_000), STATION_A).len() == 2
    });
    assert_eq!(
        near(&client.signals(since, 144_000_000, 146_000_000), STATION_B).len(),
        1
    );

    let stopped = client.ok("sweep.stop", Value::Null);
    assert_eq!(stopped["active"], false);
    assert_eq!(stopped["restorePending"], Value::Null);
    let state = client.ok("engine.getState", Value::Null);
    assert_eq!(state["centerFreq"].as_f64(), Some(HOME_HZ as f64));
    assert_eq!(state["sampleRate"].as_f64(), Some(f64::from(HOME_RATE)));
    wait_for("the receiver to go back", || {
        radio.last(1) == HOME_HZ as u32 && radio.last(2) == HOME_RATE
    });
    assert!(client.rpc("sweep.stop", Value::Null).is_err());
}

#[test]
fn a_window_reports_every_channel_and_other_retunes_end_a_sweep() {
    let radio = Radio::start();
    let server = Server::start(&radio);
    let mut client = Client::connect(&server);
    let sweep = json!({ "startHz": 144_000_000, "endHz": 146_000_000 });

    client.ok("recorder.start", json!({}));
    for method in ["sweep.start", "window.watch"] {
        let refused = client.rpc(method, sweep.clone()).expect_err(method);
        assert!(refused.contains("in use"), "{refused}");
    }
    client.ok("recorder.stop", json!({}));
    assert_eq!(
        client.ok("engine.getState", Value::Null)["centerFreq"].as_f64(),
        Some(HOME_HZ as f64)
    );

    let since = now_ms();
    let (ok, text) = server.cli(&["window", "--start", "144100000", "--end", "145900000"]);
    assert!(ok && text.contains("watching"), "{text}");
    thread::sleep(Duration::from_millis(2_500));
    let found = client.signals(since, 144_100_000, 145_900_000);
    assert_eq!(found["range"]["notLooked"].as_array().unwrap().len(), 1);
    // Only the blind spot at the centre of the window is missing.
    assert_eq!(found["range"]["notLooked"][0]["loHz"], 144_994_000);
    for freq in [STATION_A, STATION_B] {
        let records = near(&found, freq);
        assert_eq!(records.len(), 1, "{found}");
        let ms = records[0]["endMs"].as_u64().unwrap() - records[0]["startMs"].as_u64().unwrap();
        assert!(ms >= 1_000 && records[0]["looks"].is_null(), "{records:?}");
        assert!(records[0]["snrDb"].as_f64().unwrap() > 15.0);
    }

    // A retune by anybody ends the sweep: rate back, then where they asked.
    let (ok, text) = server.cli(&["sweep", "--start", "144000000", "--end", "146000000"]);
    assert!(ok, "{text}");
    let window_hz = 145_000_000.0;
    client.ok("tuner.setFrequency", json!({ "freq": 137_900_000 }));
    let status = client.ok("sweep.status", Value::Null);
    assert_eq!(status["active"], false, "{status}");
    assert_eq!(status["ended"], "retuned by a client");
    let state = client.ok("engine.getState", Value::Null);
    assert_eq!(state["centerFreq"].as_f64(), Some(137_900_000.0));
    assert_eq!(state["sampleRate"].as_f64(), Some(2_400_000.0));

    // Stopping the source ends it too, back where it was.
    client.ok("window.watch", json!({ "centerHz": window_hz as u64 }));
    client.ok("sweep.start", sweep);
    client.ok("source.stop", Value::Null);
    let state = client.ok("engine.getState", Value::Null);
    assert_eq!(state["centerFreq"].as_f64(), Some(window_hz));
    assert_eq!(client.ok("sweep.status", Value::Null)["active"], false);
    let refused = client
        .rpc("sweep.start", json!({ "startHz": 1, "endHz": 2 }))
        .expect_err("stopped");
    assert!(refused.contains("stopped"), "{refused}");
    let (ok, text) = server.cli(&["stop"]);
    assert!(!ok && text.contains("no sweep"), "{text}");
}
