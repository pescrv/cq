//! Pure-Rust zero-unsafe complex FFT supporting powers of two and `{2, 3, 5}`-smooth lengths.
//!
//! Used by `cw` (`N = 256`), `ft4` (`N = 1152`), and `ft8` (`N = 3840`) without external FFT deps.

use std::f32::consts::TAU;

/// Simple `Copy` complex sample to keep `cq-decoders` dependency-free.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct C32 {
    pub re: f32,
    pub im: f32,
}

impl C32 {
    #[inline]
    pub const fn new(re: f32, im: f32) -> Self {
        Self { re, im }
    }

    #[inline]
    pub fn mag(self) -> f32 {
        self.re.hypot(self.im)
    }

    #[inline]
    pub fn mag_sq(self) -> f32 {
        self.re.mul_add(self.re, self.im * self.im)
    }

    #[inline]
    fn add(self, rhs: Self) -> Self {
        Self::new(self.re + rhs.re, self.im + rhs.im)
    }

    #[inline]
    fn sub(self, rhs: Self) -> Self {
        Self::new(self.re - rhs.re, self.im - rhs.im)
    }

    #[inline]
    fn mul(self, rhs: Self) -> Self {
        Self::new(
            self.re.mul_add(rhs.re, -self.im * rhs.im),
            self.re.mul_add(rhs.im, self.im * rhs.re),
        )
    }
}

/// Reusable forward complex FFT plan for `{2, 3, 5}`-smooth transform sizes.
#[derive(Debug, Clone)]
pub struct FftPlan {
    n: usize,
    factors: Vec<usize>,
    twiddles: Vec<C32>,
    scratch: Vec<C32>,
}

impl FftPlan {
    /// Creates a forward DFT plan for `n`.
    ///
    /// Panics if `n == 0` or if `n` contains prime factors outside `{2, 3, 5}`.
    pub fn new(n: usize) -> Self {
        assert!(n > 0, "FFT size must be > 0");
        let mut factors = Vec::new();
        let mut rem = n;
        for &p in &[2usize, 3, 5] {
            while rem % p == 0 {
                factors.push(p);
                rem /= p;
            }
        }
        assert_eq!(rem, 1, "FFT size {n} must be 2/3/5-smooth");

        let twiddles = (0..n)
            .map(|k| {
                let ang = -TAU * (k as f32) / (n as f32);
                let (s, c) = ang.sin_cos();
                C32::new(c, s)
            })
            .collect();

        Self {
            n,
            factors,
            twiddles,
            scratch: vec![C32::default(); n],
        }
    }

    pub const fn len(&self) -> usize {
        self.n
    }

    pub const fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// Computes the forward unnormalized DFT of `buf` in place.
    pub fn fft_in_place(&mut self, buf: &mut [C32]) {
        assert_eq!(buf.len(), self.n, "FFT buffer length mismatch");
        if self.n == 1 {
            return;
        }
        self.stockham(buf);
    }

    fn stockham(&mut self, buf: &mut [C32]) {
        let n = self.n;
        let mut in_buf = buf;
        let mut out_buf = self.scratch.as_mut_slice();
        let mut swapped = false;

        let mut stride = n;
        let mut sub_n = 1usize;

        for &radix in &self.factors {
            stride /= radix;
            let step = n / (radix * sub_n);
            match radix {
                2 => butterfly2(in_buf, out_buf, sub_n, stride, step, &self.twiddles),
                3 => butterfly3(in_buf, out_buf, sub_n, stride, step, &self.twiddles),
                5 => butterfly5(in_buf, out_buf, sub_n, stride, step, &self.twiddles),
                _ => unreachable!("only factors 2, 3, 5 are pushed"),
            }
            sub_n *= radix;
            std::mem::swap(&mut in_buf, &mut out_buf);
            swapped = !swapped;
        }

        if swapped {
            // `in_buf` currently holds the final result inside `self.scratch`,
            // while `out_buf` is the caller's original `buf`.
            out_buf.copy_from_slice(in_buf);
        }
    }
}

fn butterfly2(
    src: &[C32],
    dst: &mut [C32],
    sub_n: usize,
    stride: usize,
    step: usize,
    twiddles: &[C32],
) {
    let tw_half = sub_n;
    for k in 0..sub_n {
        let w = twiddles[k * step];
        let src_off = k * 2 * stride;
        let dst0 = k * stride;
        let dst1 = (k + tw_half) * stride;
        for s in 0..stride {
            let a = src[src_off + s];
            let b = src[src_off + stride + s].mul(w);
            dst[dst0 + s] = a.add(b);
            dst[dst1 + s] = a.sub(b);
        }
    }
}

