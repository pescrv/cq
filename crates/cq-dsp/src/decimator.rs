//! `pulp` SIMD half-band ×2 decimation stage and multi-stage cascade.

use std::f64::consts::PI;

use num_complex::Complex32;
use pulp::{Arch, Simd, WithSimd};

use crate::clamp_f64_to_f32;

/// Maximum output samples processed per internal SIMD scratch chunk.
const DEFAULT_CHUNK_OUT: usize = 512;

/// Filter tap configuration for a half-band ×2 decimator.
///
/// Half-band FIR filters have zero at every even offset from the center tap
/// (whose value is `0.5`), leaving only `num_pairs` symmetric non-zero tap pairs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HalfBandOrder {
    /// 15 taps (4 unique odd pairs + center `0.5`): lowest latency.
    Fast15,
    /// 23 taps (6 unique odd pairs + center `0.5`): balanced default.
    #[default]
    Standard23,
    /// 31 taps (8 unique odd pairs + center `0.5`): sharp transition / high stopband.
    Sharp31,
}

impl HalfBandOrder {
    /// Number of symmetric odd-indexed tap pairs (`K`), total taps = `4*K - 1`.
    pub const fn num_pairs(self) -> usize {
        match self {
            Self::Fast15 => 4,
            Self::Standard23 => 6,
            Self::Sharp31 => 8,
        }
    }

    pub const fn kaiser_beta(self) -> f64 {
        match self {
            Self::Fast15 => 5.5,
            Self::Standard23 => 7.0,
            Self::Sharp31 => 8.0,
        }
    }
}

/// Modified Bessel function of the first kind `I0(x)` via power series.
fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0_f64;
    let half_x_sq = (x * 0.5) * (x * 0.5);
    let mut term = 1.0_f64;
    for k in 1..40 {
        term *= half_x_sq / f64::from(k * k);
        sum += term;
        if term < sum * 1.0e-15 {
            break;
        }
    }
    sum
}

/// Design symmetric half-band odd tap weights (positive offsets `1, 3, ..., 2K-1`).
///
/// Normalized so `2 * sum(taps) == 0.5`, guaranteeing exact unity DC gain (`0.5 + 0.5`).
pub fn design_half_band_taps(order: HalfBandOrder) -> Vec<f32> {
    let k_pairs = order.num_pairs();
    let half_span = (2 * k_pairs - 1) as f64;
    let beta = order.kaiser_beta();
    let i0_beta = bessel_i0(beta);

    let mut taps = Vec::with_capacity(k_pairs);
    let mut sum = 0.0_f64;
    for k in 0..k_pairs {
        let offset = (2 * k + 1) as i32;
        let sign = if k % 2 == 0 { 1.0 } else { -1.0 };
        let ideal = sign / (PI * f64::from(offset));
        let ratio = f64::from(offset) / half_span;
        let win = bessel_i0(beta * (1.0 - ratio * ratio).max(0.0).sqrt()) / i0_beta;
        let h = ideal * win;
        taps.push(h);
        sum += h;
    }

    let scale = 0.25 / sum; // 2 * sum * scale == 0.5
    taps.into_iter().map(|h| (h * scale) as f32).collect()
}

/// SIMD kernel computing `acc[i] += coeff * (left[i] + right[i])` for planar buffers.
struct HalfBandPairAccum<'a> {
    acc: &'a mut [f32],
    left: &'a [f32],
    right: &'a [f32],
    coeff: f32,
}

impl WithSimd for HalfBandPairAccum<'_> {
    type Output = ();

    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn with_simd<S: Simd>(self, simd: S) -> Self::Output {
        let c = simd.splat_f32s(self.coeff);
        let (acc_v, acc_t) = S::as_mut_simd_f32s(self.acc);
        let (left_v, left_t) = S::as_simd_f32s(self.left);
        let (right_v, right_t) = S::as_simd_f32s(self.right);

        for ((a, l), r) in acc_v.iter_mut().zip(left_v.iter()).zip(right_v.iter()) {
            let sum = simd.add_f32s(*l, *r);
            *a = simd.mul_add_f32s(c, sum, *a);
        }
        for ((a, l), r) in acc_t.iter_mut().zip(left_t.iter()).zip(right_t.iter()) {
            *a += self.coeff * (*l + *r);
        }
    }
}

