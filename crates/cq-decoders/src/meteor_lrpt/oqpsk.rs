//! OQPSK modem for LRPT: spectral-line acquisition, then carrier and symbol-timing tracking.
//!
//! The square of an OQPSK signal has two spectral lines, at `2·fc - Rs` and `2·fc + Rs`. (Plain
//! QPSK has none, and the usual `|x|²` timing line cancels between the two offset rails.) Their
//! positions give the carrier offset and the symbol rate; their phases give the carrier phase and
//! the symbol timing. Every block of IQ is measured this way, which starts the tracking loops
//! close to the right point and restarts them if they ever settle on a wrong frequency.
//!
//! What remains unknown is inherent to OQPSK: a 90° carrier rotation is indistinguishable from a
//! half-symbol delay. The output is therefore a serial stream of soft bits in time order, and the
//! frame synchronizer resolves the signs and the starting rail.

use std::f64::consts::{PI, TAU};

use serde::{Deserialize, Serialize};

use crate::fft::{FftPlan, C32};

/// Supported Meteor-M2 LRPT symbol rates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SymbolRate {
    /// 72 kbaud mode, not interleaved.
    #[default]
    Rate72k,
    /// 80 kbaud mode, interleaved with sync markers.
    Rate80k,
}

impl SymbolRate {
    pub const ALL: [Self; 2] = [Self::Rate72k, Self::Rate80k];

    pub const fn baud(self) -> f64 {
        match self {
            Self::Rate72k => 72_000.0,
            Self::Rate80k => 80_000.0,
        }
    }
}

/// Root-raised-cosine roll-off of the Meteor-M2 downlink.
pub const RRC_ALPHA: f32 = 0.5;

/// Configuration of [`OqpskDemodulator`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OqpskDemodConfig {
    pub sample_rate_hz: u32,
    /// `None` detects the rate.
    pub symbol_rate: Option<SymbolRate>,
    pub rrc_alpha: f32,
    pub rrc_span_symbols: usize,
    /// Carrier loop noise bandwidth as a fraction of the symbol rate.
    pub carrier_bw: f32,
    /// Timing loop noise bandwidth as a fraction of the symbol rate.
    pub timing_bw: f32,
    /// Largest carrier offset searched for.
    pub max_offset_hz: f32,
}

impl Default for OqpskDemodConfig {
    fn default() -> Self {
        Self {
            sample_rate_hz: 288_000,
            symbol_rate: None,
            rrc_alpha: RRC_ALPHA,
            rrc_span_symbols: 10,
            carrier_bw: 0.001,
            timing_bw: 0.0005,
            max_offset_hz: 15_000.0,
        }
    }
}

/// Root-raised-cosine impulse response at `t` symbols from its centre.
fn rrc_impulse(t: f64, alpha: f64) -> f64 {
    let four_alpha = 4.0 * alpha;
    if t.abs() < 1e-8 {
        1.0 - alpha + four_alpha / PI
    } else if alpha > 0.0 && (t.abs() - 1.0 / four_alpha).abs() < 1e-6 {
        (alpha / 2.0_f64.sqrt())
            * ((1.0 + 2.0 / PI) * (PI / four_alpha).sin()
                + (1.0 - 2.0 / PI) * (PI / four_alpha).cos())
    } else {
        ((PI * t * (1.0 - alpha)).sin() + four_alpha * t * (PI * t * (1.0 + alpha)).cos())
            / (PI * t * (1.0 - (four_alpha * t).powi(2)))
    }
}

/// Generates unit-energy Root-Raised-Cosine (RRC) filter taps.
pub fn rrc_taps(sps: f64, alpha: f64, span_symbols: usize) -> Vec<f32> {
    if !sps.is_finite() || sps <= 0.0 || !(0.0..=1.0).contains(&alpha) || span_symbols == 0 {
        return vec![1.0];
    }
    let half = (sps * span_symbols as f64 * 0.5).round();
    if !(0.0..=4096.0).contains(&half) {
        return vec![1.0];
    }
    let len = half as usize * 2 + 1;
    let taps: Vec<f64> = (0..len)
        .map(|n| rrc_impulse((n as f64 - half) / sps, alpha))
        .collect();
    let energy = taps.iter().map(|t| t * t).sum::<f64>().sqrt();
    taps.iter().map(|t| (t / energy) as f32).collect()
}

