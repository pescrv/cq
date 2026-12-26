//! Zero-alloc `rustfft` spectrum and waterfall engine (windowing, FFT shift, dBFS averaging).

use std::f32::consts::TAU;
use std::sync::Arc;

use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

use crate::{power_f64_to_dbfs, DBFS_FLOOR};

/// Analysis window function applied prior to the forward FFT.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WindowType {
    Rectangular,
    #[default]
    Hann,
    BlackmanHarris,
    FlatTop,
}

impl WindowType {
    /// Fill `out` with window coefficients and return their coherent sum.
    pub fn build_into(self, out: &mut [f32]) -> f32 {
        let n = out.len();
        if n == 0 {
            return 0.0;
        }
        if n == 1 {
            out[0] = 1.0;
            return 1.0;
        }
        let denom = (n - 1) as f32;
        let mut sum = 0.0_f64;
        for (i, coeff) in out.iter_mut().enumerate() {
            let phase = TAU * (i as f32) / denom;
            let w = match self {
                Self::Rectangular => 1.0,
                Self::Hann => 0.5 - 0.5 * phase.cos(),
                Self::BlackmanHarris => {
                    0.358_75 - 0.488_29 * phase.cos() + 0.141_28 * (2.0 * phase).cos()
                        - 0.011_68 * (3.0 * phase).cos()
                }
                Self::FlatTop => {
                    0.215_578_95 - 0.416_631_58 * phase.cos() + 0.277_263_16 * (2.0 * phase).cos()
                        - 0.083_578_95 * (3.0 * phase).cos()
                        + 0.006_947_37 * (4.0 * phase).cos()
                }
            };
            *coeff = w;
            sum += f64::from(w);
        }
        sum as f32
    }
}

/// Configuration for [`SpectrumEngine`].
#[derive(Debug, Clone, Copy)]
pub struct SpectrumConfig {
    /// FFT size (must be > 0 and ideally a power of two).
    pub fft_size: usize,
    /// Analysis window function.
    pub window: WindowType,
    /// Exponential moving-average retention factor in `[0.0, 1.0)`.
    /// `0.0` disables averaging (instantaneous frame).
    pub avg_alpha: f32,
    /// Optional calibration offset in dB added after dBFS conversion.
    pub offset_db: f32,
}

impl Default for SpectrumConfig {
    fn default() -> Self {
        Self {
            fft_size: 1024,
            window: WindowType::Hann,
            avg_alpha: 0.65,
            offset_db: 0.0,
        }
    }
}

/// Pre-planned, zero-allocation spectrum and waterfall analyzer.
pub struct SpectrumEngine {
    fft: Arc<dyn Fft<f32>>,
    fft_size: usize,
    avg_alpha: f32,
    offset_db: f32,
    norm_sq: f64,
    window: Vec<f32>,
    work: Vec<Complex32>,
    scratch: Vec<Complex32>,
    avg_power: Vec<f64>,
    dbfs: Vec<f32>,
    median_scratch: Vec<f32>,
    initialized: bool,
}

impl SpectrumEngine {
    /// Allocate and plan all FFT buffers up front.
    pub fn new(config: SpectrumConfig) -> Self {
        assert!(config.fft_size > 0, "fft_size must be > 0");
        let mut planner = FftPlanner::new();
        let fft = planner.plan_fft_forward(config.fft_size);
        let scratch_len = fft.get_inplace_scratch_len();

        let mut window = vec![0.0_f32; config.fft_size];
        let coherent_sum = f64::from(config.window.build_into(&mut window));
        let norm_sq = if coherent_sum > 0.0 && coherent_sum.is_finite() {
            1.0 / (coherent_sum * coherent_sum)
        } else {
            1.0
        };

        Self {
            fft,
            fft_size: config.fft_size,
            avg_alpha: if config.avg_alpha.is_finite() {
                config.avg_alpha.clamp(0.0, 0.999)
            } else {
                0.0
            },
            offset_db: if config.offset_db.is_finite() {
                config.offset_db
            } else {
                0.0
            },
            norm_sq,
            window,
            work: vec![Complex32::new(0.0, 0.0); config.fft_size],
            scratch: vec![Complex32::new(0.0, 0.0); scratch_len],
            avg_power: vec![0.0_f64; config.fft_size],
            dbfs: vec![DBFS_FLOOR; config.fft_size],
            median_scratch: vec![DBFS_FLOOR; config.fft_size],
            initialized: false,
        }
    }

    pub fn fft_size(&self) -> usize {
        self.fft_size
    }

