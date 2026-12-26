//! Exhaustive CLI QA matrix verifying all 10 `cq-sentinel` subcommands,
//! flag aliases (`--rate` -> `--sample-rate`), `--device` wiring on `record`/`watch`,
//! structured JSON error payloads on invalid inputs, `serve` WS + `rigctl` + shutdown,
//! `mcp` JSON-RPC RX-only safety guard, and clean `BrokenPipe` handling (no exit 101 panic).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cq_protocol::DoctorReport;
use serde_json::{json, Value};

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_cq-sentinel")
}

fn temp_path(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    std::env::temp_dir().join(format!("cq-sentinel-qa-{nanos}-{name}"))
}

fn run_cmd(args: &[&str]) -> std::process::Output {
    Command::new(bin_path())
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("failed to execute {args:?}: {e}"))
}

fn assert_json_error(args: &[&str], expected_cmd: &str) -> Value {
    let out = run_cmd(args);
    assert!(
        !out.status.success(),
        "expected non-zero exit for {args:?}, got {:?}",
        out.status
    );
    let val: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "expected structured JSON error on stdout for {args:?}, got err={e}, stdout={}, stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    });
    assert_eq!(
        val["command"].as_str(),
        Some(expected_cmd),
        "unexpected command field in {val}"
    );
    assert!(
        val["error"].as_str().is_some_and(|s| !s.is_empty()),
        "missing non-empty error field in {val}"
    );
    val
}

fn write_synthetic_pcm16_wav(path: &Path, sample_rate: u32, samples: &[i16]) {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let byte_rate = sample_rate * 2;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&1u16.to_le_bytes()); // mono
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&byte_rate.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes()); // block align
    buf.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for s in samples {
        buf.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, buf).expect("write synthetic wav");
}

fn send_ws_masked_text(stream: &mut TcpStream, text: &str) {
    let payload = text.as_bytes();
    let mask = [0x12u8, 0x34, 0x56, 0x78];
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x81);
    if payload.len() <= 125 {
        frame.push(0x80 | (payload.len() as u8));
    } else {
        frame.push(0x80 | 0x7e);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    for (i, &b) in payload.iter().enumerate() {
        frame.push(b ^ mask[i & 3]);
    }
    stream.write_all(&frame).expect("send ws text");
    stream.flush().expect("flush ws text");
}

fn read_ws_server_frame(reader: &mut BufReader<TcpStream>) -> (u8, Vec<u8>) {
    let mut hdr = [0u8; 2];
    reader.read_exact(&mut hdr).expect("read ws header");
    let opcode = hdr[0] & 0x0f;
    let mut len = u64::from(hdr[1] & 0x7f);
    if len == 126 {
        let mut ext = [0u8; 2];
        reader.read_exact(&mut ext).expect("read ext16");
        len = u64::from(u16::from_be_bytes(ext));
    } else if len == 127 {
        let mut ext = [0u8; 8];
        reader.read_exact(&mut ext).expect("read ext64");
        len = u64::from_be_bytes(ext);
    }
    let mut payload = vec![0u8; len as usize];
    reader.read_exact(&mut payload).expect("read ws payload");
    (opcode, payload)
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn qa_doctor_and_fix_json() {
    let out = run_cmd(&["doctor", "--json"]);
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: DoctorReport = serde_json::from_slice(&out.stdout).expect("DoctorReport JSON");
    assert!(report.healthy);
    assert!(report.checks.iter().any(|c| c.id == "engine_selftest"));

    let fix_out = run_cmd(&["doctor", "--fix", "--json"]);
    assert!(
        fix_out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&fix_out.stderr)
    );
    let fix_report: DoctorReport =
        serde_json::from_slice(&fix_out.stdout).expect("DoctorReport fix JSON");
    assert!(fix_report.healthy);
    let plan = fix_report
        .checks
        .iter()
        .find(|c| c.id == "doctor_fix_plan")
        .expect("doctor_fix_plan");
    assert!(plan.summary.contains("[dry-run]"));
}