/// SIMD kernel finishing `out[i] = 0.5 * center[i] + acc[i]`.
struct HalfBandFinish<'a> {
    center: &'a [f32],
    acc: &'a [f32],
    out: &'a mut [f32],
}

impl WithSimd for HalfBandFinish<'_> {
    type Output = ();

    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn with_simd<S: Simd>(self, simd: S) -> Self::Output {
        let half = simd.splat_f32s(0.5);
        let (center_v, center_t) = S::as_simd_f32s(self.center);
        let (acc_v, acc_t) = S::as_simd_f32s(self.acc);
        let (out_v, out_t) = S::as_mut_simd_f32s(self.out);

        for ((o, c), a) in out_v.iter_mut().zip(center_v.iter()).zip(acc_v.iter()) {
            *o = simd.mul_add_f32s(half, *c, *a);
        }
        for ((o, c), a) in out_t.iter_mut().zip(center_t.iter()).zip(acc_t.iter()) {
            *o = 0.5 * *c + *a;
        }
    }
}

/// Single ×2 half-band decimation stage with SIMD planar processing.
///
/// Phase-continuous across arbitrary input slice lengths (including odd lengths).
/// Performs zero heap allocations during [`Self::process`].
pub struct HalfBandStage {
    arch: Arch,
    taps: Vec<f32>,
    num_pairs: usize,
    max_chunk_out: usize,
    even_re: Vec<f32>,
    even_im: Vec<f32>,
    odd_re: Vec<f32>,
    odd_im: Vec<f32>,
    acc_re: Vec<f32>,
    acc_im: Vec<f32>,
    out_re: Vec<f32>,
    out_im: Vec<f32>,
    pending: Option<Complex32>,
}

impl HalfBandStage {
    pub fn new(order: HalfBandOrder) -> Self {
        Self::with_chunk_size(order, DEFAULT_CHUNK_OUT)
    }

    pub fn with_chunk_size(order: HalfBandOrder, max_chunk_out: usize) -> Self {
        let max_chunk_out = max_chunk_out.max(16);
        let taps = design_half_band_taps(order);
        let num_pairs = taps.len();
        let odd_hist = 2 * num_pairs;
        let even_hist = num_pairs;

        Self {
            arch: Arch::new(),
            taps,
            num_pairs,
            max_chunk_out,
            even_re: vec![0.0_f32; even_hist + max_chunk_out],
            even_im: vec![0.0_f32; even_hist + max_chunk_out],
            odd_re: vec![0.0_f32; odd_hist + max_chunk_out],
            odd_im: vec![0.0_f32; odd_hist + max_chunk_out],
            acc_re: vec![0.0_f32; max_chunk_out],
            acc_im: vec![0.0_f32; max_chunk_out],
            out_re: vec![0.0_f32; max_chunk_out],
            out_im: vec![0.0_f32; max_chunk_out],
            pending: None,
        }
    }

    pub fn num_pairs(&self) -> usize {
        self.num_pairs
    }

    pub fn reset(&mut self) {
        self.even_re.fill(0.0);
        self.even_im.fill(0.0);
        self.odd_re.fill(0.0);
        self.odd_im.fill(0.0);
        self.acc_re.fill(0.0);
        self.acc_im.fill(0.0);
        self.out_re.fill(0.0);
        self.out_im.fill(0.0);
        self.pending = None;
    }

