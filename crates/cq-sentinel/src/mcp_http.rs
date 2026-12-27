//! `cq-sentinel mcp --http`: the MCP Streamable HTTP transport over the same [`McpServer`] as
//! stdio, so the tools and TX safety are identical.
//!
//! One endpoint, `/mcp`, serving both generations of the protocol:
//!
//! * `2025-03-26` to `2025-11-25`: `initialize` handshake. No sessions and no SSE stream, so
//!   `GET` and `DELETE` answer 405.
//! * `2026-07-28`: stateless, with the request headers checked against the body.
//!
//! The listener is plain HTTP and off unless asked for. Every request needs a `Host` that names
//! this machine (or `--allow-host`), an allowed `Origin` if it sends one, and the bearer token
//! from `CQ_MCP_TOKEN`; all three are checked before the body is read. One request per
//! connection, with a bounded size, a deadline and a bounded number of connections.

use std::io::{self, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use cq_protocol::UI_PANEL_URI;
use serde_json::{json, Value};

use crate::access::{self, AccessPolicy};
use crate::mcp::{open_server, server_capabilities, McpOptions, McpServer};
use crate::ws::read_bounded_line;

/// Environment variable holding the token. There is deliberately no command-line option, and
/// it is not `CQ_SERVE_TOKEN`: whoever talks MCP does not get the daemon's own token.
const TOKEN_ENV_VAR: &str = "CQ_MCP_TOKEN";

pub const DEFAULT_ADDR: &str = "127.0.0.1:5260";

const ENDPOINT: &str = "/mcp";

/// Revisions with the `initialize` handshake that define this transport.
const HANDSHAKE_VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];
/// The stateless revision.
const STATELESS_VERSION: &str = "2026-07-28";

const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

const MAX_LINE_BYTES: usize = 8 * 1024;
const MAX_HEADERS: usize = 64;
const MAX_BODY_BYTES: usize = 1024 * 1024;
const MAX_CONNECTIONS: usize = 16;
/// For a whole request, so that trickling bytes does not hold a connection.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// How much of a refused request is read so that the answer is not lost to a TCP reset.
const MAX_DRAIN_BYTES: usize = 2 * MAX_BODY_BYTES;
const DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

/// Listen on `addr` and serve until killed.
pub fn run(
    options: McpOptions,
    addr: &str,
    allow_origins: &[String],
    allow_hosts: &[String],
) -> ExitCode {
    match listen(options, addr, allow_origins, allow_hosts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            log(&err);
            ExitCode::FAILURE
        }
    }
}

/// `eprintln!` panics when stderr is closed; a server should not.
fn log(message: &str) {
    let _ = writeln!(io::stderr(), "cq-sentinel mcp: {message}");
}

struct State {
    policy: AccessPolicy,
    /// Tool calls run one at a time, as over stdio.
    server: Mutex<McpServer>,
    connections: AtomicUsize,
}

/// One of the `MAX_CONNECTIONS` places, freed on drop.
struct Slot(Arc<State>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.connections.fetch_sub(1, Ordering::SeqCst);
    }
}

fn listen(
    options: McpOptions,
    addr: &str,
    allow_origins: &[String],
    allow_hosts: &[String],
) -> Result<(), String> {
    let token = access::token_from_var(TOKEN_ENV_VAR)?.ok_or_else(|| {
        format!(
            "--http needs a token in the {TOKEN_ENV_VAR} environment variable \
             (for example the output of `openssl rand -hex 32`)"
        )
    })?;
    let policy = AccessPolicy::new(Some(token), allow_origins, allow_hosts)?;
    let server = open_server(options)?;
    let listener = TcpListener::bind(addr).map_err(|e| format!("cannot listen on {addr}: {e}"))?;
    let local = listener.local_addr().map_err(|e| e.to_string())?;
    log(&format!("MCP over HTTP on http://{local}{ENDPOINT}"));
    if !local.ip().is_loopback() {
        log(
            "not bound to loopback: the token and the traffic are not encrypted. Use a private \
             network or an HTTPS reverse proxy, and name it with --allow-host",
        );
    }
    let state = Arc::new(State {
        policy,
        server: Mutex::new(server),
        connections: AtomicUsize::new(0),
    });
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            // For example out of file descriptors: do not spin.
            thread::sleep(Duration::from_millis(100));
            continue;
        };
        let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
        if state.connections.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            state.connections.fetch_sub(1, Ordering::SeqCst);
            // The answer fits the send buffer, so the accept loop is not held up.
            let mut stream = stream;
            let _ = write_response(&mut stream, &Response::empty("503 Service Unavailable"));
            continue;
        }
        let slot = Slot(Arc::clone(&state));
        if let Err(err) = thread::Builder::new()
            .name("mcp-http".to_string())
            .spawn(move || serve_connection(stream, &slot.0))
        {
            log(&format!("cannot start a connection thread: {err}"));
        }
    }
    Ok(())
}

