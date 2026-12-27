//! Who can reach a running `cq-sentinel serve`: the real binary, `--device sim`, raw sockets.

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use serde_json::Value;

const TOKEN: &str = "test-token-0123456789abcdef";

fn scratch() -> PathBuf {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "cq-serve-access-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn command(args: &[&str], token: Option<&str>, dir: &std::path::Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cq-sentinel"));
    cmd.args(["serve", "--device", "sim", "--port", "0", "--json"])
        .args(["--rigctl-port", "0", "--session"])
        .arg(dir.join("session.json"))
        .args(args)
        .env("CQ_SENTINEL_DATA_DIR", dir.join("data"))
        .env_remove("CQ_SERVE_TOKEN")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(token) = token {
        cmd.env("CQ_SERVE_TOKEN", token);
    }
    cmd
}

struct Server {
    child: Child,
    ready: String,
    ws_port: u16,
    rigctl_port: u16,
    dir: PathBuf,
}

impl Server {
    fn start(args: &[&str], token: Option<&str>) -> Self {
        let dir = scratch();
        let mut child = command(args, token, &dir).spawn().expect("spawn serve");
        let mut ready = String::new();
        BufReader::new(child.stdout.take().expect("stdout"))
            .read_line(&mut ready)
            .expect("ready line");
        let json: Value = serde_json::from_str(&ready).expect("ready json");
        let port = |key: &str| json[key].as_u64().unwrap_or(0) as u16;
        Self {
            ws_port: port("wsPort"),
            rigctl_port: port("rigctlPort"),
            child,
            ready,
            dir,
        }
    }

    /// Send an upgrade with these extra header lines; returns the socket and the response head.
    fn upgrade(&self, headers: &[&str]) -> (BufReader<TcpStream>, String) {
        let mut socket = TcpStream::connect(("127.0.0.1", self.ws_port)).expect("connect");
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        let mut request = "GET / HTTP/1.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n"
            .to_string();
        if !headers.iter().any(|h| h.starts_with("Host:")) {
            let _ = write!(request, "Host: 127.0.0.1:{}\r\n", self.ws_port);
        }
        for header in headers {
            request.push_str(header);
            request.push_str("\r\n");
        }
        request.push_str("\r\n");
        socket.write_all(request.as_bytes()).expect("upgrade");
        let mut reader = BufReader::new(socket);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            assert!(reader.read_line(&mut head).expect("header") > 0, "{head}");
        }
        (reader, head)
    }

    fn status(&self, headers: &[&str]) -> u16 {
        let (_, head) = self.upgrade(headers);
        head.split(' ')
            .nth(1)
            .expect("status")
            .parse()
            .expect("u16")
    }

    /// Stop the server and return everything it wrote to stderr.
    fn stop(mut self) -> String {
        let _ = self.child.kill();
        let mut log = String::new();
        self.child
            .stderr
            .take()
            .expect("stderr")
            .read_to_string(&mut log)
            .expect("log");
        log
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Ask for the engine state over an accepted socket, to show that it really is served.
fn get_state(reader: &mut BufReader<TcpStream>) -> Value {
    let payload = br#"{"id":1,"method":"engine.getState"}"#;
    let mut frame = vec![0x81, 0x80 | payload.len() as u8, 0, 0, 0, 0];
    frame.extend_from_slice(payload);
    reader.get_mut().write_all(&frame).expect("send");
    let mut head = [0u8; 2];
    reader.read_exact(&mut head).expect("frame head");
    let len = match head[1] {
        126 => {
            let mut ext = [0u8; 2];
            reader.read_exact(&mut ext).expect("length");
            usize::from(u16::from_be_bytes(ext))
        }
        short => usize::from(short),
    };
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).expect("body");
    serde_json::from_slice(&body).expect("json reply")
}

#[test]
fn origins_are_allowed_or_refused_with_one_log_line() {
    let server = Server::start(&["--allow-origin", "https://studio.example"], None);
    let (mut native, head) = server.upgrade(&[]);
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    assert!(get_state(&mut native)["result"].is_object());
    for origin in [
        "http://localhost:1420",
        "http://127.0.0.1:4173",
        "tauri://localhost",
        "http://tauri.localhost",
        "https://studio.example",
    ] {
        assert_eq!(
            server.status(&[&format!("Origin: {origin}")]),
            101,
            "{origin}"
        );
    }
    assert_eq!(server.status(&["Origin: https://evil.example"]), 403);
    assert_eq!(server.status(&["Origin: null"]), 403);
    let log = server.stop();
    let refusals: Vec<&str> = log.lines().filter(|l| l.contains("refused")).collect();
    assert_eq!(refusals.len(), 2, "{log}");
    assert!(refusals[0].contains("https://evil.example"), "{log}");
}

