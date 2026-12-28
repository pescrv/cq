//! Zero-alloc real-time DSP primitives and lock-free IQ ring buffers for CQ.

use std::f32::consts::TAU;

use num_complex::Complex32;

pub mod auto_id;
pub mod blanker;
pub mod channelizer;
pub mod decimator;
pub mod demod;
pub mod dnr;
pub mod drift;
pub mod fir;
pub mod pool;
pub mod resampler;
pub mod spectrum;
pub mod tx_mod;

pub use auto_id::{
    classify_features, classify_signal, extract_features, identify_with_spectrum, AutoIdReport,
    ModeCandidate, SignalFeatures, SignalMode, AUTO_ID_MODE_COUNT,
};
pub use blanker::ImpulseBlanker;
pub use channelizer::{Channelizer, Resampler, Rotator, MAX_CHUNK};
pub use decimator::{design_half_band_taps, HalfBandCascade, HalfBandOrder, HalfBandStage};
pub use demod::{
    AmDemod, AmMode, BiquadLpf, CtcssDetector, CwDemod, DcBlocker, DeEmphasis, DeEmphasisFilter,
    FmDiscriminator, NfmConfig, NfmDemod, NfmStats, Sideband, SsbDemod, WfmDemod, CTCSS_TONES_HZ,
};
pub use dnr::{WienerDnr, WienerDnrConfig};
pub use fir::{fir_tap_count, AudioDecimator, ChannelFilter};
pub use pool::{
    iq_pool, iq_ring, IqBlock, IqPoolConsumer, IqPoolProducer, IqRingConsumer, IqRingProducer,
};
pub use resampler::{
    farrow_cubic_c32, farrow_cubic_f32, ClockDriftLoop, FarrowResamplerC32, FarrowResamplerF32,
};
pub use spectrum::{bin_to_freq_hz, SpectrumConfig, SpectrumEngine, WindowType};
pub use tx_mod::{AmModulator, CwModulator, FmModulator, SsbModulator};

/// Floor value returned for zero-energy buffers in dBFS.
pub const DBFS_FLOOR: f32 = -120.0;

/// Compute average power in dBFS for a slice of complex IQ samples.
pub fn mean_power_dbfs(samples: &[Complex32]) -> f32 {
    if samples.is_empty() {
        return DBFS_FLOOR;
    }
    let mut sum_sq = 0.0_f64;
    let mut count = 0_usize;
    for s in samples {
        if s.re.is_finite() && s.im.is_finite() {
            let re = f64::from(s.re);
            let im = f64::from(s.im);
            let p = re * re + im * im;
            if p.is_finite() {
                sum_sq += p;
                count += 1;
            }
        }
    }
    if count == 0 {
        return DBFS_FLOOR;
    }
    power_f64_to_dbfs(sum_sq / (count as f64))
}

/// Compute peak instantaneous power in dBFS for a slice of complex IQ samples.
pub fn peak_power_dbfs(samples: &[Complex32]) -> f32 {
    let mut max_sq = 0.0_f64;
    for s in samples {
        if s.re.is_finite() && s.im.is_finite() {
            let re = f64::from(s.re);
            let im = f64::from(s.im);
            let p = re * re + im * im;
            if p.is_finite() && p > max_sq {
                max_sq = p;
            }
        }
    }
    power_f64_to_dbfs(max_sq)
}

pub(crate) const F32_MAX_F64: f64 = f32::MAX as f64;

#[inline]
pub(crate) fn clamp_f64_to_f32(v: f64) -> f32 {
    if v.is_finite() {
        v.clamp(-F32_MAX_F64, F32_MAX_F64) as f32
    } else {
        0.0
    }
}

#[inline]
pub(crate) fn power_f64_to_dbfs(power: f64) -> f32 {
    if !power.is_finite() || power <= 1.0e-12 {
        DBFS_FLOOR
    } else {
        (10.0 * power.log10() as f32).max(DBFS_FLOOR)
    }
}

