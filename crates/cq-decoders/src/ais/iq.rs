//! Coherent GMSK reception of AIS bursts from complex baseband.
//!
//! An AIS message is a burst of a few tens of milliseconds, each from another transmitter with
//! its own carrier error and symbol timing, so nothing is tracked from one to the next. Instead
//! overlapping windows of the signal are each demodulated on their own:
//!
//! 1. Squaring GMSK with modulation index 0.5 leaves two spectral lines, at twice the carrier
//!    error plus and minus half the bit rate. They give the carrier, and their strength says
//!    whether a signal is there at all.
//! 2. With the carrier removed and the signal low-pass filtered, turning successive symbols
//!    back by a quarter turn each makes it a binary phase-shift signal (Laurent's linear
//!    approximation of GMSK). The carrier phase is estimated from the squared symbols.
//! 3. All five sampling instants of a symbol are tried; the frame checksum picks the good one.
//!
//! Trying many windows also tries the checksum many times on noise, so besides the checksum a
//! frame has to have a length its message type allows (ITU-R M.1371). No bit is ever changed
//! to make a checksum fit.

use std::collections::VecDeque;
use std::f32::consts::{PI, TAU};

use super::hdlc::Deframer;
use super::{get_bits_unsigned, DEMOD_SR_HZ};
use crate::fft::{FftPlan, C32};

const SPS: usize = 5;
const BAUD_HZ: f32 = 9_600.0;
/// Window and step in samples: one slot, and several slots for the longer messages.
const WINDOWS: [(usize, usize); 2] = [(1_536, 320), (2_880, 480)];
const FFT_LEN: usize = 3_000;
/// Largest carrier error searched for.
const MAX_CFO_HZ: f32 = 3_000.0;
/// How far the two lines have to stand above the average bin, each, on average. Noise alone
/// reaches about 8.
const MIN_LINE_RATIO: f32 = 12.0;
/// Half length and cutoff of the low-pass filter before the symbol sampler.
const FILTER_HALF: usize = 12;
const FILTER_CUTOFF_HZ: f32 = 4_800.0;
/// Symbols averaged for the carrier phase.
const PHASE_SYMBOLS: usize = 32;
/// Frames that end this close together with the same content are one transmission.
const SAME_FRAME_SAMPLES: u64 = 640;
/// Larger input values are cut off so that no sum overflows.
const MAX_AMPLITUDE: f32 = 1.0e6;

#[derive(Debug)]
pub(super) struct IqReceiver {
    taps: Vec<f32>,
    fft: FftPlan,
    buf: Vec<C32>,
    /// Stream position of `buf[0]`.
    start: u64,
    /// Stream position of the next window of each size.
    next: [u64; WINDOWS.len()],
    /// End position and content of the latest frames.
    recent: VecDeque<(u64, Vec<u8>)>,
    spectrum: Vec<C32>,
    filtered: Vec<C32>,
    symbols: Vec<C32>,
    resample_phase: f64,
}

impl IqReceiver {
    pub(super) fn new() -> Self {
        let fc = FILTER_CUTOFF_HZ / DEMOD_SR_HZ as f32;
        let half = FILTER_HALF as f32;
        let taps: Vec<f32> = (0..=2 * FILTER_HALF)
            .map(|i| {
                let t = i as f32 - half;
                let sinc = if i == FILTER_HALF {
                    2.0 * fc
                } else {
                    (TAU * fc * t).sin() / (PI * t)
                };
                sinc * (0.54 + 0.46 * (PI * t / half).cos())
            })
            .collect();
        let sum: f32 = taps.iter().sum();
        Self {
            taps: taps.iter().map(|t| t / sum).collect(),
            fft: FftPlan::new(FFT_LEN),
            buf: Vec::new(),
            start: 0,
            next: [0; WINDOWS.len()],
            recent: VecDeque::new(),
            spectrum: Vec::new(),
            filtered: Vec::new(),
            symbols: Vec::new(),
            resample_phase: 0.0,
        }
    }

