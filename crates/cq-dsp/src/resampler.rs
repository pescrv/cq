//! Cubic Lagrange Farrow fractional resampler with PI clock-drift tracking loop.
//!
//! Designed to absorb ±50 ppm (or larger) clock mismatch between an RTL-SDR
//! crystal oscillator and a nominal 48 kHz audio clock with zero heap allocations.

use num_complex::Complex32;

/// Evaluate a 4-tap cubic Lagrange Farrow polynomial at fractional delay `mu` in `[0, 1)`.
#[inline]
pub fn farrow_cubic_f32(xm1: f32, x0: f32, x1: f32, x2: f32, mu: f32) -> f32 {
    let c0 = x0;
    let c1 = (-xm1 / 3.0) - 0.5 * x0 + x1 - (x2 / 6.0);
    let c2 = 0.5 * xm1 - x0 + 0.5 * x1;
    let c3 = (-xm1 / 6.0) + 0.5 * x0 - 0.5 * x1 + (x2 / 6.0);
    ((c3 * mu + c2) * mu + c1) * mu + c0
}

/// Evaluate the cubic Lagrange Farrow polynomial on complex IQ samples.
#[inline]
pub fn farrow_cubic_c32(
    xm1: Complex32,
    x0: Complex32,
    x1: Complex32,
    x2: Complex32,
    mu: f32,
) -> Complex32 {
    Complex32::new(
        farrow_cubic_f32(xm1.re, x0.re, x1.re, x2.re, mu),
        farrow_cubic_f32(xm1.im, x0.im, x1.im, x2.im, mu),
    )
}

/// Proportional-Integral (PI) clock-drift control loop.
///
/// Tracks buffer-fill error (`current_fill - target_fill`) and computes a
/// clamped fractional step-rate adjustment in ratio units.
#[derive(Debug, Clone)]
pub struct ClockDriftLoop {
    nominal_ratio: f64,
    kp: f64,
    ki: f64,
    max_drift_ratio: f64,
    integrator: f64,
    current_correction: f64,
}

impl ClockDriftLoop {
    /// Create a PI loop around `nominal_ratio = input_rate / output_rate`.
    ///
    /// `max_ppm` clamps the maximum frequency correction (e.g., `100.0` comfortably
    /// tracks ±50 ppm RTL-SDR vs soundcard drift).
    pub fn new(nominal_ratio: f64, kp: f64, ki: f64, max_ppm: f64) -> Self {
        let max_drift_ratio = (max_ppm.abs() * 1.0e-6) * nominal_ratio.abs();
        Self {
            nominal_ratio,
            kp,
            ki,
            max_drift_ratio,
            integrator: 0.0,
            current_correction: 0.0,
        }
    }

    /// Standard defaults tuned for ±50 ppm RTL-SDR → 48 kHz audio synchronization.
    pub fn for_audio_48k(input_rate_hz: f64) -> Self {
        let nominal = input_rate_hz / 48_000.0;
        Self::new(nominal, 1.0e-4, 2.0e-6, 100.0)
    }

    pub fn reset(&mut self) {
        self.integrator = 0.0;
        self.current_correction = 0.0;
    }

    /// Update the loop with a normalized buffer-fill error (`current_fill - target_fill`).
    ///
    /// A positive error means the input buffer is filling too fast (consume faster).
    /// Returns the new effective resampling ratio `input_step_per_output_sample`.
    pub fn update(&mut self, fill_error: f64) -> f64 {
        if !fill_error.is_finite() {
            return self.effective_ratio();
        }
        self.integrator = (self.integrator + self.ki * fill_error)
            .clamp(-self.max_drift_ratio, self.max_drift_ratio);
        let raw = self.kp * fill_error + self.integrator;
        self.current_correction = raw.clamp(-self.max_drift_ratio, self.max_drift_ratio);
        self.effective_ratio()
    }

    pub fn nominal_ratio(&self) -> f64 {
        self.nominal_ratio
    }

    pub fn effective_ratio(&self) -> f64 {
        self.nominal_ratio + self.current_correction
    }

    /// Current estimated clock offset in parts per million (ppm).
    pub fn ppm_estimate(&self) -> f64 {
        if self.nominal_ratio.abs() < 1.0e-12 {
            0.0
        } else {
            (self.current_correction / self.nominal_ratio) * 1.0e6
        }
    }
}

/// Streaming zero-alloc cubic Lagrange Farrow resampler for real (`f32`) audio.
#[derive(Debug, Clone)]
pub struct FarrowResamplerF32 {
    ratio: f64,
    phase: f64,
    hist: [f32; 4],
    primed: usize,
}

impl FarrowResamplerF32 {
    pub fn new(input_rate_hz: f64, output_rate_hz: f64) -> Self {
        assert!(input_rate_hz > 0.0 && output_rate_hz > 0.0);
        Self {
            ratio: input_rate_hz / output_rate_hz,
            phase: 0.0,
            hist: [0.0; 4],
            primed: 0,
        }
    }

