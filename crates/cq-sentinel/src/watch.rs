//! `cq-sentinel watch`: receives continuously, runs the configured decoders on the IQ and
//! reports what was really heard, until SIGTERM / Ctrl-C, `--ticks`, or the end of a recording.
//!
//! Scheduled satellite passes are not implemented here: the daemon stays on its configured
//! frequency.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cq_decoders::{DecodedEvent, DecoderRegistry, DecoderSpec};
use cq_engine::{DeviceArbiter, WatchConfig, WatchEvent, WatchMachine};
use cq_protocol::ItuRegion;
use num_complex::Complex32;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::cli_ops::{describe_event, now_unix_s, open_channel, stream_iq, OpenedChannel};
use crate::frontend::{DecodeSession, TimeBase};
use crate::input::{autodetected_device, DeviceUri};
use crate::{signals, stdout_writeln, StdoutStatus};

/// Exit status for a configuration that cannot work (`EX_CONFIG`). The systemd unit does not
/// restart on it.
pub const EXIT_CONFIG: u8 = 78;

const DEFAULT_SAMPLE_RATE_HZ: u32 = 2_048_000;
const DEFAULT_STATUS_INTERVAL_SECS: f64 = 10.0;

/// The file given to `watch --config`, TOML or JSON.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileConfig {
    pub device: Option<String>,
    pub frequency_hz: Option<u64>,
    pub sample_rate_hz: Option<u32>,
    pub decoders: Option<Vec<String>>,
    pub region: Option<ItuRegion>,
    pub event_log: Option<PathBuf>,
    pub status_interval_secs: Option<f64>,
    /// The station location, read by `serve --config`; `watch` does not use it.
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub locator: Option<String>,
}

impl FileConfig {
    pub fn load(path: &Path) -> Result<Self, String> {
        let shown = path.display();
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read config '{shown}': {e}"))?;
        match extension.as_deref() {
            Some("toml") => {
                toml::from_str(&text).map_err(|e| format!("invalid config '{shown}': {e}"))
            }
            Some("json") => {
                serde_json::from_str(&text).map_err(|e| format!("invalid config '{shown}': {e}"))
            }
            _ => Err(format!("config '{shown}' must end in .toml or .json")),
        }
    }
}

/// Command-line options. Each one given overrides the config file.
#[derive(Debug, Default)]
pub struct WatchArgs {
    pub config: Option<PathBuf>,
    pub freq_hz: Option<u64>,
    pub sample_rate_hz: Option<u32>,
    pub ticks: Option<u32>,
    pub device: Option<String>,
    pub log: Option<PathBuf>,
    pub json: bool,
}

/// Validated settings.
struct Settings {
    uri: DeviceUri,
    freq_hz: Option<u64>,
    sample_rate_hz: Option<u32>,
    decoders: Vec<&'static DecoderSpec>,
    region: ItuRegion,
    event_log: Option<PathBuf>,
    status_interval_secs: f64,
}

