//! One-shot and streaming CLI subcommands (`spectrum`, `tune`, `scan`, `decode`, `record`, `sat`, `watch`).

use std::path::Path;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use cq_decoders::{DecoderKind, DecoderRegistry, DecoderStatus};
use cq_dsp::{
    bin_to_freq_hz, mean_power_dbfs, peak_power_dbfs, SpectrumConfig, SpectrumEngine, WindowType,
};
use cq_engine::{
    generate_doppler_schedule, predict_passes, AudioFormat, DeviceArbiter, InstantReplayBuffer,
    InstantReplayConfig, JsonlEventLog, MemoryEventLog, MultiVfoChannelizer, ObserverLocation, Tle,
    VfoChannelConfig, VfoDemodKind, WatchConfig, WatchMachine, WavWriter,
};
use cq_hw::{SdrBackend, SigMfDataType, SigMfSink, SigMfSource, SimDevice};
use cq_protocol::{ItuRegion, LeasePriority};
use serde_json::{json, Value};

/// Built-in fallback NOAA 19 TLE used for hardware-free / offline `sat` demonstrations.
pub const SAMPLE_NOAA19_TLE: &str = "\
NOAA 19
1 33591U 09005A   25001.50000000  .00000072  00000-0  64642-4 0  9993
2 33591  99.1886  17.4201 0014242 292.1112  67.8551 14.12500682820999";

