//! Extraction of one channel from a wideband IQ stream, shared by every receiver in CQ: the
//! decoder front end and the audio chain (live serve, replay, CLI, MCP and watch).
//!
//! ```text
//! IQ -> NCO -> half-band cascade -> channel filter + exact-rate resampler -> complex baseband
//! ```

use std::f64::consts::{PI, TAU};

use num_complex::{Complex32, Complex64};

use crate::{HalfBandCascade, HalfBandOrder};

/// Fractional-delay phases stored by [`Resampler`] (linearly interpolated, about -80 dB error).
const PHASES: usize = 64;
/// Most phases [`Resampler::exact_phases`] stores: 2.048 to 4 MS/s needs 125.
const MAX_EXACT_PHASES: u32 = 256;
/// Kaiser window shape for roughly 70 dB stop-band attenuation.
const KAISER_BETA: f64 = 6.76;
/// `taps = KAISER_LENGTH * rate / transition_width` for that attenuation.
const KAISER_LENGTH: f64 = 4.32;
/// Largest input chunk processed at once, which bounds the scratch buffers.
pub const MAX_CHUNK: usize = 65_536;
const ZERO: Complex32 = Complex32::new(0.0, 0.0);

/// Complex oscillator with double-precision phase, so long captures do not drift.
pub struct Rotator {
    phasor: Complex64,
    step: Complex64,
}

impl Rotator {
    pub fn new(shift_hz: f64, sample_rate_hz: f64) -> Self {
        Self {
            phasor: Complex64::new(1.0, 0.0),
            step: Complex64::from_polar(1.0, TAU * shift_hz / sample_rate_hz),
        }
    }

    /// The next sample of the oscillator.
    #[allow(clippy::should_implement_trait)] // Endless, so not an `Iterator`.
    pub fn next(&mut self) -> Complex32 {
        let now = self.phasor;
        self.phasor *= self.step;
        Complex32::new(now.re as f32, now.im as f32)
    }

    /// Removes accumulated magnitude error; called once per chunk.
    pub fn renormalize(&mut self) {
        self.phasor /= self.phasor.norm();
    }
}

fn bessel_i0(x: f64) -> f64 {
    let mut term = 1.0;
    let mut sum = 1.0;
    for k in 1..40 {
        term *= (x / (2.0 * f64::from(k))).powi(2);
        sum += term;
    }
    sum
}

/// `rows` Kaiser windowed sinc filters of `taps` coefficients, row `p` delayed by `p / phases`
/// of an input sample, each with unit gain at DC.
fn filter_bank(cutoff: f64, taps: usize, phases: usize, rows: usize) -> Vec<f32> {
    let half = taps / 2;
    let i0_beta = bessel_i0(KAISER_BETA);
    let mut bank = Vec::with_capacity(rows * taps);
    for p in 0..rows {
        let frac = p as f64 / phases as f64;
        let row: Vec<f64> = (0..taps)
            .map(|k| {
                let t = k as f64 - (half as f64 - 1.0) - frac;
                let sinc = if t.abs() < 1.0e-9 {
                    2.0 * cutoff
                } else {
                    (TAU * cutoff * t).sin() / (PI * t)
                };
                let w = (1.0 - (t / half as f64).powi(2)).max(0.0).sqrt();
                sinc * bessel_i0(KAISER_BETA * w) / i0_beta
            })
            .collect();
        let dc: f64 = row.iter().sum();
        bank.extend(row.iter().map(|c| (c / dc) as f32));
    }
    bank
}

/// Streaming low-pass filter and arbitrary-ratio resampler (Kaiser windowed sinc, polyphase).
/// Output sample 0 is aligned with input sample 0.
pub struct Resampler {
    /// Rows of `taps` coefficients: `PHASES + 1` to interpolate between, or one for each
    /// phase the ratio visits (see `exact`).
    bank: Vec<f32>,
    taps: usize,
    /// Cut-off as a fraction of the input rate.
    cutoff: f64,
    /// `Some((advance, rows))`: each output is `advance / rows` input samples after the last.
    exact: Option<(usize, usize)>,
    /// With `exact`, the position past `pos` in units of `1 / rows` input samples.
    row: usize,
    step: f64,
    /// Position of the next output, in input samples from the start of `buf`'s centre tap.
    pos: f64,
    buf: Vec<Complex32>,
    /// Silence standing in for the input before the first sample.
    history: usize,
}