    pub fn set_ratio(&mut self, ratio: f64) {
        assert!(ratio > 0.0);
        self.ratio = ratio;
    }

    pub fn ratio(&self) -> f64 {
        self.ratio
    }

    pub fn reset(&mut self) {
        self.phase = 0.0;
        self.hist = [0.0; 4];
        self.primed = 0;
    }

    /// Resample `input` into `output`, returning `(consumed_in, produced_out)`.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) -> (usize, usize) {
        let mut in_idx = 0_usize;
        let mut out_idx = 0_usize;

        while self.primed < 4 && in_idx < input.len() {
            self.hist[self.primed] = input[in_idx];
            self.primed += 1;
            in_idx += 1;
        }
        if self.primed < 4 {
            return (in_idx, 0);
        }

        while out_idx < output.len() {
            while self.phase >= 1.0 {
                if in_idx >= input.len() {
                    return (in_idx, out_idx);
                }
                self.hist.copy_within(1..4, 0);
                self.hist[3] = input[in_idx];
                in_idx += 1;
                self.phase -= 1.0;
            }
            output[out_idx] = farrow_cubic_f32(
                self.hist[0],
                self.hist[1],
                self.hist[2],
                self.hist[3],
                self.phase as f32,
            );
            out_idx += 1;
            self.phase += self.ratio;
        }

        (in_idx, out_idx)
    }

    /// Update the resampling ratio from `loop_ctrl` and resample one block.
    pub fn process_with_loop(
        &mut self,
        input: &[f32],
        output: &mut [f32],
        loop_ctrl: &mut ClockDriftLoop,
        fill_error: f64,
    ) -> (usize, usize) {
        self.ratio = loop_ctrl.update(fill_error);
        self.process(input, output)
    }
}

/// Streaming zero-alloc cubic Lagrange Farrow resampler for complex IQ (`Complex32`).
#[derive(Debug, Clone)]
pub struct FarrowResamplerC32 {
    ratio: f64,
    phase: f64,
    hist: [Complex32; 4],
    primed: usize,
}

impl FarrowResamplerC32 {
    pub fn new(input_rate_hz: f64, output_rate_hz: f64) -> Self {
        assert!(input_rate_hz > 0.0 && output_rate_hz > 0.0);
        Self {
            ratio: input_rate_hz / output_rate_hz,
            phase: 0.0,
            hist: [Complex32::new(0.0, 0.0); 4],
            primed: 0,
        }
    }

    pub fn set_ratio(&mut self, ratio: f64) {
        assert!(ratio > 0.0);
        self.ratio = ratio;
    }

    pub fn ratio(&self) -> f64 {
        self.ratio
    }

    pub fn reset(&mut self) {
        self.phase = 0.0;
        self.hist = [Complex32::new(0.0, 0.0); 4];
        self.primed = 0;
    }

