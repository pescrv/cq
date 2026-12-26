//! Hardware-free integration tests for `cq-sentinel` using `SimDevice`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cq_protocol::{
    BinaryFrameTag, SaudFrame, SconFrame, SfftFrame, SimgFrame, SmtrFrame, ThinStreamPacket,
    WireFrame,
};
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

fn write_wav_pcm16_mono(path: &std::path::Path, sample_rate_hz: u32, samples: &[f32]) {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate_hz.to_le_bytes());
    out.extend_from_slice(&(sample_rate_hz * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        let q = (s.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
        out.extend_from_slice(&q.to_le_bytes());
    }
    std::fs::write(path, out).expect("write wav pcm16");
}

fn write_wav_f32_mono(path: &std::path::Path, sample_rate_hz: u32, samples: &[f32]) {
    let data_bytes = (samples.len() * 4) as u32;
    let riff_size = 36 + data_bytes;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate_hz.to_le_bytes());
    out.extend_from_slice(&(sample_rate_hz * 4).to_le_bytes()); // byte rate
    out.extend_from_slice(&4u16.to_le_bytes()); // block align
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, out).expect("write wav f32");
}

fn synth_aprs_wav_48k() -> Vec<f32> {
    use cq_decoders::aprs;
    use std::f64::consts::PI;

    let encode_call = |out: &mut Vec<u8>, call: &str, ssid: u8, last: bool| {
        let bytes = call.as_bytes();
        for i in 0..6 {
            let ch = if i < bytes.len() { bytes[i] } else { b' ' };
            out.push(ch << 1);
        }
        out.push(0x60 | ((ssid & 0x0F) << 1) | u8::from(last));
    };

    let mut frame = Vec::new();
    encode_call(&mut frame, "APRS", 0, false);
    encode_call(&mut frame, "EA4URE", 9, false);
    encode_call(&mut frame, "WIDE1", 1, true);
    frame.push(0x03);
    frame.push(0xF0);
    frame.extend_from_slice(b"!4025.00N/00342.20W>CQ RF");
    let fcs = aprs::crc16_ccitt_ax25(&frame);
    frame.push((fcs & 0xFF) as u8);
    frame.push((fcs >> 8) as u8);

    let mut bits = Vec::new();
    let push_flag = |b: &mut Vec<u8>| {
        for k in 0..8 {
            b.push((0x7E >> k) & 1);
        }
    };
    for _ in 0..20 {
        push_flag(&mut bits);
    }
    let mut ones = 0u8;
    for &byte in &frame {
        for k in 0..8 {
            let bit = (byte >> k) & 1;
            bits.push(bit);
            if bit != 0 {
                ones += 1;
                if ones == 5 {
                    bits.push(0);
                    ones = 0;
                }
            } else {
                ones = 0;
            }
        }
    }
    for _ in 0..4 {
        push_flag(&mut bits);
    }

    let mut audio = Vec::with_capacity(bits.len() * 40);
    let mut level = false;
    let mut phase = 0.0_f64;
    for bit in bits {
        if bit == 0 {
            level = !level;
        }
        let freq = if level { 1200.0 } else { 2200.0 };
        for _ in 0..40 {
            phase += 2.0 * PI * freq / 48_000.0;
            if phase > 2.0 * PI {
                phase -= 2.0 * PI;
            }
            audio.push(0.65 * phase.sin() as f32);
        }
    }
    audio
}

fn synth_adsb_callsign_iq_2048k() -> Vec<(f32, f32)> {
    use cq_decoders::adsb;

    let map_char = |c: u8| -> u8 {
        match c {
            b'A'..=b'Z' => c - b'A' + 1,
            b'0'..=b'9' => c - b'0' + 48,
            _ => 32,
        }
    };
    let icao = 0x34_51C8u32;
    let bytes = b"IBE3412 ";
    let mut c = [32u8; 8];
    for (i, slot) in c.iter_mut().enumerate() {
        *slot = map_char(bytes[i]);
    }
    let me = [
        4 << 3,
        (c[0] << 2) | (c[1] >> 4),
        ((c[1] & 0x0F) << 4) | (c[2] >> 2),
        ((c[2] & 0x03) << 6) | c[3],
        (c[4] << 2) | (c[5] >> 4),
        ((c[5] & 0x0F) << 4) | (c[6] >> 2),
        ((c[6] & 0x03) << 6) | c[7],
    ];
    let mut msg = [0u8; 14];
    msg[0] = (17 << 3) | 5;
    msg[1] = ((icao >> 16) & 0xFF) as u8;
    msg[2] = ((icao >> 8) & 0xFF) as u8;
    msg[3] = (icao & 0xFF) as u8;
    msg[4..11].copy_from_slice(&me);
    let crc = adsb::compute_mode_s_crc24(&msg[..11]);
    msg[11] = ((crc >> 16) & 0xFF) as u8;
    msg[12] = ((crc >> 8) & 0xFF) as u8;
    msg[13] = (crc & 0xFF) as u8;

    let sample_period_us = 1_000_000.0 / 2_048_000.0;
    let start_us = 16.17;
    let total_bits = msg.len() * 8;
    let out_samples = 600usize;
    let trap = |rel: f64, a: f64, b: f64| -> f32 {
        if rel <= a - 0.04 || rel >= b + 0.04 {
            0.0
        } else if rel < a + 0.04 {
            ((rel - (a - 0.04)) / 0.08) as f32
        } else if rel > b - 0.04 {
            (((b + 0.04) - rel) / 0.08) as f32
        } else {
            1.0
        }
    };

    let mut iq = Vec::with_capacity(out_samples);
    for n in 0..out_samples {
        let rel = n as f64 * sample_period_us - start_us;
        let mut v = 0.0f32;
        if (-0.1..=8.1).contains(&rel) {
            v = v
                .max(trap(rel, 0.0, 0.5))
                .max(trap(rel, 1.0, 1.5))
                .max(trap(rel, 3.5, 4.0))
                .max(trap(rel, 4.5, 5.0));
        } else if rel > 8.0 && rel <= (8.0 + total_bits as f64 + 0.1) {
            let k = (rel - 8.0).floor().clamp(0.0, (total_bits - 1) as f64) as usize;
            let lo = k.saturating_sub(1);
            let hi = (k + 1).min(total_bits - 1);
            for kk in lo..=hi {
                let bit = (msg[kk >> 3] >> (7 - (kk & 7))) & 1;
                let p0 = 8.0 + kk as f64 + if bit != 0 { 0.0 } else { 0.5 };
                v = v.max(trap(rel, p0, p0 + 0.5));
            }
        }
        iq.push((0.75 * v, 0.0));
    }
    iq
}

#[test]
fn decode_help_exposes_benchmark_harness_flags() {
    let output = Command::new(bin_path())
        .args(["decode", "--help"])
        .output()
        .expect("decode --help");
    assert!(output.status.success());
    let help = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    for flag in [
        "--decoder",
        "--input",
        "--sample-rate",
        "--device",
        "--json",
    ] {
        assert!(help.contains(flag), "missing {flag} in help: {help}");
    }
}