/// Open either a `SigMfSource` (when `--sigmf` is provided) or a deterministic `SimDevice`.
pub fn open_source(
    sigmf_path: Option<&str>,
    center_freq_hz: u64,
    sample_rate_hz: u32,
) -> Result<Box<dyn SdrBackend>, String> {
    if let Some(path) = sigmf_path {
        let mut src =
            SigMfSource::open(path).map_err(|e| format!("failed to open SigMF '{path}': {e}"))?;
        let _ = src.tune(center_freq_hz);
        Ok(Box::new(src))
    } else {
        Ok(Box::new(SimDevice::multi_carrier_preset(
            center_freq_hz,
            sample_rate_hz,
            cq_hw::DEFAULT_SIM_SEED,
        )))
    }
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
    sigmf: Option<&str>,
    json_out: bool,
) -> ExitCode {
    let mut source = match open_source(sigmf, freq_hz, sample_rate_hz) {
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
    let _ = engine.process_block(&block.samples);
    let noise_floor = engine.noise_floor_dbfs();
    let peaks = find_top_peaks(
        engine.last_dbfs(),
        noise_floor,
        freq_hz as f64,
        f64::from(sample_rate_hz),
        top_k,
    );

    if json_out {
        let payload = json!({
            "command": "spectrum",
            "device": source.info().id,
            "centerFreqHz": freq_hz,
            "sampleRateHz": sample_rate_hz,
            "fftSize": fft_size,
            "noiseFloorDbfs": (noise_floor * 100.0).round() / 100.0,
            "peaks": peaks,
        });
        println!("{payload}");
    } else {
        println!(
            "spectrum: device={} center={} Hz sr={} Hz floor={noise_floor:.1} dBFS peaks={}",
            source.info().id,
            freq_hz,
            sample_rate_hz,
            peaks.len()
        );
        for p in &peaks {
            println!(
                "  {:.0} Hz  power={:.1} dBFS  snr={:.1} dB",
                p["freqHz"].as_f64().unwrap_or(0.0),
                p["powerDbfs"].as_f64().unwrap_or(0.0),
                p["snrDb"].as_f64().unwrap_or(0.0),
            );
        }
    }
    ExitCode::SUCCESS
}

#[allow(clippy::too_many_arguments)]
pub fn cmd_tune(
    freq_hz: u64,
    mode: &str,
    sample_rate_hz: u32,
    duration_s: f64,
    output: Option<&str>,
    sigmf: Option<&str>,
    json_out: bool,
) -> ExitCode {
    let mut source = match open_source(sigmf, freq_hz, sample_rate_hz) {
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
            Err(err) => return emit_err("tune", &err.to_string(), json_out),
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
        println!(
            "{}",
            json!({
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
        );
    } else {
        println!(
            "tune: device={dev_id} freq={freq_hz} Hz mode={mode} power={last_power:.1} dBFS frames={audio_frames}{}",
            output.map_or(String::new(), |p| format!(" saved={p}"))
        );
    }
    ExitCode::SUCCESS
}

pub fn cmd_scan(
    start_hz: u64,
    end_hz: u64,
    sample_rate_hz: u32,
    threshold_db: f32,
    sigmf: Option<&str>,
    json_out: bool,
) -> ExitCode {
    if end_hz <= start_hz {
        return emit_err(
            "scan",
            "end frequency must be greater than start frequency",
            json_out,
        );
    }
    let step_hz = (f64::from(sample_rate_hz) * 0.8).max(1.0) as u64;
    let mut source = match open_source(sigmf, start_hz, sample_rate_hz) {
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
        let _ = source.tune(freq);
        let Ok(block) = source.read_block(fft_size) else {
            break;
        };
        let _ = engine.process_block(&block.samples);
        let floor = engine.noise_floor_dbfs();
        let (peak_bin, peak_db) = engine.peak_bin();
        if peak_db >= floor + threshold_db {
            let peak_freq =
                bin_to_freq_hz(peak_bin, fft_size, freq as f64, f64::from(sample_rate_hz));
            let hit = json!({
                "centerFreqHz": freq,
                "peakFreqHz": peak_freq.round(),
                "powerDbfs": (peak_db * 100.0).round() / 100.0,
                "noiseFloorDbfs": (floor * 100.0).round() / 100.0,
                "snrDb": ((peak_db - floor) * 100.0).round() / 100.0,
            });
            if json_out {
                println!("{hit}");
            } else {
                println!(
                    "  hit {:.0} Hz  power={peak_db:.1} dBFS  snr={:.1} dB",
                    peak_freq,
                    peak_db - floor
                );
            }
            hits.push(hit);
        }
        freq = freq.saturating_add(step_hz);
        hops += 1;
    }

    if !json_out {
        println!(
            "scan: scanned {hops} hop(s) across {start_hz}..={end_hz} Hz, hits={}",
            hits.len()
        );
    }
    ExitCode::SUCCESS
}

pub fn cmd_decode(
    protocol: &str,
    freq_hz: Option<u64>,
    duration_ms: u64,
    list: bool,
    sigmf: Option<&str>,
    json_out: bool,
) -> ExitCode {
    let reg = DecoderRegistry;
    if list {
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
            println!("{}", json!({ "decoders": items }));
        } else {
            for s in reg.all() {
                println!(
                    "  {:<12} {:<12?} {} Hz  {}",
                    s.id, s.status, s.default_freq_r1_hz, s.display_name
                );
            }
        }
        return ExitCode::SUCCESS;
    }

    let Some(spec) = reg.get(protocol) else {
        return emit_err("decode", &format!("unknown decoder '{protocol}'"), json_out);
    };

    if spec.status == DecoderStatus::Planned {
        let msg = format!(
            "decoder '{}' ({}) is planned and not yet implemented",
            spec.id, spec.display_name
        );
        if json_out {
            println!(
                "{}",
                json!({ "command": "decode", "protocol": spec.id, "status": "planned", "events": [], "message": msg })
            );
            return ExitCode::SUCCESS;
        }
        eprintln!("decode: {msg}");
        return ExitCode::SUCCESS;
    }

    let target_freq = freq_hz.unwrap_or_else(|| spec.default_freq_hz(ItuRegion::ItuR1Es));
    let sample_rate = spec.bandwidth_hz.clamp(48_000, 2_048_000);
    let mut source = match open_source(sigmf, target_freq, sample_rate) {
        Ok(s) => s,
        Err(err) => return emit_err("decode", &err, json_out),
    };

    let num_samples = ((duration_ms.clamp(200, 15_000) as f64 / 1000.0) * f64::from(sample_rate))
        .round() as usize;
    let Ok(block) = source.read_block(num_samples.min(131_072)) else {
        return emit_err("decode", "failed to read IQ samples", json_out);
    };

    let audio: Vec<f32> = block.samples.iter().map(|c| c.re).collect();
    let events = match spec.kind {
        DecoderKind::Streaming => reg
            .create_streaming(spec.id)
            .map(|mut d| d.push_audio_or_iq(&audio, sample_rate))
            .unwrap_or_default(),
        DecoderKind::UtcWindowed => reg
            .create_utc_windowed(spec.id)
            .map(|mut d| d.decode_window(&audio, sample_rate, "1970-01-01T00:00:00Z"))
            .unwrap_or_default(),
    };

    if json_out {
        println!(
            "{}",
            json!({
                "command": "decode",
                "protocol": spec.id,
                "status": spec.status,
                "freqHz": target_freq,
                "sampleRateHz": sample_rate,
                "samplesProcessed": audio.len(),
                "events": events,
            })
        );
    } else {
        println!(
            "decode: protocol={} freq={target_freq} Hz samples={} events={}",
            spec.id,
            audio.len(),
            events.len()
        );
    }
    ExitCode::SUCCESS
}

pub fn cmd_record(
    freq_hz: u64,
    sample_rate_hz: u32,
    duration_s: f64,
    output: &str,
    replay_secs: Option<u32>,
    sigmf: Option<&str>,
    json_out: bool,
) -> ExitCode {
    let mut source = match open_source(sigmf, freq_hz, sample_rate_hz) {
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
        if json_out {
            println!("{}", serde_json::to_string(&summary).unwrap_or_default());
        } else {
            println!(
                "record (replay): meta={} data={} samples={}",
                summary.meta_path, summary.data_path, summary.samples_written
            );
        }
        return ExitCode::SUCCESS;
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
        println!(
            "{}",
            json!({
                "command": "record",
                "metaPath": paths.meta.display().to_string(),
                "dataPath": paths.data.display().to_string(),
                "samplesWritten": written,
                "sampleRateHz": sample_rate_hz,
                "centerFreqHz": freq_hz,
                "rmsDbfs": (last_rms * 100.0).round() / 100.0,
                "peakDbfs": (last_peak * 100.0).round() / 100.0,
            })
        );
    } else {
        println!(
            "record: meta={} data={} samples={written}",
            paths.meta.display(),
            paths.data.display()
        );
    }
    ExitCode::SUCCESS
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
        println!(
            "{}",
            json!({
                "command": "sat",
                "satellite": tle.name,
                "noradId": tle.norad_id,
                "observer": observer,
                "minElevationDeg": min_el_deg,
                "passes": passes,
                "dopplerSamplePoints": sample_doppler.map_or(0, |d| d.entries.len()),
            })
        );
    } else {
        println!(
            "sat: {} (NORAD {}) — {} pass(es) above {min_el_deg:.1}°",
            tle.name,
            tle.norad_id,
            passes.len()
        );
        for p in &passes {
            println!(
                "  AOS={:.0} TCA={:.0} LOS={:.0} max_el={:.1}° freq={:.0} Hz",
                p.aos_unix_s, p.tca_unix_s, p.los_unix_s, p.max_elevation_deg, p.downlink_freq_hz
            );
        }
    }
    ExitCode::SUCCESS
}

pub fn cmd_watch(
    freq_hz: u64,
    sample_rate_hz: u32,
    ticks: u32,
    log_path: Option<&str>,
    json_out: bool,
) -> ExitCode {
    let sim = SimDevice::new(freq_hz, sample_rate_hz);
    let mut arb = DeviceArbiter::new();
    arb.register_device(sim.info().clone());

    let mut cfg = WatchConfig::new(sim.info().id.clone(), ItuRegion::ItuR1Es, freq_hz);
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
    if json_out {
        println!("{}", serde_json::to_string(&start_ev).unwrap_or_default());
    } else {
        println!("watch: started on {} @ {freq_hz} Hz", sim.info().id);
    }

    let total_ticks = ticks.max(1);
    for i in 1..=total_ticks {
        match machine.tick(&mut arb, now + f64::from(i)) {
            Ok(events) => {
                for ev in events {
                    if json_out {
                        println!("{}", serde_json::to_string(&ev).unwrap_or_default());
                    } else {
                        println!("watch: event {:?}", ev.event);
                    }
                }
            }
            Err(err) => return emit_err("watch", &err.to_string(), json_out),
        }
    }

    if let Ok(stop_ev) = machine.stop(&mut arb, now + f64::from(total_ticks) + 1.0) {
        if json_out {
            println!("{}", serde_json::to_string(&stop_ev).unwrap_or_default());
        } else {
            println!("watch: stopped cleanly after {total_ticks} tick(s)");
        }
    }
    ExitCode::SUCCESS
}

fn emit_err(command: &str, message: &str, json_out: bool) -> ExitCode {
    if json_out {
        println!("{}", json!({ "error": message, "command": command }));
    } else {
        eprintln!("cq-sentinel {command}: {message}");
    }
    ExitCode::FAILURE
}
