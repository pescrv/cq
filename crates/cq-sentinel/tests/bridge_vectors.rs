//! Deterministic wire-format and live loopback compliance tests for
//! `cq-sentinel serve` against `docs/studio/BRIDGE_PROTOCOL_VECTORS.md` and
//! `docs/studio/SIDECAR_INTEGRATION.md`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cq_protocol::{
    BinaryFrameHeader, BinaryFrameTag, IqPoint, ProtocolError, SaudFrame, SconFrame, SfftFrame,
    SimgFrame, SmtrFrame, ThinStreamBudget, ThinStreamConfig, ThinStreamPacket, WireFrame,
    FRAME_HEADER_LEN, THIN_STREAM_DEFAULT_BYTES_PER_SEC, THIN_STREAM_MAX_BYTES_PER_SEC,
    THIN_STREAM_MIN_BYTES_PER_SEC,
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
    std::env::temp_dir().join(format!("cq-sentinel-vectors-{nanos}-{name}"))
}

fn hex_to_bytes(hex: &str) -> Vec<u8> {
    let clean: String = hex.chars().filter(|c| !c.is_whitespace()).collect();
    assert_eq!(clean.len() % 2, 0, "hex string must have even length");
    (0..clean.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&clean[i..i + 2], 16).expect("valid hex byte"))
        .collect()
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_serve(extra_args: &[&str], session_file: &std::path::Path) -> (ChildGuard, Value) {
    let mut cmd = Command::new(bin_path());
    cmd.args([
        "serve",
        "--port",
        "0",
        "--rigctl-port",
        "0",
        "--json",
        "--session",
        session_file.to_str().expect("utf8 session path"),
    ]);
    cmd.args(extra_args);
    cmd.env("CQ_SENTINEL_DATA_DIR", session_file.with_extension("data"));
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn cq-sentinel serve");
    let stdout = child.stdout.take().expect("serve stdout");
    let guard = ChildGuard(child);

    let mut ready_reader = BufReader::new(stdout);
    let mut ready_line = String::new();
    ready_reader
        .read_line(&mut ready_line)
        .expect("read ready line");
    let ready: Value = serde_json::from_str(&ready_line).expect("valid ready json");
    (guard, ready)
}

fn ws_connect(ws_port: u16) -> (TcpStream, BufReader<TcpStream>) {
    let mut ws = TcpStream::connect(("127.0.0.1", ws_port)).expect("connect ws");
    ws.set_read_timeout(Some(Duration::from_secs(3)))
        .expect("read timeout");
    write!(
        ws,
        "GET / HTTP/1.1\r\n\
         Host: 127.0.0.1:{ws_port}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n"
    )
    .expect("send upgrade");
    ws.flush().expect("flush upgrade");

    let mut reader = BufReader::new(ws.try_clone().expect("clone ws"));
    let mut headers = String::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).expect("read header line");
        headers.push_str(&line);
        if line == "\r\n" || line.is_empty() {
            break;
        }
    }
    assert!(
        headers.starts_with("HTTP/1.1 101"),
        "expected 101 Switching Protocols, got: {headers}"
    );
    assert!(
        headers.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
        "bad Sec-WebSocket-Accept: {headers}"
    );
    (ws, reader)
}

fn send_ws_masked(stream: &mut TcpStream, opcode: u8, payload: &[u8]) {
    let mask = [0x11u8, 0x22, 0x33, 0x44];
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x80 | (opcode & 0x0f));
    if payload.len() <= 125 {
        frame.push(0x80 | (payload.len() as u8));
    } else if payload.len() <= 65_535 {
        frame.push(0x80 | 0x7e);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 0x7f);
        frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    for (i, &b) in payload.iter().enumerate() {
        frame.push(b ^ mask[i & 3]);
    }
    stream.write_all(&frame).expect("write ws frame");
    stream.flush().expect("flush ws frame");
}

