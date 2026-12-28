//! Runs the real binary on IQ that no CQ encoder produced.
//!
//! The payloads come from Dire Wolf, WSJT-X, a separate POCSAG encoder checked with multimon-ng
//! (see `fixtures/README.md`) or published frames. This file only puts them on a carrier, off
//! centre and in noise, as an SDR would capture them.

use std::f64::consts::TAU;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

mod common;
use common::{am, cu8, fixture, fm, shift, stretch, usb, Iq};

/// A temporary file that disappears with the test.
struct TempFile(PathBuf);

impl TempFile {
    fn new(name: &str, bytes: &[u8]) -> Self {
        let path = std::env::temp_dir().join(format!("cq-iq-{}-{name}", std::process::id()));
        std::fs::write(&path, bytes).expect("write");
        Self(path)
    }

    fn path(&self) -> &str {
        self.0.to_str().expect("utf8")
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn run(args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_cq-sentinel"))
        .args(args)
        .output()
        .expect("run cq-sentinel");
    (
        out.status.success(),
        String::from_utf8(out.stdout).expect("utf8"),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Decodes a cu8 capture centred `offset_hz` below `freq_hz` and returns the JSON report.
fn decode(decoder: &str, iq: &[u8], fs: f64, freq_hz: i64, offset_hz: i64, more: &[&str]) -> Value {
    let file = TempFile::new(&format!("{decoder}-{offset_hz}.cu8"), iq);
    let (fs, freq, center) = (
        fs.to_string(),
        freq_hz.to_string(),
        (freq_hz - offset_hz).to_string(),
    );
    let mut args = vec![
        "decode",
        "--decoder",
        decoder,
        "--input",
        file.path(),
        "--sample-rate",
        &fs,
        "--freq",
        &freq,
        "--center-freq",
        &center,
        "--json",
    ];
    args.extend(more);
    let (ok, stdout, stderr) = run(&args);
    assert!(ok, "{stdout}{stderr}");
    serde_json::from_str(&stdout).expect("json")
}

fn events(report: &Value) -> &Vec<Value> {
    report["events"].as_array().expect("events")
}

#[test]
fn aprs_from_dire_wolf_decodes_from_wideband_fm_iq() {
    let fs = 2_048_000.0;
    let (audio, rate) = fixture("aprs_gen_packets.wav");
    // The first two of the four packets.
    let audio = stretch(&audio[..audio.len() / 2], rate, fs);
    let iq = cu8(&shift(&fm(&audio, fs, 3_500.0), fs, 300_000.0), 0.1, 0.2);
    let report = decode("aprs", &iq, fs, 144_800_000, 300_000, &[]);
    assert_eq!(events(&report).len(), 2, "{report}");
    assert!(report.to_string().contains("WB2OSZ"), "{report}");

    // People see the messages, not only how many there were.
    let file = TempFile::new("aprs-text.cu8", &iq);
    let (ok, stdout, _) = run(&[
        "decode",
        "--decoder",
        "aprs",
        "--input",
        file.path(),
        "--sample-rate",
        "2048000",
        "--freq",
        "144800000",
        "--center-freq",
        "144500000",
    ]);
    assert!(ok);
    assert!(
        stdout.lines().filter(|l| l.contains("WB2OSZ")).count() >= 2,
        "{stdout}"
    );
}

#[test]
fn ft8_from_wsjtx_decodes_from_usb_iq_with_real_slot_times() {
    let fs = 96_000.0;
    let (audio, rate) = fixture("ft8_ft8sim.wav");
    let mut iq = vec![(0.0, 0.0); 3 * fs as usize];
    iq.extend(usb(&audio, rate, fs));
    iq.extend(vec![(0.0, 0.0); 2 * fs as usize]);
    let iq = cu8(&shift(&iq, fs, 20_000.0), 0.3, 0.02);
    // The recording starts 3 s before a slot.
    let start = ["--start-utc", "2026-01-01T00:00:12Z"];
    let report = decode("ft8", &iq, fs, 14_074_000, 20_000, &start);
    assert_eq!(events(&report).len(), 1, "{report}");
    let event = &events(&report)[0];
    assert!(event.to_string().contains("CQ EA4URE IN80"), "{event}");
    assert!(
        event["timestamp_utc"]
            .as_str()
            .is_some_and(|t| t.starts_with("2026-01-01T00:00:15")),
        "{event}"
    );
}

#[test]
fn ft4_from_wsjtx_decodes_from_usb_iq() {
    let fs = 96_000.0;
    let (audio, rate) = fixture("ft4_ft4sim.wav");
    let mut iq = usb(&audio, rate, fs);
    iq.resize((7.5 * fs) as usize, (0.0, 0.0));
    let iq = cu8(&shift(&iq, fs, -25_000.0), 0.3, 0.02);
    let start = ["--start-utc", "2026-01-01T00:00:00Z"];
    let report = decode("ft4", &iq, fs, 14_080_000, -25_000, &start);
    assert_eq!(events(&report).len(), 1, "{report}");
    assert!(report.to_string().contains("CQ EA4URE IN80"), "{report}");
}

#[test]
fn pocsag_decodes_from_fm_iq_at_all_three_speeds() {
    let fs = 256_000.0;
    let (audio, rate) = fixture("pocsag.wav");
    let iq = cu8(
        &shift(&fm(&stretch(&audio, rate, fs), fs, 4_500.0), fs, 60_000.0),
        0.2,
        0.1,
    );
    let report = decode("pocsag", &iq, fs, 169_650_000, 60_000, &[]);
    let got: Vec<(u64, u64, &str)> = events(&report)
        .iter()
        .map(|e| {
            let p = &e["payload"];
            (
                p["baud"].as_u64().unwrap_or(0),
                p["address"].as_u64().unwrap_or(0),
                p["text"].as_str().unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            (512, 1_234_567, "CQ POCSAG 512"),
            (1_200, 1_234_560, "HELLO FROM NUMPY 1200"),
            (2_400, 42, "FAST PAGE 2400"),
        ]
    );
}

fn bits_lsb_first(bytes: &[u8]) -> Vec<u8> {
    bytes
        .iter()
        .flat_map(|b| (0..8).map(move |i| (b >> i) & 1))
        .collect()
}

/// GMSK audio (+/-1) of one published AIS position report, at `fs` (a multiple of 9600 Hz).
fn ais_sentence_audio(fs: f64) -> Vec<f64> {
    // The position report used as an example in the gpsd AIVDM documentation.
    let sixbit: Vec<u8> = "177KQJ5000G?tO`K>RA1wUbN0TKH"
        .bytes()
        .flat_map(|c| {
            let v = c - 48;
            let v = if v > 40 { v - 8 } else { v };
            (0..6).rev().map(move |i| (v >> i) & 1)
        })
        .collect();
    let bytes: Vec<u8> = sixbit
        .chunks_exact(8)
        .map(|b| b.iter().fold(0, |acc, bit| (acc << 1) | bit))
        .collect();
    // HDLC sends every byte least significant bit first. Dire Wolf's `atest -B AIS` prints this
    // very sentence for a signal built the same way.
    let mut frame = bytes;
    let crc = !frame.iter().fold(0xFFFFu16, |mut crc, &b| {
        for i in 0..8 {
            let flip = (crc ^ u16::from(b >> i)) & 1;
            crc = (crc >> 1) ^ if flip == 1 { 0x8408 } else { 0 };
        }
        crc
    });
    frame.extend(crc.to_le_bytes());
    let mut bits: Vec<u8> = [0, 1].repeat(12);
    let flag = [0, 1, 1, 1, 1, 1, 1, 0];
    bits.extend(flag);
    let mut ones = 0;
    for bit in bits_lsb_first(&frame) {
        bits.push(bit);
        ones = if bit == 1 { ones + 1 } else { 0 };
        if ones == 5 {
            bits.push(0);
            ones = 0;
        }
    }
    bits.extend(flag);
    bits.extend([0; 8]);

    // NRZI, then a Gaussian filter (BT 0.4) before the FM modulator.
    let sps = (fs / 9_600.0) as usize;
    let mut level = 1.0;
    let nrzi: Vec<f64> = bits
        .iter()
        .flat_map(|&b| {
            if b == 0 {
                level = -level;
            }
            vec![level; sps]
        })
        .collect();
    let sigma = 2.0f64.ln().sqrt() / (TAU * 0.4) * sps as f64;
    let taps: Vec<f64> = (-40..=40)
        .map(|k| (-0.5 * (f64::from(k) / sigma).powi(2)).exp())
        .collect();
    let sum: f64 = taps.iter().sum();
    nrzi.windows(taps.len())
        .map(|w| w.iter().zip(&taps).map(|(x, h)| x * h).sum::<f64>() / sum)
        .collect()
}

fn check_ais_report(report: &Value) -> Vec<u64> {
    let mut freqs: Vec<u64> = Vec::new();
    for event in events(report) {
        let p = &event["payload"];
        assert_eq!(p["mmsi"], "477553000", "{event}");
        assert!((p["lat"].as_f64().expect("lat") - 47.582_833).abs() < 1e-5);
        assert!((p["lon"].as_f64().expect("lon") + 122.345_833).abs() < 1e-5);
        freqs.push(event["freq_hz"].as_u64().expect("freq"));
    }
    freqs.sort_unstable();
    freqs
}

/// Sends the report on channel A and then on B, `carrier_error_hz` off and with noise.
fn decode_ais(carrier_error_hz: f64, amplitude: f64, noise_rms: f64) -> Value {
    let fs = 240_000.0;
    let burst = fm(&ais_sentence_audio(fs), fs, 2_400.0);
    let gap = vec![(0.0, 0.0); 6_000];
    let on_a = shift(
        &[&gap[..], &burst, &gap, &gap, &gap].concat(),
        fs,
        -25_000.0 + carrier_error_hz,
    );
    let on_b = shift(
        &[&gap[..], &gap, &gap, &burst, &gap].concat(),
        fs,
        25_000.0 + carrier_error_hz,
    );
    let both: Iq = on_a
        .iter()
        .zip(&on_b)
        .map(|(a, b)| (a.0 + b.0, a.1 + b.1))
        .collect();

    let file = TempFile::new(
        &format!("ais{carrier_error_hz}.cu8"),
        &cu8(&both, amplitude, noise_rms),
    );
    let (ok, stdout, stderr) = run(&[
        "decode",
        "--decoder",
        "ais",
        "--input",
        file.path(),
        "--sample-rate",
        "240000",
        "--center-freq",
        "162000000",
        "--json",
    ]);
    assert!(ok, "{stderr}");
    serde_json::from_str(&stdout).expect("json")
}

#[test]
fn ais_published_message_decodes_on_both_channels() {
    let report = decode_ais(0.0, 0.3, 0.1);
    assert_eq!(check_ais_report(&report), [161_975_000, 162_025_000]);
}

#[test]
fn ais_decodes_weak_signals_with_a_carrier_error() {
    // Eb/N0 of about 10 dB (25 samples per bit), and about 12 ppm of tuning error.
    for carrier_error_hz in [-2_000.0, 2_000.0] {
        let report = decode_ais(carrier_error_hz, 0.1, 0.158);
        assert_eq!(check_ais_report(&report), [161_975_000, 162_025_000]);
    }
}

#[test]
fn ais_decodes_from_discriminator_audio() {
    let audio = ais_sentence_audio(48_000.0);
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + 2 * audio.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes()); // PCM
    wav.extend(1u16.to_le_bytes()); // mono
    wav.extend(48_000u32.to_le_bytes());
    wav.extend(96_000u32.to_le_bytes());
    wav.extend(2u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend((2 * audio.len() as u32).to_le_bytes());
    for x in audio {
        wav.extend(((x * 16_000.0) as i16).to_le_bytes());
    }
    let file = TempFile::new("ais.wav", &wav);
    let (ok, stdout, stderr) = run(&[
        "decode",
        "--decoder",
        "ais",
        "--input",
        file.path(),
        "--freq",
        "161975000",
        "--json",
    ]);
    assert!(ok, "{stderr}");
    let report: Value = serde_json::from_str(&stdout).expect("json");
    assert_eq!(check_ais_report(&report), [161_975_000]);
}

#[test]
fn adsb_published_frames_decode_at_dongle_rates() {
    const FRAMES: [u128; 4] = [
        0x8D48_40D6_202C_C371_C32C_E057_6098,
        0x8D40_621D_58C3_82D6_90C8_AC28_63A7,
        0x8D40_621D_58C3_8643_5CC4_1269_2AD6,
        0x8D48_5020_9944_0994_0838_175B_284F,
    ];
    for fs in [2_048_000.0, 2_400_000.0] {
        let mut iq: Iq = Vec::new();
        for frame in FRAMES {
            let mut chips = vec![1u8, 0, 1, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0, 0, 0];
            for i in (0..112).rev() {
                chips.extend(if (frame >> i) & 1 == 1 {
                    [1, 0]
                } else {
                    [0, 1]
                });
            }
            iq.resize(iq.len() + 5_000, (0.0, 0.0));
            // Each sample averages the 0.5 us chips it spans.
            let chip = |n: usize| {
                let at = |t: f64| chips.get((t * 2.0e6) as usize).copied().unwrap_or(0);
                let sum: u32 = (0..20)
                    .map(|k| u32::from(at((n as f64 + f64::from(k) / 20.0) / fs)))
                    .sum();
                f64::from(sum) / 20.0
            };
            iq.extend((0..(120.0e-6 * fs) as usize).map(|n| (chip(n), 0.0)));
        }
        iq.resize(iq.len() + 5_000, (0.0, 0.0));
        let iq = cu8(&shift(&iq, fs, 20_000.0), 0.4, 0.03);
        let report = decode("adsb", &iq, fs, 1_090_000_000, 20_000, &[]);
        assert_eq!(events(&report).len(), 4, "{fs}: {report}");
        assert_eq!(events(&report)[0]["payload"]["callsign"], "KLM1023");
        let lat = events(&report)[2]["payload"]["lat"].as_f64().expect("lat");
        assert!((lat - 52.2658).abs() < 0.001, "{lat}");
    }
}

#[test]
fn acars_decodes_from_am_iq_with_the_arinc_618_tone_rule() {
    let odd = |c: u8| c | if c.count_ones() % 2 == 0 { 0x80 } else { 0 };
    let text = b"2.N12345\x15H15\x02M01AIB1234HELLO\x03";
    let body: Vec<u8> = text.iter().map(|&c| odd(c)).collect();
    let crc = body.iter().fold(0u16, |mut crc, &b| {
        for i in 0..8 {
            let flip = (crc ^ u16::from(b >> i)) & 1;
            crc = (crc >> 1) ^ if flip == 1 { 0x8408 } else { 0 };
        }
        crc
    });
    let mut wire = vec![0xFFu8; 16];
    wire.extend([odd(b'+'), odd(b'*'), 0x16, 0x16, 0x01]);
    wire.extend(&body);
    wire.extend(crc.to_le_bytes());
    wire.push(0x7F);

    // 1200 Hz when a bit differs from the previous one, 2400 Hz when it repeats it.
    let fs = 240_000.0;
    let (mut previous, mut phase) = (1, 0.0f64);
    let mut audio = vec![0.0; 24_000];
    for bit in bits_lsb_first(&wire) {
        let tone = if bit == previous { 2_400.0 } else { 1_200.0 };
        previous = bit;
        for _ in 0..100 {
            phase += TAU * tone / fs;
            audio.push(phase.sin());
        }
    }
    audio.resize(audio.len() + 24_000, 0.0);
    let iq = cu8(&shift(&am(&audio, 0.7), fs, 50_000.0), 0.2, 0.1);
    let report = decode("acars", &iq, fs, 131_725_000, 50_000, &[]);
    assert_eq!(events(&report).len(), 1, "{report}");
    let payload = &events(&report)[0]["payload"];
    assert_eq!(payload["reg"], "N12345");
    assert_eq!(payload["text"], "M01AIB1234HELLO");
}

#[test]
fn cw_and_vor_decode_from_iq() {
    // 20 WPM keying straight from the Morse table.
    let fs = 96_000.0;
    let mut keys = vec![0.0; 10];
    for letter in
        "-.-. --.- / -.-. --.- / -.. . / . .- ....- ..- .-. . / . .- ....- ..- .-. .".split(' ')
    {
        for mark in letter.chars().filter(|&c| c != '/') {
            keys.extend(vec![1.0; if mark == '-' { 3 } else { 1 }]);
            keys.push(0.0);
        }
        keys.extend([0.0; 2]);
    }
    keys.extend([0.0; 20]);
    let dot = 0.06 * fs;
    let carrier: Iq = (0..(keys.len() as f64 * dot) as usize)
        .map(|n| (keys[(n as f64 / dot) as usize], 0.0))
        .collect();
    let iq = cu8(&shift(&carrier, fs, -15_000.0), 0.2, 0.05);
    let report = decode("cw", &iq, fs, 7_030_000, -15_000, &[]);
    assert!(
        events(&report).iter().any(|e| e["payload"]["text"]
            .as_str()
            .is_some_and(|t| t.contains("DE EA4URE"))),
        "{report}"
    );

    // The variable 30 Hz tone lags the reference by the bearing.
    let bearing = 137.0f64;
    let audio: Vec<f64> = (0..(2.2 * fs) as usize)
        .map(|n| {
            let t = n as f64 / fs;
            let variable = (TAU * 30.0 * t - bearing.to_radians()).cos();
            let reference = (TAU * 9_960.0 * t + 16.0 * (TAU * 30.0 * t).sin()).cos();
            variable + reference
        })
        .collect();
    let iq = cu8(&shift(&am(&audio, 0.3), fs, 20_000.0), 0.3, 0.02);
    let report = decode("vor", &iq, fs, 113_000_000, 20_000, &[]);
    assert!(!events(&report).is_empty(), "{report}");
    for event in events(&report) {
        let got = event["payload"]["bearing_deg"].as_f64().expect("bearing");
        assert!((got - bearing).abs() < 1.0, "{event}");
        assert!(
            event["payload"]["station_id"].is_null(),
            "nothing was keyed: {event}"
        );
    }
}

#[test]
fn a_signal_outside_the_recording_is_an_error() {
    let file = TempFile::new("outside.cu8", &[127; 4_096]);
    let (ok, stdout, _) = run(&[
        "decode",
        "--decoder",
        "aprs",
        "--input",
        file.path(),
        "--sample-rate",
        "1024000",
        "--freq",
        "144800000",
        "--center-freq",
        "146000000",
        "--json",
    ]);
    assert!(!ok);
    assert!(stdout.contains("144.8 MHz is outside"), "{stdout}");
}

/// A local `rtl_tcp` server that puts `signal` on `freq_hz` wherever the client tunes, in real
/// time. Returns the port and the last tuned frequency.
fn fake_rtl_tcp(signal: Iq, fs: f64, freq_hz: f64) -> (u16, Arc<Mutex<f64>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let tuned = Arc::new(Mutex::new(0.0));
    let shared = Arc::clone(&tuned);
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        stream
            .write_all(b"RTL0\0\0\0\x05\0\0\0\x1d")
            .expect("header");
        let mut commands = stream.try_clone().expect("clone");
        let lo = Arc::clone(&shared);
        std::thread::spawn(move || {
            let mut cmd = [0u8; 5];
            while commands.read_exact(&mut cmd).is_ok() {
                if cmd[0] == 1 {
                    let hz = u32::from_be_bytes([cmd[1], cmd[2], cmd[3], cmd[4]]);
                    *lo.lock().expect("lock") = f64::from(hz);
                }
            }
        });
        std::thread::sleep(Duration::from_millis(50));
        let block = (fs / 20.0) as usize;
        let started = Instant::now();
        for n in 0u32.. {
            let lo = *shared.lock().expect("lock");
            let at = n as usize * block;
            let chunk: Iq = (at..at + block).map(|i| signal[i % signal.len()]).collect();
            let phase = TAU * ((freq_hz - lo) * at as f64 / fs).fract();
            let (s, c) = phase.sin_cos();
            let chunk: Iq = shift(&chunk, fs, freq_hz - lo)
                .into_iter()
                .map(|(i, q)| (i * c - q * s, i * s + q * c))
                .collect();
            if stream.write_all(&cu8(&chunk, 0.2, 0.05)).is_err() {
                break;
            }
            let due = Duration::from_millis(50) * (n + 1);
            std::thread::sleep(due.saturating_sub(started.elapsed()));
        }
    });
    (port, tuned)
}

#[test]
fn live_decode_streams_for_the_whole_time_with_utc_stamps() {
    let fs = 240_000.0;
    let (audio, rate) = fixture("aprs_gen_packets.wav");
    let signal = fm(&stretch(&audio, rate, fs), fs, 3_500.0);
    let (port, tuned) = fake_rtl_tcp(signal, fs, 144_800_000.0);

    let unix = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_secs()
    };
    let (before, started) = (unix(), Instant::now());
    let device = format!("rtl_tcp://127.0.0.1:{port}");
    let (ok, stdout, stderr) = run(&[
        "decode",
        "--decoder",
        "aprs",
        "--device",
        &device,
        "--sample-rate",
        "240000",
        "--freq",
        "144800000",
        "--duration-ms",
        "6000",
        "--json",
    ]);
    let (after, took) = (unix(), started.elapsed());
    assert!(ok, "{stdout}{stderr}");
    let report: Value = serde_json::from_str(&stdout).expect("json");

    // Two rounds of four packets fit in six seconds; a partial one may be cut at the start.
    assert!(events(&report).len() >= 6, "{report}");
    assert!(took >= Duration::from_secs(6), "stopped after {took:?}");
    assert!(
        report["samplesProcessed"]
            .as_u64()
            .is_some_and(|n| n >= 6 * 240_000),
        "{report}"
    );
    // The DC spike of a real tuner must not sit on the channel.
    assert!((*tuned.lock().expect("lock") - 144_800_000.0).abs() > 20_000.0);

    let day = |t: u64| t % 86_400;
    for event in events(&report) {
        let stamp = event["timestamp_utc"].as_str().expect("timestamp");
        let field = |r: std::ops::Range<usize>| stamp[r].parse::<u64>().expect("digits");
        let at = field(11..13) * 3_600 + field(14..16) * 60 + field(17..19);
        // Modulo a day, so that a run across midnight still passes.
        let since = (at + 86_400 - day(before)) % 86_400;
        assert!(
            since <= after - before + 1,
            "{stamp} is not between start and end"
        );
    }
}

#[test]
fn scan_visits_the_whole_fm_band_and_finds_the_only_signal() {
    // 20.5 MHz in steps of 819 kHz is 26 hops; scan used to stop after 16 without a word.
    let fs = 1_024_000.0;
    let (port, tuned) = fake_scan_target(fs, 107_300_000.0);
    let device = format!("rtl_tcp://127.0.0.1:{port}");
    let (ok, stdout, stderr) = run(&[
        "scan",
        "--start",
        "87500000",
        "--end",
        "108000000",
        "--sample-rate",
        "1024000",
        "--threshold-db",
        "20",
        "--device",
        &device,
        "--json",
    ]);
    assert!(ok, "{stdout}{stderr}");
    let hits: Vec<Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).expect("json"))
        .filter(|v: &Value| v.get("peakFreqHz").is_some())
        .collect();
    assert_eq!(hits.len(), 1, "{stdout}");
    let peak = hits[0]["peakFreqHz"].as_f64().expect("peak");
    assert!((peak - 107_300_000.0).abs() < 1_500.0, "{peak}");
    let visited = tuned.lock().expect("lock").clone();
    assert!(visited.len() > 16, "{visited:?}");
    assert!(visited.iter().any(|f| *f > 107_000_000.0));
}