    pub fn set_avg_alpha(&mut self, alpha: f32) {
        self.avg_alpha = if alpha.is_finite() {
            alpha.clamp(0.0, 0.999)
        } else {
            0.0
        };
    }

    /// Clear accumulated averaging state.
    pub fn reset(&mut self) {
        self.avg_power.fill(0.0);
        self.dbfs.fill(DBFS_FLOOR);
        self.initialized = false;
    }

    /// Window, transform, FFT-shift, average in linear power, and return dBFS bins.
    ///
    /// Bins are ordered from negative Nyquist (`0`) through DC (`fft_size / 2`)
    /// to positive Nyquist (`fft_size - 1`). Performs zero heap allocations.
    pub fn process_block(&mut self, samples: &[Complex32]) -> &[f32] {
        let n = self.fft_size;
        let copy_len = samples.len().min(n);
        let mut max_abs = 0.0_f32;
        for i in 0..copy_len {
            let s = samples[i];
            if s.re.is_finite() && s.im.is_finite() {
                let w = self.window[i];
                let wr = s.re * w;
                let wi = s.im * w;
                let a = wr.abs().max(wi.abs());
                if a > max_abs {
                    max_abs = a;
                }
                self.work[i] = Complex32::new(wr, wi);
            } else {
                self.work[i] = Complex32::new(0.0, 0.0);
            }
        }
        self.work[copy_len..n].fill(Complex32::new(0.0, 0.0));

        // Pre-scale extreme finite frames to prevent FFT butterfly overflow (inf - inf = NaN)
        // and subnormal collapse, then restore the exact power scale in f64.
        let power_scale = if max_abs > 1.0e15 || (max_abs > 0.0 && max_abs < 1.0e-18) {
            let inv = 1.0 / f64::from(max_abs);
            for c in &mut self.work[..copy_len] {
                c.re = (f64::from(c.re) * inv) as f32;
                c.im = (f64::from(c.im) * inv) as f32;
            }
            let s = f64::from(max_abs);
            s * s
        } else {
            1.0
        };

        self.fft
            .process_with_scratch(&mut self.work, &mut self.scratch);

        // FFT shift so DC sits at index `n / 2`.
        let half = n / 2;
        let alpha = if self.initialized {
            f64::from(self.avg_alpha)
        } else {
            0.0
        };
        let one_minus = 1.0 - alpha;
        let eff_norm_sq = self.norm_sq * power_scale;
        let offset_db = f64::from(self.offset_db);

        for out_bin in 0..n {
            let src_bin = (out_bin + half) % n;
            let c = self.work[src_bin];
            let re = f64::from(c.re);
            let im = f64::from(c.im);
            let p = (re * re + im * im) * eff_norm_sq;
            let prev = if self.avg_power[out_bin].is_finite() {
                self.avg_power[out_bin]
            } else {
                0.0
            };
            let avg = if p.is_finite() {
                alpha * prev + one_minus * p
            } else {
                prev
            };
            let avg = if avg.is_finite() && avg >= 0.0 {
                avg
            } else {
                0.0
            };
            self.avg_power[out_bin] = avg;
            let db = f64::from(power_f64_to_dbfs(avg)) + offset_db;
            self.dbfs[out_bin] = db.clamp(f64::from(DBFS_FLOOR), f64::from(f32::MAX)) as f32;
        }
        self.initialized = true;
        &self.dbfs
    }

    /// Process a block and copy the resulting FFT-shifted dBFS row into `out`.
    pub fn process_waterfall_row(&mut self, samples: &[Complex32], out: &mut [f32]) -> usize {
        let bins = self.process_block(samples);
        let len = bins.len().min(out.len());
        out[..len].copy_from_slice(&bins[..len]);
        len
    }

    /// Most recently computed FFT-shifted dBFS bins.
    pub fn last_dbfs(&self) -> &[f32] {
        &self.dbfs
    }

    /// Index and amplitude (dBFS) of the strongest bin in the latest frame.
    pub fn peak_bin(&self) -> (usize, f32) {
        let mut best_idx = 0;
        let mut best_val = DBFS_FLOOR;
        for (idx, &val) in self.dbfs.iter().enumerate() {
            if val > best_val {
                best_val = val;
                best_idx = idx;
            }
        }
        (best_idx, best_val)
    }