/// Reads fail once `deadline` has passed, however slowly or quickly bytes arrive.
struct Deadline {
    stream: TcpStream,
    deadline: Instant,
}

impl Read for Deadline {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(buf)
    }
}

struct Response {
    status: &'static str,
    /// Extra header lines, each ending in CRLF.
    headers: &'static str,
    /// JSON, or empty.
    body: String,
}

impl Response {
    fn empty(status: &'static str) -> Self {
        Self {
            status,
            headers: "",
            body: String::new(),
        }
    }

    fn json(status: &'static str, body: &Value) -> Self {
        Self {
            status,
            headers: "",
            body: body.to_string(),
        }
    }

    fn error(status: &'static str, id: &Value, code: i64, message: &str) -> Self {
        Self::json(
            status,
            &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
        )
    }
}

fn write_response(stream: &mut TcpStream, response: &Response) -> io::Result<()> {
    let content_type = if response.body.is_empty() {
        ""
    } else {
        "Content-Type: application/json\r\n"
    };
    write!(
        stream,
        "HTTP/1.1 {}\r\n{content_type}{}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
        response.status,
        response.headers,
        response.body.len(),
        response.body
    )?;
    stream.flush()
}

fn serve_connection(mut stream: TcpStream, state: &State) {
    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(Deadline {
        stream: read_half,
        deadline: Instant::now() + REQUEST_TIMEOUT,
    });
    let response = match read_request(&mut reader, &mut stream, state) {
        Ok((head, body)) => answer(state, &head, &body),
        Err(Some(refusal)) => refusal,
        // The peer went away or ran out of time: nothing to say.
        Err(None) => return,
    };
    if write_response(&mut stream, &response).is_err() {
        return;
    }
    let _ = stream.shutdown(Shutdown::Write);
    reader.get_mut().deadline = Instant::now() + DRAIN_TIMEOUT;
    let _ = io::copy(&mut reader.take(MAX_DRAIN_BYTES as u64), &mut io::sink());
}

#[derive(Default)]
struct Head {
    method: String,
    path: String,
    hosts: Vec<String>,
    origins: Vec<String>,
    /// May carry a credential: never log it.
    authorization: Vec<String>,
    content_length: Vec<String>,
    content_type: Option<String>,
    transfer_encoding: bool,
    expect_continue: bool,
    protocol_version: Vec<String>,
    mcp_method: Vec<String>,
    mcp_name: Vec<String>,
}

/// `Err(Some)` is the refusal to send; `Err(None)` means there is nobody to answer.
fn read_head(reader: &mut BufReader<Deadline>) -> Result<Head, Option<Response>> {
    let bad = || Some(Response::empty("400 Bad Request"));
    let line = |reader: &mut BufReader<Deadline>| match read_bounded_line(reader, MAX_LINE_BYTES) {
        Ok(line) if line.ends_with('\n') => Ok(line),
        Err(err) if err.kind() == io::ErrorKind::InvalidData => Err(bad()),
        Ok(_) | Err(_) => Err(None),
    };
    let request_line = line(reader)?;
    let mut parts = request_line.split_whitespace();
    let (Some(method), Some(path), Some(version)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(bad());
    };
    if !version.starts_with("HTTP/1.") {
        return Err(bad());
    }
    let mut head = Head {
        method: method.to_string(),
        path: path.to_string(),
        ..Head::default()
    };
    for count in 0.. {
        let header = line(reader)?;
        let header = header.trim_end_matches(['\r', '\n']);
        if header.is_empty() {
            break;
        }
        if count >= MAX_HEADERS {
            return Err(Some(Response::empty("431 Request Header Fields Too Large")));
        }
        // A name with blanks around it, or a folded line, is read differently by proxies.
        let (name, value) = header
            .split_once(':')
            .filter(|(name, _)| !name.is_empty() && !name.contains([' ', '\t']))
            .ok_or_else(bad)?;
        let value = value.trim().to_string();
        match name.to_ascii_lowercase().as_str() {
            "host" => head.hosts.push(value),
            "origin" => head.origins.push(value),
            "authorization" => head.authorization.push(value),
            "content-length" => head.content_length.push(value),
            "content-type" => head.content_type = Some(value.to_ascii_lowercase()),
            "transfer-encoding" => head.transfer_encoding = true,
            "expect" => head.expect_continue = value.eq_ignore_ascii_case("100-continue"),
            "mcp-protocol-version" => head.protocol_version.push(value),
            "mcp-method" => head.mcp_method.push(value),
            "mcp-name" => head.mcp_name.push(value),
            _ => {}
        }
    }
    Ok(head)
}