impl Settings {
    fn resolve(args: &WatchArgs) -> Result<Self, String> {
        let file = args
            .config
            .as_deref()
            .map(FileConfig::load)
            .transpose()?
            .unwrap_or_default();
        let sample_rate_hz = args.sample_rate_hz.or(file.sample_rate_hz);
        if sample_rate_hz == Some(0) {
            return Err("the sample rate must be greater than 0".to_string());
        }
        if args.ticks == Some(0) {
            return Err("--ticks must be greater than 0".to_string());
        }
        let freq_hz = args.freq_hz.or(file.frequency_hz);
        if freq_hz == Some(0) {
            return Err("the frequency must be greater than 0".to_string());
        }
        let status_interval_secs = file
            .status_interval_secs
            .unwrap_or(DEFAULT_STATUS_INTERVAL_SECS);
        if !(status_interval_secs.is_finite() && status_interval_secs > 0.0) {
            return Err("status_interval_secs must be greater than 0".to_string());
        }
        let detected = match args.device.as_deref().or(file.device.as_deref()) {
            Some(_) => None,
            None => autodetected_device(),
        };
        let Some(device) = args
            .device
            .as_deref()
            .or(file.device.as_deref())
            .or(detected.as_deref())
        else {
            return Err(
                "no device: plug in an RTL-SDR, pass --device or set `device` in the config (use `sim` only for synthetic test data)"
                    .to_string(),
            );
        };
        let ids = file.decoders.unwrap_or_else(|| vec!["aprs".to_string()]);
        if ids.is_empty() {
            return Err("`decoders` must name at least one decoder".to_string());
        }
        let decoders = ids
            .iter()
            .map(|id| {
                DecoderRegistry
                    .get(id)
                    .ok_or_else(|| format!("unknown decoder '{id}' (see `decode --list`)"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            uri: DeviceUri::parse(device)?,
            freq_hz,
            sample_rate_hz,
            decoders,
            region: file.region.unwrap_or(ItuRegion::ItuR1Es),
            event_log: args.log.clone().or(file.event_log),
            status_interval_secs,
        })
    }

    /// The frequency each decoder listens on; `None` lets the front end choose.
    fn target_hz(&self, spec: &DecoderSpec) -> Option<u64> {
        if self.freq_hz.is_some() || matches!(self.uri, DeviceUri::SigMf { .. }) {
            self.freq_hz
        } else if spec.id == "ais" {
            None // Both AIS channels.
        } else {
            Some(spec.default_freq_hz(self.region))
        }
    }

    fn open(&self) -> Result<OpenedChannel, String> {
        let first = self.decoders[0];
        let default_hz = first.default_freq_hz(self.region);
        let mut bandwidth = self
            .decoders
            .iter()
            .map(|d| d.input().rf_bandwidth_hz())
            .fold(0.0, f64::max);
        let mut tune_hz = self.target_hz(first);
        if first.id == "ais"
            && self.freq_hz.is_none()
            && !matches!(self.uri, DeviceUri::SigMf { .. })
        {
            tune_hz = Some(162_000_000);
            bandwidth = f64::max(bandwidth, 75_000.0);
        }
        open_channel(
            &self.uri,
            tune_hz,
            default_hz,
            // Recordings state their own rate unless one was set explicitly.
            self.sample_rate_hz.or_else(|| {
                (!matches!(self.uri, DeviceUri::SigMf { .. })).then_some(DEFAULT_SAMPLE_RATE_HZ)
            }),
            bandwidth,
        )
    }
}

/// NDJSON or text on stdout, plus the optional JSONL event log.
struct Output {
    device_id: String,
    simulated: bool,
    json: bool,
    log: Option<File>,
    /// Set once nothing more can be written; holds the exit status to use.
    failed: Option<ExitCode>,
}

impl Output {
    fn write(&mut self, mut record: Value, text: &str) {
        if self.failed.is_some() {
            return;
        }
        if self.simulated {
            record["simulated"] = json!(true);
        }
        let line = record.to_string();
        if let Some(log) = self.log.as_mut() {
            // One write per record, so a kill cannot leave half a line buffered.
            if let Err(err) = log.write_all(format!("{line}\n").as_bytes()) {
                eprintln!("cq-sentinel watch: cannot write the event log: {err}");
                self.failed = Some(ExitCode::FAILURE);
                return;
            }
        }
        let status = if self.json {
            stdout_writeln(&line)
        } else {
            let mark = if self.simulated { " [simulated]" } else { "" };
            stdout_writeln(&format!("watch: {text}{mark}"))
        };
        match status {
            StdoutStatus::Ok => {}
            StdoutStatus::BrokenPipe => self.failed = Some(ExitCode::SUCCESS),
            StdoutStatus::Error => self.failed = Some(ExitCode::FAILURE),
        }
    }

    fn event(&mut self, kind: &Value, text: &str) {
        let record = json!({
            "timestamp_unix_s": now_unix_s(),
            "device_id": self.device_id,
            "event": kind,
        });
        self.write(record, text);
    }

    fn machine_event(&mut self, event: &WatchEvent, extra: &Value, text: &str) {
        let mut record = serde_json::to_value(event).unwrap_or_default();
        if let (Some(kind), Some(extra)) = (record["event"].as_object_mut(), extra.as_object()) {
            kind.extend(extra.clone());
        }
        self.write(record, text);
    }

    fn decoded(&mut self, events: &[DecodedEvent]) {
        for event in events {
            let text = describe_event(event);
            self.event(
                &json!({ "kind": "decoded", "text": text, "message": event }),
                &format!("{} {} Hz: {text}", event.decoder_id, event.freq_hz),
            );
        }
    }
}

/// Running totals behind the periodic `status` record.
#[derive(Default)]
struct Totals {
    samples: u64,
    decoded: u64,
    power_sum: f64,
    power_samples: u64,
}

impl Totals {
    fn report(&mut self, out: &mut Output, sample_rate_hz: u32) {
        let seconds = self.samples as f64 / f64::from(sample_rate_hz);
        let dbfs = (self.power_samples > 0).then(|| {
            10.0 * (self.power_sum / self.power_samples as f64)
                .max(1e-20)
                .log10()
        });
        (self.power_sum, self.power_samples) = (0.0, 0);
        out.event(
            &json!({
                "kind": "status",
                "samples": self.samples,
                "signal_seconds": seconds,
                "power_dbfs": dbfs,
                "decoded": self.decoded,
            }),
            &format!(
                "status: {seconds:.1} s received, {} decoded{}",
                self.decoded,
                dbfs.map_or_else(String::new, |p| format!(", {p:.1} dBFS"))
            ),
        );
    }
}

fn fail(message: &str, json_out: bool, code: ExitCode) -> ExitCode {
    if json_out {
        let _ = stdout_writeln(&json!({ "command": "watch", "error": message }).to_string());
    } else {
        eprintln!("cq-sentinel watch: {message}");
    }
    code
}

/// Runs `watch` until it is told to stop or the source ends.
pub fn run_watch(args: &WatchArgs) -> ExitCode {
    let settings = match Settings::resolve(args) {
        Ok(s) => s,
        Err(err) => return fail(&err, args.json, ExitCode::from(EXIT_CONFIG)),
    };
    let stop = Arc::new(AtomicBool::new(false));
    if let Err(err) = signals::install(&stop) {
        let message = format!("cannot install signal handlers: {err}");
        return fail(&message, args.json, ExitCode::FAILURE);
    }
    match watch(&settings, args, &stop) {
        Ok(code) => code,
        Err(err) => fail(&err, args.json, ExitCode::FAILURE),
    }
}

#[allow(clippy::too_many_lines)]
fn watch(
    settings: &Settings,
    args: &WatchArgs,
    stop: &Arc<AtomicBool>,
) -> Result<ExitCode, String> {
    // Before touching the receiver, so an unwritable path is reported at once.
    let log = settings
        .event_log
        .as_deref()
        .map(|path| {
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .map_err(|e| format!("cannot open event log '{}': {e}", path.display()))
        })
        .transpose()?;
    let opened = settings.open()?;
    let fs = opened.sample_rate_hz;
    let center = opened.center_freq_hz;
    let recording = matches!(settings.uri, DeviceUri::SigMf { .. });
    let simulated = settings.uri == DeviceUri::Sim;
    let recorded_start = opened.recorded_start_unix_s();

    let open_sessions = |time: TimeBase| {
        settings
            .decoders
            .iter()
            .map(|spec| {
                DecodeSession::for_iq(spec, fs, center, settings.target_hz(spec), time)
                    .map_err(|e| format!("{}: {e}", spec.id))
            })
            .collect::<Result<Vec<_>, _>>()
    };
    // Reject impossible tuning before announcing a start.
    let mut sessions = open_sessions(recorded_start.map_or(TimeBase::Relative, TimeBase::Utc))?;

    let mut arbiter = DeviceArbiter::new();
    arbiter.register_device(opened.device_info());
    let listen_hz = sessions[0]
        .channel_freqs_hz()
        .first()
        .copied()
        .unwrap_or(center);
    let mut config = WatchConfig::new(opened.id.clone(), settings.region, listen_hz);
    config.idle_sample_rate_hz = fs;
    config.decoder_ids = settings.decoders.iter().map(|d| d.id.to_string()).collect();
    let mut machine = WatchMachine::new(config).map_err(|e| e.to_string())?;

    let mut out = Output {
        device_id: opened.id.clone(),
        simulated,
        json: args.json,
        log,
        failed: None,
    };
    let started = machine
        .start(&mut arbiter, now_unix_s())
        .map_err(|e| e.to_string())?;
    let channels: Vec<Value> = settings
        .decoders
        .iter()
        .zip(&sessions)
        .map(|(spec, s)| json!({ "decoder": spec.id, "freqs_hz": s.channel_freqs_hz() }))
        .collect();
    out.machine_event(
        &started,
        &json!({ "lo_freq_hz": center, "sample_rate_hz": fs, "channels": channels }),
        &format!(
            "started on {} @ {listen_hz} Hz, {fs} S/s, decoders: {}",
            opened.id,
            settings
                .decoders
                .iter()
                .map(|d| d.id)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    );

    let status_every = ((settings.status_interval_secs * f64::from(fs)) as u64).max(1);
    let mut next_status = status_every;
    let mut totals = Totals::default();
    let mut first_block = true;
    let clock = Instant::now();
    let duration_s = args.ticks.map(f64::from);
    let streamed = if out.failed.is_some() {
        None
    } else {
        Some(stream_iq(
            opened.source,
            fs,
            duration_s,
            Some(stop.as_ref()),
            |iq: &[Complex32], first_sample_at| {
                if let (true, Some(t0)) = (first_block, first_sample_at) {
                    if let Ok(live) = open_sessions(TimeBase::Utc(t0)) {
                        sessions = live;
                    }
                }
                first_block = false;
                for session in &mut sessions {
                    let found = session.push_iq(iq);
                    totals.decoded += found.len() as u64;
                    out.decoded(&found);
                }
                totals.samples += iq.len() as u64;
                totals.power_samples += iq.len() as u64;
                totals.power_sum += iq.iter().map(|s| f64::from(s.norm_sqr())).sum::<f64>();
                if totals.samples >= next_status {
                    next_status += status_every;
                    totals.report(&mut out, fs);
                }
                if simulated {
                    // The simulator is instantaneous; run it at the speed of a receiver.
                    let due = Duration::from_secs_f64(totals.samples as f64 / f64::from(fs));
                    std::thread::sleep(due.saturating_sub(clock.elapsed()));
                }
                out.failed.is_none() && !stop.load(Ordering::SeqCst)
            },
        ))
    };

    for session in &mut sessions {
        let found = session.finish();
        totals.decoded += found.len() as u64;
        out.decoded(&found);
    }
    // What arrived since the last periodic status.
    if totals.power_samples > 0 {
        totals.report(&mut out, fs);
    }

    let stopped_by_signal = stop.load(Ordering::SeqCst);
    let complete = duration_s.is_some_and(|d| totals.samples >= (d * f64::from(fs)).round() as u64);
    let (reason, error) = match streamed {
        _ if stopped_by_signal => ("signal", None),
        Some(Err(err)) => ("source_error", Some(err)),
        _ if complete => ("ticks_completed", None),
        _ if recording => ("end_of_recording", None),
        None => ("output_closed", None),
        _ if out.failed.is_some() => ("output_closed", None),
        Some(Ok(_)) => (
            "source_lost",
            Some("the receiver stopped delivering samples".to_string()),
        ),
    };
    let stopped = machine
        .stop(&mut arbiter, now_unix_s())
        .map_err(|e| e.to_string())?;
    out.machine_event(
        &stopped,
        &json!({ "reason": reason, "error": error }),
        &format!("stopped ({reason})"),
    );
    if let Some(log) = out.log.as_ref() {
        log.sync_all()
            .map_err(|e| format!("cannot flush the event log: {e}"))?;
    }
    match error {
        Some(err) => Err(err),
        None => Ok(out.failed.unwrap_or(ExitCode::SUCCESS)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_example_config_is_valid() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("sentinel.example.toml");
        let settings = Settings::resolve(&WatchArgs {
            config: Some(path),
            ..WatchArgs::default()
        })
        .expect("example config");
        assert!(matches!(settings.uri, DeviceUri::RtlTcp { .. }));
        assert_eq!(settings.decoders[0].id, "aprs");
    }

    #[test]
    fn command_line_overrides_the_file() {
        let path = std::env::temp_dir().join(format!("cq-watch-cfg-{}.json", std::process::id()));
        std::fs::write(
            &path,
            r#"{"device":"rtl_tcp://127.0.0.1:1234","frequency_hz":144800000,"region":"itu-r2-us"}"#,
        )
        .expect("write");
        let settings = Settings::resolve(&WatchArgs {
            config: Some(path.clone()),
            device: Some("sim".to_string()),
            freq_hz: Some(144_390_000),
            ..WatchArgs::default()
        });
        let _ = std::fs::remove_file(path);
        let settings = settings.expect("settings");
        assert_eq!(settings.uri, DeviceUri::Sim);
        assert_eq!(settings.freq_hz, Some(144_390_000));
        assert_eq!(settings.region, ItuRegion::ItuR2Us);
    }
}
