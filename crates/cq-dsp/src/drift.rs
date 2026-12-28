//! Weak-carrier search: long incoherent spectrum averaging along linear drift paths.
//!
//! The signal is cut into non-overlapping frames, so that they stay statistically independent.
//! Each is transformed with two-fold zero padding and a window that is flat but for its tapered
//! ends: nearly as sensitive as no window, without the far-reaching leakage that would let a
//! strong signal outside the span show up inside it. For every drift rate the frame powers are summed along the
//! path the carrier would follow. In noise of unit mean power such a sum over `n` frames is
//! `Gamma(n, 1)` distributed, which gives the probability that noise alone reaches it. That
//! probability is multiplied by the number of (frequency, drift) cells searched (union bound:
//! correlated cells only make it pessimistic).

use std::sync::Arc;

use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

/// Zero-padding factor of the frame transform.
const PAD: usize = 2;
/// Part of the window that is tapered, half at each end.
const TAPER: f64 = 0.1;
/// Shortest frame.
const MIN_FRAME: usize = 1024;
/// Longest frame (about 0.5 Hz at 2.048 MSPS).
const MAX_FRAME: usize = 1 << 22;
/// Bins a carrier at the drift limit may cross within one frame. More and its power is spread
/// by more than the detection limit allows for.
const MAX_SMEAR_BINS: f64 = 1.1;
/// Fewest frames worth averaging.
const MIN_FRAMES: usize = 4;
/// Bins kept to estimate the noise from, when the searched span is narrower.
const MIN_REFERENCE_BINS: usize = 4096;
/// Width of the steps of the noise floor estimate, and its reach to either side of a step.
const FLOOR_STEP: usize = 128;
const FLOOR_REACH: usize = 512;
/// Bins to either side of the centre frequency that are ignored (receiver DC spike).
const DC_GUARD_BINS: usize = 2 * PAD;
/// Frame powers kept at most (256 MiB).
const MAX_STORED: usize = 64 * 1024 * 1024;
/// Additions the search may take at most.
const MAX_WORK: f64 = 1.0e11;
/// Loss allowed in the detection limit for a carrier between bins and between drift steps.
const LIMIT_ALLOWANCE_DB: f64 = 1.0;
/// Detection probability the detection limit refers to.
pub const LIMIT_DETECTION_PROBABILITY: f64 = 0.9;

/// What to search.
#[derive(Debug, Clone, Copy)]
pub struct DriftSearchConfig {
    pub sample_rate_hz: f64,
    /// Wanted bin width, met or exceeded with a power-of-two frame. `None` picks the wider of
    /// 1 Hz and the square root of the drift limit, the bin a carrier stays in for one frame.
    pub bin_hz: Option<f64>,
    /// Centre of the searched span, as an offset from the centre frequency of the samples.
    pub span_center_hz: f64,
    /// Width of the searched span. A carrier has to stay inside it for the whole capture.
    pub span_hz: f64,
    /// Largest drift rate searched, in either direction. Zero is plain averaging.
    pub max_drift_hz_per_s: f64,
    /// False-alarm probability of the whole search at which a carrier counts as found.
    pub false_alarm_probability: f64,
}

/// Result of a search. The frequency, drift and level are those of the strongest cell,
/// whether or not it is above the threshold.
#[derive(Debug, Clone, PartialEq)]
pub struct DriftReport {
    pub found: bool,
    /// Probability that noise alone gives a cell this strong anywhere in the search.
    pub false_alarm_probability: f64,
    /// Offset of the carrier from the centre frequency at the first sample.
    pub offset_hz: f64,
    pub drift_hz_per_s: f64,
    /// Power above the noise, over the noise power in [`Self::noise_bandwidth_hz`]. `None` if the cell is
    /// not above the noise.
    pub snr_db: Option<f64>,
    /// The same as a carrier to noise density ratio.
    pub cn0_db_hz: Option<f64>,
    /// A steady carrier of this strength would have been found with probability
    /// [`LIMIT_DETECTION_PROBABILITY`].
    pub limit_cn0_db_hz: f64,
    /// Resolution: the sample rate over the frame length.
    pub bin_hz: f64,
    /// Noise bandwidth of a bin, a little more than [`Self::bin_hz`] because of the window.
    pub noise_bandwidth_hz: f64,
    pub frames: usize,
    /// Signal time used: whole frames only.
    pub duration_s: f64,
    /// Frequency and drift combinations searched.
    pub cells: u64,
    pub drift_steps: usize,
}