#[test]
fn qa_spectrum_rate_alias_and_errors() {
    let out = run_cmd(&[
        "spectrum",
        "--freq",
        "145775000",
        "--rate",
        "2048000",
        "--fft-size",
        "512",
        "--json",
    ]);
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let val: Value = serde_json::from_slice(&out.stdout).expect("spectrum JSON");
    assert_eq!(val["command"], "spectrum");
    assert_eq!(val["sampleRateHz"], 2_048_000);
    assert!(val["peaks"].is_array());
    assert!(val["autoId"].is_object());

    assert_json_error(&["spectrum", "--sample-rate", "0", "--json"], "spectrum");
    assert_json_error(
        &["spectrum", "--device", "invalid://foo", "--json"],
        "spectrum",
    );
}

#[test]
fn qa_tune_rate_alias_and_errors() {
    let wav = temp_path("tune-qa.wav");
    let wav_str = wav.to_str().expect("utf8 path");
    let out = run_cmd(&[
        "tune",
        "--freq",
        "145775000",
        "--mode",
        "nfm",
        "--rate",
        "1024000",
        "--duration",
        "0.05",
        "--output",
        wav_str,
        "--json",
    ]);
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let val: Value = serde_json::from_slice(&out.stdout).expect("tune JSON");
    assert_eq!(val["command"], "tune");
    assert_eq!(val["sampleRateHz"], 1_024_000);
    assert!(wav.exists(), "expected WAV output file");
    let _ = std::fs::remove_file(&wav);

    assert_json_error(&["tune", "--duration=-1", "--json"], "tune");
    assert_json_error(&["tune", "--rate", "0", "--json"], "tune");
}

#[test]
fn qa_scan_rate_alias_ndjson_and_errors() {
    let out = run_cmd(&[
        "scan",
        "--start",
        "144000000",
        "--end",
        "146000000",
        "--rate",
        "2048000",
        "--threshold-db",
        "3.0",
        "--json",
    ]);
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("utf8 stdout");
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let hit: Value = serde_json::from_str(line).expect("valid NDJSON hit");
        assert!(hit["peakFreqHz"].is_number());
    }

    assert_json_error(
        &[
            "scan",
            "--start",
            "146000000",
            "--end",
            "144000000",
            "--json",
        ],
        "scan",
    );
    assert_json_error(&["scan", "--rate", "0", "--json"], "scan");
}

#[test]
fn qa_decode_help_list_synthetic_and_errors() {
    let help = run_cmd(&["decode", "--help"]);
    assert!(help.status.success());
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains("--decoder"));
    assert!(help_text.contains("--sample-rate"));

    let list = run_cmd(&["decode", "--list", "--json"]);
    assert!(list.status.success());
    let list_val: Value = serde_json::from_slice(&list.stdout).expect("decode list JSON");
    assert!(list_val["decoders"]
        .as_array()
        .is_some_and(|a| !a.is_empty()));

    // Synthetic WAV decode (APRS)
    let wav = temp_path("decode-aprs.wav");
    let sr = 48_000u32;
    let samples: Vec<i16> = (0..sr / 2)
        .map(|i| {
            let t = i as f32 / sr as f32;
            ((2.0 * std::f32::consts::PI * 1200.0 * t).sin() * 8_000.0) as i16
        })
        .collect();
    write_synthetic_pcm16_wav(&wav, sr, &samples);
    let out = run_cmd(&[
        "decode",
        "--decoder",
        "aprs",
        "--input",
        wav.to_str().expect("utf8"),
        "--rate",
        "48000",
        "--json",
    ]);
    let _ = std::fs::remove_file(&wav);
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let val: Value = serde_json::from_slice(&out.stdout).expect("decode JSON");
    assert_eq!(val["command"], "decode");
    assert_eq!(val["decoder"], "aprs");
    assert_eq!(val["sampleRateHz"], 48_000);
    assert!(val["events"].is_array());

    // Synthetic device decode with --rate alias
    let live = run_cmd(&[
        "decode",
        "--decoder",
        "adsb",
        "--rate",
        "2048000",
        "--duration-ms",
        "200",
        "--json",
    ]);
    assert!(live.status.success());
    let live_val: Value = serde_json::from_slice(&live.stdout).expect("adsb decode JSON");
    assert_eq!(live_val["decoder"], "adsb");

    assert_json_error(&["decode", "--decoder", "nonexistent", "--json"], "decode");
    assert_json_error(
        &[
            "decode",
            "--decoder",
            "aprs",
            "--input",
            "dummy.wav",
            "--device",
            "sim",
            "--json",
        ],
        "decode",
    );
}

