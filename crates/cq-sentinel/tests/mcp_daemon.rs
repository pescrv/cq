//! `cq-sentinel mcp` as a client of a running `serve`: both real binaries, `--device sim`,
//! MCP over stdio and a second WebSocket client watching what changes.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

use cq_protocol::MCP_RESPONSE_BUDGET_BYTES;
use serde_json::{json, Value};

const TOKEN: &str = "test-token-0123456789abcdef";
const START_HZ: u64 = 145_775_000;

fn scratch(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cq-mcp-daemon-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn binary(args: &[&str], token: Option<&str>) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cq-sentinel"));
    cmd.args(args)
        .env_remove("CQ_SERVE_TOKEN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(token) = token {
        cmd.env("CQ_SERVE_TOKEN", token);
    }
    cmd
}

struct Serve {
    child: Child,
    port: u16,
}

impl Serve {
    fn start(session: &Path, token: Option<&str>) -> Self {
        Self::start_on("sim", session, token)
    }

    fn start_on(device: &str, session: &Path, token: Option<&str>) -> Self {
        let mut child = binary(
            &[
                "serve",
                "--device",
                device,
                "--port",
                "0",
                "--no-rigctl",
                "--json",
            ],
            token,
        )
        .arg("--session")
        .arg(session)
        .env("CQ_SENTINEL_DATA_DIR", session.with_file_name("data"))
        .spawn()
        .expect("spawn serve");
        let mut ready = String::new();
        BufReader::new(child.stdout.take().expect("stdout"))
            .read_line(&mut ready)
            .expect("ready line");
        let ready: Value = serde_json::from_str(&ready).expect("ready json");
        let port = ready["wsPort"].as_u64().expect("port") as u16;
        Self { child, port }
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Mcp {
    fn start(args: &[&str], token: Option<&str>) -> Self {
        let mut child = binary(&["mcp"], token)
            .args(args)
            .spawn()
            .expect("spawn mcp");
        Self {
            stdin: child.stdin.take().expect("stdin"),
            stdout: BufReader::new(child.stdout.take().expect("stdout")),
            child,
        }
    }

    fn request(&mut self, method: &str, params: &Value) -> Value {
        let req = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        writeln!(self.stdin, "{req}").expect("write");
        let mut line = String::new();
        self.stdout.read_line(&mut line).expect("read");
        serde_json::from_str(&line).expect("JSON-RPC")
    }

    fn tool(&mut self, name: &str, args: &Value) -> (Value, bool) {
        let resp = self.request("tools/call", &json!({ "name": name, "arguments": args }));
        let text = resp["result"]["content"][0]["text"].as_str().expect("text");
        assert!(text.len() <= MCP_RESPONSE_BUDGET_BYTES);
        assert_eq!(resp["result"]["_meta"]["truncated"], false, "{text}");
        (
            serde_json::from_str(text).expect("payload"),
            resp["result"]["isError"].as_bool().expect("isError"),
        )
    }

    fn ok(&mut self, name: &str, args: &Value) -> Value {
        let (payload, is_err) = self.tool(name, args);
        assert!(!is_err, "{name}: {payload}");
        payload
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The second client, standing in for an open Studio.
struct Studio(BufReader<TcpStream>);

impl Studio {
    fn connect(port: u16, token: Option<&str>) -> Self {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("timeout");
        let auth = token.map_or_else(String::new, |t| format!("Authorization: Bearer {t}\r\n"));
        write!(
            stream,
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{auth}\r\n"
        )
        .expect("upgrade");
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).expect("status");
        assert!(line.contains("101"), "{line}");
        while line != "\r\n" {
            line.clear();
            reader.read_line(&mut line).expect("header");
        }
        Self(reader)
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        let mut req = json!({ "id": 7, "method": method });
        if !params.is_null() {
            req["params"] = params;
        }
        let text = req.to_string();
        assert!(text.len() < 126);
        // A zero mask leaves the payload as it is.
        let mut frame = vec![0x81, 0x80 | text.len() as u8, 0, 0, 0, 0];
        frame.extend_from_slice(text.as_bytes());
        self.0.get_mut().write_all(&frame).expect("send");
        loop {
            let mut head = [0u8; 2];
            self.0.read_exact(&mut head).expect("head");
            let len = match head[1] {
                126 => {
                    let mut ext = [0u8; 2];
                    self.0.read_exact(&mut ext).expect("length");
                    usize::from(u16::from_be_bytes(ext))
                }
                127 => {
                    let mut ext = [0u8; 8];
                    self.0.read_exact(&mut ext).expect("length");
                    u64::from_be_bytes(ext) as usize
                }
                n => usize::from(n),
            };
            let mut payload = vec![0; len];
            self.0.read_exact(&mut payload).expect("payload");
            if head[0] & 0x0f == 1 {
                let msg: Value = serde_json::from_slice(&payload).expect("json");
                if msg["id"] == 7 {
                    assert_eq!(msg["ok"], true, "{method}: {msg}");
                    return msg["result"].clone();
                }
            }
        }
    }

    fn state(&mut self) -> Value {
        self.call("engine.getState", Value::Null)
    }

    fn decoder_enabled(&mut self, id: &str) -> bool {
        let state = self.state();
        state["decoders"]
            .as_array()
            .expect("decoders")
            .iter()
            .any(|d| d["instance"] == id && d["enabled"] == true)
    }
}

#[test]
fn mcp_and_a_second_client_share_one_daemon() {
    let dir = scratch("shared");
    let session = dir.join("session.json");
    let session_arg = session.to_str().expect("utf-8");

    // MCP starts first: with no daemon it says so and simulates nothing.
    let mut mcp = Mcp::start(&["--session", session_arg], None);
    let status = mcp.ok("rf_status_and_hardware", &json!({}));
    assert_eq!(status["backend"], "none");
    let (refused, is_err) = mcp.tool("rf_tune", &json!({ "freqHz": START_HZ }));
    assert!(is_err);
    assert!(refused["error"]
        .as_str()
        .unwrap()
        .contains("cq-sentinel serve"));

    // A daemon started afterwards is found without restarting MCP.
    let serve = Serve::start(&session, None);
    let mut studio = Studio::connect(serve.port, None);
    let init = mcp.request("initialize", &json!({}));
    assert_eq!(init["result"]["serverInfo"]["attached"], true);
    assert_eq!(init["result"]["serverInfo"]["simulated"], true);

    let status = mcp.ok("rf_status_and_hardware", &json!({}));
    assert_eq!(status["backend"], "serve");
    assert_eq!(status["running"], true);
    assert_eq!(status["centerFreqHz"], START_HZ);
    assert_eq!(status["simulated"], true);
    assert_eq!(status["otherClients"], 1);
    assert!(status["live"]["capturedSamples"]
        .as_u64()
        .is_some_and(|n| n > 0));
    assert_eq!(status["decoders"]["enabled"], json!([]));

    // MCP changes the receiver; the other client sees it. A VFO left off centre is moved
    // onto the requested frequency.
    studio.call("vfo.setOffset", json!({ "offset": 25_000.0 }));
    let tuned = mcp.ok(
        "rf_tune",
        &json!({ "freqHz": 144_800_000, "mode": "nfm", "bandwidthHz": 16_000 }),
    );
    assert_eq!(tuned["vfoFreqHz"], 144_800_000);
    assert_eq!(tuned["vfoOffsetResetFromHz"], 25_000.0);
    assert_eq!(tuned["previous"]["vfoFreqHz"], START_HZ + 25_000);
    let state = studio.state();
    assert_eq!(state["centerFreq"], 144_800_000.0);
    assert_eq!(state["radio"]["mode"], "NFM");
    assert_eq!(state["radio"]["bandwidth"], 16_000.0);

    // A bad request changes nothing.
    let (bad, is_err) = mcp.tool(
        "rf_tune",
        &json!({ "freqHz": 145_000_000, "mode": "nfm", "bandwidthHz": 900_000 }),
    );
    assert!(is_err, "{bad}");
    assert_eq!(studio.state()["centerFreq"], 144_800_000.0);

    // The other client's change shows up in MCP.
    studio.call("tuner.setFrequency", json!({ "freq": 145_500_000.0 }));
    let status = mcp.ok("rf_status_and_hardware", &json!({}));
    assert_eq!(status["centerFreqHz"], 145_500_000);

    // Decoding borrows the daemon's decoder for the window and gives it back.
    let heard = mcp.ok(
        "rf_decode",
        &json!({ "protocol": "aprs", "durationMs": 500 }),
    );
    assert_eq!(heard["decoderWasAlreadyEnabled"], false);
    assert!(heard["listenedMs"].as_u64().unwrap() >= 500);
    assert_eq!(heard["frequenciesHz"], json!([144_800_000]));
    assert!(!studio.decoder_enabled("aprs"));
    // One that somebody else enabled stays enabled.
    studio.call(
        "decoders.setEnabled",
        json!({ "instance": "aprs", "enabled": true }),
    );
    let heard = mcp.ok(
        "rf_decode",
        &json!({ "protocol": "aprs", "durationMs": 200 }),
    );
    assert_eq!(heard["decoderWasAlreadyEnabled"], true);
    assert!(studio.decoder_enabled("aprs"));

    drop(serve);
    let (gone, is_err) = mcp.tool("rf_tune", &json!({ "freqHz": START_HZ }));
    assert!(is_err, "{gone}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[allow(clippy::too_many_lines)] // one session, step by step
fn mcp_drives_what_studio_shows_and_analyses_through_the_daemon() {
    let dir = scratch("studio");
    let session = dir.join("session.json");
    let serve = Serve::start(&session, None);
    let mut studio = Studio::connect(serve.port, None);
    let mut mcp = Mcp::start(&["--session", session.to_str().expect("utf-8")], None);

    // Settings.
    let set = mcp.ok("rf_tune", &json!({ "squelchDb": -55, "squelch": true }));
    assert_eq!(set["squelch"], true);
    let state = studio.state();
    assert_eq!(state["radio"]["squelchEnabled"], true);
    assert_eq!(state["radio"]["squelchLevel"], -55.0);
    mcp.ok("rf_tune", &json!({ "squelch": false, "gainDb": 20 }));
    assert_eq!(studio.state()["radio"]["squelchEnabled"], false);

    // Listening to the simulator's carrier gives sound, and the receiver is put back.
    let heard = mcp.ok(
        "rf_listen",
        &json!({ "freqHz": START_HZ + 12_500, "mode": "nfm", "durationSec": 1 }),
    );
    assert_eq!(heard["simulated"], true);
    assert!(heard["samples"].as_u64().unwrap() > 24_000, "{heard}");
    assert!(heard["audioRmsDbfs"].as_f64().unwrap() > -30.0, "{heard}");
    assert!(Path::new(heard["audioPath"].as_str().unwrap()).is_file());
    let state = studio.state();
    assert_eq!(state["centerFreq"], START_HZ as f64);
    assert_eq!(state["vfos"][0]["offset"], 0.0);
    assert_eq!(state["recorder"]["active"], false);

    // Activity: a decoder takes the receiver, and Radio gets it back as it was.
    let planes = mcp.ok(
        "rf_activity",
        &json!({ "action": "set", "activity": "adsb" }),
    );
    assert_eq!(planes["activity"], "adsb", "{planes}");
    assert!(studio.decoder_enabled("adsb"));
    assert_eq!(studio.state()["sampleRate"], 2_048_000.0);
    let back = mcp.ok(
        "rf_activity",
        &json!({ "action": "set", "activity": "radio" }),
    );
    assert_eq!(back["activity"], "radio");
    assert_eq!(back["previousTuningRestored"], true);
    assert!(!studio.decoder_enabled("adsb"));
    assert_eq!(studio.state()["centerFreq"], START_HZ as f64);
    let (bad, is_err) = mcp.tool("rf_activity", &json!({ "action": "set", "activity": "x" }));
    assert!(is_err, "{bad}");

    // Survey and identify record on the daemon and leave no file behind.
    let data = dir.join("data");
    let iq_files = || {
        std::fs::read_dir(&data)
            .expect("data dir")
            .filter(|e| {
                let name = e.as_ref().expect("entry").file_name();
                name.to_string_lossy().starts_with("cq-iq-")
            })
            .count()
    };
    let survey = mcp.ok(
        "rf_survey_band",
        &json!({ "startHz": START_HZ - 100_000, "endHz": START_HZ + 100_000 }),
    );
    assert_eq!(survey["retuned"], false, "{survey}");
    assert_eq!(survey["simulated"], true);
    assert_ne!(survey["peaks"], json!([]));
    let found = mcp.ok("rf_identify_signal", &json!({ "freqHz": 145_000_000 }));
    assert_eq!(found["retuned"], true, "{found}");
    assert!(found["samplesProcessed"].as_u64().unwrap() > 0);
    assert_eq!(studio.state()["centerFreq"], START_HZ as f64);
    assert_eq!(iq_files(), 0);

    // While something decodes, nothing may take the receiver elsewhere.
    mcp.ok(
        "rf_activity",
        &json!({ "action": "set", "activity": "aprs" }),
    );
    let before = studio.state()["centerFreq"].clone();
    let (refused, is_err) = mcp.tool("rf_identify_signal", &json!({ "freqHz": 100_000_000 }));
    assert!(is_err, "{refused}");
    assert_eq!(studio.state()["centerFreq"], before);
    mcp.ok(
        "rf_activity",
        &json!({ "action": "set", "activity": "radio" }),
    );

    // Recordings.
    let started = mcp.ok("rf_record_replay", &json!({ "action": "sigmf_start" }));
    assert_eq!(started["recording"]["iq"], true);
    assert_eq!(studio.state()["sigmf"]["active"], true);
    let (busy, is_err) = mcp.tool(
        "rf_activity",
        &json!({ "action": "set", "activity": "adsb" }),
    );
    assert!(is_err, "{busy}");
    std::thread::sleep(Duration::from_millis(500));
    let stopped = mcp.ok("rf_record_replay", &json!({ "action": "sigmf_stop" }));
    assert_eq!(stopped["recording"]["iq"], false);
    assert!(stopped["result"]["samples"].as_u64().unwrap() > 0);
    let path = stopped["result"]["dataPath"].as_str().unwrap();
    assert!(Path::new(path).is_file());
    let list = mcp.ok("rf_record_replay", &json!({ "action": "list" }));
    let name = Path::new(path).file_name().unwrap().to_str().unwrap();
    assert!(list["files"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["name"] == name));

    // No picture was received: an error, not an empty image.
    let (none, is_err) = mcp.tool("rf_picture", &json!({}));
    assert!(is_err, "{none}");

    drop(serve);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_daemon_token_comes_from_the_environment() {
    let dir = scratch("token");
    let session = dir.join("session.json");
    let session_arg = session.to_str().expect("utf-8");
    let serve = Serve::start(&session, Some(TOKEN));
    let url = format!("ws://127.0.0.1:{}", serve.port);

    for args in [["--session", session_arg], ["--server", url.as_str()]] {
        let mut mcp = Mcp::start(&args, Some(TOKEN));
        assert_eq!(
            mcp.ok("rf_status_and_hardware", &json!({}))["running"],
            true
        );
        for wrong in [None, Some("another-token-0123456789")] {
            let mut mcp = Mcp::start(&args, wrong);
            let (refused, is_err) = mcp.tool("rf_status_and_hardware", &json!({}));
            assert!(is_err);
            let text = refused["error"].as_str().unwrap();
            assert!(text.contains("CQ_SERVE_TOKEN"), "{text}");
            assert!(!text.contains("another-token"), "{text}");
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn rf_decode_returns_what_the_daemon_decodes() {
    const APRS_HZ: u64 = 144_800_000;
    let dir = scratch("decode");
    let session = dir.join("session.json");
    let (meta, _) = common::write_aprs_sigmf(&dir, 256_000, APRS_HZ);
    let serve = Serve::start_on(&format!("sigmf://{}", meta.display()), &session, None);
    let mut studio = Studio::connect(serve.port, None);
    let mut mcp = Mcp::start(&["--session", session.to_str().expect("utf-8")], None);

    // The recording plays once, from when serve starts; the window covers it.
    let heard = mcp.ok(
        "rf_decode",
        &json!({ "protocol": "aprs", "freqHz": APRS_HZ, "durationMs": 6000 }),
    );
    assert!(
        heard["frameCount"].as_u64().is_some_and(|n| n > 0),
        "{heard}"
    );
    let message = heard["frames"][0]["message"].as_str().expect("message");
    assert!(message.contains('>'), "{message}");
    assert!(!studio.decoder_enabled("aprs"));
    println!("{heard}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn rf_history_says_what_was_monitored_and_what_was_on_air() {
    let dir = scratch("history");
    let session = dir.join("session.json");
    let serve = Serve::start(&session, Some(TOKEN));
    let session = session.to_str().expect("path");
    let mut mcp = Mcp::start(&["--session", session], Some(TOKEN));
    // Long enough for the detector to report the simulator's carrier.
    std::thread::sleep(Duration::from_secs(2));

    let history = mcp.ok("rf_history", &json!({}));
    assert_eq!(history["simulated"], true, "{history}");
    assert!(history["monitoredSeconds"].as_f64().expect("seconds") >= 1.0);
    let lo = history["monitored"][0]["loHz"].as_u64().expect("lo");
    let hi = history["monitored"][0]["hiHz"].as_u64().expect("hi");
    assert!(lo < START_HZ && START_HZ < hi, "{history}");
    assert_eq!(history["monitoredDecoders"], json!([]));
    assert_eq!(history["messageCount"], 0);
    assert_eq!(history["lastPicture"], Value::Null);
    let signals = history["signals"].as_array().expect("signals");
    // The three carriers of the simulator, and nothing at the centre.
    let mut freqs: Vec<u64> = signals
        .iter()
        .map(|s| s["freqHz"].as_u64().expect("freq"))
        .collect();
    freqs.sort_unstable();
    let carriers = [START_HZ - 120_000, START_HZ + 12_500, START_HZ + 185_000];
    assert_eq!(freqs.len(), carriers.len(), "{history}");
    for (freq, carrier) in freqs.iter().zip(carriers) {
        assert!(freq.abs_diff(carrier) <= 2_000, "{history}");
    }
    assert!(signals
        .iter()
        .all(|s| s["ongoing"] == true && s["simulated"] == true));
    // The largest request still fits one tool answer (checked by `tool`).
    mcp.ok("rf_history", &json!({ "kind": "coverage", "limit": 20 }));
    let (refused, is_error) = mcp.tool("rf_history", &json!({ "sinceMinutes": -1 }));
    assert!(is_error, "{refused}");
    drop(serve);

    let (gone, is_error) = mcp.tool("rf_history", &json!({}));
    assert!(is_error, "{gone}");
}
