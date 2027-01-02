//! `cq-sentinel` — Single-binary CLI, MCP server, autonomous watch daemon, and CQ Studio backend.

mod access;
mod cli_ops;
mod daemon;
mod daemon_rf;
mod daemon_studio;
mod detect;
mod doctor;
mod frontend;
mod georef;
mod history;
mod input;
mod mcp;
mod mcp_http;
mod pictures;
mod satellites;
mod sentinel_cli;
mod serve;
mod serve_decoders;
mod signals;
mod station;
mod watch;
mod weak;
mod ws;

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use cq_protocol::DEFAULT_RIGCTL_PORT;

/// Outcome of writing to stdout without panicking on `BrokenPipe`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StdoutStatus {
    Ok,
    BrokenPipe,
    Error,
}

/// Write a single line to stdout, converting `io::ErrorKind::BrokenPipe` into
/// [`StdoutStatus::BrokenPipe`] instead of panicking with exit code `101`.
pub(crate) fn stdout_writeln(line: &str) -> StdoutStatus {
    let mut out = std::io::stdout().lock();
    match writeln!(out, "{line}").and_then(|()| out.flush()) {
        Ok(()) => StdoutStatus::Ok,
        Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => StdoutStatus::BrokenPipe,
        Err(err) => {
            let _ = writeln!(std::io::stderr(), "cq-sentinel: stdout write error: {err}");
            StdoutStatus::Error
        }
    }
}

/// Map a [`StdoutStatus`] to an [`ExitCode`] for one-shot commands.
pub(crate) fn stdout_exit_code(status: StdoutStatus) -> ExitCode {
    match status {
        StdoutStatus::Ok | StdoutStatus::BrokenPipe => ExitCode::SUCCESS,
        StdoutStatus::Error => ExitCode::FAILURE,
    }
}

/// Parse a frequency in Hz accepting plain integers, `_` separators, and SI suffixes
/// (`Hz`, `k`/`kHz`, `M`/`MHz`, `G`/`GHz`), e.g. `144.8M`, `12.5k`, `1090MHz`, `145_775_000`.
pub(crate) fn parse_freq_hz(raw: &str) -> Result<u64, String> {
    let val = parse_freq_f64(raw)?;
    if val < 1.0 || val > u64::MAX as f64 {
        return Err(format!("frequency '{raw}' is out of range"));
    }
    Ok(val.round() as u64)
}

/// Parse a floating-point frequency in Hz with optional SI suffixes.
pub(crate) fn parse_freq_f64(raw: &str) -> Result<f64, String> {
    let cleaned = raw.trim().replace(['_', ' '], "");
    if cleaned.is_empty() {
        return Err("frequency cannot be empty".to_string());
    }
    let lower = cleaned.to_ascii_lowercase();
    let (num_str, mult) = if let Some(s) = lower.strip_suffix("ghz") {
        (s, 1_000_000_000.0)
    } else if let Some(s) = lower.strip_suffix("mhz") {
        (s, 1_000_000.0)
    } else if let Some(s) = lower.strip_suffix("khz") {
        (s, 1_000.0)
    } else if let Some(s) = lower.strip_suffix("hz") {
        (s, 1.0)
    } else if let Some(s) = lower.strip_suffix('g') {
        (s, 1_000_000_000.0)
    } else if let Some(s) = lower.strip_suffix('m') {
        (s, 1_000_000.0)
    } else if let Some(s) = lower.strip_suffix('k') {
        (s, 1_000.0)
    } else {
        (lower.as_str(), 1.0)
    };
    let value: f64 = num_str
        .parse()
        .map_err(|_| format!("invalid frequency '{raw}' (examples: 144.8M, 12.5k, 145775000)"))?;
    if !value.is_finite() || value <= 0.0 {
        return Err(format!("frequency '{raw}' must be positive and finite"));
    }
    Ok(value * mult)
}

