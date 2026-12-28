//! Modulators that put independently generated audio on a carrier, as an SDR would capture it.

#![allow(dead_code)]

use std::f64::consts::TAU;
use std::path::{Path, PathBuf};

use cq_decoders::meteor_lrpt as lrpt;

pub type Iq = Vec<(f64, f64)>;

pub fn fixture(name: &str) -> (Vec<f64>, f64) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    let bytes = std::fs::read(&path).expect("fixture");
    let rate = u32::from_le_bytes(bytes[24..28].try_into().expect("rate"));
    let data = bytes
        .windows(4)
        .position(|w| w == b"data")
        .expect("data chunk")
        + 8;
    let audio = bytes[data..]
        .iter()
        .map(|&b| (f64::from(b) - 128.0) / 128.0)
        .collect();
    (audio, f64::from(rate))
}

/// Linear interpolation to `fs`.
pub fn stretch(audio: &[f64], rate: f64, fs: f64) -> Vec<f64> {
    let n = ((audio.len() - 1) as f64 * fs / rate) as usize;
    (0..n)
        .map(|i| {
            let t = i as f64 * rate / fs;
            let k = t as usize;
            audio[k] + (audio[k + 1] - audio[k]) * (t - k as f64)
        })
        .collect()
}

pub fn fm(audio: &[f64], fs: f64, deviation_hz: f64) -> Iq {
    let mut phase = 0.0f64;
    audio
        .iter()
        .map(|a| {
            phase += TAU * deviation_hz * a / fs;
            (phase.cos(), phase.sin())
        })
        .collect()
}

pub fn am(audio: &[f64], depth: f64) -> Iq {
    audio.iter().map(|a| (1.0 + depth * a, 0.0)).collect()
}

/// Upper sideband by Weaver's method: the audio frequency becomes the RF offset.
pub fn usb(audio: &[f64], rate: f64, fs: f64) -> Iq {
    const HALF: i32 = 60;
    let mid = 1_700.0;
    let fir: Vec<f64> = (-HALF..=HALF)
        .map(|k| {
            let k = f64::from(k);
            let c = 2.0 * 1_600.0 / rate;
            let sinc = if k == 0.0 {
                c
            } else {
                (TAU / 2.0 * c * k).sin() / (TAU / 2.0 * k)
            };
            sinc * (0.54 + 0.46 * (TAU / 2.0 * k / f64::from(HALF)).cos())
        })
        .collect();
    let part = |f: fn(f64) -> f64| -> Vec<f64> {
        let mixed: Vec<f64> = audio
            .iter()
            .enumerate()
            .map(|(i, a)| a * f(TAU * mid * i as f64 / rate))
            .collect();
        let low: Vec<f64> = mixed
            .windows(fir.len())
            .map(|w| w.iter().zip(&fir).map(|(x, h)| x * h).sum())
            .collect();
        stretch(&low, rate, fs)
    };
    let (i, q) = (part(f64::cos), part(|a| -a.sin()));
    shift(&i.into_iter().zip(q).collect::<Iq>(), fs, mid)
}

pub fn shift(iq: &[(f64, f64)], fs: f64, hz: f64) -> Iq {
    iq.iter()
        .enumerate()
        .map(|(n, &(i, q))| {
            let (s, c) = (TAU * (hz * n as f64 / fs).fract()).sin_cos();
            (i * c - q * s, i * s + q * c)
        })
        .collect()
}

