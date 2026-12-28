//! Recordings made by the real binary carry `core:datetime` and `core:hw`, and `decode` reads
//! them back as absolute times. The radio is a mock `rtl_tcp` server or the simulator.

mod common;

use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::{cu8, fixture, fm, meteor, shift, stretch, Iq};
use serde_json::Value;

const RATE: u32 = 256_000;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("cq-time-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        Self(dir)
    }

    fn join(&self, name: &str) -> String {
        self.0.join(name).to_str().expect("utf8").to_string()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs_f64()
}

fn run(args: &[&str]) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_cq-sentinel"))
        .args(args)
        .arg("--json")
        .output()
        .expect("run cq-sentinel");
    let stdout = String::from_utf8(out.stdout).expect("utf8");
    assert!(
        out.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_str(&stdout).expect("json")
}

fn meta(stem: &str) -> Value {
    let text = std::fs::read_to_string(Path::new(&format!("{stem}.sigmf-meta"))).expect("meta");
    serde_json::from_str(&text).expect("meta json")
}

/// Unix time of `YYYY-MM-DDTHH:MM:SS.mmmZ`.
fn unix_of(text: &Value) -> f64 {
    let text = text.as_str().unwrap_or_else(|| panic!("no time: {text}"));
    assert_eq!(text.len(), 24, "{text}");
    let n = |range: std::ops::Range<usize>| text[range].parse::<i64>().expect("number");
    let (year, month, day) = (n(0..4), n(5..7), n(8..10));
    let leap = |y: i64| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let lengths = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let days = (1970..year).map(|y| 365 + i64::from(leap(y))).sum::<i64>()
        + lengths[..usize::try_from(month - 1).expect("month")]
            .iter()
            .sum::<i64>()
        + i64::from(leap(year) && month > 2)
        + day
        - 1;
    (days * 86_400 + n(11..13) * 3_600 + n(14..16) * 60 + n(17..19)) as f64
        + n(20..23) as f64 / 1_000.0
}

/// A mock `rtl_tcp` server that sends `signal` once, in real time, then noise. Returns its port.
fn radio(signal: Iq) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        stream
            .write_all(b"RTL0\0\0\0\x05\0\0\0\x1d")
            .expect("header");
        // The commands are small enough to sit unread in the socket buffer.
        let bytes = cu8(&signal, 0.4, 0.02);
        let noise = cu8(&vec![(0.0, 0.0); 4_096], 0.0, 0.02);
        let started = Instant::now();
        for n in 0usize.. {
            let due = Duration::from_secs_f64(n as f64 * 4_096.0 / f64::from(RATE));
            thread::sleep(due.saturating_sub(started.elapsed()));
            let chunk = bytes.chunks(8_192).nth(n).filter(|c| c.len() == 8_192);
            if stream.write_all(chunk.unwrap_or(&noise)).is_err() {
                break;
            }
        }
    });
    port
}

#[test]
fn a_live_recording_is_dated_and_decodes_with_absolute_times() {
    let (audio, rate) = fixture("aprs_gen_packets.wav");
    // Silence first: the receiver is not listening yet.
    let mut iq = vec![(0.0, 0.0); RATE as usize / 2];
    let audio = stretch(&audio[..audio.len() / 2], rate, f64::from(RATE));
    iq.extend(shift(
        &fm(&audio, f64::from(RATE), 3_500.0),
        f64::from(RATE),
        40_000.0,
    ));
    let seconds = (iq.len() as f64 / f64::from(RATE) + 0.5).ceil();
    let device = format!("rtl_tcp://127.0.0.1:{}", radio(iq));
    let dir = TempDir::new("live");
    let stem = dir.join("live");

    let before = unix_now();
    run(&[
        "record",
        "--device",
        &device,
        "--freq",
        "144760000",
        "--sample-rate",
        "256000",
        "--duration",
        &seconds.to_string(),
        "--output",
        &stem,
    ]);
    let after = unix_now();

    let meta = meta(&stem);
    let start = unix_of(&meta["captures"][0]["core:datetime"]);
    assert!(
        start > before - 0.5 && start < after - seconds + 0.5,
        "{meta}"
    );
    let hw = meta["global"]["core:hw"].as_str().expect("core:hw");
    assert!(hw.to_lowercase().contains("rtl"), "{hw}");

    let report = run(&[
        "decode",
        "--decoder",
        "aprs",
        "--input",
        &format!("{stem}.sigmf-meta"),
        "--freq",
        "144800000",
    ]);
    let events = report["events"].as_array().expect("events");
    assert!(!events.is_empty(), "{report}");
    for event in events {
        let at = unix_of(&event["timestamp_utc"]);
        assert!(at > start && at < start + seconds, "{event}");
    }

    // A copy keeps the time of the signal, not the time of copying, and the sample rate.
    let copy = dir.join("copy");
    run(&[
        "record",
        "--sigmf",
        &format!("{stem}.sigmf-meta"),
        "--duration",
        "1",
        "--output",
        &copy,
    ]);
    let copied = self::meta(&copy);
    assert_eq!(copied["global"]["core:sample_rate"], 256_000.0, "{copied}");
    assert_eq!(copied["global"]["core:hw"], meta["global"]["core:hw"]);
    assert_eq!(
        copied["captures"][0]["core:datetime"],
        meta["captures"][0]["core:datetime"]
    );
    assert_eq!(copied["captures"].as_array().map(Vec::len), Some(1));
}