#[test]
fn qa_sat_json_and_errors() {
    // Predictions need elements: without a file there is an error, not 2025's NOAA 19.
    let err = assert_json_error(&["sat", "--hours", "12", "--json"], "sat");
    assert!(err["error"].as_str().unwrap_or("").contains("--tle"));

    let out = run_cmd(&["sat", "--demo", "--hours", "12", "--min-el", "10", "--json"]);
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let val: Value = serde_json::from_slice(&out.stdout).expect("sat JSON");
    assert_eq!(val["command"], "sat");
    assert_eq!(val["demo"], true);
    let passes = val["passes"].as_array().expect("passes");
    assert_ne!(passes, &[] as &[Value]);
    assert!(passes[0]["aosUtc"]
        .as_str()
        .is_some_and(|t| t.ends_with('Z')));

    assert_json_error(&["sat", "--demo", "--lat", "999", "--json"], "sat");

    // Western and southern coordinates are negative and must work without `=`.
    let west = run_cmd(&[
        "sat", "--demo", "--lat", "-33.9", "--lon", "-0.03", "--json",
    ]);
    assert!(
        west.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&west.stderr)
    );
}

#[test]
fn qa_record_device_rate_alias_and_errors() {
    let stem = temp_path("record-qa");
    let stem_str = stem.to_str().expect("utf8");
    let out = run_cmd(&[
        "record",
        "--freq",
        "145775000",
        "--rate",
        "1024000",
        "--duration",
        "0.05",
        "--device",
        "sim",
        "--output",
        stem_str,
        "--json",
    ]);
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let val: Value = serde_json::from_slice(&out.stdout).expect("record JSON");
    assert_eq!(val["command"], "record");
    assert_eq!(val["device"], "sim:0");
    assert_eq!(val["sampleRateHz"], 1_024_000);
    assert!(val["samplesWritten"].as_u64().is_some_and(|n| n > 0));
    if let Some(meta) = val["metaPath"].as_str() {
        let _ = std::fs::remove_file(meta);
    }
    if let Some(data) = val["dataPath"].as_str() {
        let _ = std::fs::remove_file(data);
    }

    assert_json_error(&["record", "--device", "bad://host", "--json"], "record");
    assert_json_error(&["record", "--duration", "0", "--json"], "record");
}

#[test]
fn qa_watch_device_rate_alias_and_errors() {
    let out = run_cmd(&[
        "watch",
        "--freq",
        "145775000",
        "--rate",
        "1024000",
        "--device",
        "sim",
        "--ticks",
        "2",
        "--json",
    ]);
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("utf8");
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    assert!(
        !lines.is_empty(),
        "watch --json should emit NDJSON lifecycle events"
    );
    for line in lines {
        let ev: Value = serde_json::from_str(line).expect("valid watch NDJSON event");
        assert!(ev.is_object());
    }

    assert_json_error(&["watch", "--device", "bad://host", "--json"], "watch");
    assert_json_error(&["watch", "--rate", "0", "--json"], "watch");
}

