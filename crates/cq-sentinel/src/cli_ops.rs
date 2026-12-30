//! One-shot and streaming CLI subcommands (`spectrum`, `tune`, `scan`, `decode`, `record`, `sat`).

use std::collections::BTreeSet;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cq_decoders::lora::LoraModulation;
use cq_decoders::meteor_lrpt::{MsuMrImager, MsuMrOutput};
use cq_decoders::{DecodedEvent, DecoderKind, DecoderRegistry, DecoderSpec, DecoderStatus};
use cq_dsp::{
    bin_to_freq_hz, identify_with_spectrum, mean_power_dbfs, peak_power_dbfs, AutoIdReport,
    SpectrumConfig, SpectrumEngine, WindowType,
};
use cq_engine::{
    generate_doppler_schedule, predict_passes, AudioFormat, Bandplan, InstantReplayBuffer,
    InstantReplayConfig, ObserverLocation, PassWindow, Tle, WavWriter,
};
use cq_hw::{
    HwError, SampleClock, SdrBackend, SigMfDataType, SigMfSink, SigMfSource, TxSafetyInterlock,
    MAX_CLOCK_LAG_S,
};
use cq_protocol::{DeviceInfo, DeviceRole, ItuRegion};
use num_complex::Complex32;
use serde_json::{json, Map, Value};

use crate::frontend::{
    format_utc, parse_utc, plan_lo_hz, AudioReceiver, DecodeSession, ReceiveMode, SlotStats,
    TimeBase, AUDIO_RATE_HZ,
};
use crate::input::{
    open_decode_input, open_device, resolve_device_uri, DecodedInput, DeviceUri, IqFileReader,
};
use crate::pictures::{MapSource, PictureWriter};
use crate::signals;
use crate::{stdout_exit_code, stdout_writeln, StdoutStatus};

const STREAM_CHUNK_SAMPLES: usize = 65_536;

/// Sample rate used when neither the user nor the recording says otherwise.
const DEFAULT_IQ_SAMPLE_RATE_HZ: u32 = 2_048_000;

/// Capture discarded after tuning a real receiver: old samples in flight plus PLL/AGC settling.
const SETTLE_SECONDS: f64 = 0.1;

/// IQ blocks buffered between the capture thread and the decoder (20 ms each).
const CAPTURE_QUEUE_BLOCKS: usize = 250;
/// How often a waiting stream checks whether it was asked to stop.
const STOP_POLL: Duration = Duration::from_millis(100);

/// TLE age in days above which predictions are flagged, and refused.
const TLE_WARN_DAYS: f64 = 3.0;
const TLE_MAX_DAYS: f64 = 14.0;
/// Longest `record --duration`. A satellite pass is at most about 20 minutes.
const MAX_RECORD_SECONDS: f64 = 3_600.0;
/// Exit status of a `record` cut short by SIGTERM / Ctrl-C (files are still finalized).
const EXIT_INTERRUPTED: u8 = 130;

/// What `record` tunes a receiver to without `--freq`.
const DEFAULT_RECORD_FREQ_HZ: u64 = 145_775_000;

/// Arguments for `cq-sentinel decode`.
pub struct DecodeArgs<'a> {
    pub decoder: &'a str,
    pub input: Option<&'a str>,
    pub sample_rate: Option<u32>,
    pub freq_hz: Option<u64>,
    /// `LoRa` sync word, as given on the command line.
    pub sync_word: Option<&'a str>,
    /// `LoRa` spreading factor and bandwidth, `None` for the decoder's default.
    pub spreading_factor: Option<u8>,
    pub bandwidth_hz: Option<u32>,
    pub center_freq_hz: Option<u64>,
    pub start_utc: Option<&'a str>,
    pub duration_ms: Option<u64>,
    /// Where to save pictures.
    pub image_dir: Option<&'a Path>,
    /// Orbital elements, to draw a map on the pictures.
    pub tle: Option<&'a Path>,
    pub list: bool,
    pub device: Option<&'a str>,
    pub sigmf: Option<&'a str>,
    pub json_out: bool,
}

/// NOAA 19 elements from January 2025, used only by the explicit `sat --demo` mode.
pub const SAMPLE_NOAA19_TLE: &str = "\
NOAA 19
1 33591U 09005A   25001.50000000  .00000072  00000-0  64642-4 0  9993
2 33591  99.1886  17.4201 0014242 292.1112  67.8551 14.12500682820999";

/// Open a backend resolved from optional `--device` / `--sigmf` flags, defaulting to `SimDevice`.
pub fn open_source(
    device: Option<&str>,
    sigmf_path: Option<&str>,
    center_freq_hz: u64,
    sample_rate_hz: u32,
) -> Result<Box<dyn SdrBackend>, String> {
    let uri = resolve_device_uri(device, sigmf_path)?;
    open_device(&uri, center_freq_hz, sample_rate_hz)
}

/// Extract top-K peaks above `noise_floor + 6 dB` from an FFT-shifted dBFS slice.
pub fn find_top_peaks(
    bins: &[f32],
    noise_floor_db: f32,
    center_freq_hz: f64,
    sample_rate_hz: f64,
    top_k: usize,
) -> Vec<Value> {
    let mut peaks: Vec<(usize, f32)> = bins
        .iter()
        .enumerate()
        .filter(|(_, &db)| db > noise_floor_db + 6.0)
        .filter(|&(i, &db)| {
            let left = i.checked_sub(1).map_or(f32::NEG_INFINITY, |j| bins[j]);
            let right = bins.get(i + 1).copied().unwrap_or(f32::NEG_INFINITY);
            db >= left && db >= right
        })
        .map(|(i, &db)| (i, db))
        .collect();

    peaks.sort_by(|a, b| b.1.total_cmp(&a.1));
    peaks.truncate(top_k.max(1));

    peaks
        .into_iter()
        .map(|(bin, db)| {
            let freq_hz = bin_to_freq_hz(bin, bins.len(), center_freq_hz, sample_rate_hz);
            json!({
                "bin": bin,
                "freqHz": freq_hz.round(),
                "powerDbfs": (db * 100.0).round() / 100.0,
                "snrDb": ((db - noise_floor_db) * 100.0).round() / 100.0,
            })
        })
        .collect()
}

fn round_to(v: f32, scale: f64) -> f64 {
    if v.is_finite() {
        (f64::from(v) * scale).round() / scale
    } else {
        0.0
    }
}

/// Serialize a deterministic [`AutoIdReport`] into compact, finite-safe JSON metadata.
pub fn auto_id_to_json(report: &AutoIdReport) -> Value {
    let f = &report.features;
    let top = report.top_candidate();
    let ranked: Vec<Value> = report
        .candidates
        .iter()
        .map(|c| {
            json!({
                "mode": c.mode.as_str(),
                "confidence": round_to(c.confidence, 10_000.0),
                "decoders": c.decoders,
            })
        })
        .collect();

    json!({
        "mode": top.mode.as_str(),
        "confidence": round_to(top.confidence, 10_000.0),
        "decoderHints": top.decoders,
        "obw99Hz": round_to(f.obw_99_hz, 100.0),
        "paprDb": round_to(f.papr_db, 100.0),
        "spectralFlatness": round_to(f.spectral_flatness, 10_000.0),
        "envelopeVariation": round_to(f.envelope_variation, 10_000.0),
        "constantEnvelopeScore": round_to(f.constant_envelope_score, 10_000.0),
        "carrierPresent": f.carrier_present,
        "carrierScore": round_to(f.carrier_score, 10_000.0),
        "snrDb": round_to(f.snr_db, 100.0),
        "centerOffsetHz": round_to(f.center_offset_hz, 100.0),
        "peakOffsetHz": round_to(f.peak_offset_hz, 100.0),
        "spectralSymmetry": round_to(f.spectral_symmetry, 10_000.0),
        "freqDevRmsHz": round_to(f.freq_dev_rms_hz, 100.0),
        "fskBimodalityScore": round_to(f.fsk_bimodality_score, 10_000.0),
        "candidates": ranked,
    })
}

/// Parse an optional JSON value (string or integer `1`/`2`/`3`) into an [`ItuRegion`].
pub fn parse_itu_region_value(val: Option<&Value>, default: ItuRegion) -> ItuRegion {
    let Some(v) = val else {
        return default;
    };
    if let Some(n) = v.as_u64() {
        return match n {
            1 => ItuRegion::ItuR1Es,
            2 => ItuRegion::ItuR2Us,
            3 => ItuRegion::ItuR3Jp,
            _ => default,
        };
    }
    if let Some(s) = v.as_str() {
        match s.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "1" | "r1" | "itu-r1" | "itu-r1-es" | "es" | "eu" => ItuRegion::ItuR1Es,
            "2" | "r2" | "itu-r2" | "itu-r2-us" | "us" => ItuRegion::ItuR2Us,
            "3" | "r3" | "itu-r3" | "itu-r3-jp" | "jp" => ItuRegion::ItuR3Jp,
            _ => default,
        }
    } else {
        default
    }
}

/// Build a concise ITU bandplan annotation for `freq_hz`.
///
/// Returns `None` when `freq_hz` does not match any band, utility service, or nearby
/// repeater in `region`. `txAllowed` is derived directly from [`TxSafetyInterlock`]
/// so regulatory annotations never contradict the hardware safety interlock.
pub fn bandplan_annotation_for_freq(freq_hz: u64, region: ItuRegion) -> Option<Value> {
    let plan = Bandplan::for_region(region);
    let lookup = plan.lookup(freq_hz);
    if lookup.is_empty() {
        return None;
    }

    let tx_allowed = TxSafetyInterlock::new(region)
        .validate_tx_frequency(freq_hz)
        .is_ok();

    if let Some(band) = &lookup.band {
        let mut allowed_modes: Vec<String> = Vec::new();
        if let Some(seg) = &lookup.segment {
            allowed_modes.push(seg.mode.clone());
        } else {
            for seg in &band.segments {
                if !allowed_modes
                    .iter()
                    .any(|m| m.eq_ignore_ascii_case(&seg.mode))
                {
                    allowed_modes.push(seg.mode.clone());
                }
            }
        }
        let primary_use = lookup
            .segment
            .as_ref()
            .and_then(|s| s.label.clone())
            .or_else(|| {
                lookup.nearby_repeaters.first().map(|r| {
                    let ch = r.repeater.channel.as_deref().unwrap_or("RPT");
                    format!("{ch} {} ({})", r.repeater.callsign, r.repeater.mode)
                })
            })
            .unwrap_or_else(|| band.service.clone());
        return Some(json!({
            "region": plan.meta.region,
            "bandName": band.name,
            "primaryUse": primary_use,
            "allowedModes": allowed_modes,
            "txAllowed": tx_allowed,
        }));
    }

    if let Some(util) = lookup.utilities.first() {
        return Some(json!({
            "region": plan.meta.region,
            "bandName": util.name,
            "primaryUse": "utility",
            "allowedModes": [util.mode],
            "txAllowed": false,
        }));
    }

    lookup.nearby_repeaters.first().map(|r| {
        let band_name = r
            .repeater
            .band
            .clone()
            .unwrap_or_else(|| r.repeater.callsign.clone());
        let ch = r.repeater.channel.as_deref().unwrap_or("RPT");
        json!({
            "region": plan.meta.region,
            "bandName": band_name,
            "primaryUse": format!("{ch} {}", r.repeater.callsign),
            "allowedModes": [r.repeater.mode],
            "txAllowed": tx_allowed,
        })
    })
}

