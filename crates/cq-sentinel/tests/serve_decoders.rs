//! Live decoding in `cq-sentinel serve`, end to end: the real binary, a mock `rtl_tcp` server
//! streaming in real time and messages no CQ encoder produced (see `fixtures/README.md`).

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::{cu8, fixture, fm, meteor, shift, stretch, usb, Iq};
use cq_decoders::meteor_lrpt as lrpt;
use cq_protocol::SimgFrame;
use serde_json::{json, Value};

const RATE: u32 = 256_000;
const APRS_HZ: u64 = 144_800_000;
const POCSAG_HZ: u64 = 144_860_000;
const CENTER_HZ: u64 = 144_825_000;

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs_f64()
}

/// Sums signals of equal or different length, each on its own frequency, as seen from `lo`.
fn on_air(signals: &[(u64, Iq)], lo: f64, fs: f64, len: usize) -> Iq {
    let mut sum = vec![(0.0, 0.0); len];
    for (freq, signal) in signals {
        for (out, (i, q)) in sum.iter_mut().zip(shift(signal, fs, *freq as f64 - lo)) {
            out.0 += i;
            out.1 += q;
        }
    }
    sum
}

/// An `rtl_tcp` server transmitting `signals` in a loop of `seconds`, plus noise, wherever the
/// client tunes. With `utc_loop` the loop starts on multiples of its length in Unix time.
struct Radio {
    port: u16,
    stop: Arc<AtomicBool>,
}

impl Radio {
    fn start(signals: Vec<(u64, Iq)>, seconds: f64, utc_loop: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            stream
                // Tuner 6 (R828D) reaches HF, which the FT8 test needs.
                .write_all(b"RTL0\0\0\0\x06\0\0\0\x1d")
                .expect("header");
            let tuned = Arc::new(AtomicU64::new(0));
            let mut commands = stream.try_clone().expect("clone");
            let lo = Arc::clone(&tuned);
            thread::spawn(move || {
                let mut cmd = [0u8; 5];
                while commands.read_exact(&mut cmd).is_ok() {
                    if cmd[0] == 1 {
                        let hz = u32::from_be_bytes([cmd[1], cmd[2], cmd[3], cmd[4]]);
                        lo.store(u64::from(hz), Ordering::SeqCst);
                    }
                }
            });
            thread::sleep(Duration::from_millis(100));
            let fs = f64::from(RATE);
            let len = (seconds * fs) as usize;
            let render = |lo: u64| cu8(&on_air(&signals, lo as f64, fs, len), 0.2, 0.05);
            let mut lo = tuned.load(Ordering::SeqCst);
            let mut air = render(lo);
            let block = RATE as usize / 100;
            let mut at = if utc_loop {
                (unix_now() % seconds * fs) as usize
            } else {
                0
            };
            let started = Instant::now();
            for n in 0u32.. {
                if stopping.load(Ordering::SeqCst) {
                    // The command reader holds a clone, so dropping would not hang up.
                    let _ = stream.shutdown(std::net::Shutdown::Both);
                    return;
                }
                if tuned.load(Ordering::SeqCst) != lo {
                    lo = tuned.load(Ordering::SeqCst);
                    air = render(lo);
                }
                let chunk: Vec<u8> = (2 * at..2 * (at + block))
                    .map(|i| air[i % air.len()])
                    .collect();
                at = (at + block) % len;
                if stream.write_all(&chunk).is_err() {
                    return;
                }
                let due = Duration::from_millis(10) * (n + 1);
                thread::sleep(due.saturating_sub(started.elapsed()));
            }
        });
        Self { port, stop }
    }
}

impl Drop for Radio {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

struct Server {
    child: Child,
    ws_port: u16,
    dir: PathBuf,
}

impl Server {
    fn start(radio: &Radio, center_hz: u64) -> Self {
        let device = format!("rtl_tcp://127.0.0.1:{}", radio.port);
        let (center, rate) = (center_hz.to_string(), RATE.to_string());
        Self::spawn(
            &radio.port.to_string(),
            &["--freq", &center, "--rate", &rate, "--device", &device],
        )
    }

