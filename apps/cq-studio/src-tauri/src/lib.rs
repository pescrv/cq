//! CQ Studio Tauri v2 host.
//!
//! [`start_engine`] attaches to a running `cq-sentinel serve` or starts the bundled one,
//! loopback-only and RX-only. Without a device it passes no `--device`, so that `serve`
//! autodetects an RTL-SDR and fails when there is none: the simulator is only ever used
//! when `CQ_STUDIO_DEVICE=sim` asks for it. [`stop_engine`] stops the engine this app
//! started (used when switching to a remote `cq-sentinel` server). The engine the app
//! started is also stopped when the app exits; one it attached to is left running.
//!
//! The station location comes from `sentinel.toml` in the app's config directory, if the
//! file exists: `dev.cqradio.studio/` under `~/Library/Application Support` (macOS),
//! `~/.config` (Linux) or `%APPDATA%` (Windows).

mod update;

use std::ffi::OsString;
use std::fs;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::async_runtime::{self, Receiver};
use tauri::{Manager, RunEvent, State};
use tauri_plugin_shell::process::{CommandChild, CommandEvent};
use tauri_plugin_shell::ShellExt;

const WS_PORT: u16 = 5259;
const RIGCTL_PORT: u16 = 4532;
/// File name of `bundle.externalBin`. Not `cq-sentinel`: the `.deb` would then collide
/// with the standalone `cq-sentinel` package in `/usr/bin`.
const SIDECAR: &str = "cq-studio-sentinel";
const DEVICE_ENV_VAR: &str = "CQ_STUDIO_DEVICE";
const CONFIG_FILE: &str = "sentinel.toml";
/// Opening a network source can take a while; an unreachable one must not hang the app.
const READY_TIMEOUT: Duration = Duration::from_secs(20);
const STOP_TIMEOUT: Duration = Duration::from_secs(3);

/// The parts of `session.json` and of the `--json` ready line that the app needs.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionInfo {
    ws_url: String,
    ws_port: u16,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct EngineStatus {
    ws_url: String,
    /// The engine was already running and is not ours to stop.
    attached: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct EngineError {
    /// No dongle was found and no device was asked for.
    no_device: bool,
    message: String,
}

impl EngineError {
    fn new(message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            no_device: message.starts_with("no RTL-SDR dongle found"),
            message,
        }
    }
}

struct Running {
    child: CommandChild,
    ws_url: String,
}

#[derive(Default)]
struct Engine {
    /// One start at a time.
    starting: async_runtime::Mutex<()>,
    /// The sidecar this app started, until it exits.
    child: Arc<Mutex<Option<Running>>>,
}

/// Where `serve` writes `session.json`.
fn session_path() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("cq-sentinel")
        .join("session.json")
}

fn read_session(path: &Path) -> Option<SessionInfo> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

fn reachable(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
}

fn port_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

fn validate_device(raw: &str) -> Result<String, String> {
    let device = raw.trim();
    if device.eq_ignore_ascii_case("sim") {
        return Ok("sim".to_string());
    }
    let schemes = [
        "rtlsdr://",
        "rtl_tcp://",
        "pluto://",
        "spyserver://",
        "sigmf://",
    ];
    if device.contains('\0') || !schemes.iter().any(|s| device.starts_with(s)) {
        return Err(format!(
            "unsupported device '{device}': expected rtlsdr://, rtl_tcp://, pluto://, spyserver://, sigmf://, or sim"
        ));
    }
    Ok(device.to_string())
}

/// `ws_port` 0 takes a free port: whatever else holds 5259 is not ours to talk to.
fn serve_args(device: Option<&str>, ws_port: u16, rigctl: bool) -> Vec<String> {
    let mut args = vec!["serve", "--host", "127.0.0.1", "--port"];
    let ws_port = ws_port.to_string();
    let rigctl_port = RIGCTL_PORT.to_string();
    args.push(&ws_port);
    if rigctl {
        args.extend(["--rigctl-host", "127.0.0.1", "--rigctl-port", &rigctl_port]);
    } else {
        // Typically a running `rigctld` holds the port; the app does not need it.
        args.push("--no-rigctl");
    }
    if let Some(device) = device {
        args.extend(["--device", device]);
    }
    args.push("--json");
    args.into_iter().map(String::from).collect()
}