/// Modulates bipolar soft symbol pairs `(-1..+1)` into RRC-shaped OQPSK complex baseband IQ.
///
/// The Q branch is offset by half a symbol (`sps / 2` samples) relative to the I branch.
pub fn oqpsk_modulate_symbols(symbols: &[(f32, f32)], sps: usize, alpha: f32) -> Vec<f32> {
    if symbols.is_empty() || sps < 2 {
        return Vec::new();
    }
    let half_sps = sps / 2;
    let n_samples = symbols.len() * sps + half_sps;
    let taps = rrc_taps(sps as f64, f64::from(alpha), 8);
    let half = taps.len() / 2;
    let mut iq = vec![0.0f32; n_samples * 2];
    let mut add = |centre: usize, rail: usize, value: f32| {
        for (k, h) in taps.iter().enumerate() {
            if let Some(n) = (centre + k).checked_sub(half).filter(|&n| n < n_samples) {
                iq[n * 2 + rail] += value * sps as f32 * h;
            }
        }
    };
    for (k, &(i, q)) in symbols.iter().enumerate() {
        add(k * sps, 0, i);
        add(k * sps + half_sps, 1, q);
    }
    iq
}

/// Carrier and timing measured on one block; phase and timing refer to its first sample.
#[derive(Debug, Clone, Copy)]
struct Estimate {
    rate: SymbolRate,
    offset_hz: f64,
    phase: f64,
    /// Time of an I-rail symbol centre, in samples.
    timing: f64,
}

/// Spectral-line estimator over fixed blocks.
struct Acquisition {
    fs: f64,
    plan: FftPlan,
    window: Vec<f32>,
    squared: Vec<C32>,
    spectrum: Vec<C32>,
    block_len: usize,
}

/// In white noise the weaker of two bins exceeds the mean by 9 with probability `e^-18`, about once
/// in ten minutes over all the bins searched. At `Eb/N0` = 3 dB most blocks pass.
const MIN_CONFIDENCE: f64 = 9.0;

impl Acquisition {
    fn new(fs: f64) -> Self {
        // At least 50 ms: long enough for weak signals, short enough for Doppler to stand still.
        let n = ((fs / 20.0) as usize).next_power_of_two();
        let window = (0..n)
            .map(|k| (0.5 - 0.5 * (TAU * k as f64 / n as f64).cos()) as f32)
            .collect();
        Self {
            fs,
            plan: FftPlan::new(n),
            window,
            squared: Vec::with_capacity(n),
            spectrum: Vec::with_capacity(n),
            block_len: 0,
        }
    }

    /// Correlates the windowed squared signal with a tone, phase referred to the block centre.
    fn line(&self, freq_hz: f64) -> (f64, f64) {
        let (step_s, step_c) = (-TAU * freq_hz / self.fs).sin_cos();
        let start = TAU * freq_hz / self.fs * (self.squared.len() / 2) as f64;
        let (mut s, mut c) = start.sin_cos();
        let (mut re, mut im) = (0.0, 0.0);
        for x in &self.squared[..self.block_len] {
            let (xr, xi) = (f64::from(x.re), f64::from(x.im));
            re += xr * c - xi * s;
            im += xr * s + xi * c;
            (c, s) = (c * step_c - s * step_s, c * step_s + s * step_c);
        }
        (re, im)
    }

