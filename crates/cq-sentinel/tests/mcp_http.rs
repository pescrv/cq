//! `cq-sentinel mcp --http`: the real binary and raw sockets.

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const TOKEN: &str = "test-token-0123456789abcdef";
const AUTH: &str = "Authorization: Bearer test-token-0123456789abcdef";
const JSON_TYPE: &str = "Content-Type: application/json";

fn command(args: &[&str], token: Option<&str>) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cq-sentinel"));
    cmd.arg("mcp")
        .args(args)
        .env_remove("CQ_SERVE_TOKEN")
        .env_remove("CQ_MCP_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(token) = token {
        cmd.env("CQ_MCP_TOKEN", token);
    }
    cmd
}

struct Server {
    child: Child,
    stderr: BufReader<ChildStderr>,
    addr: SocketAddr,
    log: String,
}

impl Server {
    fn start(args: &[&str]) -> Self {
        let mut all = vec!["--device", "sim", "--http", "127.0.0.1:0"];
        all.extend_from_slice(args);
        let mut child = command(&all, Some(TOKEN)).spawn().expect("spawn mcp");
        let mut stderr = BufReader::new(child.stderr.take().expect("stderr"));
        let mut log = String::new();
        let addr = loop {
            let from = log.len();
            assert!(stderr.read_line(&mut log).expect("log") > 0, "{log}");
            if let Some((_, url)) = log[from..].split_once("http://") {
                let addr = url.trim().strip_suffix("/mcp").expect("endpoint");
                break addr.parse().expect("address");
            }
        };
        Self {
            child,
            stderr,
            addr,
            log,
        }
    }

    fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect(self.addr).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .expect("timeout");
        stream
    }

    /// One request with these header lines. `Host` and `Content-Length` are added unless given.
    fn send(&self, request_line: &str, headers: &[&str], body: &[u8]) -> Reply {
        let mut head = format!("{request_line} HTTP/1.1\r\n");
        let has = |name: &str| headers.iter().any(|h| h.starts_with(name));
        if !has("Host:") {
            let _ = write!(head, "Host: {}\r\n", self.addr);
        }
        if !has("Content-Length:") && !has("Transfer-Encoding:") {
            let _ = write!(head, "Content-Length: {}\r\n", body.len());
        }
        for header in headers {
            let _ = write!(head, "{header}\r\n");
        }
        head.push_str("\r\n");
        let mut stream = self.connect();
        stream.write_all(head.as_bytes()).expect("head");
        // A refusal may arrive while the body is still being sent.
        let _ = stream.write_all(body);
        read_reply(&mut stream)
    }

    fn post(&self, headers: &[&str], message: &Value) -> Reply {
        let mut all = vec![AUTH, JSON_TYPE];
        all.extend_from_slice(headers);
        self.send("POST /mcp", &all, message.to_string().as_bytes())
    }

    /// Stop the server and return everything it wrote to stderr and stdout.
    fn stop(mut self) -> String {
        let _ = self.child.kill();
        self.stderr.read_to_string(&mut self.log).expect("log");
        self.child
            .stdout
            .take()
            .expect("stdout")
            .read_to_string(&mut self.log)
            .expect("stdout");
        std::mem::take(&mut self.log)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Reply {
    status: u16,
    head: String,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("{e}: {}", self.head))
    }
}

fn read_reply(stream: &mut TcpStream) -> Reply {
    let mut raw = String::new();
    stream.read_to_string(&mut raw).expect("response");
    let (head, body) = raw.split_once("\r\n\r\n").expect("head");
    Reply {
        status: head
            .split(' ')
            .nth(1)
            .expect("status")
            .parse()
            .expect("u16"),
        head: head.to_string(),
        body: body.to_string(),
    }
}

fn request(id: u64, method: &str, params: &Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

fn tune(id: u64) -> Value {
    request(
        id,
        "tools/call",
        &json!({ "name": "rf_tune", "arguments": { "freqHz": 145_500_000 } }),
    )
}

fn tool_payload(reply: &Value) -> Value {
    let text = reply["result"]["content"][0]["text"]
        .as_str()
        .expect("text");
    serde_json::from_str(text).expect("payload")
}

#[test]
fn handshake_tools_list_and_a_tool_call() {
    let server = Server::start(&[]);
    let accept = "Accept: application/json, text/event-stream";
    let init = server.post(
        &[accept],
        &request(1, "initialize", &json!({ "protocolVersion": "2025-06-18" })),
    );
    assert_eq!(init.status, 200, "{}", init.head);
    assert!(init.head.contains("Content-Type: application/json"));
    let init = init.json();
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["safetyMode"], "rx_only");
    assert_eq!(init["result"]["serverInfo"]["simulated"], true);

    let version = "MCP-Protocol-Version: 2025-06-18";
    let note = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    let ack = server.post(&[accept, version], &note);
    assert_eq!((ack.status, ack.body.as_str()), (202, ""));

    let list = server
        .post(&[accept, version], &request(2, "tools/list", &json!({})))
        .json();
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(
        names.contains(&"rf_tune") && names.contains(&"rf_tx_loopback"),
        "{names:?}"
    );

    // The effect of one call shows in the next one, on another connection.
    let tuned = server.post(&[accept, version], &tune(3)).json();
    assert_eq!(tuned["id"], 3);
    assert_eq!(tuned["result"]["isError"], false, "{tuned}");
    let status = server
        .post(
            &[accept, version],
            &request(
                4,
                "tools/call",
                &json!({ "name": "rf_status_and_hardware" }),
            ),
        )
        .json();
    let status = tool_payload(&status).to_string();
    assert!(status.contains("145500000"), "{status}");

    let tx = server
        .post(
            &[accept, version],
            &request(
                5,
                "tools/call",
                &json!({ "name": "rf_tx_loopback", "arguments": { "action": "arm" } }),
            ),
        )
        .json();
    assert_eq!(tx["result"]["isError"], true);
    assert_eq!(tool_payload(&tx)["realRfTxAllowed"], false);

    let old = server.post(
        &["MCP-Protocol-Version: 1999-01-01"],
        &request(6, "tools/list", &json!({})),
    );
    assert_eq!(old.status, 400);
}

