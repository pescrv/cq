//! One-shot and streaming CLI subcommands (`spectrum`, `tune`, `scan`, `decode`, `record`, `sat`, `watch`).

use std::collections::BTreeSet;
use std::path::Path;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use cq_decoders::{DecodedEvent, DecoderKind, DecoderRegistry, DecoderSpec, DecoderStatus};
use cq_dsp::{
    bin_to_freq_hz, identify_with_spectrum, mean_power_dbfs, peak_power_dbfs, AutoIdReport,
    SpectrumConfig, SpectrumEngine, WindowType,
};
use cq_engine::{
    generate_doppler_schedule, predict_passes, AudioFormat, Bandplan, DeviceArbiter,
    InstantReplayBuffer, InstantReplayConfig, JsonlEventLog, MemoryEventLog, MultiVfoChannelizer,
    ObserverLocation, Tle, VfoChannelConfig, VfoDemodKind, WatchConfig, WatchMachine, WavWriter,
};
use cq_hw::{HwError, SdrBackend, SigMfDataType, SigMfSink, TxSafetyInterlock};
use cq_protocol::{ItuRegion, LeasePriority};
use serde_json::{json, Map, Value};

use crate::input::{
    open_decode_input, open_device, resolve_device_uri, DecodedInput, MAX_IN_MEMORY_SAMPLES,
};
use crate::{stdout_exit_code, stdout_writeln, StdoutStatus};

const DECODE_STREAM_CHUNK_SAMPLES: usize = 65_536;

/// Arguments for `cq-sentinel decode`.
pub struct DecodeArgs<'a> {
    pub decoder: &'a str,
    pub input: Option<&'a str>,
    pub sample_rate: Option<u32>,
    pub freq_hz: Option<u64>,
    pub duration_ms: u64,
    pub list: bool,
    pub device: Option<&'a str>,
    pub sigmf: Option<&'a str>,
    pub json_out: bool,
}

/// Built-in fallback NOAA 19 TLE used for hardware-free / offline `sat` demonstrations.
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