    fn estimate(
        &mut self,
        block: &[C32],
        rates: &[SymbolRate],
        max_offset_hz: f64,
    ) -> Option<Estimate> {
        let n = self.window.len();
        self.block_len = block.len().min(n);
        self.squared.clear();
        self.squared.extend(
            block
                .iter()
                .zip(&self.window)
                .map(|(x, w)| C32::new((x.re * x.re - x.im * x.im) * w, 2.0 * x.re * x.im * w)),
        );
        self.squared.resize(n, C32::default());
        self.spectrum.clone_from(&self.squared);
        self.plan.fft_in_place(&mut self.spectrum);

        let bin_hz = self.fs / n as f64;
        let power = |bin: i64| f64::from(self.spectrum[bin.rem_euclid(n as i64) as usize].mag_sq());
        let span = (2.0 * max_offset_hz / bin_hz) as i64;
        let mut best: Option<(f64, SymbolRate, i64)> = None;
        for &rate in rates {
            let line = (rate.baud() / bin_hz).round() as i64;
            let (mut peak, mut sum) = ((0.0, 0), 0.0);
            for k in -span..=span {
                let (lo, hi) = (power(k - line), power(k + line));
                sum += lo + hi;
                if lo.min(hi) > peak.0 {
                    peak = (lo.min(hi), k);
                }
            }
            let confidence = peak.0 / (sum / (2 * (2 * span + 1)) as f64);
            if confidence.is_finite() && best.is_none_or(|b| confidence > b.0) {
                best = Some((confidence, rate, peak.1));
            }
        }
        let (confidence, rate, bin) = best?;
        if confidence < MIN_CONFIDENCE {
            return None;
        }

        // Refine the position to a small fraction of a bin.
        let strength = |double_hz: f64| {
            let (a, b) = (
                self.line(double_hz - rate.baud()),
                self.line(double_hz + rate.baud()),
            );
            a.0.hypot(a.1) + b.0.hypot(b.1)
        };
        let mut centre = bin as f64 * bin_hz;
        let mut step = 0.5 * bin_hz;
        let mut cached_mid: Option<f64> = None;
        for _ in 0..4 {
            let m = cached_mid.unwrap_or_else(|| strength(centre));
            let (l, r) = (strength(centre - step), strength(centre + step));
            let curve = l - 2.0 * m + r;
            let shift = if curve < 0.0 {
                0.5 * (l - r) / curve
            } else {
                0.0
            };
            let clamped = shift.clamp(-1.0, 1.0);
            if clamped == 0.0 {
                cached_mid = Some(m);
            } else {
                centre += clamped * step;
                cached_mid = None;
            }
            step *= 0.5;
        }

        let (lo, hi) = (
            self.line(centre - rate.baud()),
            self.line(centre + rate.baud()),
        );
        let (lo, hi) = (lo.1.atan2(lo.0), hi.1.atan2(hi.0));
        // Rail peaks at `t0` give line phases `2·phase ± 2π·Rs·t0`.
        let symbol_phase = 0.5 * (lo - hi);
        let phase = 0.5 * (hi + symbol_phase);
        let sps = self.fs / rate.baud();
        let half = (n / 2) as f64;
        let offset_hz = 0.5 * centre;
        Some(Estimate {
            rate,
            offset_hz,
            phase: phase - TAU * offset_hz / self.fs * half,
            timing: (half + symbol_phase / TAU * sps).rem_euclid(sps),
        })
    }
}

/// Matched filter evaluated at arbitrary times between samples.
struct MatchedFilter {
    taps: Vec<f32>,
    len: usize,
}

const FILTER_PHASES: usize = 64;

impl MatchedFilter {
    fn new(sps: f64, alpha: f64, span_symbols: usize) -> Self {
        let half = ((sps * span_symbols as f64 * 0.5).ceil() as usize).max(1);
        let len = half * 2;
        let mut taps = Vec::with_capacity((FILTER_PHASES + 1) * len);
        for phase in 0..=FILTER_PHASES {
            let frac = phase as f64 / FILTER_PHASES as f64;
            taps.extend(
                (0..len).map(|k| {
                    rrc_impulse((k as f64 - (half - 1) as f64 - frac) / sps, alpha) as f32
                }),
            );
        }
        Self { taps, len }
    }

    /// Samples needed after the integer part of the evaluation time.
    fn lookahead(&self) -> usize {
        self.len / 2
    }

    /// Output at `base + frac`, where `samples[0]` is sample `base - (len / 2 - 1)`.
    fn at(&self, samples: &[C32], frac: f64) -> C32 {
        let phase = (frac * FILTER_PHASES as f64).round() as usize * self.len;
        let mut out = C32::default();
        for (x, h) in samples.iter().zip(&self.taps[phase..phase + self.len]) {
            out.re += x.re * h;
            out.im += x.im * h;
        }
        out
    }
}

/// Gains of a second-order loop with noise bandwidth `bw` cycles per update.
fn loop_gains(bw: f64) -> (f64, f64) {
    // Damping 1/√2: wn = Bn / 0.53.
    let wn = bw / 0.53;
    (std::f64::consts::SQRT_2 * wn, wn * wn)
}

/// Tracking state of a signal that has been acquired.
struct Tracker {
    rate: SymbolRate,
    filter: MatchedFilter,
    /// Samples per half symbol.
    half_symbol: f64,
    /// Derotated samples; `history[cursor]` is sample 0 of `next_strobe`'s time scale.
    history: Vec<C32>,
    cursor: usize,
    /// Complex NCO phasor `(cos, sin)` and per-sample step `(cos, sin)`.
    nco_re: f64,
    nco_im: f64,
    step_re: f64,
    step_im: f64,
    nco_steps: u32,
    strobe_steps: u32,
    /// Radians per sample.
    nco_freq: f64,
    residual_phase: f64,
    next_strobe: f64,
    clock_error: f64,
    /// The next strobe is on a Q-rail symbol centre.
    on_q: bool,
    strobes: [C32; 2],
    amplitude: f32,
    amplitude_count: u32,
    lock: f32,
    carrier_gains: (f64, f64),
    timing_gains: (f64, f64),
}