#[test]
fn decode_cli_ft8_wav_pcm16_and_f32_json() {
    let silence = vec![0.0_f32; 12_000];
    let pcm_wav = temp_path("ft8-s16.wav");
    let float_wav = temp_path("ft8-f32.wav");
    write_wav_pcm16_mono(&pcm_wav, 12_000, &silence);
    write_wav_f32_mono(&float_wav, 12_000, &silence);

    for (path, expected_fmt) in [(&pcm_wav, "wav_s16le"), (&float_wav, "wav_f32le")] {
        let out = Command::new(bin_path())
            .args([
                "decode",
                "--decoder",
                "ft8",
                "--input",
                path.to_str().expect("utf8"),
                "--json",
            ])
            .output()
            .expect("decode ft8");
        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let v: Value = serde_json::from_slice(&out.stdout).expect("valid ft8 json");
        assert_eq!(v["decoder"], "ft8");
        assert_eq!(v["sampleRateHz"], 12_000);
        assert_eq!(v["samplesProcessed"], 12_000);
        assert_eq!(v["inputFormat"], expected_fmt);
        assert_eq!(v["decoded_count"], 0);
        assert!(v.get("min_snr_db").is_some());
    }

    let _ = std::fs::remove_file(&pcm_wav);
    let _ = std::fs::remove_file(&float_wav);
}

#[test]
fn decode_cli_aprs_wav_decodes_real_packet_and_metrics() {
    let wav = temp_path("aprs.wav");
    let audio = synth_aprs_wav_48k();
    write_wav_pcm16_mono(&wav, 48_000, &audio);

    let out = Command::new(bin_path())
        .args([
            "decode",
            "--decoder",
            "aprs",
            "--input",
            wav.to_str().expect("utf8"),
            "--sample-rate",
            "48000",
            "--json",
        ])
        .output()
        .expect("decode aprs");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).expect("valid aprs json");
    assert_eq!(v["decoder"], "aprs");
    assert_eq!(v["decoded_count"], 1);
    assert_eq!(v["unique_callsigns"], 1);
    assert_eq!(v["events"][0]["payload"]["source"], "EA4URE-9");

    let _ = std::fs::remove_file(&wav);
}

fn write_adsb_fixtures(iq: &[(f32, f32)]) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let cu8_path = temp_path("adsb.cu8");
    let mut cu8_bytes = Vec::with_capacity(iq.len() * 2);
    for &(re, im) in iq {
        cu8_bytes.push((re.clamp(-1.0, 1.0) * 127.5 + 127.5).round() as u8);
        cu8_bytes.push((im.clamp(-1.0, 1.0) * 127.5 + 127.5).round() as u8);
    }
    std::fs::write(&cu8_path, &cu8_bytes).expect("write cu8");

    let cf32_path = temp_path("adsb.cf32");
    let mut cf32_bytes = Vec::with_capacity(iq.len() * 8);
    for &(re, im) in iq {
        cf32_bytes.extend_from_slice(&re.to_le_bytes());
        cf32_bytes.extend_from_slice(&im.to_le_bytes());
    }
    std::fs::write(&cf32_path, &cf32_bytes).expect("write cf32");

    let stem = temp_path("adsb-sigmf");
    let meta_path = stem.with_extension("sigmf-meta");
    let data_path = stem.with_extension("sigmf-data");
    std::fs::write(&data_path, &cf32_bytes).expect("write sigmf-data");
    let meta = json!({
        "global": {
            "core:datatype": "cf32_le",
            "core:sample_rate": 2_048_000,
            "core:version": "1.0.0"
        },
        "captures": [
            {
                "core:sample_start": 0,
                "core:frequency": 1_090_000_000
            }
        ],
        "annotations": []
    });
    std::fs::write(&meta_path, serde_json::to_string_pretty(&meta).unwrap())
        .expect("write sigmf-meta");
    (cu8_path, cf32_path, meta_path, data_path)
}

#[test]
fn decode_cli_adsb_cu8_cf32_and_sigmf_decode_real_frame() {
    let iq = synth_adsb_callsign_iq_2048k();
    let (cu8_path, cf32_path, meta_path, data_path) = write_adsb_fixtures(&iq);

    for (path, extra) in [
        (&cu8_path, vec!["--sample-rate", "2048000"]),
        (&cf32_path, vec!["--sample-rate", "2048000"]),
        (&meta_path, vec![]),
    ] {
        let mut args = vec![
            "decode",
            "--decoder",
            "adsb",
            "--input",
            path.to_str().expect("utf8"),
            "--json",
        ];
        args.extend(extra);
        let out = Command::new(bin_path())
            .args(&args)
            .output()
            .expect("decode adsb");
        assert!(
            out.status.success(),
            "failed for {}: stderr={}",
            path.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        let v: Value = serde_json::from_slice(&out.stdout).expect("valid adsb json");
        assert_eq!(v["decoder"], "adsb");
        assert_eq!(v["decoded_count"], 1, "payload={v}");
        assert_eq!(v["unique_icao"], 1);
        assert!(v["valid_crc_frames_per_min"].as_f64().unwrap_or(0.0) > 0.0);
        assert!(v["single_bit_fixed_frames"].is_null());
        assert_eq!(v["cpr_positions_resolved"], 0);
        assert_eq!(v["df11_df4_df5_count"], 0);
        assert_eq!(v["events"][0]["payload"]["callsign"], "IBE3412");
    }

    // Also verify `--device sigmf://...` works on `spectrum`.
    let spec_out = Command::new(bin_path())
        .args([
            "spectrum",
            "--fft-size",
            "256",
            "--device",
            &format!("sigmf://{}", meta_path.to_str().expect("utf8")),
            "--json",
        ])
        .output()
        .expect("spectrum sigmf device");
    assert!(
        spec_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&spec_out.stderr)
    );
    let spec_json: Value = serde_json::from_slice(&spec_out.stdout).expect("spectrum sigmf json");
    assert!(spec_json["device"]
        .as_str()
        .unwrap_or("")
        .starts_with("sigmf:"));

    // Reject mono WAV for ADS-B.
    let wav = temp_path("bad-adsb.wav");
    write_wav_pcm16_mono(&wav, 12_000, &[0.0_f32; 128]);
    let bad = Command::new(bin_path())
        .args([
            "decode",
            "--decoder",
            "adsb",
            "--input",
            wav.to_str().expect("utf8"),
            "--json",
        ])
        .output()
        .expect("decode adsb wav");
    assert!(!bad.status.success());
    let err_json: Value = serde_json::from_slice(&bad.stdout).expect("err json");
    assert!(err_json["error"].as_str().is_some());

    let _ = std::fs::remove_file(&cu8_path);
    let _ = std::fs::remove_file(&cf32_path);
    let _ = std::fs::remove_file(&meta_path);
    let _ = std::fs::remove_file(&data_path);
    let _ = std::fs::remove_file(&wav);
}

