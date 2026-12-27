//! `cq-sentinel sentinel`: drive the running daemon's sweep and window from the shell.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Subcommand;
use serde_json::{json, Value};

use crate::daemon::{unix_now, Client, Endpoint};
use crate::frontend::format_utc;
use crate::mcp::{default_session_path, load_session_info};

#[derive(Debug, Subcommand)]
pub enum SentinelCommand {
    /// Hop across a range until stopped. Each part is only listened to part of the time, so
    /// short transmissions can be missed.
    Sweep {
        /// Range start in Hz.
        #[arg(long)]
        start: u64,
        /// Range end in Hz.
        #[arg(long)]
        end: u64,
        /// Time on each window, 500..=60000 ms.
        #[arg(long)]
        dwell_ms: Option<u32>,
        /// Sample rate in Hz (default 2400000).
        #[arg(long, alias = "rate")]
        sample_rate: Option<u32>,
    },
    /// Stay on one window (about 2 MHz) and catch every signal in it.
    Window {
        /// Centre frequency in Hz.
        #[arg(long, conflicts_with_all = ["start", "end"])]
        freq: Option<u64>,
        /// Or the range to fit in the window, in Hz.
        #[arg(long, requires = "end")]
        start: Option<u64>,
        #[arg(long, requires = "start")]
        end: Option<u64>,
        /// Sample rate in Hz (default 2400000).
        #[arg(long, alias = "rate")]
        sample_rate: Option<u32>,
    },
    /// Stop the sweep and go back to the previous tuning.
    Stop,
    /// What was looked at and when, what was not, and the signals heard.
    Status {
        /// Range start in Hz (default: the range being swept).
        #[arg(long, requires = "end")]
        start: Option<u64>,
        #[arg(long, requires = "start")]
        end: Option<u64>,
        /// How far back (default: since the sweep started, else 60).
        #[arg(long)]
        since_minutes: Option<f64>,
    },
}

#[derive(Debug, clap::Args)]
pub struct SentinelArgs {
    #[command(subcommand)]
    pub command: SentinelCommand,
    /// The daemon, `ws://host:port`, instead of the one in `session.json`. Its token, if it
    /// has one, is read from `CQ_SERVE_TOKEN`.
    #[arg(long, global = true)]
    pub server: Option<String>,
    /// Path of the daemon's `session.json`.
    #[arg(long, global = true)]
    pub session: Option<PathBuf>,
    /// Emit JSON.
    #[arg(long, global = true)]
    pub json: bool,
}

fn connect(args: &SentinelArgs) -> Result<Client, String> {
    let url = if let Some(url) = &args.server {
        url.clone()
    } else {
        let path = args.session.clone().unwrap_or_else(default_session_path);
        load_session_info(&path)
            .ok_or("no running `cq-sentinel serve` found; start one, or pass --server")?
            .ws_url
    };
    let token = crate::access::token_from_env()?;
    Client::connect(&Endpoint::parse(&url)?, token.as_ref())
}

/// The parameters that were given.
fn given(params: Value) -> Value {
    let mut params = params;
    if let Some(fields) = params.as_object_mut() {
        fields.retain(|_, v| !v.is_null());
    }
    params
}

fn answer(client: &mut Client, command: &SentinelCommand) -> Result<Value, String> {
    match *command {
        SentinelCommand::Sweep {
            start,
            end,
            dwell_ms,
            sample_rate,
        } => client.call(
            "sweep.start",
            &given(json!({
                "startHz": start,
                "endHz": end,
                "dwellMs": dwell_ms,
                "sampleRateHz": sample_rate,
            })),
        ),
        SentinelCommand::Window {
            freq,
            start,
            end,
            sample_rate,
        } => client.call(
            "window.watch",
            &given(json!({
                "centerHz": freq,
                "startHz": start,
                "endHz": end,
                "sampleRateHz": sample_rate,
            })),
        ),
        SentinelCommand::Stop => client.call("sweep.stop", &Value::Null),
        SentinelCommand::Status {
            start,
            end,
            since_minutes,
        } => {
            let sweep = client.call("sweep.status", &Value::Null)?;
            let now = (unix_now() * 1_000.0) as u64;
            let since = match since_minutes {
                Some(m) if m > 0.0 && m <= 1_440.0 => now.saturating_sub((m * 60_000.0) as u64),
                Some(_) => return Err("--since-minutes must be within 0-1440".to_string()),
                None => sweep["startedMs"].as_u64().unwrap_or(now - 3_600_000),
            };
            let history = client.call(
                "history.query",
                &given(json!({
                    "sinceMs": since,
                    "kind": "signals",
                    "limit": 500,
                    "startHz": start.map_or_else(|| sweep["startHz"].clone(), Value::from),
                    "endHz": end.map_or_else(|| sweep["endHz"].clone(), Value::from),
                })),
            )?;
            Ok(json!({ "sweep": sweep, "history": history }))
        }
    }
}