    /// Takes interleaved I/Q and returns the new frames, without their checksums.
    pub(super) fn push(&mut self, iq: &[f32], sample_rate_hz: u32) -> Vec<Vec<u8>> {
        let mut frames = Vec::new();
        if sample_rate_hz == 0 {
            return frames;
        }
        let clean = |x: f32| {
            if x.is_finite() {
                x.clamp(-MAX_AMPLITUDE, MAX_AMPLITUDE)
            } else {
                0.0
            }
        };
        let at = |i: usize| C32::new(clean(iq[2 * i]), clean(iq[2 * i + 1]));
        let len = iq.len() / 2;
        if sample_rate_hz == DEMOD_SR_HZ {
            self.buf.extend((0..len).map(at));
        } else {
            let step = f64::from(sample_rate_hz) / f64::from(DEMOD_SR_HZ);
            while self.resample_phase < len.saturating_sub(1) as f64 {
                let i = self.resample_phase as usize;
                let frac = (self.resample_phase - i as f64) as f32;
                let (a, b) = (at(i), at(i + 1));
                self.buf.push(C32::new(
                    a.re + frac * (b.re - a.re),
                    a.im + frac * (b.im - a.im),
                ));
                self.resample_phase += step;
            }
            self.resample_phase = (self.resample_phase - len as f64).max(0.0);
        }

        let end = self.start + self.buf.len() as u64;
        for (class, &(window, hop)) in WINDOWS.iter().enumerate() {
            while self.next[class] + window as u64 <= end {
                let first = (self.next[class] - self.start) as usize;
                self.window(first, window, &mut frames);
                self.next[class] += hop as u64;
            }
        }
        let used = self.next.iter().copied().min().unwrap_or(end) - self.start;
        let used = (used as usize).min(self.buf.len());
        self.buf.drain(..used);
        self.start += used as u64;
        frames
    }

    /// Demodulates `len` samples from `buf[first]`.
    fn window(&mut self, first: usize, len: usize, frames: &mut Vec<Vec<u8>>) {
        let signal = &self.buf[first..first + len];
        let Some(cfo_hz) = carrier_error_hz(&mut self.fft, &mut self.spectrum, signal) else {
            return;
        };

        // Remove the carrier, then filter.
        let turn = -TAU * cfo_hz / DEMOD_SR_HZ as f32;
        let step = C32::new(turn.cos(), turn.sin());
        let mut phasor = C32::new(1.0, 0.0);
        self.spectrum.clear();
        for &s in signal {
            self.spectrum.push(mul(s, phasor));
            phasor = mul(phasor, step);
        }
        let taps = &self.taps;
        self.filtered.clear();
        self.filtered.extend((0..len).map(|n| {
            let lo = n.saturating_sub(FILTER_HALF);
            let hi = (n + FILTER_HALF + 1).min(len);
            let skip = lo + FILTER_HALF - n;
            self.spectrum[lo..hi]
                .iter()
                .zip(&taps[skip..])
                .fold(C32::default(), |sum, (s, &t)| {
                    C32::new(sum.re + s.re * t, sum.im + s.im * t)
                })
        }));

        for phase in 0..SPS {
            self.symbols.clear();
            self.symbols
                .extend(self.filtered[phase..].iter().step_by(SPS).enumerate().map(
                    |(k, &y)| match k % 4 {
                        0 => y,
                        1 => C32::new(y.im, -y.re),
                        2 => C32::new(-y.re, -y.im),
                        _ => C32::new(-y.im, y.re),
                    },
                ));
            let base = self.start + (first + phase) as u64;
            slice(&self.symbols, |k, frame| {
                let position = base + (k * SPS) as u64;
                if plausible(frame)
                    && !self.recent.iter().any(|(p, f)| {
                        p.abs_diff(position) < SAME_FRAME_SAMPLES && f.as_slice() == frame
                    })
                {
                    self.recent.push_back((position, frame.to_vec()));
                    if self.recent.len() > 64 {
                        self.recent.pop_front();
                    }
                    frames.push(frame.to_vec());
                }
            });
        }
    }
}

fn mul(a: C32, b: C32) -> C32 {
    C32::new(a.re * b.re - a.im * b.im, a.re * b.im + a.im * b.re)
}

/// Carrier error of a GMSK signal, or `None` when the window holds none.
fn carrier_error_hz(fft: &mut FftPlan, spectrum: &mut Vec<C32>, signal: &[C32]) -> Option<f32> {
    spectrum.clear();
    spectrum.extend(signal.iter().map(|&s| mul(s, s)));
    spectrum.resize(FFT_LEN, C32::default());
    fft.fft_in_place(spectrum);

    let bin_hz = DEMOD_SR_HZ as f32 / FFT_LEN as f32;
    let half_baud = (BAUD_HZ / 2.0 / bin_hz).round() as isize;
    // The lines move by twice the carrier error.
    let reach = (2.0 * MAX_CFO_HZ / bin_hz) as isize;
    let power = |bin: isize| spectrum[bin.rem_euclid(FFT_LEN as isize) as usize].mag_sq();
    let pair = |k: isize| power(k - half_baud).sqrt() + power(k + half_baud).sqrt();
    let best = (-reach..=reach).max_by(|&a, &b| pair(a).total_cmp(&pair(b)))?;

    let mean = spectrum.iter().map(|s| s.mag_sq()).sum::<f32>() / FFT_LEN as f32;
    let line = pair(best) / 2.0;
    if line * line <= MIN_LINE_RATIO * mean {
        return None;
    }
    let (low, high) = (pair(best - 1), pair(best + 1));
    let bend = low - 2.0 * pair(best) + high;
    let fraction = if bend < 0.0 {
        0.5 * (low - high) / bend
    } else {
        0.0
    };
    Some((best as f32 + fraction) * bin_hz / 2.0)
}

