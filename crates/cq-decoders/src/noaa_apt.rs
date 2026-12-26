//! Clean-room NOAA APT weather satellite streaming decoder.
//!
//! Pipeline:
//! - Accepts interleaved complex IQ (`[I0, Q0, ...]`) at `>= 16 kHz` via `StreamingDecoder`
//!   (quadrature FM discriminator -> coherent 2400 Hz AM subcarrier envelope).
//! - Also provides `push_am_audio` for pre-demodulated 2400 Hz AM subcarrier audio.
//! - Resamples envelope to 4160 Hz (2080 pixels per 0.5 s scanline).
//! - Correlates against both **Sync A** (channel A, column 0) and **Sync B** (channel B,
//!   column 1040) normalized templates.
//! - Tracks black/white calibration references and emits assembled 2080-pixel scanlines.

use std::f64::consts::TAU;

use crate::{DecodedEvent, DecoderSpec, StreamingDecoder};

pub const LINE_WIDTH: usize = 2080;
pub const CHANNEL_B_OFFSET: usize = 1040;
pub const PIXEL_RATE_HZ: f64 = 4160.0;
pub const SUBCARRIER_HZ: f64 = 2400.0;

/// 39-sample Sync A pattern (channel A, 7 cycles of 1040 Hz square wave).
pub const SYNC_A_TEMPLATE: [f32; 39] = [
    -1.0, -1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0, 1.0,
    1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0, -1.0, -1.0,
    -1.0, -1.0, -1.0, -1.0, -1.0,
];

/// 39-sample Sync B pattern (channel B, 7 cycles of 832 Hz pulse train: 3 high, 2 low).
pub const SYNC_B_TEMPLATE: [f32; 39] = [
    -1.0, -1.0, -1.0, -1.0, 1.0, 1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0,
    -1.0, -1.0, 1.0, 1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0, -1.0, -1.0,
    1.0, 1.0, 1.0, -1.0, -1.0,
];

/// Assembled 2080-pixel NOAA APT scanline row.
#[derive(Debug, Clone, PartialEq)]
pub struct NoaaAptLine {
    pub line_index: usize,
    pub sync_a_score: f32,
    pub sync_b_score: f32,
    pub snr_db: f32,
    pub synced: bool,
    pub pixels: Vec<u8>,
}

/// Normalized zero-mean cross-correlation of `buf[start..start + 39]` against `template`.
pub fn normalized_sync_corr(buf: &[f32], start: usize, template: &[f32; 39]) -> f32 {
    let Some(end) = start.checked_add(39) else {
        return -1.0;
    };
    if end > buf.len() {
        return -1.0;
    }
    let slice = &buf[start..end];
    if slice.iter().any(|v| !v.is_finite()) {
        return -1.0;
    }
    let mean = slice.iter().sum::<f32>() / 39.0;
    let mut num = 0.0f32;
    let mut den = 1e-6f32;
    for (&x, &t) in slice.iter().zip(template.iter()) {
        let d = x - mean;
        num += d * t;
        den += d * d;
    }
    let t_energy = template.iter().map(|&t| t * t).sum::<f32>();
    let corr = num / (t_energy * den).sqrt();
    if corr.is_finite() {
        corr
    } else {
        -1.0
    }
}

/// Streaming NOAA APT scanline decoder.
pub struct NoaaAptDecoder {
    spec: DecoderSpec,
    prev_i: f32,
    prev_q: f32,
    lo_phase: f64,
    lpf_i: f32,
    lpf_q: f32,
    resample_phase: f64,
    env_tmp: Vec<f32>,
    env_buf: Vec<f32>,
    line_count: usize,
    black_ref: f32,
    white_ref: f32,
    elapsed_sec: f64,
}