/// White Gaussian noise added to `iq`, as unsigned 8-bit IQ.
pub fn cu8(iq: &[(f64, f64)], amplitude: f64, noise_rms: f64) -> Vec<u8> {
    let mut state = 0x1234_5678_9ABC_DEF1u64;
    let mut uniform = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        ((state >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    };
    iq.iter()
        .flat_map(|&(i, q)| {
            let (r, a) = (noise_rms * (-uniform().ln()).sqrt(), TAU * uniform());
            [i * amplitude + r * a.cos(), q * amplitude + r * a.sin()]
        })
        .map(|x| (x * 127.5 + 127.5).round().clamp(0.0, 255.0) as u8)
        .collect()
}

/// A `SigMF` recording of the `gen_packets` APRS audio, FM modulated at `aprs_hz`, centred
/// 40 kHz above it.
pub fn write_aprs_sigmf(dir: &Path, rate: u32, aprs_hz: u64) -> (PathBuf, u64) {
    let center_hz = aprs_hz + 40_000;
    let (audio, audio_sr) = fixture("aprs_gen_packets.wav");
    let fs = f64::from(rate);
    // Pad with brief silence before/after so the filter settles cleanly.
    let mut padded = vec![0.0_f64; (audio_sr * 0.1) as usize];
    padded.extend_from_slice(&audio);
    padded.extend(std::iter::repeat_n(0.0, (audio_sr * 0.1) as usize));
    let stretched = stretch(&padded, audio_sr, fs);
    let baseband = fm(&stretched, fs, 3_000.0);
    let shifted = shift(&baseband, fs, aprs_hz as f64 - center_hz as f64);

    let data_path = dir.join("aprs.sigmf-data");
    let meta_path = dir.join("aprs.sigmf-meta");
    let mut raw = Vec::with_capacity(shifted.len() * 8);
    for (i, q) in shifted {
        raw.extend_from_slice(&(i as f32 * 0.5).to_le_bytes());
        raw.extend_from_slice(&(q as f32 * 0.5).to_le_bytes());
    }
    std::fs::write(&data_path, &raw).expect("write sigmf-data");
    let meta = serde_json::json!({
        "global": {
            "core:datatype": "cf32_le",
            "core:sample_rate": rate,
            "core:version": "1.0.0"
        },
        "captures": [{
            "core:sample_start": 0,
            "core:frequency": center_hz
        }],
        "annotations": []
    });
    std::fs::write(&meta_path, serde_json::to_string_pretty(&meta).unwrap())
        .expect("write sigmf-meta");
    (meta_path, center_hz)
}

/// Frames of Meteor-M N2-4 as `SatDump` saved them, on air again at 72 kbaud.
pub fn meteor(rate: u32) -> Iq {
    let mut cadus =
        include_bytes!("../../../cq-decoders/tests/fixtures/meteor/n2-4_lines.cadu").to_vec();
    for cadu in cadus.chunks_exact_mut(lrpt::CADU_LEN) {
        // The satellite randomizes what follows the marker; the same operation undoes it.
        let payload = (&mut cadu[4..]).try_into().expect("payload");
        lrpt::ccsds_derandomize_inplace(payload);
    }
    let symbols: Vec<(f32, f32)> =
        lrpt::conv_encode_bytes(&lrpt::nrzm_encode_bytes(&cadus), false, 64)
            .into_iter()
            .map(|(i, q)| (f32::from(i.signum()), f32::from(q.signum())))
            .collect();
    let iq = lrpt::oqpsk_modulate_symbols(&symbols, 4, lrpt::RRC_ALPHA);
    // From four samples per symbol to `rate`.
    let step = 4.0 * 72_000.0 / f64::from(rate);
    let count = ((iq.len() / 2 - 4) as f64 / step) as usize;
    (0..count)
        .map(|n| {
            let at = 1.0 + n as f64 * step;
            let (base, frac) = (at as usize, at.fract());
            let rail = |r: usize| {
                let p = [0, 1, 2, 3].map(|k| f64::from(iq[2 * (base + k - 1) + r]));
                // Catmull-Rom interpolation
                let cubic = 3.0 * (p[1] - p[2]) + p[3] - p[0];
                let square = 2.0 * p[0] - 5.0 * p[1] + 4.0 * p[2] - p[3];
                p[1] + 0.5 * frac * (p[2] - p[0] + frac * (square + frac * cubic))
            };
            (rail(0), rail(1))
        })
        .collect()
}