pub fn now_unix_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

fn is_simulated(device_id: &str) -> bool {
    device_id.starts_with("sim:")
}

/// Adds the "this is not real RF" markers to a JSON result.
fn mark_simulated(obj: &mut Map<String, Value>) {
    obj.insert("simulated".to_string(), json!(true));
    obj.insert(
        "warning".to_string(),
        json!("synthetic signals from the built-in simulator, not a receiver"),
    );
}

fn warn_simulated(command: &str) {
    eprintln!("cq-sentinel {command}: using the built-in simulator, not a receiver (see --device)");
}

/// IQ source for commands that receive one channel: a live device or a recording.
pub(crate) enum ChannelSource {
    Device(Box<dyn SdrBackend>),
    File(Box<IqFileReader>),
}

/// A [`ChannelSource`] with its true tuning.
pub(crate) struct OpenedChannel {
    pub(crate) source: ChannelSource,
    pub(crate) id: String,
    pub(crate) sample_rate_hz: u32,
    pub(crate) center_freq_hz: u64,
}

impl OpenedChannel {
    /// UTC time of a recording's first sample, when its metadata says.
    pub(crate) fn recorded_start_unix_s(&self) -> Option<f64> {
        match &self.source {
            ChannelSource::File(reader) => reader.start_utc().and_then(parse_utc),
            ChannelSource::Device(_) => None,
        }
    }

    /// Description of the source for the device arbiter.
    pub(crate) fn device_info(&self) -> DeviceInfo {
        match &self.source {
            ChannelSource::Device(device) => device.info().clone(),
            ChannelSource::File(_) => DeviceInfo {
                id: self.id.clone(),
                label: "IQ recording".to_string(),
                driver: "file".to_string(),
                min_freq_hz: 0,
                max_freq_hz: u64::MAX,
                max_sample_rate_hz: self.sample_rate_hz,
                role: DeviceRole::Sentinel,
                can_tx: false,
            },
        }
    }
}

/// Opens the source for receiving `bandwidth_hz` around `freq_hz`.
///
/// Real receivers are tuned beside the channel to keep the DC spike out of it and have their
/// first samples discarded. Recordings keep the centre frequency and rate of their metadata.
pub(crate) fn open_channel(
    uri: &DeviceUri,
    freq_hz: Option<u64>,
    default_freq_hz: u64,
    sample_rate_hz: Option<u32>,
    bandwidth_hz: f64,
) -> Result<OpenedChannel, String> {
    if let DeviceUri::SigMf { path } = uri {
        let input = open_decode_input(path, sample_rate_hz, DEFAULT_IQ_SAMPLE_RATE_HZ)?;
        let DecodedInput::Iq(reader) = input else {
            return Err(format!("'{path}' is not a SigMF recording"));
        };
        return Ok(OpenedChannel {
            id: format!("sigmf:{path}"),
            sample_rate_hz: reader.sample_rate_hz(),
            center_freq_hz: reader
                .center_freq_hz()
                .or(freq_hz)
                .unwrap_or(default_freq_hz),
            source: ChannelSource::File(Box::new(reader)),
        });
    }
    let sample_rate_hz = sample_rate_hz.unwrap_or(DEFAULT_IQ_SAMPLE_RATE_HZ);
    let freq_hz = freq_hz.unwrap_or(default_freq_hz);
    let live = *uri != DeviceUri::Sim;
    let center_freq_hz = if live {
        plan_lo_hz(freq_hz, sample_rate_hz, bandwidth_hz)
    } else {
        freq_hz
    };
    let mut source = open_device(uri, center_freq_hz, sample_rate_hz)?;
    if live {
        settle(source.as_mut(), sample_rate_hz).map_err(|e| e.to_string())?;
    }
    Ok(OpenedChannel {
        id: source.info().id.clone(),
        source: ChannelSource::Device(source),
        sample_rate_hz,
        center_freq_hz,
    })
}

fn settle(source: &mut dyn SdrBackend, sample_rate_hz: u32) -> Result<(), HwError> {
    source
        .read_block((SETTLE_SECONDS * f64::from(sample_rate_hz)) as usize)
        .map(|_| ())
}