/// `--config` for the `sentinel.toml` in `dir`, if the user has written one.
fn config_args(dir: &Path) -> Vec<OsString> {
    let file = dir.join(CONFIG_FILE);
    if file.is_file() {
        vec!["--config".into(), file.into_os_string()]
    } else {
        Vec::new()
    }
}

/// A line of `serve --json` on stdout: ready, or why it did not start.
fn parse_line(line: &[u8]) -> Option<Result<SessionInfo, EngineError>> {
    let value: serde_json::Value = serde_json::from_slice(line).ok()?;
    if let Some(error) = value.get("error").and_then(|e| e.as_str()) {
        return Some(Err(EngineError::new(error)));
    }
    serde_json::from_value(value).ok().map(Ok)
}

async fn wait_ready(rx: &mut Receiver<CommandEvent>) -> Result<SessionInfo, EngineError> {
    let mut stderr = String::new();
    while let Some(event) = rx.recv().await {
        match event {
            CommandEvent::Stdout(line) => {
                if let Some(result) = parse_line(&line) {
                    return result;
                }
            }
            CommandEvent::Stderr(line) => stderr = String::from_utf8_lossy(&line).trim().into(),
            CommandEvent::Error(err) => return Err(EngineError::new(err)),
            CommandEvent::Terminated(_) => break,
            _ => {}
        }
    }
    Err(EngineError::new(format!(
        "cq-sentinel exited before it was ready. {stderr}"
    )))
}