pub fn parse_demod_mode(mode: &str) -> VfoDemodKind {
    match mode.to_ascii_lowercase().as_str() {
        "wfm" | "wfm_eu" => VfoDemodKind::WfmEu,
        "wfm_us" => VfoDemodKind::WfmUs,
        "am" => VfoDemodKind::Am,
        "sam" => VfoDemodKind::Sam,
        "usb" => VfoDemodKind::Usb,
        "lsb" => VfoDemodKind::Lsb,
        "cw" => VfoDemodKind::Cw,
        "raw" | "raw_iq" => VfoDemodKind::RawIq,
        _ => VfoDemodKind::Nfm,
    }
}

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
        let payload = Value::Object(obj);
        stdout_exit_code(stdout_writeln(&payload.to_string()))
    } else {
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
    let mut source = match open_source(device, sigmf, freq_hz, sample_rate_hz) {
        Ok(s) => s,
        Err(err) => return emit_err("tune", &err, json_out),
    };
    let mut arb = DeviceArbiter::new();
    arb.register_device(source.info().clone());
    let dev_id = source.info().id.clone();

    if let Err(err) = arb.acquire_lease(
        &dev_id,
        "cli-tune",
        LeasePriority::Ui,
        freq_hz,
        sample_rate_hz,
    ) {
        return emit_err("tune", &err.to_string(), json_out);
    }
    let slice = match arb.attach_vfo_slice(&dev_id, "tune-vfo", freq_hz, 12_500) {
        Ok(s) => s,
        Err(err) => return emit_err("tune", &err.to_string(), json_out),
    };

    let mut ch = match MultiVfoChannelizer::new(freq_hz, sample_rate_hz, 4096) {
        Ok(c) => c,
        Err(err) => return emit_err("tune", &err.to_string(), json_out),
    };
    let demod_kind = parse_demod_mode(mode);
    let mut cfg = VfoChannelConfig::nfm(slice);
    cfg.demod = demod_kind;
    if let Err(err) = ch.add_channel(cfg) {
        return emit_err("tune", &err.to_string(), json_out);
    }

    let total_samples = (duration_s.clamp(0.05, 60.0) * f64::from(sample_rate_hz)).round() as usize;
    let block_len = 4096usize;
    let mut remaining = total_samples;
    let mut wav_writer: Option<WavWriter> = None;
    let mut last_power = -120.0_f32;
    let mut audio_frames = 0u64;
    let mut last_ctcss: Option<f32> = None;
    let mut out_rate = 48_000u32;

    while remaining > 0 {
        let take = remaining.min(block_len);
        let block = match source.read_block(take) {
            Ok(b) => b,
            Err(err) => {
                if let Some(w) = wav_writer {
                    let _ = w.finalize();
                }
                return emit_err("tune", &err.to_string(), json_out);
            }
        };
        remaining -= block.samples.len();
        let outputs = ch.process_block(&block);
        if let Some(out) = outputs.first() {
            last_power = out.power_dbfs;
            out_rate = out.output_rate_hz;
            if out.ctcss_tone_hz.is_some() {
                last_ctcss = out.ctcss_tone_hz;
            }
            if !out.audio.is_empty() {
                if let Some(path) = output {
                    if wav_writer.is_none() {
                        match WavWriter::create(path, out.output_rate_hz, 1, AudioFormat::WavPcm16)
                        {
                            Ok(w) => wav_writer = Some(w),
                            Err(err) => return emit_err("tune", &err.to_string(), json_out),
                        }
                    }
                    if let Some(w) = wav_writer.as_mut() {
                        if let Err(err) = w.write_samples(&out.audio) {
                            return emit_err("tune", &err.to_string(), json_out);
                        }
                    }
                }
                audio_frames += out.audio.len() as u64;
            }
        }
    }

    if let Some(w) = wav_writer {
        if let Err(err) = w.finalize() {
            return emit_err("tune", &err.to_string(), json_out);
        }
    }

    if json_out {
        stdout_exit_code(stdout_writeln(
            &json!({
                "command": "tune",
                "device": dev_id,
                "freqHz": freq_hz,
                "mode": mode,
                "sampleRateHz": sample_rate_hz,
                "audioRateHz": out_rate,
                "audioFrames": audio_frames,
                "powerDbfs": (last_power * 100.0).round() / 100.0,
                "ctcssHz": last_ctcss,
                "outputPath": output,
            })
            .to_string(),
        ))
    } else {
        stdout_exit_code(stdout_writeln(&format!(
            "tune: device={dev_id} freq={freq_hz} Hz mode={mode} power={last_power:.1} dBFS frames={audio_frames}{}",
            output.map_or(String::new(), |p| format!(" saved={p}"))
        )))
    }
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
    let step_hz = (f64::from(sample_rate_hz) * 0.8).max(1.0) as u64;
    let mut source = match open_source(device, sigmf, start_hz, sample_rate_hz) {
        Ok(s) => s,
        Err(err) => return emit_err("scan", &err, json_out),
    };
    let fft_size = 1024usize;
    let mut engine = SpectrumEngine::new(SpectrumConfig {
        fft_size,
        window: WindowType::Hann,
        avg_alpha: 0.0,
        offset_db: 0.0,
    });

    let mut freq = start_hz.saturating_add(step_hz / 2);
    let mut hops = 0u32;
    let mut hits = Vec::new();
    while freq <= end_hz && hops < 16 {
        if let Err(err) = source.tune(freq) {
            return emit_err("scan", &err.to_string(), json_out);
        }
        let block = match source.read_block(fft_size) {
            Ok(b) => b,
            Err(HwError::EndOfStream) => break,
            Err(err) => return emit_err("scan", &err.to_string(), json_out),
        };
        let report = identify_with_spectrum(&block.samples, sample_rate_hz as f32, &mut engine);
        let floor = engine.noise_floor_dbfs();
        let (peak_bin, peak_db) = engine.peak_bin();
        if peak_db >= floor + threshold_db {
            let peak_freq =
                bin_to_freq_hz(peak_bin, fft_size, freq as f64, f64::from(sample_rate_hz));
            let peak_freq_u64 = peak_freq.round().max(0.0) as u64;
            let mut hit_obj = Map::new();
            hit_obj.insert("centerFreqHz".to_string(), json!(freq));
            hit_obj.insert("peakFreqHz".to_string(), json!(peak_freq.round()));
            hit_obj.insert(
                "powerDbfs".to_string(),
                json!((peak_db * 100.0).round() / 100.0),
            );
            hit_obj.insert(
                "noiseFloorDbfs".to_string(),
                json!((floor * 100.0).round() / 100.0),
            );
            hit_obj.insert(
                "snrDb".to_string(),
                json!(((peak_db - floor) * 100.0).round() / 100.0),
            );
            if let Some(bp) = bandplan_annotation_for_freq(peak_freq_u64, ItuRegion::ItuR1Es) {
                hit_obj.insert("bandplan".to_string(), bp);
            }
            hit_obj.insert("autoId".to_string(), auto_id_to_json(&report));
            let hit = Value::Object(hit_obj);
            let status = if json_out {
                stdout_writeln(&hit.to_string())
            } else {
                stdout_writeln(&format!(
                    "  hit {:.0} Hz  power={peak_db:.1} dBFS  snr={:.1} dB  mode={}",
                    peak_freq,
                    peak_db - floor,
                    report.top_mode().as_str(),
                ))
            };
            match status {
                StdoutStatus::Ok => {}
                other => return stdout_exit_code(other),
            }
            hits.push(hit);
        }
        freq = freq.saturating_add(step_hz);
        hops += 1;
    }

    if !json_out {
        return stdout_exit_code(stdout_writeln(&format!(
            "scan: scanned {hops} hop(s) across {start_hz}..={end_hz} Hz, hits={}",
            hits.len()
        )));
    }
    ExitCode::SUCCESS
}

