//! `weak`: long spectrum averaging with drift compensation (see [`cq_dsp::drift`]).

use std::process::ExitCode;

use cq_dsp::drift::{DriftReport, DriftSearch, DriftSearchConfig, LIMIT_DETECTION_PROBABILITY};
use serde_json::{json, Value};

use crate::cli_ops::{open_channel, stream_iq, ChannelSource};
use crate::input::{open_decode_input, resolve_device_uri, DecodedInput, DeviceUri};
use crate::{stdout_exit_code, stdout_writeln};

/// How long a receiver is read without `--duration`.
const DEFAULT_DEVICE_SECONDS: f64 = 60.0;
const DEFAULT_SAMPLE_RATE_HZ: u32 = 2_048_000;

/// Arguments for `cq-sentinel weak`.
pub struct WeakArgs<'a> {
    pub freq_hz: Option<u64>,
    pub span_hz: f64,
    pub max_drift_hz_per_s: f64,
    pub bin_hz: Option<f64>,
    pub false_alarm_probability: f64,
    pub duration_s: Option<f64>,
    pub sample_rate: Option<u32>,
    pub input: Option<&'a str>,
    pub center_freq_hz: Option<u64>,
    pub device: Option<&'a str>,
    pub sigmf: Option<&'a str>,
    pub json_out: bool,
}

struct Outcome {
    report: DriftReport,
    source: String,
    /// Frequency the offsets count from: the middle of the searched span.
    span_center_hz: Option<f64>,
    sample_rate_hz: u32,
    simulated: bool,
    warning: Option<String>,
}

struct Opened {
    source: ChannelSource,
    id: String,
    sample_rate_hz: u32,
    /// Centre frequency of the samples, when known.
    center_hz: Option<u64>,
}

fn open(args: &WeakArgs<'_>) -> Result<Opened, String> {
    let uri = match args.input {
        Some(path) => DeviceUri::SigMf {
            path: path.to_string(),
        },
        None => resolve_device_uri(args.device, args.sigmf)?,
    };
    if let DeviceUri::SigMf { path } = &uri {
        let DecodedInput::Iq(reader) =
            open_decode_input(path, args.sample_rate, DEFAULT_SAMPLE_RATE_HZ)?
        else {
            return Err(format!("'{path}' is not an IQ recording"));
        };
        return Ok(Opened {
            id: format!("file:{path}"),
            sample_rate_hz: reader.sample_rate_hz(),
            center_hz: reader.center_freq_hz().or(args.center_freq_hz),
            source: ChannelSource::File(Box::new(reader)),
        });
    }
    let freq = args.freq_hz.ok_or("a receiver needs --freq")?;
    let opened = open_channel(&uri, Some(freq), freq, args.sample_rate, args.span_hz)?;
    Ok(Opened {
        source: opened.source,
        id: opened.id,
        sample_rate_hz: opened.sample_rate_hz,
        center_hz: Some(opened.center_freq_hz),
    })
}

fn run(args: &WeakArgs<'_>) -> Result<Outcome, String> {
    if args.sample_rate == Some(0) {
        return Err("--sample-rate must be greater than 0".to_string());
    }
    if args.duration_s.is_some_and(|d| !(d.is_finite() && d > 0.0)) {
        return Err("--duration must be finite and greater than 0".to_string());
    }
    let opened = open(args)?;
    let span_offset_hz = match (args.freq_hz, opened.center_hz) {
        (Some(freq), Some(center)) => freq as f64 - center as f64,
        (Some(_), None) => {
            return Err("the recording has no centre frequency: give --center-freq".to_string())
        }
        (None, _) => 0.0,
    };
    let mut search = DriftSearch::new(DriftSearchConfig {
        sample_rate_hz: f64::from(opened.sample_rate_hz),
        bin_hz: args.bin_hz,
        span_center_hz: span_offset_hz,
        span_hz: args.span_hz,
        max_drift_hz_per_s: args.max_drift_hz_per_s,
        false_alarm_probability: args.false_alarm_probability,
    })?;
    let duration_s = match opened.source {
        ChannelSource::Device(_) => Some(args.duration_s.unwrap_or(DEFAULT_DEVICE_SECONDS)),
        ChannelSource::File(_) => args.duration_s,
    };
    // Refuse now what could not be searched after minutes of capture.
    if let (ChannelSource::Device(_), Some(seconds)) = (&opened.source, duration_s) {
        search.check_duration(seconds)?;
    }
    let simulated = opened.id.starts_with("sim:");
    let mut pushed = Ok(());
    let streamed = stream_iq(
        opened.source,
        opened.sample_rate_hz,
        duration_s,
        None,
        |iq, _| {
            pushed = search.push(iq);
            pushed.is_ok()
        },
    )?;
    pushed?;
    let mut report = search.finish()?;
    // From the middle of the samples to the middle of the span.
    report.offset_hz -= span_offset_hz;
    Ok(Outcome {
        report,
        source: opened.id,
        span_center_hz: opened.center_hz.map(|c| c as f64 + span_offset_hz),
        sample_rate_hz: opened.sample_rate_hz,
        simulated,
        warning: duration_s.and_then(|d| streamed.shortfall(d)),
    })
}