#[test]
fn device_flag_supports_sim_and_rejects_bad_uris_or_conflicts() {
    for sub_args in [
        vec!["spectrum", "--fft-size", "256", "--device", "sim", "--json"],
        vec!["tune", "--duration", "0.05", "--device", "sim", "--json"],
        vec![
            "scan",
            "--start",
            "144000000",
            "--end",
            "146000000",
            "--device",
            "sim",
            "--json",
        ],
        vec![
            "decode",
            "--decoder",
            "aprs",
            "--duration-ms",
            "200",
            "--device",
            "sim",
            "--json",
        ],
    ] {
        let out = Command::new(bin_path())
            .args(&sub_args)
            .output()
            .expect("run sim device subcommand");
        assert!(
            out.status.success(),
            "args={sub_args:?} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    for bad_uri in [
        "usb://0",
        "rtl_tcp://",
        "pluto://pluto.local:0",
        "spyserver://[::1",
        "sigmf://",
    ] {
        let out = Command::new(bin_path())
            .args(["spectrum", "--device", bad_uri, "--json"])
            .output()
            .expect("run bad device uri");
        assert!(!out.status.success(), "expected failure for {bad_uri}");
        let v: Value = serde_json::from_slice(&out.stdout).expect("error json");
        assert!(v["error"].as_str().is_some(), "missing error for {bad_uri}");
    }

    let conflict_dev_sigmf = Command::new(bin_path())
        .args([
            "spectrum",
            "--device",
            "sim",
            "--sigmf",
            "/tmp/x.sigmf-meta",
            "--json",
        ])
        .output()
        .expect("run conflict");
    assert!(!conflict_dev_sigmf.status.success());

    let conflict_input_dev = Command::new(bin_path())
        .args([
            "decode",
            "--decoder",
            "aprs",
            "--input",
            "/tmp/x.wav",
            "--device",
            "sim",
            "--json",
        ])
        .output()
        .expect("run input+device conflict");
    assert!(!conflict_input_dev.status.success());
}

#[test]
fn cli_json_error_formatting_for_decoder_missing_files_and_bad_uris() {
    // Unsupported decoder name emits structured JSON error with non-zero exit.
    let bad_dec = Command::new(bin_path())
        .args(["decode", "--decoder", "nonexistent-proto", "--json"])
        .output()
        .expect("decode unknown");
    assert!(!bad_dec.status.success());
    let v: Value = serde_json::from_slice(&bad_dec.stdout).expect("bad decoder json");
    assert_eq!(v["command"], "decode");
    assert!(
        v["error"]
            .as_str()
            .unwrap_or("")
            .contains("nonexistent-proto"),
        "expected decoder name in error: {v}"
    );

    // Missing input files across known and unknown extensions emit JSON errors.
    for ext in ["wav", "sigmf-meta", "cu8", "xyz"] {
        let missing = temp_path(&format!("does-not-exist.{ext}"));
        let out = Command::new(bin_path())
            .args([
                "decode",
                "--decoder",
                "aprs",
                "--input",
                missing.to_str().expect("utf8"),
                "--json",
            ])
            .output()
            .expect("decode missing file");
        assert!(!out.status.success(), "expected failure for .{ext}");
        let err: Value = serde_json::from_slice(&out.stdout).expect("missing file json");
        assert_eq!(err["command"], "decode");
        assert!(
            err["error"]
                .as_str()
                .unwrap_or("")
                .contains("failed to open"),
            "unexpected error for .{ext}: {err}"
        );
    }

    // Zero sample rate with --input emits JSON error.
    let zero_sr = Command::new(bin_path())
        .args([
            "decode",
            "--decoder",
            "aprs",
            "--input",
            temp_path("zero.wav").to_str().expect("utf8"),
            "--sample-rate",
            "0",
            "--json",
        ])
        .output()
        .expect("decode zero sample rate");
    assert!(!zero_sr.status.success());
    let err: Value = serde_json::from_slice(&zero_sr.stdout).expect("zero sr json");
    assert_eq!(err["command"], "decode");
    assert!(err["error"].as_str().unwrap_or("").contains("sample-rate"));

    // Additional malformed --device URIs emit structured JSON errors.
    for bad_uri in [
        "",
        "rtlsdr",
        "rtl_tcp://host:99999",
        "pluto://host:30431/path",
        "spyserver://:5555",
        "sigmf://   ",
    ] {
        let out = Command::new(bin_path())
            .args(["spectrum", "--device", bad_uri, "--json"])
            .output()
            .expect("spectrum bad uri");
        assert!(!out.status.success(), "expected failure for '{bad_uri}'");
        let err: Value = serde_json::from_slice(&out.stdout).expect("bad uri json");
        assert_eq!(err["command"], "spectrum");
        assert!(
            err["error"].as_str().is_some_and(|s| !s.is_empty()),
            "missing error message for '{bad_uri}': {err}"
        );
    }

    // Inverted scan range emits structured JSON error.
    let bad_scan = Command::new(bin_path())
        .args([
            "scan",
            "--start",
            "146000000",
            "--end",
            "144000000",
            "--json",
        ])
        .output()
        .expect("scan inverted range");
    assert!(!bad_scan.status.success());
    let err: Value = serde_json::from_slice(&bad_scan.stdout).expect("bad scan json");
    assert_eq!(err["command"], "scan");
    assert!(err["error"].as_str().is_some());
}

#[test]
fn mcp_stdio_recovers_from_malformed_and_invalid_requests() {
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

    let lines = [
        "{bad json",
        r#"{"jsonrpc":"2.0","id":1}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"unknown/op"}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"rf_missing"}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"rf_job_status","arguments":{}}}"#,
        r#"{"jsonrpc":"2.0","id":5,"method":"ping"}"#,
    ];
    for line in &lines {
        writeln!(stdin, "{line}").expect("write line");
    }
    stdin.flush().expect("flush");
    drop(stdin);

    let mut read_reply = || -> Value {
        let mut buf = String::new();
        reader.read_line(&mut buf).expect("read reply");
        serde_json::from_str(&buf).expect("valid json reply")
    };

    assert_eq!(read_reply()["error"]["code"], -32700);
    let r1 = read_reply();
    assert_eq!(r1["id"], 1);
    assert_eq!(r1["error"]["code"], -32600);
    let r2 = read_reply();
    assert_eq!(r2["id"], 2);
    assert_eq!(r2["error"]["code"], -32601);
    let r3 = read_reply();
    assert_eq!(r3["id"], 3);
    assert_eq!(r3["result"]["isError"], true);
    let r4 = read_reply();
    assert_eq!(r4["id"], 4);
    assert_eq!(r4["result"]["isError"], true);
    let r5 = read_reply();
    assert_eq!(r5["id"], 5);
    assert!(r5.get("result").is_some());

    let status = child.wait().expect("wait mcp");
    assert!(status.success());
}

fn assert_auto_id_json_valid(auto_id: &Value, context: &str) {
    assert!(
        auto_id["mode"].as_str().is_some_and(|s| !s.is_empty()),
        "{context}: missing mode: {auto_id}"
    );
    for key in [
        "obw99Hz",
        "paprDb",
        "spectralFlatness",
        "envelopeVariation",
        "constantEnvelopeScore",
        "carrierScore",
        "snrDb",
    ] {
        assert!(
            auto_id[key].as_f64().is_some_and(f64::is_finite),
            "{context}: {key} missing or non-finite in {auto_id}"
        );
    }
    assert!(
        auto_id["carrierPresent"].is_boolean(),
        "{context}: carrierPresent missing in {auto_id}"
    );
    let cands = auto_id["candidates"].as_array().expect("candidates array");
    assert!(
        !cands.is_empty(),
        "{context}: candidates empty in {auto_id}"
    );
    assert!(
        auto_id["decoderHints"].is_array(),
        "{context}: decoderHints missing in {auto_id}"
    );
}

#[test]
fn cli_spectrum_and_scan_json_include_auto_id_metadata() {
    let spec = Command::new(bin_path())
        .args(["spectrum", "--fft-size", "1024", "--json"])
        .output()
        .expect("spectrum --json");
    assert!(
        spec.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&spec.stderr)
    );
    let spec_json: Value = serde_json::from_slice(&spec.stdout).expect("valid spectrum json");
    assert_eq!(spec_json["command"], "spectrum");
    assert!(spec_json["noiseFloorDbfs"]
        .as_f64()
        .is_some_and(f64::is_finite));
    assert!(spec_json["peaks"].is_array());
    assert_auto_id_json_valid(&spec_json["autoId"], "spectrum --json");

    let scan = Command::new(bin_path())
        .args([
            "scan",
            "--start",
            "144000000",
            "--end",
            "146000000",
            "--threshold-db",
            "0.0",
            "--json",
        ])
        .output()
        .expect("scan --json");
    assert!(
        scan.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&scan.stderr)
    );
    let stdout = String::from_utf8_lossy(&scan.stdout);
    let lines: Vec<&str> = stdout.lines().filter(|l| !l.trim().is_empty()).collect();
    assert!(!lines.is_empty(), "expected at least one scan hit");
    for line in lines {
        let hit: Value = serde_json::from_str(line).expect("valid scan NDJSON line");
        assert!(hit["centerFreqHz"].is_number());
        assert!(hit["peakFreqHz"].is_number());
        assert!(hit["snrDb"].as_f64().is_some_and(f64::is_finite));
        assert_auto_id_json_valid(&hit["autoId"], "scan --json hit");
    }
}