#[test]
fn stateless_revision() {
    let server = Server::start(&[]);
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    let version = "MCP-Protocol-Version: 2026-07-28";

    let discover = server.post(
        &[version, "Mcp-Method: server/discover"],
        &request(1, "server/discover", &json!({ "_meta": meta })),
    );
    assert_eq!(discover.status, 200, "{}", discover.body);
    let discover = discover.json();
    assert_eq!(
        discover["result"]["supportedVersions"],
        json!(["2026-07-28"])
    );
    assert_eq!(discover["result"]["resultType"], "complete");

    let list = server
        .post(
            &[version, "Mcp-Method: tools/list"],
            &request(2, "tools/list", &json!({ "_meta": meta })),
        )
        .json();
    assert_eq!(list["result"]["cacheScope"], "private");
    assert!(list["result"]["tools"].as_array().expect("tools").len() > 5);

    let call = request(
        3,
        "tools/call",
        &json!({ "_meta": meta, "name": "rf_tune", "arguments": { "freqHz": 145_500_000 } }),
    );
    let ok = server.post(
        &[version, "Mcp-Method: tools/call", "Mcp-Name: rf_tune"],
        &call,
    );
    assert_eq!(ok.status, 200, "{}", ok.body);
    assert_eq!(ok.json()["result"]["isError"], false);
    assert_eq!(ok.json()["result"]["resultType"], "complete");

    for headers in [
        &[version, "Mcp-Method: tools/call"][..],
        &[version, "Mcp-Method: tools/call", "Mcp-Name: rf_listen"],
        &[version, "Mcp-Method: tools/list", "Mcp-Name: rf_tune"],
        &["Mcp-Method: tools/call", "Mcp-Name: rf_tune"],
    ] {
        let bad = server.post(headers, &call);
        assert_eq!(bad.status, 400, "{headers:?}");
        assert_eq!(bad.json()["error"]["code"], -32020, "{headers:?}");
    }

    let future = json!({
        "io.modelcontextprotocol/protocolVersion": "2099-01-01",
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    let bad = server.post(
        &["MCP-Protocol-Version: 2099-01-01", "Mcp-Method: tools/list"],
        &request(4, "tools/list", &json!({ "_meta": future })),
    );
    assert_eq!(bad.status, 400);
    assert_eq!(bad.json()["error"]["code"], -32022);

    let gone = server.post(
        &[version, "Mcp-Method: initialize"],
        &request(5, "initialize", &json!({ "_meta": meta })),
    );
    assert_eq!(gone.status, 404);
    assert_eq!(gone.json()["error"]["code"], -32601);
}

#[test]
fn refusals_happen_before_the_message_is_acted_on() {
    let server = Server::start(&["--allow-host", "cq.example"]);
    let port = server.addr.port();
    let body = tune(1).to_string();
    let status = |headers: &[&str]| server.send("POST /mcp", headers, body.as_bytes()).status;

    assert_eq!(status(&[JSON_TYPE]), 401);
    for wrong in [
        "Authorization: Bearer test-token-0123456789abcdeX",
        "Authorization: Bearer test-token",
        "Authorization: Basic test-token-0123456789abcdef",
        "Authorization: test-token-0123456789abcdef",
    ] {
        assert_eq!(status(&[JSON_TYPE, wrong]), 401, "{wrong}");
    }
    assert_eq!(status(&[JSON_TYPE, AUTH, AUTH]), 401);

    // A rebound DNS name, even with the right token.
    let rebound = format!("Host: evil.example:{port}");
    assert_eq!(status(&[JSON_TYPE, AUTH, &rebound]), 403);
    let ours = format!("Host: {}", server.addr);
    assert_eq!(status(&[JSON_TYPE, AUTH, &ours, &rebound]), 403);
    for origin in [
        "Origin: https://evil.example",
        "Origin: http://localhost.evil.example",
        "Origin: null",
    ] {
        assert_eq!(status(&[JSON_TYPE, AUTH, origin]), 403, "{origin}");
    }

    // Declared too large: refused from the header, without waiting for the body.
    let huge = server.send(
        "POST /mcp",
        &[AUTH, JSON_TYPE, "Content-Length: 99999999999999999999999"],
        b"",
    );
    assert_eq!(huge.status, 413);
    // Really too large: the answer still reaches a client that sends it all.
    let big = vec![b' '; 1024 * 1024 + 1];
    assert_eq!(
        server.send("POST /mcp", &[AUTH, JSON_TYPE], &big).status,
        413
    );
    let chunked = [AUTH, JSON_TYPE, "Transfer-Encoding: chunked"];
    assert_eq!(status(&chunked), 411);
    let oversize = format!("X-Long: {}", "a".repeat(9000));
    assert_eq!(status(&[AUTH, JSON_TYPE, &oversize]), 400);
    let many: Vec<String> = (0..80).map(|i| format!("X-{i}: 1")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    assert_eq!(status(&many), 431);
    assert_eq!(status(&[AUTH, "Content-Type: text/plain"]), 415);
    for method in ["GET /mcp", "DELETE /mcp", "OPTIONS /mcp"] {
        assert_eq!(server.send(method, &[AUTH], b"").status, 405, "{method}");
    }
    assert_eq!(server.send("POST /", &[AUTH, JSON_TYPE], b"{}").status, 404);
    assert_eq!(server.send("GET /mcp", &[], b"").status, 401);

    // None of the refused `rf_tune` calls reached the tools.
    let now = server
        .post(
            &[],
            &request(
                2,
                "tools/call",
                &json!({ "name": "rf_status_and_hardware" }),
            ),
        )
        .json();
    assert!(!tool_payload(&now).to_string().contains("145500000"));

    // Allowed: the proxy's name, a loopback page.
    assert_eq!(status(&[JSON_TYPE, AUTH, "Host: cq.example"]), 200);
    assert_eq!(
        status(&[JSON_TYPE, AUTH, "Origin: http://localhost:3000"]),
        200
    );

    let log = server.stop();
    assert!(log.contains("refused: wrong token"), "{log}");
    assert!(!log.contains("test-token"), "{log}");
}

#[test]
fn slow_requests_are_dropped_and_connections_are_bounded() {
    let server = Server::start(&[]);
    let started = Instant::now();
    // Sixteen clients that never finish their request.
    let mut idle: Vec<TcpStream> = (0..16)
        .map(|_| {
            let mut stream = server.connect();
            stream
                .write_all(b"POST /mcp HTTP/1.1\r\n")
                .expect("partial");
            stream
        })
        .collect();
    let extra = read_reply(&mut server.connect());
    assert_eq!(extra.status, 503);

    // They are closed at the deadline, and the places are free again.
    let mut rest = Vec::new();
    for stream in &mut idle {
        stream
            .read_to_end(&mut rest)
            .expect("closed, not timed out");
    }
    assert_eq!(rest, [] as [u8; 0]);
    let waited = started.elapsed();
    assert!(
        (Duration::from_secs(9)..Duration::from_secs(19)).contains(&waited),
        "{waited:?}"
    );
    std::thread::sleep(Duration::from_millis(200));
    let after = server.post(&[], &request(1, "ping", &json!({})));
    assert_eq!(after.status, 200);
}

#[test]
fn off_by_default_loopback_by_default_and_a_token_is_mandatory() {
    for token in [None, Some(""), Some("short")] {
        let out = command(&["--device", "sim", "--http", "127.0.0.1:0"], token)
            .output()
            .expect("run");
        assert!(!out.status.success(), "{token:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("CQ_MCP_TOKEN"), "{err}");
        assert!(!err.contains("short"), "{err}");
    }
    // The daemon's token does not stand in.
    let out = command(&["--device", "sim", "--http", "127.0.0.1:0"], None)
        .env("CQ_SERVE_TOKEN", TOKEN)
        .output()
        .expect("run");
    assert!(!out.status.success());
    // Without --http the binary is the stdio server and ends with its input.
    let out = command(&["--device", "sim"], Some(TOKEN))
        .output()
        .expect("run");
    assert!(out.status.success());
    assert_eq!(out.stderr, [] as [u8; 0]);
    let out = command(&["--allow-host", "a.example"], Some(TOKEN))
        .output()
        .expect("run");
    assert!(!out.status.success());

    // A bare --http binds 127.0.0.1. The port may be taken, which also names the address.
    let mut child = command(&["--device", "sim", "--http"], Some(TOKEN))
        .spawn()
        .expect("spawn");
    let mut line = String::new();
    BufReader::new(child.stderr.take().expect("stderr"))
        .read_line(&mut line)
        .expect("log");
    let _ = child.kill();
    let _ = child.wait();
    assert!(line.contains("127.0.0.1:5260"), "{line}");
}
