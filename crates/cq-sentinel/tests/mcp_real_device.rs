//! End-to-end tests of `cq-sentinel mcp --device <uri>` over stdio JSON-RPC.
//!
//! Uses real independently generated APRS audio (`tests/fixtures/aprs_gen_packets.wav`),
//! FM-modulated into `SigMF` recordings and a mock `rtl_tcp` server. No hardware required.

mod common;

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::{cu8, fixture, fm, shift, stretch, Iq};
use cq_protocol::MCP_RESPONSE_BUDGET_BYTES;
use serde_json::{json, Value};

const RATE: u32 = 256_000;
const APRS_HZ: u64 = 144_800_000;
const TONE_HZ: u64 = 145_500_000;

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_cq-sentinel")
}

fn temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("cq-mcp-e2e-{label}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

struct McpClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl McpClient {
    fn spawn(args: &[&str]) -> Self {
        let mut child = Command::new(bin_path())
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn cq-sentinel mcp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin,
            stdout,
            next_id: 1,
        }
    }

    fn call_raw(&mut self, method: &str, params: &Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(self.stdin, "{req}").expect("write mcp req");
        self.stdin.flush().expect("flush mcp req");
        let mut line = String::new();
        let n = self.stdout.read_line(&mut line).expect("read mcp reply");
        assert!(n > 0, "unexpected EOF from cq-sentinel mcp");
        serde_json::from_str(&line).expect("valid JSON-RPC response")
    }

    fn call_tool(&mut self, name: &str, args: &Value) -> (Value, bool) {
        let resp = self.call_raw("tools/call", &json!({ "name": name, "arguments": args }));
        let is_err = resp["result"]["isError"].as_bool().expect("isError bool");
        let text = resp["result"]["content"][0]["text"]
            .as_str()
            .expect("text content");
        assert!(
            text.len() <= MCP_RESPONSE_BUDGET_BYTES,
            "tool {name} exceeded budget: {} > {MCP_RESPONSE_BUDGET_BYTES}",
            text.len()
        );
        let payload: Value = serde_json::from_str(text).expect("valid JSON tool payload");
        (payload, is_err)
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_wav_pcm16_samples(path: &Path) -> (u32, Vec<f32>) {
    let bytes = fs::read(path).expect("read wav");
    assert!(bytes.len() > 44, "wav too short: {} bytes", bytes.len());
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
    let sr = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
    let channels = u16::from_le_bytes(bytes[22..24].try_into().unwrap());
    assert_eq!(channels, 1, "expected mono wav");
    let data_pos = bytes
        .windows(4)
        .position(|w| w == b"data")
        .expect("data chunk")
        + 8;
    let samples = bytes[data_pos..]
        .chunks_exact(2)
        .map(|c| f32::from(i16::from_le_bytes([c[0], c[1]])) / 32_768.0)
        .collect();
    (sr, samples)
}

fn goertzel_power(samples: &[f32], sample_rate: f64, target_hz: f64) -> f64 {
    let w = std::f64::consts::TAU * target_hz / sample_rate;
    let coeff = 2.0 * w.cos();
    let (mut s1, mut s2) = (0.0_f64, 0.0_f64);
    for &x in samples {
        let s0 = f64::from(x) + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    let power = s1 * s1 + s2 * s2 - coeff * s1 * s2;
    power / (samples.len().max(1) as f64).powi(2)
}

/// Write a `SigMF` recording with the independent `aprs_gen_packets.wav` FM-modulated onto
/// `APRS_HZ` (offset inside a 256 kSPS capture centered at `APRS_HZ + 40 kHz`).
fn write_aprs_sigmf(dir: &Path) -> (PathBuf, u64) {
    let center_hz = APRS_HZ + 40_000;
    let (audio, audio_sr) = fixture("aprs_gen_packets.wav");
    let fs = f64::from(RATE);
    // Pad with brief silence before/after so the filter settles cleanly.
    let mut padded = vec![0.0_f64; (audio_sr * 0.1) as usize];
    padded.extend_from_slice(&audio);
    padded.extend(std::iter::repeat_n(0.0, (audio_sr * 0.1) as usize));
    let stretched = stretch(&padded, audio_sr, fs);
    let baseband = fm(&stretched, fs, 3_000.0);
    let shifted = shift(&baseband, fs, APRS_HZ as f64 - center_hz as f64);

    let data_path = dir.join("aprs.sigmf-data");
    let meta_path = dir.join("aprs.sigmf-meta");
    let mut raw = Vec::with_capacity(shifted.len() * 8);
    for (i, q) in shifted {
        raw.extend_from_slice(&(i as f32 * 0.5).to_le_bytes());
        raw.extend_from_slice(&(q as f32 * 0.5).to_le_bytes());
    }
    fs::write(&data_path, &raw).expect("write sigmf-data");
    let meta = json!({
        "global": {
            "core:datatype": "cf32_le",
            "core:sample_rate": RATE,
            "core:version": "1.0.0"
        },
        "captures": [{
            "core:sample_start": 0,
            "core:frequency": center_hz
        }],
        "annotations": []
    });
    fs::write(&meta_path, serde_json::to_string_pretty(&meta).unwrap()).expect("write sigmf-meta");
    (meta_path, center_hz)
}

/// Mock `rtl_tcp` server that records tune commands and streams a signal loop matching the tuned LO:
/// - When tuned near `APRS_HZ`, streams the independently generated `aprs_gen_packets.wav` FM signal.
/// - When tuned near `TONE_HZ`, streams a 1 kHz FM tone (3 kHz deviation).
struct MockRadio {
    port: u16,
    stop: Arc<AtomicBool>,
    commands: Arc<Mutex<Vec<(u8, u32)>>>,
}

impl MockRadio {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock rtl_tcp");
        let port = listener.local_addr().expect("local addr").port();
        let stop = Arc::new(AtomicBool::new(false));
        let commands = Arc::new(Mutex::new(Vec::new()));

        let stopping = Arc::clone(&stop);
        let cmd_log = Arc::clone(&commands);
        thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            if stream.write_all(b"RTL0\0\0\0\x05\0\0\0\x1d").is_err() {
                return;
            }
            let tuned = Arc::new(std::sync::atomic::AtomicU64::new(145_775_000));
            let lo_ref = Arc::clone(&tuned);
            let cmd_log_reader = Arc::clone(&cmd_log);
            let mut cmd_reader = stream.try_clone().expect("clone tcp");
            thread::spawn(move || {
                let mut buf = [0u8; 5];
                while cmd_reader.read_exact(&mut buf).is_ok() {
                    let arg = u32::from_be_bytes([buf[1], buf[2], buf[3], buf[4]]);
                    cmd_log_reader.lock().unwrap().push((buf[0], arg));
                    if buf[0] == 1 {
                        lo_ref.store(u64::from(arg), Ordering::SeqCst);
                    }
                }
            });

            let fs = f64::from(RATE);
            let (audio, audio_sr) = fixture("aprs_gen_packets.wav");
            let mut padded = vec![0.0_f64; (audio_sr * 0.05) as usize];
            padded.extend_from_slice(&audio);
            padded.extend(std::iter::repeat_n(0.0, (audio_sr * 0.05) as usize));
            let aprs_bb = fm(&stretch(&padded, audio_sr, fs), fs, 3_000.0);

            let tone_len = (0.5 * fs) as usize;
            let tone_audio: Vec<f64> = (0..tone_len)
                .map(|n| (std::f64::consts::TAU * 1_000.0 * n as f64 / fs).sin())
                .collect();
            let tone_bb = fm(&tone_audio, fs, 3_000.0);

            let render = |lo: u64| -> Vec<u8> {
                // Choose whichever station is within +/- 100 kHz of LO.
                let aprs_off = APRS_HZ as f64 - lo as f64;
                let tone_off = TONE_HZ as f64 - lo as f64;
                let iq: Iq = if aprs_off.abs() <= 100_000.0 {
                    shift(&aprs_bb, fs, aprs_off)
                } else if tone_off.abs() <= 100_000.0 {
                    shift(&tone_bb, fs, tone_off)
                } else {
                    vec![(0.0, 0.0); 8_192]
                };
                cu8(&iq, 0.35, 0.02)
            };

            let mut lo = tuned.load(Ordering::SeqCst);
            let mut air = render(lo);
            let mut idx = 0usize;
            let chunk_bytes = 8_192 * 2;
            while !stopping.load(Ordering::Relaxed) {
                let now_lo = tuned.load(Ordering::SeqCst);
                if now_lo != lo {
                    lo = now_lo;
                    air = render(lo);
                    idx = 0;
                }
                let mut out = Vec::with_capacity(chunk_bytes);
                for _ in 0..chunk_bytes {
                    out.push(air[idx]);
                    idx = (idx + 1) % air.len();
                }
                if stream.write_all(&out).is_err() {
                    break;
                }
                // Keep streaming responsive without hogging CPU.
                thread::sleep(Duration::from_millis(1));
            }
            let _ = stream.shutdown(std::net::Shutdown::Both);
        });

        Self {
            port,
            stop,
            commands,
        }
    }

    fn tuned_freqs(&self) -> Vec<u32> {
        self.commands
            .lock()
            .unwrap()
            .iter()
            .filter(|(op, _)| *op == 1)
            .map(|(_, f)| *f)
            .collect()
    }
}