#[test]
fn mcp_stdio_identify_and_survey_return_real_auto_id_within_budget() {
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

    let reqs = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "rf_identify_signal", "arguments": { "freqHz": 145_775_000.0 } } }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "rf_survey_band", "arguments": { "startHz": 144_000_000.0, "endHz": 146_000_000.0, "topK": 8 } } }),
    ];
    for r in &reqs {
        writeln!(stdin, "{r}").expect("write req");
    }
    stdin.flush().expect("flush");
    drop(stdin);

    let mut read_tool = || -> (Value, Value) {
        let mut line = String::new();
        reader.read_line(&mut line).expect("read reply");
        let resp: Value = serde_json::from_str(&line).expect("valid json");
        let text = resp["result"]["content"][0]["text"]
            .as_str()
            .expect("text content");
        assert!(
            text.len() <= cq_protocol::MCP_RESPONSE_BUDGET_BYTES,
            "exceeded budget: {}",
            text.len()
        );
        let payload: Value = serde_json::from_str(text).expect("tool json");
        (resp, payload)
    };

    let (id_resp, id_payload) = read_tool();
    assert_eq!(id_resp["id"], 1);
    assert_eq!(id_resp["result"]["isError"], false);
    assert_eq!(id_resp["result"]["_meta"]["truncated"], false);
    assert!(id_payload["obw99Hz"].as_f64().is_some_and(f64::is_finite));
    assert!(id_payload["paprDb"].as_f64().is_some_and(f64::is_finite));
    assert!(id_payload["spectralFlatness"]
        .as_f64()
        .is_some_and(f64::is_finite));
    assert!(id_payload["envelopeVariation"]
        .as_f64()
        .is_some_and(f64::is_finite));
    assert!(id_payload["constantEnvelopeScore"]
        .as_f64()
        .is_some_and(f64::is_finite));
    assert!(id_payload["carrierPresent"].is_boolean());
    assert!(
        !id_payload["candidates"]
            .as_array()
            .expect("candidates")
            .is_empty(),
        "candidates must not be empty"
    );

    let (sv_resp, sv_payload) = read_tool();
    assert_eq!(sv_resp["id"], 2);
    assert_eq!(sv_resp["result"]["isError"], false);
    assert_eq!(sv_resp["result"]["_meta"]["truncated"], false);
    assert_auto_id_json_valid(&sv_payload["autoId"], "stdio rf_survey_band");

    let status = child.wait().expect("wait mcp");
    assert!(status.success());
}

#[test]
fn cli_spectrum_and_scan_json_include_bandplan_annotations() {
    // In-band 2m frequency (145.775 MHz) gets bandplan annotation with txAllowed == true.
    let spec_in = Command::new(bin_path())
        .args([
            "spectrum",
            "--freq",
            "145775000",
            "--fft-size",
            "256",
            "--json",
        ])
        .output()
        .expect("spectrum in-band");
    assert!(spec_in.status.success());
    let spec_in_json: Value = serde_json::from_slice(&spec_in.stdout).expect("spectrum in json");
    assert_eq!(spec_in_json["bandplan"]["bandName"], "2m");
    assert_eq!(spec_in_json["bandplan"]["txAllowed"], true);
    assert!(spec_in_json["bandplan"]["allowedModes"].is_array());
    assert!(spec_in_json["bandplan"]["primaryUse"].is_string());

    // Out-of-band frequency (500 MHz) omits bandplan metadata.
    let spec_oob = Command::new(bin_path())
        .args([
            "spectrum",
            "--freq",
            "500000000",
            "--fft-size",
            "256",
            "--json",
        ])
        .output()
        .expect("spectrum oob");
    assert!(spec_oob.status.success());
    let spec_oob_json: Value = serde_json::from_slice(&spec_oob.stdout).expect("spectrum oob json");
    assert!(
        spec_oob_json.get("bandplan").is_none(),
        "500 MHz should omit bandplan: {spec_oob_json}"
    );

    // Scan across 144–146 MHz annotates detected hits with bandplan metadata.
    let scan = Command::new(bin_path())
        .args([
            "scan",
            "--start",
            "144000000",
            "--end",
            "146000000",
            "--threshold-db",
            "3.0",
            "--json",
        ])
        .output()
        .expect("scan 2m");
    assert!(scan.status.success());
    let stdout = String::from_utf8_lossy(&scan.stdout);
    let mut saw_hit_with_bandplan = false;
    for line in stdout.lines().filter(|l| !l.trim().is_empty()) {
        let hit: Value = serde_json::from_str(line).expect("valid scan hit json");
        if let Some(bp) = hit.get("bandplan") {
            assert_eq!(bp["bandName"], "2m");
            assert_eq!(bp["txAllowed"], true);
            saw_hit_with_bandplan = true;
        }
    }
    assert!(
        saw_hit_with_bandplan,
        "expected at least one 2m scan hit with bandplan: {stdout}"
    );
}