fn round(v: f64, scale: f64) -> f64 {
    (v * scale).round() / scale
}

fn to_json(args: &WeakArgs<'_>, outcome: &Outcome) -> Value {
    let r = &outcome.report;
    let mut report = json!({
        "command": "weak",
        "source": outcome.source,
        "found": r.found,
        "falseAlarmProbability": r.false_alarm_probability,
        "falseAlarmThreshold": args.false_alarm_probability,
        "freqHz": outcome.span_center_hz.map(|c| round(c + r.offset_hz, 100.0)),
        "offsetHz": round(r.offset_hz, 100.0),
        "driftHzPerS": round(r.drift_hz_per_s, 1e5),
        "snrDb": r.snr_db.map(|v| round(v, 100.0)),
        "cn0DbHz": r.cn0_db_hz.map(|v| round(v, 100.0)),
        "limitCn0DbHz": round(r.limit_cn0_db_hz, 100.0),
        "limitDetectionProbability": LIMIT_DETECTION_PROBABILITY,
        "binHz": round(r.bin_hz, 1e4),
        "snrBandwidthHz": round(r.noise_bandwidth_hz, 1e4),
        "spanHz": args.span_hz,
        "maxDriftHzPerS": args.max_drift_hz_per_s,
        "frames": r.frames,
        "durationS": round(r.duration_s, 1000.0),
        "cells": r.cells,
        "driftSteps": r.drift_steps,
        "sampleRateHz": outcome.sample_rate_hz,
    });
    if outcome.simulated {
        report["simulated"] = json!(true);
    }
    if let Some(warning) = &outcome.warning {
        report["warning"] = json!(warning);
    }
    report
}

fn to_line(outcome: &Outcome) -> String {
    let r = &outcome.report;
    let at = match outcome.span_center_hz {
        Some(center) => format!("{:.1} Hz", center + r.offset_hz),
        None => format!("{:+.1} Hz", r.offset_hz),
    };
    let level = match (r.cn0_db_hz, r.snr_db) {
        (Some(cn0), Some(snr)) => format!(
            "C/N0 {cn0:.1} dB-Hz ({snr:+.1} dB in {:.2} Hz)",
            r.noise_bandwidth_hz
        ),
        _ => "not above the noise".to_string(),
    };
    let what = if r.found {
        "found"
    } else {
        "nothing found, strongest"
    };
    let simulated = if outcome.simulated { "SIMULATED " } else { "" };
    format!(
        "weak: {simulated}{what} {at} drift {:+.4} Hz/s {level} pfa {:.2e} | limit {:.1} dB-Hz, {:.0} s, {} cells",
        r.drift_hz_per_s,
        r.false_alarm_probability,
        r.limit_cn0_db_hz,
        r.duration_s,
        r.cells
    )
}

pub fn cmd_weak(args: &WeakArgs<'_>) -> ExitCode {
    let outcome = match run(args) {
        Ok(outcome) => outcome,
        Err(error) => {
            if args.json_out {
                let _ = stdout_writeln(&json!({ "command": "weak", "error": error }).to_string());
            } else {
                eprintln!("cq-sentinel weak: {error}");
            }
            return ExitCode::FAILURE;
        }
    };
    let status = if args.json_out {
        stdout_writeln(&to_json(args, &outcome).to_string())
    } else {
        if let Some(warning) = &outcome.warning {
            eprintln!("cq-sentinel weak: {warning}");
        }
        stdout_writeln(&to_line(&outcome))
    };
    stdout_exit_code(status)
}
