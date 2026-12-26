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

use common::{cu8, fixture, fm, shift, stretch, usb, Iq};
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
                .write_all(b"RTL0\0\0\0\x05\0\0\0\x1d")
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
        let dir = std::env::temp_dir().join(format!(
            "cq-serve-dec-{}-{}",
            std::process::id(),
            radio.port
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let mut child = Command::new(env!("CARGO_BIN_EXE_cq-sentinel"))
            .args(["serve", "--port", "0", "--rigctl-port", "0", "--json"])
            .args(["--freq", &center_hz.to_string()])
            .args(["--rate", &RATE.to_string(), "--device"])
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

/// A WebSocket client that keeps every event it receives.
struct Client {
    tx: TcpStream,
    rx: BufReader<TcpStream>,
    events: Vec<Value>,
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
    let refused = a.enable("meteor-lrpt", APRS_HZ).expect_err("meteor");
    assert!(refused.contains("does not work"), "{refused}");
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