#[derive(Debug, Parser)]
#[command(
    name = "cq-sentinel",
    version,
    about = "CQ Sentinel — single-binary Rust SDR CLI, MCP server, watch daemon, and CQ Studio backend"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Diagnose host USB/udev/kernel RTL-SDR state and run engine self-tests.
    Doctor {
        /// Emit deterministic JSON (`DoctorReport`).
        #[arg(long)]
        json: bool,
        /// Emit a non-destructive remediation plan (safe dry-run).
        #[arg(long)]
        fix: bool,
    },
    /// Sweep spectrum range and report noise floor + peaks.
    Spectrum {
        /// Center frequency in Hz (or with suffix, e.g. `144.8M`, `1090M`).
        #[arg(long, default_value_t = 145_775_000, value_parser = parse_freq_hz)]
        freq: u64,
        /// Sample rate in Hz.
        #[arg(long, alias = "rate", default_value_t = 2_048_000)]
        sample_rate: u32,
        /// FFT size.
        #[arg(long, default_value_t = 1024)]
        fft_size: usize,
        /// Number of top peaks to emit.
        #[arg(long, default_value_t = 8)]
        top_k: usize,
        /// SDR backend URI (`sim`, `rtlsdr://[index][?gain=..&ppm=..&bias_tee=..]` (native USB, no extra libraries), `rtl_tcp://host:port`, `pluto://host:port`, `spyserver://host:port`, `sigmf://path`).
        #[arg(long)]
        device: Option<String>,
        /// Optional `SigMF` recording to replay instead of `SimDevice`.
        #[arg(long)]
        sigmf: Option<String>,
        /// Emit JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Demodulate a frequency to audio / WAV.
    Tune {
        /// Target frequency in Hz (or with suffix, e.g. `145.5M`, `7.074M`).
        #[arg(long, default_value_t = 145_775_000, value_parser = parse_freq_hz)]
        freq: u64,
        /// Demodulation mode (wfm, `wfm_us`, nfm, am, sam, usb, lsb, cw).
        #[arg(long, default_value = "nfm")]
        mode: String,
        /// Sample rate in Hz.
        #[arg(long, alias = "rate", default_value_t = 2_048_000)]
        sample_rate: u32,
        /// Capture duration in seconds.
        #[arg(long, default_value_t = 0.25)]
        duration: f64,
        /// Optional output WAV path.
        #[arg(long)]
        output: Option<String>,
        /// SDR backend URI (`sim`, `rtlsdr://[index][?gain=..&ppm=..&bias_tee=..]` (native USB, no extra libraries), `rtl_tcp://host:port`, `pluto://host:port`, `spyserver://host:port`, `sigmf://path`).
        #[arg(long)]
        device: Option<String>,
        /// Optional `SigMF` recording to replay instead of `SimDevice`.
        #[arg(long)]
        sigmf: Option<String>,
        /// Emit JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Scan a band and emit peaks exceeding threshold.
    Scan {
        /// Range start frequency in Hz (or with suffix, e.g. `144M`).
        #[arg(long, default_value_t = 144_000_000, value_parser = parse_freq_hz)]
        start: u64,
        /// Range end frequency in Hz (or with suffix, e.g. `146M`).
        #[arg(long, default_value_t = 146_000_000, value_parser = parse_freq_hz)]
        end: u64,
        /// Sample rate in Hz.
        #[arg(long, alias = "rate", default_value_t = 2_048_000)]
        sample_rate: u32,
        /// Detection threshold above noise floor in dB.
        #[arg(long, default_value_t = 6.0)]
        threshold_db: f32,
        /// SDR backend URI (`sim`, `rtlsdr://[index][?gain=..&ppm=..&bias_tee=..]` (native USB, no extra libraries), `rtl_tcp://host:port`, `pluto://host:port`, `spyserver://host:port`, `sigmf://path`).
        #[arg(long)]
        device: Option<String>,
        /// Optional `SigMF` recording to replay instead of `SimDevice`.
        #[arg(long)]
        sigmf: Option<String>,
        /// Emit NDJSON output.
        #[arg(long)]
        json: bool,
    },
    /// Average the spectrum along drift paths to find a very weak carrier, or bound it.
    Weak {
        /// Centre of the searched span in Hz (or with suffix; defaults to recording's centre).
        #[arg(long, value_parser = parse_freq_hz)]
        freq: Option<u64>,
        /// Width of the searched span in Hz. A carrier has to stay inside it.
        #[arg(long, default_value_t = 5_000.0)]
        span: f64,
        /// Largest drift searched, in Hz per second, either way. 0 is plain averaging.
        #[arg(long, default_value_t = 1.0)]
        max_drift: f64,
        /// Bin width in Hz (default: 1, or wider for a large --max-drift).
        #[arg(long)]
        bin: Option<f64>,
        /// False-alarm probability of the whole search below which a carrier counts as found.
        #[arg(long, default_value_t = 0.001)]
        pfa: f64,
        /// Seconds to use. Receivers default to 60 s, recordings to their full length.
        #[arg(long)]
        duration: Option<f64>,
        /// Sample rate in Hz (default: the recording's, or 2048000).
        #[arg(long, alias = "rate")]
        sample_rate: Option<u32>,
        /// Offline IQ file (`SigMF` `.sigmf-meta`/`.sigmf-data`, or raw `cu8`/`cf32`/`ci16`).
        #[arg(long, conflicts_with_all = ["device", "sigmf"])]
        input: Option<String>,
        /// Centre frequency of a raw IQ file in Hz.
        #[arg(long, requires = "input")]
        center_freq: Option<u64>,
        /// SDR backend URI, as for `spectrum`.
        #[arg(long)]
        device: Option<String>,
        /// `SigMF` recording to replay instead of a receiver.
        #[arg(long)]
        sigmf: Option<String>,
        /// Emit JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Run a clean-room digital protocol decoder.
    Decode {
        /// Decoder ID (e.g., aprs, adsb, ais, acars, cw, pocsag, ft8, ft4, noaa-apt).
        #[arg(long, alias = "protocol", default_value = "aprs")]
        decoder: String,
        /// Offline input file path (WAV PCM16/F32, `SigMF` `.sigmf-meta`/`.sigmf-data`, or raw `cu8`/`cf32`/`ci16`).
        #[arg(long)]
        input: Option<String>,
        /// Sample rate in Hz (overrides input metadata or decoder default).
        #[arg(long, alias = "rate")]
        sample_rate: Option<u32>,
        /// Signal frequency in Hz (or with suffix, e.g. `144.8M`; USB dial for FT8/FT4).
        #[arg(long, value_parser = parse_freq_hz)]
        freq: Option<u64>,
        /// `LoRa` sync word to accept: 0x12 (private networks, the default), 0x34 (`LoRaWAN`),
        /// another 0xNN, or `any`.
        #[arg(long)]
        sync_word: Option<String>,
        /// `LoRa` spreading factor, 7 (the default) to 12. It has to match the transmitter.
        #[arg(long = "sf", alias = "spreading-factor")]
        spreading_factor: Option<u8>,
        /// `LoRa` bandwidth in Hz: 31250, 62500, 125000 (the default), 250000 or 500000.
        #[arg(long = "bw", alias = "bandwidth")]
        bandwidth_hz: Option<u32>,
        /// Centre frequency of the IQ recording in Hz (or with suffix), when its metadata does not say.
        #[arg(long, value_parser = parse_freq_hz)]
        center_freq: Option<u64>,
        /// UTC time of the recording's first sample, e.g. `2026-01-31T12:00:00Z`.
        #[arg(long)]
        start_utc: Option<String>,
        /// How long to receive, in ms. Devices default to 10 s (FT8: 30 s, FT4: 15 s),
        /// recordings to their full length.
        #[arg(long)]
        duration_ms: Option<u64>,
        /// Save received pictures in this directory: one PNG per channel and, from channels 1
        /// and 2, the 221 colour composite, raw and corrected for Earth curvature (meteor-lrpt).
        #[arg(long)]
        image_dir: Option<PathBuf>,
        /// TLE file of the satellite: also save the corrected composite with coastlines and
        /// borders. Needs --image-dir and, for a recording without a date, --start-utc.
        #[arg(long, requires = "image_dir")]
        tle: Option<PathBuf>,
        /// List available decoders and their implementation status.
        #[arg(long)]
        list: bool,
        /// SDR backend URI (`sim`, `rtlsdr://[index][?gain=..&ppm=..&bias_tee=..]` (native USB, no extra libraries), `rtl_tcp://host:port`, `pluto://host:port`, `spyserver://host:port`, `sigmf://path`).
        #[arg(long)]
        device: Option<String>,
        /// Optional `SigMF` recording to replay instead of `SimDevice`.
        #[arg(long)]
        sigmf: Option<String>,
        /// Emit JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Predict satellite passes with SGP4 + Doppler scheduling.
    Sat {
        /// TLE file with current elements for one or more satellites. Required unless `--demo`.
        #[arg(long)]
        tle: Option<String>,
        /// Satellite name or NORAD ID to pick from the TLE file.
        #[arg(long)]
        satellite: Option<String>,
        /// Show an example with built-in January 2025 NOAA 19 elements (not a real prediction).
        #[arg(long)]
        demo: bool,
        /// Predict even if the elements are more than 14 days old.
        #[arg(long)]
        allow_stale: bool,
        /// Prediction start in UTC, e.g. `2026-01-31T12:00:00Z` (defaults to now).
        #[arg(long)]
        start: Option<String>,
        /// Observer latitude in degrees (defaults to Madrid 40.4168 with a warning).
        #[arg(long, allow_negative_numbers = true)]
        lat: Option<f64>,
        /// Observer longitude in degrees (defaults to Madrid -3.7038 with a warning).
        #[arg(long, allow_negative_numbers = true)]
        lon: Option<f64>,
        /// Observer altitude in meters.
        #[arg(long, default_value_t = 667.0, allow_negative_numbers = true)]
        alt: f64,
        /// Prediction window in hours.
        #[arg(long, default_value_t = 24.0)]
        hours: f64,
        /// Minimum elevation angle in degrees.
        #[arg(long, default_value_t = 10.0)]
        min_el: f64,
        /// Nominal downlink frequency in Hz (or with suffix, e.g. `137.9M`).
        #[arg(long, default_value_t = 137_900_000.0, value_parser = parse_freq_f64)]
        downlink_hz: f64,
        /// Emit JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Record IQ to `SigMF` v1.0.0 with optional pre-trigger Instant Replay dump.
    Record {
        /// Center frequency in Hz (or with suffix; default 145.775M). A `SigMF` source keeps the
        /// frequency it was recorded at.
        #[arg(long, value_parser = parse_freq_hz)]
        freq: Option<u64>,
        /// Sample rate in Hz.
        #[arg(long, alias = "rate", default_value_t = 2_048_000)]
        sample_rate: u32,
        /// Recording duration in seconds, up to 3600. IQ is streamed to disk (4 bytes per
        /// sample: about 7.4 GB for 900 s at 2.048 MSPS). Ctrl-C / SIGTERM stops early.
        #[arg(long, default_value_t = 0.25)]
        duration: f64,
        /// Output stem or `.sigmf-meta` path.
        #[arg(long, default_value = "capture")]
        output: String,
        /// Optional pre-trigger replay window (15..=60 s).
        #[arg(long)]
        replay_secs: Option<u32>,
        /// SDR backend URI (`sim`, `rtlsdr://[index][?gain=..&ppm=..&bias_tee=..]` (native USB, no extra libraries), `rtl_tcp://host:port`, `pluto://host:port`, `spyserver://host:port`, `sigmf://path`).
        #[arg(long)]
        device: Option<String>,
        /// Optional `SigMF` recording to replay instead of `SimDevice`.
        #[arg(long)]
        sigmf: Option<String>,
        /// Emit JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Receive continuously and report what the decoders hear, until SIGTERM / Ctrl-C.
    Watch {
        /// TOML or JSON config file. Options given on the command line override it.
        #[arg(long)]
        config: Option<PathBuf>,
        /// Signal frequency in Hz (defaults to each decoder's standard frequency).
        #[arg(long)]
        freq: Option<u64>,
        /// Sample rate in Hz (default 2048000).
        #[arg(long, alias = "rate")]
        sample_rate: Option<u32>,
        /// Stop after this many seconds of received signal (default: run until stopped).
        #[arg(long)]
        ticks: Option<u32>,
        /// Set here or in the config; defaults to a plugged-in RTL-SDR. `rtlsdr://[index][?gain=..&ppm=..&bias_tee=..]` (native USB, no extra libraries), `rtl_tcp://host:port`, `pluto://host:port`, `spyserver://host:port`, `sigmf://path`, or `sim` for synthetic test data.
        #[arg(long)]
        device: Option<String>,
        /// Optional JSONL event log output path.
        #[arg(long)]
        log: Option<PathBuf>,
        /// Emit NDJSON output.
        #[arg(long)]
        json: bool,
    },
    /// Watch with the running `serve` daemon's receiver: sweep a range, or hold one window.
    Sentinel(sentinel_cli::SentinelArgs),
    /// Start native RX-only MCP server over stdio JSON-RPC 2.0, or over HTTP with `--http`.
    Mcp {
        /// Serve MCP over Streamable HTTP at `/mcp` instead of stdio (default `127.0.0.1:5260`).
        /// Requires a token in the `CQ_MCP_TOKEN` environment variable. Plain HTTP, no TLS.
        #[arg(long, value_name = "ADDR:PORT", num_args = 0..=1,
              default_missing_value = mcp_http::DEFAULT_ADDR)]
        http: Option<String>,
        /// With `--http`: also accept this `Host` name, e.g. the name a reverse proxy is
        /// reached by (repeatable). `localhost` and loopback addresses are always accepted.
        #[arg(long, value_name = "HOST", requires = "http")]
        allow_host: Vec<String>,
        /// With `--http`: also accept requests carrying this `Origin` (repeatable). Loopback
        /// origins and clients without an `Origin` are always accepted.
        #[arg(long, value_name = "ORIGIN", requires = "http")]
        allow_origin: Vec<String>,
        /// Run standalone on this SDR backend (`sim`, `rtlsdr://[index][?gain=..&ppm=..&bias_tee=..]` (native USB, no extra libraries), `rtl_tcp://host:port`, `pluto://host:port`, `spyserver://host:port`, `sigmf://path`).
        /// Without it, RF tools use the running `cq-sentinel serve` daemon, which owns the receiver.
        #[arg(long)]
        device: Option<String>,
        /// Use the daemon at this `ws://host:port` instead of the one in `session.json`.
        /// Its token, if it has one, is read from `CQ_SERVE_TOKEN`.
        #[arg(long, conflicts_with = "device")]
        server: Option<String>,
        /// Initial sample rate in Hz (used when opening live SDR backends or `sim`).
        #[arg(long, alias = "rate", default_value_t = 2_048_000)]
        sample_rate: u32,
        /// Allow loopback-only TX actions (real RF TX remains strictly blocked).
        #[arg(long)]
        allow_loopback_tx: bool,
        /// Optional override path for the daemon's `session.json`.
        #[arg(long)]
        session: Option<PathBuf>,
        /// Compatibility flag (stdio output is always JSON-RPC).
        #[arg(long)]
        json: bool,
    },
    /// Start CQ Studio drop-in WebSocket + Thin-Stream backend and `rigctl` TCP server.
    ///
    /// Clients must present the token in the `CQ_SERVE_TOKEN` environment variable, if set.
    /// Binding outside loopback requires it.
    Serve {
        /// Also accept browser pages from this origin, e.g. `https://studio.example`
        /// (repeatable). Loopback pages, the desktop app and clients without an `Origin` are
        /// always accepted.
        #[arg(long, value_name = "ORIGIN")]
        allow_origin: Vec<String>,
        /// Without a token, also accept this `Host` name, e.g. the name a reverse proxy uses
        /// (repeatable). Loopback names are always accepted.
        #[arg(long, value_name = "NAME")]
        allow_host: Vec<String>,
        /// Allow a non-loopback `--rigctl-host`. `rigctl` has no authentication.
        #[arg(long)]
        allow_unauthenticated_rigctl: bool,
        /// Replay a `sigmf://` recording (or one loaded later) in a loop instead of stopping at
        /// its end.
        #[arg(long = "loop")]
        loop_recordings: bool,
        /// WebSocket bind host.
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        /// WebSocket bind port.
        #[arg(long, default_value_t = 5259)]
        port: u16,
        /// `rigctl` TCP bind host.
        #[arg(long, default_value = "127.0.0.1")]
        rigctl_host: String,
        /// `rigctl` TCP bind port.
        #[arg(long, default_value_t = DEFAULT_RIGCTL_PORT)]
        rigctl_port: u16,
        /// Disable `rigctl` TCP server.
        #[arg(long)]
        no_rigctl: bool,
        /// Station latitude in degrees, sent to every client. No default; needs `--lon`.
        #[arg(long, allow_negative_numbers = true, requires = "lon")]
        lat: Option<f64>,
        /// Station longitude in degrees; needs `--lat`.
        #[arg(long, allow_negative_numbers = true, requires = "lat")]
        lon: Option<f64>,
        /// Station as a 4 or 6 character Maidenhead locator, instead of `--lat` and `--lon`.
        #[arg(long, conflicts_with_all = ["lat", "lon"])]
        locator: Option<String>,
        /// TOML or JSON config file, as for `watch`. Only its station location (`latitude` and
        /// `longitude`, or `locator`) is used; the options above override it.
        #[arg(long)]
        config: Option<PathBuf>,
        /// Wrap binary frames in `ThinStreamPacket` envelopes and emit `u8`-quantized `SFFT`.
        #[arg(long)]
        thin_stream: bool,
        /// Target spectrum update rate in FPS (`1..=120`; defaults to 20 with `--thin-stream`, 30 otherwise).
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=120))]
        spectrum_fps: Option<u32>,
        /// SDR backend URI; defaults to a plugged-in RTL-SDR (`rtlsdr://[index][?gain=..&ppm=..&bias_tee=..]` (native USB, no extra libraries), `rtl_tcp://host:port`, `pluto://host:port`, `spyserver://host:port`, `sigmf://path`, or `sim` for synthetic test data).
        #[arg(long)]
        device: Option<String>,
        /// Initial center frequency in Hz (or with suffix, e.g. `144.8M`).
        #[arg(long, value_parser = parse_freq_hz)]
        freq: Option<u64>,
        /// Initial sample rate in Hz.
        #[arg(long, alias = "rate")]
        sample_rate: Option<u32>,
        /// Optional override path for `session.json` discovery file.
        #[arg(long)]
        session: Option<PathBuf>,
        /// Emit JSON ready record on stdout after binding sockets.
        #[arg(long)]
        json: bool,
    },
}