/// Collects frames and searches them.
pub struct DriftSearch {
    config: DriftSearchConfig,
    frame_len: usize,
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    work: Vec<Complex32>,
    scratch: Vec<Complex32>,
    pending: Vec<Complex32>,
    /// First stored transform bin, counted from the centre frequency.
    first_bin: i64,
    /// Stored bins per frame.
    width: usize,
    /// Searched part of the stored bins.
    span: std::ops::Range<usize>,
    rows: Vec<f32>,
}

fn frame_len_for(sample_rate_hz: f64, bin_hz: f64) -> usize {
    // The 1.05 keeps, say, 0.977 Hz at 2.048 MSPS when 1 Hz is asked for.
    let exponent = (1.05 * sample_rate_hz / bin_hz)
        .log2()
        .floor()
        .clamp(0.0, 30.0);
    (1usize << exponent as u32).clamp(MIN_FRAME, MAX_FRAME)
}

impl DriftSearch {
    pub fn new(config: DriftSearchConfig) -> Result<Self, String> {
        let fs = config.sample_rate_hz;
        if !(fs.is_finite() && fs > 0.0) {
            return Err("the sample rate must be greater than 0".to_string());
        }
        let drift = config.max_drift_hz_per_s;
        if !(drift.is_finite() && drift >= 0.0) {
            return Err("the drift limit must be 0 or more".to_string());
        }
        let pfa = config.false_alarm_probability;
        if !(pfa > 0.0 && pfa <= 0.5) {
            return Err("the false-alarm probability must be in (0, 0.5]".to_string());
        }
        if config.bin_hz.is_some_and(|b| !(b.is_finite() && b > 0.0)) {
            return Err("the bin width must be greater than 0".to_string());
        }
        let frame_len = frame_len_for(fs, config.bin_hz.unwrap_or_else(|| drift.sqrt().max(1.0)));
        let resolution = fs / frame_len as f64;
        if drift > MAX_SMEAR_BINS * resolution * resolution {
            return Err(format!(
                "a carrier drifting {drift} Hz/s leaves a {resolution:.2} Hz bin within one frame: widen the bins or lower the drift limit"
            ));
        }
        let fft_len = frame_len * PAD;
        let bin = fs / fft_len as f64;

        let (center, span_hz) = (config.span_center_hz, config.span_hz);
        if !(center.is_finite() && span_hz.is_finite() && span_hz > 0.0) {
            return Err("the span must be greater than 0".to_string());
        }
        let lo = ((center - span_hz / 2.0) / bin).ceil() as i64;
        let hi = ((center + span_hz / 2.0) / bin).floor() as i64;
        let nyquist = fft_len as i64 / 2;
        if lo < -nyquist || hi >= nyquist {
            return Err(format!(
                "the span reaches outside the sampled band (±{:.0} Hz from the centre)",
                fs / 2.0
            ));
        }
        if hi - lo < 8 {
            return Err("the span is narrower than a few bins".to_string());
        }
        let searched = (hi - lo + 1) as usize;
        let width = searched.max(MIN_REFERENCE_BINS.min(fft_len));
        let first_bin =
            (lo - ((width - searched) / 2) as i64).clamp(-nyquist, nyquist - width as i64);
        let span_start = (lo - first_bin) as usize;

        let fft = FftPlanner::new().plan_fft_forward(fft_len);
        let scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
        Ok(Self {
            config,
            frame_len,
            fft,
            window: window(frame_len),
            work: vec![Complex32::default(); fft_len],
            scratch,
            pending: Vec::with_capacity(frame_len),
            first_bin,
            width,
            span: span_start..span_start + searched,
            rows: Vec::new(),
        })
    }