#[test]
fn simulator_recordings_are_dated_and_stay_labelled() {
    let dir = TempDir::new("sim");
    let record = |name: &str, more: &[&str]| {
        let stem = dir.join(name);
        let mut args = vec![
            "record",
            "--device",
            "sim",
            "--sample-rate",
            "48000",
            "--output",
            &stem,
        ];
        args.extend(more);
        let before = unix_now();
        let report = run(&args);
        assert_eq!(report["simulated"], true, "{report}");
        let meta = meta(&stem);
        let hw = meta["global"]["core:hw"].as_str().expect("core:hw");
        assert!(hw.contains("SimDevice"), "{hw}");
        unix_of(&meta["captures"][0]["core:datetime"]) - before
    };
    let plain = record("plain", &["--duration", "1"]);
    assert!((-0.5..5.0).contains(&plain), "{plain}");
    // 20 s received, the last 15 s dumped: the file starts 5 s after the reception did.
    let replay = record("replay", &["--duration", "20", "--replay-secs", "15"]);
    assert!((4.5..10.0).contains(&replay), "{replay}");
}

/// A TLE of Meteor-M2 4 with its epoch moved to now, so that it is never too old to use.
fn current_tle() -> String {
    let mut days = unix_now() / 86_400.0;
    let mut year = 1970;
    loop {
        let length = if year % 4 == 0 { 366.0 } else { 365.0 };
        if days < length {
            break;
        }
        days -= length;
        year += 1;
    }
    let first = format!(
        "1 59051U 24039A   {:02}{:012.8} -.00000032  00000+0  53053-5 0  999",
        year % 100,
        days + 1.0
    );
    let checksum: u32 = first
        .chars()
        .map(|c| c.to_digit(10).unwrap_or(u32::from(c == '-')))
        .sum();
    format!(
        "METEOR-M2 4\n{first}{}\n2 59051  98.7301 314.3654 0006936 352.2989   7.8081 14.22446726146135\n",
        checksum % 10
    )
}

#[test]
fn a_recorded_meteor_pass_gets_its_map_without_start_utc() {
    let mut iq = vec![(0.0, 0.0); RATE as usize / 4];
    iq.extend(meteor(RATE));
    let seconds = (iq.len() as f64 / f64::from(RATE) + 0.5).ceil().to_string();
    let device = format!("rtl_tcp://127.0.0.1:{}", radio(iq));
    let dir = TempDir::new("meteor");
    let stem = dir.join("pass");
    run(&[
        "record",
        "--device",
        &device,
        "--freq",
        "137900000",
        "--sample-rate",
        "256000",
        "--duration",
        &seconds,
        "--output",
        &stem,
    ]);
    let tle = dir.join("meteor.tle");
    std::fs::write(&tle, current_tle()).expect("tle");
    let report = run(&[
        "decode",
        "--decoder",
        "meteor-lrpt",
        "--input",
        &format!("{stem}.sigmf-meta"),
        "--image-dir",
        &dir.join("img"),
        "--tle",
        &tle,
    ]);
    // Where this made-up orbit is right now changes with the hour, so there may be no coastline
    // to draw. Either way the pass was placed in time, which is what the recording provides.
    let text = report.to_string();
    assert!(
        text.contains("-map.png") || text.contains("no coastline or border"),
        "{report}"
    );
    assert!(!text.contains("--start-utc"), "{report}");
}
