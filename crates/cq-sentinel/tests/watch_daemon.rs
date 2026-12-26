//! Runs `cq-sentinel watch` as the systemd unit does, on IQ that no CQ encoder produced.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

mod common;
use common::{cu8, fixture, fm, shift, stretch};

const FS: f64 = 240_000.0;

/// A temporary directory that disappears with the test.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let path = std::env::temp_dir().join(format!("cq-watch-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&path).expect("temp dir");
        Self(path)
    }

    fn file(&self, name: &str, contents: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, contents).expect("write");
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn watch(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cq-sentinel"));
    command.arg("watch").args(args);
    command
}

fn records(stdout: &[u8]) -> Vec<Value> {
    String::from_utf8_lossy(stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
        .collect()
}

fn of_kind<'a>(records: &'a [Value], kind: &str) -> Vec<&'a Value> {
    records
        .iter()
        .filter(|r| r["event"]["kind"] == kind)
        .collect()
}

/// The last record of a kind.
fn last<'a>(records: &'a [Value], kind: &str) -> &'a Value {
    of_kind(records, kind)
        .pop()
        .unwrap_or_else(|| panic!("no {kind} in {records:?}"))
}

#[test]
fn bad_configs_are_refused_with_a_reason_and_exit_78() {
    let dir = Dir::new();
    let cases = [
        ("syntax.toml", "device = ", "invalid config"),
        ("syntax.json", "{", "invalid config"),
        (
            "typo.toml",
            "device = \"sim\"\nfrequncy_hz = 1",
            "frequncy_hz",
        ),
        ("nodevice.toml", "frequency_hz = 144800000", "no device"),
        ("baddevice.toml", "device = \"usb\"", "usb"),
        (
            "decoder.toml",
            "device = \"sim\"\ndecoders = [\"morse2\"]",
            "morse2",
        ),
        (
            "nodecoder.toml",
            "device = \"sim\"\ndecoders = []",
            "at least one",
        ),
        (
            "rate.toml",
            "device = \"sim\"\nsample_rate_hz = 0",
            "sample rate",
        ),
        (
            "interval.toml",
            "device = \"sim\"\nstatus_interval_secs = 0",
            "status_interval_secs",
        ),
        ("config.yaml", "device: sim", ".toml or .json"),
    ];
    let mut paths: Vec<(PathBuf, &str)> = cases
        .iter()
        .map(|(name, text, want)| (dir.file(name, text), *want))
        .collect();
    paths.push((dir.0.join("absent.toml"), "cannot read config"));
    for (path, want) in paths {
        let out = watch(&["--json", "--ticks", "1", "--config"])
            .arg(&path)
            .output()
            .expect("run");
        assert_eq!(out.status.code(), Some(78), "{}", path.display());
        let got = records(&out.stdout);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(
            got[0]["error"].as_str().is_some_and(|e| e.contains(want)),
            "{}: {}",
            path.display(),
            got[0]
        );
    }
}

#[test]
fn without_a_device_nothing_is_simulated() {
    let out = watch(&["--json", "--ticks", "1"]).output().expect("run");
    assert_eq!(out.status.code(), Some(78));
    let got = records(&out.stdout);
    assert!(got[0]["error"]
        .as_str()
        .expect("error")
        .contains("--device"));
}

#[test]
fn explicit_sim_reads_every_sample_and_labels_every_record() {
    let dir = Dir::new();
    for (name, text) in [
        (
            "c.toml",
            "device = \"sim\"\nsample_rate_hz = 240000\nstatus_interval_secs = 1",
        ),
        (
            "c.json",
            r#"{"device":"sim","sample_rate_hz":240000,"status_interval_secs":1}"#,
        ),
    ] {
        let started = Instant::now();
        let out = watch(&["--json", "--ticks", "2", "--config"])
            .arg(dir.file(name, text))
            .output()
            .expect("run");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        // The simulator is paced like a receiver.
        assert!(started.elapsed() >= Duration::from_millis(1_900));
        let got = records(&out.stdout);
        assert!(got.iter().all(|r| r["simulated"] == true), "{got:?}");
        assert!(of_kind(&got, "status").len() >= 2, "{got:?}");
        let status = last(&got, "status");
        assert_eq!(status["event"]["samples"], 480_000, "{status}");
        assert!(status["event"]["power_dbfs"].as_f64().expect("power") > -90.0);
        assert_eq!(last(&got, "stopped")["event"]["reason"], "ticks_completed");
    }
}