/// An `rtl_tcp` server with one carrier, visible only when the client tunes near it.
fn fake_scan_target(fs: f64, carrier_hz: f64) -> (u16, Arc<Mutex<Vec<f64>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let tuned = Arc::new(Mutex::new(Vec::new()));
    let shared = Arc::clone(&tuned);
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        stream
            .write_all(b"RTL0\0\0\0\x05\0\0\0\x1d")
            .expect("header");
        let mut commands = stream.try_clone().expect("clone");
        let lo = Arc::clone(&shared);
        std::thread::spawn(move || {
            let mut cmd = [0u8; 5];
            while commands.read_exact(&mut cmd).is_ok() {
                if cmd[0] == 1 {
                    let hz = u32::from_be_bytes([cmd[1], cmd[2], cmd[3], cmd[4]]);
                    lo.lock().expect("lock").push(f64::from(hz));
                }
            }
        });
        let empty = cu8(&vec![(0.0, 0.0); 4_096], 0.0, 0.05);
        let started = Instant::now();
        for n in 0u32.. {
            let due = Duration::from_secs_f64(f64::from(n) * 4_096.0 / fs);
            std::thread::sleep(due.saturating_sub(started.elapsed()));
            let lo = shared.lock().expect("lock").last().copied().unwrap_or(0.0);
            let offset = carrier_hz - lo;
            let block = if offset.abs() < fs / 2.0 {
                cu8(&shift(&vec![(1.0, 0.0); 4_096], fs, offset), 0.3, 0.05)
            } else {
                empty.clone()
            };
            if stream.write_all(&block).is_err() {
                break;
            }
        }
    });
    (port, tuned)
}