fn spawn_serve(session_file: &std::path::Path, extra_args: &[&str]) -> (ChildGuard, u16, u16) {
    let mut args = vec![
        "serve",
        "--port",
        "0",
        "--rigctl-port",
        "0",
        "--json",
        "--session",
        session_file.to_str().expect("utf8 session path"),
    ];
    args.extend_from_slice(extra_args);
    let mut child = Command::new(bin_path())
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn serve");

    let stdout = child.stdout.take().expect("serve stdout");
    let guard = ChildGuard(child);
    let mut ready_reader = BufReader::new(stdout);
    let mut ready_line = String::new();
    ready_reader
        .read_line(&mut ready_line)
        .expect("read ready line");
    let ready: Value = serde_json::from_str(&ready_line).expect("valid ready json");
    let ws_port = ready["wsPort"].as_u64().expect("wsPort") as u16;
    let rigctl_port = ready["rigctlPort"].as_u64().expect("rigctlPort") as u16;
    (guard, ws_port, rigctl_port)
}

fn ws_connect(ws_port: u16) -> (TcpStream, BufReader<TcpStream>) {
    let mut ws_stream = TcpStream::connect(("127.0.0.1", ws_port)).expect("connect ws");
    ws_stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("set read timeout");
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
    (ws_stream, ws_reader)
}

fn send_ws_masked_binary(stream: &mut TcpStream, payload: &[u8]) {
    let mask = [0x55u8, 0x66, 0x77, 0x88];
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x82); // FIN + binary opcode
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
    stream.write_all(&frame).expect("send ws binary");
    stream.flush().expect("flush ws binary");
}

fn send_ws_masked_close(stream: &mut TcpStream) {
    let frame = [0x88u8, 0x80, 0x12, 0x34, 0x56, 0x78]; // FIN + close + masked empty
    let _ = stream.write_all(&frame);
    let _ = stream.flush();
}

fn ws_rpc(stream: &mut TcpStream, reader: &mut BufReader<TcpStream>, req: &str) -> Value {
    send_ws_masked_text(stream, req);
    let (op, body) = read_ws_server_frame(reader);
    assert_eq!(op, 0x1, "expected text RPC response");
    serde_json::from_slice(&body).expect("valid RPC response json")
}