#[test]
fn qa_mcp_initialize_tools_call_and_rx_only_guard() {
    let mut child = ChildGuard(
        Command::new(bin_path())
            .args(["mcp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn mcp"),
    );

    let mut stdin = child.0.stdin.take().expect("stdin");
    let stdout = child.0.stdout.take().expect("stdout");
    let mut reader = BufReader::new(stdout);

    let requests = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2024-11-05" } }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "rf_status_and_hardware", "arguments": {} } }),
        json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "rf_tx_loopback", "arguments": { "action": "arm" } } }),
    ];
    for req in &requests {
        writeln!(stdin, "{req}").expect("write request");
    }
    stdin.flush().expect("flush requests");
    drop(stdin);

    let mut responses = Vec::new();
    let mut line = String::new();
    while reader.read_line(&mut line).expect("read line") > 0 {
        responses.push(serde_json::from_str::<Value>(&line).expect("valid JSON-RPC response"));
        line.clear();
    }
    assert_eq!(responses.len(), 4);
    assert_eq!(responses[0]["result"]["serverInfo"]["name"], "cq-sentinel");
    assert_eq!(
        responses[0]["result"]["serverInfo"]["safetyMode"],
        "rx_only"
    );
    assert!(responses[1]["result"]["tools"]
        .as_array()
        .is_some_and(|a| !a.is_empty()));
    assert_eq!(responses[2]["result"]["isError"], Value::Bool(false));
    assert_eq!(
        responses[3]["result"]["isError"],
        Value::Bool(true),
        "RX-only mode must reject rf_tx_loopback arm"
    );
}