#[allow(clippy::too_many_lines)]
pub fn cmd_spectrum(
    freq_hz: u64,
    sample_rate_hz: u32,
    fft_size: usize,
    top_k: usize,
    device: Option<&str>,
    sigmf: Option<&str>,
    json_out: bool,
) -> ExitCode {
    if sample_rate_hz == 0 {
        return emit_err("spectrum", "--sample-rate must be greater than 0", json_out);
    }
    let mut source = match open_source(device, sigmf, freq_hz, sample_rate_hz) {
        Ok(s) => s,
        Err(err) => return emit_err("spectrum", &err, json_out),
    };
    let fft_size = fft_size.clamp(64, 16_384);
    let block = match source.read_block(fft_size) {
        Ok(b) => b,
        Err(err) => return emit_err("spectrum", &err.to_string(), json_out),
    };

    let mut engine = SpectrumEngine::new(SpectrumConfig {
        fft_size,
        window: WindowType::Hann,
        avg_alpha: 0.0,
        offset_db: 0.0,
    });
    let report = identify_with_spectrum(&block.samples, sample_rate_hz as f32, &mut engine);
    let noise_floor = engine.noise_floor_dbfs();
    let peaks = find_top_peaks(
        engine.last_dbfs(),
        noise_floor,
        freq_hz as f64,
        f64::from(sample_rate_hz),
        top_k,
    );
    let auto_id = auto_id_to_json(&report);

    if json_out {
        let mut peaks_annotated = peaks;
        for peak in &mut peaks_annotated {
            if let Some(pf) = peak.get("freqHz").and_then(Value::as_f64) {
                if let Some(bp) =
                    bandplan_annotation_for_freq(pf.round().max(0.0) as u64, ItuRegion::ItuR1Es)
                {
                    if let Some(obj) = peak.as_object_mut() {
                        obj.insert("bandplan".to_string(), bp);
                    }
                }
            }
        }
        let mut obj = Map::new();
        obj.insert("command".to_string(), json!("spectrum"));
        obj.insert("device".to_string(), json!(source.info().id));
        obj.insert("centerFreqHz".to_string(), json!(freq_hz));
        obj.insert("sampleRateHz".to_string(), json!(sample_rate_hz));
        obj.insert("fftSize".to_string(), json!(fft_size));
        obj.insert(
            "noiseFloorDbfs".to_string(),
            json!((noise_floor * 100.0).round() / 100.0),
        );
        if let Some(bp) = bandplan_annotation_for_freq(freq_hz, ItuRegion::ItuR1Es) {
            obj.insert("bandplan".to_string(), bp);
        }
        obj.insert("peaks".to_string(), json!(peaks_annotated));
        obj.insert("autoId".to_string(), auto_id);
        if is_simulated(&source.info().id) {
            mark_simulated(&mut obj);
        }
        let payload = Value::Object(obj);
        stdout_exit_code(stdout_writeln(&payload.to_string()))
    } else {
        if is_simulated(&source.info().id) {
            warn_simulated("spectrum");
        }
        let top = report.top_candidate();
        match stdout_writeln(&format!(
            "spectrum: device={} center={} Hz sr={} Hz floor={noise_floor:.1} dBFS peaks={}",
            source.info().id,
            freq_hz,
            sample_rate_hz,
            peaks.len()
        )) {
            StdoutStatus::Ok => {}
            other => return stdout_exit_code(other),
        }
        match stdout_writeln(&format!(
            "  auto-id: {} ({:.0}%) obw99={:.0} Hz papr={:.1} dB flatness={:.2} carrier={}",
            top.mode.as_str(),
            top.confidence * 100.0,
            report.features.obw_99_hz,
            report.features.papr_db,
            report.features.spectral_flatness,
            report.features.carrier_present,
        )) {
            StdoutStatus::Ok => {}
            other => return stdout_exit_code(other),
        }
        for p in &peaks {
            match stdout_writeln(&format!(
                "  {:.0} Hz  power={:.1} dBFS  snr={:.1} dB",
                p["freqHz"].as_f64().unwrap_or(0.0),
                p["powerDbfs"].as_f64().unwrap_or(0.0),
                p["snrDb"].as_f64().unwrap_or(0.0),
            )) {
                StdoutStatus::Ok => {}
                other => return stdout_exit_code(other),
            }
        }
        ExitCode::SUCCESS
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub fn cmd_tune(
    freq_hz: u64,
    mode: &str,
    sample_rate_hz: u32,
    duration_s: f64,
    output: Option<&str>,
    device: Option<&str>,
    sigmf: Option<&str>,
    json_out: bool,
) -> ExitCode {
    if sample_rate_hz == 0 {
        return emit_err("tune", "--sample-rate must be greater than 0", json_out);
    }
    if !duration_s.is_finite() || duration_s <= 0.0 {
        return emit_err(
            "tune",
            "--duration must be finite and greater than 0",
            json_out,
        );
    }
    if mode.eq_ignore_ascii_case("raw") || mode.eq_ignore_ascii_case("raw_iq") {
        return emit_err(
            "tune",
            "raw mode has no audio; use 'record' to capture IQ",
            json_out,
        );
    }
    let Some(receive_mode) = ReceiveMode::parse(mode) else {
        return emit_err(
            "tune",
            &format!("unknown mode '{mode}' (expected wfm, wfm_us, nfm, am, sam, usb, lsb, or cw)"),
            json_out,
        );
    };
    let run = || -> Result<TuneSummary, String> {
        let uri = resolve_device_uri(device, sigmf)?;
        // A recording's own sample rate wins; the flag's default must not override it.
        let rate = (!matches!(uri, DeviceUri::SigMf { .. })).then_some(sample_rate_hz);
        let bandwidth = f64::from(receive_mode.bandwidth_hz());
        let opened = open_channel(&uri, Some(freq_hz), freq_hz, rate, bandwidth)?;
        tune_to_audio(opened, receive_mode, freq_hz, duration_s, output)
    };
    let done = match run() {
        Ok(d) => d,
        Err(err) => return emit_err("tune", &err, json_out),
    };

    let simulated = is_simulated(&done.device_id);
    if simulated {
        warn_simulated("tune");
    }
    let power = round_to(done.power_dbfs, 100.0);
    if json_out {
        let mut obj = Map::new();
        obj.insert("command".to_string(), json!("tune"));
        obj.insert("device".to_string(), json!(done.device_id));
        obj.insert("freqHz".to_string(), json!(freq_hz));
        obj.insert("centerFreqHz".to_string(), json!(done.center_freq_hz));
        obj.insert("mode".to_string(), json!(mode));
        obj.insert(
            "bandwidthHz".to_string(),
            json!(receive_mode.bandwidth_hz()),
        );
        obj.insert("sampleRateHz".to_string(), json!(done.sample_rate_hz));
        obj.insert("audioRateHz".to_string(), json!(AUDIO_RATE_HZ));
        obj.insert("audioFrames".to_string(), json!(done.audio_frames));
        obj.insert("powerDbfs".to_string(), json!(power));
        obj.insert("ctcssHz".to_string(), json!(done.ctcss_hz));
        obj.insert("outputPath".to_string(), json!(output));
        if simulated {
            mark_simulated(&mut obj);
        }
        stdout_exit_code(stdout_writeln(&Value::Object(obj).to_string()))
    } else {
        stdout_exit_code(stdout_writeln(&format!(
            "tune: device={} freq={freq_hz} Hz mode={mode} power={power:.1} dBFS audio={:.2} s{}",
            done.device_id,
            done.audio_frames as f64 / f64::from(AUDIO_RATE_HZ),
            output.map_or(String::new(), |p| format!(" saved={p}"))
        )))
    }
}

struct TuneSummary {
    device_id: String,
    sample_rate_hz: u32,
    center_freq_hz: u64,
    audio_frames: u64,
    power_dbfs: f32,
    ctcss_hz: Option<f32>,
}

fn tune_to_audio(
    opened: OpenedChannel,
    mode: ReceiveMode,
    freq_hz: u64,
    duration_s: f64,
    output: Option<&str>,
) -> Result<TuneSummary, String> {
    let fs = opened.sample_rate_hz;
    let mut receiver =
        AudioReceiver::new(mode, fs, opened.center_freq_hz, freq_hz).map_err(|e| e.to_string())?;
    let mut wav = output
        .map(|path| WavWriter::create(path, AUDIO_RATE_HZ, 1, AudioFormat::WavPcm16))
        .transpose()
        .map_err(|e| e.to_string())?;
    let mut audio = Vec::new();
    let mut audio_frames = 0u64;
    let mut write_error = None;
    let result = stream_iq(opened.source, fs, Some(duration_s), None, |iq, _| {
        audio.clear();
        receiver.process(iq, &mut audio);
        audio_frames += audio.len() as u64;
        if let Some(w) = wav.as_mut() {
            write_error = w.write_samples(&audio).err();
        }
        write_error.is_none()
    });
    if let Some(w) = wav {
        w.finalize().map_err(|e| e.to_string())?;
    }
    if let Some(err) = write_error {
        return Err(err.to_string());
    }
    let streamed = result?;
    if let Some(note) = streamed.shortfall(duration_s) {
        eprintln!("cq-sentinel tune: {note}");
    }
    Ok(TuneSummary {
        device_id: opened.id,
        sample_rate_hz: fs,
        center_freq_hz: opened.center_freq_hz,
        audio_frames,
        power_dbfs: receiver.mean_power_dbfs(),
        ctcss_hz: receiver.ctcss_hz(),
    })
}

/// How a finished stream compared with what was asked for.
pub(crate) struct Streamed {
    samples: u64,
    seconds: f64,
    /// Wall-clock time the capture took beyond its sample count, for live devices.
    late_seconds: f64,
}

impl Streamed {
    pub(crate) fn shortfall(&self, requested_s: f64) -> Option<String> {
        if self.seconds + 0.001 < requested_s {
            Some(format!(
                "the source ended after {:.3} s of the {requested_s:.3} s requested",
                self.seconds
            ))
        } else if self.late_seconds > 1.0 {
            Some(format!(
                "the receiver delivered samples {:.1} s slower than real time; some were probably lost",
                self.late_seconds
            ))
        } else {
            None
        }
    }
}

/// Streams IQ from a source to `consume` for `duration_s` (or to the end of a recording).
///
/// `consume` gets each block with the Unix time of its first sample (`None` for recordings) and
/// returns `false` to stop. Live devices are read on their own thread, so slow decoding does not
/// stall the receiver. Setting `stop` ends the stream, even while waiting for samples.
pub(crate) fn stream_iq(
    source: ChannelSource,
    sample_rate_hz: u32,
    duration_s: Option<f64>,
    stop: Option<&AtomicBool>,
    mut consume: impl FnMut(&[Complex32], Option<f64>) -> bool,
) -> Result<Streamed, String> {
    let fs = f64::from(sample_rate_hz);
    let stopped = || stop.is_some_and(|s| s.load(Ordering::SeqCst));
    let mut remaining = duration_s.map_or(u64::MAX, |d| (d * fs).round() as u64);
    let mut samples = 0u64;
    let mut late_seconds = 0.0;
    match source {
        ChannelSource::File(mut reader) => {
            while remaining > 0 && !stopped() {
                let block = reader.read_iq(remaining.min(STREAM_CHUNK_SAMPLES as u64) as usize)?;
                if block.is_empty() {
                    break;
                }
                remaining -= block.len() as u64;
                samples += block.len() as u64;
                if !consume(&block, None) {
                    break;
                }
            }
        }
        ChannelSource::Device(mut device) => {
            // Simulated samples arrive instantly, so their clock runs on sample time.
            let live = !is_simulated(&device.info().id);
            let block_len = u64::from((sample_rate_hz / 50).max(256));
            let (tx, rx) = sync_channel(CAPTURE_QUEUE_BLOCKS);
            let reader = std::thread::spawn(move || {
                while remaining > 0 {
                    let block = device.read_block(remaining.min(block_len) as usize);
                    let failed = block.is_err();
                    if let Ok(b) = &block {
                        remaining -= (b.samples.len() as u64).min(remaining);
                    }
                    if tx.send((block, now_unix_s())).is_err() || failed {
                        break;
                    }
                }
            });
            let mut start = None;
            while !stopped() {
                let (block, arrived) = match rx.recv_timeout(STOP_POLL) {
                    Ok(received) => received,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                let block = match block {
                    Ok(b) => b,
                    Err(HwError::EndOfStream) => break,
                    Err(err) => return Err(format!("failed to read IQ samples: {err}")),
                };
                let t0 = *start.get_or_insert(arrived - block.samples.len() as f64 / fs);
                let first = t0 + samples as f64 / fs;
                samples += block.samples.len() as u64;
                if live {
                    late_seconds = arrived - t0 - samples as f64 / fs;
                }
                if !consume(&block.samples, Some(first)) {
                    break;
                }
            }
            drop(rx);
            // A stalled receiver must not delay a shutdown; process exit reclaims the thread.
            if !stopped() {
                let _ = reader.join();
            }
        }
    }
    if samples == 0 && !stopped() {
        return Err("the source delivered no samples".to_string());
    }
    Ok(Streamed {
        samples,
        seconds: samples as f64 / fs,
        late_seconds,
    })
}

pub fn cmd_scan(
    start_hz: u64,
    end_hz: u64,
    sample_rate_hz: u32,
    threshold_db: f32,
    device: Option<&str>,
    sigmf: Option<&str>,
    json_out: bool,
) -> ExitCode {
    if sample_rate_hz == 0 {
        return emit_err("scan", "--sample-rate must be greater than 0", json_out);
    }
    if !threshold_db.is_finite() {
        return emit_err("scan", "--threshold-db must be finite", json_out);
    }
    if end_hz <= start_hz {
        return emit_err(
            "scan",
            "end frequency must be greater than start frequency",
            json_out,
        );
    }
    let uri = match resolve_device_uri(device, sigmf) {
        Ok(u) => u,
        Err(err) => return emit_err("scan", &err, json_out),
    };
    let plan = match ScanPlan::new(&uri, start_hz, end_hz, sample_rate_hz) {
        Ok(p) => p,
        Err(err) => return emit_err("scan", &err, json_out),
    };
    let mut source = match open_device(&uri, plan.centers[0], plan.sample_rate_hz) {
        Ok(s) => s,
        Err(err) => return emit_err("scan", &err, json_out),
    };
    let simulated = uri == DeviceUri::Sim;
    if simulated {
        warn_simulated("scan");
    }
    let mut hits = 0usize;
    for &center in &plan.centers {
        let found = match scan_hop(source.as_mut(), &uri, &plan, center, threshold_db) {
            Ok(f) => f,
            Err(err) => {
                return emit_err(
                    "scan",
                    &format!("stopped at {center} Hz before covering the whole range: {err}"),
                    json_out,
                )
            }
        };
        for mut hit in found {
            let status = if json_out {
                if let (true, Some(obj)) = (simulated, hit.as_object_mut()) {
                    obj.insert("simulated".to_string(), json!(true));
                }
                stdout_writeln(&hit.to_string())
            } else {
                stdout_writeln(&format!(
                    "  hit {:.0} Hz  power={:.1} dBFS  snr={:.1} dB  mode={}{}",
                    hit["peakFreqHz"].as_f64().unwrap_or(0.0),
                    hit["powerDbfs"].as_f64().unwrap_or(0.0),
                    hit["snrDb"].as_f64().unwrap_or(0.0),
                    hit["autoId"]["mode"].as_str().unwrap_or("unknown"),
                    if hit.get("dcSpikeSuspect").is_some() {
                        "  (at the tuner centre: may be its DC spike)"
                    } else {
                        ""
                    }
                ))
            };
            match status {
                StdoutStatus::Ok => {}
                other => return stdout_exit_code(other),
            }
            hits += 1;
        }
    }

    if !json_out {
        return stdout_exit_code(stdout_writeln(&format!(
            "scan: covered {start_hz}..={end_hz} Hz in {} hop(s), hits={hits}",
            plan.centers.len()
        )));
    }
    ExitCode::SUCCESS
}

const SCAN_FFT_SIZE: usize = 1024;
/// Spectra examined per hop; the strongest reading of each bin is kept so bursts show up.
const SCAN_FRAMES: usize = 16;
/// Refuses ranges that would take hours instead of quietly shortening them.
const MAX_SCAN_HOPS: u64 = 20_000;
const MAX_HITS_PER_HOP: usize = 16;

/// Tuning steps that cover a frequency range completely.
struct ScanPlan {
    centers: Vec<u64>,
    /// Half-width of the slice of spectrum used at each step.
    half_span_hz: f64,
    start_hz: u64,
    end_hz: u64,
    sample_rate_hz: u32,
}

impl ScanPlan {
    fn new(
        uri: &DeviceUri,
        start_hz: u64,
        end_hz: u64,
        sample_rate_hz: u32,
    ) -> Result<Self, String> {
        // A recording cannot be retuned: it covers its own spectrum or it does not.
        if let DeviceUri::SigMf { path } = uri {
            let DecodedInput::Iq(reader) = open_decode_input(path, None, sample_rate_hz)? else {
                return Err(format!("'{path}' is not a SigMF recording"));
            };
            let rate = reader.sample_rate_hz();
            let center = reader
                .center_freq_hz()
                .ok_or_else(|| format!("SigMF recording '{path}' has no centre frequency"))?;
            let half = u64::from(rate / 2);
            let (low, high) = (center.saturating_sub(half), center + half);
            if start_hz < low || end_hz > high {
                return Err(format!(
                    "the recording only covers {low}..={high} Hz, not the requested {start_hz}..={end_hz} Hz"
                ));
            }
            return Ok(Self {
                centers: vec![center],
                half_span_hz: half as f64,
                start_hz,
                end_hz,
                sample_rate_hz: rate,
            });
        }
        let step = (u64::from(sample_rate_hz) * 4 / 5).max(1);
        let hops = (end_hz - start_hz).div_ceil(step);
        if hops > MAX_SCAN_HOPS {
            return Err(format!(
                "{start_hz}..={end_hz} Hz needs {hops} hops at {sample_rate_hz} Hz sample rate \
                 (limit {MAX_SCAN_HOPS}); narrow the range or raise --sample-rate"
            ));
        }
        Ok(Self {
            centers: (0..hops).map(|i| start_hz + step / 2 + i * step).collect(),
            half_span_hz: step as f64 / 2.0,
            start_hz,
            end_hz,
            sample_rate_hz,
        })
    }
}

/// Measures one tuning step and returns the peaks inside its slice of the range.
fn scan_hop(
    source: &mut dyn SdrBackend,
    uri: &DeviceUri,
    plan: &ScanPlan,
    center: u64,
    threshold_db: f32,
) -> Result<Vec<Value>, HwError> {
    let live = !matches!(uri, DeviceUri::Sim | DeviceUri::SigMf { .. });
    source.tune(center)?;
    if live {
        settle(source, plan.sample_rate_hz)?;
    }
    let block = source.read_block(SCAN_FFT_SIZE * SCAN_FRAMES)?;
    let fs = f64::from(plan.sample_rate_hz);
    let mut engine = SpectrumEngine::new(SpectrumConfig {
        fft_size: SCAN_FFT_SIZE,
        window: WindowType::Hann,
        avg_alpha: 0.0,
        offset_db: 0.0,
    });
    let mut held = vec![f32::NEG_INFINITY; SCAN_FFT_SIZE];
    let mut floor = 0.0_f32;
    let mut frames = 0u16;
    let mut report = None;
    for frame in block.samples.chunks_exact(SCAN_FFT_SIZE) {
        report = Some(identify_with_spectrum(frame, fs as f32, &mut engine));
        for (h, &x) in held.iter_mut().zip(engine.last_dbfs()) {
            *h = h.max(x);
        }
        floor += engine.noise_floor_dbfs();
        frames += 1;
    }
    let Some(report) = report else {
        return Err(HwError::EndOfStream);
    };
    let floor = floor / f32::from(frames);
    let auto_id = auto_id_to_json(&report);

    let mut peaks: Vec<(f64, usize, f32)> = held
        .iter()
        .enumerate()
        .filter(|&(i, &db)| {
            let left = i.checked_sub(1).map_or(f32::NEG_INFINITY, |j| held[j]);
            let right = held.get(i + 1).copied().unwrap_or(f32::NEG_INFINITY);
            db >= floor + threshold_db && db > left && db >= right
        })
        .map(|(i, &db)| (bin_to_freq_hz(i, SCAN_FFT_SIZE, center as f64, fs), i, db))
        .filter(|&(f, _, _)| {
            f >= plan.start_hz as f64
                && f <= plan.end_hz as f64
                && (f - center as f64).abs() <= plan.half_span_hz
        })
        .collect();
    peaks.sort_by(|a, b| b.2.total_cmp(&a.2));
    peaks.truncate(MAX_HITS_PER_HOP);

    Ok(peaks
        .into_iter()
        .map(|(freq, bin, db)| {
            let mut obj = Map::new();
            obj.insert("centerFreqHz".to_string(), json!(center));
            obj.insert("peakFreqHz".to_string(), json!(freq.round()));
            obj.insert("powerDbfs".to_string(), json!(round_to(db, 100.0)));
            obj.insert("noiseFloorDbfs".to_string(), json!(round_to(floor, 100.0)));
            obj.insert("snrDb".to_string(), json!(round_to(db - floor, 100.0)));
            if live && bin.abs_diff(SCAN_FFT_SIZE / 2) <= 2 {
                obj.insert("dcSpikeSuspect".to_string(), json!(true));
            }
            if let Some(bp) = bandplan_annotation_for_freq(freq.round() as u64, ItuRegion::ItuR1Es)
            {
                obj.insert("bandplan".to_string(), bp);
            }
            obj.insert("autoId".to_string(), auto_id.clone());
            Value::Object(obj)
        })
        .collect())
}

/// Result of a `decode` run, whatever the source was.
struct DecodeRun {
    events: Vec<DecodedEvent>,
    sample_rate_hz: u32,
    /// Centre of the captured spectrum, `None` for audio.
    center_freq_hz: Option<u64>,
    freqs_hz: Vec<u64>,
    samples: u64,
    input_format: Option<&'static str>,
    device_id: Option<String>,
    slots: Option<SlotStats>,
    images: Vec<Value>,
    warnings: Vec<String>,
}

fn run_decode_audio(
    spec: &DecoderSpec,
    args: &DecodeArgs<'_>,
    time: TimeBase,
    (samples, sample_rate_hz, format): (&[f32], u32, &'static str),
    emit: &mut dyn FnMut(&[DecodedEvent]) -> bool,
) -> Result<DecodeRun, String> {
    let freq = args
        .freq_hz
        .unwrap_or_else(|| spec.default_freq_hz(ItuRegion::ItuR1Es));
    let mut session =
        DecodeSession::for_audio(spec, sample_rate_hz, freq, time).map_err(|e| e.to_string())?;
    let limit = args.duration_ms.map_or(samples.len(), |ms| {
        (ms as f64 / 1_000.0 * f64::from(sample_rate_hz)).round() as usize
    });
    let samples = &samples[..limit.min(samples.len())];
    let mut events = Vec::new();
    let mut open = true;
    for chunk in samples.chunks(STREAM_CHUNK_SAMPLES) {
        let found = session.push_audio(chunk);
        open = emit(&found);
        events.extend(found);
        if !open {
            break;
        }
    }
    if open {
        let found = session.finish();
        emit(&found);
        events.extend(found);
    }
    Ok(DecodeRun {
        events,
        sample_rate_hz,
        center_freq_hz: None,
        freqs_hz: session.channel_freqs_hz(),
        samples: samples.len() as u64,
        input_format: Some(format),
        device_id: None,
        slots: session.slot_stats(),
        images: Vec::new(),
        warnings: Vec::new(),
    })
}

/// The modulation `decode` was asked for, `None` when nothing was said.
fn lora_modulation(args: &DecodeArgs<'_>) -> Result<Option<LoraModulation>, String> {
    if args.spreading_factor.is_none() && args.bandwidth_hz.is_none() {
        return Ok(None);
    }
    let default = LoraModulation::default();
    LoraModulation::new(
        args.spreading_factor.unwrap_or(default.spreading_factor),
        args.bandwidth_hz.unwrap_or(default.bandwidth_hz),
    )
    .map(Some)
}

#[allow(clippy::too_many_lines)]
fn run_decode_iq(
    spec: &DecoderSpec,
    opened: OpenedChannel,
    target_freq_hz: Option<u64>,
    file_time: TimeBase,
    duration_s: Option<f64>,
    args: &DecodeArgs<'_>,
    emit: &mut dyn FnMut(&[DecodedEvent]) -> bool,
) -> Result<DecodeRun, String> {
    let image_dir = args.image_dir;
    // Reject a bad TLE before capturing.
    let tle = args.tle.map(read_tle).transpose()?;
    let fs = opened.sample_rate_hz;
    let center = opened.center_freq_hz;
    let sync_word = args
        .sync_word
        .map(cq_decoders::lora::parse_sync_word)
        .transpose()?;
    let modulation = lora_modulation(args)?;
    let open_session = |time| {
        let mut session =
            DecodeSession::for_modulated_iq(spec, fs, center, target_freq_hz, time, modulation)
                .map_err(|e| e.to_string())?;
        if let Some(sync_word) = sync_word {
            session.set_sync_word(sync_word);
        }
        Ok::<_, String>(session)
    };
    // Reject bad tuning before capturing; the live session is rebuilt once its start is known.
    let mut session = open_session(file_time)?;
    let input_format = match &opened.source {
        ChannelSource::File(reader) => Some(reader.format_name()),
        ChannelSource::Device(_) => None,
    };
    let mut pictures = image_dir
        .map(PictureWriter::new)
        .transpose()
        .map_err(|e| format!("cannot create the image directory: {e}"))?;
    let mut recorded_unix_s = match file_time {
        TimeBase::Utc(t) => Some(t),
        TimeBase::Relative => None,
    };
    if let (Some(writer), Some(tle)) = (pictures.as_mut(), tle) {
        writer.map = Some(MapSource {
            tle,
            recorded_unix_s,
        });
    }
    let mut image_lines = 0u32;
    let mut save = |outputs: Vec<MsuMrOutput>, recorded: Option<f64>| {
        for output in outputs {
            image_lines += u32::from(matches!(output, MsuMrOutput::Line(_)));
            if let Some(writer) = pictures.as_mut() {
                if let Some(map) = writer.map.as_mut() {
                    map.recorded_unix_s = recorded;
                }
                writer
                    .push(output)
                    .map_err(|e| format!("cannot save the picture: {e}"))?;
            }
        }
        Ok::<(), String>(())
    };
    let mut saving = Ok(());
    let mut started = false;
    let mut events = Vec::new();
    let mut open = true;
    let streamed = stream_iq(
        opened.source,
        fs,
        duration_s,
        None,
        |iq, first_sample_at| {
            if let (false, Some(t0)) = (started, first_sample_at) {
                recorded_unix_s = Some(t0);
                if let Ok(live) = open_session(TimeBase::Utc(t0)) {
                    session = live;
                }
            }
            started = true;
            let found = session.push_iq(iq);
            open = emit(&found);
            events.extend(found);
            saving = save(session.take_image(), recorded_unix_s);
            open && saving.is_ok()
        },
    )?;
    if open {
        let found = session.finish();
        emit(&found);
        events.extend(found);
    }
    saving?;
    save(session.take_image(), recorded_unix_s)?;
    let mut imager = MsuMrImager::default();
    session.swap_imager(&mut imager);
    imager.finish();
    save(imager.take(), recorded_unix_s)?;
    let mut warnings: Vec<String> = duration_s
        .and_then(|d| streamed.shortfall(d))
        .into_iter()
        .collect();
    if image_lines > 0 && image_dir.is_none() {
        warnings.push(format!(
            "{image_lines} image lines were decoded but not saved (set --image-dir)"
        ));
    }
    let slots = session.slot_stats();
    if slots.is_some_and(|s| s.decoded == 0) {
        warnings.push(format!(
            "no complete {} slot was captured, so nothing could be decoded",
            spec.id.to_uppercase()
        ));
    }
    Ok(DecodeRun {
        events,
        sample_rate_hz: fs,
        center_freq_hz: Some(center),
        freqs_hz: session.channel_freqs_hz(),
        samples: streamed.samples,
        input_format,
        device_id: Some(opened.id),
        slots,
        images: {
            let (saved, why) = pictures.map(|p| (p.saved, p.warnings)).unwrap_or_default();
            warnings.extend(why);
            saved
        },
        warnings,
    })
}

/// The orbital elements in a file of two or three lines.
fn read_tle(path: &Path) -> Result<Tle, String> {
    let fail = |why: String| format!("cannot use the TLE '{}': {why}", path.display());
    let text = std::fs::read_to_string(path).map_err(|e| fail(e.to_string()))?;
    let tle = Tle::parse(&text).map_err(|e| fail(e.to_string()))?;
    tle.propagator().map_err(|e| fail(e.to_string()))?;
    Ok(tle)
}

/// Says what had to be assumed about a recording that does not describe itself.
fn missing_metadata_warnings(args: &DecodeArgs<'_>, reader: &IqFileReader) -> Vec<String> {
    let mut warnings = Vec::new();
    if reader.center_freq_hz().is_none() {
        if args.sample_rate.is_none() && matches!(reader, IqFileReader::Raw { .. }) {
            warnings.push(format!(
                "raw IQ carries no sample rate; assuming {DEFAULT_IQ_SAMPLE_RATE_HZ} Hz (set --sample-rate)"
            ));
        }
        if args.center_freq_hz.is_none() && args.freq_hz.is_some() {
            warnings.push(
                "the IQ centre frequency is unknown; assuming the signal is at the centre (set --center-freq)"
                    .to_string(),
            );
        }
    }
    warnings
}

#[allow(clippy::too_many_lines)]
fn run_decode(
    spec: &DecoderSpec,
    args: &DecodeArgs<'_>,
    emit: &mut dyn FnMut(&[DecodedEvent]) -> bool,
) -> Result<DecodeRun, String> {
    if args.duration_ms == Some(0) {
        return Err("--duration-ms must be greater than 0".to_string());
    }
    if args.sample_rate == Some(0) {
        return Err("--sample-rate must be greater than 0".to_string());
    }
    let start = args
        .start_utc
        .map(|t| {
            parse_utc(t)
                .ok_or_else(|| format!("invalid --start-utc '{t}' (use 2026-01-31T12:00:00Z)"))
        })
        .transpose()?;
    let file_time = |recorded: Option<&str>| {
        start
            .or_else(|| recorded.and_then(parse_utc))
            .map_or(TimeBase::Relative, TimeBase::Utc)
    };
    let duration_s = args.duration_ms.map(|ms| ms as f64 / 1_000.0);

    let (reader, device_id) = if let Some(path) = args.input {
        match open_decode_input(path, args.sample_rate, DEFAULT_IQ_SAMPLE_RATE_HZ)? {
            DecodedInput::Audio {
                samples,
                sample_rate_hz,
                format,
            } => {
                let audio = (samples.as_slice(), sample_rate_hz, format);
                return run_decode_audio(spec, args, file_time(None), audio, emit);
            }
            DecodedInput::Iq(reader) => (Some(reader), None),
        }
    } else {
        let uri = resolve_device_uri(args.device, args.sigmf)?;
        if let DeviceUri::SigMf { path } = &uri {
            let DecodedInput::Iq(reader) =
                open_decode_input(path, args.sample_rate, DEFAULT_IQ_SAMPLE_RATE_HZ)?
            else {
                return Err(format!("'{path}' is not a SigMF recording"));
            };
            (Some(reader), Some(format!("sigmf:{path}")))
        } else {
            if start.is_some() || args.center_freq_hz.is_some() {
                return Err("--start-utc and --center-freq only apply to recordings".to_string());
            }
            let freq = args
                .freq_hz
                .unwrap_or_else(|| spec.default_freq_hz(ItuRegion::ItuR1Es));
            // Without --freq both AIS channels are wanted: centre between them, clear of DC.
            let (target, lo_target, bandwidth) = if spec.id == "ais" && args.freq_hz.is_none() {
                (None, 162_000_000, 75_000.0)
            } else {
                (Some(freq), freq, spec.input().rf_bandwidth_hz())
            };
            let opened = open_channel(&uri, Some(lo_target), freq, args.sample_rate, bandwidth)?;
            // Enough for one whole UTC slot, or a useful look at a streaming protocol.
            let default_s = match (spec.kind, spec.id) {
                (DecoderKind::UtcWindowed, "ft4") => 15.0,
                (DecoderKind::UtcWindowed, _) => 30.0,
                (DecoderKind::Streaming, _) => 10.0,
            };
            let duration = duration_s.unwrap_or(default_s);
            return run_decode_iq(
                spec,
                opened,
                target,
                TimeBase::Relative,
                Some(duration),
                args,
                emit,
            );
        }
    };

    let Some(reader) = reader else {
        return Err("no input".to_string());
    };
    let recorded_center = reader.center_freq_hz();
    let warnings = missing_metadata_warnings(args, &reader);
    let center = args
        .center_freq_hz
        .or(recorded_center)
        .or(args.freq_hz)
        .unwrap_or_else(|| spec.default_freq_hz(ItuRegion::ItuR1Es));
    let time = file_time(reader.start_utc());
    let opened = OpenedChannel {
        id: String::new(),
        sample_rate_hz: reader.sample_rate_hz(),
        center_freq_hz: center,
        source: ChannelSource::File(Box::new(reader)),
    };
    let mut run = run_decode_iq(spec, opened, args.freq_hz, time, duration_s, args, emit)?;
    run.device_id = device_id;
    run.warnings.splice(0..0, warnings);
    Ok(run)
}

/// One line of readable text for a decoded message.
pub fn describe_event(event: &DecodedEvent) -> String {
    let p = &event.payload;
    let text = |key: &str| p[key].as_str().unwrap_or("").trim().to_string();
    let field = |key: &str| match &p[key] {
        Value::Null => None,
        Value::String(s) if s.trim().is_empty() => None,
        Value::String(s) => Some(s.trim().to_string()),
        other => Some(other.to_string()),
    };
    let list = |keys: &[(&str, &str)]| {
        keys.iter()
            .filter_map(|(key, label)| field(key).map(|v| format!("{label}={v}")))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let body = match event.decoder_id.as_str() {
        "aprs" => {
            let path = field("path").map_or(String::new(), |v| format!(",{v}"));
            format!("{}>{}{path}:{}", text("source"), text("dest"), text("info"))
        }
        "ft8" | "ft4" => format!(
            "{:>4} dB {:>5} s {:>5} Hz  {}",
            field("snr_db").unwrap_or_default(),
            field("dt_sec").unwrap_or_default(),
            field("audio_hz").unwrap_or_default(),
            text("message")
        ),
        "cw" => format!("{} WPM  {}", field("wpm").unwrap_or_default(), text("text")),
        "pocsag" => format!(
            "POCSAG{} address={} function={}  {}",
            field("baud").unwrap_or_default(),
            field("address").unwrap_or_default(),
            field("function").unwrap_or_default(),
            text("text")
        ),
        "acars" => format!(
            "{} {} label={} block={}  {}",
            text("reg"),
            text("flight"),
            text("label"),
            text("block_id"),
            text("text")
        ),
        "ais" => list(&[
            ("mmsi", "mmsi"),
            ("msg_type", "type"),
            ("channel", "channel"),
            ("name", "name"),
            ("vessel_type", "vessel"),
            ("lat", "lat"),
            ("lon", "lon"),
            ("sog_kt", "sog_kt"),
            ("cog_deg", "cog"),
        ]),
        "adsb" => list(&[
            ("icao", "icao"),
            ("df", "df"),
            ("callsign", "callsign"),
            ("altitude_ft", "alt_ft"),
            ("squawk", "squawk"),
            ("lat", "lat"),
            ("lon", "lon"),
            ("speed_kt", "speed_kt"),
            ("heading_deg", "heading"),
            ("vertical_fpm", "vs_fpm"),
        ]),
        "noaa-apt" => list(&[
            ("line_index", "line"),
            ("synced", "synced"),
            ("sync_a_score", "sync_a"),
            ("sync_b_score", "sync_b"),
        ]),
        "meteor-lrpt" => list(&[
            ("frames", "frames"),
            ("rs_errors_corrected", "corrected"),
            ("packets", "packets"),
            ("image_line", "line"),
            ("image_channels", "channels"),
        ]),
        _ => p.to_string(),
    };
    // Decoded text comes off the air: never let it drive the terminal.
    let body: String = body
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    format!("{}  {} Hz  {body}", event.timestamp_utc, event.freq_hz)
}

fn build_decode_json(spec: &DecoderSpec, run: &DecodeRun, input_path: Option<&str>) -> Value {
    let events = run.events.as_slice();
    let mut obj = Map::new();
    obj.insert("command".to_string(), json!("decode"));
    obj.insert("protocol".to_string(), json!(spec.id));
    obj.insert("decoder".to_string(), json!(spec.id));
    obj.insert("status".to_string(), json!(spec.status));
    obj.insert("freqHz".to_string(), json!(run.freqs_hz.first()));
    obj.insert("channelsHz".to_string(), json!(run.freqs_hz));
    obj.insert("centerFreqHz".to_string(), json!(run.center_freq_hz));
    obj.insert("decoderInput".to_string(), json!(spec.input().kind_name()));
    obj.insert("sampleRateHz".to_string(), json!(run.sample_rate_hz));
    obj.insert("samplesProcessed".to_string(), json!(run.samples));
    obj.insert("decoded_count".to_string(), json!(events.len()));
    if let Some(p) = input_path {
        obj.insert("input".to_string(), json!(p));
    }
    if let Some(f) = run.input_format {
        obj.insert("inputFormat".to_string(), json!(f));
    }
    if let Some(d) = &run.device_id {
        obj.insert("device".to_string(), json!(d));
        if is_simulated(d) {
            mark_simulated(&mut obj);
        }
    }
    if let Some(s) = run.slots {
        obj.insert("slotsDecoded".to_string(), json!(s.decoded));
        obj.insert("slotsPartial".to_string(), json!(s.partial));
    }
    if !run.images.is_empty() {
        obj.insert("images".to_string(), json!(run.images));
    }
    if !run.warnings.is_empty() {
        obj.insert("warnings".to_string(), json!(run.warnings));
    }
    obj.insert("events".to_string(), json!(events));

    match spec.id {
        "ft8" | "ft4" => {
            let min_snr = events
                .iter()
                .filter_map(|e| e.payload.get("snr_db").and_then(Value::as_f64))
                .reduce(f64::min);
            obj.insert("min_snr_db".to_string(), json!(min_snr));
        }
        "aprs" => {
            let srcs: BTreeSet<&str> = events
                .iter()
                .filter_map(|e| e.payload.get("source").and_then(Value::as_str))
                .filter(|s| !s.is_empty())
                .collect();
            obj.insert("unique_callsigns".to_string(), json!(srcs.len()));
        }
        "adsb" => {
            let icaos: BTreeSet<&str> = events
                .iter()
                .filter_map(|e| e.payload.get("icao").and_then(Value::as_str))
                .filter(|s| !s.is_empty())
                .collect();
            let cpr_positions = events
                .iter()
                .filter(|e| {
                    e.payload.get("lat").is_some_and(Value::is_number)
                        && e.payload.get("lon").is_some_and(Value::is_number)
                })
                .count();
            let df11_df4_df5 = events
                .iter()
                .filter(|e| {
                    matches!(
                        e.payload.get("df").and_then(Value::as_u64),
                        Some(4 | 5 | 11)
                    )
                })
                .count();
            let duration_s = run.samples as f64 / f64::from(run.sample_rate_hz.max(1));
            let rate = if duration_s > 0.0 {
                Some(((events.len() as f64 * 60.0 / duration_s) * 1000.0).round() / 1000.0)
            } else {
                None
            };
            obj.insert("unique_icao".to_string(), json!(icaos.len()));
            obj.insert("valid_crc_frames_per_min".to_string(), json!(rate));
            obj.insert("single_bit_fixed_frames".to_string(), Value::Null);
            obj.insert("cpr_positions_resolved".to_string(), json!(cpr_positions));
            obj.insert("df11_df4_df5_count".to_string(), json!(df11_df4_df5));
        }
        _ => {}
    }

    Value::Object(obj)
}

fn decoder_verification_label(id: &str) -> &'static str {
    match id {
        "adsb" | "meteor-lrpt" => "real-rf",
        "ais" | "acars" | "dmr" | "lora" | "pocsag" => "capture",
        "noaa-apt" => "retired-sat",
        _ => "synthetic",
    }
}

fn print_decoder_list(reg: &DecoderRegistry, json_out: bool) -> StdoutStatus {
    if json_out {
        let items: Vec<Value> = reg
            .all()
            .iter()
            .map(|s| {
                json!({
                    "id": s.id,
                    "displayName": s.display_name,
                    "kind": s.kind,
                    "status": s.status,
                    "verification": decoder_verification_label(s.id),
                    "defaultFreqR1Hz": s.default_freq_r1_hz,
                    "defaultFreqR2Hz": s.default_freq_r2_hz,
                    "bandwidthHz": s.bandwidth_hz,
                    "input": s.input().kind_name(),
                })
            })
            .collect();
        stdout_writeln(&json!({ "decoders": items }).to_string())
    } else {
        for s in reg.all() {
            match stdout_writeln(&format!(
                "  {:<12} {:<12} {:<12?} {} Hz  {}",
                s.id,
                decoder_verification_label(s.id),
                s.status,
                s.default_freq_r1_hz,
                s.display_name
            )) {
                StdoutStatus::Ok => {}
                other => return other,
            }
        }
        StdoutStatus::Ok
    }
}

#[allow(clippy::too_many_lines)]
pub fn cmd_decode(args: &DecodeArgs<'_>) -> ExitCode {
    let reg = DecoderRegistry;
    if args.list {
        return stdout_exit_code(print_decoder_list(&reg, args.json_out));
    }

    let Some(spec) = reg.get(args.decoder) else {
        return emit_err(
            "decode",
            &format!("unknown decoder '{}'", args.decoder),
            args.json_out,
        );
    };

    if args.sync_word.is_some() && spec.id != "lora" {
        return emit_err(
            "decode",
            "--sync-word only applies to the lora decoder",
            args.json_out,
        );
    }

    if (args.spreading_factor.is_some() || args.bandwidth_hz.is_some()) && spec.id != "lora" {
        return emit_err(
            "decode",
            "--sf and --bw only apply to the lora decoder",
            args.json_out,
        );
    }

    if spec.status == DecoderStatus::Planned {
        let msg = format!(
            "decoder '{}' ({}) is planned and not yet implemented",
            spec.id, spec.display_name
        );
        if args.json_out {
            return stdout_exit_code(stdout_writeln(
                &json!({
                    "command": "decode",
                    "protocol": spec.id,
                    "decoder": spec.id,
                    "status": "planned",
                    "decoded_count": 0,
                    "events": [],
                    "message": msg,
                })
                .to_string(),
            ));
        }
        eprintln!("decode: {msg}");
        return ExitCode::SUCCESS;
    }

    if args.input.is_some() && (args.device.is_some() || args.sigmf.is_some()) {
        return emit_err(
            "decode",
            "cannot combine --input with --device or --sigmf",
            args.json_out,
        );
    }

    if args.image_dir.is_some() && spec.id != "meteor-lrpt" {
        return emit_err(
            "decode",
            &format!("decoder '{}' makes no pictures to save", spec.id),
            args.json_out,
        );
    }

    let json_out = args.json_out;
    let mut status = StdoutStatus::Ok;
    // Human output shows messages as they are decoded; JSON is one document at the end.
    let mut emit = |events: &[DecodedEvent]| {
        for event in events {
            if json_out || status != StdoutStatus::Ok {
                break;
            }
            status = stdout_writeln(&describe_event(event));
        }
        status == StdoutStatus::Ok
    };
    let run = match run_decode(spec, args, &mut emit) {
        Ok(r) => r,
        Err(err) => return emit_err("decode", &err, json_out),
    };
    if status != StdoutStatus::Ok {
        return stdout_exit_code(status);
    }
    if run.device_id.as_deref().is_some_and(is_simulated) {
        warn_simulated("decode");
    }
    for warning in &run.warnings {
        eprintln!("cq-sentinel decode: {warning}");
    }

    if json_out {
        let payload = build_decode_json(spec, &run, args.input);
        stdout_exit_code(stdout_writeln(&payload.to_string()))
    } else {
        for image in &run.images {
            let line = format!(
                "image: {} ({}x{}, {} of {} lines received)",
                image["path"].as_str().unwrap_or_default(),
                image["width"],
                image["height"],
                image["linesReceived"],
                image["lines"]
            );
            if stdout_writeln(&line) != StdoutStatus::Ok {
                break;
            }
        }
        let freqs: Vec<String> = run.freqs_hz.iter().map(u64::to_string).collect();
        stdout_exit_code(stdout_writeln(&format!(
            "decode: decoder={} freq={} Hz sr={} Hz samples={} events={}",
            spec.id,
            freqs.join("+"),
            run.sample_rate_hz,
            run.samples,
            run.events.len()
        )))
    }
}

/// The source `record` reads and the centre frequency of what it delivers.
///
/// A recording keeps the frequency it was made at; `--freq` only counts when it names none.
fn open_record_source(
    device: Option<&str>,
    sigmf: Option<&str>,
    freq_hz: Option<u64>,
    sample_rate_hz: u32,
) -> Result<(Box<dyn SdrBackend>, u64), String> {
    let uri = resolve_device_uri(device, sigmf)?;
    let DeviceUri::SigMf { path } = &uri else {
        let freq_hz = freq_hz.unwrap_or(DEFAULT_RECORD_FREQ_HZ);
        return open_device(&uri, freq_hz, sample_rate_hz).map(|source| (source, freq_hz));
    };
    // Opened here because `open_device` retunes a recording to the frequency it is given.
    let mut source =
        SigMfSource::open(path).map_err(|e| format!("failed to open SigMF '{path}': {e}"))?;
    let recorded = source
        .meta()
        .captures
        .first()
        .and_then(|c| c.frequency)
        .map(|f| f.round() as u64);
    let centre = recorded
        .or(freq_hz)
        .ok_or_else(|| format!("'{path}' has no centre frequency: give --freq"))?;
    if recorded.is_none() {
        source.tune(centre).map_err(|e| e.to_string())?;
    }
    Ok((Box::new(source), centre))
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub fn cmd_record(
    freq_hz: Option<u64>,
    sample_rate_hz: u32,
    duration_s: f64,
    output: &str,
    replay_secs: Option<u32>,
    device: Option<&str>,
    sigmf: Option<&str>,
    json_out: bool,
) -> ExitCode {
    if sample_rate_hz == 0 {
        return emit_err("record", "--sample-rate must be greater than 0", json_out);
    }
    if !duration_s.is_finite() || duration_s <= 0.0 {
        return emit_err(
            "record",
            "--duration must be finite and greater than 0",
            json_out,
        );
    }
    if duration_s > MAX_RECORD_SECONDS {
        return emit_err(
            "record",
            &format!("--duration must be at most {MAX_RECORD_SECONDS} seconds"),
            json_out,
        );
    }
    let mut total_samples = (duration_s * f64::from(sample_rate_hz)).round() as u64;
    if total_samples == 0 {
        return emit_err(
            "record",
            "--duration is shorter than one sample at this --sample-rate",
            json_out,
        );
    }
    let (mut source, freq_hz) = match open_record_source(device, sigmf, freq_hz, sample_rate_hz) {
        Ok(s) => s,
        Err(err) => return emit_err("record", &err, json_out),
    };
    // A copy of a recording keeps that recording's sample rate, or its times would be wrong.
    let mut sample_rate_hz = sample_rate_hz;
    if source.info().driver == "sigmf" {
        sample_rate_hz = source.info().max_sample_rate_hz;
        total_samples = (duration_s * f64::from(sample_rate_hz)).round() as u64;
    }

    let block_len = 4096u64;
    // A simulator that is not paced has only its sample count for a clock.
    let max_lag = (!is_simulated(&source.info().id)).then_some(MAX_CLOCK_LAG_S);
    let mut clock = SampleClock::default();
    let mut remaining = total_samples;
    let stop = Arc::new(AtomicBool::new(false));
    if let Err(err) = signals::install(&stop) {
        return emit_err(
            "record",
            &format!("cannot install signal handlers: {err}"),
            json_out,
        );
    }

    if let Some(secs) = replay_secs {
        let cfg = InstantReplayConfig::new(secs, sample_rate_hz, freq_hz, SigMfDataType::Ci16Le);
        let mut replay = match InstantReplayBuffer::new(cfg) {
            Ok(r) => r,
            Err(err) => return emit_err("record", &err.to_string(), json_out),
        };
        replay.set_hw(source.recording_hw());
        while remaining > 0 && !stop.load(Ordering::SeqCst) {
            let take = remaining.min(block_len) as usize;
            let block = match source.read_block(take) {
                Ok(b) => b,
                Err(err) => return emit_err("record", &err.to_string(), json_out),
            };
            remaining = remaining.saturating_sub(block.samples.len() as u64);
            replay.push_block(&block, clock.date(source.as_ref(), &block, max_lag));
        }
        let summary = match replay.dump_last(Path::new(output), f64::from(secs), None) {
            Ok(s) => s,
            Err(err) => return emit_err("record", &err.to_string(), json_out),
        };
        let status = if json_out {
            let mut report = serde_json::to_value(&summary).unwrap_or_default();
            if let Some(obj) = report.as_object_mut() {
                if remaining > 0 {
                    obj.insert("interrupted".to_string(), Value::Bool(true));
                }
                if is_simulated(&source.info().id) {
                    mark_simulated(obj);
                }
            }
            stdout_writeln(&report.to_string())
        } else {
            stdout_writeln(&format!(
                "record (replay): meta={} data={} samples={}",
                summary.meta_path, summary.data_path, summary.samples_written
            ))
        };
        return record_exit_code(status, remaining, total_samples);
    }

    let mut sink = match SigMfSink::create(output, SigMfDataType::Ci16Le, sample_rate_hz, freq_hz) {
        Ok(s) => s,
        Err(err) => return emit_err("record", &err.to_string(), json_out),
    };
    if let Some(hw) = source.recording_hw() {
        sink.set_hw(hw);
    }

    let mut written = 0u64;
    let mut last_rms = -120.0_f32;
    let mut last_peak = -120.0_f32;
    while remaining > 0 && !stop.load(Ordering::SeqCst) {
        let take = remaining.min(block_len) as usize;
        let block = match source.read_block(take) {
            Ok(b) => b,
            Err(err) => return emit_err("record", &err.to_string(), json_out),
        };
        remaining = remaining.saturating_sub(block.samples.len() as u64);
        last_rms = mean_power_dbfs(&block.samples);
        last_peak = peak_power_dbfs(&block.samples);
        written += block.samples.len() as u64;
        if let Err(err) = sink.write_block(&block, clock.date(source.as_ref(), &block, max_lag)) {
            return emit_err("record", &err.to_string(), json_out);
        }
    }

    let paths = sink.paths().clone();
    if let Err(err) = sink.finish() {
        return emit_err("record", &err.to_string(), json_out);
    }

    let status = if json_out {
        let mut report = json!({
            "command": "record",
            "device": source.info().id,
            "metaPath": paths.meta.display().to_string(),
            "dataPath": paths.data.display().to_string(),
            "samplesWritten": written,
            "sampleRateHz": sample_rate_hz,
            "centerFreqHz": freq_hz,
            "rmsDbfs": (last_rms * 100.0).round() / 100.0,
            "peakDbfs": (last_peak * 100.0).round() / 100.0,
        });
        if let Some(obj) = report.as_object_mut() {
            if remaining > 0 {
                obj.insert("interrupted".to_string(), Value::Bool(true));
            }
            if is_simulated(&source.info().id) {
                mark_simulated(obj);
            }
        }
        stdout_writeln(&report.to_string())
    } else {
        stdout_writeln(&format!(
            "record: device={} meta={} data={} samples={written}",
            source.info().id,
            paths.meta.display(),
            paths.data.display()
        ))
    };
    record_exit_code(status, remaining, total_samples)
}

fn record_exit_code(status: StdoutStatus, remaining: u64, total_samples: u64) -> ExitCode {
    if remaining > 0 {
        eprintln!(
            "cq-sentinel record: interrupted after {} of {total_samples} samples",
            total_samples - remaining
        );
        ExitCode::from(EXIT_INTERRUPTED)
    } else {
        stdout_exit_code(status)
    }
}

/// Arguments for `cq-sentinel sat`.
pub struct SatArgs<'a> {
    pub tle_file: Option<&'a str>,
    pub satellite: Option<&'a str>,
    pub demo: bool,
    pub allow_stale: bool,
    pub start_utc: Option<&'a str>,
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub alt_m: f64,
    pub hours: f64,
    pub min_el_deg: f64,
    pub downlink_hz: f64,
    pub json_out: bool,
}

/// Picks one satellite, by name or NORAD ID, from a text with one or more element sets.
pub fn select_tle(text: &str, satellite: Option<&str>) -> Result<Tle, String> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect();
    let mut sets = Vec::new();
    for (i, pair) in lines.windows(2).enumerate() {
        if !(pair[0].starts_with("1 ") && pair[1].starts_with("2 ")) {
            continue;
        }
        let name = i
            .checked_sub(1)
            .map(|n| lines[n])
            .filter(|l| !l.starts_with("2 "));
        let set = name.into_iter().chain([pair[0], pair[1]]);
        sets.push(Tle::parse(&set.collect::<Vec<_>>().join("\n")).map_err(|e| e.to_string())?);
    }
    if sets.is_empty() {
        // Let the parser say what is wrong with it.
        return Tle::parse(text).map_err(|e| e.to_string());
    }
    let names = |sets: &[Tle]| {
        let shown: Vec<String> = sets
            .iter()
            .take(8)
            .map(|t| format!("{} ({})", t.name.trim(), t.norad_id))
            .collect();
        shown.join(", ")
    };
    let Some(wanted) = satellite.map(str::trim) else {
        return match sets.len() {
            1 => Ok(sets.remove(0)),
            n => Err(format!(
                "the TLE file has {n} satellites, choose one with --satellite: {}",
                names(&sets)
            )),
        };
    };
    let key = |s: &str| {
        s.chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_uppercase()
    };
    sets.iter()
        .find(|t| key(&t.name) == key(wanted) || wanted == t.norad_id.to_string())
        .cloned()
        .ok_or_else(|| format!("no elements for '{wanted}'; available: {}", names(&sets)))
}

/// Checks element age at `at_unix_s`: `Ok(Some(_))` is a warning, `Err` means unusable.
pub fn check_tle_age(tle: &Tle, at_unix_s: f64) -> Result<Option<String>, String> {
    let days = (at_unix_s - tle.epoch_unix_s).abs() / 86_400.0;
    let what = format!(
        "TLE for {} has epoch {}, {days:.1} days away from the prediction start",
        tle.name.trim(),
        format_utc(tle.epoch_unix_s)
    );
    if days > TLE_MAX_DAYS {
        Err(format!(
            "{what} (limit {TLE_MAX_DAYS:.0}); pass times would be wrong, get current elements"
        ))
    } else if days > TLE_WARN_DAYS {
        Ok(Some(format!(
            "{what}; pass times may be off by seconds to minutes"
        )))
    } else {
        Ok(None)
    }
}

/// Serializes passes with readable UTC times next to the Unix ones.
pub fn passes_to_json(passes: &[PassWindow]) -> Value {
    passes
        .iter()
        .map(|p| {
            let mut v = json!(p);
            if let Some(obj) = v.as_object_mut() {
                obj.insert("aosUtc".to_string(), json!(format_utc(p.aos_unix_s)));
                obj.insert("tcaUtc".to_string(), json!(format_utc(p.tca_unix_s)));
                obj.insert("losUtc".to_string(), json!(format_utc(p.los_unix_s)));
            }
            v
        })
        .collect()
}

#[allow(clippy::too_many_lines)]
pub fn cmd_sat(args: &SatArgs<'_>) -> ExitCode {
    let &SatArgs {
        lat_deg,
        lon_deg,
        alt_m,
        hours,
        min_el_deg,
        downlink_hz,
        json_out,
        ..
    } = args;
    if !lat_deg.is_finite() || !(-90.0..=90.0).contains(&lat_deg) {
        return emit_err("sat", "--lat must be finite within -90..=90", json_out);
    }
    if !lon_deg.is_finite() || !(-180.0..=180.0).contains(&lon_deg) {
        return emit_err("sat", "--lon must be finite within -180..=180", json_out);
    }
    if !alt_m.is_finite() {
        return emit_err("sat", "--alt must be finite", json_out);
    }
    if !hours.is_finite() || hours <= 0.0 || hours > 240.0 {
        return emit_err(
            "sat",
            "--hours must be greater than 0 and at most 240",
            json_out,
        );
    }
    if !min_el_deg.is_finite() || !(0.0..=90.0).contains(&min_el_deg) {
        return emit_err("sat", "--min-el must be finite within 0..=90", json_out);
    }
    if !downlink_hz.is_finite() || downlink_hz <= 0.0 {
        return emit_err(
            "sat",
            "--downlink-hz must be finite and greater than 0",
            json_out,
        );
    }
    let mut warnings = Vec::new();
    let loaded = match (args.tle_file, args.demo) {
        (Some(_), true) => {
            Err("--demo uses built-in elements; do not combine it with --tle".into())
        }
        (None, true) => select_tle(SAMPLE_NOAA19_TLE, args.satellite),
        (Some(path), false) => std::fs::read_to_string(path)
            .map_err(|err| format!("failed to read TLE '{path}': {err}"))
            .and_then(|text| select_tle(&text, args.satellite)),
        (None, false) => Err(
            "a TLE file is required: --tle <file> with current elements (for example from \
             celestrak.org), or --demo for a labelled example with January 2025 elements"
                .to_string(),
        ),
    };
    let tle = match loaded {
        Ok(t) => t,
        Err(err) => return emit_err("sat", &err, json_out),
    };
    let start = match args.start_utc.map(|t| (t, parse_utc(t))) {
        Some((_, Some(t))) => t,
        Some((t, None)) => {
            return emit_err(
                "sat",
                &format!("invalid --start '{t}' (use 2026-01-31T12:00:00Z)"),
                json_out,
            )
        }
        None if args.demo => tle.epoch_unix_s,
        None => now_unix_s(),
    };
    if args.demo {
        warnings.push(
            "DEMO: built-in January 2025 elements, not a prediction of upcoming passes".to_string(),
        );
    }
    match check_tle_age(&tle, start) {
        Ok(warning) => warnings.extend(warning),
        Err(err) if args.allow_stale => warnings.push(err),
        Err(err) => {
            return emit_err("sat", &format!("{err} (or pass --allow-stale)"), json_out);
        }
    }

    let observer = ObserverLocation {
        lat_deg,
        lon_deg,
        alt_m,
    };
    let end = start + hours * 3600.0;
    let passes = match predict_passes(&tle, observer, start, end, 15.0, min_el_deg, downlink_hz) {
        Ok(p) => p,
        Err(err) => return emit_err("sat", &err.to_string(), json_out),
    };

    let sample_doppler = passes.first().and_then(|p| {
        generate_doppler_schedule(
            &tle,
            observer,
            downlink_hz,
            p.aos_unix_s,
            p.los_unix_s,
            30.0,
        )
        .ok()
    });

    if json_out {
        stdout_exit_code(stdout_writeln(
            &json!({
                "command": "sat",
                "satellite": tle.name,
                "noradId": tle.norad_id,
                "observer": observer,
                "demo": args.demo,
                "tleEpochUtc": format_utc(tle.epoch_unix_s),
                "startUtc": format_utc(start),
                "endUtc": format_utc(end),
                "warnings": warnings,
                "minElevationDeg": min_el_deg,
                "passes": passes_to_json(&passes),
                "dopplerSamplePoints": sample_doppler.map_or(0, |d| d.entries.len()),
            })
            .to_string(),
        ))
    } else {
        for w in &warnings {
            eprintln!("cq-sentinel sat: {w}");
        }
        match stdout_writeln(&format!(
            "sat: {}{} (NORAD {}): {} pass(es) above {min_el_deg:.1}° from {} to {}",
            if args.demo { "[DEMO] " } else { "" },
            tle.name,
            tle.norad_id,
            passes.len(),
            format_utc(start),
            format_utc(end),
        )) {
            StdoutStatus::Ok => {}
            other => return stdout_exit_code(other),
        }
        for p in &passes {
            match stdout_writeln(&format!(
                "  AOS={} TCA={} LOS={} max_el={:.1}° az={:.0}°->{:.0}° freq={:.0} Hz",
                format_utc(p.aos_unix_s),
                format_utc(p.tca_unix_s),
                format_utc(p.los_unix_s),
                p.max_elevation_deg,
                p.aos_azimuth_deg,
                p.los_azimuth_deg,
                p.downlink_freq_hz
            )) {
                StdoutStatus::Ok => {}
                other => return stdout_exit_code(other),
            }
        }
        ExitCode::SUCCESS
    }
}

fn emit_err(command: &str, message: &str, json_out: bool) -> ExitCode {
    if json_out {
        let _ = stdout_writeln(&json!({ "error": message, "command": command }).to_string());
    } else {
        eprintln!("cq-sentinel {command}: {message}");
    }
    ExitCode::FAILURE
}

/// The sample elements re-dated to `epoch_unix_s`, for tests that need current ones.
#[cfg(test)]
pub fn sample_tle_at(epoch_unix_s: f64) -> String {
    let utc = format_utc(epoch_unix_s);
    let year = &utc[..4];
    let new_year = parse_utc(&format!("{year}-01-01T00:00:00Z")).expect("new year");
    let day = (epoch_unix_s - new_year) / 86_400.0 + 1.0;
    let mut rows = SAMPLE_NOAA19_TLE.lines();
    let (name, first, second) = (
        rows.next().expect("name"),
        rows.next().expect("line 1"),
        rows.next().expect("line 2"),
    );
    let body = format!(
        "{}{}{day:012.8}{}",
        &first[..18],
        &year[2..],
        &first[32..68]
    );
    let sum: u32 = body
        .chars()
        .map(|c| c.to_digit(10).unwrap_or(u32::from(c == '-')))
        .sum();
    format!("{name}\n{body}{}\n{second}", sum % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo_sat() -> SatArgs<'static> {
        SatArgs {
            tle_file: None,
            satellite: None,
            demo: true,
            allow_stale: false,
            start_utc: None,
            lat_deg: 40.0,
            lon_deg: -3.7,
            alt_m: 0.0,
            hours: 24.0,
            min_el_deg: 10.0,
            downlink_hz: 137_100_000.0,
            json_out: true,
        }
    }

    #[test]
    fn scan_plan_covers_every_hertz_of_the_range_or_fails() {
        // The whole of band II is far more than the 16 hops scan used to stop at.
        for (start, end, rate) in [
            (87_500_000u64, 108_000_000u64, 1_024_000u32),
            (144_000_000, 144_000_001, 2_048_000),
            (24_000_000, 1_766_000_000, 2_400_000),
        ] {
            let plan = ScanPlan::new(&DeviceUri::Sim, start, end, rate).expect("plan");
            let mut covered = start as f64;
            for &center in &plan.centers {
                assert!(
                    center as f64 - plan.half_span_hz <= covered + 1.0,
                    "gap at {covered}"
                );
                covered = center as f64 + plan.half_span_hz;
            }
            assert!(covered + 1.0 >= end as f64, "{covered} < {end}");
            assert!(plan.half_span_hz < f64::from(rate) / 2.0);
        }
        let err = ScanPlan::new(&DeviceUri::Sim, 0, 100_000_000_000, 250_000).err();
        assert!(err.expect("too many hops").contains("hops"));
    }

    #[test]
    fn tle_selection_and_age_limits() {
        let now = 1_800_000_000.0;
        let noaa = sample_tle_at(now);
        let other = noaa.replace("NOAA 19", "METEOR-M2 3");
        let both = format!("{noaa}\n{other}\n");
        assert!(select_tle(&both, None).is_err(), "ambiguous file");
        assert!(select_tle(&both, Some("ISS")).is_err());
        assert_eq!(
            select_tle(&both, Some("meteor m2-3"))
                .expect("by name")
                .name
                .trim(),
            "METEOR-M2 3"
        );
        let tle = select_tle(&noaa, Some("33591")).expect("by NORAD ID");
        assert!((tle.epoch_unix_s - now).abs() < 1.0);

        assert_eq!(check_tle_age(&tle, now + 86_400.0), Ok(None));
        assert!(matches!(
            check_tle_age(&tle, now + 7.0 * 86_400.0),
            Ok(Some(_))
        ));
        assert!(check_tle_age(&tle, now + 30.0 * 86_400.0).is_err());
        // Elements from the future are just as wrong.
        assert!(check_tle_age(&tle, now - 30.0 * 86_400.0).is_err());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn cli_ops_reject_zero_sample_rate_and_invalid_ranges() {
        assert_eq!(
            cmd_spectrum(145_775_000, 0, 1024, 8, None, None, true),
            ExitCode::FAILURE
        );
        assert_eq!(
            cmd_tune(145_775_000, "nfm", 0, 0.1, None, None, None, true),
            ExitCode::FAILURE
        );
        assert_eq!(
            cmd_tune(
                145_775_000,
                "nfm",
                2_048_000,
                f64::NAN,
                None,
                None,
                None,
                true
            ),
            ExitCode::FAILURE
        );
        assert_eq!(
            cmd_tune(145_775_000, "nfm", 2_048_000, -1.0, None, None, None, true),
            ExitCode::FAILURE
        );
        assert_eq!(
            cmd_scan(144_000_000, 146_000_000, 0, 6.0, None, None, true),
            ExitCode::FAILURE
        );
        assert_eq!(
            cmd_scan(146_000_000, 144_000_000, 2_048_000, 6.0, None, None, true),
            ExitCode::FAILURE
        );
        assert_eq!(
            cmd_scan(
                144_000_000,
                146_000_000,
                2_048_000,
                f32::NAN,
                None,
                None,
                true
            ),
            ExitCode::FAILURE
        );
        assert_eq!(
            cmd_record(Some(145_775_000), 0, 0.1, "out", None, None, None, true),
            ExitCode::FAILURE
        );
        assert_eq!(
            cmd_record(
                Some(145_775_000),
                2_048_000,
                f64::INFINITY,
                "out",
                None,
                None,
                None,
                true
            ),
            ExitCode::FAILURE
        );
        assert_eq!(
            cmd_sat(&SatArgs {
                lat_deg: 91.0,
                lon_deg: 0.0,
                alt_m: 0.0,
                hours: 1.0,
                min_el_deg: 10.0,
                downlink_hz: 137_100_000.0,
                ..demo_sat()
            }),
            ExitCode::FAILURE
        );
        assert_eq!(
            cmd_sat(&SatArgs {
                lat_deg: 40.0,
                lon_deg: -3.7,
                alt_m: 0.0,
                hours: f64::NAN,
                min_el_deg: 10.0,
                downlink_hz: 137_100_000.0,
                ..demo_sat()
            }),
            ExitCode::FAILURE
        );
        assert_eq!(
            cmd_sat(&SatArgs {
                lat_deg: 40.0,
                lon_deg: -3.7,
                alt_m: 0.0,
                hours: 1.0,
                min_el_deg: 95.0,
                downlink_hz: 137_100_000.0,
                ..demo_sat()
            }),
            ExitCode::FAILURE
        );
    }

    #[test]
    fn cli_decode_handles_missing_non_ascii_and_truncated_input_files() {
        // Missing non-ASCII path
        assert_eq!(
            cmd_decode(&DecodeArgs {
                decoder: "aprs",
                input: Some("/tmp/no-existe-señal-ñ-β.wav"),
                sample_rate: None,
                freq_hz: None,
                sync_word: None,
                spreading_factor: None,
                bandwidth_hz: None,
                center_freq_hz: None,
                start_utc: None,
                duration_ms: None,
                image_dir: None,
                tle: None,
                list: false,
                device: None,
                sigmf: None,
                json_out: true,
            }),
            ExitCode::FAILURE
        );

        // Truncated WAV file
        let trunc_wav =
            std::env::temp_dir().join(format!("cq-sentinel-trunc-{}.wav", std::process::id()));
        std::fs::write(&trunc_wav, b"RIFF\x04\x00\x00\x00WAVEfmt ").expect("write trunc wav");
        let code = cmd_decode(&DecodeArgs {
            decoder: "aprs",
            input: Some(trunc_wav.to_str().expect("utf8")),
            sample_rate: None,
            freq_hz: None,
            sync_word: None,
            spreading_factor: None,
            bandwidth_hz: None,
            center_freq_hz: None,
            start_utc: None,
            duration_ms: None,
            image_dir: None,
            tle: None,
            list: false,
            device: None,
            sigmf: None,
            json_out: true,
        });
        let _ = std::fs::remove_file(&trunc_wav);
        assert_eq!(code, ExitCode::FAILURE);
    }

    #[test]
    fn cli_scan_and_tune_handle_mid_stream_sigmf_errors_cleanly() {
        let dir = std::env::temp_dir().join(format!(
            "cq-sentinel-sigmf-err-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let meta_path = dir.join("trunc.sigmf-meta");
        let data_path = dir.join("trunc.sigmf-data");
        // Write 3 bytes (not a multiple of 8 bytes/sample for cf32_le) so SigMfSource returns InvalidSigMf.
        std::fs::write(
            &meta_path,
            r#"{
                "global": { "core:datatype": "cf32_le", "core:version": "1.0.0", "core:sample_rate": 2048000 },
                "captures": [{ "core:sample_start": 0, "core:frequency": 145775000 }]
            }"#,
        )
        .expect("write sigmf meta");
        std::fs::write(&data_path, b"\x01\x02\x03").expect("write truncated sigmf data");

        let sigmf_arg = meta_path.to_str().expect("utf8");
        assert_eq!(
            cmd_scan(
                144_000_000,
                146_000_000,
                2_048_000,
                6.0,
                None,
                Some(sigmf_arg),
                true,
            ),
            ExitCode::FAILURE,
            "non-EOF SigMF error in scan must not silently exit SUCCESS"
        );

        let wav_path = dir.join("partial.wav");
        assert_eq!(
            cmd_tune(
                145_775_000,
                "nfm",
                2_048_000,
                0.1,
                Some(wav_path.to_str().expect("utf8")),
                None,
                Some(sigmf_arg),
                true,
            ),
            ExitCode::FAILURE
        );

        // A recording that does not contain the whole range is refused instead of being
        // relabelled hop after hop; inside its own spectrum it scans fine.
        let eof_meta = dir.join("short.sigmf-meta");
        let eof_data = dir.join("short.sigmf-data");
        std::fs::write(
            &eof_meta,
            r#"{
                "global": { "core:datatype": "cf32_le", "core:version": "1.0.0", "core:sample_rate": 2048000 },
                "captures": [{ "core:sample_start": 0, "core:frequency": 145775000 }]
            }"#,
        )
        .expect("write eof sigmf meta");
        std::fs::write(&eof_data, vec![0u8; SCAN_FFT_SIZE * SCAN_FRAMES * 8]).expect("write data");
        for (start, end, expected) in [
            (144_000_000, 150_000_000, ExitCode::FAILURE),
            (145_000_000, 146_500_000, ExitCode::SUCCESS),
        ] {
            assert_eq!(
                cmd_scan(
                    start,
                    end,
                    2_048_000,
                    6.0,
                    None,
                    Some(eof_meta.to_str().expect("utf8")),
                    true,
                ),
                expected,
                "{start}..={end}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