fn default_decoder_sample_rate(spec: &DecoderSpec) -> u32 {
    match spec.id {
        "adsb" => 2_048_000,
        "ft8" | "ft4" => 12_000,
        "aprs" | "ais" => 48_000,
        _ => spec.bandwidth_hz.clamp(12_000, 2_048_000),
    }
}

fn run_decode_on_input(
    reg: &DecoderRegistry,
    spec: &DecoderSpec,
    args: &DecodeArgs<'_>,
    input_path: &str,
) -> Result<(Vec<DecodedEvent>, u32, u64, usize, &'static str), String> {
    let default_sr = default_decoder_sample_rate(spec);
    let input = open_decode_input(input_path, args.sample_rate, default_sr)?;
    let expects_iq = spec.id == "adsb";

    match input {
        DecodedInput::Audio {
            samples,
            sample_rate_hz,
            format,
        } => {
            if expects_iq {
                return Err(format!(
                    "decoder '{}' requires complex IQ input (SigMF, cu8, cf32, or ci16), got {format} audio",
                    spec.id
                ));
            }
            let target_freq = args
                .freq_hz
                .unwrap_or_else(|| spec.default_freq_hz(ItuRegion::ItuR1Es));
            let events = match spec.kind {
                DecoderKind::Streaming => reg
                    .create_streaming(spec.id)
                    .map(|mut d| d.push_audio_or_iq(&samples, sample_rate_hz))
                    .unwrap_or_default(),
                DecoderKind::UtcWindowed => reg
                    .create_utc_windowed(spec.id)
                    .map(|mut d| d.decode_window(&samples, sample_rate_hz, "1970-01-01T00:00:00Z"))
                    .unwrap_or_default(),
            };
            Ok((events, sample_rate_hz, target_freq, samples.len(), format))
        }
        DecodedInput::Iq(mut reader) => {
            let sample_rate_hz = reader.sample_rate_hz();
            let target_freq = args
                .freq_hz
                .or_else(|| reader.center_freq_hz())
                .unwrap_or_else(|| spec.default_freq_hz(ItuRegion::ItuR1Es));
            let format = reader.format_name();
            let mut total_samples = 0usize;

            let events = match spec.kind {
                DecoderKind::Streaming => {
                    let Some(mut dec) = reg.create_streaming(spec.id) else {
                        return Ok((Vec::new(), sample_rate_hz, target_freq, 0, format));
                    };
                    let mut all_events = Vec::new();
                    loop {
                        let iq = reader.read_interleaved_iq(DECODE_STREAM_CHUNK_SAMPLES)?;
                        if iq.is_empty() {
                            break;
                        }
                        let complex_count = iq.len() / 2;
                        total_samples += complex_count;
                        if expects_iq {
                            all_events.extend(dec.push_audio_or_iq(&iq, sample_rate_hz));
                        } else {
                            let real: Vec<f32> = iq.chunks_exact(2).map(|p| p[0]).collect();
                            all_events.extend(dec.push_audio_or_iq(&real, sample_rate_hz));
                        }
                    }
                    all_events
                }
                DecoderKind::UtcWindowed => {
                    let mut real = Vec::new();
                    loop {
                        let iq = reader.read_interleaved_iq(DECODE_STREAM_CHUNK_SAMPLES)?;
                        if iq.is_empty() {
                            break;
                        }
                        let complex_count = iq.len() / 2;
                        if total_samples.saturating_add(complex_count) > MAX_IN_MEMORY_SAMPLES {
                            return Err(format!(
                                "input '{input_path}' exceeds max in-memory sample limit ({MAX_IN_MEMORY_SAMPLES})"
                            ));
                        }
                        total_samples += complex_count;
                        real.extend(iq.chunks_exact(2).map(|p| p[0]));
                    }
                    reg.create_utc_windowed(spec.id)
                        .map(|mut d| d.decode_window(&real, sample_rate_hz, "1970-01-01T00:00:00Z"))
                        .unwrap_or_default()
                }
            };
            Ok((events, sample_rate_hz, target_freq, total_samples, format))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_decode_json(
    spec: &DecoderSpec,
    target_freq: u64,
    sample_rate: u32,
    samples_processed: usize,
    input_path: Option<&str>,
    input_format: Option<&str>,
    device_id: Option<&str>,
    events: &[DecodedEvent],
) -> Value {
    let mut obj = Map::new();
    obj.insert("command".to_string(), json!("decode"));
    obj.insert("protocol".to_string(), json!(spec.id));
    obj.insert("decoder".to_string(), json!(spec.id));
    obj.insert("status".to_string(), json!(spec.status));
    obj.insert("freqHz".to_string(), json!(target_freq));
    obj.insert("sampleRateHz".to_string(), json!(sample_rate));
    obj.insert("samplesProcessed".to_string(), json!(samples_processed));
    obj.insert("decoded_count".to_string(), json!(events.len()));
    if let Some(p) = input_path {
        obj.insert("input".to_string(), json!(p));
    }
    if let Some(f) = input_format {
        obj.insert("inputFormat".to_string(), json!(f));
    }
    if let Some(d) = device_id {
        obj.insert("device".to_string(), json!(d));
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
            let duration_s = if sample_rate > 0 {
                samples_processed as f64 / f64::from(sample_rate)
            } else {
                0.0
            };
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

fn run_decode_on_device(
    reg: &DecoderRegistry,
    spec: &DecoderSpec,
    args: &DecodeArgs<'_>,
) -> Result<(Vec<DecodedEvent>, u32, u64, usize, String), String> {
    let target_freq = args
        .freq_hz
        .unwrap_or_else(|| spec.default_freq_hz(ItuRegion::ItuR1Es));
    let sample_rate = args
        .sample_rate
        .unwrap_or_else(|| spec.bandwidth_hz.clamp(48_000, 2_048_000));
    if sample_rate == 0 {
        return Err("--sample-rate must be greater than 0".to_string());
    }
    let mut source = open_source(args.device, args.sigmf, target_freq, sample_rate)?;
    let dev_id = source.info().id.clone();

    let num_samples = ((args.duration_ms.clamp(200, 15_000) as f64 / 1000.0)
        * f64::from(sample_rate))
    .round() as usize;
    let block = source
        .read_block(num_samples.min(131_072))
        .map_err(|e| format!("failed to read IQ samples: {e}"))?;
    let complex_count = block.samples.len();

    let events = match spec.kind {
        DecoderKind::Streaming => {
            let buf: Vec<f32> = if spec.id == "adsb" {
                let mut iq = Vec::with_capacity(complex_count * 2);
                for c in &block.samples {
                    iq.push(c.re);
                    iq.push(c.im);
                }
                iq
            } else {
                block.samples.iter().map(|c| c.re).collect()
            };
            reg.create_streaming(spec.id)
                .map(|mut d| d.push_audio_or_iq(&buf, sample_rate))
                .unwrap_or_default()
        }
        DecoderKind::UtcWindowed => {
            let audio: Vec<f32> = block.samples.iter().map(|c| c.re).collect();
            reg.create_utc_windowed(spec.id)
                .map(|mut d| d.decode_window(&audio, sample_rate, "1970-01-01T00:00:00Z"))
                .unwrap_or_default()
        }
    };
    Ok((events, sample_rate, target_freq, complex_count, dev_id))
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
                    "defaultFreqR1Hz": s.default_freq_r1_hz,
                    "defaultFreqR2Hz": s.default_freq_r2_hz,
                    "bandwidthHz": s.bandwidth_hz,
                })
            })
            .collect();
        stdout_writeln(&json!({ "decoders": items }).to_string())
    } else {
        for s in reg.all() {
            match stdout_writeln(&format!(
                "  {:<12} {:<12?} {} Hz  {}",
                s.id, s.status, s.default_freq_r1_hz, s.display_name
            )) {
                StdoutStatus::Ok => {}
                other => return other,
            }
        }
        StdoutStatus::Ok
    }
}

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

    let (events, sample_rate, target_freq, samples_processed, input_format, device_id) =
        if let Some(input_path) = args.input {
            match run_decode_on_input(&reg, spec, args, input_path) {
                Ok((ev, sr, freq, count, fmt)) => (ev, sr, freq, count, Some(fmt), None),
                Err(err) => return emit_err("decode", &err, args.json_out),
            }
        } else {
            match run_decode_on_device(&reg, spec, args) {
                Ok((ev, sr, freq, count, dev)) => (ev, sr, freq, count, None, Some(dev)),
                Err(err) => return emit_err("decode", &err, args.json_out),
            }
        };

    if args.json_out {
        let payload = build_decode_json(
            spec,
            target_freq,
            sample_rate,
            samples_processed,
            args.input,
            input_format,
            device_id.as_deref(),
            &events,
        );
        stdout_exit_code(stdout_writeln(&payload.to_string()))
    } else {
        stdout_exit_code(stdout_writeln(&format!(
            "decode: decoder={} freq={target_freq} Hz sr={sample_rate} Hz samples={samples_processed} events={}",
            spec.id,
            events.len()
        )))
    }
}

