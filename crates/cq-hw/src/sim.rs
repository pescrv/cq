//! Deterministic multi-carrier synthetic IQ device for CI and `cq-sentinel doctor`.

use std::f64::consts::TAU;

use cq_dsp::IqBlock;
use cq_protocol::{DeviceInfo, DeviceRole};
use num_complex::Complex32;

use crate::{HwError, SdrBackend};

/// Default deterministic PRNG seed used by [`SimDevice::new`].
pub const DEFAULT_SIM_SEED: u64 = 0x00EA_416C_2026_1225;

/// Configurable synthetic RF carrier injected into [`SimDevice`] baseband output.
#[derive(Debug, Clone, PartialEq)]
pub enum SimCarrier {
    /// Unmodulated complex tone at `offset_hz` from center frequency.
    Tone { offset_hz: f64, amp: f32 },
    /// On/off keyed continuous-wave (CW) carrier.
    ///
    /// When `key_rate_hz` is `None`, the carrier is continuously keyed on.
    Cw {
        offset_hz: f64,
        amp: f32,
        key_rate_hz: Option<f64>,
        duty_cycle: f32,
    },
    /// Sinusoidally frequency-modulated carrier (narrowband or wideband FM).
    Fm {
        offset_hz: f64,
        amp: f32,
        mod_freq_hz: f64,
        deviation_hz: f64,
    },
}

#[derive(Debug, Clone)]
struct CarrierState {
    spec: SimCarrier,
    carrier_phase: f64,
    mod_phase: f64,
    key_phase: f64,
}

impl CarrierState {
    fn new(spec: SimCarrier) -> Self {
        Self {
            spec,
            carrier_phase: 0.0,
            mod_phase: 0.0,
            key_phase: 0.0,
        }
    }

    fn reset(&mut self) {
        self.carrier_phase = 0.0;
        self.mod_phase = 0.0;
        self.key_phase = 0.0;
    }

