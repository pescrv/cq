//! Zero-alloc real-time DSP primitives and lock-free IQ ring buffers for CQ.

use std::f32::consts::TAU;

use num_complex::Complex32;

pub mod auto_id;
pub mod decimator;
pub mod demod;
pub mod dnr;
pub mod pool;
pub mod resampler;
pub mod spectrum;
pub mod tx_mod;

pub use auto_id::{
    classify_features, classify_signal, extract_features, identify_with_spectrum, AutoIdReport,
    ModeCandidate, SignalFeatures, SignalMode, AUTO_ID_MODE_COUNT,
};
pub use decimator::{design_half_band_taps, HalfBandCascade, HalfBandOrder, HalfBandStage};
pub use demod::{
    AmDemod, AmMode, BiquadLpf, CtcssDetector, CwDemod, DcBlocker, DeEmphasis, DeEmphasisFilter,
    FmDiscriminator, NfmConfig, NfmDemod, NfmStats, Sideband, SsbDemod, WfmDemod, CTCSS_TONES_HZ,
};
pub use dnr::{WienerDnr, WienerDnrConfig};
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
    let sum_sq: f32 = samples.iter().map(Complex32::norm_sqr).sum();
    let mean = sum_sq / (samples.len() as f32);
    power_to_dbfs(mean)
}

/// Compute peak instantaneous power in dBFS for a slice of complex IQ samples.
pub fn peak_power_dbfs(samples: &[Complex32]) -> f32 {
    let max_sq = samples
        .iter()
        .map(Complex32::norm_sqr)
        .fold(0.0_f32, f32::max);
    power_to_dbfs(max_sq)
}

#[inline]
pub(crate) fn power_to_dbfs(power: f32) -> f32 {
    if power <= 1.0e-12 {
        DBFS_FLOOR
    } else {
        (10.0 * power.log10()).max(DBFS_FLOOR)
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
        Self {
            threshold_dbfs,
            hysteresis_db: hysteresis_db.max(0.0),
            open: false,
        }
    }

    pub fn update(&mut self, power_dbfs: f32) -> bool {
        if self.open {
            if power_dbfs < self.threshold_dbfs - self.hysteresis_db {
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
        let phase_inc = if sample_rate_hz > 0.0 {
            TAU * shift_hz / sample_rate_hz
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
            *s *= Complex32::new(cos_p, sin_p);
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
}
