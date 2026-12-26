//! Zero-allocation decision-directed Wiener Digital Noise Reduction (DNR) primitive.
//!
//! Uses 50%-overlapped periodic sqrt-Hann analysis/synthesis windows (COLA sum = 1.0)
//! with `rustfft` and an Ephraim-Malah decision-directed Wiener spectral gain.

use std::f32::consts::TAU;
use std::sync::Arc;

use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

use crate::clamp_f64_to_f32;

/// Configuration parameters for [`WienerDnr`].
#[derive(Debug, Clone, Copy)]
pub struct WienerDnrConfig {
    /// STFT frame length (must be even and >= 64; power of two recommended).
    pub fft_size: usize,
    /// Minimum spectral gain floor (e.g., `0.06` ≈ `-24 dB`).
    pub gain_floor: f32,
    /// Over-subtraction factor controlling aggressiveness (`1.0` = classic Wiener).
    pub over_subtraction: f32,
    /// Decision-directed a-priori SNR smoothing factor in `[0.0, 0.99]`.
    pub alpha_dd: f32,
    /// Gain temporal smoothing factor in `[0.0, 0.95]` to reduce musical noise.
    pub gain_smoothing: f32,
    /// Initial number of frames used to seed the noise PSD estimate.
    pub init_noise_frames: usize,
}

impl Default for WienerDnrConfig {
    fn default() -> Self {
        Self {
            fft_size: 512,
            gain_floor: 0.06,
            over_subtraction: 1.4,
            alpha_dd: 0.94,
            gain_smoothing: 0.5,
            init_noise_frames: 4,
        }
    }
}

/// Streaming zero-allocation overlap-add Wiener noise reducer.
pub struct WienerDnr {
    cfg: WienerDnrConfig,
    hop: usize,
    inv_fft_size: f32,
    fft_fwd: Arc<dyn Fft<f32>>,
    fft_inv: Arc<dyn Fft<f32>>,
    scratch: Vec<Complex32>,
    window: Vec<f32>,
    in_buf: Vec<f32>,
    in_fill: usize,
    out_accum: Vec<f32>,
    out_ready: Vec<f32>,
    out_read: usize,
    out_avail: usize,
    spectrum: Vec<Complex32>,
    noise_psd: Vec<f64>,
    prev_enh_psd: Vec<f64>,
    gain: Vec<f32>,
    frames_seen: usize,
}

impl WienerDnr {
    pub fn new(cfg: WienerDnrConfig) -> Self {
        assert!(
            cfg.fft_size >= 64 && cfg.fft_size % 2 == 0,
            "fft_size must be even and >= 64"
        );
        let n = cfg.fft_size;
        let hop = n / 2;
        let bins = hop + 1;

        let mut planner = FftPlanner::new();
        let fft_fwd = planner.plan_fft_forward(n);
        let fft_inv = planner.plan_fft_inverse(n);
        let scratch_len = fft_fwd
            .get_inplace_scratch_len()
            .max(fft_inv.get_inplace_scratch_len());

        // Periodic sqrt-Hann window so analysis * synthesis = Hann (exact 1.0 COLA at 50% overlap).
        let window: Vec<f32> = (0..n)
            .map(|i| {
                (0.5 - 0.5 * (TAU * (i as f32) / (n as f32)).cos())
                    .max(0.0)
                    .sqrt()
            })
            .collect();

        Self {
            cfg: WienerDnrConfig {
                gain_floor: if cfg.gain_floor.is_finite() {
                    cfg.gain_floor.clamp(0.0, 1.0)
                } else {
                    0.06
                },
                over_subtraction: if cfg.over_subtraction.is_finite() {
                    cfg.over_subtraction.max(0.1)
                } else {
                    1.4
                },
                alpha_dd: if cfg.alpha_dd.is_finite() {
                    cfg.alpha_dd.clamp(0.0, 0.99)
                } else {
                    0.94
                },
                gain_smoothing: if cfg.gain_smoothing.is_finite() {
                    cfg.gain_smoothing.clamp(0.0, 0.95)
                } else {
                    0.5
                },
                ..cfg
            },
            hop,
            inv_fft_size: 1.0 / (n as f32),
            fft_fwd,
            fft_inv,
            scratch: vec![Complex32::new(0.0, 0.0); scratch_len],
            window,
            in_buf: vec![0.0_f32; n],
            in_fill: 0,
            out_accum: vec![0.0_f32; n],
            out_ready: vec![0.0_f32; hop],
            out_read: 0,
            out_avail: 0,
            spectrum: vec![Complex32::new(0.0, 0.0); n],
            noise_psd: vec![1.0e-8_f64; bins],
            prev_enh_psd: vec![0.0_f64; bins],
            gain: vec![1.0_f32; bins],
            frames_seen: 0,
        }
    }