    fn next_sample(&mut self, sample_rate_hz: f64) -> Complex32 {
        match self.spec {
            SimCarrier::Tone { offset_hz, amp } => {
                let inc = if offset_hz.is_finite() {
                    TAU * offset_hz / sample_rate_hz
                } else {
                    0.0
                };
                let (s, c) = self.carrier_phase.sin_cos();
                self.carrier_phase = wrap_tau(self.carrier_phase + inc);
                if !amp.is_finite() {
                    return Complex32::new(0.0, 0.0);
                }
                Complex32::new(amp * (c as f32), amp * (s as f32))
            }
            SimCarrier::Cw {
                offset_hz,
                amp,
                key_rate_hz,
                duty_cycle,
            } => {
                let inc = if offset_hz.is_finite() {
                    TAU * offset_hz / sample_rate_hz
                } else {
                    0.0
                };
                let active = match key_rate_hz {
                    Some(rate) if rate.is_finite() && rate > 0.0 => {
                        let duty = if duty_cycle.is_finite() {
                            duty_cycle.clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let on = self.key_phase < f64::from(duty);
                        let next_key = self.key_phase + rate / sample_rate_hz;
                        self.key_phase = if next_key.is_finite() {
                            next_key.rem_euclid(1.0)
                        } else {
                            0.0
                        };
                        on
                    }
                    _ => true,
                };
                let (s, c) = self.carrier_phase.sin_cos();
                self.carrier_phase = wrap_tau(self.carrier_phase + inc);
                if active && amp.is_finite() {
                    Complex32::new(amp * (c as f32), amp * (s as f32))
                } else {
                    Complex32::new(0.0, 0.0)
                }
            }
            SimCarrier::Fm {
                offset_hz,
                amp,
                mod_freq_hz,
                deviation_hz,
            } => {
                let safe_offset = if offset_hz.is_finite() {
                    offset_hz
                } else {
                    0.0
                };
                let safe_mod = if mod_freq_hz.is_finite() {
                    mod_freq_hz
                } else {
                    0.0
                };
                let safe_dev = if deviation_hz.is_finite() {
                    deviation_hz
                } else {
                    0.0
                };
                let mod_inc = TAU * safe_mod / sample_rate_hz;
                let inst_freq = safe_offset + safe_dev * self.mod_phase.sin();
                let carrier_inc = TAU * inst_freq / sample_rate_hz;
                let (s, c) = self.carrier_phase.sin_cos();
                self.carrier_phase = wrap_tau(self.carrier_phase + carrier_inc);
                self.mod_phase = wrap_tau(self.mod_phase + mod_inc);
                if !amp.is_finite() {
                    return Complex32::new(0.0, 0.0);
                }
                Complex32::new(amp * (c as f32), amp * (s as f32))
            }
        }
    }
}

#[inline]
fn wrap_tau(phase: f64) -> f64 {
    if !phase.is_finite() {
        return 0.0;
    }
    let p = phase % TAU;
    if p < 0.0 {
        p + TAU
    } else {
        p
    }
}

/// Deterministic synthetic IQ device supporting multiple carriers (CW, Tone, FM),
/// configurable noise floor, and reproducible PRNG seeding.
pub struct SimDevice {
    info: DeviceInfo,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    gain_db: Option<f32>,
    noise_amp: f32,
    seed: u64,
    rng_state: u64,
    carriers: Vec<CarrierState>,
    sample_cursor: u64,
    sequence: u64,
    running: bool,
    pending_discontinuity: bool,
}

impl SimDevice {
    /// Construct a deterministic `SimDevice` with a default +12.5 kHz tone and low noise floor.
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
            gain_db: None,
            noise_amp: 0.01,
            seed: DEFAULT_SIM_SEED,
            rng_state: normalize_seed(DEFAULT_SIM_SEED),
            carriers: vec![CarrierState::new(SimCarrier::Tone {
                offset_hz: 12_500.0,
                amp: 0.25,
            })],
            sample_cursor: 0,
            sequence: 0,
            running: true,
            pending_discontinuity: false,
        }
    }

    /// Construct a rich multi-carrier scene (keyed CW beacon, NFM voice-like tone,
    /// auxiliary offset tone, and realistic noise floor) seeded deterministically.
    pub fn multi_carrier_preset(center_freq_hz: u64, sample_rate_hz: u32, seed: u64) -> Self {
        let mut dev = Self::new(center_freq_hz, sample_rate_hz)
            .with_seed(seed)
            .with_noise_floor_dbfs(-45.0)
            .with_carriers(vec![
                SimCarrier::Cw {
                    offset_hz: -120_000.0,
                    amp: 0.12,
                    key_rate_hz: Some(4.0),
                    duty_cycle: 0.5,
                },
                SimCarrier::Fm {
                    offset_hz: 12_500.0,
                    amp: 0.25,
                    mod_freq_hz: 1_000.0,
                    deviation_hz: 2_500.0,
                },
                SimCarrier::Tone {
                    offset_hz: 185_000.0,
                    amp: 0.08,
                },
            ]);
        dev.info.label = "CQ Multi-Carrier SimDevice".to_string();
        dev
    }

    /// Override the deterministic PRNG seed and reseed immediately.
    #[must_use]
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self.rng_state = normalize_seed(seed);
        self
    }

    /// Override the device identifier (useful for multi-dongle arbitration tests).
    #[must_use]
    pub fn with_device_id(mut self, id: impl Into<String>) -> Self {
        self.info.id = id.into();
        self
    }

    /// Set the uniform per-component noise peak amplitude in linear full-scale units.
    #[must_use]
    pub fn with_noise_amp(mut self, noise_amp: f32) -> Self {
        self.noise_amp = if noise_amp.is_finite() {
            noise_amp.max(0.0)
        } else {
            0.0
        };
        self
    }

    /// Set the complex noise floor power in dBFS.
    ///
    /// For independent uniform I/Q components in `[-a, a]`, complex mean power is
    /// `E[I^2 + Q^2] = 2 * a^2 / 3`, so `a = sqrt(1.5 * 10^(dbfs / 10))`.
    #[must_use]
    pub fn with_noise_floor_dbfs(mut self, dbfs: f32) -> Self {
        let linear_power = 10.0_f64.powf(f64::from(dbfs) / 10.0);
        let amp = (1.5 * linear_power).sqrt() as f32;
        self.noise_amp = if dbfs.is_finite() && amp.is_finite() {
            amp
        } else {
            0.0
        };
        self
    }

    /// Replace all configured carriers.
    #[must_use]
    pub fn with_carriers(mut self, carriers: Vec<SimCarrier>) -> Self {
        self.carriers = carriers.into_iter().map(CarrierState::new).collect();
        self
    }

    /// Append a carrier to the simulation scene.
    #[must_use]
    pub fn add_carrier(mut self, carrier: SimCarrier) -> Self {
        self.carriers.push(CarrierState::new(carrier));
        self
    }

    /// Remove all carriers so only the configured noise floor is emitted.
    pub fn clear_carriers(&mut self) {
        self.carriers.clear();
    }

    /// Reset PRNG state, carrier phases, sample cursor, and block sequence counter.
    pub fn reset(&mut self) {
        self.rng_state = normalize_seed(self.seed);
        for carrier in &mut self.carriers {
            carrier.reset();
        }
        self.sample_cursor = 0;
        self.sequence = 0;
        self.running = true;
        self.pending_discontinuity = false;
    }

    /// Stop streaming so subsequent [`SdrBackend::read_block`] calls return [`HwError::EndOfStream`].
    pub fn stop(&mut self) {
        self.running = false;
    }

    /// Resume streaming after [`Self::stop`], flagging the next block with `discontinuity = true`.
    pub fn start(&mut self) {
        if !self.running {
            self.running = true;
            self.pending_discontinuity = true;
        }
    }

    /// Restart the stream from sample 0 and sequence 0.
    pub fn restart(&mut self) {
        self.reset();
    }

    /// Whether the simulated device is currently running.
    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Simulate a sample overrun/drop of `dropped_samples` before the next read.
    ///
    /// Advances the sample cursor (and thus timestamps) and flags the next returned
    /// block with `discontinuity = true`.
    pub fn inject_overrun(&mut self, dropped_samples: u64) {
        self.sample_cursor = self.sample_cursor.saturating_add(dropped_samples);
        self.pending_discontinuity = true;
    }

    /// Current deterministic PRNG seed.
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Configured carriers currently injected by this device.
    pub fn carriers(&self) -> Vec<SimCarrier> {
        self.carriers.iter().map(|c| c.spec.clone()).collect()
    }

    /// Current configured noise peak amplitude per component.
    pub fn noise_amp(&self) -> f32 {
        self.noise_amp
    }

    /// Total number of complex samples produced so far.
    pub fn samples_produced(&self) -> u64 {
        self.sample_cursor
    }

    fn next_noise(&mut self) -> f32 {
        if self.noise_amp <= 0.0 {
            return 0.0;
        }
        // Deterministic xorshift64* mapped uniformly to [-noise_amp, noise_amp].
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

#[inline]
fn normalize_seed(seed: u64) -> u64 {
    // xorshift64* cannot start from zero.
    if seed == 0 {
        DEFAULT_SIM_SEED
    } else {
        seed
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

    fn set_gain(&mut self, gain_db: Option<f32>) -> Result<(), HwError> {
        self.gain_db = gain_db;
        Ok(())
    }

    fn read_block(&mut self, num_samples: usize) -> Result<IqBlock, HwError> {
        if !self.running {
            return Err(HwError::EndOfStream);
        }
        if self.sample_rate_hz == 0 {
            return Err(HwError::InvalidSampleRate(0));
        }
        let fs = f64::from(self.sample_rate_hz);
        let mut samples = Vec::with_capacity(num_samples);
        for _ in 0..num_samples {
            let mut acc = Complex32::new(0.0, 0.0);
            for carrier in &mut self.carriers {
                acc += carrier.next_sample(fs);
            }
            acc.re += self.next_noise();
            acc.im += self.next_noise();
            samples.push(acc);
        }

        let seq = self.sequence;
        let discontinuity = self.pending_discontinuity;
        self.pending_discontinuity = false;
        let timestamp_ns = ((u128::from(self.sample_cursor) * 1_000_000_000u128)
            / u128::from(self.sample_rate_hz)) as u64;
        self.sample_cursor = self.sample_cursor.saturating_add(num_samples as u64);
        self.sequence = self.sequence.saturating_add(1);

        Ok(IqBlock::new(
            samples,
            self.center_freq_hz,
            self.sample_rate_hz,
            timestamp_ns,
            seq,
            discontinuity,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cq_dsp::mean_power_dbfs;

    #[test]
    fn same_seed_is_bit_for_bit_reproducible() {
        let mut a = SimDevice::multi_carrier_preset(145_775_000, 1_024_000, 42);
        let mut b = SimDevice::multi_carrier_preset(145_775_000, 1_024_000, 42);
        let ba = a.read_block(512).expect("block a");
        let bb = b.read_block(512).expect("block b");
        assert_eq!(ba.samples, bb.samples);

        a.reset();
        let ba2 = a.read_block(512).expect("block a2");
        assert_eq!(ba.samples, ba2.samples);

        let mut c = SimDevice::multi_carrier_preset(145_775_000, 1_024_000, 43);
        let bc = c.read_block(512).expect("block c");
        assert_ne!(ba.samples, bc.samples);
    }

    #[test]
    fn noise_floor_calibration_matches_target_dbfs() {
        let mut dev = SimDevice::new(145_775_000, 2_048_000)
            .with_seed(1337)
            .with_noise_floor_dbfs(-40.0);
        dev.clear_carriers();
        let block = dev.read_block(65_536).expect("noise block");
        let measured = mean_power_dbfs(&block.samples);
        assert!(
            (measured - (-40.0)).abs() < 0.5,
            "expected ~-40 dBFS noise floor, got {measured:.2} dBFS"
        );
    }

    #[test]
    fn keyed_cw_carrier_turns_on_and_off() {
        let mut dev = SimDevice::new(7_030_000, 1_000)
            .with_noise_amp(0.0)
            .with_carriers(vec![SimCarrier::Cw {
                offset_hz: 250.0,
                amp: 0.5,
                key_rate_hz: Some(2.0),
                duty_cycle: 0.5,
            }]);
        let block = dev.read_block(500).expect("cw block");
        let on_power = mean_power_dbfs(&block.samples[..250]);
        let off_power = mean_power_dbfs(&block.samples[250..]);
        assert!(on_power > -10.0, "expected keyed-on power, got {on_power}");
        assert!(
            off_power < -100.0,
            "expected keyed-off silence, got {off_power}"
        );
    }

    #[test]
    fn fm_carrier_has_constant_envelope() {
        let mut dev = SimDevice::new(145_500_000, 48_000)
            .with_noise_amp(0.0)
            .with_carriers(vec![SimCarrier::Fm {
                offset_hz: 0.0,
                amp: 0.7,
                mod_freq_hz: 1_000.0,
                deviation_hz: 2_500.0,
            }]);
        let block = dev.read_block(1024).expect("fm block");
        for sample in &block.samples {
            assert!(
                (sample.norm() - 0.7).abs() < 1.0e-5,
                "FM envelope drifted: {}",
                sample.norm()
            );
        }
    }

    #[test]
    fn sim_device_stop_restart_overrun_and_zero_length_semantics() {
        let mut dev = SimDevice::new(145_775_000, 1_000_000).with_seed(99);
        assert!(dev.is_running());

        let empty = dev.read_block(0).expect("zero-len read");
        assert_eq!(empty.samples.len(), 0);
        assert_eq!(empty.sequence, 0);
        assert_eq!(dev.samples_produced(), 0);

        assert_eq!(
            dev.set_sample_rate(0).err(),
            Some(HwError::InvalidSampleRate(0))
        );
        let b1 = dev.read_block(100).expect("b1");
        assert_eq!(b1.sample_rate_hz, 1_000_000);
        assert_eq!(b1.sequence, 1);
        assert!(!b1.discontinuity);

        // Simulated overrun advances cursor/timestamp and sets discontinuity on next block only.
        dev.inject_overrun(500);
        let b2 = dev.read_block(100).expect("b2");
        assert!(b2.discontinuity);
        assert_eq!(b2.timestamp_ns, 600_000);
        assert_eq!(dev.samples_produced(), 700);
        let b3 = dev.read_block(100).expect("b3");
        assert!(!b3.discontinuity);

        // Stop -> EndOfStream, start -> resumes with discontinuity.
        dev.stop();
        assert!(!dev.is_running());
        assert_eq!(dev.read_block(16).err(), Some(HwError::EndOfStream));
        dev.start();
        assert!(dev.is_running());
        let b4 = dev.read_block(16).expect("b4");
        assert!(b4.discontinuity);

        // Restart resets back to clean initial state.
        let mut fresh = SimDevice::new(145_775_000, 1_000_000).with_seed(99);
        dev.restart();
        assert!(dev.is_running());
        assert_eq!(dev.samples_produced(), 0);
        let r0 = dev.read_block(64).expect("r0");
        let f0 = fresh.read_block(64).expect("f0");
        assert_eq!(r0.sequence, 0);
        assert!(!r0.discontinuity);
        assert_eq!(r0.samples, f0.samples);
    }

    #[test]
    fn sim_device_handles_nonfinite_and_extreme_carrier_and_noise_params() {
        let mut dev = SimDevice::new(145_775_000, 48_000)
            .with_noise_amp(f32::INFINITY)
            .with_carriers(vec![
                SimCarrier::Tone {
                    offset_hz: f64::NAN,
                    amp: 0.5,
                },
                SimCarrier::Tone {
                    offset_hz: 1_000.0,
                    amp: f32::INFINITY,
                },
                SimCarrier::Cw {
                    offset_hz: f64::INFINITY,
                    amp: 0.5,
                    key_rate_hz: Some(f64::INFINITY),
                    duty_cycle: f32::NAN,
                },
                SimCarrier::Fm {
                    offset_hz: f64::NEG_INFINITY,
                    amp: f32::NAN,
                    mod_freq_hz: f64::NAN,
                    deviation_hz: f64::INFINITY,
                },
            ]);
        assert_eq!(dev.noise_amp(), 0.0);

        let block = dev.read_block(127).expect("non-finite carriers");
        for sample in &block.samples {
            assert!(sample.re.is_finite() && sample.im.is_finite());
        }

        // Non-finite and overflowing noise floor dBFS clamp cleanly to 0.0.
        assert_eq!(
            SimDevice::new(100_000_000, 48_000)
                .with_noise_amp(f32::NAN)
                .noise_amp(),
            0.0
        );
        assert_eq!(
            SimDevice::new(100_000_000, 48_000)
                .with_noise_amp(-1.5)
                .noise_amp(),
            0.0
        );
        assert_eq!(
            SimDevice::new(100_000_000, 48_000)
                .with_noise_floor_dbfs(f32::NAN)
                .noise_amp(),
            0.0
        );
        assert_eq!(
            SimDevice::new(100_000_000, 48_000)
                .with_noise_floor_dbfs(f32::INFINITY)
                .noise_amp(),
            0.0
        );
        assert_eq!(
            SimDevice::new(100_000_000, 48_000)
                .with_noise_floor_dbfs(1_000.0)
                .noise_amp(),
            0.0
        );

        // Zero sample rate constructed directly returns InvalidSampleRate on read.
        let mut zero_fs = SimDevice::new(145_775_000, 0);
        assert_eq!(
            zero_fs.read_block(16).err(),
            Some(HwError::InvalidSampleRate(0))
        );

        // Extreme finite amplitudes and frequencies (0, Nyquist, negative Nyquist, above Nyquist).
        let mut ext = SimDevice::new(145_775_000, 48_000)
            .with_noise_amp(0.0)
            .with_carriers(vec![
                SimCarrier::Tone {
                    offset_hz: 0.0,
                    amp: 10.0,
                },
                SimCarrier::Tone {
                    offset_hz: 24_000.0,
                    amp: -0.5,
                },
                SimCarrier::Tone {
                    offset_hz: -24_000.0,
                    amp: 0.0,
                },
                SimCarrier::Tone {
                    offset_hz: 1_000_000_000.0,
                    amp: 0.25,
                },
            ]);
        let ext_block = ext.read_block(257).expect("extreme finite carriers");
        for sample in &ext_block.samples {
            assert!(sample.re.is_finite() && sample.im.is_finite());
        }
        assert!(ext_block.samples[0].re.abs() > 5.0);
    }

    #[test]
    fn sim_device_odd_reads_are_continuous_and_start_stop_are_idempotent() {
        let mut whole = SimDevice::multi_carrier_preset(145_775_000, 1_024_000, 2026);
        let mut chunked = SimDevice::multi_carrier_preset(145_775_000, 1_024_000, 2026);

        let chunk_sizes = [1, 3, 7, 13, 127, 5, 19, 1];
        let total: usize = chunk_sizes.iter().sum();
        let expected = whole.read_block(total).expect("whole");

        let mut got = Vec::with_capacity(total);
        for &n in &chunk_sizes {
            let b = chunked.read_block(n).expect("chunk");
            assert_eq!(b.samples.len(), n);
            assert!(!b.discontinuity);
            got.extend_from_slice(&b.samples);
        }
        assert_eq!(got, expected.samples);

        // Idempotent start() while already running does not flag discontinuity.
        chunked.start();
        chunked.start();
        let after_noop_start = chunked.read_block(5).expect("after noop start");
        assert!(!after_noop_start.discontinuity);

        // Idempotent stop() stays stopped across repeated calls.
        chunked.stop();
        chunked.stop();
        assert!(!chunked.is_running());
        assert_eq!(chunked.read_block(3).err(), Some(HwError::EndOfStream));
        assert_eq!(chunked.read_block(0).err(), Some(HwError::EndOfStream));

        // Repeated start() after stop() marks discontinuity only once.
        chunked.start();
        chunked.start();
        let first_resumed = chunked.read_block(3).expect("first resumed");
        let second_resumed = chunked.read_block(3).expect("second resumed");
        assert!(first_resumed.discontinuity);
        assert!(!second_resumed.discontinuity);
    }
}