    /// Robust median noise floor estimate in dBFS without heap allocation.
    pub fn noise_floor_dbfs(&mut self) -> f32 {
        if self.dbfs.is_empty() {
            return DBFS_FLOOR;
        }
        self.median_scratch.copy_from_slice(&self.dbfs);
        let mid = self.median_scratch.len() / 2;
        self.median_scratch
            .select_nth_unstable_by(mid, f32::total_cmp);
        self.median_scratch[mid]
    }
}

/// Convert an FFT-shifted bin index to RF frequency in Hz.
pub fn bin_to_freq_hz(
    bin: usize,
    fft_size: usize,
    center_freq_hz: f64,
    sample_rate_hz: f64,
) -> f64 {
    if fft_size == 0 || !sample_rate_hz.is_finite() || !center_freq_hz.is_finite() {
        return center_freq_hz;
    }
    let half = (fft_size / 2) as f64;
    let rel = (bin as f64) - half;
    let out = center_freq_hz + rel * (sample_rate_hz / (fft_size as f64));
    if out.is_finite() {
        out
    } else {
        center_freq_hz
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complex_tone(n: usize, freq_hz: f32, sr_hz: f32, amp: f32) -> Vec<Complex32> {
        (0..n)
            .map(|i| {
                let p = TAU * freq_hz * (i as f32) / sr_hz;
                Complex32::new(amp * p.cos(), amp * p.sin())
            })
            .collect()
    }

    #[test]
    fn fft_places_full_scale_tone_at_shifted_bin_and_zero_dbfs() {
        let fft_size = 1024;
        let sr = 1024.0;
        let tone_hz = 128.0; // bin 512 + 128 = 640
        let sig = complex_tone(fft_size, tone_hz, sr, 1.0);

        let mut engine = SpectrumEngine::new(SpectrumConfig {
            fft_size,
            window: WindowType::Hann,
            avg_alpha: 0.0,
            offset_db: 0.0,
        });
        let _ = engine.process_block(&sig);
        let (peak_bin, peak_db) = engine.peak_bin();
        assert_eq!(peak_bin, 512 + 128);
        assert!(peak_db.abs() < 0.05, "expected ~0 dBFS, got {peak_db}");

        let freq = bin_to_freq_hz(peak_bin, fft_size, 145_000_000.0, f64::from(sr));
        assert!((freq - 145_000_128.0).abs() < 1.0e-3);
        assert!(engine.noise_floor_dbfs() < -60.0);
    }

    #[test]
    fn negative_frequency_and_dc_shift_correctly() {
        let fft_size = 256;
        let sr = 256.0;
        let mut engine = SpectrumEngine::new(SpectrumConfig {
            fft_size,
            window: WindowType::BlackmanHarris,
            avg_alpha: 0.0,
            offset_db: 0.0,
        });
        let dc = complex_tone(fft_size, 0.0, sr, 0.5);
        engine.process_block(&dc);
        let (dc_bin, dc_db) = engine.peak_bin();
        assert_eq!(dc_bin, 128);
        assert!((dc_db - (-6.02)).abs() < 0.1, "got {dc_db}");

        let neg = complex_tone(fft_size, -32.0, sr, 1.0);
        engine.process_block(&neg);
        let (neg_bin, _) = engine.peak_bin();
        assert_eq!(neg_bin, 96);
    }

    #[test]
    fn averaging_smooths_step_changes() {
        let fft_size = 128;
        let mut engine = SpectrumEngine::new(SpectrumConfig {
            fft_size,
            window: WindowType::Hann,
            avg_alpha: 0.5,
            offset_db: 0.0,
        });
        let hi = complex_tone(fft_size, 16.0, 128.0, 1.0);
        let lo = vec![Complex32::new(0.0, 0.0); fft_size];

        engine.process_block(&hi);
        let (_, p0) = engine.peak_bin();
        assert!(p0.abs() < 0.1);

        engine.process_block(&lo);
        let (_, p1) = engine.peak_bin();
        assert!(
            (p1 - (-3.01)).abs() < 0.15,
            "expected ~-3 dB after 50% power avg, got {p1}"
        );
    }

    #[test]
    fn spectrum_handles_empty_short_oversized_silence_and_high_amp() {
        let mut engine = SpectrumEngine::new(SpectrumConfig {
            fft_size: 64,
            window: WindowType::FlatTop,
            avg_alpha: 0.0,
            offset_db: 0.0,
        });

        let bins = engine.process_block(&[]);
        assert_eq!(bins.len(), 64);
        assert!(bins.iter().all(|&b| b == DBFS_FLOOR));
        assert_eq!(engine.peak_bin(), (0, DBFS_FLOOR));
        assert_eq!(engine.noise_floor_dbfs(), DBFS_FLOOR);

        let mut short_row = [0.0_f32; 16];
        assert_eq!(engine.process_waterfall_row(&[], &mut short_row), 16);
        assert!(short_row.iter().all(|&b| b == DBFS_FLOOR));
        assert_eq!(engine.process_waterfall_row(&[], &mut []), 0);

        let oversized = complex_tone(128, 8.0, 64.0, 1.0e5);
        let hi_bins = engine.process_block(&oversized);
        assert!(hi_bins.iter().all(|b| b.is_finite()));

        assert_eq!(
            bin_to_freq_hz(5, 0, 145_000_000.0, 2_048_000.0),
            145_000_000.0
        );
        engine.reset();
        assert!(engine.last_dbfs().iter().all(|&b| b == DBFS_FLOOR));

        // Non-finite config and injected NaN/Inf samples must not poison averaging.
        let mut avg_eng = SpectrumEngine::new(SpectrumConfig {
            fft_size: 64,
            window: WindowType::Hann,
            avg_alpha: f32::NAN,
            offset_db: f32::INFINITY,
        });
        avg_eng.set_avg_alpha(0.7);
        let good = complex_tone(64, 4.0, 64.0, 0.5);
        assert!(avg_eng.process_block(&good).iter().all(|b| b.is_finite()));
        let bad = [
            Complex32::new(f32::NAN, 0.0),
            Complex32::new(f32::INFINITY, f32::NEG_INFINITY),
        ];
        assert!(avg_eng.process_block(&bad).iter().all(|b| b.is_finite()));
        assert!(avg_eng.process_block(&good).iter().all(|b| b.is_finite()));
        assert!(avg_eng.noise_floor_dbfs().is_finite());

        // Single-bin FFT and single-sample input block.
        let mut one_bin = SpectrumEngine::new(SpectrumConfig {
            fft_size: 1,
            window: WindowType::Rectangular,
            avg_alpha: 0.5,
            offset_db: 0.0,
        });
        let b = one_bin.process_block(&[Complex32::new(1.0, 0.0)]);
        assert_eq!(b.len(), 1);
        let b0 = b[0];
        assert!(b0.abs() < 1.0e-4);
        assert_eq!(one_bin.noise_floor_dbfs(), b0);
        assert_eq!(bin_to_freq_hz(0, 64, 100.0, f64::NAN), 100.0);
        assert_eq!(bin_to_freq_hz(63, 64, f64::MAX, f64::MAX), f64::MAX);
    }

    #[test]
    fn spectrum_handles_f32_max_subnormals_odd_fft_and_extreme_offset() {
        let mut engine = SpectrumEngine::new(SpectrumConfig {
            fft_size: 63, // odd FFT size
            window: WindowType::Hann,
            avg_alpha: 0.6,
            offset_db: f32::MAX,
        });

        let max_tone = complex_tone(63, 7.0, 63.0, f32::MAX * 0.5);
        let bins = engine.process_block(&max_tone);
        assert!(bins.iter().all(|b| b.is_finite()));
        assert!(engine.noise_floor_dbfs().is_finite());

        let mut engine_exact = SpectrumEngine::new(SpectrumConfig {
            fft_size: 64,
            window: WindowType::Hann,
            avg_alpha: 0.5,
            offset_db: 0.0,
        });
        let huge = complex_tone(64, 8.0, 64.0, f32::MAX * 0.5);
        let _ = engine_exact.process_block(&huge);
        let (peak_bin, peak_db) = engine_exact.peak_bin();
        assert_eq!(peak_bin, 32 + 8);
        assert!(peak_db.is_finite() && peak_db > 700.0, "peak_db={peak_db}");

        // Recovery after NaN/Inf frame into normal signal stays finite.
        let bad = [Complex32::new(f32::NAN, f32::INFINITY); 64];
        assert!(engine_exact
            .process_block(&bad)
            .iter()
            .all(|b| b.is_finite()));
        let normal = complex_tone(64, 8.0, 64.0, 0.5);
        assert!(engine_exact
            .process_block(&normal)
            .iter()
            .all(|b| b.is_finite()));

        // Subnormal tone does not NaN or poison averaging.
        let sub = [Complex32::new(f32::MIN_POSITIVE, -f32::from_bits(1)); 64];
        let sub_bins = engine_exact.process_block(&sub);
        assert!(sub_bins.iter().all(|b| b.is_finite()));
    }
}