    /// Signal time in one frame.
    fn frame_time(&self) -> f64 {
        self.frame_len as f64 / self.config.sample_rate_hz
    }

    /// Drift steps to either side of zero for a capture of `frames`, and the time from the first
    /// to the last of them.
    fn drift_grid(&self, frames: usize) -> (i64, f64) {
        // One step moves the end of a path by one unpadded bin.
        let step = 1.0 / (self.frame_time() * (frames - 1) as f64 * self.frame_time());
        ((self.config.max_drift_hz_per_s / step).ceil() as i64, step)
    }

    /// Whether `frames` frames can be searched.
    fn check(&self, frames: usize) -> Result<(), String> {
        if frames < MIN_FRAMES {
            return Err(format!(
                "{MIN_FRAMES} frames of {:.2} s are needed, got {frames}: record longer or use wider bins",
                self.frame_time()
            ));
        }
        if frames.saturating_mul(self.width) > MAX_STORED {
            return Err("too much to keep in memory: narrow the span or shorten it".to_string());
        }
        let (half_steps, _) = self.drift_grid(frames);
        if (2 * half_steps + 1) as f64 * self.span.len() as f64 * frames as f64 > MAX_WORK {
            return Err(
                "too many combinations: narrow the span, lower the drift limit or shorten it"
                    .to_string(),
            );
        }
        Ok(())
    }

    /// Refuses, before anything is captured, a capture length that could not be searched.
    pub fn check_duration(&self, seconds: f64) -> Result<(), String> {
        self.check((seconds / self.frame_time()) as usize)
    }

    pub fn push(&mut self, mut samples: &[Complex32]) -> Result<(), String> {
        while !samples.is_empty() {
            let take = (self.frame_len - self.pending.len()).min(samples.len());
            self.pending.extend_from_slice(&samples[..take]);
            samples = &samples[take..];
            if self.pending.len() == self.frame_len {
                self.frame()?;
                self.pending.clear();
            }
        }
        Ok(())
    }

    fn frame(&mut self) -> Result<(), String> {
        if self.rows.len() + self.width > MAX_STORED {
            return Err("too much to keep in memory: narrow the span or shorten it".to_string());
        }
        for s in &mut self.pending {
            if !(s.re.is_finite() && s.im.is_finite()) {
                *s = Complex32::default();
            }
        }
        let weights: f32 = self.window.iter().sum();
        let dc = self
            .pending
            .iter()
            .zip(&self.window)
            .map(|(s, w)| s * w)
            .sum::<Complex32>()
            / weights;
        for ((out, s), w) in self.work.iter_mut().zip(&self.pending).zip(&self.window) {
            *out = (s - dc) * w;
        }
        self.work[self.frame_len..].fill(Complex32::default());
        self.fft
            .process_with_scratch(&mut self.work, &mut self.scratch);

        let fft_len = self.work.len() as i64;
        let start = self.rows.len();
        self.rows.extend((0..self.width).map(|i| {
            let bin = (self.first_bin + i as i64).rem_euclid(fft_len) as usize;
            self.work[bin].norm_sqr()
        }));
        // Level the frame to its own median, so that gain changes and clicks do not count.
        let level = median(&mut self.rows[start..].to_vec());
        if !(level.is_finite() && level > 0.0) {
            return Err("the samples hold no noise to measure against (all zero?)".to_string());
        }
        for p in &mut self.rows[start..] {
            *p /= level;
        }
        Ok(())
    }