#[allow(clippy::too_many_lines)]
fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    match cli.command {
        Commands::Doctor { json, fix } => {
            let report = doctor::build_doctor_report(fix);
            let write_status = if json {
                match serde_json::to_string_pretty(&report) {
                    Ok(out) => stdout_writeln(&out),
                    Err(err) => {
                        eprintln!("failed to serialize doctor report: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                doctor::print_doctor_human(&report)
            };
            match write_status {
                StdoutStatus::BrokenPipe => ExitCode::SUCCESS,
                StdoutStatus::Error => ExitCode::FAILURE,
                StdoutStatus::Ok => {
                    if report.healthy {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    }
                }
            }
        }
        Commands::Spectrum {
            freq,
            sample_rate,
            fft_size,
            top_k,
            device,
            sigmf,
            json,
        } => cli_ops::cmd_spectrum(
            freq,
            sample_rate,
            fft_size,
            top_k,
            device.as_deref(),
            sigmf.as_deref(),
            json,
        ),
        Commands::Tune {
            freq,
            mode,
            sample_rate,
            duration,
            output,
            device,
            sigmf,
            json,
        } => cli_ops::cmd_tune(
            freq,
            &mode,
            sample_rate,
            duration,
            output.as_deref(),
            device.as_deref(),
            sigmf.as_deref(),
            json,
        ),
        Commands::Scan {
            start,
            end,
            sample_rate,
            threshold_db,
            device,
            sigmf,
            json,
        } => cli_ops::cmd_scan(
            start,
            end,
            sample_rate,
            threshold_db,
            device.as_deref(),
            sigmf.as_deref(),
            json,
        ),
        Commands::Weak {
            freq,
            span,
            max_drift,
            bin,
            pfa,
            duration,
            sample_rate,
            input,
            center_freq,
            device,
            sigmf,
            json,
        } => weak::cmd_weak(&weak::WeakArgs {
            freq_hz: freq,
            span_hz: span,
            max_drift_hz_per_s: max_drift,
            bin_hz: bin,
            false_alarm_probability: pfa,
            duration_s: duration,
            sample_rate,
            input: input.as_deref(),
            center_freq_hz: center_freq,
            device: device.as_deref(),
            sigmf: sigmf.as_deref(),
            json_out: json,
        }),
        Commands::Decode {
            decoder,
            input,
            sample_rate,
            freq,
            sync_word,
            spreading_factor,
            bandwidth_hz,
            center_freq,
            start_utc,
            duration_ms,
            image_dir,
            tle,
            list,
            device,
            sigmf,
            json,
        } => cli_ops::cmd_decode(&cli_ops::DecodeArgs {
            decoder: &decoder,
            input: input.as_deref(),
            sample_rate,
            freq_hz: freq,
            sync_word: sync_word.as_deref(),
            spreading_factor,
            bandwidth_hz,
            center_freq_hz: center_freq,
            start_utc: start_utc.as_deref(),
            duration_ms,
            image_dir: image_dir.as_deref(),
            tle: tle.as_deref(),
            list,
            device: device.as_deref(),
            sigmf: sigmf.as_deref(),
            json_out: json,
        }),
        Commands::Sat {
            tle,
            satellite,
            demo,
            allow_stale,
            start,
            lat,
            lon,
            alt,
            hours,
            min_el,
            downlink_hz,
            json,
        } => {
            if lat.is_none() || lon.is_none() {
                eprintln!(
                    "cq-sentinel sat: warning: using default observer location (Madrid 40.4168, -3.7038); pass --lat and --lon for your QTH"
                );
            }
            cli_ops::cmd_sat(&cli_ops::SatArgs {
                tle_file: tle.as_deref(),
                satellite: satellite.as_deref(),
                demo,
                allow_stale,
                start_utc: start.as_deref(),
                lat_deg: lat.unwrap_or(40.4168),
                lon_deg: lon.unwrap_or(-3.7038),
                alt_m: alt,
                hours,
                min_el_deg: min_el,
                downlink_hz,
                json_out: json,
            })
        }
        Commands::Record {
            freq,
            sample_rate,
            duration,
            output,
            replay_secs,
            device,
            sigmf,
            json,
        } => cli_ops::cmd_record(
            freq,
            sample_rate,
            duration,
            &output,
            replay_secs,
            device.as_deref(),
            sigmf.as_deref(),
            json,
        ),
        Commands::Watch {
            config,
            freq,
            sample_rate,
            ticks,
            device,
            log,
            json,
        } => watch::run_watch(&watch::WatchArgs {
            config,
            freq_hz: freq,
            sample_rate_hz: sample_rate,
            ticks,
            device,
            log,
            json,
        }),
        Commands::Sentinel(args) => sentinel_cli::run(&args),
        Commands::Mcp {
            http,
            allow_host,
            allow_origin,
            device,
            server,
            sample_rate,
            allow_loopback_tx,
            session,
            json: _,
        } => {
            let options = mcp::McpOptions {
                allow_loopback_tx,
                session_path: session,
                server_url: server.as_deref(),
                device: device.as_deref(),
                sample_rate_hz: sample_rate,
            };
            match http {
                Some(addr) => mcp_http::run(options, &addr, &allow_origin, &allow_host),
                None => mcp::run_mcp_stdio(options),
            }
        }
        Commands::Serve {
            allow_origin,
            allow_host,
            allow_unauthenticated_rigctl,
            loop_recordings,
            host,
            port,
            rigctl_host,
            rigctl_port,
            no_rigctl,
            thin_stream,
            spectrum_fps,
            lat,
            lon,
            locator,
            config,
            device,
            freq,
            sample_rate,
            session,
            json,
        } => serve::run_serve(serve::ServeConfig {
            token: match access::token_from_env() {
                Ok(token) => token,
                Err(err) => {
                    eprintln!("cq-sentinel serve: {err}");
                    return ExitCode::FAILURE;
                }
            },
            station: match station::resolve(
                &station::Location {
                    lat_deg: lat,
                    lon_deg: lon,
                    locator,
                },
                config.as_deref(),
            ) {
                Ok(station) => station,
                Err(err) => return serve::emit_serve_err(&err, json),
            },
            allow_origins: allow_origin,
            allow_hosts: allow_host,
            allow_unauthenticated_rigctl,
            loop_recordings,
            ws_host: host,
            ws_port: port,
            rigctl_host,
            rigctl_port,
            enable_rigctl: !no_rigctl,
            thin_stream,
            spectrum_fps,
            session_path: session,
            json_ready: json,
            device,
            center_freq_hz: freq,
            sample_rate_hz: sample_rate,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_human_readable_frequencies() {
        assert_eq!(parse_freq_hz("144.8M").unwrap(), 144_800_000);
        assert_eq!(parse_freq_hz("144.8MHz").unwrap(), 144_800_000);
        assert_eq!(parse_freq_hz("1090m").unwrap(), 1_090_000_000);
        assert_eq!(parse_freq_hz("12.5k").unwrap(), 12_500);
        assert_eq!(parse_freq_hz("7074kHz").unwrap(), 7_074_000);
        assert_eq!(parse_freq_hz("1.2G").unwrap(), 1_200_000_000);
        assert_eq!(parse_freq_hz("145_775_000").unwrap(), 145_775_000);
        assert_eq!(parse_freq_hz("145775000Hz").unwrap(), 145_775_000);
        assert!(parse_freq_hz("").is_err());
        assert!(parse_freq_hz("0").is_err());
        assert!(parse_freq_hz("-10M").is_err());
        assert!(parse_freq_hz("abcM").is_err());
    }
}