    pub fn fft_size(&self) -> usize {
        self.cfg.fft_size
    }

    pub fn latency_samples(&self) -> usize {
        self.cfg.fft_size
    }

    pub fn reset(&mut self) {
        self.in_buf.fill(0.0);
        self.in_fill = 0;
        self.out_accum.fill(0.0);
        self.out_ready.fill(0.0);
        self.out_read = 0;
        self.out_avail = 0;
        self.spectrum.fill(Complex32::new(0.0, 0.0));
        self.noise_psd.fill(1.0e-8);
        self.prev_enh_psd.fill(0.0);
        self.gain.fill(1.0);
        self.frames_seen = 0;
    }

    /// Process audio 1:1 (constant latency = `fft_size`), performing zero heap allocations.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) -> usize {
        let n = input.len().min(output.len());
        for i in 0..n {
            self.in_buf[self.in_fill] = if input[i].is_finite() { input[i] } else { 0.0 };
            self.in_fill += 1;

            if self.out_read < self.out_avail {
                output[i] = self.out_ready[self.out_read];
                self.out_read += 1;
            } else {
                output[i] = 0.0;
            }

            if self.in_fill == self.cfg.fft_size {
                self.process_frame();
                // Shift input window by one hop (50% overlap).
                self.in_buf.copy_within(self.hop..self.cfg.fft_size, 0);
                self.in_fill = self.hop;
            }
        }
        n
    }

    fn update_bin_gain(&mut self, k: usize, inst_psd: f64, is_init: bool) {
        let alpha_dd = f64::from(self.cfg.alpha_dd.clamp(0.0, 0.99));
        let over_sub = f64::from(self.cfg.over_subtraction.max(0.1));
        let g_floor = f64::from(self.cfg.gain_floor.clamp(0.0, 1.0));
        let g_smooth = f64::from(self.cfg.gain_smoothing.clamp(0.0, 0.95));

        if !inst_psd.is_finite() {
            self.gain[k] = 1.0;
            self.prev_enh_psd[k] = self.noise_psd[k].max(1.0e-10);
        } else if is_init {
            if self.frames_seen == 0 {
                self.noise_psd[k] = inst_psd.max(1.0e-10);
            } else {
                self.noise_psd[k] =
                    (0.5 * self.noise_psd[k] + 0.5 * inst_psd.max(1.0e-10)).max(1.0e-10);
            }
            self.prev_enh_psd[k] = inst_psd;
            self.gain[k] = 1.0;
        } else {
            // Unbiased activity-gated noise PSD tracker: updates gently on
            // noise-like bins while refusing to follow strong tones/speech.
            let noise = if self.noise_psd[k].is_finite() {
                self.noise_psd[k].max(1.0e-10)
            } else {
                inst_psd.max(1.0e-10)
            };
            let next_noise = if inst_psd < noise {
                0.94 * noise + 0.06 * inst_psd
            } else if inst_psd < noise * 3.5 {
                0.95 * noise + 0.05 * inst_psd
            } else {
                noise
            };
            self.noise_psd[k] = if next_noise.is_finite() {
                next_noise.max(1.0e-10)
            } else {
                noise
            };

            let n_psd = self.noise_psd[k].max(1.0e-10);
            let prev_enh = if self.prev_enh_psd[k].is_finite() && self.prev_enh_psd[k] >= 0.0 {
                self.prev_enh_psd[k]
            } else {
                0.0
            };
            let gamma = inst_psd / n_psd;
            let post_snr = (gamma - 1.0).max(0.0);
            let xi = alpha_dd * (prev_enh / n_psd) + (1.0 - alpha_dd) * post_snr;
            let target_gain = if xi.is_finite() {
                (xi / (xi + over_sub)).clamp(g_floor, 1.0)
            } else {
                1.0
            };
            let g = g_smooth * f64::from(self.gain[k]) + (1.0 - g_smooth) * target_gain;
            self.gain[k] = if g.is_finite() {
                g.clamp(g_floor, 1.0) as f32
            } else {
                1.0
            };
            let gk = f64::from(self.gain[k]);
            let enh = gk * gk * inst_psd;
            self.prev_enh_psd[k] = if enh.is_finite() { enh } else { n_psd };
        }
    }

    fn process_frame(&mut self) {
        let n = self.cfg.fft_size;
        let hop = self.hop;
        let bins = hop + 1;

        let mut max_abs = 0.0_f32;
        for i in 0..n {
            let v = self.in_buf[i] * self.window[i];
            let a = v.abs();
            if a.is_finite() && a > max_abs {
                max_abs = a;
            }
            self.spectrum[i] = Complex32::new(if v.is_finite() { v } else { 0.0 }, 0.0);
        }

        // Pre-scale extreme finite frames to prevent FFT overflow (inf - inf = NaN)
        // and subnormal collapse while tracking true PSD in f64.
        let (frame_scale, psd_scale) = if max_abs > 1.0e15 || (max_abs > 0.0 && max_abs < 1.0e-18) {
            let s = f64::from(max_abs);
            let inv = 1.0 / s;
            for c in &mut self.spectrum {
                c.re = (f64::from(c.re) * inv) as f32;
            }
            (s, s * s)
        } else {
            (1.0, 1.0)
        };

        self.fft_fwd
            .process_with_scratch(&mut self.spectrum, &mut self.scratch);

        let is_init = self.frames_seen < self.cfg.init_noise_frames;
        let inv_n = f64::from(self.inv_fft_size);

        for k in 0..bins {
            let c = self.spectrum[k];
            let re = f64::from(c.re);
            let im = f64::from(c.im);
            let inst_psd = (re * re + im * im) * inv_n * psd_scale;
            self.update_bin_gain(k, inst_psd, is_init);

            self.spectrum[k] *= self.gain[k];
            if k > 0 && k < hop {
                self.spectrum[n - k] *= self.gain[k];
            }
        }
        self.frames_seen = self.frames_seen.saturating_add(1);

        self.fft_inv
            .process_with_scratch(&mut self.spectrum, &mut self.scratch);

        for i in 0..n {
            let val =
                f64::from(self.spectrum[i].re) * inv_n * frame_scale * f64::from(self.window[i]);
            if val.is_finite() {
                self.out_accum[i] = clamp_f64_to_f32(f64::from(self.out_accum[i]) + val);
            }
        }
        self.out_ready.copy_from_slice(&self.out_accum[..hop]);
        self.out_read = 0;
        self.out_avail = hop;
        self.out_accum.copy_within(hop..n, 0);
        self.out_accum[hop..n].fill(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(x: &[f32]) -> f32 {
        let sum: f32 = x.iter().map(|v| v * v).sum();
        (sum / (x.len().max(1) as f32)).sqrt()
    }

    #[test]
    fn wiener_dnr_suppresses_stationary_noise_and_preserves_tone() {
        let sr = 48_000.0_f32;
        let n = 48_000_usize; // 1 second

        // Simple deterministic PRNG (xorshift32) for reproducible AWGN-like noise.
        let mut state = 0x1234_5678_u32;
        let mut next_noise = || -> f32 {
            let mut sum = 0.0_f32;
            for _ in 0..6 {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                sum += ((state as f32) / (u32::MAX as f32)) - 0.5;
            }
            sum * 0.25
        };

        // First 0.35s pure noise (to calibrate), next 0.65s 1 kHz tone + noise.
        let noise_only: Vec<f32> = (0..16_800).map(|_| next_noise()).collect();
        let tone_plus_noise: Vec<f32> = (0..n - 16_800)
            .map(|i| {
                let t = (i as f32) / sr;
                0.5 * (TAU * 1_000.0 * t).sin() + next_noise()
            })
            .collect();
        let mut input = Vec::with_capacity(n);
        input.extend_from_slice(&noise_only);
        input.extend_from_slice(&tone_plus_noise);

        let mut output = vec![0.0_f32; n];
        let mut dnr = WienerDnr::new(WienerDnrConfig::default());
        dnr.process(&input, &mut output);

        // Measure noise attenuation in the pure-noise tail before tone onset.
        let in_noise_rms = rms(&input[8_000..16_000]);
        let out_noise_rms = rms(&output[8_000..16_000]);
        let reduction_db = 20.0 * (in_noise_rms / out_noise_rms.max(1.0e-7)).log10();
        assert!(
            reduction_db > 10.0,
            "expected >10 dB noise reduction, got {reduction_db} dB"
        );

        // Verify tone survives with minimal loss.
        let out_tone_rms = rms(&output[24_000..44_000]);
        let expected_tone_rms = 0.5 / std::f32::consts::SQRT_2;
        assert!(
            out_tone_rms > expected_tone_rms * 0.85,
            "tone attenuated too much: out={out_tone_rms}, expected~{expected_tone_rms}"
        );
    }

    #[test]
    fn wiener_dnr_handles_zero_len_silence_high_amp_and_chunking() {
        let mut dnr = WienerDnr::new(WienerDnrConfig {
            fft_size: 128,
            gain_floor: 0.0,
            init_noise_frames: 0,
            ..WienerDnrConfig::default()
        });

        let mut empty_out = [];
        assert_eq!(dnr.process(&[], &mut empty_out), 0);

        let silence = vec![0.0_f32; 1024];
        let mut out = vec![0.0_f32; 1024];
        assert_eq!(dnr.process(&silence, &mut out), 1024);
        assert!(out.iter().all(|&x| x == 0.0));

        // High-amplitude and overflow-scale bursts must remain finite (no inf/inf or 0*inf NaN).
        let high_amp: Vec<f32> = (0..1024).map(|i| 1.0e6 * (0.1 * i as f32).sin()).collect();
        dnr.process(&high_amp, &mut out);
        assert!(out.iter().all(|x| x.is_finite()));

        let overflow = vec![1.0e20_f32; 512];
        let mut ov_out = vec![0.0_f32; 512];
        dnr.process(&overflow, &mut ov_out);
        assert!(ov_out.iter().all(|x| x.is_finite()));

        // Streaming recovery after extreme amplitude must remain finite.
        let normal: Vec<f32> = (0..1024).map(|i| 0.3 * (0.05 * i as f32).sin()).collect();
        dnr.process(&normal, &mut out);
        assert!(out.iter().all(|x| x.is_finite()));

        // Verify single-sample streaming matches bulk processing bit-for-bit after reset.
        dnr.reset();
        let mut bulk = vec![0.0_f32; normal.len()];
        dnr.process(&normal, &mut bulk);

        dnr.reset();
        let mut streamed = vec![0.0_f32; normal.len()];
        for i in 0..normal.len() {
            dnr.process(&normal[i..=i], &mut streamed[i..=i]);
        }
        assert_eq!(bulk, streamed);

        // Non-finite config parameters and mid-stream NaN/Inf samples must never poison output.
        let mut bad_cfg_dnr = WienerDnr::new(WienerDnrConfig {
            fft_size: 128,
            gain_floor: f32::NAN,
            over_subtraction: f32::NAN,
            alpha_dd: f32::NAN,
            gain_smoothing: f32::NAN,
            init_noise_frames: 0,
        });
        let mut mixed = vec![0.25_f32; 512];
        mixed[10] = f32::NAN;
        mixed[130] = f32::INFINITY;
        mixed[260] = f32::NEG_INFINITY;
        mixed[390] = f32::MAX;
        let mut mixed_out = vec![0.0_f32; 512];
        bad_cfg_dnr.process(&mixed, &mut mixed_out);
        assert!(mixed_out.iter().all(|x| x.is_finite()));

        // f32::MAX burst during init must not poison noise_psd with infinity.
        let mut max_dnr = WienerDnr::new(WienerDnrConfig {
            fft_size: 128,
            init_noise_frames: 2,
            ..WienerDnrConfig::default()
        });
        let max_burst = vec![f32::MAX; 256];
        let mut max_out = vec![0.0_f32; 256];
        max_dnr.process(&max_burst, &mut max_out);
        assert!(max_out.iter().all(|x| x.is_finite()));
        assert!(max_dnr.noise_psd.iter().all(|p| p.is_finite()));
        let subnormal = vec![f32::from_bits(1); 256];
        max_dnr.process(&subnormal, &mut max_out);
        assert!(max_out.iter().all(|x| x.is_finite()));
        // Odd-length chunk processing matches expectations without NaN.
        let odd_tone: Vec<f32> = (0..137).map(|i| 0.4 * (0.1 * i as f32).sin()).collect();
        let mut odd_out = vec![0.0_f32; 137];
        assert_eq!(max_dnr.process(&odd_tone, &mut odd_out), 137);
        assert!(odd_out.iter().all(|x| x.is_finite()));
    }
}