/// A packet a real SX1276 sent on the `LoRaWAN` sync word, see the fixture's README.
#[test]
fn lora_sync_word_is_selectable() {
    let capture = include_bytes!("../../cq-decoders/tests/fixtures/lora/rn2483_sf7_cr48_1msps.cs8");
    // The CLI reads unsigned 8-bit I/Q.
    let cu8: Vec<u8> = capture.iter().map(|b| b.wrapping_add(128)).collect();
    let file = TempFile::new("lora.cu8", &cu8);
    let decode = |sync: &[&str]| {
        let mut args = vec![
            "decode",
            "--decoder",
            "lora",
            "--input",
            file.path(),
            "--sample-rate",
            "1000000",
            "--center-freq",
            "868000000",
            "--freq",
            "868100000",
            "--json",
        ];
        args.extend_from_slice(sync);
        run(&args)
    };
    for (sync, packets) in [
        (&[][..], 0),
        (&["--sync-word", "0x12"][..], 0),
        (&["--sync-word", "0x34"][..], 1),
        (&["--sync-word", "any"][..], 1),
    ] {
        let (ok, stdout, stderr) = decode(sync);
        assert!(ok, "{sync:?}: {stderr}");
        let report: Value = serde_json::from_str(stdout.trim()).expect("json");
        assert_eq!(events(&report).len(), packets, "{sync:?}: {stdout}");
        if packets == 1 {
            assert!(stdout.to_uppercase().contains("DEADBEEF"), "{stdout}");
        }
    }
    let (ok, _, _) = decode(&["--sync-word", "52"]);
    assert!(!ok);
    let (ok, _, _) = run(&[
        "decode",
        "--decoder",
        "aprs",
        "--sync-word",
        "0x34",
        "--json",
    ]);
    assert!(!ok);
}