#[allow(clippy::too_many_arguments)]
pub fn cmd_record(
    freq_hz: u64,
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
    let mut source = match open_source(device, sigmf, freq_hz, sample_rate_hz) {
        Ok(s) => s,
        Err(err) => return emit_err("record", &err, json_out),
    };

    let total_samples = (duration_s.clamp(0.05, 60.0) * f64::from(sample_rate_hz)).round() as usize;
    let block_len = 4096usize;
    let mut remaining = total_samples;

    if let Some(secs) = replay_secs {
        let cfg = InstantReplayConfig::new(secs, sample_rate_hz, freq_hz, SigMfDataType::Ci16Le);
        let mut replay = match InstantReplayBuffer::new(cfg) {
            Ok(r) => r,
            Err(err) => return emit_err("record", &err.to_string(), json_out),
        };
        while remaining > 0 {
            let take = remaining.min(block_len);
            let block = match source.read_block(take) {
                Ok(b) => b,
                Err(err) => return emit_err("record", &err.to_string(), json_out),
            };
            remaining -= block.samples.len();
            replay.push_block(&block);
        }
        let summary = match replay.dump_last(Path::new(output), f64::from(secs), None) {
            Ok(s) => s,
            Err(err) => return emit_err("record", &err.to_string(), json_out),
        };
        return if json_out {
            stdout_exit_code(stdout_writeln(
                &serde_json::to_string(&summary).unwrap_or_default(),
            ))
        } else {
            stdout_exit_code(stdout_writeln(&format!(
                "record (replay): meta={} data={} samples={}",
                summary.meta_path, summary.data_path, summary.samples_written
            )))
        };
    }

    let mut sink = match SigMfSink::create(output, SigMfDataType::Ci16Le, sample_rate_hz, freq_hz) {
        Ok(s) => s,
        Err(err) => return emit_err("record", &err.to_string(), json_out),
    };

    let mut written = 0u64;
    let mut last_rms = -120.0_f32;
    let mut last_peak = -120.0_f32;
    while remaining > 0 {
        let take = remaining.min(block_len);
        let block = match source.read_block(take) {
            Ok(b) => b,
            Err(err) => return emit_err("record", &err.to_string(), json_out),
        };
        remaining -= block.samples.len();
        last_rms = mean_power_dbfs(&block.samples);
        last_peak = peak_power_dbfs(&block.samples);
        written += block.samples.len() as u64;
        if let Err(err) = sink.write_block(&block) {
            return emit_err("record", &err.to_string(), json_out);
        }
    }

    let paths = sink.paths().clone();
    if let Err(err) = sink.finish() {
        return emit_err("record", &err.to_string(), json_out);
    }

    if json_out {
        stdout_exit_code(stdout_writeln(
            &json!({
                "command": "record",
                "device": source.info().id,
                "metaPath": paths.meta.display().to_string(),
                "dataPath": paths.data.display().to_string(),
                "samplesWritten": written,
                "sampleRateHz": sample_rate_hz,
                "centerFreqHz": freq_hz,
                "rmsDbfs": (last_rms * 100.0).round() / 100.0,
                "peakDbfs": (last_peak * 100.0).round() / 100.0,
            })
            .to_string(),
        ))
    } else {
        stdout_exit_code(stdout_writeln(&format!(
            "record: device={} meta={} data={} samples={written}",
            source.info().id,
            paths.meta.display(),
            paths.data.display()
        )))
    }
}