fn wait_for_client_count(
    stream: &mut TcpStream,
    reader: &mut BufReader<TcpStream>,
    expected: u64,
) -> Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let ping = ws_rpc(stream, reader, r#"{"id":99,"method":"bridge.ping"}"#);
        if ping["result"]["clients"].as_u64() == Some(expected) {
            return ping;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for clients == {expected}, last ping: {ping}"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

struct DecodedFiveStream {
    sfft: SfftFrame,
    smtr: SmtrFrame,
    saud: SaudFrame,
    scon: SconFrame,
    simg: SimgFrame,
}

fn read_five_stream_frames(reader: &mut BufReader<TcpStream>, thin: bool) -> DecodedFiveStream {
    let read_one = |r: &mut BufReader<TcpStream>, expected_tag: BinaryFrameTag| -> Vec<u8> {
        let (op, bytes) = read_ws_server_frame(r);
        assert_eq!(op, 0x2, "expected binary frame");
        if thin {
            let pkt = ThinStreamPacket::decode(&bytes).expect("valid ThinStreamPacket");
            assert_eq!(pkt.header.tag, expected_tag);
            pkt.payload
        } else {
            bytes
        }
    };

    let f1 = read_one(reader, BinaryFrameTag::Fft);
    let f2 = read_one(reader, BinaryFrameTag::Meter);
    let f3 = read_one(reader, BinaryFrameTag::Audio);
    let f4 = read_one(reader, BinaryFrameTag::Constellation);
    let f5 = read_one(reader, BinaryFrameTag::SatelliteImage);

    DecodedFiveStream {
        sfft: SfftFrame::decode(&f1).expect("valid SFFT"),
        smtr: SmtrFrame::decode(&f2).expect("valid SMTR"),
        saud: SaudFrame::decode(&f3).expect("valid SAUD"),
        scon: SconFrame::decode(&f4).expect("valid SCON"),
        simg: SimgFrame::decode(&f5).expect("valid SIMG"),
    }
}

#[test]
fn serve_multiclient_concurrent_ws_and_shared_state() {
    let session_file = temp_path("multiclient-session.json");
    let (_guard, ws_port, _rigctl_port) = spawn_serve(&session_file, &[]);
    assert!(session_file.exists(), "session.json should exist");

    // Simulate CQ Studio Desktop and CQ Studio Web connected simultaneously.
    let (mut desktop_tx, mut desktop_rx) = ws_connect(ws_port);
    let (mut web_tx, mut web_rx) = ws_connect(ws_port);

    let ping_desktop = wait_for_client_count(&mut desktop_tx, &mut desktop_rx, 2);
    let ping_web = ws_rpc(
        &mut web_tx,
        &mut web_rx,
        r#"{"id":1,"method":"bridge.ping"}"#,
    );
    assert_eq!(ping_desktop["ok"], true);
    assert_eq!(ping_desktop["result"]["clients"], 2);
    assert_eq!(ping_web["ok"], true);
    assert_eq!(ping_web["result"]["clients"], 2);

    // State mutation from Desktop is immediately visible on Web (single shared DeviceArbiter).
    let tune = ws_rpc(
        &mut desktop_tx,
        &mut desktop_rx,
        r#"{"id":2,"method":"tuner.setFrequency","params":{"freq":144800000}}"#,
    );
    assert_eq!(tune["ok"], true);
    let mode = ws_rpc(
        &mut desktop_tx,
        &mut desktop_rx,
        r#"{"id":3,"method":"radio.setMode","params":{"mode":"USB"}}"#,
    );
    assert_eq!(mode["ok"], true);

    let desktop_state = ws_rpc(
        &mut desktop_tx,
        &mut desktop_rx,
        r#"{"id":4,"method":"engine.getState"}"#,
    );
    let web_state = ws_rpc(
        &mut web_tx,
        &mut web_rx,
        r#"{"id":5,"method":"engine.getState"}"#,
    );
    assert_eq!(desktop_state["result"]["centerFreq"], json!(144_800_000.0));
    assert_eq!(web_state["result"]["centerFreq"], json!(144_800_000.0));
    assert_eq!(desktop_state["result"]["radio"]["mode"], "USB");
    assert_eq!(web_state["result"]["radio"]["mode"], "USB");

    // Both clients trigger source.start and receive identical 5-frame schema & metadata.
    let start_d = ws_rpc(
        &mut desktop_tx,
        &mut desktop_rx,
        r#"{"id":6,"method":"source.start"}"#,
    );
    assert_eq!(start_d["ok"], true);
    let frames_d = read_five_stream_frames(&mut desktop_rx, false);

    let start_w = ws_rpc(
        &mut web_tx,
        &mut web_rx,
        r#"{"id":7,"method":"source.start"}"#,
    );
    assert_eq!(start_w["ok"], true);
    let frames_w = read_five_stream_frames(&mut web_rx, false);

    // SFFT parity
    assert_eq!(frames_d.sfft.center_freq_hz, 144_800_000.0);
    assert_eq!(frames_w.sfft.center_freq_hz, 144_800_000.0);
    assert_eq!(frames_d.sfft.sample_rate_hz, frames_w.sfft.sample_rate_hz);
    assert_eq!(frames_d.sfft.bins.len(), frames_w.sfft.bins.len());

    // SMTR parity
    assert!(frames_d.smtr.rms_dbfs.is_finite() && frames_w.smtr.rms_dbfs.is_finite());

    // SAUD parity
    assert_eq!(frames_d.saud.sample_rate_hz, frames_w.saud.sample_rate_hz);
    assert_eq!(frames_d.saud.channels, frames_w.saud.channels);
    assert_eq!(frames_d.saud.frames, frames_w.saud.frames);

    // SCON parity
    assert_eq!(frames_d.scon.points.len(), frames_w.scon.points.len());
    assert_eq!(frames_d.scon.flags, frames_w.scon.flags);

    // SIMG parity
    assert_eq!(frames_d.simg.width, frames_w.simg.width);
    assert_eq!(frames_d.simg.row_index, frames_w.simg.row_index);
    assert_eq!(frames_d.simg.row_count, frames_w.simg.row_count);
    assert_eq!(frames_d.simg.channels, frames_w.simg.channels);
    assert_eq!(frames_d.simg.flags, frames_w.simg.flags);
    assert_eq!(frames_d.simg.pixels, frames_w.simg.pixels);
    assert_eq!(frames_d.simg.timestamp_ms, frames_w.simg.timestamp_ms);

    let _ = std::fs::remove_file(&session_file);
}

#[test]
fn serve_multiclient_thin_stream_simg_parity() {
    let session_file = temp_path("thin-stream-session.json");
    let (_guard, ws_port, _rigctl_port) = spawn_serve(&session_file, &["--thin-stream"]);

    let (mut desktop_tx, mut desktop_rx) = ws_connect(ws_port);
    let (mut web_tx, mut web_rx) = ws_connect(ws_port);
    let _ = wait_for_client_count(&mut desktop_tx, &mut desktop_rx, 2);

    assert_eq!(
        ws_rpc(
            &mut desktop_tx,
            &mut desktop_rx,
            r#"{"id":1,"method":"source.start"}"#
        )["ok"],
        true
    );
    let thin_d = read_five_stream_frames(&mut desktop_rx, true);

    assert_eq!(
        ws_rpc(
            &mut web_tx,
            &mut web_rx,
            r#"{"id":2,"method":"source.start"}"#
        )["ok"],
        true
    );
    let thin_w = read_five_stream_frames(&mut web_rx, true);

    assert_eq!(thin_d.sfft.bins.len(), thin_w.sfft.bins.len());
    assert_eq!(thin_d.saud.frames, thin_w.saud.frames);
    assert_eq!(thin_d.scon.points.len(), thin_w.scon.points.len());
    assert_eq!(thin_d.simg.width, thin_w.simg.width);
    assert_eq!(thin_d.simg.row_count, thin_w.simg.row_count);
    assert_eq!(thin_d.simg.channels, thin_w.simg.channels);
    assert_eq!(thin_d.simg.flags, thin_w.simg.flags);
    assert_eq!(thin_d.simg.pixels, thin_w.simg.pixels);
    assert_eq!(thin_d.simg.timestamp_ms, thin_w.simg.timestamp_ms);
    assert!(thin_w.simg.seq > thin_d.simg.seq);

    let _ = std::fs::remove_file(&session_file);
}

#[test]
fn serve_multiclient_mid_stream_disconnect_and_reconnect() {
    let session_file = temp_path("disconnect-session.json");
    let (_guard, ws_port, _rigctl_port) = spawn_serve(&session_file, &[]);

    let (mut client_a_tx, mut client_a_rx) = ws_connect(ws_port);
    let (mut client_b_tx, mut client_b_rx) = ws_connect(ws_port);
    let _ = wait_for_client_count(&mut client_b_tx, &mut client_b_rx, 2);

    // Mutate state on client A before disconnecting cleanly with WS Close frame.
    assert_eq!(
        ws_rpc(
            &mut client_a_tx,
            &mut client_a_rx,
            r#"{"id":1,"method":"tuner.setFrequency","params":{"freq":145525000}}"#
        )["ok"],
        true
    );
    send_ws_masked_close(&mut client_a_tx);
    drop(client_a_rx);
    drop(client_a_tx);

    // Client B stays healthy with clients == 1 and receives uninterrupted frames.
    let ping_after_drop = wait_for_client_count(&mut client_b_tx, &mut client_b_rx, 1);
    assert_eq!(ping_after_drop["result"]["clients"], 1);

    send_ws_masked_binary(&mut client_b_tx, b"SYNC");
    let (op1, f1) = read_ws_server_frame(&mut client_b_rx);
    assert_eq!(op1, 0x2);
    let sfft = SfftFrame::decode(&f1).expect("SFFT after peer disconnect");
    assert_eq!(sfft.center_freq_hz, 145_525_000.0);
    let (op2, f2) = read_ws_server_frame(&mut client_b_rx);
    assert_eq!(op2, 0x2);
    assert!(SmtrFrame::decode(&f2).is_ok());

    // Reconnect client C -> clients returns to 2 and state is preserved.
    let (mut client_c_tx, mut client_c_rx) = ws_connect(ws_port);
    let ping_reconnected = wait_for_client_count(&mut client_c_tx, &mut client_c_rx, 2);
    assert_eq!(ping_reconnected["result"]["clients"], 2);

    let state_c = ws_rpc(
        &mut client_c_tx,
        &mut client_c_rx,
        r#"{"id":2,"method":"engine.getState"}"#,
    );
    assert_eq!(state_c["result"]["centerFreq"], json!(145_525_000.0));

    assert_eq!(
        ws_rpc(
            &mut client_c_tx,
            &mut client_c_rx,
            r#"{"id":3,"method":"source.start"}"#
        )["ok"],
        true
    );
    let frames_c = read_five_stream_frames(&mut client_c_rx, false);
    assert_eq!(frames_c.sfft.center_freq_hz, 145_525_000.0);

    // Abrupt TCP drop of client C leaves client B intact.
    drop(client_c_rx);
    drop(client_c_tx);
    let ping_final = wait_for_client_count(&mut client_b_tx, &mut client_b_rx, 1);
    assert_eq!(ping_final["result"]["clients"], 1);

    let _ = std::fs::remove_file(&session_file);
}

#[test]
fn serve_device_sim_with_freq_and_rate_roundtrip() {
    let session_file = temp_path("serve-sim-freq-rate.json");
    let (_guard, ws_port, rigctl_port) = spawn_serve(
        &session_file,
        &[
            "--device",
            "sim",
            "--freq",
            "433920000",
            "--rate",
            "1024000",
        ],
    );

    let (mut tx, mut rx) = ws_connect(ws_port);
    let state = ws_rpc(&mut tx, &mut rx, r#"{"id":1,"method":"engine.getState"}"#);
    assert_eq!(state["ok"], true);
    assert_eq!(state["result"]["centerFreq"], json!(433_920_000.0));
    assert_eq!(state["result"]["sampleRate"], json!(1_024_000.0));
    assert_eq!(state["result"]["viewBandwidth"], json!(1_024_000.0));
    assert_eq!(state["result"]["selectedSource"], "sim:0");
    assert_eq!(state["result"]["sources"], json!(["sim:0"]));
    assert_eq!(
        state["result"]["hardwareSchema"]["sampleRate"],
        json!(1_024_000)
    );

    // tuner.setFrequency updates backend and SFFT center frequency.
    let tune = ws_rpc(
        &mut tx,
        &mut rx,
        r#"{"id":2,"method":"tuner.setFrequency","params":{"freq":434000000}}"#,
    );
    assert_eq!(tune["ok"], true);

    // rigctl F also tunes the active backend.
    let mut rig = TcpStream::connect(("127.0.0.1", rigctl_port)).expect("connect rigctl");
    rig.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut rig_rx = BufReader::new(rig.try_clone().expect("clone rigctl"));
    rig.write_all(b"F 433500000\n").expect("rigctl set freq");
    rig.flush().expect("flush rigctl");
    let mut line = String::new();
    rig_rx.read_line(&mut line).expect("read rigctl reply");
    assert_eq!(line, "RPRT 0\n");

    send_ws_masked_binary(&mut tx, b"SYNC");
    let (op1, f1) = read_ws_server_frame(&mut rx);
    assert_eq!(op1, 0x2);
    let sfft = SfftFrame::decode(&f1).expect("decode SFFT");
    assert_eq!(sfft.center_freq_hz, 433_500_000.0);
    assert_eq!(sfft.sample_rate_hz, 1_024_000.0);
    let (op2, f2) = read_ws_server_frame(&mut rx);
    assert_eq!(op2, 0x2);
    assert!(SmtrFrame::decode(&f2).is_ok());

    let _ = std::fs::remove_file(&session_file);
}

#[test]
fn serve_device_sigmf_streams_real_sfft_smtr_and_reports_eof() {
    let dir = temp_path("serve-sigmf");
    std::fs::create_dir_all(&dir).expect("create sigmf temp dir");
    let meta_path = dir.join("tone.sigmf-meta");
    let data_path = dir.join("tone.sigmf-data");
    let sample_rate = 1_000_000u32;
    let num_samples = 1040usize; // 1024 (SFFT) + 16 (SCON); next SYNC hits EOF cleanly.
    let tone_offset_hz = 125_000.0f32; // +fs/8 -> FFT-shifted bin 512 + 128 = 640.
    let amp = 0.5f32;

    let mut raw_iq = Vec::with_capacity(num_samples * 8);
    for n in 0..num_samples {
        let phase = 2.0 * std::f32::consts::PI * tone_offset_hz * (n as f32) / (sample_rate as f32);
        let re = amp * phase.cos();
        let im = amp * phase.sin();
        raw_iq.extend_from_slice(&re.to_le_bytes());
        raw_iq.extend_from_slice(&im.to_le_bytes());
    }
    std::fs::write(&data_path, &raw_iq).expect("write sigmf data");

    let meta = json!({
        "global": {
            "core:datatype": "cf32_le",
            "core:sample_rate": sample_rate,
            "core:version": "1.0.0"
        },
        "captures": [
            {
                "core:sample_start": 0,
                "core:frequency": 433_920_000.0
            }
        ],
        "annotations": []
    });
    std::fs::write(&meta_path, serde_json::to_string_pretty(&meta).unwrap())
        .expect("write sigmf meta");

    let device_uri = format!("sigmf://{}", meta_path.display());
    let session_file = dir.join("session.json");
    let (_guard, ws_port, _rigctl_port) = spawn_serve(
        &session_file,
        &["--device", &device_uri, "--freq", "433920000"],
    );

    let (mut tx, mut rx) = ws_connect(ws_port);
    let state = ws_rpc(&mut tx, &mut rx, r#"{"id":1,"method":"engine.getState"}"#);
    assert_eq!(state["ok"], true);
    assert_eq!(state["result"]["centerFreq"], json!(433_920_000.0));
    // Omitting --rate should auto-seed from the SigMF recording metadata sample rate.
    assert_eq!(state["result"]["sampleRate"], json!(1_000_000.0));
    let selected = state["result"]["selectedSource"]
        .as_str()
        .expect("selectedSource string");
    assert!(
        selected.starts_with("sigmf:"),
        "expected sigmf:* selectedSource, got {selected}"
    );
    assert_eq!(state["result"]["hardwareSchema"]["isSigmf"], json!(true));

    // source.start reads the first 1024 samples (+16 for SCON) and pushes real SFFT/SMTR frames.
    let start_resp = ws_rpc(&mut tx, &mut rx, r#"{"id":2,"method":"source.start"}"#);
    assert_eq!(start_resp["ok"], true);
    let burst = read_five_stream_frames(&mut rx, false);
    assert_eq!(burst.sfft.center_freq_hz, 433_920_000.0);
    assert_eq!(burst.sfft.sample_rate_hz, 1_000_000.0);
    assert_eq!(burst.sfft.bins.len(), 1024);

    let (peak_bin, _) = burst
        .sfft
        .bins
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .expect("non-empty FFT bins");
    assert!(
        peak_bin.abs_diff(640) <= 2,
        "expected tone peak near bin 640 (+fs/8), got {peak_bin}"
    );
    assert!(
        (burst.smtr.peak_mag - amp).abs() < 0.05,
        "expected SMTR peak_mag near {amp}, got {}",
        burst.smtr.peak_mag
    );

    // Next SYNC hits EOF past the 1040-sample file -> emits structured source.error event.
    send_ws_masked_binary(&mut tx, b"SYNC");
    let (evt_op, evt_bytes) = read_ws_server_frame(&mut rx);
    assert_eq!(evt_op, 0x1);
    let evt: Value = serde_json::from_slice(&evt_bytes).expect("source.error json");
    assert_eq!(evt["event"], "source.error");
    assert_eq!(evt["data"]["kind"], "eof");
    assert_eq!(evt["data"]["running"], false);

    // source.stop continues to succeed cleanly after EOF.
    let stop_resp = ws_rpc(&mut tx, &mut rx, r#"{"id":3,"method":"source.stop"}"#);
    assert_eq!(stop_resp["ok"], true);
    assert_eq!(stop_resp["result"]["running"], false);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn serve_device_invalid_uri_and_bad_rate_fail_cleanly_with_json_error() {
    let session_file = temp_path("serve-invalid-session.json");
    let out = Command::new(bin_path())
        .args([
            "serve",
            "--device",
            "bad://invalid",
            "--port",
            "0",
            "--no-rigctl",
            "--json",
            "--session",
            session_file.to_str().expect("utf8 session path"),
        ])
        .output()
        .expect("run serve with invalid device URI");

    assert!(!out.status.success(), "expected non-zero exit status");
    assert!(
        !session_file.exists(),
        "session.json must not be created on backend startup error"
    );
    let err_json: Value = serde_json::from_slice(&out.stdout).expect("structured JSON error");
    assert_eq!(err_json["command"], "serve");
    assert!(
        err_json["error"]
            .as_str()
            .is_some_and(|s| s.contains("bad://")),
        "expected error mentioning bad://, got {err_json}"
    );

    // Zero sample rate also fails cleanly with structured JSON error.
    let bad_rate = Command::new(bin_path())
        .args([
            "serve",
            "--device",
            "sim",
            "--rate",
            "0",
            "--port",
            "0",
            "--no-rigctl",
            "--json",
        ])
        .output()
        .expect("run serve with zero rate");
    assert!(!bad_rate.status.success());
    let rate_json: Value = serde_json::from_slice(&bad_rate.stdout).expect("JSON error for rate 0");
    assert_eq!(rate_json["command"], "serve");
    assert!(rate_json["error"].as_str().is_some());

    // Non-JSON mode reports error on stderr and exits non-zero.
    let human_err = Command::new(bin_path())
        .args([
            "serve",
            "--device",
            "bad://invalid",
            "--port",
            "0",
            "--no-rigctl",
        ])
        .output()
        .expect("run serve human mode invalid URI");
    assert!(!human_err.status.success());
    assert!(String::from_utf8_lossy(&human_err.stderr).contains("bad://"));
}

#[test]
#[allow(clippy::too_many_lines)]
fn serve_device_rtl_tcp_exposes_uri_and_streams_live_iq_changes() {
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
    use std::sync::Arc;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock rtl_tcp");
    let rtl_port = listener.local_addr().expect("local addr").port();
    let mode = Arc::new(AtomicU8::new(0)); // 0 = -fs/4 low amp, 1 = +fs/4 high amp
    let stop = Arc::new(AtomicBool::new(false));
    let mode_srv = Arc::clone(&mode);
    let stop_srv = Arc::clone(&stop);

    let mock_server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept rtl_tcp client");
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
        // 12-byte RTL0 header: magic "RTL0", tuner R820T (5), gain count 29.
        let mut hdr = [0u8; 12];
        hdr[0..4].copy_from_slice(b"RTL0");
        hdr[4..8].copy_from_slice(&5u32.to_be_bytes());
        hdr[8..12].copy_from_slice(&29u32.to_be_bytes());
        stream.write_all(&hdr).expect("write RTL0 header");
        stream.flush().expect("flush RTL0 header");

        // Drain the two initial 5-byte commands sent by open_device (rate + freq).
        let mut cmd_buf = [0u8; 10];
        stream
            .read_exact(&mut cmd_buf)
            .expect("read rate+freq cmds");

        let mut cursor = 0u64;
        let mut iq_buf = vec![0u8; 1024 * 2];
        while !stop_srv.load(Ordering::Relaxed) {
            let (frac, amp) = if mode_srv.load(Ordering::Relaxed) == 0 {
                (-0.25_f32, 0.25_f32)
            } else {
                (0.25_f32, 0.70_f32)
            };
            for pair in iq_buf.chunks_exact_mut(2) {
                let phase = std::f32::consts::TAU * frac * (cursor as f32);
                let i = ((phase.cos() * amp) * 127.5 + 127.5)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                let q = ((phase.sin() * amp) * 127.5 + 127.5)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                pair[0] = i;
                pair[1] = q;
                cursor = cursor.wrapping_add(1);
            }
            if stream.write_all(&iq_buf).is_err() {
                break;
            }
            if mode_srv.load(Ordering::Relaxed) == 0 {
                thread::sleep(Duration::from_millis(1));
            }
        }
    });

    let device_uri = format!("rtl_tcp://127.0.0.1:{rtl_port}");
    let expected_id = format!("rtl_tcp:127.0.0.1:{rtl_port}");
    let session_file = temp_path("serve-rtl-tcp-live.json");
    let (guard, ws_port, _rigctl_port) = spawn_serve(
        &session_file,
        &[
            "--device",
            &device_uri,
            "--freq",
            "100000000",
            "--rate",
            "2048000",
        ],
    );

    let (mut tx, mut rx) = ws_connect(ws_port);
    let state = ws_rpc(&mut tx, &mut rx, r#"{"id":1,"method":"engine.getState"}"#);
    assert_eq!(state["ok"], true);
    assert_eq!(state["result"]["centerFreq"], json!(100_000_000.0));
    assert_eq!(state["result"]["sampleRate"], json!(2_048_000.0));
    assert_eq!(state["result"]["selectedSource"], json!(expected_id));
    assert_eq!(state["result"]["sources"], json!([expected_id]));
    assert_eq!(
        state["result"]["hardwareSchema"]["selectedDevice"],
        json!(expected_id)
    );

    // source.start emits RPC ok + exact live wire frame sizes (4128, 20, 144, 144, 40).
    let start = ws_rpc(&mut tx, &mut rx, r#"{"id":2,"method":"source.start"}"#);
    assert_eq!(start["ok"], true);
    assert_eq!(start["result"]["running"], true);
    let (_, f1) = read_ws_server_frame(&mut rx);
    let (_, f2) = read_ws_server_frame(&mut rx);
    let (_, f3) = read_ws_server_frame(&mut rx);
    let (_, f4) = read_ws_server_frame(&mut rx);
    let (_, f5) = read_ws_server_frame(&mut rx);
    assert_eq!(
        [f1.len(), f2.len(), f3.len(), f4.len(), f5.len()],
        [4128, 20, 144, 144, 40]
    );

    let sfft1 = SfftFrame::decode(&f1).expect("decode sfft1");
    let smtr1 = SmtrFrame::decode(&f2).expect("decode smtr1");
    let scon1 = SconFrame::decode(&f4).expect("decode scon1");
    let peak1 = sfft1
        .bins
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .expect("peak1")
        .0;
    assert!(
        peak1.abs_diff(256) <= 1,
        "expected peak near 256, got {peak1}"
    );
    assert_eq!(scon1.snr_db, smtr1.vfo_snr_db);

    // Switch live rtl_tcp IQ to +fs/4 high amplitude; drain TCP socket buffer via SYNC until observed.
    mode.store(1, Ordering::Relaxed);
    let mut saw_switched = false;
    for _ in 0..2048 {
        send_ws_masked_binary(&mut tx, b"SYNC");
        let (op1, sf1) = read_ws_server_frame(&mut rx);
        let (op2, sf2) = read_ws_server_frame(&mut rx);
        assert_eq!([op1, op2], [0x2, 0x2]);
        let sfft2 = SfftFrame::decode(&sf1).expect("decode sfft2");
        let smtr2 = SmtrFrame::decode(&sf2).expect("decode smtr2");
        let peak2 = sfft2
            .bins
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .expect("peak2")
            .0;
        if peak2.abs_diff(768) <= 1 && smtr2.peak_mag > smtr1.peak_mag + 0.3 {
            assert!(smtr2.rms_dbfs > smtr1.rms_dbfs + 6.0);
            saw_switched = true;
            break;
        }
    }
    assert!(
        saw_switched,
        "expected live SFFT/SMTR frames to reflect rtl_tcp IQ tone switch"
    );

    // source.stop halts further frame emission while keeping RPC responsive.
    let stop_resp = ws_rpc(&mut tx, &mut rx, r#"{"id":3,"method":"source.stop"}"#);
    assert_eq!(stop_resp["ok"], true);
    assert_eq!(stop_resp["result"]["running"], false);
    let ping = ws_rpc(&mut tx, &mut rx, r#"{"id":4,"method":"bridge.ping"}"#);
    assert_eq!(ping["ok"], true);
    assert_eq!(ping["result"]["pong"], true);
    let after = ws_rpc(&mut tx, &mut rx, r#"{"id":5,"method":"engine.getState"}"#);
    assert_eq!(after["result"]["running"], false);
    assert_eq!(after["result"]["hardwareSchema"]["running"], false);

    stop.store(true, Ordering::Relaxed);
    drop(guard);
    let _ = mock_server.join();
    let _ = std::fs::remove_file(&session_file);
}