#[test]
fn a_foreign_host_name_is_refused_unless_allowed() {
    // What a DNS name rebound to 127.0.0.1 sends, and what our reverse proxy sends.
    const PROXY: &str = "Host: radio.tailnet.example:5259";
    let server = Server::start(&[], None);
    assert_eq!(server.status(&[PROXY]), 403);
    assert_eq!(server.status(&["Host: localhost:5259"]), 101);

    let server = Server::start(&["--allow-host", "radio.tailnet.example"], None);
    assert_eq!(server.status(&[PROXY]), 101);
    assert_eq!(server.status(&["Host: evil.example:5259"]), 403);
}

#[test]
fn a_token_is_required_when_set_and_never_shown() {
    // All interfaces: only possible because a token is set.
    let server = Server::start(&["--host", "0.0.0.0"], Some(TOKEN));
    let protocols = |t: &str| format!("Sec-WebSocket-Protocol: cq, cq.token.{t}");
    assert_eq!(server.status(&[]), 401);
    assert_eq!(
        server.status(&[&protocols("wrong-token-0123456789abcdef")]),
        401
    );
    assert_eq!(server.status(&[&protocols(&TOKEN[..TOKEN.len() - 1])]), 401);
    assert_eq!(server.status(&["Authorization: Bearer nope"]), 401);
    // A token does not excuse a foreign page.
    assert_eq!(
        server.status(&["Origin: https://evil.example", &protocols(TOKEN)]),
        403
    );
    // With a token, the name the client used does not matter.
    let bearer = format!("Authorization: Bearer {TOKEN}");
    assert_eq!(server.status(&["Host: shack.example", &bearer]), 101);

    let (mut client, head) = server.upgrade(&["Origin: http://localhost", &protocols(TOKEN)]);
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    assert!(head.contains("Sec-WebSocket-Protocol: cq\r\n"), "{head}");
    assert!(!head.contains(TOKEN), "{head}");
    assert!(get_state(&mut client)["result"].is_object());

    let session = std::fs::read_to_string(server.dir.join("session.json")).expect("session");
    assert!(!session.contains(TOKEN));
    assert!(!server.ready.contains(TOKEN));
    let log = server.stop();
    assert!(
        log.contains("missing token") && log.contains("wrong token"),
        "{log}"
    );
    assert!(
        !log.contains(TOKEN) && !log.contains("wrong-token"),
        "{log}"
    );
}

/// Run a `serve` that must not start, and return its output.
fn refused_start(args: &[&str], token: Option<&str>) -> Output {
    let dir = scratch();
    let mut child = command(args, token, &dir).spawn().expect("spawn serve");
    for _ in 0..500 {
        if child.try_wait().expect("wait").is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // A server that did start would still be running; kill it so that the test can fail.
    let _ = child.kill();
    let out = child.wait_with_output().expect("output");
    assert!(!dir.join("session.json").exists(), "it started");
    let _ = std::fs::remove_dir_all(dir);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    out
}

#[test]
fn unsafe_configurations_do_not_start() {
    let says = |out: Output, what: &str| {
        let text = String::from_utf8_lossy(&out.stdout).into_owned()
            + &String::from_utf8_lossy(&out.stderr);
        assert!(text.contains(what), "{text}");
        text
    };
    says(
        refused_start(&["--host", "0.0.0.0"], None),
        "CQ_SERVE_TOKEN",
    );
    says(
        refused_start(&["--host", "0.0.0.0"], Some("")),
        "CQ_SERVE_TOKEN",
    );
    let short = says(refused_start(&[], Some("hunter2")), "at least 16");
    assert!(!short.contains("hunter2"), "{short}");
    says(
        refused_start(&["--rigctl-host", "0.0.0.0"], Some(TOKEN)),
        "rigctl has no authentication",
    );
    says(
        refused_start(&["--allow-origin", "*"], None),
        "not an origin",
    );
}

#[test]
fn a_web_page_cannot_post_rigctl_commands() {
    let server = Server::start(&[], None);
    let rigctl = |request: &str| {
        let mut socket = TcpStream::connect(("127.0.0.1", server.rigctl_port)).expect("rigctl");
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        socket.write_all(request.as_bytes()).expect("send");
        socket.shutdown(std::net::Shutdown::Write).expect("eof");
        let mut reply = String::new();
        // A reset after hanging up with unread input is as good as an end of file.
        let _ = socket.read_to_string(&mut reply);
        reply
    };
    let before = rigctl("f\n");
    assert_eq!(
        rigctl("POST / HTTP/1.1\r\nContent-Type: text/plain\r\n\r\nF 101000000\n"),
        ""
    );
    assert_eq!(rigctl("f\n"), before);
}