    #[inline]
    fn fallback_f64(even: &[f32], odd: &[f32], taps: &[f32], idx: usize) -> f32 {
        let k = taps.len();
        let mut acc = 0.5_f64 * f64::from(even[idx]);
        for (p, &tap) in taps.iter().enumerate() {
            let l = odd[k - 1 - p + idx];
            let r = odd[k + p + idx];
            acc += f64::from(tap) * (f64::from(l) + f64::from(r));
        }
        clamp_f64_to_f32(acc)
    }

    /// Decimate `input` by 2 into `output`, returning the number of output samples written.
    pub fn process(&mut self, input: &[Complex32], output: &mut [Complex32]) -> usize {
        let mut in_pos = 0_usize;
        let mut out_pos = 0_usize;
        let k = self.num_pairs;
        let odd_hist = 2 * k;
        let even_hist = k;

        while out_pos < output.len() {
            let mut n_out = 0_usize;
            let limit = (output.len() - out_pos).min(self.max_chunk_out);

            while n_out < limit {
                let (s_even, s_odd) = if let Some(prev) = self.pending.take() {
                    if in_pos < input.len() {
                        let next = input[in_pos];
                        in_pos += 1;
                        (prev, next)
                    } else {
                        self.pending = Some(prev);
                        break;
                    }
                } else if in_pos + 1 < input.len() {
                    let s0 = input[in_pos];
                    let s1 = input[in_pos + 1];
                    in_pos += 2;
                    (s0, s1)
                } else if in_pos < input.len() {
                    self.pending = Some(input[in_pos]);
                    in_pos += 1;
                    break;
                } else {
                    break;
                };

                let s_even = if s_even.re.is_finite() && s_even.im.is_finite() {
                    s_even
                } else {
                    Complex32::new(0.0, 0.0)
                };
                let s_odd = if s_odd.re.is_finite() && s_odd.im.is_finite() {
                    s_odd
                } else {
                    Complex32::new(0.0, 0.0)
                };
                self.even_re[even_hist + n_out] = s_even.re;
                self.even_im[even_hist + n_out] = s_even.im;
                self.odd_re[odd_hist + n_out] = s_odd.re;
                self.odd_im[odd_hist + n_out] = s_odd.im;
                n_out += 1;
            }

            if n_out == 0 {
                break;
            }

            // SIMD odd-tap symmetric accumulation.
            self.acc_re[..n_out].fill(0.0);
            self.acc_im[..n_out].fill(0.0);

            for p in 0..k {
                let coeff = self.taps[p];
                let left_start = k - 1 - p;
                let right_start = k + p;
                self.arch.dispatch(HalfBandPairAccum {
                    acc: &mut self.acc_re[..n_out],
                    left: &self.odd_re[left_start..left_start + n_out],
                    right: &self.odd_re[right_start..right_start + n_out],
                    coeff,
                });
                self.arch.dispatch(HalfBandPairAccum {
                    acc: &mut self.acc_im[..n_out],
                    left: &self.odd_im[left_start..left_start + n_out],
                    right: &self.odd_im[right_start..right_start + n_out],
                    coeff,
                });
            }

            // Combine with center tap `0.5 * even[n]`.
            self.arch.dispatch(HalfBandFinish {
                center: &self.even_re[..n_out],
                acc: &self.acc_re[..n_out],
                out: &mut self.out_re[..n_out],
            });
            self.arch.dispatch(HalfBandFinish {
                center: &self.even_im[..n_out],
                acc: &self.acc_im[..n_out],
                out: &mut self.out_im[..n_out],
            });

            for i in 0..n_out {
                let re = if self.out_re[i].is_finite() {
                    self.out_re[i]
                } else {
                    Self::fallback_f64(&self.even_re, &self.odd_re, &self.taps, i)
                };
                let im = if self.out_im[i].is_finite() {
                    self.out_im[i]
                } else {
                    Self::fallback_f64(&self.even_im, &self.odd_im, &self.taps, i)
                };
                output[out_pos + i] = Complex32::new(re, im);
            }

            // Slide history tails to the front of the delay lines.
            self.even_re.copy_within(n_out..n_out + even_hist, 0);
            self.even_im.copy_within(n_out..n_out + even_hist, 0);
            self.odd_re.copy_within(n_out..n_out + odd_hist, 0);
            self.odd_im.copy_within(n_out..n_out + odd_hist, 0);

            out_pos += n_out;
        }

        out_pos
    }
}