/// Largest symbol clock error tracked. Receivers and the satellite are within 100 ppm.
const MAX_CLOCK_ERROR: f64 = 3e-4;

impl Tracker {
    fn new(config: &OqpskDemodConfig, rate: SymbolRate) -> Self {
        let sps = f64::from(config.sample_rate_hz) / rate.baud();
        let filter = MatchedFilter::new(sps, f64::from(config.rrc_alpha), config.rrc_span_symbols);
        let history = vec![C32::default(); filter.len];
        Self {
            rate,
            half_symbol: sps * 0.5,
            history,
            cursor: 0,
            nco_re: 1.0,
            nco_im: 0.0,
            step_re: 1.0,
            step_im: 0.0,
            nco_steps: 0,
            strobe_steps: 0,
            nco_freq: 0.0,
            residual_phase: 0.0,
            next_strobe: filter.len as f64,
            clock_error: 0.0,
            on_q: false,
            strobes: [C32::default(); 2],
            amplitude: 0.0,
            amplitude_count: 0,
            lock: 0.0,
            // Two updates per symbol.
            carrier_gains: loop_gains(f64::from(config.carrier_bw) * 0.5),
            timing_gains: loop_gains(f64::from(config.timing_bw) * 0.5),
            filter,
        }
    }

    /// Moves the loops to a new estimate, valid from the next sample pushed.
    fn seed(&mut self, est: &Estimate, fs: f64) {
        let (s, c) = est.phase.sin_cos();
        self.nco_re = c;
        self.nco_im = s;
        self.nco_freq = TAU * est.offset_hz / fs;
        let (ss, sc) = self.nco_freq.sin_cos();
        self.step_re = sc;
        self.step_im = ss;
        self.nco_steps = 0;
        self.strobe_steps = 0;
        self.residual_phase = 0.0;
        self.clock_error = 0.0;
        self.amplitude_count = 0;
        let origin = (self.history.len() - self.cursor) as f64 + est.timing;
        let half_symbols = ((self.next_strobe - origin) / self.half_symbol).round();
        self.next_strobe = origin + half_symbols * self.half_symbol;
        self.on_q = half_symbols.rem_euclid(2.0) > 0.5;
    }

    fn offset_hz(&self, fs: f64) -> f64 {
        self.nco_freq * fs / TAU
    }

    fn push(&mut self, block: &[C32], max_freq: f64, out: &mut Vec<f32>) {
        let mut input = block.iter();
        let filter_len = self.filter.len;
        let lookahead = self.filter.lookahead();
        loop {
            let base = self.next_strobe.floor();
            let end = base as usize + lookahead + 1;
            while self.history.len() - self.cursor < end {
                let Some(x) = input.next() else {
                    if self.cursor >= 4 * filter_len {
                        self.history.drain(..self.cursor);
                        self.cursor = 0;
                    }
                    return;
                };
                let (c, s) = (self.nco_re as f32, self.nco_im as f32);
                self.history
                    .push(C32::new(x.re * c + x.im * s, x.im * c - x.re * s));
                let next_re = self.nco_re * self.step_re - self.nco_im * self.step_im;
                let next_im = self.nco_re * self.step_im + self.nco_im * self.step_re;
                self.nco_re = next_re;
                self.nco_im = next_im;
                self.nco_steps += 1;
                if self.nco_steps >= 1024 {
                    let inv = (self.nco_re * self.nco_re + self.nco_im * self.nco_im)
                        .sqrt()
                        .recip();
                    if inv.is_finite() {
                        self.nco_re *= inv;
                        self.nco_im *= inv;
                    }
                    self.nco_steps = 0;
                }
            }
            let start = end - filter_len;
            self.cursor += start;
            let frac = self.next_strobe - base;
            self.next_strobe -= start as f64;
            let z = self
                .filter
                .at(&self.history[self.cursor..self.cursor + filter_len], frac);
            self.strobe(z, max_freq, out);
        }
    }

