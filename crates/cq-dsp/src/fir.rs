//! Streaming windowed-sinc FIR filters: complex channel selection and real audio decimation.
//!
//! All buffers are allocated in the constructors; `process` never allocates.

use std::f64::consts::PI;

use num_complex::Complex32;

/// Input samples handled per internal pass (bounds the pre-allocated delay line).
const CHUNK: usize = 1024;

/// Kaiser shape parameter giving roughly 70 dB of stopband attenuation.
const KAISER_BETA: f64 = 6.76;

fn bessel_i0(x: f64) -> f64 {
    let q = (x * 0.5) * (x * 0.5);
    let mut term = 1.0_f64;
    let mut sum = 1.0_f64;
    for k in 1..40 {
        term *= q / f64::from(k * k);
        sum += term;
    }
    sum
}

/// Odd tap count needed for ~70 dB rejection over `transition_hz`, clamped to `max_taps`.
pub fn fir_tap_count(transition_hz: f64, sample_rate_hz: f64, max_taps: usize) -> usize {
    let ratio = 4.4 * sample_rate_hz / transition_hz.max(1.0);
    let n = if ratio.is_finite() {
        ratio.ceil().clamp(7.0, max_taps.max(7) as f64) as usize
    } else {
        7
    };
    n | 1
}

/// Design a unity-DC-gain low-pass whose -6 dB point sits at `cutoff_hz`.
fn design_low_pass(cutoff_hz: f64, sample_rate_hz: f64, taps: usize) -> Vec<f64> {
    let n = taps.max(3) | 1;
    let mid = (n / 2) as f64;
    let fc = (cutoff_hz / sample_rate_hz).clamp(1.0e-6, 0.5);
    let i0_beta = bessel_i0(KAISER_BETA);
    let mut h: Vec<f64> = (0..n)
        .map(|i| {
            let t = i as f64 - mid;
            let sinc = if t == 0.0 {
                2.0 * fc
            } else {
                (2.0 * PI * fc * t).sin() / (PI * t)
            };
            let r = t / mid;
            sinc * bessel_i0(KAISER_BETA * (1.0 - r * r).max(0.0).sqrt()) / i0_beta
        })
        .collect();
    let sum: f64 = h.iter().sum();
    if sum.abs() > 1.0e-12 {
        for v in &mut h {
            *v /= sum;
        }
    }
    h
}

/// Dot product with eight independent accumulators so the compiler can vectorize it.
#[inline]
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut acc = [0.0_f32; 8];
    let (ac, bc) = (a.chunks_exact(8), b.chunks_exact(8));
    let tail: f32 = ac
        .remainder()
        .iter()
        .zip(bc.remainder())
        .map(|(x, y)| x * y)
        .sum();
    for (x, y) in ac.zip(bc) {
        for i in 0..8 {
            acc[i] += x[i] * y[i];
        }
    }
    acc.iter().sum::<f32>() + tail
}

#[inline]
fn finite(x: f32) -> f32 {
    if x.is_finite() {
        x
    } else {
        0.0
    }
}

/// Complex channel filter passing `low_hz..high_hz` relative to baseband DC.
///
/// The passband may be asymmetric, so it also performs sideband selection for SSB.
#[derive(Debug, Clone)]
pub struct ChannelFilter {
    taps_re: Vec<f32>,
    /// Empty when the passband is symmetric around DC (real-valued taps).
    taps_im: Vec<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
}

impl ChannelFilter {
    /// Build a band-pass with -6 dB edges at `low_hz` and `high_hz`.
    pub fn new(
        low_hz: f64,
        high_hz: f64,
        transition_hz: f64,
        sample_rate_hz: f64,
        max_taps: usize,
    ) -> Self {
        let half_width = ((high_hz - low_hz) * 0.5).max(1.0);
        let center = (high_hz + low_hz) * 0.5;
        let n = fir_tap_count(transition_hz, sample_rate_hz, max_taps);
        let proto = design_low_pass(half_width, sample_rate_hz, n);
        let mid = (n / 2) as f64;
        let symmetric = center.abs() < 1.0e-6;
        let mut taps_re = Vec::with_capacity(n);
        let mut taps_im = Vec::with_capacity(if symmetric { 0 } else { n });
        // Taps are stored time-reversed so filtering is a plain forward dot product.
        for (i, h) in proto.iter().enumerate().rev() {
            let phase = 2.0 * PI * center / sample_rate_hz * (i as f64 - mid);
            taps_re.push((h * phase.cos()) as f32);
            if !symmetric {
                taps_im.push((h * phase.sin()) as f32);
            }
        }
        Self {
            taps_re,
            taps_im,
            re: vec![0.0; n - 1 + CHUNK],
            im: vec![0.0; n - 1 + CHUNK],
        }
    }

    pub fn taps(&self) -> usize {
        self.taps_re.len()
    }

    pub fn reset(&mut self) {
        self.re.fill(0.0);
        self.im.fill(0.0);
    }

    /// Filter `samples` in place (zero allocations).
    pub fn process_in_place(&mut self, samples: &mut [Complex32]) {
        let n = self.taps_re.len();
        let hist = n - 1;
        for chunk in samples.chunks_mut(CHUNK) {
            for (i, s) in chunk.iter().enumerate() {
                self.re[hist + i] = finite(s.re);
                self.im[hist + i] = finite(s.im);
            }
            for (i, s) in chunk.iter_mut().enumerate() {
                let (wr, wi) = (&self.re[i..i + n], &self.im[i..i + n]);
                let rr = dot(wr, &self.taps_re);
                let ir = dot(wi, &self.taps_re);
                *s = if self.taps_im.is_empty() {
                    Complex32::new(rr, ir)
                } else {
                    Complex32::new(rr - dot(wi, &self.taps_im), ir + dot(wr, &self.taps_im))
                };
            }
            let len = chunk.len();
            self.re.copy_within(len..len + hist, 0);
            self.im.copy_within(len..len + hist, 0);
        }
    }
}