/// Cascaded `2^stages` SIMD half-band decimator with pre-allocated ping-pong buffers.
pub struct HalfBandCascade {
    stages: Vec<HalfBandStage>,
    buf_a: Vec<Complex32>,
    buf_b: Vec<Complex32>,
}

impl HalfBandCascade {
    /// Build a cascade of `num_stages` ×2 half-band stages (`decimation = 1 << num_stages`).
    pub fn new(num_stages: usize, order: HalfBandOrder, max_input_samples: usize) -> Self {
        let cap = max_input_samples.max(64).div_ceil(2);
        let stages = (0..num_stages).map(|_| HalfBandStage::new(order)).collect();
        Self {
            stages,
            buf_a: vec![Complex32::new(0.0, 0.0); cap],
            buf_b: vec![Complex32::new(0.0, 0.0); cap],
        }
    }

    pub fn num_stages(&self) -> usize {
        self.stages.len()
    }

    pub fn decimation_factor(&self) -> usize {
        1_usize
            .checked_shl(self.stages.len() as u32)
            .unwrap_or(usize::MAX)
    }

    pub fn reset(&mut self) {
        for s in &mut self.stages {
            s.reset();
        }
    }

    /// Decimate `input` by `2^stages` into `output`, returning output sample count.
    ///
    /// Performs zero heap allocations when called on chunks up to `max_input_samples`.
    pub fn process(&mut self, input: &[Complex32], output: &mut [Complex32]) -> usize {
        if self.stages.is_empty() {
            let n = input.len().min(output.len());
            output[..n].copy_from_slice(&input[..n]);
            return n;
        }
        if self.stages.len() == 1 {
            return self.stages[0].process(input, output);
        }

        let mut total_out = 0_usize;
        let max_chunk = self.buf_a.len().saturating_mul(2);
        let mut offset = 0_usize;

        while offset < input.len() && total_out < output.len() {
            let end = (offset + max_chunk).min(input.len());
            let mut n = self.stages[0].process(&input[offset..end], &mut self.buf_a);
            let last_idx = self.stages.len() - 1;
            let mut src_is_a = true;

            for stage in &mut self.stages[1..last_idx] {
                if n == 0 {
                    break;
                }
                if src_is_a {
                    n = stage.process(&self.buf_a[..n], &mut self.buf_b);
                } else {
                    n = stage.process(&self.buf_b[..n], &mut self.buf_a);
                }
                src_is_a = !src_is_a;
            }

            if n > 0 {
                let wrote = if src_is_a {
                    self.stages[last_idx].process(&self.buf_a[..n], &mut output[total_out..])
                } else {
                    self.stages[last_idx].process(&self.buf_b[..n], &mut output[total_out..])
                };
                total_out += wrote;
            }
            offset = end;
        }

        total_out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn rms(samples: &[Complex32]) -> f32 {
        let sum_sq: f32 = samples.iter().map(Complex32::norm_sqr).sum();
        (sum_sq / (samples.len().max(1) as f32)).sqrt()
    }

    #[test]
    fn half_band_preserves_passband_and_rejects_stopband() {
        let sr = 1000.0_f32;
        let n = 4096;
        let gen = |freq: f32| -> Vec<Complex32> {
            (0..n)
                .map(|i| {
                    let p = TAU * freq * (i as f32) / sr;
                    Complex32::new(p.cos(), p.sin())
                })
                .collect()
        };

        let mut stage = HalfBandStage::new(HalfBandOrder::Sharp31);
        let mut out = vec![Complex32::new(0.0, 0.0); n / 2];

        // Passband tone well below Fs/4 = 250 Hz.
        let pass = gen(50.0);
        let m = stage.process(&pass, &mut out);
        assert_eq!(m, n / 2);
        let pass_gain_db = 20.0 * rms(&out[100..]).log10();
        assert!(
            pass_gain_db.abs() < 0.1,
            "passband gain should be ~0 dB, got {pass_gain_db}"
        );

        // Stopband alias tone above Fs/4 (e.g. 420 Hz).
        stage.reset();
        let stop = gen(420.0);
        let m_stop = stage.process(&stop, &mut out);
        assert_eq!(m_stop, n / 2);
        let stop_gain_db = 20.0 * rms(&out[100..]).max(1.0e-7).log10();
        assert!(
            stop_gain_db < -55.0,
            "stopband rejection should be >55 dB, got {stop_gain_db}"
        );
    }

    #[test]
    fn cascade_decimates_by_sixteen_and_handles_odd_chunks() {
        let mut cascade = HalfBandCascade::new(4, HalfBandOrder::Standard23, 512);
        assert_eq!(cascade.decimation_factor(), 16);

        let n = 2048;
        let sig: Vec<Complex32> = (0..n)
            .map(|i| {
                let p = TAU * 0.01 * (i as f32);
                Complex32::new(p.cos(), p.sin())
            })
            .collect();

        let mut out = vec![Complex32::new(0.0, 0.0); n / 16];
        let mut cursor = 0;
        let mut written = 0;
        let chunk_sizes = [37, 111, 255, 19, 300];
        let mut ci = 0;
        while cursor < sig.len() {
            let step = chunk_sizes[ci % chunk_sizes.len()].min(sig.len() - cursor);
            ci += 1;
            written += cascade.process(&sig[cursor..cursor + step], &mut out[written..]);
            cursor += step;
        }
        assert_eq!(written, n / 16);
        let gain_db = 20.0 * rms(&out[32..]).log10();
        assert!(gain_db.abs() < 0.15, "got {gain_db} dB");
    }

    #[test]
    fn half_band_and_cascade_handle_zero_len_silence_and_high_amplitude() {
        let mut stage = HalfBandStage::new(HalfBandOrder::Fast15);
        let mut empty = [];
        assert_eq!(stage.process(&[], &mut empty), 0);
        let mut out = vec![Complex32::new(0.0, 0.0); 64];
        assert_eq!(stage.process(&[], &mut out), 0);
        assert_eq!(
            stage.process(&[Complex32::new(1.0, 1.0); 10], &mut empty),
            0
        );

        let silence = vec![Complex32::new(0.0, 0.0); 128];
        let n_sil = stage.process(&silence, &mut out);
        assert_eq!(n_sil, 64);
        assert!(out.iter().all(|s| s.re == 0.0 && s.im == 0.0));

        let high: Vec<Complex32> = (0..128)
            .map(|i| {
                let p = TAU * 0.05 * (i as f32);
                Complex32::new(1.0e6 * p.cos(), 1.0e6 * p.sin())
            })
            .collect();
        let n_hi = stage.process(&high, &mut out);
        assert_eq!(n_hi, 64);
        assert!(out.iter().all(|s| s.re.is_finite() && s.im.is_finite()));

        // Zero-stage cascade acts as a direct copy; single-stage delegates cleanly.
        let mut pass_through = HalfBandCascade::new(0, HalfBandOrder::Fast15, 64);
        assert_eq!(pass_through.decimation_factor(), 1);
        assert_eq!(pass_through.process(&[], &mut out), 0);
        let copied = pass_through.process(&high[..32], &mut out);
        assert_eq!(copied, 32);
        assert_eq!(&out[..32], &high[..32]);

        let mut single = HalfBandCascade::new(1, HalfBandOrder::Standard23, 64);
        assert_eq!(single.decimation_factor(), 2);
        assert_eq!(single.process(&high[..64], &mut out), 32);
        assert!(out[..32]
            .iter()
            .all(|s| s.re.is_finite() && s.im.is_finite()));
        single.reset();
        assert_eq!(single.process(&[], &mut out), 0);

        // 1-sample streaming matches bulk processing on both stage and cascade.
        let mut bulk_stage = HalfBandStage::new(HalfBandOrder::Standard23);
        let mut step_stage = HalfBandStage::new(HalfBandOrder::Standard23);
        let mut bulk_out = vec![Complex32::new(0.0, 0.0); 64];
        let mut step_out = vec![Complex32::new(0.0, 0.0); 64];
        assert_eq!(bulk_stage.process(&high[..128], &mut bulk_out), 64);
        let mut w = 0_usize;
        for s in &high[..128] {
            w += step_stage.process(std::slice::from_ref(s), &mut step_out[w..]);
        }
        assert_eq!(w, 64);
        for (a, b) in bulk_out.iter().zip(&step_out) {
            let tol = (a.norm().max(1.0)) * 1.0e-5;
            assert!((a - b).norm() <= tol, "stage mismatch: {a:?} vs {b:?}");
        }

        let mut bulk_casc = HalfBandCascade::new(2, HalfBandOrder::Fast15, 128);
        let mut step_casc = HalfBandCascade::new(2, HalfBandOrder::Fast15, 128);
        let mut bc_out = vec![Complex32::new(0.0, 0.0); 32];
        let mut sc_out = vec![Complex32::new(0.0, 0.0); 32];
        assert_eq!(bulk_casc.process(&high[..128], &mut bc_out), 32);
        let mut wc = 0_usize;
        for s in &high[..128] {
            wc += step_casc.process(std::slice::from_ref(s), &mut sc_out[wc..]);
        }
        assert_eq!(wc, 32);
        for (a, b) in bc_out.iter().zip(&sc_out) {
            let tol = (a.norm().max(1.0)) * 1.0e-5;
            assert!((a - b).norm() <= tol, "cascade mismatch: {a:?} vs {b:?}");
        }
    }

    #[test]
    fn half_band_recovers_from_nan_inf_f32_max_and_subnormals() {
        let mut stage = HalfBandStage::new(HalfBandOrder::Sharp31);
        let mut mixed = vec![Complex32::new(0.5, -0.5); 128];
        mixed[3] = Complex32::new(f32::NAN, 0.0);
        mixed[4] = Complex32::new(f32::INFINITY, f32::NEG_INFINITY);
        mixed[10] = Complex32::new(f32::MAX, -f32::MAX);
        mixed[11] = Complex32::new(f32::MAX, f32::MAX);
        mixed[12] = Complex32::new(-f32::MAX, f32::MAX);
        mixed[20] = Complex32::new(f32::from_bits(1), -f32::MIN_POSITIVE);

        let mut out = vec![Complex32::new(0.0, 0.0); 64];
        let n = stage.process(&mixed, &mut out);
        assert_eq!(n, 64);
        assert!(out.iter().all(|s| s.re.is_finite() && s.im.is_finite()));

        // After delay line flushes, normal steady DC converges back to (0.5, -0.5).
        let clean = vec![Complex32::new(0.5, -0.5); 128];
        let n2 = stage.process(&clean, &mut out);
        assert_eq!(n2, 64);
        assert!(out.iter().all(|s| s.re.is_finite() && s.im.is_finite()));
        assert!((out[63].re - 0.5).abs() < 1.0e-4);
        assert!((out[63].im + 0.5).abs() < 1.0e-4);

        // Cascade with f32::MAX and odd-length chunks stays completely finite.
        let mut cascade = HalfBandCascade::new(3, HalfBandOrder::Standard23, 64);
        let max_in = vec![Complex32::new(f32::MAX, -f32::MAX); 67];
        let mut casc_out = vec![Complex32::new(0.0, 0.0); 16];
        let w = cascade.process(&max_in, &mut casc_out);
        assert!(casc_out[..w]
            .iter()
            .all(|s| s.re.is_finite() && s.im.is_finite()));
    }
}