/// Simple hysteresis squelch over signal power in dBFS.
#[derive(Debug, Clone)]
pub struct SimpleSquelch {
    threshold_dbfs: f32,
    hysteresis_db: f32,
    open: bool,
}

impl SimpleSquelch {
    pub fn new(threshold_dbfs: f32, hysteresis_db: f32) -> Self {
        let threshold_dbfs = if threshold_dbfs.is_finite() {
            threshold_dbfs
        } else {
            0.0
        };
        let hysteresis_db = if hysteresis_db.is_finite() {
            hysteresis_db.max(0.0)
        } else {
            0.0
        };
        Self {
            threshold_dbfs,
            hysteresis_db,
            open: false,
        }
    }

    pub fn update(&mut self, power_dbfs: f32) -> bool {
        if !power_dbfs.is_finite() {
            return self.open;
        }
        if self.open {
            if f64::from(power_dbfs)
                < f64::from(self.threshold_dbfs) - f64::from(self.hysteresis_db)
            {
                self.open = false;
            }
        } else if power_dbfs >= self.threshold_dbfs {
            self.open = true;
        }
        self.open
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn reset(&mut self) {
        self.open = false;
    }
}

/// Numerically Controlled Oscillator (NCO) for zero-alloc complex frequency translation.
#[derive(Debug, Clone)]
pub struct Nco {
    phase: f32,
    phase_inc: f32,
}

impl Nco {
    pub fn new(shift_hz: f32, sample_rate_hz: f32) -> Self {
        let phase_inc =
            if sample_rate_hz.is_finite() && sample_rate_hz > 0.0 && shift_hz.is_finite() {
                let cycles = (f64::from(shift_hz) / f64::from(sample_rate_hz)).rem_euclid(1.0);
                if cycles.is_finite() {
                    (cycles * std::f64::consts::TAU) as f32
                } else {
                    0.0
                }
            } else {
                0.0
            };
        Self {
            phase: 0.0,
            phase_inc,
        }
    }