#[allow(clippy::too_many_arguments)]
pub fn cmd_sat(
    tle_file: Option<&str>,
    lat_deg: f64,
    lon_deg: f64,
    alt_m: f64,
    hours: f64,
    min_el_deg: f64,
    downlink_hz: f64,
    json_out: bool,
) -> ExitCode {
    if !lat_deg.is_finite() || !(-90.0..=90.0).contains(&lat_deg) {
        return emit_err("sat", "--lat must be finite within -90..=90", json_out);
    }
    if !lon_deg.is_finite() || !(-180.0..=180.0).contains(&lon_deg) {
        return emit_err("sat", "--lon must be finite within -180..=180", json_out);
    }
    if !alt_m.is_finite() {
        return emit_err("sat", "--alt must be finite", json_out);
    }
    if !hours.is_finite() || hours <= 0.0 {
        return emit_err("sat", "--hours must be finite and greater than 0", json_out);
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
    let tle_text = if let Some(path) = tle_file {
        match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(err) => {
                return emit_err(
                    "sat",
                    &format!("failed to read TLE '{path}': {err}"),
                    json_out,
                )
            }
        }
    } else {
        SAMPLE_NOAA19_TLE.to_string()
    };
    let tle = match Tle::parse(&tle_text) {
        Ok(t) => t,
        Err(err) => return emit_err("sat", &err.to_string(), json_out),
    };

    let observer = ObserverLocation {
        lat_deg,
        lon_deg,
        alt_m,
    };
    let start = tle.epoch_unix_s;
    let end = start + hours.clamp(0.5, 48.0) * 3600.0;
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
                "minElevationDeg": min_el_deg,
                "passes": passes,
                "dopplerSamplePoints": sample_doppler.map_or(0, |d| d.entries.len()),
            })
            .to_string(),
        ))
    } else {
        match stdout_writeln(&format!(
            "sat: {} (NORAD {}) — {} pass(es) above {min_el_deg:.1}°",
            tle.name,
            tle.norad_id,
            passes.len()
        )) {
            StdoutStatus::Ok => {}
            other => return stdout_exit_code(other),
        }
        for p in &passes {
            match stdout_writeln(&format!(
                "  AOS={:.0} TCA={:.0} LOS={:.0} max_el={:.1}° freq={:.0} Hz",
                p.aos_unix_s, p.tca_unix_s, p.los_unix_s, p.max_elevation_deg, p.downlink_freq_hz
            )) {
                StdoutStatus::Ok => {}
                other => return stdout_exit_code(other),
            }
        }
        ExitCode::SUCCESS
    }
}

