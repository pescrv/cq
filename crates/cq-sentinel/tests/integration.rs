//! Hardware-free integration tests for `cq-sentinel` using `SimDevice`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cq_protocol::{SaudFrame, SconFrame, SfftFrame, SimgFrame, SmtrFrame, WireFrame};
use serde_json::{json, Value};

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_cq-sentinel")
}

fn temp_path(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    std::env::temp_dir().join(format!("cq-sentinel-test-{nanos}-{name}"))
}

fn send_ws_masked_text(stream: &mut TcpStream, text: &str) {
    let payload = text.as_bytes();
    let mask = [0x11u8, 0x22, 0x33, 0x44];
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x81); // FIN + text opcode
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
fn doctor_json_and_fix_dry_run() {
    let output = Command::new(bin_path())
        .args(["doctor", "--json", "--fix"])
        .output()
        .expect("run doctor");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let report: Value = serde_json::from_slice(&output.stdout).expect("valid DoctorReport JSON");
    assert_eq!(report["healthy"], Value::Bool(true));

    let checks = report["checks"].as_array().expect("checks array");
    let ids: Vec<&str> = checks.iter().filter_map(|c| c["id"].as_str()).collect();
    assert!(ids.contains(&"hw_backends"), "missing hw_backends: {ids:?}");
    assert!(
        ids.contains(&"engine_selftest"),
        "missing engine_selftest: {ids:?}"
    );
    assert!(
        ids.contains(&"doctor_fix_plan"),
        "missing doctor_fix_plan: {ids:?}"
    );
}

#[test]
fn mcp_initialize_tools_list_and_rx_only_safety_guard() {
    let mut child = Command::new(bin_path())
        .args(["mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn mcp");

    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let mut reader = BufReader::new(stdout);

    let requests = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2024-11-05" } }),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "rf_tx_loopback", "arguments": { "action": "arm" } } }),
        json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "rf_tx_loopback", "arguments": { "action": "status" } } }),
        json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "rf_satellite", "arguments": { "action": "capture", "satellite": "METEOR-M2 3" } } }),
    ];
    for req in &requests {
        writeln!(stdin, "{req}").expect("write mcp req");
    }
    stdin.flush().expect("flush mcp reqs");

    let mut read_json = || -> Value {
        let mut line = String::new();
        reader.read_line(&mut line).expect("read mcp line");
        serde_json::from_str(&line).expect("valid mcp json")
    };

    // 1. initialize
    let init = read_json();
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["serverInfo"]["name"], "cq-sentinel");
    assert_eq!(init["result"]["serverInfo"]["safetyMode"], "rx_only");

    // (notifications/initialized produces no response)

    // 2. tools/list
    let tools_resp = read_json();
    assert_eq!(tools_resp["id"], 2);
    let tools = tools_resp["result"]["tools"]
        .as_array()
        .expect("tools array");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"rf_status_and_hardware"));
    assert!(names.contains(&"rf_survey_band"));
    assert!(names.contains(&"rf_tx_loopback"));
    assert!(names.contains(&"rf_job_status"));
    assert!(names.contains(&"rf_job_cancel"));

    // 3. RX-only guard MUST block arm
    let arm_resp = read_json();
    assert_eq!(arm_resp["id"], 3);
    assert_eq!(arm_resp["result"]["isError"], Value::Bool(true));
    let arm_text = arm_resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or("");
    assert!(
        arm_text.contains("RX-only"),
        "expected RX-only block, got: {arm_text}"
    );

    // 4. status reports realRfTxAllowed == false
    let status_resp = read_json();
    assert_eq!(status_resp["id"], 4);
    assert_eq!(status_resp["result"]["isError"], Value::Bool(false));
    let status_text = status_resp["result"]["content"][0]["text"]
        .as_str()
        .expect("text");
    let status_json: Value = serde_json::from_str(status_text).expect("status json");
    assert_eq!(status_json["realRfTxAllowed"], Value::Bool(false));
    assert_eq!(status_json["safetyMode"], "rx_only");

    // 5. async satellite capture returns jobId -> poll -> cancel
    let cap_resp = read_json();
    assert_eq!(cap_resp["id"], 5);
    let cap_text = cap_resp["result"]["content"][0]["text"]
        .as_str()
        .expect("cap text");
    let cap_json: Value = serde_json::from_str(cap_text).expect("cap json");
    let job_id = cap_json["jobId"].as_str().expect("jobId").to_string();

    writeln!(
        stdin,
        "{}",
        json!({ "jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": { "name": "rf_job_cancel", "arguments": { "jobId": job_id } } })
    )
    .expect("write cancel");
    stdin.flush().expect("flush cancel");
    let cancel_resp = read_json();
    assert_eq!(cancel_resp["id"], 6);
    assert_eq!(cancel_resp["result"]["isError"], Value::Bool(false));

    drop(stdin);
    let status = child.wait().expect("wait mcp");
    assert!(status.success());
}

