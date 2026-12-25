//! SDR hardware abstraction, deterministic `SimDevice`, and mandatory ITU `TxSafetyInterlock`.

use cq_dsp::IqBlock;
use cq_protocol::{DeviceInfo, DeviceRole, ItuRegion};
use num_complex::Complex32;
use std::f32::consts::TAU;
use thiserror::Error;

/// Hardware layer errors.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum HwError {
    #[error("TX blocked by regional interlock ({region:?}): {freq_hz} Hz is outside legal amateur allocations")]
    TxOutOfBand { region: ItuRegion, freq_hz: u64 },
    #[error("TX blocked: time-out timer exceeded ({elapsed_secs}s >= {max_secs}s)")]
    TxTimeoutExceeded { elapsed_secs: u32, max_secs: u32 },
    #[error("TX aborted: dead-man's switch expired ({idle_ms} ms > {timeout_ms} ms)")]
    DeadmanExpired { idle_ms: u64, timeout_ms: u64 },
    #[error("invalid sample rate: {0} Hz")]
    InvalidSampleRate(u32),
    #[error("device unavailable: {0}")]
    Unavailable(String),
}

/// Unified trait isolating hardware drivers (including GPL `rtl-sdr-blog` behind `hw-rtlsdr-c`).
pub trait SdrBackend: Send {
    fn info(&self) -> &DeviceInfo;
    fn tune(&mut self, center_freq_hz: u64) -> Result<(), HwError>;
    fn set_sample_rate(&mut self, sample_rate_hz: u32) -> Result<(), HwError>;
    fn set_gain(&mut self, gain_db: Option<f32>) -> Result<(), HwError>;
    fn read_block(&mut self, num_samples: usize) -> Result<IqBlock, HwError>;
}

/// Legal amateur allocation table enforced at the lowest TX hardware boundary.
fn legal_amateur_bands_hz(region: ItuRegion) -> &'static [(u64, u64)] {
    match region {
        ItuRegion::ItuR1Es => &[
            (1_810_000, 1_850_000),
            (3_500_000, 3_800_000),
            (5_351_500, 5_366_500),
            (7_000_000, 7_200_000), // ITU-R1 strictly stops at 7.200 MHz
            (10_100_000, 10_150_000),
            (14_000_000, 14_350_000),
            (18_068_000, 18_168_000),
            (21_000_000, 21_450_000),
            (24_890_000, 24_990_000),
            (28_000_000, 29_700_000),
            (50_000_000, 52_000_000),
            (144_000_000, 146_000_000), // ITU-R1 strictly stops at 146.000 MHz
            (430_000_000, 440_000_000),
        ],
        ItuRegion::ItuR2Us => &[
            (1_800_000, 2_000_000),
            (3_500_000, 4_000_000),
            (7_000_000, 7_300_000),
            (10_100_000, 10_150_000),
            (14_000_000, 14_350_000),
            (18_068_000, 18_168_000),
            (21_000_000, 21_450_000),
            (24_890_000, 24_990_000),
            (28_000_000, 29_700_000),
            (50_000_000, 54_000_000),
            (144_000_000, 148_000_000),
            (420_000_000, 450_000_000),
        ],
        ItuRegion::ItuR3Jp => &[
            (1_800_000, 1_912_500),
            (3_500_000, 3_805_000),
            (7_000_000, 7_200_000),
            (10_100_000, 10_150_000),
            (14_000_000, 14_350_000),
            (18_068_000, 18_168_000),
            (21_000_000, 21_450_000),
            (24_890_000, 24_990_000),
            (28_000_000, 29_700_000),
            (50_000_000, 54_000_000),
            (144_000_000, 146_000_000),
            (430_000_000, 440_000_000),
        ],
    }
}

/// Hardware-layer safety guard preventing illegal or runaway transmissions.
#[derive(Debug, Clone)]
pub struct TxSafetyInterlock {
    region: ItuRegion,
    tot_max_secs: u32,
    deadman_timeout_ms: u64,
}

impl TxSafetyInterlock {
    pub const DEFAULT_TOT_SECS: u32 = 180;
    pub const DEFAULT_DEADMAN_MS: u64 = 500;

    pub fn new(region: ItuRegion) -> Self {
        Self {
            region,
            tot_max_secs: Self::DEFAULT_TOT_SECS,
            deadman_timeout_ms: Self::DEFAULT_DEADMAN_MS,
        }
    }

    pub fn with_limits(region: ItuRegion, tot_max_secs: u32, deadman_timeout_ms: u64) -> Self {
        Self {
            region,
            tot_max_secs,
            deadman_timeout_ms,
        }
    }

    pub fn region(&self) -> ItuRegion {
        self.region
    }

    pub fn deadman_timeout_ms(&self) -> u64 {
        self.deadman_timeout_ms
    }

    pub fn validate_tx_frequency(&self, freq_hz: u64) -> Result<(), HwError> {
        let allowed = legal_amateur_bands_hz(self.region)
            .iter()
            .any(|&(lo, hi)| freq_hz >= lo && freq_hz <= hi);
        if allowed {
            Ok(())
        } else {
            Err(HwError::TxOutOfBand {
                region: self.region,
                freq_hz,
            })
        }
    }