impl Resampler {
    pub fn new(in_rate: f64, out_rate: f64, pass_hz: f64, stop_hz: f64) -> Self {
        let stop_hz = stop_hz.max(pass_hz + in_rate * 1.0e-3);
        let half = (KAISER_LENGTH * in_rate / (stop_hz - pass_hz) / 2.0)
            .ceil()
            .max(4.0) as usize;
        let taps = 2 * half;
        let cutoff = ((pass_hz + stop_hz) * 0.5 / in_rate).min(0.5);
        Self {
            // One extra row, so phase 63/64 has a neighbour to interpolate towards.
            bank: filter_bank(cutoff, taps, PHASES, PHASES + 1),
            taps,
            cutoff,
            exact: None,
            row: 0,
            step: in_rate / out_rate,
            pos: 0.0,
            buf: vec![ZERO; half - 1],
            history: half - 1,
        }
    }

    /// When the rates are in a ratio of small integers, stores exactly the phases that ratio
    /// visits, so each output costs one dot product instead of two and an interpolation.
    /// Other ratios are left as they are.
    fn exact_phases(&mut self) {
        let ratio = (1..=MAX_EXACT_PHASES).find_map(|rows| {
            let advance = self.step * f64::from(rows);
            ((advance - advance.round()).abs() < 1.0e-9)
                .then(|| (advance.round() as usize, rows as usize))
        });
        if let Some((_, rows)) = ratio {
            self.bank = filter_bank(self.cutoff, self.taps, rows, rows);
            self.exact = ratio;
            self.reset();
        }
    }

    /// Puts out samples as fast as they come in, so the output is late by half the filter
    /// instead of being held back until the filter can be centred on it.
    fn causal(&mut self) {
        self.history = self.taps - 1;
        self.reset();
    }

    /// Forgets the samples of the stream so far.
    pub fn reset(&mut self) {
        self.buf.clear();
        self.buf.resize(self.history, ZERO);
        self.pos = 0.0;
        self.row = 0;
    }

    /// Appends the resampled stream to `out`.
    pub fn process(&mut self, input: &[Complex32], out: &mut Vec<Complex32>) {
        self.buf.extend_from_slice(input);
        if let Some((advance, rows)) = self.exact {
            let mut base = self.pos as usize;
            while base + self.taps <= self.buf.len() {
                let h = &self.bank[self.row * self.taps..(self.row + 1) * self.taps];
                out.push(dot(&self.buf[base..base + self.taps], h));
                self.row += advance;
                base += self.row / rows;
                self.row %= rows;
            }
            // A step longer than the filter can point past the samples at hand.
            let consumed = base.min(self.buf.len());
            self.buf.drain(..consumed);
            self.pos = (base - consumed) as f64;
            return;
        }
        loop {
            let base = self.pos as usize;
            if base + self.taps > self.buf.len() {
                break;
            }
            let phase = (self.pos - base as f64) * PHASES as f64;
            let row = (phase as usize).min(PHASES - 1);
            let mix = (phase - row as f64) as f32;
            let window = &self.buf[base..base + self.taps];
            let a = &self.bank[row * self.taps..(row + 1) * self.taps];
            let b = &self.bank[(row + 1) * self.taps..(row + 2) * self.taps];
            let ya = dot(window, a);
            let yb = dot(window, b);
            out.push(ya + (yb - ya) * mix);
            self.pos += self.step;
        }
        let consumed = (self.pos as usize).min(self.buf.len());
        self.buf.drain(..consumed);
        self.pos -= consumed as f64;
    }
}

/// Dot product in independent lanes so the compiler can vectorize it.
fn dot(x: &[Complex32], h: &[f32]) -> Complex32 {
    let mut acc = [ZERO; 8];
    let xs = x.chunks_exact(8);
    let hs = h.chunks_exact(8);
    let mut tail = ZERO;
    for (s, &c) in xs.remainder().iter().zip(hs.remainder()) {
        tail += s * c;
    }
    for (xc, hc) in xs.zip(hs) {
        for i in 0..8 {
            acc[i] += xc[i] * hc[i];
        }
    }
    acc.iter().fold(tail, |sum, v| sum + v)
}