impl NoaaAptDecoder {
    pub fn new(spec: DecoderSpec) -> Self {
        Self {
            spec,
            prev_i: 1.0,
            prev_q: 0.0,
            lo_phase: 0.0,
            lpf_i: 0.0,
            lpf_q: 0.0,
            resample_phase: 0.0,
            env_tmp: Vec::new(),
            env_buf: Vec::new(),
            line_count: 0,
            black_ref: 0.05,
            white_ref: 0.85,
            elapsed_sec: 0.0,
        }
    }

    pub fn total_lines(&self) -> usize {
        self.line_count
    }

    /// Processes interleaved complex IQ samples at `sample_rate_hz` (`>= 16_000 Hz`).
    pub fn process_interleaved_iq(&mut self, iq: &[f32], sample_rate_hz: u32) -> Vec<NoaaAptLine> {
        let count = iq.len() / 2;
        if count == 0 || sample_rate_hz < 16_000 {
            return Vec::new();
        }
        let sr = f64::from(sample_rate_hz);
        let lo_step = TAU * SUBCARRIER_HZ / sr;
        let fm_scale = (sr / (TAU * 17_000.0)) as f32;
        let alpha = (1.0 - (-TAU * 2_000.0 / sr).exp()) as f32;

        self.env_tmp.clear();
        self.env_tmp.reserve(count);

        for i in 0..count {
            let raw_re = iq[i * 2];
            let raw_im = iq[i * 2 + 1];
            let re = if raw_re.is_finite() { raw_re } else { 0.0 };
            let im = if raw_im.is_finite() { raw_im } else { 0.0 };

            let dr = re.mul_add(self.prev_i, im * self.prev_q);
            let di = im.mul_add(self.prev_i, -re * self.prev_q);
            self.prev_i = re;
            self.prev_q = im;
            let raw_audio = di.atan2(dr) * fm_scale;
            let audio = if raw_audio.is_finite() {
                raw_audio
            } else {
                0.0
            };

            let (s, c) = self.lo_phase.sin_cos();
            self.lo_phase += lo_step;
            if self.lo_phase >= TAU {
                self.lo_phase -= TAU;
            }

            let mix_i = audio * c as f32;
            let mix_q = -audio * s as f32;
            self.lpf_i += alpha * (mix_i - self.lpf_i);
            self.lpf_q += alpha * (mix_q - self.lpf_q);
            self.env_tmp.push(2.0 * self.lpf_i.hypot(self.lpf_q));
        }

        self.resample_and_emit(count, sr)
    }

    /// Processes already FM-demodulated 2400 Hz AM subcarrier audio samples.
    pub fn push_am_audio(&mut self, audio: &[f32], sample_rate_hz: u32) -> Vec<NoaaAptLine> {
        let count = audio.len();
        if count == 0 || sample_rate_hz < 8_000 {
            return Vec::new();
        }
        let sr = f64::from(sample_rate_hz);
        let lo_step = TAU * SUBCARRIER_HZ / sr;
        let alpha = (1.0 - (-TAU * 2_000.0 / sr).exp()) as f32;

        self.env_tmp.clear();
        self.env_tmp.reserve(count);
        for &raw_sample in audio {
            let sample = if raw_sample.is_finite() {
                raw_sample
            } else {
                0.0
            };
            let (s, c) = self.lo_phase.sin_cos();
            self.lo_phase += lo_step;
            if self.lo_phase >= TAU {
                self.lo_phase -= TAU;
            }
            let mix_i = sample * c as f32;
            let mix_q = -sample * s as f32;
            self.lpf_i += alpha * (mix_i - self.lpf_i);
            self.lpf_q += alpha * (mix_q - self.lpf_q);
            self.env_tmp.push(2.0 * self.lpf_i.hypot(self.lpf_q));
        }

        self.resample_and_emit(count, sr)
    }