/// FM IQ carrying Dire Wolf's packets, 30 kHz above the centre.
fn aprs_iq() -> Vec<u8> {
    let (audio, rate) = fixture("aprs_gen_packets.wav");
    let audio = stretch(&audio, rate, FS);
    cu8(&shift(&fm(&audio, FS, 3_500.0), FS, 30_000.0), 0.3, 0.05)
}

#[test]
fn a_recording_is_decoded_into_stdout_and_the_event_log() {
    let dir = Dir::new();
    dir.file("air.sigmf-data", aprs_iq());
    let meta = json!({
        "global": {"core:datatype": "cu8", "core:sample_rate": FS, "core:version": "1.0.0"},
        "captures": [{"core:sample_start": 0, "core:frequency": 144_770_000,
                      "core:datetime": "2026-01-01T12:00:00Z"}],
        "annotations": [],
    });
    let meta = dir.file("air.sigmf-meta", meta.to_string());
    let log = dir.0.join("events.jsonl");
    let config = dir.file(
        "watch.toml",
        format!(
            "device = \"sigmf://{}\"\nfrequency_hz = 144800000\ndecoders = [\"aprs\"]\nevent_log = \"{}\"",
            meta.display(),
            log.display()
        ),
    );
    let out = watch(&["--json", "--config"])
        .arg(config)
        .output()
        .expect("run");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let got = records(&out.stdout);
    let decoded = of_kind(&got, "decoded");
    assert!(decoded.len() >= 4, "{got:?}");
    for record in &decoded {
        assert!(record.to_string().contains("WB2OSZ"), "{record}");
        assert_eq!(record["event"]["message"]["freq_hz"], 144_800_000);
        assert!(record["event"]["message"]["timestamp_utc"]
            .as_str()
            .is_some_and(|t| t.starts_with("2026-01-01T12:00:")));
    }
    assert!(got.iter().all(|r| r.get("simulated").is_none()));
    assert_eq!(last(&got, "stopped")["event"]["reason"], "end_of_recording");
    let logged = records(&std::fs::read(&log).expect("event log"));
    assert_eq!(logged, got);
}

#[test]
fn a_frequency_outside_the_recording_is_an_error_before_starting() {
    let dir = Dir::new();
    dir.file("air.sigmf-data", vec![127u8; 4_800]);
    let meta = json!({
        "global": {"core:datatype": "cu8", "core:sample_rate": FS, "core:version": "1.0.0"},
        "captures": [{"core:sample_start": 0, "core:frequency": 100_000_000}],
        "annotations": [],
    });
    let meta = dir.file("air.sigmf-meta", meta.to_string());
    let device = format!("sigmf://{}", meta.display());
    let out = watch(&["--json", "--freq", "144800000", "--device", &device])
        .output()
        .expect("run");
    assert!(!out.status.success());
    let got = records(&out.stdout);
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(got[0]["error"].is_string());
}

/// What the mock `rtl_tcp` server does after sending its signal once.
#[derive(Clone, Copy, PartialEq)]
enum Then {
    Repeat,
    Stall,
    HangUp,
}

/// A local `rtl_tcp` server streaming `iq` in real time. Returns its port.
fn mock_rtl_tcp(iq: Vec<u8>, then: Then) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        stream
            .write_all(b"RTL0\0\0\0\x05\0\0\0\x1d")
            .expect("header");
        let mut commands = stream.try_clone().expect("clone");
        thread::spawn(move || {
            let mut cmd = [0u8; 5];
            while commands.read_exact(&mut cmd).is_ok() {}
        });
        let chunk = FS as usize / 50 * 2;
        loop {
            for block in iq.chunks(chunk) {
                if stream.write_all(block).is_err() {
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
            match then {
                Then::Repeat => {}
                Then::Stall => thread::sleep(Duration::from_secs(60)),
                Then::HangUp => return,
            }
        }
    });
    port
}

struct Daemon {
    child: Child,
    lines: Receiver<Value>,
    seen: Vec<Value>,
}