    /// A server whose session and data live in a directory named after `tag`.
    fn spawn(tag: &str, source: &[&str]) -> Self {
        let dir = std::env::temp_dir().join(format!("cq-serve-dec-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let mut child = Command::new(env!("CARGO_BIN_EXE_cq-sentinel"))
            .args(["serve", "--port", "0", "--rigctl-port", "0", "--json"])
            .args(source)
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
        Self {
            ws_port: ready["wsPort"].as_u64().expect("port") as u16,
            child,
            dir,
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A WebSocket client that keeps every event and strip of a picture it receives.
struct Client {
    tx: TcpStream,
    rx: BufReader<TcpStream>,
    events: Vec<Value>,
    strips: Vec<SimgFrame>,
    buf: Vec<u8>,
}

impl Client {
    fn connect(server: &Server) -> Self {
        let mut tx = TcpStream::connect(("127.0.0.1", server.ws_port)).expect("connect");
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
        tx.set_read_timeout(Some(Duration::from_millis(100)))
            .expect("timeout");
        Self {
            tx,
            rx,
            events: Vec::new(),
            strips: Vec::new(),
            buf: Vec::new(),
        }
    }

    fn send(&mut self, opcode: u8, payload: &[u8]) {
        assert!(payload.len() < 126);
        let mut frame = vec![0x80 | opcode, 0x80 | payload.len() as u8, 0, 0, 0, 0];
        frame.extend_from_slice(payload);
        self.tx.write_all(&frame).expect("send");
    }

    /// The next text message, or `None` if nothing complete has arrived within 100 ms.
    fn poll(&mut self) -> Option<Value> {
        loop {
            if self.buf.len() >= 2 {
                let (header, len) = match self.buf[1] {
                    126 if self.buf.len() >= 4 => (
                        4,
                        usize::from(u16::from_be_bytes([self.buf[2], self.buf[3]])),
                    ),
                    126 | 127 => (usize::MAX, 0),
                    n => (2, usize::from(n)),
                };
                if header != usize::MAX && self.buf.len() >= header + len {
                    let body: Vec<u8> = self.buf.drain(..header + len).skip(header).collect();
                    if body.first() == Some(&b'{') {
                        return Some(serde_json::from_slice(&body).expect("json"));
                    }
                    if body.starts_with(b"SIMG") {
                        self.strips.push(SimgFrame::decode(&body).expect("SIMG"));
                    }
                    continue;
                }
            }
            let mut chunk = [0u8; 4096];
            match self.rx.read(&mut chunk) {
                Ok(0) => panic!("server closed the connection"),
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(_) => return None,
            }
        }
    }

    fn rpc(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let mut req = json!({ "id": 1, "method": method });
        if !params.is_null() {
            req["params"] = params;
        }
        self.send(1, req.to_string().as_bytes());
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            assert!(Instant::now() < deadline, "no reply to {method}");
            match self.poll() {
                Some(v) if v.get("id").is_some() => {
                    return if v["ok"] == true {
                        Ok(v["result"].clone())
                    } else {
                        Err(v["error"].as_str().expect("error").to_string())
                    };
                }
                Some(event) => self.events.push(event),
                None => {}
            }
        }
    }

    /// Collects events until `done` or the time is up; returns whether `done` became true.
    fn collect_until(&mut self, limit: Duration, done: impl Fn(&[Value]) -> bool) -> bool {
        let deadline = Instant::now() + limit;
        while !done(&self.events) {
            if Instant::now() >= deadline {
                return false;
            }
            if let Some(v) = self.poll() {
                self.events.push(v);
            }
        }
        true
    }

    fn listen(&mut self, time: Duration) {
        self.collect_until(time, |_| false);
    }

    fn enable(&mut self, module: &str, freq_hz: u64) -> Result<Value, String> {
        self.rpc(
            "decoders.activate",
            json!({ "module": module, "freqHz": freq_hz }),
        )
    }

    fn disable(&mut self, module: &str) {
        self.rpc(
            "decoders.setEnabled",
            json!({ "instance": module, "enabled": false }),
        )
        .expect("disable");
    }

    fn decoder(&mut self, id: &str) -> Value {
        let list = self.rpc("decoders.list", Value::Null).expect("list");
        list["decoders"]
            .as_array()
            .expect("decoders")
            .iter()
            .find(|d| d["instance"] == id)
            .expect("decoder")
            .clone()
    }
}

fn frames<'a>(events: &'a [Value], decoder: &str) -> Vec<&'a Value> {
    events
        .iter()
        .filter(|e| e["event"] == "decoder.frame" && e["data"]["decoder"] == decoder)
        .map(|e| &e["data"])
        .collect()
}

fn disabled_reason<'a>(events: &'a [Value], decoder: &str) -> Option<&'a str> {
    events
        .iter()
        .find(|e| e["event"] == "decoder.status" && e["data"]["decoder"] == decoder)
        .and_then(|e| e["data"]["reason"].as_str())
}

/// Dire Wolf's APRS packets and three POCSAG pages, repeating, on two channels.
fn two_stations() -> Radio {
    let fs = f64::from(RATE);
    let (aprs, aprs_rate) = fixture("aprs_gen_packets.wav");
    let (pocsag, pocsag_rate) = fixture("pocsag.wav");
    let aprs = fm(&stretch(&aprs, aprs_rate, fs), fs, 3_500.0);
    let pocsag = fm(&stretch(&pocsag, pocsag_rate, fs), fs, 4_500.0);
    let seconds = aprs.len().max(pocsag.len()) as f64 / fs + 0.5;
    Radio::start(vec![(APRS_HZ, aprs), (POCSAG_HZ, pocsag)], seconds, false)
}

#[test]
#[allow(clippy::too_many_lines)] // one server, one story: each step starts where the last ended
fn two_decoders_reach_every_client_until_disabled_retuned_away_or_stopped() {
    let radio = two_stations();
    let server = Server::start(&radio, CENTER_HZ);

    // This client asks for far more than it reads (nothing) and must not matter to anybody.
    let mut stuck = Client::connect(&server);
    stuck
        .tx
        .set_write_timeout(Some(Duration::from_millis(200)))
        .expect("timeout");
    stuck.send(
        1,
        br#"{"id":1,"method":"audio.configure","params":{"enabled":true}}"#,
    );
    for _ in 0..2_000 {
        stuck.send(2, b"SYNC");
    }

    let (mut a, mut b) = (Client::connect(&server), Client::connect(&server));
    let refused = a.enable("aprs", 146_000_000).expect_err("outside");
    assert!(
        refused.contains("outside the captured spectrum"),
        "{refused}"
    );
    let refused = a
        .rpc("decoders.activate", json!({"module": "ais"}))
        .expect_err("ais");
    assert!(refused.contains("AIS"), "{refused}");
    assert_eq!(a.decoder("aprs")["enabled"], false);

    let before = unix_now();
    // The first one takes its frequency from the selected VFO.
    a.rpc("vfo.setOffset", json!({"offset": -25_000.0}))
        .expect("offset");
    let on = a
        .rpc(
            "decoders.setEnabled",
            json!({"instance": "aprs", "enabled": true}),
        )
        .expect("aprs");
    assert_eq!(on["frequencies"], json!([APRS_HZ]));
    a.enable("pocsag", POCSAG_HZ).expect("pocsag");

    let both = |e: &[Value]| frames(e, "aprs").len() >= 3 && frames(e, "pocsag").len() >= 2;
    for client in [&mut a, &mut b] {
        assert!(
            client.collect_until(Duration::from_secs(30), both),
            "{:?}",
            client.events
        );
    }
    let first = frames(&a.events, "aprs")[0];
    assert_eq!(first["freqHz"], APRS_HZ);
    assert!(first.to_string().contains("WB2OSZ"), "{first}");
    assert!(first.get("simulated").is_none());
    let stamp = first["timestampMs"].as_f64().expect("time") / 1_000.0;
    assert!(stamp > before - 1.0 && stamp < unix_now(), "{stamp}");
    assert!(first["timestampUtc"]
        .as_str()
        .is_some_and(|t| t.ends_with('Z')));
    assert!(frames(&b.events, "aprs")
        .iter()
        .any(|f| f["timestampUtc"] == first["timestampUtc"]));
    assert_eq!(frames(&a.events, "pocsag")[0]["freqHz"], POCSAG_HZ);

    let status = a.decoder("aprs");
    assert_eq!(status["enabled"], true);
    assert_eq!(status["frequencies"], json!([APRS_HZ]));
    assert!(status["messageCount"].as_u64() >= Some(3), "{status}");
    assert_eq!(status["droppedBlocks"], 0);
    let state = a.rpc("engine.getState", Value::Null).expect("state");
    assert_eq!(state["live"]["decoderDroppedBlocks"], 0, "{state}");
    assert_eq!(state["live"]["dspDroppedBlocks"], 0, "{state}");

    // At most four at once.
    a.enable("cw", CENTER_HZ).expect("third");
    a.enable("acars", CENTER_HZ).expect("fourth");
    let refused = a.enable("dmr", CENTER_HZ).expect_err("fifth");
    assert!(refused.contains("at most 4"), "{refused}");
    a.disable("cw");
    a.disable("acars");

    // Disabling stops its events and leaves the other running.
    a.disable("aprs");
    a.listen(Duration::from_millis(300));
    a.events.clear();
    a.listen(Duration::from_secs(10));
    assert!(frames(&a.events, "aprs").is_empty(), "{:?}", a.events);
    assert_ne!(frames(&a.events, "pocsag").len(), 0);
    assert_eq!(a.decoder("aprs")["enabled"], false);

    // A retune that keeps APRS in range and leaves POCSAG outside.
    a.enable("aprs", APRS_HZ).expect("again");
    a.events.clear();
    a.rpc("tuner.setFrequency", json!({"freq": 144_700_000.0}))
        .expect("tune");
    let gone =
        |e: &[Value]| disabled_reason(e, "pocsag").is_some() && !frames(e, "aprs").is_empty();
    assert!(
        a.collect_until(Duration::from_secs(20), gone),
        "{:?}",
        a.events
    );
    let reason = disabled_reason(&a.events, "pocsag")
        .expect("reason")
        .to_string();
    assert!(reason.contains("outside the captured spectrum"), "{reason}");
    let pocsag = a.decoder("pocsag");
    assert_eq!(pocsag["enabled"], false);
    assert_eq!(pocsag["lastError"], reason);
    assert_eq!(a.decoder("aprs")["enabled"], true);
    assert!(
        b.collect_until(Duration::from_secs(5), |e| disabled_reason(e, "pocsag")
            .is_some())
    );

    // Nothing stays enabled on a stopped source.
    a.events.clear();
    a.rpc("source.stop", Value::Null).expect("stop");
    assert!(
        a.collect_until(Duration::from_secs(10), |e| disabled_reason(e, "aprs")
            .is_some())
    );
    assert_eq!(a.decoder("aprs")["enabled"], false);
    let refused = a.enable("aprs", APRS_HZ).expect_err("stopped");
    assert!(refused.contains("stopped"), "{refused}");
    drop(stuck);
}

#[test]
fn noise_produces_no_messages() {
    let radio = Radio::start(Vec::new(), 4.0, false);
    let server = Server::start(&radio, 162_000_000);
    let mut c = Client::connect(&server);
    let ais = c
        .rpc("decoders.activate", json!({"module": "ais"}))
        .expect("ais");
    assert_eq!(ais["frequencies"], json!([161_975_000, 162_025_000]));
    c.enable("aprs", 162_000_000).expect("aprs");
    c.enable("pocsag", 162_080_000).expect("pocsag");
    c.listen(Duration::from_secs(10));
    for id in ["ais", "aprs", "pocsag"] {
        assert!(frames(&c.events, id).is_empty(), "{:?}", c.events);
        let status = c.decoder(id);
        assert_eq!(status["enabled"], true);
        assert_eq!(status["messageCount"], 0);
        assert_eq!(status["droppedBlocks"], 0);
    }

    // A dongle that goes away takes its decoders with it, and says why.
    drop(radio);
    assert!(
        c.collect_until(Duration::from_secs(10), |e| ["ais", "aprs", "pocsag"]
            .iter()
            .all(|id| disabled_reason(e, id).is_some()))
    );
    let reason = disabled_reason(&c.events, "aprs").expect("reason");
    assert!(reason.starts_with("source error"), "{reason}");
    assert_eq!(c.decoder("aprs")["enabled"], false);
}

#[test]
fn ft8_decodes_in_utc_slots() {
    let fs = f64::from(RATE);
    let (audio, rate) = fixture("ft8_ft8sim.wav");
    let signal = usb(&audio, rate, fs);
    let radio = Radio::start(vec![(14_074_000, signal)], 15.0, true);
    let server = Server::start(&radio, 14_054_000);
    let mut c = Client::connect(&server);
    c.enable("ft8", 14_074_000).expect("ft8");
    // At worst the rest of this slot, the next one and its decode.
    assert!(
        c.collect_until(Duration::from_secs(45), |e| !frames(e, "ft8").is_empty()),
        "{:?}",
        c.decoder("ft8")
    );
    let event = frames(&c.events, "ft8")[0];
    assert!(event.to_string().contains("CQ EA4URE IN80"), "{event}");
    assert_eq!(event["freqHz"], 14_074_000);
    let ms = event["timestampMs"].as_u64().expect("time");
    assert_eq!(ms % 15_000, 0, "not a slot start: {event}");
}

#[test]
#[allow(clippy::too_many_lines)] // one reception, checked step by step
fn meteor_pictures_reach_every_client_as_simg() {
    const METEOR_HZ: u64 = 137_900_000;
    /// Three channels of two lines, from `SatDump`: see the README of the fixture.
    const PIXELS: &[u8] =
        include_bytes!("../../cq-decoders/tests/fixtures/meteor/n2-4_lines_satdump.grey");
    let radio = Radio::start(vec![(METEOR_HZ, meteor(RATE))], 3.5, false);
    let server = Server::start(&radio, METEOR_HZ - 40_000);
    // This one asks for sound and never reads.
    let mut stuck = Client::connect(&server);
    stuck.send(
        1,
        br#"{"id":1,"method":"audio.configure","params":{"enabled":true}}"#,
    );
    let (mut a, mut b) = (Client::connect(&server), Client::connect(&server));
    a.enable("meteor-lrpt", METEOR_HZ).expect("enable");

    let is_line = |strip: &SimgFrame, n: usize| {
        (0..3).all(|color| {
            let expected = &PIXELS[(color * 2 + n) * lrpt::STRIP_PIXELS..][..lrpt::STRIP_PIXELS];
            strip
                .pixels
                .iter()
                .skip(color)
                .step_by(3)
                .zip(expected)
                .all(|(x, y)| x.abs_diff(*y) <= 1)
        })
    };
    // The recording starts over, and with it the picture. Wait for the third to begin.
    let started = Instant::now();
    let third = |c: &Client| {
        let ends = c.strips.iter().rev().skip(1);
        ends.filter(|s| s.flags == SimgFrame::FLAG_FINAL_TILE)
            .count()
            >= 2
    };
    while !(third(&a) && third(&b)) {
        assert!(started.elapsed() < Duration::from_secs(30), "too few");
        a.listen(Duration::from_millis(50));
        b.listen(Duration::from_millis(50));
    }
    let seconds = started.elapsed().as_secs() as usize;
    for strips in [&a.strips, &b.strips] {
        let shown: Vec<_> = strips
            .iter()
            .map(|s| (s.seq, s.row_index, s.flags))
            .collect();
        assert!(strips
            .iter()
            .all(|s| (s.width, s.row_count, s.channels) == (1568, 8, 3)));
        assert!(
            strips.windows(2).all(|s| s[0].seq + 1 == s[1].seq),
            "{shown:?}"
        );
        let complete = strips.windows(2).filter(|s| {
            is_line(&s[0], 0) && is_line(&s[1], 1) && s[1].row_index == s[0].row_index + 8
        });
        assert!(complete.count() >= 2, "{shown:?}");
        let ends: Vec<_> = strips
            .windows(2)
            .filter(|s| s[0].flags == SimgFrame::FLAG_FINAL_TILE)
            .map(|s| s[1].row_index)
            .collect();
        assert!(ends.len() >= 2, "{shown:?}");
        assert!(ends.iter().all(|&row| row == 0), "{shown:?}");
        assert!(strips
            .windows(2)
            .all(|s| s[1].row_index > s[0].row_index || s[1].flags == 1 || s[0].flags == 1));
    }
    assert!(a.strips.iter().zip(&b.strips).all(|(x, y)| x == y));

    let events = frames(&a.events, "meteor-lrpt").len();
    assert!(
        (5..=seconds + 1).contains(&events),
        "{events} in {seconds} s"
    );
    let status = a.decoder("meteor-lrpt");
    assert_eq!(status["droppedBlocks"], 0, "{status}");

    // Nothing more once it is off.
    a.disable("meteor-lrpt");
    a.listen(Duration::from_millis(300));
    a.strips.clear();
    a.listen(Duration::from_secs(4));
    assert_eq!(a.strips.len(), 0);

    // A client that arrives later asks for the picture and gets the very same strips.
    b.listen(Duration::from_millis(300));
    let mut late = Client::connect(&server);
    let kept = late.rpc("history.picture", Value::Null).expect("picture");
    assert_eq!(kept["picture"]["decoder"], "meteor-lrpt", "{kept}");
    assert_eq!(kept["picture"]["width"], 1568, "{kept}");
    let count = kept["frames"].as_u64().expect("frames") as usize;
    assert!(count >= 1, "{kept}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while late.strips.len() < count {
        assert!(
            Instant::now() < deadline,
            "{} of {count}",
            late.strips.len()
        );
        late.listen(Duration::from_millis(50));
    }
    late.listen(Duration::from_millis(300));
    assert_eq!(late.strips, b.strips[b.strips.len() - count..]);

    // An assistant gets the same picture, as an image with these pixels in their rows.
    let (info, png) = mcp_picture(&server.dir.join("session.json"));
    let height = late
        .strips
        .iter()
        .map(|s| s.row_index + s.row_count)
        .max()
        .expect("strips");
    assert_eq!(info["decoder"], "meteor-lrpt", "{info}");
    assert_eq!(info["width"], 1568, "{info}");
    assert_eq!(info["height"], height, "{info}");
    let mut expected = vec![0u8; 1568 * 3 * height as usize];
    for strip in &late.strips {
        let at = strip.row_index as usize * 1568 * 3;
        expected[at..at + strip.pixels.len()].copy_from_slice(&strip.pixels);
    }
    assert!(png_rgb(&png, 1568) == expected, "the pixels differ");
    drop(stuck);
}

/// Calls `rf_picture` through the real `mcp` binary and returns its text and PNG.
fn mcp_picture(session: &std::path::Path) -> (Value, Vec<u8>) {
    let mut mcp = Command::new(env!("CARGO_BIN_EXE_cq-sentinel"))
        .args(["mcp", "--session"])
        .arg(session)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn mcp");
    let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                       "params": { "name": "rf_picture", "arguments": {} } });
    writeln!(mcp.stdin.take().expect("stdin"), "{call}").expect("write");
    let mut line = String::new();
    BufReader::new(mcp.stdout.take().expect("stdout"))
        .read_line(&mut line)
        .expect("answer");
    let _ = mcp.wait();
    let answer: Value = serde_json::from_str(&line).expect("JSON-RPC");
    let content = &answer["result"]["content"];
    assert_eq!(answer["result"]["isError"], false, "{}", content[0]["text"]);
    assert_eq!(content[1]["mimeType"], "image/png");
    let text = content[0]["text"].as_str().expect("text");
    let mut bits = 0u32;
    let mut held = 0;
    let mut png = Vec::new();
    for c in content[1]["data"].as_str().expect("data").bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => break,
        };
        bits = bits << 6 | u32::from(value);
        held += 6;
        if held >= 8 {
            held -= 8;
            png.push((bits >> held) as u8);
        }
    }
    (serde_json::from_str(text).expect("payload"), png)
}