pub fn cmd_watch(
    freq_hz: u64,
    sample_rate_hz: u32,
    ticks: u32,
    device: Option<&str>,
    log_path: Option<&str>,
    json_out: bool,
) -> ExitCode {
    if sample_rate_hz == 0 {
        return emit_err("watch", "--sample-rate must be greater than 0", json_out);
    }
    let source = match open_source(device, None, freq_hz, sample_rate_hz) {
        Ok(s) => s,
        Err(err) => return emit_err("watch", &err, json_out),
    };
    let dev_info = source.info().clone();
    let dev_id = dev_info.id.clone();
    let mut arb = DeviceArbiter::new();
    arb.register_device(dev_info);

    let mut cfg = WatchConfig::new(dev_id.clone(), ItuRegion::ItuR1Es, freq_hz);
    cfg.idle_sample_rate_hz = sample_rate_hz;

    let mut machine = match WatchMachine::new(cfg) {
        Ok(m) => m,
        Err(err) => return emit_err("watch", &err.to_string(), json_out),
    };

    if let Some(path) = log_path {
        match JsonlEventLog::open(path) {
            Ok(log) => machine = machine.with_event_log(Box::new(log)),
            Err(err) => return emit_err("watch", &err.to_string(), json_out),
        }
    } else {
        machine = machine.with_event_log(Box::new(MemoryEventLog::new()));
    }

    let now = now_unix_s();
    let start_ev = match machine.start(&mut arb, now) {
        Ok(e) => e,
        Err(err) => return emit_err("watch", &err.to_string(), json_out),
    };
    let start_status = if json_out {
        stdout_writeln(&serde_json::to_string(&start_ev).unwrap_or_default())
    } else {
        stdout_writeln(&format!("watch: started on {dev_id} @ {freq_hz} Hz"))
    };
    match start_status {
        StdoutStatus::Ok => {}
        other => return stdout_exit_code(other),
    }

    let total_ticks = ticks.max(1);
    for i in 1..=total_ticks {
        match machine.tick(&mut arb, now + f64::from(i)) {
            Ok(events) => {
                for ev in events {
                    let ev_status = if json_out {
                        stdout_writeln(&serde_json::to_string(&ev).unwrap_or_default())
                    } else {
                        stdout_writeln(&format!("watch: event {:?}", ev.event))
                    };
                    match ev_status {
                        StdoutStatus::Ok => {}
                        other => return stdout_exit_code(other),
                    }
                }
            }
            Err(err) => return emit_err("watch", &err.to_string(), json_out),
        }
    }

    if let Ok(stop_ev) = machine.stop(&mut arb, now + f64::from(total_ticks) + 1.0) {
        let stop_status = if json_out {
            stdout_writeln(&serde_json::to_string(&stop_ev).unwrap_or_default())
        } else {
            stdout_writeln(&format!(
                "watch: stopped cleanly after {total_ticks} tick(s)"
            ))
        };
        return stdout_exit_code(stop_status);
    }
    ExitCode::SUCCESS
}