impl Daemon {
    fn start(config: &Path) -> Self {
        let mut child = watch(&["--json", "--config"])
            .arg(config)
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        let (tx, lines) = channel();
        thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                let _ = tx.send(serde_json::from_str(&line).expect("json"));
            }
        });
        Self {
            child,
            lines,
            seen: Vec::new(),
        }
    }

    fn wait_for(&mut self, kind: &str) {
        // Status records keep arriving, so a per-line timeout alone would never expire.
        let deadline = Instant::now() + Duration::from_secs(40);
        while of_kind(&self.seen, kind).is_empty() {
            assert!(Instant::now() < deadline, "no {kind}: {:?}", self.seen);
            let line = self.lines.recv_timeout(Duration::from_secs(20));
            self.seen
                .push(line.unwrap_or_else(|_| panic!("no {kind}: {:?}", self.seen)));
        }
    }

    fn signal(&self, name: &str) {
        let sent = Command::new("kill")
            .args([&format!("-{name}"), &self.child.id().to_string()])
            .status()
            .expect("kill");
        assert!(sent.success());
    }

    fn finish(&mut self) -> std::process::ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.child.try_wait().expect("wait").is_none() {
            assert!(Instant::now() < deadline, "watch did not exit");
            thread::sleep(Duration::from_millis(20));
        }
        while let Ok(line) = self.lines.recv_timeout(Duration::from_secs(2)) {
            self.seen.push(line);
        }
        self.child.wait().expect("status")
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn rtl_config(dir: &Dir, port: u16) -> PathBuf {
    dir.file(
        "watch.toml",
        format!(
            "device = \"rtl_tcp://127.0.0.1:{port}\"\nsample_rate_hz = 240000\n\
             frequency_hz = 144800000\nstatus_interval_secs = 1"
        ),
    )
}

/// The live tuner sits wherever `watch` plans its LO, so put the station relative to that.
fn live_aprs_iq() -> Vec<u8> {
    let (audio, rate) = fixture("aprs_gen_packets.wav");
    let audio = stretch(&audio, rate, FS);
    // `watch` tunes a quarter of the sample rate above the channel.
    cu8(&shift(&fm(&audio, FS, 3_500.0), FS, -FS / 4.0), 0.3, 0.05)
}

#[cfg(unix)]
#[test]
fn a_live_receiver_is_decoded_until_sigterm_or_ctrl_c() {
    for name in ["TERM", "INT"] {
        let dir = Dir::new();
        let port = mock_rtl_tcp(live_aprs_iq(), Then::Repeat);
        let mut daemon = Daemon::start(&rtl_config(&dir, port));
        daemon.wait_for("decoded");
        daemon.wait_for("status");
        daemon.signal(name);
        let status = daemon.finish();
        assert!(status.success(), "SIG{name}: {status}");
        let got = &daemon.seen;
        assert!(last(got, "decoded").to_string().contains("WB2OSZ"));
        assert!(last(got, "status")["event"]["samples"].as_u64() > Some(0));
        assert_eq!(last(got, "stopped")["event"]["reason"], "signal");
        assert!(got.iter().all(|r| r.get("simulated").is_none()));
    }
}

#[cfg(unix)]
#[test]
fn sigterm_is_honoured_while_the_receiver_is_silent() {
    let dir = Dir::new();
    let port = mock_rtl_tcp(vec![127; 240_000], Then::Stall);
    let mut daemon = Daemon::start(&rtl_config(&dir, port));
    daemon.wait_for("started");
    thread::sleep(Duration::from_millis(800));
    let asked = Instant::now();
    daemon.signal("TERM");
    assert!(daemon.finish().success(), "{:?}", daemon.seen);
    assert!(asked.elapsed() < Duration::from_secs(4));
    assert_eq!(last(&daemon.seen, "stopped")["event"]["reason"], "signal");
}

#[test]
fn a_lost_receiver_is_a_failure_so_systemd_restarts() {
    let dir = Dir::new();
    let port = mock_rtl_tcp(vec![127; 240_000], Then::HangUp);
    let mut daemon = Daemon::start(&rtl_config(&dir, port));
    let status = daemon.finish();
    assert_eq!(status.code(), Some(1), "{:?}", daemon.seen);
    let stopped = last(&daemon.seen, "stopped");
    assert!(stopped["event"]["error"].is_string(), "{stopped}");
}