/// The pixels of an RGB PNG written with stored deflate blocks and no row filter.
fn png_rgb(png: &[u8], width: usize) -> Vec<u8> {
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    // Signature, IHDR (25 bytes), then the IDAT length, tag and zlib header.
    let mut at = 8 + 25 + 8 + 2;
    let mut raw = Vec::new();
    loop {
        let last = png[at] == 1;
        let len = usize::from(u16::from_le_bytes([png[at + 1], png[at + 2]]));
        raw.extend_from_slice(&png[at + 5..at + 5 + len]);
        at += 5 + len;
        if last {
            break;
        }
    }
    raw.chunks(width * 3 + 1)
        .flat_map(|row| row[1..].to_vec())
        .collect()
}

#[test]
fn a_later_client_learns_what_was_heard_and_where_the_receiver_was() {
    let radio = two_stations();
    let server = Server::start(&radio, CENTER_HZ);
    let mut first = Client::connect(&server);
    first.enable("aprs", APRS_HZ).expect("aprs");
    assert!(
        first.collect_until(Duration::from_secs(30), |e| !frames(e, "aprs").is_empty()),
        "no APRS"
    );
    let live = frames(&first.events, "aprs")[0].clone();
    drop(first);

    let mut late = Client::connect(&server);
    // A whole loop of the transmitter, and the end of the silence after it.
    late.listen(Duration::from_secs(8));
    let history = late
        .rpc("history.query", json!({ "limit": 20 }))
        .expect("history");
    assert!(history.get("simulated").is_none(), "{history}");
    let message = history["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|m| m["timestampMs"] == live["timestampMs"])
        .unwrap_or_else(|| panic!("{live} not in {history}"));
    assert_eq!(message["message"], live["message"]);
    assert_eq!(message["payload"], live["payload"]);
    assert_eq!(message["context"]["centerHz"], CENTER_HZ);
    assert_eq!(message["context"]["decoders"], json!(["aprs"]));

    let near = |hz: u64| {
        history["signals"]
            .as_array()
            .expect("signals")
            .iter()
            .filter(|s| s["freqHz"].as_u64().expect("freq").abs_diff(hz) <= 5_000)
            .count()
    };
    // POCSAG is detected although nothing decodes it, and nothing else is on the air.
    assert!(near(APRS_HZ) >= 1 && near(POCSAG_HZ) >= 1, "{history}");
    assert_eq!(
        near(APRS_HZ) + near(POCSAG_HZ),
        history["signalCount"].as_u64().expect("count") as usize,
        "{history}"
    );
    let window = &history["monitored"][0];
    assert!(window["loHz"].as_u64().expect("lo") < APRS_HZ, "{history}");
    assert!(
        window["hiHz"].as_u64().expect("hi") > POCSAG_HZ,
        "{history}"
    );
    assert!(
        history["monitoredSeconds"].as_f64().expect("seconds") > 7.0,
        "{history}"
    );
    assert_eq!(history["monitoredDecoders"][0]["id"], "aprs", "{history}");
}

/// The packet of `rn2483_sf7_cr48_1msps.cs8` at baseband and [`RATE`], followed by silence.
fn lora_packet() -> Iq {
    let raw = include_bytes!("../../cq-decoders/tests/fixtures/lora/rn2483_sf7_cr48_1msps.cs8");
    let base: Iq = raw
        .chunks_exact(2)
        .enumerate()
        .map(|(k, p)| {
            let [re, im] = [p[0], p[1]].map(|b| f64::from(i8::from_le_bytes([b])) / 128.0);
            // Recorded 100 kHz above the capture centre, at 1 MS/s.
            let (s, c) = (-std::f64::consts::TAU * 0.1 * k as f64).sin_cos();
            (re * c - im * s, re * s + im * c)
        })
        .collect();
    let step = 1_000_000.0 / f64::from(RATE);
    let samples = (base.len() as f64 / step) as usize - 1;
    let mut out: Iq = (0..samples)
        .map(|n| {
            let at = n as f64 * step;
            // Averaging four input samples keeps what folds back into the channel small.
            (0..4).fold((0.0, 0.0), |(i, q), j| {
                let t = at + f64::from(j);
                let (k, frac) = (t as usize, t.fract());
                let [a, b] = [k, k + 1].map(|k| base.get(k).copied().unwrap_or_default());
                (
                    i + 0.25 * (a.0 + (b.0 - a.0) * frac),
                    q + 0.25 * (a.1 + (b.1 - a.1) * frac),
                )
            })
        })
        .collect();
    out.extend(std::iter::repeat_n((0.0, 0.0), RATE as usize / 2));
    out
}

#[test]
fn lora_decoder_takes_the_sync_word_from_the_client() {
    const LORA_HZ: u64 = 868_100_000;
    let packet = lora_packet();
    let seconds = packet.len() as f64 / f64::from(RATE);
    let radio = Radio::start(vec![(LORA_HZ, packet)], seconds, false);
    let server = Server::start(&radio, LORA_HZ);
    let mut c = Client::connect(&server);
    let heard = |events: &[Value]| {
        events
            .iter()
            .any(|e| e["event"] == "decoder.frame" && e.to_string().contains("DEADBEEF"))
    };

    c.enable("lora", LORA_HZ).expect("lora");
    assert!(
        !c.collect_until(Duration::from_secs(4), heard),
        "private sync word by default"
    );

    let with = |module: &str, sync: &str| json!({ "instance": module, "enabled": true, "freqHz": LORA_HZ, "syncWord": sync });
    let refused = c
        .rpc("decoders.setEnabled", with("lora", "34"))
        .expect_err("format");
    assert!(refused.contains("sync word"), "{refused}");
    let refused = c
        .rpc("decoders.setEnabled", with("cw", "0x34"))
        .expect_err("cw");
    assert!(refused.contains("no sync word"), "{refused}");

    c.rpc("decoders.setEnabled", with("lora", "0x34"))
        .expect("public sync word");
    assert!(
        c.collect_until(Duration::from_secs(10), heard),
        "{:?}",
        c.events
    );
}

#[test]
fn lora_spreading_factor_and_bandwidth_are_chosen_by_the_client() {
    const LORA_HZ: u64 = 869_525_000;
    let dir = std::env::temp_dir().join(format!("cq-lora-sigmf-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    // A real packet, see the fixture's README, then silence; `serve` loops it.
    let capture =
        include_bytes!("../../cq-decoders/tests/fixtures/lora/meshtastic_sf11_bw250_250ksps.cs8");
    let mut cu8: Vec<u8> = capture.iter().map(|b| b.wrapping_add(128)).collect();
    cu8.resize(cu8.len() + 250_000, 128);
    std::fs::write(dir.join("lora.sigmf-data"), cu8).expect("data");
    let meta = json!({
        "global": { "core:datatype": "cu8", "core:sample_rate": 250_000, "core:version": "1.0.0" },
        "captures": [{ "core:sample_start": 0, "core:frequency": LORA_HZ }],
        "annotations": [],
    });
    let path = dir.join("lora.sigmf-meta");
    std::fs::write(&path, meta.to_string()).expect("meta");
    let device = format!("sigmf://{}", path.display());
    let server = Server::spawn("lora-sigmf", &["--device", &device, "--loop"]);
    let mut c = Client::connect(&server);
    let heard = |events: &[Value]| !frames(events, "lora").is_empty();
    let with = |module: &str, extra: Value| {
        let mut params = json!({ "instance": module, "enabled": true });
        for (key, value) in extra.as_object().expect("object") {
            params[key] = value.clone();
        }
        params
    };

    c.rpc(
        "decoders.setEnabled",
        with("lora", json!({ "freqHz": LORA_HZ, "syncWord": "0x2B" })),
    )
    .expect("lora");
    let lora = c.decoder("lora");
    assert_eq!(lora["spreadingFactor"], 7, "{lora}");
    assert_eq!(lora["bandwidthHz"], 125_000, "{lora}");
    assert!(
        !c.collect_until(Duration::from_secs(4), heard),
        "SF7/125 kHz by default"
    );

    for (module, params, why) in [
        ("lora", json!({ "spreadingFactor": 13 }), "spreading factor"),
        ("lora", json!({ "bandwidthHz": 1 }), "bandwidth"),
        (
            "cw",
            json!({ "spreadingFactor": 11 }),
            "no spreading factor",
        ),
    ] {
        let refused = c
            .rpc("decoders.setEnabled", with(module, params))
            .expect_err(why);
        assert!(refused.contains(why), "{refused}");
    }

    // Neither the frequency nor the sync word is named again: both are kept.
    c.rpc(
        "decoders.setEnabled",
        with(
            "lora",
            json!({ "spreadingFactor": 11, "bandwidthHz": 250_000 }),
        ),
    )
    .expect("SF11/250 kHz");
    assert!(
        c.collect_until(Duration::from_secs(10), heard),
        "{:?}",
        c.events
    );
    let frame = frames(&c.events, "lora")[0];
    assert_eq!(frame["payload"]["crc_valid"], true, "{frame}");
    assert_eq!(frame["payload"]["sf"], 11, "{frame}");

    // The choice outlives the run, so that switching activity does not lose it.
    c.disable("lora");
    c.enable("lora", LORA_HZ).expect("lora again");
    let lora = c.decoder("lora");
    assert_eq!(lora["spreadingFactor"], 11, "{lora}");
    assert_eq!(lora["bandwidthHz"], 250_000, "{lora}");
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}
