//! CQ Studio Tauri v2 host library.
//!
//! Manages attach-or-spawn lifecycle for the single native `cq-sentinel` sidecar:
//! 1. Reads `$XDG_RUNTIME_DIR/cq-sentinel/session.json` (fallback: temp dir).
//! 2. Checks whether the advertised loopback WebSocket port is reachable.
//! 3. Otherwise spawns `binaries/cq-sentinel serve --host 127.0.0.1 --port 5259
//!    --rigctl-host 127.0.0.1 --rigctl-port 4532 --json` via `tauri-plugin-shell`
//!    (RX-only, loopback-only, zero `--allow-loopback-tx`).

use std::fs;
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri_plugin_shell::process::CommandEvent;
use tauri_plugin_shell::ShellExt;

pub const DEFAULT_WS_HOST: &str = "127.0.0.1";
pub const DEFAULT_WS_PORT: u16 = 5259;
pub const DEFAULT_RIGCTL_HOST: &str = "127.0.0.1";
pub const DEFAULT_RIGCTL_PORT: u16 = 4532;
pub const SIDECAR_BIN_NAME: &str = "binaries/cq-sentinel";

/// Discovery descriptor written by `cq-sentinel serve` (`session.json`, camelCase).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub version: String,
    pub pid: u32,
    pub ws_url: String,
    pub ws_port: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rigctl_port: Option<u16>,
    pub thin_stream: bool,
    pub safety_mode: String,
}

/// Result returned to the React thin client after attach-or-spawn resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarStatus {
    pub attached: bool,
    pub session_path: String,
    pub session: SessionInfo,
}

/// Resolve `$XDG_RUNTIME_DIR/cq-sentinel/session.json` with a temp-dir fallback.
pub fn default_session_path() -> PathBuf {
    if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        PathBuf::from(runtime_dir)
            .join("cq-sentinel")
            .join("session.json")
    } else {
        std::env::temp_dir()
            .join("cq-sentinel")
            .join("session.json")
    }
}

/// Read and parse an existing `session.json` if present.
pub fn discover_session(path: &PathBuf) -> Option<SessionInfo> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<SessionInfo>(&raw).ok()
}

/// Lightweight loopback TCP reachability probe before handing off to WebSocket `bridge.ping`.
pub fn is_ws_port_reachable(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
}

/// Build the default least-privilege RX-only loopback-only `cq-sentinel serve` arguments.
pub fn default_serve_args(ws_port: u16, rigctl_port: u16) -> Vec<String> {
    vec![
        "serve".to_string(),
        "--host".to_string(),
        DEFAULT_WS_HOST.to_string(),
        "--port".to_string(),
        ws_port.to_string(),
        "--rigctl-host".to_string(),
        DEFAULT_RIGCTL_HOST.to_string(),
        "--rigctl-port".to_string(),
        rigctl_port.to_string(),
        "--json".to_string(),
    ]
}

#[tauri::command]
fn get_session_info() -> Result<Option<SessionInfo>, String> {
    let path = default_session_path();
    Ok(discover_session(&path).filter(|info| is_ws_port_reachable(info.ws_port)))
}

/// Attach to a live `cq-sentinel serve` daemon if discovered via `session.json`,
/// otherwise spawn the bundled sidecar and wait for its first `--json` `SessionInfo` line.
#[tauri::command]
async fn ensure_sidecar_running(app: tauri::AppHandle) -> Result<SidecarStatus, String> {
    let session_path = default_session_path();
    if let Some(existing) = discover_session(&session_path) {
        if is_ws_port_reachable(existing.ws_port) {
            return Ok(SidecarStatus {
                attached: true,
                session_path: session_path.display().to_string(),
                session: existing,
            });
        }
    }

    let args = default_serve_args(DEFAULT_WS_PORT, DEFAULT_RIGCTL_PORT);
    let sidecar_cmd = app
        .shell()
        .sidecar(SIDECAR_BIN_NAME)
        .map_err(|err| format!("failed to locate sidecar {SIDECAR_BIN_NAME}: {err}"))?
        .args(args);

    let (mut rx, _child) = sidecar_cmd
        .spawn()
        .map_err(|err| format!("failed to spawn cq-sentinel serve: {err}"))?;

    // Detach semantics: window close does not terminate `cq-sentinel serve`.
    // Wait for the initial `--json` SessionInfo line emitted once sockets bind.
    while let Some(event) = rx.recv().await {
        match event {
            CommandEvent::Stdout(line_bytes) => {
                let line = String::from_utf8_lossy(&line_bytes);
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(session) = serde_json::from_str::<SessionInfo>(trimmed) {
                    return Ok(SidecarStatus {
                        attached: false,
                        session_path: session_path.display().to_string(),
                        session,
                    });
                }
            }
            CommandEvent::Error(err) => {
                return Err(format!("cq-sentinel serve error: {err}"));
            }
            CommandEvent::Terminated(payload) => {
                return Err(format!(
                    "cq-sentinel serve exited before ready (code: {:?})",
                    payload.code
                ));
            }
            CommandEvent::Stderr(_) => {}
            _ => {}
        }
    }

    Err("cq-sentinel serve stdout closed before emitting session.json".to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .invoke_handler(tauri::generate_handler![
            get_session_info,
            ensure_sidecar_running
        ])
        .run(tauri::generate_context!())
        .expect("error while running CQ Studio");
}