    fn resample_and_emit(&mut self, count: usize, sr: f64) -> Vec<NoaaAptLine> {
        let step = sr / PIXEL_RATE_HZ;
        while self.resample_phase < count.saturating_sub(1) as f64 {
            let i0 = self.resample_phase as usize;
            let frac = (self.resample_phase - i0 as f64) as f32;
            let e0 = self.env_tmp[i0];
            let e1 = self.env_tmp[i0 + 1];
            self.env_buf.push(e0 + frac * (e1 - e0));
            self.resample_phase += step;
        }
        self.resample_phase -= count as f64;
        if self.resample_phase < 0.0 {
            self.resample_phase = 0.0;
        }

        let mut lines = Vec::new();
        while self.env_buf.len() >= LINE_WIDTH + 160 {
            let mut best_idx = 0usize;
            let mut best_a = -1.0f32;
            for off in 0..160usize {
                let sc = normalized_sync_corr(&self.env_buf, off, &SYNC_A_TEMPLATE);
                if sc > best_a {
                    best_a = sc;
                    best_idx = off;
                }
            }

            let synced = best_a >= 0.45;
            let line_start = if synced { best_idx } else { 0 };
            if self.env_buf.len() < line_start + LINE_WIDTH {
                break;
            }

            let sync_b_score = normalized_sync_corr(
                &self.env_buf,
                line_start + CHANNEL_B_OFFSET,
                &SYNC_B_TEMPLATE,
            );

            let line_slice = &self.env_buf[line_start..line_start + LINE_WIDTH];
            let mut line_min = line_slice[0];
            let mut line_max = line_slice[0];
            let mut sum = 0.0f32;
            for &v in line_slice {
                line_min = line_min.min(v);
                line_max = line_max.max(v);
                sum += v;
            }

            self.black_ref = 0.85 * self.black_ref + 0.15 * line_min;
            self.white_ref = 0.85 * self.white_ref + 0.15 * line_max.max(self.black_ref + 0.05);
            let span = (self.white_ref - self.black_ref).max(0.05);
            let inv_span = 255.0 / span;

            let mean = sum / LINE_WIDTH as f32;
            let snr_db =
                (20.0 * (span / (mean * 0.25).max(1e-3)).max(1e-4).log10()).clamp(0.0, 35.0);

            let pixels: Vec<u8> = line_slice
                .iter()
                .map(|&v| ((v - self.black_ref) * inv_span).round().clamp(0.0, 255.0) as u8)
                .collect();

            lines.push(NoaaAptLine {
                line_index: self.line_count,
                sync_a_score: best_a,
                sync_b_score,
                snr_db,
                synced,
                pixels,
            });
            self.line_count += 1;
            self.env_buf.drain(0..line_start + LINE_WIDTH);
        }

        lines
    }
}

impl StreamingDecoder for NoaaAptDecoder {
    fn spec(&self) -> &DecoderSpec {
        &self.spec
    }

    fn push_audio_or_iq(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<DecodedEvent> {
        let ts = self.elapsed_sec;
        if sample_rate_hz > 0 {
            self.elapsed_sec += (samples.len() / 2) as f64 / f64::from(sample_rate_hz);
        }
        self.process_interleaved_iq(samples, sample_rate_hz)
            .into_iter()
            .map(|line| DecodedEvent {
                decoder_id: self.spec.id.to_string(),
                timestamp_utc: format!("{ts:.3}s"),
                freq_hz: self.spec.default_freq_r1_hz,
                snr_db_x10: Some((line.snr_db * 10.0).round() as i32),
                payload: serde_json::json!({
                    "line_index": line.line_index,
                    "width": line.pixels.len(),
                    "synced": line.synced,
                    "sync_a_score": line.sync_a_score,
                    "sync_b_score": line.sync_b_score,
                    "pixels": line.pixels,
                }),
            })
            .collect()
    }

    fn reset(&mut self) {
        self.prev_i = 1.0;
        self.prev_q = 0.0;
        self.lo_phase = 0.0;
        self.lpf_i = 0.0;
        self.lpf_q = 0.0;
        self.resample_phase = 0.0;
        self.env_tmp.clear();
        self.env_buf.clear();
        self.line_count = 0;
        self.black_ref = 0.05;
        self.white_ref = 0.85;
        self.elapsed_sec = 0.0;
    }
}