fn butterfly3(
    src: &[C32],
    dst: &mut [C32],
    sub_n: usize,
    stride: usize,
    step: usize,
    twiddles: &[C32],
) {
    // e^(-j 2pi/3) = -0.5 - j sqrt(3)/2
    const C3_RE: f32 = -0.5;
    const C3_IM: f32 = -0.866_025_4;

    for k in 0..sub_n {
        let w1 = twiddles[k * step];
        let w2 = w1.mul(w1);
        let src_off = k * 3 * stride;
        let dst0 = k * stride;
        let dst1 = (k + sub_n) * stride;
        let dst2 = (k + 2 * sub_n) * stride;
        for s in 0..stride {
            let x0 = src[src_off + s];
            let x1 = src[src_off + stride + s].mul(w1);
            let x2 = src[src_off + 2 * stride + s].mul(w2);

            let t1 = x1.add(x2);
            let t2 = C3_RE * t1.re;
            let t3 = C3_RE * t1.im;
            let m1_re = C3_IM * (x1.re - x2.re);
            let m1_im = C3_IM * (x1.im - x2.im);

            dst[dst0 + s] = x0.add(t1);
            let r_re = x0.re + t2;
            let r_im = x0.im + t3;
            dst[dst1 + s] = C32::new(r_re - m1_im, r_im + m1_re);
            dst[dst2 + s] = C32::new(r_re + m1_im, r_im - m1_re);
        }
    }
}

fn butterfly5(
    src: &[C32],
    dst: &mut [C32],
    sub_n: usize,
    stride: usize,
    step: usize,
    twiddles: &[C32],
) {
    // Standard Winograd/Cooley-Tukey radix-5 constants (forward DFT sign)
    const C1: f32 = 0.309_017; // cos(2pi/5)
    const S1: f32 = -0.951_056_5; // -sin(2pi/5)
    const C2: f32 = -0.809_017; // cos(4pi/5)
    const S2: f32 = -0.587_785_24; // -sin(4pi/5)

    for k in 0..sub_n {
        let w1 = twiddles[k * step];
        let w2 = w1.mul(w1);
        let w3 = w2.mul(w1);
        let w4 = w2.mul(w2);
        let src_off = k * 5 * stride;
        for s in 0..stride {
            let x0 = src[src_off + s];
            let x1 = src[src_off + stride + s].mul(w1);
            let x2 = src[src_off + 2 * stride + s].mul(w2);
            let x3 = src[src_off + 3 * stride + s].mul(w3);
            let x4 = src[src_off + 4 * stride + s].mul(w4);

            let a1 = x1.add(x4);
            let a2 = x2.add(x3);
            let b1 = x1.sub(x4);
            let b2 = x2.sub(x3);

            let d0 = x0.add(a1).add(a2);
            let t1 = C32::new(
                x0.re + C1 * a1.re + C2 * a2.re,
                x0.im + C1 * a1.im + C2 * a2.im,
            );
            let t2 = C32::new(
                x0.re + C2 * a1.re + C1 * a2.re,
                x0.im + C2 * a1.im + C1 * a2.im,
            );
            let u1 = C32::new(-(S1 * b1.im + S2 * b2.im), S1 * b1.re + S2 * b2.re);
            let u2 = C32::new(-(S2 * b1.im - S1 * b2.im), S2 * b1.re - S1 * b2.re);

            dst[k * stride + s] = d0;
            dst[(k + sub_n) * stride + s] = t1.add(u1);
            dst[(k + 2 * sub_n) * stride + s] = t2.add(u2);
            dst[(k + 3 * sub_n) * stride + s] = t2.sub(u2);
            dst[(k + 4 * sub_n) * stride + s] = t1.sub(u1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn naive_dft(input: &[C32]) -> Vec<C32> {
        let n = input.len();
        (0..n)
            .map(|k| {
                let mut re = 0.0_f64;
                let mut im = 0.0_f64;
                for (j, &x) in input.iter().enumerate() {
                    let ang = -std::f64::consts::TAU * ((k * j) as f64) / (n as f64);
                    let (s, c) = ang.sin_cos();
                    let xr = f64::from(x.re);
                    let xi = f64::from(x.im);
                    re += xr * c - xi * s;
                    im += xr * s + xi * c;
                }
                C32::new(re as f32, im as f32)
            })
            .collect()
    }

    #[test]
    fn mixed_radix_fft_matches_naive_dft() {
        for &n in &[15usize, 30, 60, 256, 1152] {
            let mut buf: Vec<C32> = (0..n)
                .map(|i| {
                    let t = i as f32 * 0.137;
                    C32::new(t.sin() + 0.3 * (3.1 * t).cos(), 0.5 * (1.7 * t).sin())
                })
                .collect();
            let expected = naive_dft(&buf);
            let mut plan = FftPlan::new(n);
            plan.fft_in_place(&mut buf);
            let max_err = buf
                .iter()
                .zip(expected.iter())
                .map(|(a, b)| (a.re - b.re).hypot(a.im - b.im))
                .fold(0.0f32, f32::max);
            let max_mag = expected.iter().map(|b| b.mag()).fold(1.0f32, f32::max);
            assert!(
                max_err / max_mag < 1e-4,
                "FFT size {n} max_err={max_err} max_mag={max_mag}"
            );
        }
    }
}
