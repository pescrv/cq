//! End-to-end tests of `cq-sentinel serve` against a mock `rtl_tcp` server that streams at
//! 2.048 MSPS in real time, like a dongle does. No hardware is involved.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cq_protocol::{SaudFrame, SconFrame, SfftFrame, SmtrFrame};
use serde_json::{json, Value};

const RATE: usize = 2_048_000;

/// What the mock transmits. Everything repeats every millisecond.
#[derive(Default)]
struct Air {
    /// Station at the centre: a carrier with a 1 kHz tone at 3 kHz deviation.
    station: AtomicBool,
    /// Carrier at +fs/4 instead of -fs/4.
    marker_high: AtomicBool,
    /// Hang up on the client.
    kick: AtomicBool,
    /// Accept and greet, then send no samples: `rtl_tcp` with a dead dongle handle.
    mute: AtomicBool,
    stop: AtomicBool,
    commands: Mutex<Vec<(u8, u32)>>,
}

fn millisecond(station: bool, marker_high: bool) -> Vec<u8> {
    let tau = std::f64::consts::TAU;
    let marker = if marker_high { 0.25 } else { -0.25 };
    (0..RATE / 1_000)
        .flat_map(|n| {
            let t = n as f64 / RATE as f64;
            let fm = 3.0 * (tau * 1_000.0 * t).sin();
            let amp = if station { 0.4 } else { 0.0 };
            let m = tau * marker * n as f64;
            [
                amp * fm.cos() + 0.2 * m.cos(),
                amp * fm.sin() + 0.2 * m.sin(),
            ]
        })
        .map(|x| (x * 127.5 + 127.5).round() as u8)
        .collect()
}

struct MockRtlTcp {
    port: u16,
    air: Arc<Air>,
}

impl MockRtlTcp {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock rtl_tcp");
        let port = listener.local_addr().expect("addr").port();
        let air = Arc::new(Air::default());
        air.station.store(true, Ordering::Relaxed);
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
        let hdr = *b"RTL0\0\0\0\x05\0\0\0\x1d";
        conn.write_all(&hdr).expect("header");
        let mut commands = conn.try_clone().expect("clone");
        let log = Arc::clone(air);
        let gone = Arc::new(AtomicBool::new(false));
        let hung_up = Arc::clone(&gone);
        thread::spawn(move || {
            let mut cmd = [0u8; 5];
            while commands.read_exact(&mut cmd).is_ok() {
                let arg = u32::from_be_bytes([cmd[1], cmd[2], cmd[3], cmd[4]]);
                log.commands.lock().unwrap().push((cmd[0], arg));
            }
            hung_up.store(true, Ordering::Relaxed);
        });
        let blocks: Vec<Vec<u8>> = (0..4)
            .map(|i| millisecond(i & 1 != 0, i & 2 != 0))
            .collect();
        let mut start = Instant::now();
        let mut sent_ms = 0;
        while !air.stop.load(Ordering::Relaxed)
            && !air.kick.swap(false, Ordering::Relaxed)
            && !gone.load(Ordering::Relaxed)
        {
            if air.mute.load(Ordering::Relaxed) {
                (start, sent_ms) = (Instant::now(), 0);
                thread::sleep(Duration::from_millis(4));
                continue;
            }
            // Everything due by the wall clock goes out, whether or not the reader keeps up.
            while sent_ms < start.elapsed().as_millis() {
                let i = usize::from(air.station.load(Ordering::Relaxed))
                    + 2 * usize::from(air.marker_high.load(Ordering::Relaxed));
                if conn.write_all(&blocks[i]).is_err() {
                    return;
                }
                sent_ms += 1;
            }
            thread::sleep(Duration::from_millis(4));
        }
        let _ = conn.shutdown(std::net::Shutdown::Both);
    }
}