/// Ask the sidecar to stop, so that it closes recordings and removes `session.json`.
fn stop(slot: &Mutex<Option<Running>>) {
    let Some(pid) = slot
        .lock()
        .ok()
        .and_then(|s| s.as_ref().map(|r| r.child.pid()))
    else {
        return;
    };
    #[cfg(unix)]
    {
        let asked = std::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status()
            .is_ok_and(|s| s.success());
        let deadline = Instant::now() + STOP_TIMEOUT;
        while asked && Instant::now() < deadline {
            // The task draining its output empties the slot when it has exited.
            if slot.lock().map_or(true, |s| s.is_none()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    if let Some(running) = slot.lock().ok().and_then(|mut s| s.take()) {
        if running.child.pid() == pid {
            let _ = running.child.kill();
        }
    }
}

/// Attach to or start the engine. `restart` first stops the one this app started, to
/// open another `device` or to look for a dongle again.
#[tauri::command]
async fn start_engine(
    app: tauri::AppHandle,
    engine: State<'_, Engine>,
    device: Option<String>,
    restart: bool,
) -> Result<EngineStatus, EngineError> {
    let _guard = engine.starting.lock().await;
    if restart {
        stop(&engine.child);
    } else if let Some(running) = engine.child.lock().ok().as_deref().and_then(Option::as_ref) {
        return Ok(EngineStatus {
            ws_url: running.ws_url.clone(),
            attached: false,
        });
    }

    if let Some(session) = read_session(&session_path()).filter(|s| reachable(s.ws_port)) {
        return Ok(EngineStatus {
            ws_url: session.ws_url,
            attached: true,
        });
    }
    let device = device
        .or_else(|| std::env::var(DEVICE_ENV_VAR).ok())
        .filter(|d| !d.trim().is_empty())
        .map(|d| validate_device(&d))
        .transpose()
        .map_err(EngineError::new)?;
    let (mut rx, child) = app
        .shell()
        .sidecar(SIDECAR)
        .map_err(|err| EngineError::new(format!("cannot find {SIDECAR}: {err}")))?
        .args(serve_args(
            device.as_deref(),
            if port_free(WS_PORT) { WS_PORT } else { 0 },
            port_free(RIGCTL_PORT),
        ))
        .args(
            app.path()
                .app_config_dir()
                .map_or_else(|_| Vec::new(), |dir| config_args(&dir)),
        )
        .spawn()
        .map_err(|err| EngineError::new(format!("cannot start {SIDECAR}: {err}")))?;
    let pid = child.pid();
    if let Ok(mut slot) = engine.child.lock() {
        *slot = Some(Running {
            child,
            ws_url: String::new(),
        });
    }

    let ready = tokio::time::timeout(READY_TIMEOUT, wait_ready(&mut rx))
        .await
        .unwrap_or_else(|_| {
            Err(EngineError::new(format!(
                "cq-sentinel was not ready after {} s",
                READY_TIMEOUT.as_secs()
            )))
        });

    // Keep reading for as long as it lives: with a closed pipe its next log line panics.
    let slot = Arc::clone(&engine.child);
    async_runtime::spawn(async move {
        while let Some(event) = rx.recv().await {
            if matches!(event, CommandEvent::Terminated(_)) {
                break;
            }
        }
        if let Ok(mut slot) = slot.lock() {
            if slot.as_ref().is_some_and(|r| r.child.pid() == pid) {
                *slot = None;
            }
        }
    });

    match ready {
        Ok(session) => {
            if let Some(running) = engine
                .child
                .lock()
                .ok()
                .as_deref_mut()
                .and_then(Option::as_mut)
            {
                running.ws_url.clone_from(&session.ws_url);
            }
            Ok(EngineStatus {
                ws_url: session.ws_url,
                attached: false,
            })
        }
        Err(err) => {
            stop(&engine.child);
            Err(err)
        }
    }
}

/// Stop the local engine started by this app (no-op if none is running or if attached
/// to an externally started `cq-sentinel serve`). Used when switching to a remote server.
#[tauri::command]
async fn stop_engine(engine: State<'_, Engine>) -> Result<(), String> {
    let _guard = engine.starting.lock().await;
    stop(&engine.child);
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .manage(Engine::default())
        .invoke_handler(tauri::generate_handler![
            start_engine,
            stop_engine,
            update::check_update,
            update::open_release_url
        ])
        .build(tauri::generate_context!())
        .expect("error while building CQ Studio")
        .run(|app, event| {
            if matches!(event, RunEvent::Exit) {
                stop(&app.state::<Engine>().child);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_device_serve_autodetects_and_never_gets_sim() {
        let args = serve_args(None, WS_PORT, true);
        assert!(!args.iter().any(|a| a == "--device" || a == "sim"));
        assert_eq!(
            args.join(" "),
            "serve --host 127.0.0.1 --port 5259 --rigctl-host 127.0.0.1 --rigctl-port 4532 --json"
        );
    }

    #[test]
    fn busy_ports_take_a_free_one_and_disable_rigctl() {
        assert_eq!(
            serve_args(Some("sim"), 0, false).join(" "),
            "serve --host 127.0.0.1 --port 0 --no-rigctl --device sim --json"
        );
    }

    #[test]
    fn devices_are_validated() {
        assert_eq!(validate_device(" SIM ").unwrap(), "sim");
        assert_eq!(validate_device("rtlsdr://0").unwrap(), "rtlsdr://0");
        assert!(validate_device("rtl_tcp://127.0.0.1:1234").is_ok());
        assert!(validate_device("--allow-loopback-tx").is_err());
        assert!(validate_device("").is_err());
    }

    #[test]
    fn the_config_file_is_passed_only_when_it_exists() {
        let dir = std::env::temp_dir().join(format!("cq-studio-config-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        assert!(config_args(&dir).is_empty());
        fs::write(dir.join(CONFIG_FILE), "locator = \"JJ00\"\n").unwrap();
        assert_eq!(
            config_args(&dir),
            [
                OsString::from("--config"),
                dir.join(CONFIG_FILE).into_os_string()
            ]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ready_and_error_lines_are_told_apart() {
        let ready = br#"{"wsUrl":"ws://127.0.0.1:5259","wsPort":5259,"simulated":true}"#;
        assert_eq!(parse_line(ready).unwrap().unwrap().ws_port, 5259);
        let missing =
            br#"{"command":"serve","error":"no RTL-SDR dongle found and no --device given"}"#;
        assert!(parse_line(missing).unwrap().unwrap_err().no_device);
        let busy = br#"{"command":"serve","error":"failed to bind"}"#;
        assert!(!parse_line(busy).unwrap().unwrap_err().no_device);
        assert!(parse_line(b"noise").is_none());
    }

    #[test]
    fn stop_is_a_noop_when_no_child_is_running() {
        let slot: Mutex<Option<Running>> = Mutex::new(None);
        stop(&slot);
        assert!(slot.lock().unwrap().is_none());
    }
}