/// A Meshtastic packet off the air, see the fixture's README.
#[test]
fn lora_spreading_factor_and_bandwidth_are_selectable() {
    let capture =
        include_bytes!("../../cq-decoders/tests/fixtures/lora/meshtastic_sf11_bw250_250ksps.cs8");
    let cu8: Vec<u8> = capture.iter().map(|b| b.wrapping_add(128)).collect();
    let file = TempFile::new("meshtastic.cu8", &cu8);
    let decode = |decoder: &str, extra: &[&str]| {
        let mut args = vec![
            "decode",
            "--decoder",
            decoder,
            "--input",
            file.path(),
            "--sample-rate",
            "250000",
            "--center-freq",
            "869525000",
            "--sync-word",
            "0x2B",
            "--json",
        ];
        args.extend_from_slice(extra);
        run(&args)
    };
    for (params, packets) in [
        (&["--sf", "11", "--bw", "250000"][..], 1),
        (&[][..], 0),
        (&["--sf", "11"][..], 0),
        (&["--bw", "250000"][..], 0),
    ] {
        let (ok, stdout, stderr) = decode("lora", params);
        assert!(ok, "{params:?}: {stderr}");
        let report: Value = serde_json::from_str(stdout.trim()).expect("json");
        let found = events(&report);
        assert_eq!(found.len(), packets, "{params:?}: {stdout}");
        if let Some(event) = found.first() {
            assert_eq!(event["payload"]["crc_valid"], true, "{stdout}");
            assert_eq!(event["payload"]["payload_len"], 24, "{stdout}");
        }
    }
    for (params, why) in [
        (&["--sf", "6"][..], "spreading factor"),
        (&["--bw", "200000"][..], "bandwidth"),
    ] {
        let (ok, stdout, stderr) = decode("lora", params);
        assert!(!ok, "{params:?}: {stdout}");
        assert!(
            format!("{stdout}{stderr}").contains(why),
            "{stdout}{stderr}"
        );
    }
}