#[test]
fn cli_subcommands_run_hardware_free() {
    let spec = Command::new(bin_path())
        .args(["spectrum", "--fft-size", "256", "--json"])
        .output()
        .expect("spectrum");
    assert!(spec.status.success());
    let spec_json: Value = serde_json::from_slice(&spec.stdout).expect("spectrum json");
    assert_eq!(spec_json["command"], "spectrum");
    assert!(spec_json["noiseFloorDbfs"].as_f64().is_some());

    let tune = Command::new(bin_path())
        .args(["tune", "--duration", "0.05", "--json"])
        .output()
        .expect("tune");
    assert!(tune.status.success());
    let tune_json: Value = serde_json::from_slice(&tune.stdout).expect("tune json");
    assert_eq!(tune_json["command"], "tune");

    let dec_list = Command::new(bin_path())
        .args(["decode", "--list", "--json"])
        .output()
        .expect("decode --list");
    assert!(dec_list.status.success());
    let dec_json: Value = serde_json::from_slice(&dec_list.stdout).expect("decode list json");
    assert_eq!(dec_json["decoders"].as_array().expect("decoders").len(), 13);

    let sat = Command::new(bin_path())
        .args(["sat", "--hours", "12", "--json"])
        .output()
        .expect("sat");
    assert!(sat.status.success());
    let sat_json: Value = serde_json::from_slice(&sat.stdout).expect("sat json");
    assert_eq!(sat_json["satellite"], "NOAA 19");

    let watch = Command::new(bin_path())
        .args(["watch", "--ticks", "2", "--json"])
        .output()
        .expect("watch");
    assert!(watch.status.success());
    let watch_lines = String::from_utf8_lossy(&watch.stdout);
    assert!(watch_lines.contains("\"started\""));
    assert!(watch_lines.contains("\"stopped\""));

    let sigmf_stem = temp_path("record");
    let rec = Command::new(bin_path())
        .args([
            "record",
            "--duration",
            "0.05",
            "--output",
            sigmf_stem.to_str().expect("utf8 path"),
            "--json",
        ])
        .output()
        .expect("record");
    assert!(rec.status.success());
    let rec_json: Value = serde_json::from_slice(&rec.stdout).expect("record json");
    let meta_path = rec_json["metaPath"].as_str().expect("metaPath");
    let data_path = rec_json["dataPath"].as_str().expect("dataPath");
    assert!(std::path::Path::new(meta_path).exists());
    assert!(std::path::Path::new(data_path).exists());
    let _ = std::fs::remove_file(meta_path);
    let _ = std::fs::remove_file(data_path);
}