impl Drop for MockRtlTcp {
    fn drop(&mut self) {
        self.air.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

/// A `cq-sentinel serve` process connected to the mock, with its own data directory.
struct Server {
    child: Child,
    ws_port: u16,
    rigctl_port: u16,
    dir: PathBuf,
}

impl Server {
    fn start(radio: &MockRtlTcp) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("cq-serve-live-{nanos}-{}", radio.port));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let mut child = Command::new(env!("CARGO_BIN_EXE_cq-sentinel"))
            .args(["serve", "--port", "0", "--rigctl-port", "0", "--json"])
            .args(["--freq", "100000000", "--rate", "2048000", "--device"])
            .arg(format!("rtl_tcp://127.0.0.1:{}", radio.port))
            .arg("--session")
            .arg(dir.join("session.json"))
            .env("CQ_SENTINEL_DATA_DIR", dir.join("data"))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn serve");
        let mut line = String::new();
        BufReader::new(child.stdout.take().expect("stdout"))
            .read_line(&mut line)
            .expect("ready line");
        let ready: Value = serde_json::from_str(&line).expect("ready json");
        let port = |key: &str| ready[key].as_u64().expect("port") as u16;
        Self {
            ws_port: port("wsPort"),
            rigctl_port: port("rigctlPort"),
            child,
            dir,
        }
    }

