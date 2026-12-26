//! Clean-room loopback-ready baseband IQ TX modulators:
//! - [`CwModulator`]: raised-cosine key shaping with standard PARIS WPM Morse timing
//! - [`FmModulator`]: phase-integrated NFM/WFM with peak deviation clamp
//! - [`AmModulator`]: envelope AM with modulation-index clamp and peak normalization
//! - [`SsbModulator`]: phasing USB/LSB via 63-tap antisymmetric Hilbert FIR
//!
//! Every modulator bounds output peak amplitude to `<= 1.0`, sanitizes non-finite
//! inputs, performs zero heap allocations in its hot path, and implements `reset()`.

use std::f32::consts::{PI, TAU};

use num_complex::Complex32;

use crate::demod::Sideband;

const HILBERT_PAIRS: usize = 16;
const HILBERT_LEN: usize = HILBERT_PAIRS * 4 - 1; // 63 taps (odd, antisymmetric)
const HILBERT_CENTER: usize = HILBERT_LEN / 2; // 31

#[inline]
fn sanitize_audio(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

#[inline]
fn clamp_unit_iq(s: Complex32) -> Complex32 {
    if !s.re.is_finite() || !s.im.is_finite() {
        return Complex32::new(0.0, 0.0);
    }
    let re = f64::from(s.re);
    let im = f64::from(s.im);
    let mag_sq = re * re + im * im;
    if !mag_sq.is_finite() {
        return Complex32::new(0.0, 0.0);
    }
    if mag_sq > 1.0 {
        let inv = mag_sq.sqrt().recip();
        Complex32::new((re * inv) as f32, (im * inv) as f32)
    } else {
        s
    }
}

#[inline]
fn wrap_tau(mut phase: f32) -> f32 {
    if !phase.is_finite() {
        return 0.0;
    }
    if phase >= TAU {
        phase -= TAU;
    } else if phase <= -TAU {
        phase += TAU;
    }
    if phase.abs() > TAU {
        phase.rem_euclid(TAU)
    } else {
        phase
    }
}

#[inline]
fn safe_phase_inc(freq_hz: f32, sample_rate_hz: f32) -> f32 {
    if !freq_hz.is_finite() || !sample_rate_hz.is_finite() || sample_rate_hz <= 0.0 {
        return 0.0;
    }
    let cycles = (f64::from(freq_hz) / f64::from(sample_rate_hz)).rem_euclid(1.0);
    if cycles.is_finite() {
        (cycles * std::f64::consts::TAU) as f32
    } else {
        0.0
    }
}

/// CW (Morse) baseband IQ modulator with raised-cosine key shaping and WPM timing.
#[derive(Debug, Clone)]
pub struct CwModulator {
    sample_rate_hz: f32,
    wpm: f32,
    dit_samples: usize,
    rise_fall_secs: f32,
    ramp_step: f32,
    ramp: f32,
    key_down: bool,
    amplitude: f32,
    phase: f32,
    phase_inc: f32,
}

impl CwModulator {
    /// Create a CW modulator with raised-cosine edge shaping.
    pub fn new(sample_rate_hz: f32, wpm: f32, tone_offset_hz: f32, rise_fall_secs: f32) -> Self {
        let sr = if sample_rate_hz.is_finite() {
            sample_rate_hz.max(1.0)
        } else {
            1.0
        };
        let wpm = if wpm.is_finite() {
            wpm.clamp(5.0, 60.0)
        } else {
            20.0
        };
        let rise_fall = if rise_fall_secs.is_finite() {
            rise_fall_secs.clamp(0.0, 0.05)
        } else {
            0.005
        };
        let ramp_step = if rise_fall <= 0.0 {
            1.0
        } else {
            (1.0 / (rise_fall * sr)).clamp(1.0e-6, 1.0)
        };
        let offset = if tone_offset_hz.is_finite() {
            tone_offset_hz
        } else {
            0.0
        };
        Self {
            sample_rate_hz: sr,
            wpm,
            dit_samples: Self::compute_dit_samples(sr, wpm),
            rise_fall_secs: rise_fall,
            ramp_step,
            ramp: 0.0,
            key_down: false,
            amplitude: 1.0,
            phase: 0.0,
            phase_inc: safe_phase_inc(offset, sr),
        }
    }

    /// Standard CW modulator centered at DC with 5 ms raised-cosine key shaping.
    pub fn standard(sample_rate_hz: f32, wpm: f32) -> Self {
        Self::new(sample_rate_hz, wpm, 0.0, 0.005)
    }

    fn compute_dit_samples(sample_rate_hz: f32, wpm: f32) -> usize {
        ((1.2 / wpm) * sample_rate_hz).round().max(1.0) as usize
    }

    pub fn wpm(&self) -> f32 {
        self.wpm
    }

    pub fn set_wpm(&mut self, wpm: f32) {
        self.wpm = if wpm.is_finite() {
            wpm.clamp(5.0, 60.0)
        } else {
            20.0
        };
        self.dit_samples = Self::compute_dit_samples(self.sample_rate_hz, self.wpm);
    }

    pub fn dit_samples(&self) -> usize {
        self.dit_samples
    }

    pub fn rise_fall_secs(&self) -> f32 {
        self.rise_fall_secs
    }

    pub fn set_tone_offset_hz(&mut self, offset_hz: f32) {
        self.phase_inc = safe_phase_inc(offset_hz, self.sample_rate_hz);
    }

    pub fn set_amplitude(&mut self, amplitude: f32) {
        self.amplitude = if amplitude.is_finite() {
            amplitude.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    pub fn set_key_down(&mut self, down: bool) {
        self.key_down = down;
    }

    pub fn is_key_down(&self) -> bool {
        self.key_down
    }

    /// Current raised-cosine envelope value in `[0.0, 1.0]`.
    pub fn current_envelope(&self) -> f32 {
        0.5 * (1.0 - (PI * self.ramp).cos())
    }

    /// Reset carrier phase and key-shaping envelope state.
    pub fn reset(&mut self) {
        self.ramp = 0.0;
        self.key_down = false;
        self.phase = 0.0;
    }

    #[inline]
    fn next_sample(&mut self, key_down: bool) -> Complex32 {
        self.key_down = key_down;
        if key_down {
            self.ramp = (self.ramp + self.ramp_step).min(1.0);
        } else {
            self.ramp = (self.ramp - self.ramp_step).max(0.0);
        }
        let env = self.amplitude * self.current_envelope();
        let (sin_p, cos_p) = self.phase.sin_cos();
        self.phase = wrap_tau(self.phase + self.phase_inc);
        clamp_unit_iq(Complex32::new(env * cos_p, env * sin_p))
    }

    /// Hold `key_down` across `out` with raised-cosine edge shaping (zero allocations).
    pub fn process_key(&mut self, key_down: bool, out: &mut [Complex32]) -> usize {
        for slot in out.iter_mut() {
            *slot = self.next_sample(key_down);
        }
        out.len()
    }

    /// Modulate a slice of per-sample key gates into `out` (zero allocations).
    pub fn process_gates(&mut self, key_gates: &[bool], out: &mut [Complex32]) -> usize {
        let n = key_gates.len().min(out.len());
        for i in 0..n {
            out[i] = self.next_sample(key_gates[i]);
        }
        n
    }

    /// Compute the exact sample count required to encode `text` at the current WPM.
    pub fn morse_sample_len(&self, text: &str) -> usize {
        Self::morse_dit_count(text).saturating_mul(self.dit_samples)
    }

    fn morse_dit_count(text: &str) -> usize {
        let mut dits = 0_usize;
        let mut after_char = false;
        let mut pending_word_gap = false;

        for ch in text.chars() {
            if ch.is_whitespace() {
                if after_char {
                    pending_word_gap = true;
                }
                continue;
            }
            let Some(pattern) = morse_pattern(ch) else {
                continue;
            };
            if pending_word_gap {
                dits += 7;
                pending_word_gap = false;
            } else if after_char {
                dits += 3;
            }
            for (ei, sym) in pattern.bytes().enumerate() {
                if ei > 0 {
                    dits += 1;
                }
                dits += if sym == b'-' { 3 } else { 1 };
            }
            after_char = true;
        }
        dits
    }

    /// Encode ASCII Morse `text` into `out` using PARIS timing (zero allocations).
    ///
    /// Returns the number of IQ samples written (truncated cleanly if `out` is shorter).
    pub fn encode_morse_text(&mut self, text: &str, out: &mut [Complex32]) -> usize {
        let mut pos = 0_usize;
        let mut after_char = false;
        let mut pending_word_gap = false;

        let mut emit = |modulator: &mut Self, down: bool, dits: usize| {
            let count = dits.saturating_mul(modulator.dit_samples);
            for _ in 0..count {
                if pos >= out.len() {
                    return false;
                }
                out[pos] = modulator.next_sample(down);
                pos += 1;
            }
            true
        };

        for ch in text.chars() {
            if ch.is_whitespace() {
                if after_char {
                    pending_word_gap = true;
                }
                continue;
            }
            let Some(pattern) = morse_pattern(ch) else {
                continue;
            };
            if pending_word_gap {
                if !emit(self, false, 7) {
                    return pos;
                }
                pending_word_gap = false;
            } else if after_char && !emit(self, false, 3) {
                return pos;
            }
            for (ei, sym) in pattern.bytes().enumerate() {
                if ei > 0 && !emit(self, false, 1) {
                    return pos;
                }
                let dur = if sym == b'-' { 3 } else { 1 };
                if !emit(self, true, dur) {
                    return pos;
                }
            }
            after_char = true;
        }
        pos
    }
}

fn morse_pattern(ch: char) -> Option<&'static str> {
    match ch.to_ascii_uppercase() {
        'A' => Some(".-"),
        'B' => Some("-..."),
        'C' => Some("-.-."),
        'D' => Some("-.."),
        'E' => Some("."),
        'F' => Some("..-."),
        'G' => Some("--."),
        'H' => Some("...."),
        'I' => Some(".."),
        'J' => Some(".---"),
        'K' => Some("-.-"),
        'L' => Some(".-.."),
        'M' => Some("--"),
        'N' => Some("-."),
        'O' => Some("---"),
        'P' => Some(".--."),
        'Q' => Some("--.-"),
        'R' => Some(".-."),
        'S' => Some("..."),
        'T' => Some("-"),
        'U' => Some("..-"),
        'V' => Some("...-"),
        'W' => Some(".--"),
        'X' => Some("-..-"),
        'Y' => Some("-.--"),
        'Z' => Some("--.."),
        '0' => Some("-----"),
        '1' => Some(".----"),
        '2' => Some("..---"),
        '3' => Some("...--"),
        '4' => Some("....-"),
        '5' => Some("....."),
        '6' => Some("-...."),
        '7' => Some("--..."),
        '8' => Some("---.."),
        '9' => Some("----."),
        '.' => Some(".-.-.-"),
        ',' => Some("--..--"),
        '?' => Some("..--.."),
        '/' => Some("-..-."),
        '=' => Some("-...-"),
        '-' => Some("-....-"),
        _ => None,
    }
}

/// Phase-integrated FM modulator (NFM/WFM) with strict peak frequency-deviation clamp.
#[derive(Debug, Clone)]
pub struct FmModulator {
    sample_rate_hz: f32,
    max_deviation_hz: f32,
    phase_gain: f32,
    amplitude: f32,
    phase: f32,
}

impl FmModulator {
    /// Create an FM modulator with peak deviation clamped to `[0, 0.45 * sample_rate_hz]`.
    pub fn new(sample_rate_hz: f32, max_deviation_hz: f32) -> Self {
        let sr = if sample_rate_hz.is_finite() {
            sample_rate_hz.max(1.0)
        } else {
            1.0
        };
        let dev = Self::clamp_dev(sr, max_deviation_hz);
        Self {
            sample_rate_hz: sr,
            max_deviation_hz: dev,
            phase_gain: (std::f64::consts::TAU * f64::from(dev) / f64::from(sr)) as f32,
            amplitude: 1.0,
            phase: 0.0,
        }
    }

    /// Standard narrowband FM modulator (`±5 kHz` peak deviation).
    pub fn nfm(sample_rate_hz: f32) -> Self {
        Self::new(sample_rate_hz, 5_000.0)
    }

    /// Standard wideband broadcast FM modulator (`±75 kHz` peak deviation).
    pub fn wfm(sample_rate_hz: f32) -> Self {
        Self::new(sample_rate_hz, 75_000.0)
    }

    fn clamp_dev(sample_rate_hz: f32, dev_hz: f32) -> f32 {
        if dev_hz.is_finite() {
            dev_hz.clamp(0.0, sample_rate_hz * 0.45)
        } else {
            0.0
        }
    }

    pub fn max_deviation_hz(&self) -> f32 {
        self.max_deviation_hz
    }

    pub fn set_max_deviation_hz(&mut self, max_deviation_hz: f32) {
        self.max_deviation_hz = Self::clamp_dev(self.sample_rate_hz, max_deviation_hz);
        self.phase_gain = (std::f64::consts::TAU * f64::from(self.max_deviation_hz)
            / f64::from(self.sample_rate_hz)) as f32;
    }

    pub fn set_amplitude(&mut self, amplitude: f32) {
        self.amplitude = if amplitude.is_finite() {
            amplitude.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    /// Reset integrated carrier phase.
    pub fn reset(&mut self) {
        self.phase = 0.0;
    }

    /// Modulate normalized audio samples (`[-1.0, 1.0]`) into complex IQ (zero allocations).
    pub fn process(&mut self, audio: &[f32], out: &mut [Complex32]) -> usize {
        let n = audio.len().min(out.len());
        for i in 0..n {
            let x = sanitize_audio(audio[i]);
            self.phase = wrap_tau(self.phase + self.phase_gain * x);
            let (sin_p, cos_p) = self.phase.sin_cos();
            out[i] = clamp_unit_iq(Complex32::new(
                self.amplitude * cos_p,
                self.amplitude * sin_p,
            ));
        }
        n
    }
}

/// Envelope AM modulator with modulation-index clamp `[0.0, 1.0]` and peak normalization.
#[derive(Debug, Clone)]
pub struct AmModulator {
    sample_rate_hz: f32,
    mod_index: f32,
    inv_peak: f32,
    amplitude: f32,
    phase: f32,
    phase_inc: f32,
}

impl AmModulator {
    /// Create an AM modulator with `mod_index` clamped to `[0.0, 1.0]`.
    pub fn new(sample_rate_hz: f32, mod_index: f32) -> Self {
        let sr = if sample_rate_hz.is_finite() {
            sample_rate_hz.max(1.0)
        } else {
            1.0
        };
        let m = if mod_index.is_finite() {
            mod_index.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Self {
            sample_rate_hz: sr,
            mod_index: m,
            inv_peak: 1.0 / (1.0 + m),
            amplitude: 1.0,
            phase: 0.0,
            phase_inc: 0.0,
        }
    }

    /// Standard AM modulator with `0.8` modulation index.
    pub fn standard(sample_rate_hz: f32) -> Self {
        Self::new(sample_rate_hz, 0.8)
    }

    pub fn mod_index(&self) -> f32 {
        self.mod_index
    }

    pub fn set_mod_index(&mut self, mod_index: f32) {
        self.mod_index = if mod_index.is_finite() {
            mod_index.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.inv_peak = 1.0 / (1.0 + self.mod_index);
    }

    pub fn set_amplitude(&mut self, amplitude: f32) {
        self.amplitude = if amplitude.is_finite() {
            amplitude.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    pub fn set_carrier_offset_hz(&mut self, offset_hz: f32) {
        self.phase_inc = safe_phase_inc(offset_hz, self.sample_rate_hz);
    }

    /// Reset carrier phase oscillator.
    pub fn reset(&mut self) {
        self.phase = 0.0;
    }

    /// Modulate normalized audio samples (`[-1.0, 1.0]`) into complex IQ (zero allocations).
    pub fn process(&mut self, audio: &[f32], out: &mut [Complex32]) -> usize {
        let n = audio.len().min(out.len());
        for i in 0..n {
            let x = sanitize_audio(audio[i]);
            let env = self.amplitude * (1.0 + self.mod_index * x) * self.inv_peak;
            let (sin_p, cos_p) = self.phase.sin_cos();
            self.phase = wrap_tau(self.phase + self.phase_inc);
            out[i] = clamp_unit_iq(Complex32::new(env * cos_p, env * sin_p));
        }
        n
    }
}

/// Phasing SSB modulator (USB/LSB) using a 63-tap antisymmetric Hamming-windowed Hilbert FIR.
///
/// Only the 16 odd-indexed taps are non-zero, performing zero heap allocations in `process`.
#[derive(Debug, Clone)]
pub struct SsbModulator {
    sideband: Sideband,
    amplitude: f32,
    taps: [f32; HILBERT_PAIRS],
    hist: [f32; HILBERT_LEN],
    idx: usize,
}

impl SsbModulator {
    /// Create a phasing SSB modulator for `sideband` (`Usb` or `Lsb`).
    pub fn new(sideband: Sideband) -> Self {
        let mut taps = [0.0_f32; HILBERT_PAIRS];
        let half_span = (HILBERT_LEN - 1) as f32 * 0.5;
        for (k, tap) in taps.iter_mut().enumerate() {
            let d = (2 * k + 1) as f32;
            let ideal = 2.0 / (PI * d);
            let win = 0.54 + 0.46 * (PI * d / half_span).cos();
            *tap = ideal * win;
        }
        Self {
            sideband,
            amplitude: 1.0,
            taps,
            hist: [0.0; HILBERT_LEN],
            idx: 0,
        }
    }

    pub fn sideband(&self) -> Sideband {
        self.sideband
    }

    pub fn set_sideband(&mut self, sideband: Sideband) {
        self.sideband = sideband;
    }

    pub fn set_amplitude(&mut self, amplitude: f32) {
        self.amplitude = if amplitude.is_finite() {
            amplitude.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    /// Clear FIR delay-line history.
    pub fn reset(&mut self) {
        self.hist = [0.0; HILBERT_LEN];
        self.idx = 0;
    }

    /// Generate analytic USB or LSB complex IQ samples from real audio (zero allocations).
    pub fn process(&mut self, audio: &[f32], out: &mut [Complex32]) -> usize {
        let n = audio.len().min(out.len());
        let sign = match self.sideband {
            Sideband::Usb => 1.0_f32,
            Sideband::Lsb => -1.0_f32,
        };
        for i in 0..n {
            self.hist[self.idx] = sanitize_audio(audio[i]);
            let center = (self.idx + HILBERT_LEN - HILBERT_CENTER) % HILBERT_LEN;
            let i_del = self.hist[center];

            let mut q_hilb = 0.0_f32;
            for k in 0..HILBERT_PAIRS {
                let d = 2 * k + 1;
                let past = self.hist[(center + HILBERT_LEN - d) % HILBERT_LEN];
                let future = self.hist[(center + d) % HILBERT_LEN];
                q_hilb += self.taps[k] * (past - future);
            }

            let s = Complex32::new(self.amplitude * i_del, self.amplitude * sign * q_hilb);
            out[i] = clamp_unit_iq(s);
            self.idx = (self.idx + 1) % HILBERT_LEN;
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auto_id::{identify_with_spectrum, SignalMode};
    use crate::demod::{AmDemod, AmMode, CwDemod, NfmConfig, NfmDemod, SsbDemod, WfmDemod};
    use crate::{SpectrumConfig, SpectrumEngine, WindowType};

    fn rms_f32(s: &[f32]) -> f32 {
        let sum: f32 = s.iter().map(|x| x * x).sum();
        (sum / (s.len().max(1) as f32)).sqrt()
    }

    fn max_norm(iq: &[Complex32]) -> f32 {
        iq.iter().map(|s| s.norm()).fold(0.0_f32, f32::max)
    }

    fn id_mode(iq: &[Complex32], sr: f32) -> SignalMode {
        let mut spec = SpectrumEngine::new(SpectrumConfig {
            fft_size: 1024,
            window: WindowType::Hann,
            avg_alpha: 0.0,
            offset_db: 0.0,
        });
        identify_with_spectrum(iq, sr, &mut spec).top_mode()
    }

    #[test]
    fn cw_modulator_shapes_edges_times_morse_and_roundtrips() {
        let sr = 12_000.0_f32;
        let mut cw = CwModulator::new(sr, 20.0, 0.0, 0.005);
        assert_eq!(cw.dit_samples(), 720); // 1.2 / 20 * 12000

        let total = cw.morse_sample_len("CQ");
        // C = -.-. (3+1+1+1+3+1+1 = 11), gap (3), Q = --.- (3+1+3+1+1+1+3 = 13) => 27 dits
        assert_eq!(total, 27 * 720);

        let mut iq = vec![Complex32::new(0.0, 0.0); total];
        let written = cw.encode_morse_text("CQ", &mut iq);
        assert_eq!(written, total);
        assert!(max_norm(&iq) <= 1.0 + 1.0e-6);

        // Raised-cosine shaping starts smoothly from near zero rather than stepping straight to 1.0.
        assert!(iq[0].norm() < 0.05);
        // Steady middle of the first dash should reach full amplitude.
        assert!(iq[1000].norm() > 0.99);

        // Round-trip through CwDemod produces audible pitch tone during keyed intervals.
        let mut demod = CwDemod::new(sr, 700.0, 400.0);
        let mut audio = vec![0.0_f32; total];
        demod.process(&iq, &mut audio);
        assert!(rms_f32(&audio[300..1_800]) > 0.5);
        assert!(rms_f32(&audio[2_400..2_700]) < 0.1);

        // Continuous key-down round-trips as CW through Auto-ID.
        cw.reset();
        let mut steady = vec![Complex32::new(0.0, 0.0); 4096];
        cw.process_key(true, &mut steady);
        assert!(max_norm(&steady) <= 1.0 + 1.0e-6);
        assert_eq!(id_mode(&steady, sr), SignalMode::Cw);

        // Keyed Morse IQ also classifies as CW via Auto-ID.
        assert_eq!(id_mode(&iq[..8_192.min(iq.len())], sr), SignalMode::Cw);
    }

    #[test]
    fn fm_modulator_clamps_deviation_and_roundtrips_nfm_wfm() {
        let sr = 48_000.0_f32;
        let n = 8_192_usize;
        let audio_in: Vec<f32> = (0..n)
            .map(|i| 0.5 * (TAU * 1_000.0 * (i as f32) / sr).sin())
            .collect();

        let mut nfm_tx = FmModulator::nfm(sr);
        let mut iq = vec![Complex32::new(0.0, 0.0); n];
        nfm_tx.process(&audio_in, &mut iq);
        assert!(max_norm(&iq) <= 1.0 + 1.0e-6);
        assert_eq!(id_mode(&iq, sr), SignalMode::Nfm);

        let mut nfm_rx = NfmDemod::new(NfmConfig {
            squelch_threshold_dbfs: -30.0,
            ..NfmConfig::standard(sr)
        });
        let mut audio_out = vec![0.0_f32; n];
        let stats = nfm_rx.process(&iq, &mut audio_out);
        assert!(stats.squelch_open);
        let est_amp = rms_f32(&audio_out[2_000..]) * std::f32::consts::SQRT_2;
        assert!((est_amp - 0.5).abs() < 0.08, "NFM amp={est_amp}");

        // Peak deviation clamp keeps excessive audio bounded strictly at ±max_dev.
        let mut clamp_tx = FmModulator::new(sr, 5_000.0);
        let overdriven = vec![10.0_f32; 256];
        let mut od_iq = vec![Complex32::new(0.0, 0.0); 256];
        clamp_tx.process(&overdriven, &mut od_iq);
        assert!(max_norm(&od_iq) <= 1.0 + 1.0e-6);
        let dphi = (od_iq[10] * od_iq[9].conj())
            .im
            .atan2((od_iq[10] * od_iq[9].conj()).re);
        let inst_hz = dphi * sr / TAU;
        assert!((inst_hz - 5_000.0).abs() < 2.0, "inst_hz={inst_hz}");

        // WFM round-trip.
        let wfm_sr = 240_000.0_f32;
        let wn = 16_384_usize;
        let wfm_audio: Vec<f32> = (0..wn)
            .map(|i| 0.5 * (TAU * 1_000.0 * (i as f32) / wfm_sr).sin())
            .collect();
        let mut wfm_tx = FmModulator::wfm(wfm_sr);
        let mut wfm_iq = vec![Complex32::new(0.0, 0.0); wn];
        wfm_tx.process(&wfm_audio, &mut wfm_iq);
        assert!(max_norm(&wfm_iq) <= 1.0 + 1.0e-6);
        assert_eq!(id_mode(&wfm_iq, wfm_sr), SignalMode::Wfm);

        let mut wfm_rx = WfmDemod::broadcast_eu(wfm_sr);
        let mut wfm_out = vec![0.0_f32; wn];
        wfm_rx.process(&wfm_iq, &mut wfm_out);
        let wamp = rms_f32(&wfm_out[4_000..]) * std::f32::consts::SQRT_2;
        assert!((wamp - 0.5).abs() < 0.08, "WFM amp={wamp}");
    }

    #[test]
    fn am_modulator_clamps_index_bounds_peak_and_roundtrips() {
        let sr = 48_000.0_f32;
        let n = 16_384_usize;
        let mut am_tx = AmModulator::new(sr, 2.5); // clamped to 1.0
        assert!((am_tx.mod_index() - 1.0).abs() < 1.0e-6);
        am_tx.set_mod_index(0.7);
        am_tx.set_carrier_offset_hz(100.0);

        let audio_in: Vec<f32> = (0..n)
            .map(|i| (TAU * 1_000.0 * (i as f32) / sr).sin())
            .collect();
        let mut iq = vec![Complex32::new(0.0, 0.0); n];
        am_tx.process(&audio_in, &mut iq);
        assert!(max_norm(&iq) <= 1.0 + 1.0e-6);
        assert_eq!(id_mode(&iq, sr), SignalMode::Am);

        let mut sam = AmDemod::new(sr, 4_000.0, AmMode::Synchronous);
        let mut out = vec![0.0_f32; n];
        sam.process(&iq, &mut out);
        assert!(sam.is_carrier_locked());
        assert!((sam.carrier_offset_hz() - 100.0).abs() < 5.0);
        let expected_rms = (0.7 / 1.7) / std::f32::consts::SQRT_2;
        assert!((rms_f32(&out[8_000..]) - expected_rms).abs() < 0.06);
    }

    #[test]
    fn ssb_modulator_usb_lsb_roundtrip_and_bound_peak() {
        let sr = 12_000.0_f32;
        let n = 4_096_usize;
        let audio: Vec<f32> = (0..n)
            .map(|i| 0.8 * (TAU * 1_000.0 * (i as f32) / sr).sin())
            .collect();

        let mut usb_tx = SsbModulator::new(Sideband::Usb);
        let mut lsb_tx = SsbModulator::new(Sideband::Lsb);
        let mut usb_iq = vec![Complex32::new(0.0, 0.0); n];
        let mut lsb_iq = vec![Complex32::new(0.0, 0.0); n];
        usb_tx.process(&audio, &mut usb_iq);
        lsb_tx.process(&audio, &mut lsb_iq);
        assert!(max_norm(&usb_iq) <= 1.0 + 1.0e-6);
        assert!(max_norm(&lsb_iq) <= 1.0 + 1.0e-6);

        let mut usb_rx = SsbDemod::new(sr, Sideband::Usb, 3_000.0);
        let mut lsb_rx = SsbDemod::new(sr, Sideband::Lsb, 3_000.0);
        let mut matched = vec![0.0_f32; n];
        let mut wrong = vec![0.0_f32; n];

        usb_rx.process(&usb_iq, &mut matched);
        usb_rx.reset();
        usb_rx.process(&lsb_iq, &mut wrong);
        let usb_rej_db =
            20.0 * (rms_f32(&matched[512..]) / rms_f32(&wrong[512..]).max(1.0e-7)).log10();
        assert!(usb_rej_db > 35.0, "USB rejection={usb_rej_db} dB");

        lsb_rx.process(&lsb_iq, &mut matched);
        lsb_rx.reset();
        lsb_rx.process(&usb_iq, &mut wrong);
        let lsb_rej_db =
            20.0 * (rms_f32(&matched[512..]) / rms_f32(&wrong[512..]).max(1.0e-7)).log10();
        assert!(lsb_rej_db > 35.0, "LSB rejection={lsb_rej_db} dB");

        // Multi-tone USB generated by SsbModulator classifies as SSB via Auto-ID.
        let mt_sr = 12_000.0_f32;
        let mt_audio: Vec<f32> = (0..n)
            .map(|i| {
                let t = (i as f32) / mt_sr;
                0.22 * (TAU * 400.0 * t).sin()
                    + 0.22 * (TAU * 900.0 * t).sin()
                    + 0.22 * (TAU * 1_500.0 * t).sin()
                    + 0.22 * (TAU * 2_200.0 * t).sin()
            })
            .collect();
        let mut mt_tx = SsbModulator::new(Sideband::Usb);
        let mut mt_iq = vec![Complex32::new(0.0, 0.0); n];
        mt_tx.process(&mt_audio, &mut mt_iq);
        assert!(max_norm(&mt_iq) <= 1.0 + 1.0e-6);
        assert_eq!(id_mode(&mt_iq[256..], mt_sr), SignalMode::Ssb);

        // Worst-case step input must still clamp norm <= 1.0 (Hilbert overshoot safety).
        usb_tx.reset();
        let step: Vec<f32> = (0..512).map(|i| if i < 256 { -1.0 } else { 1.0 }).collect();
        let mut step_iq = vec![Complex32::new(0.0, 0.0); 512];
        usb_tx.process(&step, &mut step_iq);
        assert!(max_norm(&step_iq) <= 1.0 + 1.0e-6);
    }

    #[test]
    fn modulators_handle_empty_and_non_finite_inputs_and_reset() {
        let mut cw = CwModulator::standard(48_000.0, f32::NAN);
        let mut fm = FmModulator::new(48_000.0, f32::INFINITY);
        let mut am = AmModulator::new(48_000.0, f32::NAN);
        let mut ssb = SsbModulator::new(Sideband::Usb);

        let bad = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1.0e9, -1.0e9];
        let mut out = vec![Complex32::new(0.0, 0.0); bad.len()];

        assert_eq!(cw.encode_morse_text("", &mut []), 0);
        assert_eq!(fm.process(&[], &mut out), 0);
        assert_eq!(am.process(&[], &mut out), 0);
        assert_eq!(ssb.process(&[], &mut out), 0);

        fm.process(&bad, &mut out);
        assert!(out.iter().all(|s| s.re.is_finite() && s.im.is_finite()));
        assert!(max_norm(&out) <= 1.0 + 1.0e-6);

        am.process(&bad, &mut out);
        assert!(out.iter().all(|s| s.re.is_finite() && s.im.is_finite()));
        assert!(max_norm(&out) <= 1.0 + 1.0e-6);

        ssb.process(&bad, &mut out);
        assert!(out.iter().all(|s| s.re.is_finite() && s.im.is_finite()));
        assert!(max_norm(&out) <= 1.0 + 1.0e-6);

        cw.reset();
        fm.reset();
        am.reset();
        ssb.reset();
        assert!(!cw.is_key_down());
        assert_eq!(cw.current_envelope(), 0.0);

        // Zero sample rate and extreme frequency/deviation parameters must remain finite and unit-bounded.
        let mut cw_ext = CwModulator::new(0.0, 0.0, f32::MAX, f32::INFINITY);
        let mut fm_ext = FmModulator::new(f32::MAX, f32::MAX);
        let mut am_ext = AmModulator::new(0.0, f32::INFINITY);
        am_ext.set_carrier_offset_hz(f32::MAX);
        let mut one = [Complex32::new(0.0, 0.0); 1];
        for _ in 0..8 {
            assert_eq!(cw_ext.process_key(true, &mut one), 1);
            assert!(
                one[0].re.is_finite() && one[0].im.is_finite() && one[0].norm() <= 1.0 + 1.0e-6
            );
            assert_eq!(fm_ext.process(&[0.5], &mut one), 1);
            assert!(
                one[0].re.is_finite() && one[0].im.is_finite() && one[0].norm() <= 1.0 + 1.0e-6
            );
            assert_eq!(am_ext.process(&[0.5], &mut one), 1);
            assert!(
                one[0].re.is_finite() && one[0].im.is_finite() && one[0].norm() <= 1.0 + 1.0e-6
            );
            assert_eq!(ssb.process(&[0.5], &mut one), 1);
            assert!(
                one[0].re.is_finite() && one[0].im.is_finite() && one[0].norm() <= 1.0 + 1.0e-6
            );
        }

        // clamp_unit_iq preserves direction on extreme finite values (no inf norm_sqr collapse to 0).
        let clamped = clamp_unit_iq(Complex32::new(f32::MAX, f32::MAX));
        assert!((clamped.re - std::f32::consts::FRAC_1_SQRT_2).abs() < 1.0e-5);
        assert!((clamped.im - std::f32::consts::FRAC_1_SQRT_2).abs() < 1.0e-5);
        assert_eq!(
            clamp_unit_iq(Complex32::new(f32::NAN, 1.0)),
            Complex32::new(0.0, 0.0)
        );
        assert_eq!(
            clamp_unit_iq(Complex32::new(f32::INFINITY, 0.0)),
            Complex32::new(0.0, 0.0)
        );
    }
}