#[test]
#[allow(clippy::too_many_lines)]
fn serve_ws_handshake_frames_and_rigctl_tcp_round_trip() {
    let session_file = temp_path("session.json");
    let mut child = Command::new(bin_path())
        .args([
            "serve",
            "--port",
            "0",
            "--rigctl-port",
            "0",
            "--json",
            "--session",
            session_file.to_str().expect("utf8 session path"),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn serve");

    let stdout = child.stdout.take().expect("serve stdout");
    let _guard = ChildGuard(child);

    let mut ready_reader = BufReader::new(stdout);
    let mut ready_line = String::new();
    ready_reader
        .read_line(&mut ready_line)
        .expect("read ready line");
    let ready: Value = serde_json::from_str(&ready_line).expect("valid ready json");
    let ws_port = ready["wsPort"].as_u64().expect("wsPort") as u16;
    let rigctl_port = ready["rigctlPort"].as_u64().expect("rigctlPort") as u16;

    // Verify session.json discovery file was written.
    assert!(session_file.exists(), "session.json should exist");

    // --- 1. rigctl TCP round-trip ---
    let mut rig = TcpStream::connect(("127.0.0.1", rigctl_port)).expect("connect rigctl");
    rig.set_read_timeout(Some(Duration::from_secs(2)))
        .expect("timeout");
    let mut rig_reader = BufReader::new(rig.try_clone().expect("clone rig"));

    let rig_cmd =
        |rig: &mut TcpStream, rig_reader: &mut BufReader<TcpStream>, cmd: &str| -> String {
            writeln!(rig, "{cmd}").expect("write rigctl");
            rig.flush().expect("flush rigctl");
            let mut line = String::new();
            rig_reader.read_line(&mut line).expect("read rigctl reply");
            line
        };

    assert_eq!(
        rig_cmd(&mut rig, &mut rig_reader, "F 145500000"),
        "RPRT 0\n"
    );
    assert_eq!(rig_cmd(&mut rig, &mut rig_reader, "f"), "145500000\n");
    assert_eq!(
        rig_cmd(&mut rig, &mut rig_reader, "\\chk_vfo"),
        "CHKVFO 0\n"
    );
    assert_eq!(rig_cmd(&mut rig, &mut rig_reader, "M FM 12500"), "RPRT 0\n");
    assert_eq!(rig_cmd(&mut rig, &mut rig_reader, "m"), "FM\n");
    let mut pb_line = String::new();
    rig_reader.read_line(&mut pb_line).expect("read passband");
    assert_eq!(pb_line, "12500\n");
    let _ = rig_cmd(&mut rig, &mut rig_reader, "q");

    // --- 2. WebSocket handshake + RPC + binary frames ---
    let mut ws_stream = TcpStream::connect(("127.0.0.1", ws_port)).expect("connect ws");
    ws_stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("timeout");
    write!(
        ws_stream,
        "GET / HTTP/1.1\r\n\
         Host: 127.0.0.1:{ws_port}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n"
    )
    .expect("send ws upgrade");
    ws_stream.flush().expect("flush ws upgrade");

    let mut ws_reader = BufReader::new(ws_stream.try_clone().expect("clone ws"));
    let mut headers = String::new();
    loop {
        let mut line = String::new();
        ws_reader.read_line(&mut line).expect("read http hdr");
        headers.push_str(&line);
        if line == "\r\n" || line.is_empty() {
            break;
        }
    }
    assert!(
        headers.starts_with("HTTP/1.1 101"),
        "unexpected handshake: {headers}"
    );
    assert!(
        headers.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
        "bad accept key: {headers}"
    );

    // bridge.ping
    send_ws_masked_text(&mut ws_stream, r#"{"id":1,"method":"bridge.ping"}"#);
    let (op, body) = read_ws_server_frame(&mut ws_reader);
    assert_eq!(op, 0x1);
    let ping: Value = serde_json::from_slice(&body).expect("ping json");
    assert_eq!(ping["ok"], Value::Bool(true));
    assert_eq!(ping["result"]["pong"], Value::Bool(true));

    // engine.getState reflects frequency set via rigctl!
    send_ws_masked_text(&mut ws_stream, r#"{"id":2,"method":"engine.getState"}"#);
    let (op, body) = read_ws_server_frame(&mut ws_reader);
    assert_eq!(op, 0x1);
    let state: Value = serde_json::from_slice(&body).expect("state json");
    assert_eq!(state["ok"], Value::Bool(true));
    assert_eq!(state["result"]["centerFreq"], json!(145_500_000.0));

    // source.start returns RPC ok + pushes SFFT, SMTR, SAUD, SCON, SIMG frames
    send_ws_masked_text(&mut ws_stream, r#"{"id":3,"method":"source.start"}"#);
    let (op, _) = read_ws_server_frame(&mut ws_reader);
    assert_eq!(op, 0x1);

    let (op1, f1) = read_ws_server_frame(&mut ws_reader);
    assert_eq!(op1, 0x2);
    assert!(matches!(WireFrame::decode(&f1), Ok(WireFrame::Fft(_))));
    assert!(SfftFrame::decode(&f1).is_ok());

    let (op2, f2) = read_ws_server_frame(&mut ws_reader);
    assert_eq!(op2, 0x2);
    assert!(SmtrFrame::decode(&f2).is_ok());

    let (op3, f3) = read_ws_server_frame(&mut ws_reader);
    assert_eq!(op3, 0x2);
    assert!(SaudFrame::decode(&f3).is_ok());

    let (op4, f4) = read_ws_server_frame(&mut ws_reader);
    assert_eq!(op4, 0x2);
    assert!(SconFrame::decode(&f4).is_ok());

    let (op5, f5) = read_ws_server_frame(&mut ws_reader);
    assert_eq!(op5, 0x2);
    assert!(SimgFrame::decode(&f5).is_ok());

    let _ = std::fs::remove_file(&session_file);
}