/// Detects the symbols and calls `found` with each frame and the symbol it ended on.
fn slice(symbols: &[C32], mut found: impl FnMut(usize, &[u8])) {
    let mut deframer = Deframer::default();
    let mut sum = C32::default();
    let add = |sum: &mut C32, y: C32, sign: f32| {
        let q = mul(y, y);
        sum.re += sign * q.re;
        sum.im += sign * q.im;
    };
    let half = PHASE_SYMBOLS / 2;
    for &y in symbols.iter().take(half) {
        add(&mut sum, y, 1.0);
    }
    let mut reference = C32::new(1.0, 0.0);
    let (mut last_sign, mut last_level) = (false, false);
    for (k, &y) in symbols.iter().enumerate() {
        if let Some(&next) = symbols.get(k + half) {
            add(&mut sum, next, 1.0);
        }
        if k > half {
            add(&mut sum, symbols[k - half - 1], -1.0);
        }
        // The square root of the average square, on the side of the previous one.
        let norm = sum.mag_sq().sqrt();
        let mut root = C32::new(
            (0.5 * (norm + sum.re)).max(0.0).sqrt(),
            (0.5 * (norm - sum.re)).max(0.0).sqrt().copysign(sum.im),
        );
        if root.re * reference.re + root.im * reference.im < 0.0 {
            root = C32::new(-root.re, -root.im);
        }
        reference = root;
        // Two differences: from phase states to frequency symbols, then NRZI.
        let sign = y.re * root.re + y.im * root.im >= 0.0;
        let level = sign == last_sign;
        let bit = u8::from(level == last_level);
        last_sign = sign;
        last_level = level;
        if let Some(frame) = deframer.push(bit) {
            found(k, frame);
        }
    }
}

/// Whether the message type allows a frame of this many bytes.
fn plausible(frame: &[u8]) -> bool {
    let bits = frame.len() * 8;
    match get_bits_unsigned(frame, 0, 6) {
        1..=4 | 9 | 11 | 18 | 22 => bits == 168,
        5 => bits == 424,
        6 | 12 => (72..=1008).contains(&bits),
        7 | 13 => matches!(bits, 72 | 104 | 136 | 168),
        8 | 14 => (40..=1008).contains(&bits),
        10 => bits == 72,
        15 => (88..=160).contains(&bits),
        16 => matches!(bits, 96 | 144),
        17 => (80..=816).contains(&bits),
        19 => bits == 312,
        20 => (72..=160).contains(&bits),
        21 => (272..=360).contains(&bits),
        23 => bits == 160,
        24 => matches!(bits, 160 | 168),
        25 => bits <= 168,
        26 => bits <= 1064,
        27 => bits == 96,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(len: usize) -> Vec<f32> {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 40) as f32 / (1u64 << 23) as f32 - 1.0
            })
            .collect()
    }

    #[test]
    fn noise_gives_no_frames() {
        let mut receiver = IqReceiver::new();
        // A minute of noise.
        for chunk in noise(2 * 60 * DEMOD_SR_HZ as usize).chunks(960) {
            assert_eq!(receiver.push(chunk, DEMOD_SR_HZ), Vec::<Vec<u8>>::new());
        }
        assert!(receiver.buf.len() < 4_000);
    }

    #[test]
    fn frame_length_has_to_suit_the_message_type() {
        let frame = |msg_type: u8, bytes: usize| {
            let mut f = vec![0; bytes];
            f[0] = msg_type << 2;
            f
        };
        assert!(plausible(&frame(1, 21)));
        assert!(plausible(&frame(5, 53)));
        assert!(!plausible(&frame(1, 20)));
        assert!(!plausible(&frame(5, 21)));
        assert!(!plausible(&frame(0, 21)));
        assert!(!plausible(&frame(40, 21)));
    }
}