    pub fn check_runtime_limits(
        &self,
        elapsed_secs: u32,
        heartbeat_idle_ms: u64,
    ) -> Result<(), HwError> {
        if elapsed_secs >= self.tot_max_secs {
            return Err(HwError::TxTimeoutExceeded {
                elapsed_secs,
                max_secs: self.tot_max_secs,
            });
        }
        if heartbeat_idle_ms > self.deadman_timeout_ms {
            return Err(HwError::DeadmanExpired {
                idle_ms: heartbeat_idle_ms,
                timeout_ms: self.deadman_timeout_ms,
            });
        }
        Ok(())
    }
}

/// Deterministic synthetic IQ device for hardware-free CI and `cq-sentinel doctor` self-tests.
pub struct SimDevice {
    info: DeviceInfo,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    tone_offset_hz: f32,
    tone_amp: f32,
    noise_amp: f32,
    phase: f32,
    rng_state: u64,
    sequence: u64,
}

impl SimDevice {
    pub fn new(center_freq_hz: u64, sample_rate_hz: u32) -> Self {
        Self {
            info: DeviceInfo {
                id: "sim:0".to_string(),
                label: "CQ Deterministic SimDevice".to_string(),
                driver: "sim".to_string(),
                min_freq_hz: 100_000,
                max_freq_hz: 6_000_000_000,
                max_sample_rate_hz: 20_000_000,
                role: DeviceRole::Shared,
                can_tx: false,
            },
            center_freq_hz,
            sample_rate_hz,
            tone_offset_hz: 12_500.0,
            tone_amp: 0.25,
            noise_amp: 0.01,
            phase: 0.0,
            rng_state: 0x00EA_416C_2026_1225,
            sequence: 0,
        }
    }

    fn next_noise(&mut self) -> f32 {
        // Deterministic xorshift64* mapped to [-1.0, 1.0].
        let mut x = self.rng_state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        let v = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
        let unit = ((v >> 40) as f32) / ((1u32 << 24) as f32);
        (unit * 2.0 - 1.0) * self.noise_amp
    }
}

impl SdrBackend for SimDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn tune(&mut self, center_freq_hz: u64) -> Result<(), HwError> {
        self.center_freq_hz = center_freq_hz;
        Ok(())
    }

    fn set_sample_rate(&mut self, sample_rate_hz: u32) -> Result<(), HwError> {
        if sample_rate_hz == 0 {
            return Err(HwError::InvalidSampleRate(sample_rate_hz));
        }
        self.sample_rate_hz = sample_rate_hz;
        Ok(())
    }

    fn set_gain(&mut self, _gain_db: Option<f32>) -> Result<(), HwError> {
        Ok(())
    }

    fn read_block(&mut self, num_samples: usize) -> Result<IqBlock, HwError> {
        let mut samples = Vec::with_capacity(num_samples);
        let phase_inc = TAU * self.tone_offset_hz / (self.sample_rate_hz as f32);
        for _ in 0..num_samples {
            let (sin_p, cos_p) = self.phase.sin_cos();
            let re = self.tone_amp * cos_p + self.next_noise();
            let im = self.tone_amp * sin_p + self.next_noise();
            samples.push(Complex32::new(re, im));
            self.phase += phase_inc;
            if self.phase >= TAU {
                self.phase -= TAU;
            }
        }
        let seq = self.sequence;
        self.sequence += 1;
        Ok(IqBlock::new(
            samples,
            self.center_freq_hz,
            self.sample_rate_hz,
            seq.saturating_mul(1_000_000),
            seq,
            false,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn itu_r1_es_rejects_out_of_band_frequencies() {
        let guard = TxSafetyInterlock::new(ItuRegion::ItuR1Es);
        // Must reject frequencies that legacy studio_tx erroneously allowed:
        assert!(guard.validate_tx_frequency(146_500_000).is_err());
        assert!(guard.validate_tx_frequency(7_250_000).is_err());
        // Must accept legal Spanish amateur frequencies:
        assert!(guard.validate_tx_frequency(145_775_000).is_ok());
        assert!(guard.validate_tx_frequency(7_074_000).is_ok());
        assert!(guard.validate_tx_frequency(438_800_000).is_ok());
    }

    #[test]
    fn itu_r2_us_allows_wider_40m_and_2m_bands() {
        let guard = TxSafetyInterlock::new(ItuRegion::ItuR2Us);
        assert!(guard.validate_tx_frequency(146_520_000).is_ok());
        assert!(guard.validate_tx_frequency(7_250_000).is_ok());
        assert!(guard.validate_tx_frequency(149_000_000).is_err());
    }

    #[test]
    fn deadman_and_tot_limits_abort_tx() {
        let guard = TxSafetyInterlock::new(ItuRegion::ItuR1Es);
        assert!(guard.check_runtime_limits(10, 100).is_ok());
        assert_eq!(
            guard.check_runtime_limits(180, 100),
            Err(HwError::TxTimeoutExceeded {
                elapsed_secs: 180,
                max_secs: 180
            })
        );
        assert_eq!(
            guard.check_runtime_limits(10, 501),
            Err(HwError::DeadmanExpired {
                idle_ms: 501,
                timeout_ms: 500
            })
        );
    }

    #[test]
    fn sim_device_produces_continuous_blocks() {
        let mut dev = SimDevice::new(145_775_000, 2_048_000);
        let b0 = dev.read_block(256).expect("b0");
        let b1 = dev.read_block(256).expect("b1");
        assert_eq!(b0.samples.len(), 256);
        assert_eq!(b0.sequence, 0);
        assert_eq!(b1.sequence, 1);
        assert!(!b0.discontinuity);
        assert!(!b1.discontinuity);
        assert_eq!(b0.center_freq_hz, 145_775_000);
    }
}