fn mhz(v: &Value) -> String {
    format!("{:.4}", v.as_f64().unwrap_or(0.0) / 1e6)
}

fn utc(v: &Value) -> String {
    format_utc(v.as_f64().unwrap_or(0.0) / 1_000.0)
}

fn human(command: &SentinelCommand, out: &Value) -> String {
    let mut text = String::new();
    // Writing to a String cannot fail.
    match command {
        SentinelCommand::Sweep { .. } => {
            let _ = writeln!(
                text,
                "sweeping {}-{} MHz in {} window(s), {} s a pass\n{}",
                mhz(&out["startHz"]),
                mhz(&out["endHz"]),
                out["windows"],
                out["passSeconds"],
                out["note"].as_str().unwrap_or_default()
            );
        }
        SentinelCommand::Window { .. } => {
            let _ = writeln!(
                text,
                "watching {}-{} MHz (blind within 6 kHz of {} MHz)",
                mhz(&out["loHz"]),
                mhz(&out["hiHz"]),
                mhz(&out["centerHz"])
            );
        }
        SentinelCommand::Stop => {
            let _ = writeln!(text, "sweep stopped");
            if !out["restorePending"].is_null() {
                let _ = writeln!(text, "the previous tuning is not restored yet");
            }
        }
        SentinelCommand::Status { .. } => {
            let (sweep, history) = (&out["sweep"], &out["history"]);
            let _ = if sweep["active"] == true {
                writeln!(
                    text,
                    "sweeping {}-{} MHz, {} s a pass, {} hops",
                    mhz(&sweep["startHz"]),
                    mhz(&sweep["endHz"]),
                    sweep["passSeconds"],
                    sweep["hops"]
                )
            } else {
                writeln!(text, "no sweep is running")
            };
            let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
            for part in list(&history["range"]["looked"]) {
                let _ = writeln!(
                    text,
                    "looked at {}-{} MHz for {} s, last {}",
                    mhz(&part["loHz"]),
                    mhz(&part["hiHz"]),
                    part["seconds"],
                    utc(&part["lastMs"])
                );
            }
            for part in list(&history["range"]["notLooked"]) {
                let _ = writeln!(
                    text,
                    "NOT looked at {}-{} MHz",
                    mhz(&part["loHz"]),
                    mhz(&part["hiHz"])
                );
            }
            let signals = list(&history["signals"]);
            let _ = writeln!(text, "{} signal(s)", history["signalCount"]);
            for s in signals {
                let on_air = s["onAirMs"].as_f64().unwrap_or_else(|| {
                    s["endMs"].as_f64().unwrap_or(0.0) - s["startMs"].as_f64().unwrap_or(0.0)
                });
                let looks = s["looks"]
                    .as_u64()
                    .map_or_else(String::new, |n| format!(", seen on {n} look(s)"));
                let _ = writeln!(
                    text,
                    "  {} MHz  {} dB  {:.1} s on air  last {}{looks}",
                    mhz(&s["freqHz"]),
                    s["snrDb"],
                    on_air / 1_000.0,
                    utc(&s["endMs"])
                );
            }
            if history["simulated"] == true {
                let _ = writeln!(text, "SIMULATED source");
            }
        }
    }
    text.trim_end().to_string()
}

pub fn run(args: &SentinelArgs) -> ExitCode {
    match connect(args).and_then(|mut client| answer(&mut client, &args.command)) {
        Ok(out) => {
            let text = if args.json {
                out.to_string()
            } else {
                human(&args.command, &out)
            };
            crate::stdout_exit_code(crate::stdout_writeln(&text))
        }
        Err(err) => {
            if args.json {
                let _ = crate::stdout_writeln(&json!({ "error": err }).to_string());
            } else {
                eprintln!("cq-sentinel sentinel: {err}");
            }
            ExitCode::FAILURE
        }
    }
}