fn emit_err(command: &str, message: &str, json_out: bool) -> ExitCode {
    if json_out {
        let _ = stdout_writeln(&json!({ "error": message, "command": command }).to_string());
    } else {
        eprintln!("cq-sentinel {command}: {message}");
    }
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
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
            cmd_record(145_775_000, 0, 0.1, "out", None, None, None, true),
            ExitCode::FAILURE
        );
        assert_eq!(
            cmd_record(
                145_775_000,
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
            cmd_watch(145_775_000, 0, 1, None, None, true),
            ExitCode::FAILURE
        );
        assert_eq!(
            cmd_sat(None, 91.0, 0.0, 0.0, 1.0, 10.0, 137_100_000.0, true),
            ExitCode::FAILURE
        );
        assert_eq!(
            cmd_sat(None, 40.0, -3.7, 0.0, f64::NAN, 10.0, 137_100_000.0, true),
            ExitCode::FAILURE
        );
        assert_eq!(
            cmd_sat(None, 40.0, -3.7, 0.0, 1.0, 95.0, 137_100_000.0, true),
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
                duration_ms: 500,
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
            duration_ms: 500,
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

        // Clean EOF after 1 valid block (< 16 hops): scan exits SUCCESS cleanly.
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
        std::fs::write(&eof_data, vec![0u8; 1024 * 8]).expect("write single block");
        assert_eq!(
            cmd_scan(
                144_000_000,
                150_000_000,
                2_048_000,
                6.0,
                None,
                Some(eof_meta.to_str().expect("utf8")),
                true,
            ),
            ExitCode::SUCCESS
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