    /// Divides every bin by the noise floor around it, so that noise has unit mean power.
    fn flatten(&mut self, frames: usize) {
        let width = self.width;
        let mut mean = vec![0.0_f32; width];
        for row in self.rows.chunks_exact(width) {
            for (m, p) in mean.iter_mut().zip(row) {
                *m += p;
            }
        }
        // The median of an average of `frames` noise powers lies below its mean.
        let median_of_mean = (tail_quantile(frames, 0.5) / frames as f64) as f32;
        let mut floor = vec![0.0_f32; width];
        for (step, chunk) in floor.chunks_mut(FLOOR_STEP).enumerate() {
            let at = step * FLOOR_STEP;
            let lo = at.saturating_sub(FLOOR_REACH);
            let hi = (at + FLOOR_STEP + FLOOR_REACH).min(width);
            let level = median(&mut mean[lo..hi].to_vec()) / frames as f32 / median_of_mean;
            chunk.fill(level.max(f32::MIN_POSITIVE));
        }
        let dc = -self.first_bin;
        for row in self.rows.chunks_exact_mut(width) {
            for (i, (p, f)) in row.iter_mut().zip(&floor).enumerate() {
                // The ignored bins count as plain noise: they neither add to nor spoil a path.
                *p = if (i as i64 - dc).unsigned_abs() <= DC_GUARD_BINS as u64 {
                    1.0
                } else {
                    *p / f
                };
            }
        }
    }

    pub fn finish(mut self) -> Result<DriftReport, String> {
        let frames = self.rows.len() / self.width;
        self.check(frames)?;
        let frame_time = self.frame_time();
        let bin = self.config.sample_rate_hz / (self.frame_len * PAD) as f64;
        let bin_hz = bin * PAD as f64;
        let power: f64 = self.window.iter().map(|&w| f64::from(w).powi(2)).sum();
        let gain: f64 = self.window.iter().map(|&w| f64::from(w)).sum();
        let noise_bandwidth_hz = self.config.sample_rate_hz * power / (gain * gain);
        let (half_steps, step) = self.drift_grid(frames);
        let span_len = self.span.len();
        self.flatten(frames);

        let mut sum = vec![0.0_f32; span_len];
        let mut shifts = vec![0_i64; frames];
        let mut best = (f32::NEG_INFINITY, 0_usize, 0.0_f64);
        let mut cells = 0_u64;
        let mut drift_steps = 0;
        for j in -half_steps..=half_steps {
            let drift = j as f64 * step;
            for (k, shift) in shifts.iter_mut().enumerate() {
                *shift = (drift * k as f64 * frame_time / bin).round() as i64;
            }
            // Only paths that stay inside the span.
            let end = shifts[frames - 1];
            let first = (-end).max(0) as usize;
            let last = span_len as i64 - end.max(0);
            if last <= first as i64 {
                continue;
            }
            let len = last as usize - first;
            let sum = &mut sum[..len];
            sum.fill(0.0);
            for (row, &shift) in self.rows.chunks_exact(self.width).zip(&shifts) {
                let from = ((self.span.start + first) as i64 + shift) as usize;
                for (s, p) in sum.iter_mut().zip(&row[from..from + len]) {
                    *s += p;
                }
            }
            cells += len as u64;
            drift_steps += 1;
            for (i, &s) in sum.iter().enumerate() {
                if s > best.0 {
                    best = (s, first + i, drift);
                }
            }
        }

        let (total, index, drift) = best;
        let total = f64::from(total);
        let ln_pfa = (cells as f64).ln() + ln_noise_tail(frames, total);
        let pfa = ln_pfa.min(0.0).exp().max(f64::MIN_POSITIVE);
        let excess = total / frames as f64 - 1.0;
        let snr_db = (excess > 0.0).then(|| 10.0 * excess.log10());
        let mid_offset = (self.first_bin + (self.span.start + index) as i64) as f64 * bin;
        let threshold = tail_quantile(
            frames,
            self.config.false_alarm_probability / cells.max(1) as f64,
        );
        let limit_snr = required_snr(frames, threshold, LIMIT_DETECTION_PROBABILITY);
        Ok(DriftReport {
            found: pfa <= self.config.false_alarm_probability,
            false_alarm_probability: pfa,
            // Bins describe the middle of each frame; report the first sample.
            offset_hz: mid_offset - drift * frame_time / 2.0,
            drift_hz_per_s: drift,
            snr_db,
            cn0_db_hz: snr_db.map(|s| s + 10.0 * noise_bandwidth_hz.log10()),
            limit_cn0_db_hz: 10.0 * (limit_snr * noise_bandwidth_hz).log10() + LIMIT_ALLOWANCE_DB,
            bin_hz,
            noise_bandwidth_hz,
            frames,
            duration_s: frames as f64 * frame_time,
            cells,
            drift_steps,
        })
    }
}