#[test]
fn qa_serve_ws_rigctl_and_shutdown() {
    let session = temp_path("serve-qa-session.json");
    let mut child = ChildGuard(
        Command::new(bin_path())
            .args([
                "serve",
                "--device",
                "sim",
                "--port",
                "0",
                "--rigctl-port",
                "0",
                "--session",
                session.to_str().expect("utf8"),
                "--json",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn serve"),
    );

    let stdout = child.0.stdout.take().expect("serve stdout");
    let mut reader = BufReader::new(stdout);
    let mut ready_line = String::new();
    reader.read_line(&mut ready_line).expect("read ready line");
    let ready: Value = serde_json::from_str(&ready_line).expect("valid ready JSON");
    let ws_port = ready["wsPort"].as_u64().expect("wsPort") as u16;
    let rigctl_port = ready["rigctlPort"].as_u64().expect("rigctlPort") as u16;

    // 1. Verify rigctl responds to get_freq (`f`)
    let mut rig =
        TcpStream::connect(("127.0.0.1", rigctl_port)).expect("connect rigctl tcp server");
    rig.set_read_timeout(Some(Duration::from_secs(3))).ok();
    rig.write_all(b"f\n").expect("send rigctl f");
    rig.flush().expect("flush rigctl");
    let mut rig_buf = String::new();
    BufReader::new(rig)
        .read_line(&mut rig_buf)
        .expect("read rigctl freq");
    let parsed_freq: f64 = rig_buf.trim().parse().expect("numeric rigctl frequency");
    assert!(parsed_freq > 0.0);

    // 2. Verify WebSocket handshake + bridge.ping RPC
    let mut ws = TcpStream::connect(("127.0.0.1", ws_port)).expect("connect ws");
    ws.set_read_timeout(Some(Duration::from_secs(3))).ok();
    let req = format!(
        "GET / HTTP/1.1\r\nHost: 127.0.0.1:{ws_port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    ws.write_all(req.as_bytes()).expect("send ws upgrade");
    ws.flush().expect("flush ws upgrade");

    let mut ws_reader = BufReader::new(ws.try_clone().expect("clone ws"));
    let mut status_line = String::new();
    ws_reader
        .read_line(&mut status_line)
        .expect("read ws status");
    assert!(status_line.contains("101"), "expected 101: {status_line}");
    loop {
        let mut hdr = String::new();
        ws_reader.read_line(&mut hdr).expect("read ws hdr");
        if hdr == "\r\n" || hdr.is_empty() {
            break;
        }
    }

    send_ws_masked_text(
        &mut ws,
        &json!({ "id": 1, "method": "bridge.ping" }).to_string(),
    );
    let mut got_pong = false;
    for _ in 0..8 {
        let (opcode, payload) = read_ws_server_frame(&mut ws_reader);
        if opcode == 1 {
            let val: Value = serde_json::from_slice(&payload).expect("rpc json");
            if val["id"] == 1 {
                assert_eq!(val["ok"], Value::Bool(true));
                assert_eq!(val["result"]["pong"], Value::Bool(true));
                got_pong = true;
                break;
            }
        }
    }
    assert!(got_pong, "did not receive bridge.ping pong over WebSocket");

    // 3. Clean teardown
    let _ = child.0.kill();
    let _ = child.0.wait();
    let _ = std::fs::remove_file(&session);
}

#[test]
fn qa_broken_pipe_exits_zero_without_panic() {
    for args in [
        &["decode", "--list", "--json"][..],
        &["spectrum", "--json"][..],
        &["watch", "--device", "sim", "--ticks", "3", "--json"][..],
    ] {
        let mut child = Command::new(bin_path())
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| panic!("spawn {args:?}: {e}"));

        // Close stdout immediately (simulating `| head -c 16`) to trigger BrokenPipe.
        let stdout = child.stdout.take().expect("stdout");
        drop(stdout);

        let output = child.wait_with_output().expect("wait child");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(0),
            "expected clean exit code 0 on BrokenPipe for {args:?}, got {:?}, stderr={stderr}",
            output.status
        );
        assert!(
            !stderr.contains("panicked") && !stderr.contains("BrokenPipe"),
            "unexpected panic on BrokenPipe for {args:?}: stderr={stderr}"
        );
    }
}

#[test]
fn qa_record_is_not_capped_at_60_seconds_and_rejects_bad_durations() {
    // A 15 minute pass, at a low rate so the simulated capture stays small.
    let stem = temp_path("record-900s");
    let out = run_cmd(&[
        "record",
        "--rate",
        "8000",
        "--duration",
        "900",
        "--device",
        "sim",
        "--output",
        stem.to_str().expect("utf8"),
        "--json",
    ]);
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let val: Value = serde_json::from_slice(&out.stdout).expect("record JSON");
    assert_eq!(val["samplesWritten"], 900 * 8_000);
    assert_eq!(val["simulated"], true);
    assert!(val.get("interrupted").is_none());
    let data = val["dataPath"].as_str().expect("dataPath");
    let meta = val["metaPath"].as_str().expect("metaPath");
    assert_eq!(
        std::fs::metadata(data).expect("data").len(),
        4 * 900 * 8_000
    );
    let _ = std::fs::remove_file(data);
    let _ = std::fs::remove_file(meta);

    for bad in ["3601", "-1", "inf", "nan", "0.00001"] {
        let duration = format!("--duration={bad}");
        assert_json_error(&["record", "--rate", "8000", &duration, "--json"], "record");
    }
}

#[cfg(unix)]
#[test]
fn qa_record_finalizes_its_files_on_sigterm() {
    let stem = temp_path("record-sigterm");
    let data = PathBuf::from(format!("{}.sigmf-data", stem.display()));
    let meta = PathBuf::from(format!("{}.sigmf-meta", stem.display()));
    let child = Command::new(bin_path())
        .args([
            "record",
            "--rate",
            "200000",
            "--duration",
            "3600",
            "--device",
            "sim",
            "--output",
            stem.to_str().expect("utf8"),
            "--json",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn record");
    for _ in 0..500 {
        if std::fs::metadata(&data).is_ok_and(|m| m.len() > 0) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let killed = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .expect("kill");
    assert!(killed.success());
    let out = child.wait_with_output().expect("wait");
    assert_eq!(out.status.code(), Some(130), "{:?}", out.status);
    let val: Value = serde_json::from_slice(&out.stdout).expect("record JSON");
    assert_eq!(val["interrupted"], true);
    let samples = val["samplesWritten"].as_u64().expect("samples");
    assert!(samples > 0 && samples < 3_600 * 200_000);
    assert_eq!(std::fs::metadata(&data).expect("data").len(), 4 * samples);
    assert!(std::fs::metadata(&meta).expect("meta").len() > 0);
    let _ = std::fs::remove_file(data);
    let _ = std::fs::remove_file(meta);
}

#[test]
fn qa_spectrum_labels_simulated_data() {
    let out = run_cmd(&["spectrum", "--json"]);
    assert!(out.status.success());
    let val: Value = serde_json::from_slice(&out.stdout).expect("spectrum JSON");
    assert_eq!(val["simulated"], true);
}