    fn strobe(&mut self, raw: C32, max_freq: f64, out: &mut Vec<f32>) {
        let (sin, cos) = self.residual_phase.sin_cos();
        let (sin, cos) = (sin as f32, cos as f32);
        let z = C32::new(raw.re * cos + raw.im * sin, raw.im * cos - raw.re * sin);
        // The rail at its symbol centre, and the other one half way between symbols.
        let rails = |z: C32| {
            if self.on_q {
                (z.im, z.re)
            } else {
                (z.re, z.im)
            }
        };
        let (peak, between) = rails(z);
        let (previous_peak, _) = rails(self.strobes[0]);
        let (transition, _) = rails(self.strobes[1]);
        self.strobes = [self.strobes[1], z];

        self.amplitude_count = (self.amplitude_count + 1).min(1024);
        self.amplitude += (peak.abs() - self.amplitude) / self.amplitude_count as f32;
        let gain = if self.amplitude > 1e-20 {
            self.amplitude.recip()
        } else {
            0.0
        };
        out.push(peak * gain);

        let (open, closed) = ((peak * gain).powi(2), (between * gain).powi(2));
        let contrast = (open - closed) / (open + closed).max(1e-9);
        self.lock += (contrast - self.lock) / 2048.0;

        // A phase lead leaks the peak rail into the other one.
        let leak = f64::from((between * peak.signum() * gain).clamp(-2.0, 2.0));
        let phase_error = if self.on_q { -leak } else { leak };
        let (kp, ki) = self.carrier_gains;
        self.residual_phase = (self.residual_phase + kp * phase_error) % TAU;
        // `ki` is per strobe, the NCO steps per sample.
        let old_freq = self.nco_freq;
        self.nco_freq =
            (self.nco_freq + ki * phase_error / self.half_symbol).clamp(-max_freq, max_freq);
        let d_freq = self.nco_freq - old_freq;
        self.strobe_steps += 1;
        if d_freq.abs() >= 1e-4 || self.strobe_steps >= 1024 {
            let (ss, sc) = self.nco_freq.sin_cos();
            self.step_re = sc;
            self.step_im = ss;
            self.strobe_steps = 0;
        } else if d_freq != 0.0 {
            let sr = self.step_re;
            let si = self.step_im;
            self.step_re = sr - si * d_freq;
            self.step_im = si + sr * d_freq;
        }

        // A late strobe sees the transition already past zero.
        let direction = 0.5 * (peak.signum() - previous_peak.signum());
        let late = f64::from((direction * transition * gain).clamp(-2.0, 2.0));
        let (kp, ki) = self.timing_gains;
        self.clock_error = (self.clock_error - ki * late).clamp(-MAX_CLOCK_ERROR, MAX_CLOCK_ERROR);
        self.next_strobe += self.half_symbol * (1.0 + self.clock_error - kp * late);
        self.on_q = !self.on_q;
    }
}

/// OQPSK demodulator producing serial soft bits (I, Q, I, Q, ... in time order).
pub struct OqpskDemodulator {
    config: OqpskDemodConfig,
    acquisition: Option<Acquisition>,
    pending: Vec<C32>,
    tracker: Option<Tracker>,
    /// Last estimate that contradicted the tracker.
    challenger: Option<Estimate>,
}

impl OqpskDemodulator {
    pub fn new(config: OqpskDemodConfig) -> Self {
        let defaults = OqpskDemodConfig::default();
        let or = |value: f32, max: f32, default: f32| {
            if (0.0..=max).contains(&value) {
                value
            } else {
                default
            }
        };
        let config = OqpskDemodConfig {
            rrc_alpha: or(config.rrc_alpha, 1.0, defaults.rrc_alpha),
            carrier_bw: or(config.carrier_bw, 0.05, defaults.carrier_bw),
            timing_bw: or(config.timing_bw, 0.05, defaults.timing_bw),
            max_offset_hz: or(config.max_offset_hz, 30_000.0, defaults.max_offset_hz),
            rrc_span_symbols: config.rrc_span_symbols.clamp(2, 64),
            ..config
        };
        // Below two samples per symbol the signal does not fit; above 20 MS/s something is wrong.
        let slowest = config.symbol_rate.unwrap_or(SymbolRate::Rate80k).baud() * 2.0;
        let fs = f64::from(config.sample_rate_hz);
        Self {
            config,
            acquisition: (slowest..=20e6).contains(&fs).then(|| Acquisition::new(fs)),
            pending: Vec::new(),
            tracker: None,
            challenger: None,
        }
    }

    pub fn config(&self) -> &OqpskDemodConfig {
        &self.config
    }