fn read_ws_frame(reader: &mut BufReader<TcpStream>) -> (u8, Vec<u8>) {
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

fn rpc_call(ws: &mut TcpStream, reader: &mut BufReader<TcpStream>, raw_json: &str) -> Value {
    send_ws_masked(ws, 0x1, raw_json.as_bytes());
    let (op, body) = read_ws_frame(reader);
    assert_eq!(op, 0x1, "expected text frame for RPC response");
    serde_json::from_slice(&body).expect("valid RPC response JSON")
}

// ---------------------------------------------------------------------------
// 1. Exact binary frame hex vectors (docs/studio/BRIDGE_PROTOCOL_VECTORS.md §2)
// ---------------------------------------------------------------------------

#[test]
fn binary_frame_hex_vectors_match_spec() {
    // 2.1 SFFT (48 bytes)
    let sfft = SfftFrame {
        center_freq_hz: 145_500_000.0,
        sample_rate_hz: 2_048_000.0,
        min_db: -120.0,
        max_db: -10.0,
        bins: vec![-95.5, -80.25, -42.0, -90.0],
    };
    let sfft_expected = hex_to_bytes(
        "53 46 46 54 04 00 00 00 00 00 00 c0 4e 58 a1 41 \
         00 00 00 00 00 40 3f 41 00 00 f0 c2 00 00 20 c1 \
         00 00 bf c2 00 80 a0 c2 00 00 28 c2 00 00 b4 c2",
    );
    let sfft_wire = sfft.encode().expect("encode SFFT");
    assert_eq!(sfft_wire.len(), 48);
    assert_eq!(sfft_wire, sfft_expected);
    assert_eq!(SfftFrame::decode(&sfft_wire).expect("decode SFFT"), sfft);

    // 2.2 SAUD (28 bytes)
    let saud = SaudFrame {
        sample_rate_hz: 48_000,
        channels: 2,
        frames: 3,
        seq: 99,
        pcm: vec![-1000, 1000, 0, 500, -500, 32_767],
    };
    let saud_expected = hex_to_bytes(
        "53 41 55 44 80 bb 00 00 02 00 03 00 63 00 00 00 \
         18 fc e8 03 00 00 f4 01 0c fe ff 7f",
    );
    let saud_wire = saud.encode().expect("encode SAUD");
    assert_eq!(saud_wire.len(), 28);
    assert_eq!(saud_wire, saud_expected);
    assert_eq!(SaudFrame::decode(&saud_wire).expect("decode SAUD"), saud);

    // 2.3 SMTR (20 bytes)
    let smtr = SmtrFrame {
        peak_mag: 0.75,
        rms_dbfs: -18.5,
        clip_ratio: 0.001_f32,
        vfo_snr_db: 24.25,
    };
    let smtr_expected = hex_to_bytes(
        "53 4d 54 52 00 00 40 3f 00 00 94 c1 6f 12 83 3a \
         00 00 c2 41",
    );
    let smtr_wire = smtr.encode();
    assert_eq!(smtr_wire.len(), 20);
    assert_eq!(smtr_wire.as_slice(), smtr_expected.as_slice());
    assert_eq!(SmtrFrame::decode(&smtr_wire).expect("decode SMTR"), smtr);

    // 2.4 SCON (32 bytes)
    let scon = SconFrame {
        snr_db: 14.5,
        flags: 3,
        points: vec![
            IqPoint { i: 0.707, q: 0.707 },
            IqPoint {
                i: -0.707,
                q: 0.707,
            },
        ],
    };
    let scon_expected = hex_to_bytes(
        "53 43 4f 4e 02 00 00 00 00 00 68 41 03 00 00 00 \
         f4 fd 34 3f f4 fd 34 3f f4 fd 34 bf f4 fd 34 3f",
    );
    let scon_wire = scon.encode().expect("encode SCON");
    assert_eq!(scon_wire.len(), 32);
    assert_eq!(scon_wire, scon_expected);
    assert_eq!(SconFrame::decode(&scon_wire).expect("decode SCON"), scon);

    // 2.5 SIMG (56 bytes) + strict trailing-byte rejection
    let simg = SimgFrame {
        width: 4,
        row_index: 12,
        row_count: 2,
        channels: 3,
        flags: SimgFrame::FLAG_FINAL_TILE,
        seq: 55,
        timestamp_ms: 1_735_150_000_000,
        pixels: (0u8..24).collect(),
    };
    let simg_expected = hex_to_bytes(
        "53 49 4d 47 04 00 00 00 0c 00 00 00 02 00 00 00 \
         03 00 01 00 37 00 00 00 80 d7 ff fe 93 01 00 00 \
         00 01 02 03 04 05 06 07 08 09 0a 0b 0c 0d 0e 0f \
         10 11 12 13 14 15 16 17",
    );
    let simg_wire = simg.encode().expect("encode SIMG");
    assert_eq!(simg_wire.len(), 56);
    assert_eq!(simg_wire, simg_expected);
    assert_eq!(SimgFrame::decode(&simg_wire).expect("decode SIMG"), simg);

    let mut simg_extra = simg_wire;
    simg_extra.push(0xff);
    assert!(matches!(
        SimgFrame::decode(&simg_extra),
        Err(ProtocolError::LengthMismatch {
            declared: 24,
            actual: 25
        })
    ));
}

#[test]
fn sfft_u8_hex_vector_matches_spec() {
    let sfft_u8 = SfftFrame {
        center_freq_hz: 145_500_000.0,
        sample_rate_hz: 2_048_000.0,
        min_db: -110.0,
        max_db: -10.0,
        bins: vec![-120.0, -60.0, -10.0, 5.0],
    };
    let sfft_u8_expected = hex_to_bytes(
        "53 46 46 54 04 00 00 80 00 00 00 c0 4e 58 a1 41 \
         00 00 00 00 00 40 3f 41 00 00 dc c2 00 00 20 c1 \
         00 80 ff ff",
    );
    let sfft_u8_wire = sfft_u8.encode_u8().expect("encode SFFT u8");
    assert_eq!(sfft_u8_wire.len(), 36);
    assert_eq!(sfft_u8_wire, sfft_u8_expected);
    let decoded_u8 = SfftFrame::decode_strict(&sfft_u8_wire).expect("decode SFFT u8");
    assert_eq!(decoded_u8.bins.len(), 4);
}

// ---------------------------------------------------------------------------
// 2. Thin-Stream envelope hex vectors & budget limits (§3)
// ---------------------------------------------------------------------------

#[test]
fn thin_stream_hex_vectors_and_budget_limits_match_spec() {
    assert_eq!(FRAME_HEADER_LEN, 16);
    assert_eq!(THIN_STREAM_MIN_BYTES_PER_SEC, 81_920);
    assert_eq!(THIN_STREAM_DEFAULT_BYTES_PER_SEC, 153_600);
    assert_eq!(THIN_STREAM_MAX_BYTES_PER_SEC, 307_200);

    // 3.1 Generic envelope (20 bytes)
    let pkt =
        ThinStreamPacket::new(BinaryFrameTag::Fft, 12, vec![0x01, 0x02, 0x03, 0x04]).expect("pkt");
    let pkt_expected = hex_to_bytes("53 46 46 54 01 00 00 00 0c 00 00 00 04 00 00 00 01 02 03 04");
    let pkt_wire = pkt.encode();
    assert_eq!(pkt_wire, pkt_expected);
    assert_eq!(ThinStreamPacket::decode(&pkt_wire).expect("decode"), pkt);

    // 3.1 Wrapped SMTR frame (36 bytes)
    let smtr = SmtrFrame {
        peak_mag: 0.75,
        rms_dbfs: -18.5,
        clip_ratio: 0.001_f32,
        vfo_snr_db: 24.25,
    };
    let wrapped = ThinStreamPacket::new(BinaryFrameTag::Meter, 7, smtr.encode().to_vec())
        .expect("wrapped smtr");
    let wrapped_expected = hex_to_bytes(
        "53 4d 54 52 01 00 00 00 07 00 00 00 14 00 00 00 \
         53 4d 54 52 00 00 40 3f 00 00 94 c1 6f 12 83 3a \
         00 00 c2 41",
    );
    assert_eq!(wrapped.encode(), wrapped_expected);

    // Envelope validation errors
    assert!(matches!(
        BinaryFrameHeader::unframe(&pkt_wire[..8]),
        Err(ProtocolError::TooShort {
            expected: 16,
            actual: 8
        })
    ));
    let mut bad_len = pkt_wire;
    bad_len.push(0x99);
    assert!(matches!(
        BinaryFrameHeader::unframe(&bad_len),
        Err(ProtocolError::LengthMismatch {
            declared: 4,
            actual: 5
        })
    ));

    // 3.2 Budget presets
    let low = ThinStreamConfig::for_budget(80 * 1024);
    assert_eq!(low.fft_fps, 15);
    assert_eq!(low.fft_bins, 1024);
    assert_eq!(low.audio_bitrate_kbps, 24);
    assert!(!low.allow_raw_iq_on_lan);
    assert_eq!(low.estimated_bytes_per_sec(), 65_320);

    let mid = ThinStreamConfig::for_budget(150 * 1024);
    assert_eq!(mid, ThinStreamConfig::default());
    assert_eq!(mid.fft_fps, 20);
    assert_eq!(mid.fft_bins, 1024);
    assert_eq!(mid.audio_bitrate_kbps, 32);
    assert_eq!(mid.estimated_bytes_per_sec(), 86_960);

    let high = ThinStreamConfig::for_budget(300 * 1024);
    assert_eq!(high.fft_fps, 30);
    assert_eq!(high.fft_bins, 1536);
    assert_eq!(high.audio_bitrate_kbps, 64);
    assert_eq!(high.estimated_bytes_per_sec(), 193_680);

    // Backpressure accounting
    let mut budget = ThinStreamBudget::new(mid.estimated_bytes_per_sec());
    assert!(budget.try_consume(80_000));
    assert!(!budget.try_consume(10_000));
    assert_eq!(budget.dropped_frames, 1);
    assert_eq!(budget.remaining_bytes(), 6_960);
    budget.reset_window();
    assert_eq!(budget.remaining_bytes(), mid.estimated_bytes_per_sec());
}

// ---------------------------------------------------------------------------
// 3. Live `serve` WebSocket RPC, frames, TX safety, and error handling (§4, §6)
// ---------------------------------------------------------------------------

#[test]
#[allow(clippy::too_many_lines)]
fn serve_rpc_matrix_tx_safety_and_binary_frames() {
    let session_file = temp_path("rpc-session.json");
    let (_guard, ready) = spawn_serve(&["--device", "sim"], &session_file);
    assert_eq!(ready["simulated"], Value::Bool(true));
    let ws_port = ready["wsPort"].as_u64().expect("wsPort") as u16;
    let rigctl_port = ready["rigctlPort"].as_u64().expect("rigctlPort") as u16;

    // Verify session.json matches §6 schema exactly.
    let session_raw = std::fs::read_to_string(&session_file).expect("read session.json");
    let session: Value = serde_json::from_str(&session_raw).expect("valid session.json");
    assert_eq!(session["version"], env!("CARGO_PKG_VERSION"));
    assert!(session["pid"].as_u64().unwrap_or(0) > 0);
    assert_eq!(session["wsUrl"], format!("ws://127.0.0.1:{ws_port}"));
    assert_eq!(session["wsPort"], ws_port);
    assert_eq!(session["rigctlPort"], rigctl_port);
    assert_eq!(session["thinStream"], Value::Bool(false));
    assert_eq!(session["safetyMode"], "rx_only");

    let (mut ws, mut reader) = ws_connect(ws_port);

    // Ping -> Pong echo
    send_ws_masked(&mut ws, 0x9, b"cq-ping");
    let (op, pong) = read_ws_frame(&mut reader);
    assert_eq!(op, 0xA);
    assert_eq!(pong, b"cq-ping");

    // bridge.ping
    let ping_resp = rpc_call(&mut ws, &mut reader, r#"{"id":1,"method":"bridge.ping"}"#);
    assert_eq!(ping_resp["id"], 1);
    assert_eq!(ping_resp["ok"], true);
    assert_eq!(ping_resp["result"]["pong"], true);
    assert_eq!(ping_resp["result"]["clients"], 1);
    assert_eq!(ping_resp["result"]["port"], ws_port);
    assert!(ping_resp["result"]["uptimeMs"].is_u64());

    // engine.getState initial snapshot
    let st = rpc_call(
        &mut ws,
        &mut reader,
        r#"{"id":2,"method":"engine.getState"}"#,
    );
    assert_eq!(st["ok"], true);
    assert_eq!(st["result"]["running"], true);
    assert_eq!(st["result"]["centerFreq"], json!(145_775_000.0));
    assert_eq!(st["result"]["sampleRate"], json!(2_048_000.0));
    assert_eq!(st["result"]["fftMin"], json!(-110.0));
    assert_eq!(st["result"]["fftMax"], json!(-10.0));
    assert_eq!(st["result"]["selectedVfo"], "Radio");
    assert_eq!(st["result"]["sources"], json!(["sim:0"]));
    assert_eq!(st["result"]["rigctl"]["listening"], true);
    assert_eq!(st["result"]["rigctl"]["port"], rigctl_port);
    assert_eq!(st["result"]["tx"]["backend"], "loopback");
    assert_eq!(st["result"]["tx"]["bandAllowed"], true);
    assert_eq!(st["result"]["tx"]["totSec"], 180);

    // decoders.list: 13 exact registered IDs
    let dec_list = rpc_call(&mut ws, &mut reader, r#"{"id":3,"method":"decoders.list"}"#);
    let ids: Vec<&str> = dec_list["result"]["decoders"]
        .as_array()
        .expect("decoders array")
        .iter()
        .filter_map(|d| d["module"].as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "adsb",
            "ais",
            "aprs",
            "acars",
            "cw",
            "dmr",
            "ft8",
            "ft4",
            "lora",
            "pocsag",
            "vor",
            "noaa-apt",
            "meteor-lrpt"
        ]
    );

    // Core mutations
    let tune = rpc_call(
        &mut ws,
        &mut reader,
        r#"{"id":4,"method":"tuner.setFrequency","params":{"freq":145500000.0,"vfo":"Radio","mode":"normal"}}"#,
    );
    assert_eq!(tune["ok"], true);
    assert_eq!(tune["result"]["centerFreq"], json!(145_500_000.0));

    let act = rpc_call(
        &mut ws,
        &mut reader,
        r#"{"id":5,"method":"decoders.activate","params":{"module":"aprs","enabled":true}}"#,
    );
    assert_eq!(act["ok"], true, "{act}");
    assert_eq!(act["result"]["frequencies"], json!([144_800_000]));
    assert_eq!(act["result"]["simulated"], true);

    let vfo_c = rpc_call(
        &mut ws,
        &mut reader,
        r#"{"id":6,"method":"vfo.create","params":{"name":"APRS","offset":25000.0,"bandwidth":12500.0}}"#,
    );
    assert_eq!(vfo_c["ok"], true);
    let vfo_s = rpc_call(
        &mut ws,
        &mut reader,
        r#"{"id":7,"method":"vfo.select","params":{"name":"APRS"}}"#,
    );
    assert_eq!(vfo_s["result"]["selected"], "APRS");
    let vfo_r = rpc_call(
        &mut ws,
        &mut reader,
        r#"{"id":8,"method":"vfo.remove","params":{"name":"APRS"}}"#,
    );
    assert_eq!(vfo_r["result"]["removed"], "APRS");

    let sql = rpc_call(
        &mut ws,
        &mut reader,
        r#"{"id":9,"method":"radio.setSquelch","params":{"enabled":true,"level":-55.0}}"#,
    );
    assert_eq!(sql["ok"], true);
    assert_eq!(sql["result"]["squelchEnabled"], true);
    assert_eq!(sql["result"]["squelchLevel"], json!(-55.0));

    let fft_r = rpc_call(
        &mut ws,
        &mut reader,
        r#"{"id":11,"method":"fft.setRange","params":{"min":-120.0,"max":-20.0}}"#,
    );
    assert_eq!(
        fft_r,
        json!({"id": 11, "ok": true, "result": {"min": -120.0, "max": -20.0, "simulated": true}})
    );

    // TX safety interlock: out-of-band ITU-R1 configures with bandAllowed=false, pins loopback, fails closed on arm
    let tx_cfg = rpc_call(
        &mut ws,
        &mut reader,
        r#"{"id":12,"method":"tx.configure","params":{"freqHz":147000000.0,"mode":"CW","cwWpm":20,"backend":"pluto"}}"#,
    );
    assert_eq!(tx_cfg["ok"], true);
    assert_eq!(tx_cfg["result"]["bandAllowed"], false);
    assert_eq!(tx_cfg["result"]["backend"], "loopback");

    let tx_arm = rpc_call(
        &mut ws,
        &mut reader,
        r#"{"id":13,"method":"tx.setArmed","params":{"armed":true}}"#,
    );
    assert_eq!(
        tx_arm,
        json!({"id": 13, "ok": false, "error": "TX frequency outside legal ITU band"})
    );

    // Real typed AprsIgateStatus response (no catch-all stub)
    let igate = rpc_call(
        &mut ws,
        &mut reader,
        r#"{"id":14,"method":"aprs.igate.getStatus"}"#,
    );
    assert_eq!(igate["id"], 14);
    assert_eq!(igate["ok"], true);
    assert_eq!(igate["result"]["enabled"], false);
    assert_eq!(igate["result"]["connected"], false);
    assert_eq!(igate["result"]["port"], 14580);

    // TX safety interlock: tx.setPtt & tx.sendCw reject when unarmed / out-of-band / RX-only
    let ptt_reject = rpc_call(
        &mut ws,
        &mut reader,
        r#"{"id":141,"method":"tx.setPtt","params":{"ptt":true}}"#,
    );
    assert_eq!(ptt_reject["ok"], false);
    let cw_reject = rpc_call(
        &mut ws,
        &mut reader,
        r#"{"id":142,"method":"tx.sendCw","params":{"text":"CQ"}}"#,
    );
    assert_eq!(cw_reject["ok"], false);

    // Newly wired radio & source schema variants persist into engine.getState
    let deemph = rpc_call(
        &mut ws,
        &mut reader,
        r#"{"id":143,"method":"radio.setDeemphasis","params":{"us":75}}"#,
    );
    assert_eq!(deemph["ok"], true);
    assert_eq!(deemph["result"]["deemphasisUs"], 75);

    let dsp = rpc_call(
        &mut ws,
        &mut reader,
        r#"{"id":144,"method":"radio.setDsp","params":{"nbEnabled":true}}"#,
    );
    assert_eq!(dsp["ok"], false, "the noise blanker is not implemented");

    let schema = rpc_call(
        &mut ws,
        &mut reader,
        r#"{"id":145,"method":"source.getSchema","params":{}}"#,
    );
    assert_eq!(schema["ok"], true);
    assert_eq!(schema["result"]["source"], "sim:0");

    // Error handling: malformed JSON, unknown method, invalid params
    let bad_json = rpc_call(&mut ws, &mut reader, "{not valid json");
    assert!(bad_json["id"].is_null());
    assert_eq!(bad_json["ok"], false);
    assert!(bad_json["error"]
        .as_str()
        .unwrap_or("")
        .starts_with("invalid JSON:"));

    let unknown = rpc_call(
        &mut ws,
        &mut reader,
        r#"{"id":99,"method":"no.such.method"}"#,
    );
    assert_eq!(
        unknown,
        json!({"id": 99, "ok": false, "error": "unknown or invalid RPC method"})
    );

    let bad_params = rpc_call(
        &mut ws,
        &mut reader,
        r#"{"id":100,"method":"tuner.setFrequency","params":{}}"#,
    );
    assert_eq!(bad_params["id"], 100);
    assert_eq!(bad_params["ok"], false);

    // source.start emits JSON ok + SFFT, SMTR, SCON
    let start = rpc_call(&mut ws, &mut reader, r#"{"id":15,"method":"source.start"}"#);
    assert_eq!(
        start,
        json!({"id": 15, "ok": true, "result": {"running": true, "simulated": true}})
    );

    let (op1, f1) = read_ws_frame(&mut reader);
    assert_eq!(op1, 0x2);
    assert_eq!(&f1[..4], b"SFFT");
    let sfft = SfftFrame::decode(&f1).expect("SFFT");
    assert_eq!(sfft.bins.len(), 1024);
    assert_eq!(sfft.center_freq_hz, 145_500_000.0);
    assert_eq!(sfft.min_db, -120.0);
    assert_eq!(sfft.max_db, -20.0);
    assert!(matches!(WireFrame::decode(&f1), Ok(WireFrame::Fft(_))));

    let (op2, f2) = read_ws_frame(&mut reader);
    assert_eq!(op2, 0x2);
    assert_eq!(f2.len(), 20);
    assert_eq!(&f2[..4], b"SMTR");
    assert!(SmtrFrame::decode(&f2).is_ok());

    let (op3, f3) = read_ws_frame(&mut reader);
    assert_eq!(op3, 0x2);
    assert_eq!(&f3[..4], b"SCON");
    let scon = SconFrame::decode(&f3).expect("SCON");
    assert_eq!(scon.points.len(), 64);

    // Binary SYNC returns SFFT + SMTR pair
    send_ws_masked(&mut ws, 0x2, b"SYNC");
    let (sop1, sf1) = read_ws_frame(&mut reader);
    assert_eq!(sop1, 0x2);
    assert_eq!(&sf1[..4], b"SFFT");
    let (sop2, sf2) = read_ws_frame(&mut reader);
    assert_eq!(sop2, 0x2);
    assert_eq!(&sf2[..4], b"SMTR");

    // Oversized frame (> 16 MiB) cleanly terminates that connection without killing server
    let mut bad_ws = TcpStream::connect(("127.0.0.1", ws_port)).expect("connect bad ws");
    bad_ws
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("timeout");
    write!(
        bad_ws,
        "GET / HTTP/1.1\r\nHost: 127.0.0.1:{ws_port}\r\nUpgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n"
    )
    .expect("upgrade bad ws");
    bad_ws.flush().expect("flush");
    let mut bad_reader = BufReader::new(bad_ws.try_clone().expect("clone"));
    loop {
        let mut line = String::new();
        bad_reader.read_line(&mut line).expect("hdr");
        if line == "\r\n" || line.is_empty() {
            break;
        }
    }
    let oversized: u64 = 16 * 1024 * 1024 + 1;
    let mut hdr = vec![0x82, 0x80 | 0x7f];
    hdr.extend_from_slice(&oversized.to_be_bytes());
    hdr.extend_from_slice(&[0u8; 4]);
    let _ = bad_ws.write_all(&hdr);
    let _ = bad_ws.flush();
    // Server must still serve the existing client cleanly.
    let still_alive = rpc_call(&mut ws, &mut reader, r#"{"id":16,"method":"bridge.ping"}"#);
    assert_eq!(still_alive["ok"], true);

    // Audio is pushed once enabled, without any further request.
    let aud = rpc_call(
        &mut ws,
        &mut reader,
        r#"{"id":17,"method":"audio.configure","params":{"enabled":true,"vfo":"Radio"}}"#,
    );
    assert_eq!(aud["result"]["enabled"], true);
    let (op, raw) = read_ws_frame(&mut reader);
    assert_eq!(op, 0x2);
    let saud = SaudFrame::decode(&raw).expect("SAUD");
    assert_eq!(saud.sample_rate_hz, 48_000);
    assert_eq!(saud.channels, 1);
    assert_eq!(saud.frames, 960);

    let _ = std::fs::remove_file(&session_file);
}

// ---------------------------------------------------------------------------
// 4. Live `serve --thin-stream --no-rigctl` envelope verification (§3, §6)
// ---------------------------------------------------------------------------

#[test]
fn serve_thin_stream_wraps_every_frame_and_omits_rigctl_when_disabled() {
    let session_file = temp_path("thin-session.json");
    let mut child = Command::new(bin_path())
        .args([
            "serve",
            "--device",
            "sim",
            "--port",
            "0",
            "--no-rigctl",
            "--thin-stream",
            "--json",
            "--session",
            session_file.to_str().expect("utf8"),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn thin serve");
    let stdout = child.stdout.take().expect("stdout");
    let _guard = ChildGuard(child);

    let mut ready_line = String::new();
    BufReader::new(stdout)
        .read_line(&mut ready_line)
        .expect("ready line");
    let ready: Value = serde_json::from_str(&ready_line).expect("ready json");
    let ws_port = ready["wsPort"].as_u64().expect("wsPort") as u16;
    assert!(
        ready.get("rigctlPort").is_none(),
        "rigctlPort must be omitted when --no-rigctl"
    );
    assert_eq!(ready["thinStream"], true);
    assert_eq!(ready["spectrumFps"], 20);
    assert_eq!(ready["simulated"], true);

    let (mut ws, mut reader) = ws_connect(ws_port);
    let start = rpc_call(&mut ws, &mut reader, r#"{"id":1,"method":"source.start"}"#);
    assert_eq!(start["ok"], true);

    let expected_tags = [
        BinaryFrameTag::Fft,
        BinaryFrameTag::Meter,
        BinaryFrameTag::Constellation,
    ];
    let mut prev_seq = None;
    for tag in expected_tags {
        let (op, raw) = read_ws_frame(&mut reader);
        assert_eq!(op, 0x2);
        let pkt = ThinStreamPacket::decode(&raw).expect("valid ThinStreamPacket");
        assert_eq!(pkt.header.tag, tag);
        assert_eq!(pkt.header.version, BinaryFrameHeader::CURRENT_VERSION);
        assert_eq!(pkt.header.payload_len as usize, pkt.payload.len());
        assert_eq!(&pkt.payload[..4], &tag.as_bytes());
        if let Some(prev) = prev_seq {
            assert!(pkt.header.sequence > prev, "sequence must advance");
        }
        prev_seq = Some(pkt.header.sequence);
    }

    // SYNC also emits Thin-Stream wrapped SFFT u8 (1072 B) + SMTR (36 B)
    send_ws_masked(&mut ws, 0x2, b"SYNC");
    for tag in [BinaryFrameTag::Fft, BinaryFrameTag::Meter] {
        let (op, raw) = read_ws_frame(&mut reader);
        assert_eq!(op, 0x2);
        let pkt = ThinStreamPacket::decode(&raw).expect("SYNC ThinStreamPacket");
        assert_eq!(pkt.header.tag, tag);
        assert_eq!(&pkt.payload[..4], &tag.as_bytes());
        if tag == BinaryFrameTag::Fft {
            assert_eq!(raw.len(), 16 + 32 + 1024);
            let decoded = SfftFrame::decode_strict(&pkt.payload).expect("valid SFFT u8");
            assert_eq!(decoded.bins.len(), 1024);
        }
    }

    let _ = std::fs::remove_file(&session_file);
}

// ---------------------------------------------------------------------------
// 5. `rigctl` TCP (:4532 protocol) smoke sequence & error handling (§5)
// ---------------------------------------------------------------------------

#[test]
fn rigctl_tcp_matches_documented_commands_and_errors() {
    let session_file = temp_path("rigctl-session.json");
    let (_guard, ready) = spawn_serve(&["--device", "sim"], &session_file);
    assert_eq!(ready["simulated"], Value::Bool(true));
    let ws_port = ready["wsPort"].as_u64().expect("wsPort") as u16;
    let rigctl_port = ready["rigctlPort"].as_u64().expect("rigctlPort") as u16;

    let mut rig = TcpStream::connect(("127.0.0.1", rigctl_port)).expect("connect rigctl");
    rig.set_read_timeout(Some(Duration::from_secs(2)))
        .expect("timeout");
    let mut reader = BufReader::new(rig.try_clone().expect("clone"));

    let send = |rig: &mut TcpStream, reader: &mut BufReader<TcpStream>, cmd: &str| -> String {
        writeln!(rig, "{cmd}").expect("write cmd");
        rig.flush().expect("flush cmd");
        let mut line = String::new();
        reader.read_line(&mut line).expect("read reply");
        line
    };

    // Exact §5 copy-paste smoke sequence
    assert_eq!(send(&mut rig, &mut reader, "F 145500000"), "RPRT 0\n");
    assert_eq!(send(&mut rig, &mut reader, "f"), "145500000\n");
    assert_eq!(send(&mut rig, &mut reader, "\\chk_vfo"), "CHKVFO 0\n");
    assert_eq!(send(&mut rig, &mut reader, "M FM 12500"), "RPRT 0\n");
    assert_eq!(send(&mut rig, &mut reader, "m"), "FM\n");
    let mut pb = String::new();
    reader.read_line(&mut pb).expect("passband");
    assert_eq!(pb, "12500\n");
    assert_eq!(send(&mut rig, &mut reader, "l SQL"), "-60.00\n");
    assert_eq!(send(&mut rig, &mut reader, "\\get_powerstat"), "1\n");

    // Additional commands
    assert_eq!(
        send(&mut rig, &mut reader, "M ?"),
        "FM WFM AM SAM USB LSB CW\n"
    );
    assert_eq!(send(&mut rig, &mut reader, "v"), "Radio\n");
    assert_eq!(send(&mut rig, &mut reader, "V APRS"), "RPRT -1\n");
    assert_eq!(send(&mut rig, &mut reader, "V Radio"), "RPRT 0\n");
    assert_eq!(send(&mut rig, &mut reader, "V ?"), "VFOA\n");
    assert_eq!(send(&mut rig, &mut reader, "s"), "0\n");
    let mut tx_vfo = String::new();
    reader.read_line(&mut tx_vfo).expect("tx vfo");
    assert_eq!(tx_vfo, "VFOA\n");
    assert_eq!(send(&mut rig, &mut reader, "S 0 VFOA"), "RPRT 0\n");
    let strength: f64 = send(&mut rig, &mut reader, "l STRENGTH")
        .trim()
        .parse()
        .expect("measured level");
    assert!((-150.0..0.0).contains(&strength), "{strength}");
    assert_eq!(send(&mut rig, &mut reader, "L SQL -42.5"), "RPRT 0\n");
    assert_eq!(send(&mut rig, &mut reader, "l SQL"), "-42.50\n");
    assert_eq!(send(&mut rig, &mut reader, "AOS"), "RPRT 0\n");
    assert_eq!(send(&mut rig, &mut reader, "LOS"), "RPRT 0\n");
    assert_eq!(send(&mut rig, &mut reader, "\\stop"), "RPRT 0\n");
    assert_eq!(send(&mut rig, &mut reader, "\\get_powerstat"), "0\n");
    assert_eq!(send(&mut rig, &mut reader, "\\start"), "RPRT 0\n");

    // \dump_state returns non-empty Hamlib capability stub
    writeln!(rig, "\\dump_state").expect("write dump_state");
    rig.flush().expect("flush");
    let mut first_dump = String::new();
    reader.read_line(&mut first_dump).expect("dump line 1");
    assert_eq!(first_dump, "1\n");
    for _ in 0..4 {
        let mut line = String::new();
        reader.read_line(&mut line).expect("dump line");
        assert_ne!(line, "");
    }

    // Error handling
    assert_eq!(send(&mut rig, &mut reader, "Z"), "RPRT -1\n");
    assert_eq!(send(&mut rig, &mut reader, "M FM"), "RPRT -1\n");
    assert_eq!(send(&mut rig, &mut reader, "F not_a_freq"), "RPRT -1\n");

    // Clean disconnect on `q`
    writeln!(rig, "q").expect("write q");
    rig.flush().expect("flush q");
    let mut eof = String::new();
    let n = reader.read_line(&mut eof).expect("eof after quit");
    assert_eq!(n, 0, "expected socket close after q");

    // Confirm shared state visible over WS
    let (mut ws, mut ws_reader) = ws_connect(ws_port);
    let st = rpc_call(
        &mut ws,
        &mut ws_reader,
        r#"{"id":1,"method":"engine.getState"}"#,
    );
    assert_eq!(st["result"]["centerFreq"], json!(145_500_000.0));
    assert_eq!(st["result"]["selectedVfo"], "Radio");
    assert_eq!(st["result"]["radio"]["mode"], "FM");
    assert_eq!(st["result"]["radio"]["squelchLevel"], json!(-42.5));
    // AOS and LOS left a real recording behind.
    let wav = st["result"]["live"]["lastAudioRecording"].clone();
    let bytes = std::fs::metadata(wav["dataPath"].as_str().expect("dataPath"))
        .expect("wav exists")
        .len();
    assert_eq!(bytes, 44 + 2 * wav["samples"].as_u64().expect("samples"));

    let _ = std::fs::remove_dir_all(session_file.with_extension("data"));
    let _ = std::fs::remove_file(&session_file);
}