    fn rigctl(&self, cmd: &str) -> String {
        let mut rig = TcpStream::connect(("127.0.0.1", self.rigctl_port)).expect("rigctl");
        writeln!(rig, "{cmd}").expect("write");
        let mut line = String::new();
        BufReader::new(rig).read_line(&mut line).expect("reply");
        line.trim().to_string()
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
        let mut tx = TcpStream::connect(("127.0.0.1", server.ws_port)).expect("connect");
        // Longer than the 5 s after which a silent rtl_tcp counts as gone.
        tx.set_read_timeout(Some(Duration::from_secs(25)))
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

    fn send(&mut self, opcode: u8, payload: &[u8]) {
        let mut frame = vec![0x80 | opcode];
        if payload.len() < 126 {
            frame.push(0x80 | payload.len() as u8);
        } else {
            frame.push(0x80 | 0x7e);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        frame.extend_from_slice(&[0; 4]);
        frame.extend_from_slice(payload);
        self.tx.write_all(&frame).expect("send");
    }

    fn read(&mut self) -> (u8, Vec<u8>) {
        let mut hdr = [0u8; 2];
        self.rx.read_exact(&mut hdr).expect("frame header");
        let len = match hdr[1] {
            126 => {
                let mut ext = [0u8; 2];
                self.rx.read_exact(&mut ext).expect("length");
                usize::from(u16::from_be_bytes(ext))
            }
            n => usize::from(n),
        };
        let mut body = vec![0; len];
        self.rx.read_exact(&mut body).expect("payload");
        (hdr[0] & 0x0f, body)
    }

    /// Next frame that starts with `tag`; everything before it is skipped.
    fn read_tagged(&mut self, tag: &[u8]) -> Vec<u8> {
        loop {
            let (_, body) = self.read();
            if body.starts_with(tag) {
                return body;
            }
        }
    }

    fn rpc(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let mut req = json!({ "id": 1, "method": method });
        if !params.is_null() {
            req["params"] = params;
        }
        self.send(1, req.to_string().as_bytes());
        let resp: Value = serde_json::from_slice(&self.read_tagged(b"{\"id\"")).expect("json");
        if resp["ok"] == true {
            Ok(resp["result"].clone())
        } else {
            Err(resp["error"].as_str().expect("error").to_string())
        }
    }

    fn sync(&mut self) -> (SfftFrame, SmtrFrame) {
        self.send(2, b"SYNC");
        let sfft = SfftFrame::decode(&self.read_tagged(b"SFFT")).expect("SFFT");
        let smtr = SmtrFrame::decode(&self.read_tagged(b"SMTR")).expect("SMTR");
        (sfft, smtr)
    }

    fn audio(&mut self) -> SaudFrame {
        SaudFrame::decode(&self.read_tagged(b"SAUD")).expect("SAUD")
    }

    /// `chunks` consecutive chunks of 20 ms as samples.
    fn listen(&mut self, chunks: usize) -> Vec<i16> {
        (0..chunks).flat_map(|_| self.audio().pcm).collect()
    }
}

/// Strongest frequency between 100 Hz and 5 kHz in 50 Hz steps, and its share of the energy.
fn dominant_hz(pcm: &[i16]) -> (f64, f64) {
    let total: f64 = pcm.iter().map(|&x| f64::from(x).powi(2)).sum();
    (2..=100)
        .map(|k| {
            let hz = f64::from(k) * 50.0;
            let step = std::f64::consts::TAU * hz / 48_000.0;
            let (re, im) = pcm
                .iter()
                .enumerate()
                .fold((0.0, 0.0), |(re, im), (n, &x)| {
                    let (sin, cos) = (step * n as f64).sin_cos();
                    (re + f64::from(x) * cos, im + f64::from(x) * sin)
                });
            (hz, 2.0 * (re * re + im * im) / (pcm.len() as f64 * total))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .expect("bins")
}

fn file_len(path: &Value) -> u64 {
    std::fs::metadata(Path::new(path.as_str().expect("path")))
        .expect("reported file exists")
        .len()
}

#[test]
fn fm_station_is_heard_identically_by_every_client_and_muted_by_squelch() {
    let radio = MockRtlTcp::start();
    let server = Server::start(&radio);
    let (mut a, mut b) = (Client::connect(&server), Client::connect(&server));
    for client in [&mut a, &mut b] {
        client
            .rpc("audio.configure", json!({"enabled": true}))
            .expect("audio");
    }

    // Skip the filter's start, then line both streams up by sequence number.
    a.listen(10);
    let (first_a, first_b) = (a.audio(), b.audio());
    let (mut fa, mut fb) = (first_a, first_b);
    while fa.seq != fb.seq {
        if fa.seq < fb.seq {
            fa = a.audio();
        } else {
            fb = b.audio();
        }
    }
    let mut pcm = Vec::new();
    for _ in 0..25 {
        assert_eq!((fa.seq, &fa.pcm), (fb.seq, &fb.pcm));
        pcm.extend_from_slice(&fa.pcm);
        let next = fa.seq + 1;
        (fa, fb) = (a.audio(), b.audio());
        assert_eq!((fa.seq, fb.seq), (next, next), "audio gap");
    }
    let (hz, share) = dominant_hz(&pcm);
    assert_eq!(hz, 1_000.0);
    assert!(share > 0.9, "tone is only {share} of the audio");

    // rigctl reports the level of the station: amplitude 0.4 is -8 dBFS.
    let level: f64 = server.rigctl("l STRENGTH").parse().expect("level");
    assert!((level + 8.0).abs() < 1.0, "{level}");

    // With the station off the air, squelch gives digital silence.
    a.rpc("radio.setSquelch", json!({"enabled": true, "level": -30.0}))
        .expect("squelch");
    assert_eq!(dominant_hz(&a.listen(25)).0, 1_000.0);
    radio.air.station.store(false, Ordering::Relaxed);
    thread::sleep(Duration::from_millis(500));
    a.rpc("bridge.ping", Value::Null).expect("ping");
    a.listen(20);
    assert!(a.listen(25).iter().all(|&x| x == 0));
    let level: f64 = server.rigctl("l STRENGTH").parse().expect("level");
    assert!(level < -40.0, "{level}");
}

#[test]
fn a_10_hz_client_sees_the_present_and_a_stuck_one_harms_nobody() {
    let radio = MockRtlTcp::start();
    let server = Server::start(&radio);

    // This client asks for far more than it reads (nothing), until its socket is full.
    let mut stuck = Client::connect(&server);
    stuck
        .tx
        .set_write_timeout(Some(Duration::from_millis(200)))
        .expect("timeout");
    stuck.send(
        1,
        br#"{"id":1,"method":"audio.configure","params":{"enabled":true}}"#,
    );
    for _ in 0..4_000 {
        stuck.send(2, b"SYNC");
    }

    let mut client = Client::connect(&server);
    let mut worst = Duration::ZERO;
    for flip in 0..6 {
        let high = flip % 2 == 0;
        radio.air.marker_high.store(high, Ordering::Relaxed);
        let flipped = Instant::now();
        let mut seen = None;
        for tick in 1..=8 {
            let (sfft, _) = client.sync();
            assert_eq!(sfft.sample_rate_hz, 2_048_000.0);
            if (sfft.bins[768] > sfft.bins[256] + 20.0) == high {
                seen.get_or_insert(flipped.elapsed());
            }
            thread::sleep(
                (flipped + tick * Duration::from_millis(100))
                    .saturating_duration_since(Instant::now()),
            );
        }
        worst = worst.max(seen.expect("the change never showed up"));
    }
    // Reading one block per request would be seconds behind by now.
    assert!(worst < Duration::from_millis(400), "{worst:?} behind");

    client
        .rpc("audio.configure", json!({"enabled": true}))
        .expect("audio");
    let mut last = client.audio().seq;
    let started = Instant::now();
    for _ in 0..50 {
        let seq = client.audio().seq;
        assert_eq!(seq, last + 1, "audio gap");
        last = seq;
    }
    let took = started.elapsed().as_secs_f64();
    assert!((0.7..1.3).contains(&took), "one second took {took} s");
}

#[test]
fn recordings_gain_and_reconnection_work_over_the_wire() {
    let radio = MockRtlTcp::start();
    let server = Server::start(&radio);
    let mut c = Client::connect(&server);
    let id = json!(format!("rtl_tcp:127.0.0.1:{}", radio.port));
    let state = c.rpc("engine.getState", Value::Null).expect("state");
    assert_eq!(state["selectedSource"], id);
    assert_eq!(state["sources"], json!([id]));
    assert_eq!(state["hardwareSchema"]["selectedDevice"], id);
    assert_eq!(state["centerFreq"], json!(100_000_000.0));
    assert_eq!(state["sampleRate"], json!(2_048_000.0));
    assert!(state.get("simulated").is_none());

    // The burst after source.start, with the documented frame sizes.
    c.rpc("source.start", Value::Null).expect("start");
    let sizes: Vec<usize> = (0..3).map(|_| c.read().1.len()).collect();
    assert_eq!(sizes, [4_128, 20, 16 + 64 * 8]);

    // Manual gain is command 3 (mode 1) and 4 (tenths of dB); AGC is command 3 (mode 0).
    radio.air.commands.lock().unwrap().clear();
    c.rpc("source.setParams", json!({"key": "gain", "value": 28.0}))
        .expect("gain");
    c.rpc("source.setParams", json!({"key": "agc", "value": true}))
        .expect("agc");
    c.rpc("tuner.setFrequency", json!({"freq": 101_000_000.0}))
        .expect("tune");
    thread::sleep(Duration::from_millis(100));
    assert_eq!(
        *radio.air.commands.lock().unwrap(),
        [(3, 1), (4, 280), (3, 0), (1, 101_000_000)]
    );

    assert!(c.rpc("replay.dumpLast", json!({"seconds": 1})).is_err());
    c.rpc("replay.configure", json!({"enabled": true, "seconds": 15}))
        .expect("replay");
    c.rpc("recorder.start", Value::Null).expect("recorder");
    c.rpc("sigmf.start", Value::Null).expect("sigmf");
    thread::sleep(Duration::from_millis(1_500));
    let wav = c.rpc("recorder.stop", Value::Null).expect("recorder.stop");
    let iq = c.rpc("sigmf.stop", Value::Null).expect("sigmf.stop");
    let dump = c
        .rpc("replay.dumpLast", json!({"seconds": 1}))
        .expect("dump");
    let count = |v: &Value| v["samples"].as_u64().expect("samples");
    assert!(count(&wav) > 40_000, "{wav}");
    assert_eq!(file_len(&wav["dataPath"]), 44 + 2 * count(&wav));
    assert!(count(&iq) > 2_000_000, "{iq}");
    assert_eq!(file_len(&iq["dataPath"]), 2 * count(&iq));
    assert_eq!(count(&dump), RATE as u64);
    assert_eq!(file_len(&dump["dataPath"]), 2 * RATE as u64);
    let pcm: Vec<i16> = std::fs::read(wav["dataPath"].as_str().expect("path")).expect("wav")[44..]
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect();
    assert_eq!(dominant_hz(&pcm[4_800..28_800]).0, 1_000.0);

    // A dongle that goes away is reported at once, and source.start connects again.
    radio.air.kick.store(true, Ordering::Relaxed);
    let event: Value = serde_json::from_slice(&c.read_tagged(b"{")).expect("event");
    assert_eq!(event["event"], "source.error", "{event}");
    assert_eq!(event["data"]["running"], false);
    c.rpc("source.start", Value::Null).expect("reconnect");
    let scon = SconFrame::decode(&c.read_tagged(b"SCON")).expect("SCON");
    assert_eq!(scon.points.len(), 64);
    let (sfft, smtr) = c.sync();
    assert_eq!(sfft.center_freq_hz, 101_000_000.0);
    assert!(smtr.peak_mag > 0.3, "{}", smtr.peak_mag);

    let stopped = c.rpc("source.stop", Value::Null).expect("stop");
    assert_eq!(stopped["running"], false);
    assert!(c.rpc("recorder.start", Value::Null).is_err());
}

/// The next text event called `name`, skipping binary frames and other events.
fn wait_for_event(c: &mut Client, name: &str) -> Value {
    let since = Instant::now();
    loop {
        let event: Value = serde_json::from_slice(&c.read_tagged(b"{")).expect("event");
        if event["event"] == name {
            return event["data"].clone();
        }
        assert!(since.elapsed() < Duration::from_secs(30), "no {name} event");
    }
}

/// Polls `engine.getState` until `done` accepts it.
fn wait_for_state(c: &mut Client, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let since = Instant::now();
    loop {
        let state = c.rpc("engine.getState", Value::Null).expect("state");
        if done(&state) {
            return state;
        }
        assert!(since.elapsed() < Duration::from_secs(30), "{what}: {state}");
        thread::sleep(Duration::from_millis(100));
    }
}

fn enabled(state: &Value, decoder: &str) -> bool {
    state["decoders"]
        .as_array()
        .expect("decoders")
        .iter()
        .any(|d| d["module"] == decoder && d["enabled"] == true)
}

#[test]
fn a_dead_dongle_behind_rtl_tcp_is_never_reported_as_running_and_recovers() {
    let radio = MockRtlTcp::start();
    radio.air.mute.store(true, Ordering::Relaxed);
    let server = Server::start(&radio);
    let mut c = Client::connect(&server);

    let state = c.rpc("engine.getState", Value::Null).expect("state");
    assert_eq!(state["running"], false, "{state}");
    let error = state["live"]["sourceError"].as_str().expect("error");
    assert!(error.contains("rtl_tcp"), "{error}");
    assert!(state["live"]["sourceRecovery"].is_object(), "{state}");
    let refused = c.rpc("source.start", Value::Null).expect_err("no samples");
    assert!(refused.contains("reconnection continues"), "{refused}");
    let refused = c
        .rpc(
            "decoders.setEnabled",
            json!({"instance": "cw", "enabled": true}),
        )
        .expect_err("no source");
    assert!(refused.contains("source error"), "{refused}");
    assert_eq!(server.rigctl("\\get_powerstat"), "0");

    // The dongle comes back: nobody has to ask.
    radio.air.mute.store(false, Ordering::Relaxed);
    let recovered = wait_for_event(&mut c, "source.recovered");
    assert_eq!(recovered["running"], true);
    let (sfft, smtr) = c.sync();
    assert_eq!(sfft.center_freq_hz, 100_000_000.0);
    assert!(smtr.peak_mag > 0.3, "{}", smtr.peak_mag);
    let state = c.rpc("engine.getState", Value::Null).expect("state");
    assert_eq!(state["running"], true);
    assert_eq!(state["live"]["sourceError"], Value::Null);
    assert_eq!(state["live"]["sourceRecovery"], Value::Null);
}

#[test]
fn a_stream_that_stops_is_reconnected_with_its_settings_and_decoders() {
    let radio = MockRtlTcp::start();
    let server = Server::start(&radio);
    let mut c = Client::connect(&server);
    c.rpc("source.setParams", json!({"key": "gain", "value": 28.0}))
        .expect("gain");
    c.rpc("tuner.setFrequency", json!({"freq": 101_000_000.0}))
        .expect("tune");
    c.rpc(
        "decoders.setEnabled",
        json!({"instance": "cw", "enabled": true}),
    )
    .expect("decoder");

    // The connection stays open and nothing arrives any more.
    radio.air.mute.store(true, Ordering::Relaxed);
    let error = wait_for_event(&mut c, "source.error");
    assert_eq!(error["running"], false);
    assert_eq!(error["recovering"], true);
    let state = c.rpc("engine.getState", Value::Null).expect("state");
    assert_eq!(state["running"], false);
    assert!(!enabled(&state, "cw"), "{state}");
    let refused = c
        .rpc("tuner.setFrequency", json!({"freq": 102_000_000.0}))
        .expect_err("source is down");
    assert!(refused.contains("being reconnected"), "{refused}");

    radio.air.commands.lock().unwrap().clear();
    radio.air.mute.store(false, Ordering::Relaxed);
    wait_for_event(&mut c, "source.recovered");
    let state = wait_for_state(&mut c, "cw again", |s| enabled(s, "cw"));
    assert_eq!(state["running"], true);
    assert_eq!(state["centerFreq"], json!(101_000_000.0));
    assert_eq!(state["sampleRate"], json!(2_048_000.0));
    let commands = radio.air.commands.lock().unwrap().clone();
    for expected in [(2, 2_048_000), (1, 101_000_000), (3, 1), (4, 280)] {
        assert!(commands.contains(&expected), "{expected:?} in {commands:?}");
    }
    assert_eq!(c.sync().0.center_freq_hz, 101_000_000.0);
}

#[test]
fn a_source_stopped_by_the_user_is_reconnected_but_not_started() {
    let radio = MockRtlTcp::start();
    let server = Server::start(&radio);
    let mut c = Client::connect(&server);
    c.rpc(
        "decoders.setEnabled",
        json!({"instance": "cw", "enabled": true}),
    )
    .expect("decoder");

    radio.air.mute.store(true, Ordering::Relaxed);
    radio.air.kick.store(true, Ordering::Relaxed);
    wait_for_event(&mut c, "source.error");
    c.rpc("source.stop", Value::Null).expect("stop");

    radio.air.mute.store(false, Ordering::Relaxed);
    let recovered = wait_for_event(&mut c, "source.recovered");
    assert_eq!(recovered["running"], false);
    let state = c.rpc("engine.getState", Value::Null).expect("state");
    assert_eq!(state["running"], false);
    assert_eq!(state["live"]["sourceError"], Value::Null);
    assert!(!enabled(&state, "cw"), "{state}");
    c.rpc("source.start", Value::Null).expect("start");
    assert_eq!(c.sync().0.center_freq_hz, 100_000_000.0);
}

/// Sends a signal the way systemd (`TERM`) or a terminal's Ctrl-C (`INT`) does.
fn signal(child: &Child, name: &str) {
    let sent = Command::new("kill")
        .args([&format!("-{name}"), &child.id().to_string()])
        .status()
        .expect("kill");
    assert!(sent.success());
}

#[cfg(unix)]
#[test]
fn sigterm_and_ctrl_c_finalize_recordings_and_remove_the_session_file() {
    for name in ["TERM", "INT"] {
        let radio = MockRtlTcp::start();
        let mut server = Server::start(&radio);
        let mut c = Client::connect(&server);
        c.rpc("source.start", Value::Null).expect("start");
        c.rpc("recorder.start", Value::Null).expect("recorder");
        c.rpc("sigmf.start", Value::Null).expect("sigmf");
        let started = Instant::now();
        thread::sleep(Duration::from_millis(1_500));
        let state = c.rpc("engine.getState", Value::Null).expect("state");
        let path = |key: &str| {
            PathBuf::from(state["live"][key]["dataPath"].as_str().unwrap_or_else(|| {
                panic!("no {key} in {state}");
            }))
        };
        let (wav, iq) = (path("audioRecording"), path("sigmfRecording"));
        let session = server.dir.join("session.json");
        assert!(session.exists());
        let recorded_s = started.elapsed().as_secs_f64();

        signal(&server.child, name);
        let status = server.child.wait().expect("wait");
        assert!(status.success(), "SIG{name}: {status}");
        assert!(!session.exists(), "SIG{name} left session.json behind");

        let bytes = std::fs::read(&wav).expect("wav");
        let data_len = u32::from_le_bytes(bytes[40..44].try_into().expect("length")) as usize;
        assert_eq!(data_len, bytes.len() - 44, "WAV header not finalized");
        let pcm: Vec<i16> = bytes[44..]
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        assert_eq!(dominant_hz(&pcm[pcm.len() - 24_000..]).0, 1_000.0);
        let seconds = data_len as f64 / 2.0 / 48_000.0;
        assert!(
            seconds > recorded_s - 0.3,
            "only {seconds} s of {recorded_s} s of audio"
        );
        let iq_seconds = std::fs::metadata(&iq).expect("iq").len() as f64 / 2.0 / RATE as f64;
        assert!(
            iq_seconds > recorded_s - 0.3,
            "only {iq_seconds} s of {recorded_s} s of IQ"
        );
        let meta = iq.with_extension("sigmf-meta");
        let meta: Value =
            serde_json::from_slice(&std::fs::read(meta).expect("meta")).expect("json");
        assert_eq!(meta["global"]["core:datatype"], "cu8", "{meta}");
    }
}

#[test]
fn spectrum_push_u8_delivers_frames_without_sync_and_coexists_with_audio() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("cq-serve-push-{nanos}"));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let mut child = Command::new(env!("CARGO_BIN_EXE_cq-sentinel"))
        .args([
            "serve",
            "--device",
            "sim",
            "--thin-stream",
            "--spectrum-fps",
            "30",
            "--port",
            "0",
            "--no-rigctl",
            "--json",
        ])
        .arg("--session")
        .arg(dir.join("session.json"))
        .env("CQ_SENTINEL_DATA_DIR", dir.join("data"))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn serve");

    let mut line = String::new();
    BufReader::new(child.stdout.take().expect("stdout"))
        .read_line(&mut line)
        .expect("ready line");
    let ready: Value = serde_json::from_str(&line).expect("ready json");
    assert_eq!(ready["thinStream"], true);
    assert_eq!(ready["spectrumFps"], 30);
    assert_eq!(ready["simulated"], true);

    let ws_port = ready["wsPort"].as_u64().expect("wsPort") as u16;
    let server = Server {
        child,
        ws_port,
        rigctl_port: 0,
        dir,
    };

    let mut c = Client::connect(&server);
    let state = c.rpc("engine.getState", Value::Null).expect("state");
    assert_eq!(state["live"]["spectrumPushSupported"], true);
    assert_eq!(state["live"]["spectrumFps"], 30);
    assert_eq!(state["live"]["thinStream"], true);
    assert_eq!(state["live"]["sfftEncoding"], "u8");

    // Enable opt-in spectrum push + audio simultaneously without sending any SYNC.
    let fe = c
        .rpc("frontend.configure", json!({"spectrumPush": true}))
        .expect("enable push");
    assert_eq!(fe["spectrumPush"], true);
    assert_eq!(fe["sfftEncoding"], "u8");
    c.rpc("audio.configure", json!({"enabled": true}))
        .expect("enable audio");

    let deadline = Instant::now() + Duration::from_millis(1_100);
    let (mut sfft_count, mut smtr_count, mut saud_count) = (0usize, 0usize, 0usize);
    while Instant::now() < deadline {
        let (op, body) = c.read();
        if op != 2 {
            continue;
        }
        if body.starts_with(b"SFFT") {
            assert_eq!(body.len(), 16 + 32 + 1024, "expected thin-stream SFFT u8");
            sfft_count += 1;
        } else if body.starts_with(b"SMTR") {
            smtr_count += 1;
        } else if body.starts_with(b"SAUD") {
            saud_count += 1;
        }
    }
    assert!(
        sfft_count >= 15,
        "expected >=15 SFFT u8 frames, got {sfft_count}"
    );
    assert!(
        smtr_count >= 15,
        "expected >=15 SMTR frames, got {smtr_count}"
    );
    assert!(
        saud_count >= 10,
        "expected >=10 SAUD frames, got {saud_count}"
    );

    // Turning off spectrumPush stops SFFT/SMTR frames immediately.
    let fe_off = c
        .rpc("frontend.configure", json!({"spectrumPush": false}))
        .expect("disable push");
    assert_eq!(fe_off["spectrumPush"], false);
    c.rpc("audio.configure", json!({"enabled": false}))
        .expect("disable audio");
    // Drain anything already in flight and verify ping returns cleanly with no flood.
    c.send(9, b"ok");
    let mut saw_pong = false;
    for _ in 0..8 {
        let (op, _) = c.read();
        if op == 0xA {
            saw_pong = true;
            break;
        }
    }
    assert!(saw_pong, "expected pong after disabling push");
}