    /// Multiply `samples` in place by `exp(j * phase)`.
    pub fn mix_in_place(&mut self, samples: &mut [Complex32]) {
        for s in samples {
            let (sin_p, cos_p) = self.phase.sin_cos();
            if !s.re.is_finite() || !s.im.is_finite() {
                *s = Complex32::new(0.0, 0.0);
            } else {
                let re = s.re * cos_p - s.im * sin_p;
                let im = s.re * sin_p + s.im * cos_p;
                *s = if re.is_finite() && im.is_finite() {
                    Complex32::new(re, im)
                } else {
                    let re64 =
                        f64::from(s.re) * f64::from(cos_p) - f64::from(s.im) * f64::from(sin_p);
                    let im64 =
                        f64::from(s.re) * f64::from(sin_p) + f64::from(s.im) * f64::from(cos_p);
                    Complex32::new(clamp_f64_to_f32(re64), clamp_f64_to_f32(im64))
                };
            }
            self.phase += self.phase_inc;
            if self.phase >= TAU {
                self.phase -= TAU;
            } else if self.phase <= -TAU {
                self.phase += TAU;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dbfs_and_squelch_behave_as_expected() {
        let unity = vec![Complex32::new(1.0, 0.0); 16];
        assert!((mean_power_dbfs(&unity) - 0.0).abs() < 1.0e-4);
        assert!((peak_power_dbfs(&unity) - 0.0).abs() < 1.0e-4);
        assert!((mean_power_dbfs(&[]) - DBFS_FLOOR).abs() < 1.0e-4);

        let mut sq = SimpleSquelch::new(-30.0, 3.0);
        assert!(!sq.update(-35.0));
        assert!(sq.update(-29.0));
        assert!(sq.update(-32.0)); // within hysteresis
        assert!(!sq.update(-33.5)); // below threshold - hysteresis
    }

    #[test]
    fn nco_shifts_dc_to_target_quarter_rate() {
        let mut samples = vec![Complex32::new(1.0, 0.0); 8];
        let mut nco = Nco::new(250.0, 1000.0);
        nco.mix_in_place(&mut samples);
        // After 1 sample at Fs/4, phase should be +pi/2 => (0, 1)
        assert!(samples[1].re.abs() < 1.0e-5);
        assert!((samples[1].im - 1.0).abs() < 1.0e-5);
        assert!((samples[2].re + 1.0).abs() < 1.0e-5);
        assert!(samples[2].im.abs() < 1.0e-5);
    }

    #[test]
    fn power_squelch_and_nco_handle_non_finite_and_extreme_inputs() {
        let mixed = [
            Complex32::new(f32::NAN, 0.0),
            Complex32::new(f32::INFINITY, 1.0),
            Complex32::new(1.0, 0.0),
        ];
        assert!((mean_power_dbfs(&mixed) - 0.0).abs() < 1.0e-4);
        assert!((peak_power_dbfs(&mixed) - 0.0).abs() < 1.0e-4);

        let all_bad = [
            Complex32::new(f32::NAN, f32::NAN),
            Complex32::new(f32::INFINITY, f32::NEG_INFINITY),
        ];
        assert_eq!(mean_power_dbfs(&all_bad), DBFS_FLOOR);
        assert_eq!(peak_power_dbfs(&all_bad), DBFS_FLOOR);

        let huge = [Complex32::new(1.0e20, -1.0e20); 4];
        assert!(mean_power_dbfs(&huge).is_finite());
        assert!(peak_power_dbfs(&huge).is_finite());

        let mut sq = SimpleSquelch::new(f32::NAN, f32::INFINITY);
        assert!(!sq.update(f32::NAN));
        assert!(!sq.update(f32::INFINITY));
        assert!(sq.update(1.0));
        assert!(sq.update(f32::NEG_INFINITY));
        assert!(!sq.update(-1.0));

        let mut nco_bad = Nco::new(f32::NAN, 0.0);
        let mut buf = [Complex32::new(1.0, 0.5); 4];
        nco_bad.mix_in_place(&mut buf);
        assert!(buf
            .iter()
            .all(|s| (s.re - 1.0).abs() < 1.0e-6 && (s.im - 0.5).abs() < 1.0e-6));

        let mut nco_extreme = Nco::new(f32::MAX, 1.0);
        nco_extreme.mix_in_place(&mut buf);
        assert!(buf.iter().all(|s| s.re.is_finite() && s.im.is_finite()));

        // f32::MAX and subnormals in power estimators, squelch, and NCO.
        let max_iq = [Complex32::new(f32::MAX, -f32::MAX); 8];
        let mp = mean_power_dbfs(&max_iq);
        let pp = peak_power_dbfs(&max_iq);
        assert!(mp.is_finite() && mp > 700.0, "mean={mp}");
        assert!(pp.is_finite() && pp > 700.0, "peak={pp}");

        let subnormal_iq = [
            Complex32::new(f32::from_bits(1), 0.0),
            Complex32::new(f32::MIN_POSITIVE, -f32::MIN_POSITIVE),
        ];
        assert_eq!(mean_power_dbfs(&subnormal_iq), DBFS_FLOOR);
        assert_eq!(peak_power_dbfs(&subnormal_iq), DBFS_FLOOR);

        let mut sq_ext = SimpleSquelch::new(-f32::MAX, f32::MAX);
        assert!(sq_ext.update(0.0));
        assert!(sq_ext.update(-f32::MAX));

        let mut nco_rot = Nco::new(125.0, 1000.0);
        let mut max_buf = [Complex32::new(f32::MAX, f32::MAX); 8];
        nco_rot.mix_in_place(&mut max_buf);
        assert!(max_buf.iter().all(|s| s.re.is_finite() && s.im.is_finite()));

        let mut nan_buf = [
            Complex32::new(f32::NAN, 1.0),
            Complex32::new(f32::INFINITY, 0.0),
        ];
        nco_rot.mix_in_place(&mut nan_buf);
        assert!(nan_buf.iter().all(|s| s.re == 0.0 && s.im == 0.0));
    }
}