/// Read the headers, decide from them whether to go on, then read the body.
fn read_request(
    reader: &mut BufReader<Deadline>,
    stream: &mut TcpStream,
    state: &State,
) -> Result<(Head, Vec<u8>), Option<Response>> {
    let head = read_head(reader)?;
    let offered = match head.authorization.as_slice() {
        [one] => access::bearer(Some(one)),
        _ => None,
    };
    state
        .policy
        .check_host(&head.hosts)
        .and_then(|()| state.policy.check_origin(&head.origins))
        .and_then(|()| state.policy.check_token(offered))
        .map_err(|refusal| {
            log(&format!("refused: {}", refusal.reason));
            let mut response = Response::empty(refusal.status);
            if refusal.status.starts_with("401") {
                response.headers = "WWW-Authenticate: Bearer\r\n";
            }
            Some(response)
        })?;

    let refuse = |status| Some(Response::empty(status));
    if head.path.split('?').next() != Some(ENDPOINT) {
        return Err(refuse("404 Not Found"));
    }
    if head.method != "POST" {
        let mut response = Response::empty("405 Method Not Allowed");
        response.headers = "Allow: POST\r\n";
        return Err(Some(response));
    }
    if head.transfer_encoding {
        return Err(refuse("411 Length Required"));
    }
    let length = match head.content_length.as_slice() {
        [] => return Err(refuse("411 Length Required")),
        [one] if one.bytes().all(|b| b.is_ascii_digit()) => {
            // Only digits, so a failure to parse means far too large.
            one.parse::<usize>().unwrap_or(usize::MAX)
        }
        _ => return Err(refuse("400 Bad Request")),
    };
    if length > MAX_BODY_BYTES {
        return Err(refuse("413 Content Too Large"));
    }
    let media_type = head.content_type.as_deref().unwrap_or("");
    if media_type.split(';').next().map(str::trim) != Some("application/json") {
        return Err(refuse("415 Unsupported Media Type"));
    }
    if head.expect_continue {
        stream
            .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
            .map_err(|_| None)?;
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).map_err(|_| None)?;
    Ok((head, body))
}

/// The response to one authorised `POST /mcp`.
fn answer(state: &State, head: &Head, body: &[u8]) -> Response {
    let Ok(text) = std::str::from_utf8(body) else {
        return Response::error("400 Bad Request", &Value::Null, -32700, "Parse error");
    };
    let Ok(message) = serde_json::from_str::<Value>(text) else {
        return Response::error("400 Bad Request", &Value::Null, -32700, "Parse error");
    };
    if !message.is_object() {
        return Response::error(
            "400 Bad Request",
            &Value::Null,
            -32600,
            "Invalid Request: expected one JSON object",
        );
    }
    let id = message.get("id");
    let method = message.get("method").and_then(Value::as_str);
    let meta_version = message["params"]["_meta"][META_VERSION].as_str();
    let stateless =
        meta_version.is_some() || head.protocol_version.iter().any(|v| v == STATELESS_VERSION);

    // Notifications, and responses from a client, are only acknowledged.
    let is_response =
        method.is_none() && (message.get("result").is_some() || message.get("error").is_some());
    if (method.is_some() && id.is_none()) || (is_response && !stateless) {
        return Response::empty("202 Accepted");
    }
    let id = id.cloned().unwrap_or(Value::Null);
    let Some(method) = method else {
        return Response::error("400 Bad Request", &id, -32600, "Invalid Request: no method");
    };
    if stateless {
        return answer_stateless(state, head, &message, &id, method, meta_version);
    }

    // The handshake itself negotiates the version, so its header is not judged.
    let unknown_version = method != "initialize"
        && head
            .protocol_version
            .iter()
            .any(|v| !HANDSHAKE_VERSIONS.contains(&v.as_str()));
    if unknown_version {
        return Response::error(
            "400 Bad Request",
            &id,
            -32600,
            &format!(
                "unsupported MCP-Protocol-Version; supported: {}, {STATELESS_VERSION}",
                HANDSHAKE_VERSIONS.join(", ")
            ),
        );
    }
    let Some(mut reply) = call(state, text) else {
        return Response::empty("202 Accepted");
    };
    if method == "initialize" && reply.get("result").is_some() {
        let requested = message["params"]["protocolVersion"].as_str().unwrap_or("");
        let version = HANDSHAKE_VERSIONS
            .iter()
            .find(|v| **v == requested)
            .unwrap_or(&HANDSHAKE_VERSIONS[0]);
        reply["result"]["protocolVersion"] = json!(version);
    }
    Response::json("200 OK", &reply)
}