/// Real low-pass FIR that keeps one output out of every `decimation` inputs.
#[derive(Debug, Clone)]
pub struct AudioDecimator {
    taps: Vec<f32>,
    buf: Vec<f32>,
    decimation: usize,
    /// Input samples to skip before the next output.
    skip: usize,
}

impl AudioDecimator {
    pub fn new(cutoff_hz: f64, transition_hz: f64, sample_rate_hz: f64, decimation: usize) -> Self {
        let n = fir_tap_count(transition_hz, sample_rate_hz, 511);
        let taps = design_low_pass(cutoff_hz, sample_rate_hz, n)
            .into_iter()
            .map(|v| v as f32)
            .collect();
        Self {
            taps,
            buf: vec![0.0; n - 1 + CHUNK],
            decimation: decimation.max(1),
            skip: 0,
        }
    }

    pub fn reset(&mut self) {
        self.buf.fill(0.0);
        self.skip = 0;
    }

    /// Filter and decimate, returning the number of samples written. `output` must hold at
    /// least `input.len().div_ceil(decimation)` samples; anything beyond its end is discarded.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) -> usize {
        let n = self.taps.len();
        let hist = n - 1;
        let mut written = 0;
        for chunk in input.chunks(CHUNK) {
            for (dst, &x) in self.buf[hist..].iter_mut().zip(chunk) {
                *dst = finite(x);
            }
            let mut i = self.skip;
            while i < chunk.len() {
                if let Some(out) = output.get_mut(written) {
                    *out = dot(&self.buf[i..i + n], &self.taps);
                    written += 1;
                }
                i += self.decimation;
            }
            self.skip = i - chunk.len();
            self.buf.copy_within(chunk.len()..chunk.len() + hist, 0);
        }
        written
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f64, fs: f64, n: usize) -> Vec<Complex32> {
        (0..n)
            .map(|i| {
                let p = 2.0 * PI * freq * i as f64 / fs;
                Complex32::new(p.cos() as f32, p.sin() as f32)
            })
            .collect()
    }

    fn gain_db(f: &mut ChannelFilter, freq: f64, fs: f64) -> f32 {
        f.reset();
        let mut x = tone(freq, fs, 4096);
        f.process_in_place(&mut x);
        crate::mean_power_dbfs(&x[2048..])
    }

    #[test]
    fn symmetric_channel_filter_passes_band_and_rejects_neighbours() {
        let mut f = ChannelFilter::new(-6_250.0, 6_250.0, 2_500.0, 64_000.0, 511);
        assert!(gain_db(&mut f, 0.0, 64_000.0).abs() < 0.1);
        assert!(gain_db(&mut f, 4_000.0, 64_000.0).abs() < 0.2);
        assert!((gain_db(&mut f, 6_250.0, 64_000.0) + 6.0).abs() < 0.5);
        assert!(gain_db(&mut f, 12_500.0, 64_000.0) < -65.0);
        assert!(gain_db(&mut f, -12_500.0, 64_000.0) < -65.0);
    }

    #[test]
    fn one_sided_channel_filter_selects_a_sideband() {
        let mut usb = ChannelFilter::new(100.0, 2_700.0, 540.0, 32_000.0, 511);
        assert!(gain_db(&mut usb, 1_000.0, 32_000.0).abs() < 0.2);
        assert!(gain_db(&mut usb, -1_000.0, 32_000.0) < -65.0);
        assert!(gain_db(&mut usb, -300.0, 32_000.0) < -50.0);
    }

    #[test]
    fn filtering_is_independent_of_block_boundaries() {
        let src = tone(1_234.0, 64_000.0, 3_000);
        let mut whole = src.clone();
        ChannelFilter::new(-6_250.0, 6_250.0, 2_500.0, 64_000.0, 511).process_in_place(&mut whole);
        let mut split = src;
        let mut f = ChannelFilter::new(-6_250.0, 6_250.0, 2_500.0, 64_000.0, 511);
        for part in split.chunks_mut(137) {
            f.process_in_place(part);
        }
        for (a, b) in whole.iter().zip(&split) {
            assert!((a - b).norm() < 1.0e-6);
        }
    }

    #[test]
    fn audio_decimator_keeps_phase_across_blocks_and_rejects_the_pilot() {
        let fs = 256_000.0;
        let run = |freq: f64, step: usize| {
            let x: Vec<f32> = (0..25_600)
                .map(|i| (2.0 * PI * freq * f64::from(i) / fs).sin() as f32)
                .collect();
            let mut d = AudioDecimator::new(17_000.0, 3_800.0, fs, 2);
            let mut out = Vec::new();
            for part in x.chunks(step) {
                let mut y = vec![0.0; part.len().div_ceil(2)];
                let n = d.process(part, &mut y);
                out.extend_from_slice(&y[..n]);
            }
            out
        };
        let a = run(1_000.0, 25_600);
        let b = run(1_000.0, 333);
        assert_eq!(a.len(), 12_800);
        assert_eq!(a, b);
        let peak = |v: &[f32]| v[2_000..].iter().fold(0.0_f32, |m, x| m.max(x.abs()));
        assert!((peak(&a) - 1.0).abs() < 0.01);
        assert!(peak(&run(19_000.0, 4_096)) < 0.002);
    }
}