impl Drop for MockRadio {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[test]
fn mcp_rejects_invalid_or_unreachable_device_and_never_defaults_to_sim() {
    // 1. Invalid scheme exits non-zero.
    let bad = Command::new(bin_path())
        .args(["mcp", "--device", "invalid://foo"])
        .output()
        .expect("run mcp invalid device");
    assert!(!bad.status.success());
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("unsupported --device"),
        "stderr: {}",
        String::from_utf8_lossy(&bad.stderr)
    );

    // 2. Missing SigMF file exits non-zero.
    let missing = Command::new(bin_path())
        .args([
            "mcp",
            "--device",
            "sigmf:///definitely-missing-file.sigmf-meta",
        ])
        .output()
        .expect("run mcp missing sigmf");
    assert!(!missing.status.success());

    // 3. Unreachable rtl_tcp exits non-zero.
    let dead = Command::new(bin_path())
        .args(["mcp", "--device", "rtl_tcp://127.0.0.1:1"])
        .output()
        .expect("run mcp dead rtl_tcp");
    assert!(!dead.status.success());

    // 4. Without --device, RF tools return explicit errors instead of simulating.
    let mut client = McpClient::spawn(&["mcp"]);
    let init = client.call_raw("initialize", &json!({ "protocolVersion": "2024-11-05" }));
    assert_eq!(init["result"]["serverInfo"]["deviceConfigured"], false);
    assert_eq!(init["result"]["serverInfo"]["simulated"], false);