/// Extracts one channel from wideband IQ as complex baseband at an exact output rate.
pub struct Channelizer {
    mixer: Option<Rotator>,
    cascade: HalfBandCascade,
    resampler: Resampler,
    out_rate_hz: f64,
    mixed: Vec<Complex32>,
    decimated: Vec<Complex32>,
}

impl Channelizer {
    /// `offset_hz` is the channel centre relative to the IQ centre. The channel is flat over
    /// `bandwidth_hz` and the skirt ends 35 % further out.
    pub fn new(sample_rate_hz: u32, offset_hz: f64, bandwidth_hz: f64, out_rate_hz: u32) -> Self {
        Self::with_transition(sample_rate_hz, offset_hz, bandwidth_hz, out_rate_hz, None)
    }

    /// [`Self::new`] with the width of the filter skirt in Hz, for channels such as SSB and CW
    /// whose edges are close together compared with where they are.
    pub fn with_transition(
        sample_rate_hz: u32,
        offset_hz: f64,
        bandwidth_hz: f64,
        out_rate_hz: u32,
        transition_hz: Option<f64>,
    ) -> Self {
        let fs = f64::from(sample_rate_hz);
        let out = f64::from(out_rate_hz);
        let needed = 2.0 * out.max(bandwidth_hz);
        let mut stages = 0;
        let mut mid_rate = fs;
        while mid_rate / 2.0 >= needed {
            mid_rate /= 2.0;
            stages += 1;
        }
        let lowest = out.min(mid_rate);
        let pass = (bandwidth_hz / 2.0).min(lowest * 0.49);
        // Short skirt against neighbours, and never so long that it aliases into the channel.
        let stop = transition_hz
            .map_or(pass * 1.35, |t| pass + t)
            .min(lowest - pass);
        Self {
            mixer: (offset_hz != 0.0).then(|| Rotator::new(-offset_hz, fs)),
            cascade: HalfBandCascade::new(stages, HalfBandOrder::Sharp31, MAX_CHUNK),
            resampler: Resampler::new(mid_rate, out, pass, stop),
            out_rate_hz: out,
            mixed: Vec::new(),
            decimated: Vec::new(),
        }
    }

    /// For live listening: every block in gives its share of samples out, late by the group
    /// delay of the filter. Without this the output is aligned with the input, which suits
    /// recordings and decoders.
    #[must_use]
    pub fn causal(mut self) -> Self {
        self.resampler.causal();
        self
    }

    /// Cheaper resampling for rate pairs in a small integer ratio, such as 2.4 to 4 MS/s;
    /// see [`Resampler`]. Other pairs are unaffected.
    #[must_use]
    pub fn exact_phases(mut self) -> Self {
        self.resampler.exact_phases();
        self
    }

    pub fn output_rate_hz(&self) -> f64 {
        self.out_rate_hz
    }

    /// Forgets the samples of the stream so far, after a gap in it.
    pub fn reset(&mut self) {
        self.cascade.reset();
        self.resampler.reset();
    }

    /// Silence long enough to flush the filters.
    pub fn tail(&self) -> Vec<Complex32> {
        let mid = self.resampler.taps + 64;
        vec![ZERO; mid * self.cascade.decimation_factor()]
    }

    /// Appends the channel's baseband samples to `out`.
    pub fn process(&mut self, iq: &[Complex32], out: &mut Vec<Complex32>) {
        for chunk in iq.chunks(MAX_CHUNK) {
            self.mixed.clear();
            let finite = chunk.iter().map(|&s| if s.is_finite() { s } else { ZERO });
            if let Some(osc) = self.mixer.as_mut() {
                self.mixed.extend(finite.map(|s| s * osc.next()));
                osc.renormalize();
            } else {
                self.mixed.extend(finite);
            }
            self.decimated.clear();
            self.decimated.resize(
                chunk.len().div_ceil(self.cascade.decimation_factor()) + 1,
                ZERO,
            );
            let n = self.cascade.process(&self.mixed, &mut self.decimated);
            self.resampler.process(&self.decimated[..n], out);
        }
    }
}

#[cfg(test)]
mod tests;