    /// Eye opening of the tracked signal: 0 for noise, about 0.15 at `Eb/N0` = 4 dB, 0.4 when clean.
    pub fn lock_metric(&self) -> f32 {
        self.tracker
            .as_ref()
            .map_or(0.0, |t| t.lock.clamp(0.0, 1.0))
    }

    /// Symbol rate of the signal being tracked.
    pub fn symbol_rate(&self) -> Option<SymbolRate> {
        self.tracker.as_ref().map(|t| t.rate)
    }

    /// Carrier offset of the signal being tracked.
    pub fn carrier_offset_hz(&self) -> Option<f64> {
        let fs = f64::from(self.config.sample_rate_hz);
        self.tracker.as_ref().map(|t| t.offset_hz(fs))
    }

    pub fn reset(&mut self) {
        self.pending.clear();
        self.tracker = None;
        self.challenger = None;
    }

    /// Demodulates interleaved IQ `[I0, Q0, ...]`. Output is normalized to ±1 and lags the input
    /// by up to one acquisition block (57 ms at 288 kS/s).
    pub fn push_iq(&mut self, iq: &[f32]) -> Vec<f32> {
        let Some(block_len) = self.acquisition.as_ref().map(|a| a.window.len()) else {
            return Vec::new();
        };
        // Corrupt samples would poison the loops; far beyond any receiver's scale is corrupt too.
        let clean = |v: f32| if v.abs() < 1e6 { v } else { 0.0 };
        self.pending.extend(
            iq.chunks_exact(2)
                .map(|p| C32::new(clean(p[0]), clean(p[1]))),
        );
        let mut out = Vec::new();
        let mut pending = std::mem::take(&mut self.pending);
        let full = pending.len() / block_len * block_len;
        for block in pending[..full].chunks_exact(block_len) {
            self.process(block, &mut out);
        }
        pending.drain(..full);
        self.pending = pending;
        out
    }

    /// Demodulates what is still buffered at the end of the stream.
    pub fn flush(&mut self) -> Vec<f32> {
        let mut out = Vec::new();
        let mut rest = std::mem::take(&mut self.pending);
        if self.acquisition.is_some() && !rest.is_empty() {
            // Push the last symbols through the matched filter.
            let lag = self.config.sample_rate_hz as usize / 72_000 * self.config.rrc_span_symbols;
            rest.resize(rest.len() + lag, C32::default());
            for block in rest.chunks(self.acquisition.as_ref().map_or(1, |a| a.window.len())) {
                self.process(block, &mut out);
            }
        }
        out
    }

    fn process(&mut self, block: &[C32], out: &mut Vec<f32>) {
        let Some(acquisition) = self.acquisition.as_mut() else {
            return;
        };
        let fs = f64::from(self.config.sample_rate_hz);
        let max_offset = f64::from(self.config.max_offset_hz);
        let fixed = self.config.symbol_rate.map(|r| [r]);
        let rates = fixed.as_ref().map_or(&SymbolRate::ALL[..], |r| &r[..]);

        if let Some(est) = acquisition.estimate(block, rates, max_offset) {
            // Well within the pull-in range of the loops, well above the error of the estimate.
            let close =
                |rate, offset_hz: f64| rate == est.rate && (offset_hz - est.offset_hz).abs() < 60.0;
            let agrees = |t: &Tracker| close(t.rate, t.offset_hz(fs));
            let confirmed = self.challenger.is_some_and(|c| close(c.rate, c.offset_hz));
            if self.tracker.as_ref().is_some_and(agrees) {
                self.challenger = None;
            } else if self.tracker.is_none() || confirmed {
                self.challenger = None;
                if self.tracker.as_ref().is_none_or(|t| t.rate != est.rate) {
                    self.tracker = Some(Tracker::new(&self.config, est.rate));
                }
                if let Some(tracker) = self.tracker.as_mut() {
                    tracker.seed(&est, fs);
                }
            } else {
                self.challenger = Some(est);
            }
        }
        if let Some(tracker) = self.tracker.as_mut() {
            tracker.push(block, TAU * max_offset / fs, out);
        }
    }

    /// Converts soft bits to clipped `i8` values scaled by `gain`; non-finite input becomes 0.
    pub fn quantize_soft_bits(soft: &[f32], gain: f32) -> Vec<i8> {
        soft.iter()
            .map(|&s| {
                let v = s * gain;
                if v.is_finite() {
                    v.round().clamp(-127.0, 127.0) as i8
                } else {
                    0
                }
            })
            .collect()
    }
}
