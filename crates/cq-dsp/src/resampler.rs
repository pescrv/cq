//! Cubic Lagrange Farrow fractional resampler with PI clock-drift tracking loop.
//!
//! Designed to absorb ±50 ppm (or larger) clock mismatch between an RTL-SDR
//! crystal oscillator and a nominal 48 kHz audio clock with zero heap allocations.

use num_complex::Complex32;

use crate::clamp_f64_to_f32;

/// Evaluate a 4-tap cubic Lagrange Farrow polynomial at fractional delay `mu` in `[0, 1)`.
#[inline]
pub fn farrow_cubic_f32(xm1: f32, x0: f32, x1: f32, x2: f32, mu: f32) -> f32 {
    if !xm1.is_finite() || !x0.is_finite() || !x1.is_finite() || !x2.is_finite() || !mu.is_finite()
    {
        return 0.0;
    }
    let xm1 = f64::from(xm1);
    let x0 = f64::from(x0);
    let x1 = f64::from(x1);
    let x2 = f64::from(x2);
    let mu = f64::from(mu);
    let c0 = x0;
    let c1 = (-xm1 / 3.0) - 0.5 * x0 + x1 - (x2 / 6.0);
    let c2 = 0.5 * xm1 - x0 + 0.5 * x1;
    let c3 = (-xm1 / 6.0) + 0.5 * x0 - 0.5 * x1 + (x2 / 6.0);
    clamp_f64_to_f32(((c3 * mu + c2) * mu + c1) * mu + c0)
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

const MIN_RESAMP_RATIO: f64 = 1.0e-6;
const MAX_RESAMP_RATIO: f64 = 1.0e6;

fn safe_resamp_ratio(input_rate_hz: f64, output_rate_hz: f64) -> f64 {
    if !input_rate_hz.is_finite()
        || !output_rate_hz.is_finite()
        || input_rate_hz <= 0.0
        || output_rate_hz <= 0.0
    {
        return 1.0;
    }
    let ratio = input_rate_hz / output_rate_hz;
    if ratio.is_finite() && (MIN_RESAMP_RATIO..=MAX_RESAMP_RATIO).contains(&ratio) {
        ratio
    } else {
        1.0
    }
}

impl ClockDriftLoop {
    /// Create a PI loop around `nominal_ratio = input_rate / output_rate`.
    ///
    /// `max_ppm` clamps the maximum frequency correction (e.g., `100.0` comfortably
    /// tracks ±50 ppm RTL-SDR vs soundcard drift).
    pub fn new(nominal_ratio: f64, kp: f64, ki: f64, max_ppm: f64) -> Self {
        let nominal_ratio = if nominal_ratio.is_finite() && nominal_ratio >= 0.0 {
            nominal_ratio
        } else {
            1.0
        };
        let kp = if kp.is_finite() { kp } else { 0.0 };
        let ki = if ki.is_finite() { ki } else { 0.0 };
        let max_ppm = if max_ppm.is_finite() {
            max_ppm.abs()
        } else {
            0.0
        };
        let raw_drift = (max_ppm * 1.0e-6) * nominal_ratio.abs();
        let max_drift_ratio = if raw_drift.is_finite() {
            raw_drift
        } else {
            0.0
        };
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
        let r = self.nominal_ratio + self.current_correction;
        if r.is_finite() && r >= 0.0 {
            r
        } else {
            self.nominal_ratio
        }
    }

    /// Current estimated clock offset in parts per million (ppm).
    pub fn ppm_estimate(&self) -> f64 {
        if self.nominal_ratio.abs() < 1.0e-12 {
            0.0
        } else {
            let ppm = (self.current_correction / self.nominal_ratio) * 1.0e6;
            if ppm.is_finite() {
                ppm
            } else {
                0.0
            }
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
        Self {
            ratio: safe_resamp_ratio(input_rate_hz, output_rate_hz),
            phase: 0.0,
            hist: [0.0; 4],
            primed: 0,
        }
    }

    pub fn set_ratio(&mut self, ratio: f64) {
        if ratio.is_finite() && (MIN_RESAMP_RATIO..=MAX_RESAMP_RATIO).contains(&ratio) {
            self.ratio = ratio;
        }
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
            let x = input[in_idx];
            self.hist[self.primed] = if x.is_finite() { x } else { 0.0 };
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
                let x = input[in_idx];
                self.hist.copy_within(1..4, 0);
                self.hist[3] = if x.is_finite() { x } else { 0.0 };
                in_idx += 1;
                self.phase -= 1.0;
            }
            let y = farrow_cubic_f32(
                self.hist[0],
                self.hist[1],
                self.hist[2],
                self.hist[3],
                self.phase as f32,
            );
            output[out_idx] = if y.is_finite() { y } else { 0.0 };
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
        let r = loop_ctrl.update(fill_error);
        self.set_ratio(r);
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
        Self {
            ratio: safe_resamp_ratio(input_rate_hz, output_rate_hz),
            phase: 0.0,
            hist: [Complex32::new(0.0, 0.0); 4],
            primed: 0,
        }
    }

    pub fn set_ratio(&mut self, ratio: f64) {
        if ratio.is_finite() && (MIN_RESAMP_RATIO..=MAX_RESAMP_RATIO).contains(&ratio) {
            self.ratio = ratio;
        }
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
            let s = input[in_idx];
            self.hist[self.primed] = if s.re.is_finite() && s.im.is_finite() {
                s
            } else {
                Complex32::new(0.0, 0.0)
            };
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
                let s = input[in_idx];
                self.hist.copy_within(1..4, 0);
                self.hist[3] = if s.re.is_finite() && s.im.is_finite() {
                    s
                } else {
                    Complex32::new(0.0, 0.0)
                };
                in_idx += 1;
                self.phase -= 1.0;
            }
            let y = farrow_cubic_c32(
                self.hist[0],
                self.hist[1],
                self.hist[2],
                self.hist[3],
                self.phase as f32,
            );
            output[out_idx] = if y.re.is_finite() && y.im.is_finite() {
                y
            } else {
                Complex32::new(0.0, 0.0)
            };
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

        let mut bad_loop = ClockDriftLoop::new(f64::NAN, f64::INFINITY, f64::NAN, f64::INFINITY);
        assert_eq!(bad_loop.effective_ratio(), 1.0);
        assert_eq!(bad_loop.update(10.0), 1.0);
        assert_eq!(bad_loop.ppm_estimate(), 0.0);
    }

    #[test]
    fn farrow_sanitizes_rates_non_finite_samples_and_one_sample_chunks() {
        let mut rs_f = FarrowResamplerF32::new(0.0, 48_000.0);
        assert_eq!(rs_f.ratio(), 1.0);
        rs_f.set_ratio(f64::NAN);
        rs_f.set_ratio(-2.0);
        rs_f.set_ratio(f64::INFINITY);
        assert_eq!(rs_f.ratio(), 1.0);

        let mut zero_loop = ClockDriftLoop::new(0.0, 0.0, 0.0, 0.0);
        let bad_f = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5, 0.25, -0.5];
        let mut out_f = [0.0_f32; 8];
        let (_, nf) = rs_f.process_with_loop(&bad_f, &mut out_f, &mut zero_loop, 1.0);
        assert!(nf > 0);
        assert_eq!(rs_f.ratio(), 1.0);
        assert!(out_f[..nf].iter().all(|x| x.is_finite()));

        let mut rs_c = FarrowResamplerC32::new(f64::INFINITY, 0.0);
        assert_eq!(rs_c.ratio(), 1.0);
        let bad_c = [
            Complex32::new(f32::NAN, 0.0),
            Complex32::new(f32::INFINITY, f32::NEG_INFINITY),
            Complex32::new(0.5, -0.5),
            Complex32::new(0.25, 0.25),
            Complex32::new(0.0, 1.0),
        ];
        let mut out_c = [Complex32::new(0.0, 0.0); 8];
        let (_, nc) = rs_c.process(&bad_c, &mut out_c);
        assert!(nc > 0);
        assert!(out_c[..nc]
            .iter()
            .all(|s| s.re.is_finite() && s.im.is_finite()));

        // 1-sample input streaming matches bulk output on FarrowResamplerF32.
        let sig: Vec<f32> = (0..64).map(|i| (0.15 * i as f32).sin()).collect();
        let mut bulk_rs = FarrowResamplerF32::new(50_000.0, 48_000.0);
        let mut bulk_out = vec![0.0_f32; 64];
        let (_, nb) = bulk_rs.process(&sig, &mut bulk_out);

        let mut step_rs = FarrowResamplerF32::new(50_000.0, 48_000.0);
        let mut step_out = vec![0.0_f32; 64];
        let mut written = 0_usize;
        for i in 0..sig.len() {
            let (_, w) = step_rs.process(&sig[i..=i], &mut step_out[written..]);
            written += w;
        }
        assert_eq!(written, nb);
        assert_eq!(&step_out[..nb], &bulk_out[..nb]);
    }

    #[test]
    fn farrow_handles_f32_max_subnormals_and_extreme_ratios() {
        let y_max = farrow_cubic_f32(f32::MAX, f32::MAX, -f32::MAX, f32::MAX, 0.5);
        assert!(y_max.is_finite());
        assert_eq!(farrow_cubic_f32(f32::NAN, 1.0, 1.0, 1.0, 0.5), 0.0);
        assert_eq!(farrow_cubic_f32(1.0, 1.0, 1.0, 1.0, f32::INFINITY), 0.0);

        let mut rs = FarrowResamplerF32::new(50_000.0, 48_000.0);
        let before = rs.ratio();
        rs.set_ratio(f64::MAX);
        rs.set_ratio(f64::MIN_POSITIVE);
        assert_eq!(rs.ratio(), before);

        let extreme = [
            f32::MAX,
            -f32::MAX,
            f32::MAX,
            -f32::MAX,
            f32::from_bits(1),
            0.5,
        ];
        let mut out = [0.0_f32; 8];
        let (_, n) = rs.process(&extreme, &mut out);
        assert!(n > 0);
        assert!(out[..n].iter().all(|x| x.is_finite()));
    }
}