fn lock(state: &State) -> std::sync::MutexGuard<'_, McpServer> {
    state.server.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Run one JSON-RPC message through the same handler as stdio.
fn call(state: &State, message: &str) -> Option<Value> {
    let reply = lock(state).handle_line(message)?;
    serde_json::from_str(&reply).ok()
}

/// A request of the `2026-07-28` revision.
fn answer_stateless(
    state: &State,
    head: &Head,
    message: &Value,
    id: &Value,
    method: &str,
    meta_version: Option<&str>,
) -> Response {
    let mismatch = |what: &str| {
        Response::error(
            "400 Bad Request",
            id,
            -32020,
            &format!("Header mismatch: {what} is missing or does not match the body"),
        )
    };
    let params = &message["params"];
    let version = match head.protocol_version.as_slice() {
        [header] if Some(header.as_str()) == meta_version => header.as_str(),
        _ => return mismatch("MCP-Protocol-Version"),
    };
    if version != STATELESS_VERSION {
        let mut supported = vec![STATELESS_VERSION];
        supported.extend(HANDSHAKE_VERSIONS);
        return Response::json(
            "400 Bad Request",
            &json!({ "jsonrpc": "2.0", "id": id, "error": {
                "code": -32022,
                "message": "Unsupported protocol version",
                "data": { "supported": supported, "requested": version },
            }}),
        );
    }
    if !matches!(head.mcp_method.as_slice(), [h] if h == method) {
        return mismatch("Mcp-Method");
    }
    let name_field = match method {
        "tools/call" | "prompts/get" => Some("name"),
        "resources/read" => Some("uri"),
        _ => None,
    };
    if let Some(field) = name_field {
        let named = match head.mcp_name.as_slice() {
            [header] => decode_header(header),
            _ => None,
        };
        if named.is_none() || named.as_deref() != params[field].as_str() {
            return mismatch("Mcp-Name");
        }
    }
    if !params["_meta"][META_CAPABILITIES].is_object() {
        return Response::error(
            "400 Bad Request",
            id,
            -32602,
            &format!("Invalid params: _meta needs {META_CAPABILITIES}"),
        );
    }

    let cacheable = matches!(
        method,
        "server/discover" | "tools/list" | "resources/list" | "resources/read"
    );
    let mut reply = match method {
        "server/discover" => {
            let info = lock(state).initialize_info();
            json!({ "jsonrpc": "2.0", "id": id, "result": {
                "supportedVersions": [STATELESS_VERSION],
                "capabilities": server_capabilities(),
                "_meta": { META_SERVER_INFO: info },
            }})
        }
        "resources/read" if params["uri"] != UI_PANEL_URI => {
            return Response::error("200 OK", id, -32602, "Resource not found");
        }
        "tools/list" | "tools/call" | "resources/list" | "resources/read" => {
            match call(state, &message.to_string()) {
                Some(reply) => reply,
                None => return Response::error("200 OK", id, -32603, "Internal error"),
            }
        }
        _ => return Response::error("404 Not Found", id, -32601, "Method not found"),
    };
    if let Some(result) = reply.get_mut("result") {
        result["resultType"] = json!("complete");
        if cacheable {
            result["ttlMs"] = json!(0);
            result["cacheScope"] = json!("private");
        }
    }
    Response::json("200 OK", &reply)
}

/// A header value that may be wrapped as `=?base64?...?=`.
fn decode_header(value: &str) -> Option<String> {
    let Some(encoded) = value
        .strip_prefix("=?base64?")
        .and_then(|v| v.strip_suffix("?="))
    else {
        return Some(value.to_string());
    };
    let encoded = encoded.trim_end_matches('=');
    let mut out = Vec::with_capacity(encoded.len() * 3 / 4);
    let (mut bits, mut count) = (0u32, 0u32);
    for byte in encoded.bytes() {
        let sextet = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(sextet);
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::decode_header;

    #[test]
    fn base64_header_values_are_decoded() {
        assert_eq!(decode_header("rf_tune").as_deref(), Some("rf_tune"));
        assert_eq!(
            decode_header("=?base64?cmZfdHVuZQ==?=").as_deref(),
            Some("rf_tune")
        );
        assert_eq!(decode_header("=?base64?!!?="), None);
    }
}