/// Flat, with raised-cosine ends.
fn window(len: usize) -> Vec<f32> {
    let ramp = TAPER / 2.0 * len as f64;
    (0..len)
        .map(|i| {
            let edge = (i as f64 + 0.5).min(len as f64 - i as f64 - 0.5);
            let phase = std::f64::consts::PI * (edge / ramp).min(1.0);
            (0.5 - 0.5 * phase.cos()) as f32
        })
        .collect()
}

fn median(values: &mut [f32]) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let mid = values.len() / 2;
    *values.select_nth_unstable_by(mid, f32::total_cmp).1
}

/// `ln(n!)`.
fn ln_factorial(n: usize) -> f64 {
    if n < 32 {
        return (2..=n).map(|i| (i as f64).ln()).sum();
    }
    let x = n as f64 + 1.0;
    (x - 0.5) * x.ln() - x + 0.5 * std::f64::consts::TAU.ln() + 1.0 / (12.0 * x)
        - 1.0 / (360.0 * x * x * x)
}

/// Natural logarithm of the probability that the sum of `n` unit-mean noise powers exceeds `x`,
/// the regularised upper incomplete gamma function `Q(n, x)`.
pub fn ln_noise_tail(n: usize, x: f64) -> f64 {
    if n == 0 || x <= 0.0 {
        return 0.0;
    }
    if x > n as f64 {
        // Q = e^-x * sum of x^i / i! below n, largest term first.
        let (mut term, mut sum) = (1.0_f64, 1.0_f64);
        for i in (1..n).rev() {
            term *= i as f64 / x;
            sum += term;
            if term < sum * 1e-17 {
                break;
            }
        }
        -x + (n - 1) as f64 * x.ln() - ln_factorial(n - 1) + sum.ln()
    } else {
        // 1 - Q = e^-x * sum of x^i / i! from n upwards.
        let (mut term, mut sum) = (1.0_f64, 1.0_f64);
        let mut i = n;
        while term > sum * 1e-17 {
            i += 1;
            term *= x / i as f64;
            sum += term;
        }
        let below = (-x + n as f64 * x.ln() - ln_factorial(n) + sum.ln()).exp();
        (-below.min(1.0 - f64::EPSILON)).ln_1p()
    }
}

/// The sum of `n` noise powers that is exceeded with probability `p`.
pub fn tail_quantile(n: usize, p: f64) -> f64 {
    let target = p.max(f64::MIN_POSITIVE).ln();
    let (mut lo, mut hi) = (0.0, n as f64 + 16.0);
    while ln_noise_tail(n, hi) > target {
        hi *= 2.0;
    }
    for _ in 0..60 {
        let mid = 0.5 * (lo + hi);
        if ln_noise_tail(n, mid) > target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

/// Probability that `n` frames holding a steady carrier `snr` times the noise in a bin sum to
/// more than `threshold`: the noncentral chi-square tail, as a Poisson mixture of gamma tails.
pub fn detection_probability(n: usize, snr: f64, threshold: f64) -> f64 {
    let mean = n as f64 * snr.max(0.0);
    if mean == 0.0 {
        return ln_noise_tail(n, threshold).exp();
    }
    let reach = 9.0 * mean.sqrt() + 9.0;
    let lo = (mean - reach).max(0.0) as usize;
    let hi = (mean + reach) as usize;
    let p: f64 = (lo..=hi)
        .map(|j| {
            let weight = (-mean + j as f64 * mean.ln() - ln_factorial(j)).exp();
            weight * ln_noise_tail(n + j, threshold).exp()
        })
        .sum();
    p.min(1.0)
}

fn required_snr(n: usize, threshold: f64, probability: f64) -> f64 {
    let (mut lo, mut hi) = (0.0, 1.0);
    while detection_probability(n, hi, threshold) < probability {
        hi *= 2.0;
    }
    for _ in 0..40 {
        let mid = 0.5 * (lo + hi);
        if detection_probability(n, mid, threshold) < probability {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    hi
}

#[cfg(test)]
mod tests;