    let (status, is_err) = client.call_tool("rf_status_and_hardware", &json!({}));
    assert!(!is_err);
    assert_eq!(status["deviceConfigured"], false);
    assert_eq!(status["simulated"], false);
    assert_eq!(status["devices"], json!([]));

    for (tool, args) in [
        (
            "rf_survey_band",
            json!({ "startHz": 144e6, "endHz": 146e6 }),
        ),
        ("rf_identify_signal", json!({ "freqHz": 145_775_000.0 })),
        ("rf_decode", json!({ "protocol": "aprs" })),
        (
            "rf_listen",
            json!({ "freqHz": 145_775_000.0, "mode": "nfm" }),
        ),
        ("rf_tune", json!({ "freqHz": 145_775_000.0 })),
    ] {
        let (payload, is_err) = client.call_tool(tool, &args);
        assert!(is_err, "{tool} must fail without --device: {payload}");
        assert!(
            payload["error"].as_str().unwrap_or("").contains("--device"),
            "{tool}: {payload}"
        );
    }
}

#[test]
fn mcp_sigmf_decodes_real_aprs_listens_and_enforces_bounds() {
    let dir = temp_dir("sigmf");
    let (meta_path, center_hz) = write_aprs_sigmf(&dir);
    let device_arg = format!("sigmf://{}", meta_path.display());

    let mut client = McpClient::spawn(&["mcp", "--device", &device_arg]);
    let init = client.call_raw("initialize", &json!({ "protocolVersion": "2024-11-05" }));
    assert_eq!(init["result"]["serverInfo"]["deviceConfigured"], true);
    assert_eq!(init["result"]["serverInfo"]["simulated"], false);

    // Survey inside passband finds the real APRS carrier peak.
    let low = (center_hz - u64::from(RATE / 2) + 10_000) as f64;
    let high = (center_hz + u64::from(RATE / 2) - 10_000) as f64;
    let (survey, is_err) = client.call_tool(
        "rf_survey_band",
        &json!({ "startHz": low, "endHz": high, "topK": 5 }),
    );
    assert!(!is_err, "{survey}");
    assert_eq!(survey["simulated"], false);
    assert!(survey.get("warning").is_none());
    let peaks = survey["peaks"].as_array().expect("peaks");
    assert!(!peaks.is_empty(), "expected peak in SigMF survey: {survey}");
    let top_freq = peaks[0]["freqHz"].as_f64().expect("top peak freq");
    assert!(
        (top_freq - APRS_HZ as f64).abs() < 15_000.0,
        "expected peak near {APRS_HZ}, got {top_freq}"
    );

    // Survey outside passband fails honestly.
    let (oob, is_err) = client.call_tool(
        "rf_survey_band",
        &json!({ "startHz": 100e6, "endHz": 102e6 }),
    );
    assert!(is_err, "{oob}");

    // Identify returns real Auto-ID features marked non-simulated.
    let (ident, is_err) = client.call_tool("rf_identify_signal", &json!({ "freqHz": APRS_HZ }));
    assert!(!is_err, "{ident}");
    assert_eq!(ident["simulated"], false);
    assert!(ident["snrDb"].as_f64().unwrap_or(0.0) > 3.0, "{ident}");

    // Decode ACTUALLY decodes the independent gen_packets APRS frames!
    let (dec, is_err) = client.call_tool(
        "rf_decode",
        &json!({ "protocol": "aprs", "freqHz": APRS_HZ }),
    );
    assert!(!is_err, "{dec}");
    assert_eq!(dec["simulated"], false);
    assert!(
        dec["decodedCount"].as_u64().unwrap_or(0) >= 1,
        "expected decoded APRS frames from SigMF: {dec}"
    );

    // meteor-lrpt remains honestly unimplemented.
    let (lrpt, is_err) = client.call_tool("rf_decode", &json!({ "protocol": "meteor-lrpt" }));
    assert!(is_err);
    assert_eq!(lrpt["implemented"], false);

    // Listen writes a real 48 kHz mono WAV with non-silent demodulated audio.
    let (listen, is_err) = client.call_tool(
        "rf_listen",
        &json!({ "freqHz": APRS_HZ, "mode": "nfm", "durationSec": 0.5 }),
    );
    assert!(!is_err, "{listen}");
    assert_eq!(listen["simulated"], false);
    assert!(listen["snrDb"].as_f64().is_some_and(f64::is_finite));
    let wav_path = PathBuf::from(listen["wavPath"].as_str().expect("wavPath"));
    let (wav_sr, samples) = read_wav_pcm16_samples(&wav_path);
    assert_eq!(wav_sr, 48_000);
    assert!(
        samples.len() > 10_000,
        "too few wav samples: {}",
        samples.len()
    );
    let peak = samples.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
    assert!(peak > 0.05, "expected non-silent APRS audio, peak={peak}");
    let _ = fs::remove_file(&wav_path);

    // Tune outside passband fails; inside passband does not claim hardwareTuned.
    let (_, is_err) = client.call_tool("rf_tune", &json!({ "freqHz": 100_000_000.0 }));
    assert!(is_err);
    let (tuned, is_err) = client.call_tool("rf_tune", &json!({ "freqHz": APRS_HZ }));
    assert!(!is_err, "{tuned}");
    assert_eq!(tuned["hardwareTuned"], false);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcp_rtl_tcp_tunes_surveys_listens_decodes_and_blocks_tx() {
    let radio = MockRadio::start();
    let device_arg = format!("rtl_tcp://127.0.0.1:{}", radio.port);
    let rate_arg = RATE.to_string();

    let mut client =
        McpClient::spawn(&["mcp", "--device", &device_arg, "--sample-rate", &rate_arg]);
    let init = client.call_raw("initialize", &json!({ "protocolVersion": "2024-11-05" }));
    assert_eq!(init["result"]["serverInfo"]["deviceConfigured"], true);
    assert_eq!(init["result"]["serverInfo"]["simulated"], false);

    // Status reports real backend and RX-only safety.
    let (status, is_err) = client.call_tool("rf_status_and_hardware", &json!({}));
    assert!(!is_err, "{status}");
    assert_eq!(status["simulated"], false);
    assert_eq!(status["realRfTxAllowed"], false);
    assert_eq!(status["safetyMode"], "rx_only");
    assert_eq!(status["devices"][0]["canTx"], false);

    // TX remains strictly blocked even with a live rtl_tcp device attached.
    let (tx_err, is_err) = client.call_tool("rf_tx_loopback", &json!({ "action": "arm" }));
    assert!(is_err);
    assert_eq!(tx_err["realRfTxAllowed"], false);

    // Tune sends a real set-frequency command over TCP.
    let (tuned, is_err) = client.call_tool("rf_tune", &json!({ "freqHz": TONE_HZ, "mode": "nfm" }));
    assert!(!is_err, "{tuned}");
    assert_eq!(tuned["hardwareTuned"], true);
    assert_eq!(tuned["simulated"], false);
    thread::sleep(Duration::from_millis(20));
    assert!(
        radio.tuned_freqs().contains(&(TONE_HZ as u32)),
        "mock rtl_tcp never received tune to {TONE_HZ}: {:?}",
        radio.tuned_freqs()
    );

    // Listen demodulates the 1 kHz FM tone to a real WAV clip.
    let (listen, is_err) = client.call_tool(
        "rf_listen",
        &json!({ "freqHz": TONE_HZ, "mode": "nfm", "durationSec": 0.5 }),
    );
    assert!(!is_err, "{listen}");
    assert_eq!(listen["simulated"], false);
    assert!(
        listen["snrDb"].as_f64().unwrap_or(0.0) > 6.0,
        "expected strong SNR on 1 kHz FM tone: {listen}"
    );
    let wav_path = PathBuf::from(listen["wavPath"].as_str().expect("wavPath"));
    let (wav_sr, samples) = read_wav_pcm16_samples(&wav_path);
    assert_eq!(wav_sr, 48_000);
    // Skip initial transient (first 50 ms) and compare 1 kHz tone power vs 2.3 kHz off-tone.
    let tail = &samples[samples.len().min(2_400)..];
    let p_1k = goertzel_power(tail, f64::from(wav_sr), 1_000.0);
    let p_off = goertzel_power(tail, f64::from(wav_sr), 2_300.0);
    assert!(
        p_1k > p_off * 20.0,
        "expected dominant 1 kHz demodulated tone (p_1k={p_1k}, p_off={p_off})"
    );
    let _ = fs::remove_file(&wav_path);

    // Survey around APRS_HZ across 2 hops finds the real signal.
    let (survey, is_err) = client.call_tool(
        "rf_survey_band",
        &json!({ "startHz": APRS_HZ - 150_000, "endHz": APRS_HZ + 150_000, "topK": 5 }),
    );
    assert!(!is_err, "{survey}");
    assert_eq!(survey["simulated"], false);
    assert!(survey["hops"].as_u64().unwrap_or(0) >= 2, "{survey}");
    let peaks = survey["peaks"].as_array().expect("peaks");
    assert!(!peaks.is_empty(), "expected peak near APRS_HZ: {survey}");

    // Decode ACTUALLY decodes real gen_packets APRS frames over mock rtl_tcp!
    let (dec, is_err) = client.call_tool(
        "rf_decode",
        &json!({ "protocol": "aprs", "freqHz": APRS_HZ, "durationMs": 2000 }),
    );
    assert!(!is_err, "{dec}");
    assert_eq!(dec["simulated"], false);
    assert!(
        dec["decodedCount"].as_u64().unwrap_or(0) >= 1,
        "expected decoded APRS frames from rtl_tcp: {dec}"
    );
}