    /// Resample `input` into `output`, returning `(consumed_in, produced_out)`.
    pub fn process(&mut self, input: &[Complex32], output: &mut [Complex32]) -> (usize, usize) {
        let mut in_idx = 0_usize;
        let mut out_idx = 0_usize;

        while self.primed < 4 && in_idx < input.len() {
            self.hist[self.primed] = input[in_idx];
            self.primed += 1;
            in_idx += 1;
        }
        if self.primed < 4 {
            return (in_idx, 0);
        }

        while out_idx < output.len() {
            while self.phase >= 1.0 {
                if in_idx >= input.len() {
                    return (in_idx, out_idx);
                }
                self.hist.copy_within(1..4, 0);
                self.hist[3] = input[in_idx];
                in_idx += 1;
                self.phase -= 1.0;
            }
            output[out_idx] = farrow_cubic_c32(
                self.hist[0],
                self.hist[1],
                self.hist[2],
                self.hist[3],
                self.phase as f32,
            );
            out_idx += 1;
            self.phase += self.ratio;
        }

        (in_idx, out_idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    #[test]
    fn farrow_preserves_tone_frequency_across_arbitrary_ratio() {
        let in_sr = 50_000.0_f64;
        let out_sr = 48_000.0_f64;
        let tone_hz = 1_000.0_f64;
        let input: Vec<f32> = (0..5_000)
            .map(|i| (TAU * tone_hz * f64::from(i) / in_sr).sin() as f32)
            .collect();
        let mut output = vec![0.0_f32; 4_900];
        let mut rs = FarrowResamplerF32::new(in_sr, out_sr);
        let (_, produced) = rs.process(&input, &mut output);
        assert!(produced > 4_700);

        // Count rising zero crossings after transient to verify output frequency == 1000 Hz.
        let slice = &output[100..produced];
        let crossings = slice
            .windows(2)
            .filter(|w| w[0] <= 0.0 && w[1] > 0.0)
            .count();
        let duration_s = (slice.len() as f64) / out_sr;
        let est_hz = (crossings as f64) / duration_s;
        assert!(
            (est_hz - tone_hz).abs() < 15.0,
            "expected ~{tone_hz} Hz, got {est_hz} Hz"
        );
    }

    #[test]
    fn pi_loop_tracks_plus_and_minus_50_ppm_drift() {
        for target_ppm in [50.0_f64, -50.0_f64] {
            let mut ctrl = ClockDriftLoop::for_audio_48k(48_000.0);
            let mut buf_fill = 0.0_f64;
            let input_rate_per_block = 480.0 * (1.0 + target_ppm * 1.0e-6);

            // Simulate 400 blocks (4 seconds at 10 ms/block).
            for _ in 0..400 {
                let ratio = ctrl.update(buf_fill);
                let consumed = 480.0 * ratio;
                buf_fill += input_rate_per_block - consumed;
            }

            let err_ppm = (ctrl.ppm_estimate() - target_ppm).abs();
            assert!(
                err_ppm < 1.0,
                "target {target_ppm} ppm, estimated {} ppm, residual fill {buf_fill}",
                ctrl.ppm_estimate()
            );
            assert!(
                buf_fill.abs() < 0.5,
                "buffer fill failed to converge: {buf_fill}"
            );
        }
    }

    #[test]
    fn complex_farrow_interpolates_unit_circle() {
        let in_sr = 64_000.0;
        let out_sr = 48_000.0;
        let input: Vec<Complex32> = (0..1024)
            .map(|i| {
                let p = TAU * 2_000.0 * f64::from(i) / in_sr;
                Complex32::new(p.cos() as f32, p.sin() as f32)
            })
            .collect();
        let mut out = vec![Complex32::new(0.0, 0.0); 800];
        let mut rs = FarrowResamplerC32::new(in_sr, out_sr);
        let (_, n) = rs.process(&input, &mut out);
        assert!(n > 750);
        for s in &out[16..n] {
            assert!(
                (s.norm() - 1.0).abs() < 0.02,
                "norm drifted to {}",
                s.norm()
            );
        }
    }

    #[test]
    fn farrow_handles_zero_len_silence_high_amp_and_partial_priming() {
        let mut rs_f = FarrowResamplerF32::new(50_000.0, 48_000.0);
        let mut empty_f = [];
        assert_eq!(rs_f.process(&[], &mut empty_f), (0, 0));

        // Partial priming (<4 samples) consumes input without producing output.
        let mut out_f = [0.0_f32; 16];
        assert_eq!(rs_f.process(&[1.0, 2.0, 3.0], &mut out_f), (3, 0));
        assert_eq!(rs_f.process(&[], &mut out_f), (0, 0));

        rs_f.reset();
        let silence_f = vec![0.0_f32; 64];
        let mut sil_out_f = vec![0.0_f32; 64];
        let (_, n) = rs_f.process(&silence_f, &mut sil_out_f);
        assert!(n > 0);
        assert!(sil_out_f[..n].iter().all(|&x| x == 0.0));

        let high_f: Vec<f32> = (0..64).map(|i| 1.0e6 * (0.2 * i as f32).sin()).collect();
        let (_, nh) = rs_f.process(&high_f, &mut sil_out_f);
        assert!(nh > 0);
        assert!(sil_out_f[..nh].iter().all(|x| x.is_finite()));

        let mut rs_c = FarrowResamplerC32::new(64_000.0, 48_000.0);
        let mut empty_c = [];
        assert_eq!(rs_c.process(&[], &mut empty_c), (0, 0));
        let mut out_c = vec![Complex32::new(0.0, 0.0); 32];
        assert_eq!(
            rs_c.process(&[Complex32::new(1.0, -1.0); 2], &mut out_c),
            (2, 0)
        );
        rs_c.reset();
        let high_c = vec![Complex32::new(1.0e6, -1.0e6); 32];
        let (_, nc) = rs_c.process(&high_c, &mut out_c);
        assert!(nc > 0);
        assert!(out_c[..nc]
            .iter()
            .all(|s| s.re.is_finite() && s.im.is_finite()));
    }

    #[test]
    fn pi_loop_clamps_saturation_ignores_non_finite_and_resets() {
        let mut ctrl = ClockDriftLoop::for_audio_48k(48_000.0);
        ctrl.update(1.0e9);
        assert!((ctrl.ppm_estimate() - 100.0).abs() < 1.0e-6);
        let before = ctrl.effective_ratio();
        assert_eq!(ctrl.update(f64::NAN), before);
        assert_eq!(ctrl.update(f64::INFINITY), before);
        assert_eq!(ctrl.update(f64::NEG_INFINITY), before);
        ctrl.update(-1.0e9);
        assert!((ctrl.ppm_estimate() + 100.0).abs() < 1.0e-6);
        ctrl.reset();
        assert_eq!(ctrl.ppm_estimate(), 0.0);
        assert_eq!(ctrl.effective_ratio(), ctrl.nominal_ratio());

        let mut locked = ClockDriftLoop::new(2.0, 1.0e-3, 1.0e-4, 0.0);
        assert_eq!(locked.update(500.0), 2.0);
        assert_eq!(locked.ppm_estimate(), 0.0);
    }
}
