//! Clean-room VHF Omnidirectional Range (VOR) bearing decoder (ICAO Annex 10).
//!
//! Verified against deterministic synthetic composite baseband fixtures
//! (`DecoderStatus::Experimental`):
//! - 30 Hz AM variable signal phase & SNR extraction (exact integer-cycle Goertzel DFT).
//! - 9960 Hz FM subcarrier downconversion, linear-phase Hamming-sinc lowpass filtering,
//!   conjugate-product FM discrimination (±480 Hz nominal deviation), and delay-compensated
//!   30 Hz reference phase & SNR extraction.
//! - Phase-difference magnetic bearing calculation (`0.0..360.0°`).
//! - 1020 Hz Morse station ID envelope detection & ITU decoding (reusing [`crate::cw::lookup_morse`]).
//! - Signal-quality gating rejecting noise, unmodulated carriers, and off-deviation subcarriers.
//!
//! Pending real-world VHF AM receiver capture parity and multipath/Doppler-VOR field testing.

use std::f64::consts::{PI, TAU};

use crate::cw::lookup_morse;
use crate::{DecodedEvent, DecoderSpec, StreamingDecoder};

/// 30 Hz reference / variable tone frequency.
pub const TONE_30HZ: f64 = 30.0;
/// 9960 Hz FM subcarrier frequency.
pub const SUBCARRIER_9960HZ: f64 = 9_960.0;
/// Nominal FM subcarrier peak deviation (±480 Hz).
pub const SUBCARRIER_DEV_HZ: f64 = 480.0;
/// Station Morse identifier tone frequency (1020 Hz).
pub const ID_TONE_HZ: f64 = 1_020.0;
/// Minimum audio sample rate required to represent the `9960 + 480 = 10440 Hz` subcarrier.
pub const MIN_COMPOSITE_SR_HZ: u32 = 22_050;

/// Single-frequency complex DFT `(re, im)` and normalized magnitude at `freq_hz`.
fn tone_dft(signal: &[f32], freq_hz: f64, sample_rate_hz: f64) -> (f64, f64, f64) {
    if signal.is_empty() || !sample_rate_hz.is_finite() || sample_rate_hz <= 0.0 {
        return (0.0, 0.0, 0.0);
    }
    let mut re = 0.0f64;
    let mut im = 0.0f64;
    let step = TAU * freq_hz / sample_rate_hz;
    for (i, &x) in signal.iter().enumerate() {
        let (s, c) = (step * i as f64).sin_cos();
        re += f64::from(x) * c;
        im -= f64::from(x) * s;
    }
    let n = signal.len() as f64;
    let mag = (re * re + im * im).sqrt() * 2.0 / n;
    (re, im, mag)
}

/// Computes the 30 Hz complex DFT phase (radians) of a real signal buffer.
fn tone_phase_30hz(signal: &[f32], sample_rate_hz: f64) -> f64 {
    let (re, im, _) = tone_dft(signal, TONE_30HZ, sample_rate_hz);
    im.atan2(re)
}

/// Estimates magnetic bearing in degrees `[0.0, 360.0)` from equal-length
/// 30 Hz reference and 30 Hz variable signals.
pub fn estimate_bearing_deg(
    ref_30hz: &[f32],
    var_30hz: &[f32],
    sample_rate_hz: u32,
) -> Option<f32> {
    let n = ref_30hz.len().min(var_30hz.len());
    if n < 32
        || sample_rate_hz == 0
        || !ref_30hz[..n].iter().all(|x| x.is_finite())
        || !var_30hz[..n].iter().all(|x| x.is_finite())
    {
        return None;
    }
    let sr = f64::from(sample_rate_hz);
    let phi_ref = tone_phase_30hz(&ref_30hz[..n], sr);
    let phi_var = tone_phase_30hz(&var_30hz[..n], sr);
    let mut diff_deg = (phi_ref - phi_var).to_degrees().rem_euclid(360.0);
    if !diff_deg.is_finite() {
        return None;
    }
    if diff_deg >= 360.0 {
        diff_deg = 0.0;
    }
    let out = diff_deg as f32;
    Some(if out >= 360.0 { 0.0 } else { out })
}

/// Designs an odd-length Hamming-windowed sinc lowpass FIR filter (unit DC gain).
fn design_lpf_fir(taps: usize, cutoff_hz: f64, sample_rate_hz: f64) -> Vec<f32> {
    let m = if taps % 2 == 0 { taps + 1 } else { taps };
    let mid = (m / 2) as f64;
    let fc = (cutoff_hz / sample_rate_hz).clamp(0.001, 0.49);
    let mut h = Vec::with_capacity(m);
    let mut sum = 0.0f64;
    for n in 0..m {
        let x = n as f64 - mid;
        let sinc = if x.abs() < 1e-9 {
            2.0 * fc
        } else {
            (TAU * fc * x).sin() / (PI * x)
        };
        let win = 0.54 - 0.46 * (TAU * n as f64 / (m - 1) as f64).cos();
        let coeff = sinc * win;
        h.push(coeff);
        sum += coeff;
    }
    h.into_iter().map(|c| (c / sum) as f32).collect()
}

/// Decoded VOR measurement from a composite baseband audio window.
#[derive(Debug, Clone, PartialEq)]
pub struct VorReading {
    /// Magnetic bearing in degrees `[0.0, 360.0)`.
    pub bearing_deg: f32,
    /// Decoded 1020 Hz Morse station identifier, if present in the window.
    pub station_id: Option<String>,
    /// 30 Hz AM variable signal SNR (dB) against neighboring frequencies.
    pub am_30hz_snr_db: f32,
    /// 9960 Hz FM subcarrier carrier-to-noise ratio (dB).
    pub subcarrier_snr_db: f32,
    /// Demodulated 30 Hz FM reference tone SNR (dB).
    pub ref_30hz_snr_db: f32,
    /// Measured peak deviation of the 30 Hz FM reference tone (Hz; nominal ~480 Hz).
    pub fm_deviation_hz: f32,
    /// Normalized overall quality score in `[0.0, 1.0]`.
    pub carrier_quality: f32,
}

/// Computes local SNR (dB) of a 30 Hz tone against nearby sideband frequencies.
fn tone_30hz_snr_db(signal: &[f32], sample_rate_hz: f64) -> (f64, f64, f64) {
    let (re, im, mag30) = tone_dft(signal, TONE_30HZ, sample_rate_hz);
    let mut noise_sq = 0.0f64;
    let refs = [18.0f64, 21.0, 24.0, 36.0, 39.0, 42.0, 48.0, 54.0];
    for &f in &refs {
        let (_, _, m) = tone_dft(signal, f, sample_rate_hz);
        noise_sq += m * m;
    }
    let noise_rms = (noise_sq / refs.len() as f64).sqrt().max(1e-9);
    if !mag30.is_finite() || !noise_sq.is_finite() || !noise_rms.is_finite() {
        return (0.0, 0.0, f64::NAN);
    }
    let snr_db = 20.0 * (mag30.max(1e-9) / noise_rms).log10();
    let snr_db = if snr_db.is_finite() {
        snr_db.clamp(-10.0, 60.0)
    } else {
        f64::NAN
    };
    (im.atan2(re), mag30, snr_db)
}

/// Estimates 9960 Hz subcarrier power vs adjacent quiet-band power (around 6000 Hz & 7500 Hz).
fn subcarrier_snr_db(samples: &[f32], sample_rate_hz: f64) -> f64 {
    // Measure average energy of shifted complex signal over the ±650 Hz band via sparse DFT probes.
    let mut sig_pow = 0.0f64;
    for off in [
        -480.0f64, -360.0, -240.0, -120.0, 0.0, 120.0, 240.0, 360.0, 480.0,
    ] {
        let (_, _, m) = tone_dft(samples, SUBCARRIER_9960HZ + off, sample_rate_hz);
        sig_pow += m * m;
    }
    let mut noise_pow = 0.0f64;
    let quiet = [5_500.0f64, 6_000.0, 6_500.0, 7_000.0, 7_500.0, 8_000.0];
    for &f in &quiet {
        let (_, _, m) = tone_dft(samples, f, sample_rate_hz);
        noise_pow += m * m;
    }
    if !sig_pow.is_finite() || !noise_pow.is_finite() {
        return f64::NAN;
    }
    let noise_avg = (noise_pow / quiet.len() as f64).max(1e-12);
    // Account for 9 probes covering a wideband FM signal spread over ~32 Bessel sidebands.
    let sig_avg = (sig_pow / 9.0).max(1e-12);
    let snr_db = 10.0 * (sig_avg / noise_avg).log10();
    if snr_db.is_finite() {
        snr_db.clamp(-10.0, 60.0)
    } else {
        f64::NAN
    }
}

/// Extracts a 1020 Hz Morse station identifier from composite VOR baseband audio.
pub fn decode_morse_id_1020hz(samples: &[f32], sample_rate_hz: u32) -> Option<String> {
    read_morse_id(samples, sample_rate_hz).map(|id| id.text)
}

/// Morse text plus whether keying touched the edges of the buffer it was read from.
struct MorseId {
    text: String,
    cut_at_start: bool,
    cut_at_end: bool,
}

fn read_morse_id(samples: &[f32], sample_rate_hz: u32) -> Option<MorseId> {
    if samples.is_empty() || sample_rate_hz < 4_000 || !samples.iter().all(|x| x.is_finite()) {
        return None;
    }
    let sr = f64::from(sample_rate_hz);
    // 10 ms analysis frames (~100 Hz effective bandwidth, clean rejection of 30 Hz and 9960 Hz).
    let frame_len = ((f64::from(sample_rate_hz) * 0.010).round() as usize).max(16);
    if samples.len() < frame_len.saturating_mul(20) {
        return None;
    }

    let mut env = Vec::with_capacity(samples.len() / frame_len);
    for chunk in samples.chunks_exact(frame_len) {
        let (_, _, mag) = tone_dft(chunk, ID_TONE_HZ, sr);
        env.push(mag);
    }

    let mut sorted = env.clone();
    sorted.sort_by(f64::total_cmp);
    let p25 = sorted[sorted.len() / 4];
    let p95 = sorted[(sorted.len() * 95) / 100];
    if !p25.is_finite() || !p95.is_finite() || p95 < 0.01 || p95 < p25 * 4.0 {
        return None;
    }
    let thresh = p25 + (p95 - p25) * 0.45;

    let keyed: Vec<bool> = env.iter().map(|&v| v >= thresh).collect();

    // Collect run lengths of key-down and key-up segments (in frames of 10 ms).
    let mut runs: Vec<(bool, usize)> = Vec::new();
    let mut cur_state = keyed[0];
    let mut cur_len = 1usize;
    for &st in &keyed[1..] {
        if st == cur_state {
            cur_len += 1;
        } else {
            runs.push((cur_state, cur_len));
            cur_state = st;
            cur_len = 1;
        }
    }
    runs.push((cur_state, cur_len));

    let mut on_lens: Vec<usize> = runs
        .iter()
        .filter(|&&(on, len)| on && len >= 3)
        .map(|&(_, len)| len)
        .collect();
    if on_lens.len() < 2 {
        return None;
    }
    on_lens.sort_unstable();
    // Estimate dot unit from the lower quartile of key-down durations.
    let dot_frames = on_lens[on_lens.len() / 4].max(3) as f64;
    let dash_thresh = dot_frames * 2.0;
    let char_gap_thresh = dot_frames * 2.2;
    let word_gap_thresh = dot_frames * 5.5;

    let mut pattern = String::new();
    let mut out = String::new();
    for &(on, len) in &runs {
        if len < 3 && on {
            continue;
        }
        let lf = len as f64;
        if on {
            pattern.push(if lf >= dash_thresh { '-' } else { '.' });
        } else if lf >= char_gap_thresh && !pattern.is_empty() {
            if let Some(ch) = lookup_morse(&pattern) {
                out.push(ch);
            }
            pattern.clear();
            if lf >= word_gap_thresh && !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
        }
    }
    if !pattern.is_empty() {
        if let Some(ch) = lookup_morse(&pattern) {
            out.push(ch);
        }
    }

    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        let touches_edge = |run: Option<&(bool, usize)>| {
            run.is_none_or(|&(on, len)| on || (len as f64) < word_gap_thresh)
        };
        Some(MorseId {
            text: trimmed.to_string(),
            cut_at_start: touches_edge(runs.first()),
            cut_at_end: touches_edge(runs.last()),
        })
    }
}

/// Analyzes one composite VOR baseband buffer (`>= 0.5 s` recommended) and returns a [`VorReading`]
/// if both the 30 Hz AM variable tone and 9960 Hz FM-modulated 30 Hz reference are validly locked.
pub fn analyze_vor_composite(samples: &[f32], sample_rate_hz: u32) -> Option<VorReading> {
    if sample_rate_hz < MIN_COMPOSITE_SR_HZ {
        return None;
    }
    let sr = f64::from(sample_rate_hz);
    let min_len = (sr * 0.25) as usize;
    if samples.len() < min_len || !samples.iter().all(|x| x.is_finite()) {
        return None;
    }

    // 1. Remove DC offset.
    let mean = samples.iter().map(|&x| f64::from(x)).sum::<f64>() / samples.len() as f64;
    let ac: Vec<f32> = samples
        .iter()
        .map(|&x| (f64::from(x) - mean) as f32)
        .collect();
    if !ac.iter().all(|x| x.is_finite()) {
        return None;
    }

    // 2. Check 9960 Hz subcarrier presence (reject pure noise / audio-only).
    let sc_snr = subcarrier_snr_db(&ac, sr);
    if !sc_snr.is_finite() || sc_snr < 6.0 {
        return None;
    }

    // 3. Mix 9960 Hz down to complex baseband and apply odd-length linear-phase LPF.
    let fir_len = 129usize;
    if ac.len() <= fir_len * 2 {
        return None;
    }
    let fir = design_lpf_fir(fir_len, 1_100.0, sr);
    let half = fir_len / 2;

    let mut mix_re = Vec::with_capacity(ac.len());
    let mut mix_im = Vec::with_capacity(ac.len());
    let step_sc = TAU * SUBCARRIER_9960HZ / sr;
    for (n, &x) in ac.iter().enumerate() {
        let (s, c) = (step_sc * n as f64).sin_cos();
        mix_re.push(x * c as f32);
        mix_im.push(-x * s as f32);
    }

    let valid_len = ac.len() - fir_len + 1;
    let mut filt_re = Vec::with_capacity(valid_len);
    let mut filt_im = Vec::with_capacity(valid_len);
    for i in 0..valid_len {
        let mut r = 0.0f32;
        let mut im = 0.0f32;
        for (k, &tap) in fir.iter().enumerate() {
            r += mix_re[i + k] * tap;
            im += mix_im[i + k] * tap;
        }
        filt_re.push(r);
        filt_im.push(im);
    }

    // 4. Conjugate-product FM discriminator -> instantaneous frequency deviation (Hz).
    // `z[k] * conj(z[k-1])` aligns to sample index `k - 0.5` (shifted by `half` relative to `ac`).
    let mut fm_freq = Vec::with_capacity(valid_len.saturating_sub(1));
    let hz_scale = sr / TAU;
    for k in 1..valid_len {
        let re = f64::from(filt_re[k]) * f64::from(filt_re[k - 1])
            + f64::from(filt_im[k]) * f64::from(filt_im[k - 1]);
        let im = f64::from(filt_im[k]) * f64::from(filt_re[k - 1])
            - f64::from(filt_re[k]) * f64::from(filt_im[k - 1]);
        fm_freq.push((im.atan2(re) * hz_scale) as f32);
    }

    // Trim aligned AM & FM buffers to an exact integer number of 30 Hz cycles for zero leakage.
    let samples_per_cycle = sr / TONE_30HZ;
    let max_cycles = ((fm_freq.len() as f64) / samples_per_cycle).floor() as usize;
    if max_cycles < 4 {
        return None;
    }
    let aligned_n = (max_cycles as f64 * samples_per_cycle).round() as usize;
    let aligned_n = aligned_n.min(fm_freq.len());
    // Sample `fm_freq[k]` corresponds to `ac[half + 1 + k]` (minus 0.5 sample discriminator lag).
    let am_aligned = &ac[half + 1..half + 1 + aligned_n];
    let fm_aligned = &fm_freq[..aligned_n];

    // 5. Measure 30 Hz AM variable and 30 Hz FM reference phases, magnitudes, and SNRs.
    let (phi_var, _am_mag, am_snr) = tone_30hz_snr_db(am_aligned, sr);
    let (phi_ref_raw, fm_dev_hz, ref_snr) = tone_30hz_snr_db(fm_aligned, sr);

    // Reject weak or non-VOR signals (deviation must lie plausibly around ±480 Hz).
    let signals_ok = am_snr.is_finite() && ref_snr.is_finite() && fm_dev_hz.is_finite();
    if !signals_ok || am_snr < 6.0 || ref_snr < 6.0 || !(240.0..=720.0).contains(&fm_dev_hz) {
        return None;
    }

    // Compensate the exact 0.5-sample backward-difference FM discriminator lag.
    let disc_lag_rad = TAU * TONE_30HZ * 0.5 / sr;
    let phi_ref = phi_ref_raw + disc_lag_rad;

    let mut bearing_deg = (phi_ref - phi_var).to_degrees().rem_euclid(360.0) as f32;
    if !bearing_deg.is_finite() {
        return None;
    }
    if bearing_deg >= 360.0 {
        bearing_deg = 0.0;
    }

    // Quality score blends AM 30 Hz SNR, subcarrier SNR, ref 30 Hz SNR, and deviation accuracy.
    let snr_min = am_snr.min(ref_snr).min(sc_snr);
    let snr_score = ((snr_min - 6.0) / 24.0).clamp(0.0, 1.0);
    let dev_err = ((fm_dev_hz - SUBCARRIER_DEV_HZ).abs() / 240.0).clamp(0.0, 1.0);
    let carrier_quality = (snr_score * 0.8 + (1.0 - dev_err) * 0.2).clamp(0.0, 1.0);
    if !carrier_quality.is_finite() {
        return None;
    }

    // 6. Optional 1020 Hz Morse station ID decode.
    let station_id = decode_morse_id_1020hz(&ac, sample_rate_hz);

    Some(VorReading {
        bearing_deg,
        station_id,
        am_30hz_snr_db: am_snr as f32,
        subcarrier_snr_db: sc_snr as f32,
        ref_30hz_snr_db: ref_snr as f32,
        fm_deviation_hz: fm_dev_hz as f32,
        carrier_quality: carrier_quality as f32,
    })
}

/// Generates a deterministic ITU Morse keying envelope for `text` at `wpm` (1.2 / wpm s/dot).
fn morse_code_for_char(ch: char) -> Option<&'static str> {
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
        _ => None,
    }
}

/// Synthesizes a clean ICAO Annex 10 composite VOR baseband signal (post-AM-detection).
pub fn synthesize_vor_composite(
    bearing_deg: f64,
    station_id: Option<&str>,
    duration_sec: f64,
    sample_rate_hz: u32,
) -> Vec<f32> {
    if sample_rate_hz == 0
        || !bearing_deg.is_finite()
        || !duration_sec.is_finite()
        || duration_sec <= 0.0
    {
        return Vec::new();
    }
    let sr = f64::from(sample_rate_hz);
    let n = (duration_sec * sr).round() as usize;
    let theta = bearing_deg.to_radians();
    let beta = SUBCARRIER_DEV_HZ / TONE_30HZ; // 16.0

    // Optional 1020 Hz Morse ID envelope (~12 WPM = 100 ms dot so 3 letters fit in ~3-4 s).
    let mut id_env = vec![0.0f32; n];
    if let Some(id) = station_id {
        let dot_s = (0.10 * sr).round() as usize;
        let mut cursor = (0.15 * sr).round() as usize;
        for ch in id.chars() {
            if let Some(code) = morse_code_for_char(ch) {
                for (i, sym) in code.bytes().enumerate() {
                    let on_len = if sym == b'-' { dot_s * 3 } else { dot_s };
                    let end = (cursor + on_len).min(n);
                    for slot in &mut id_env[cursor.min(n)..end] {
                        *slot = 0.12;
                    }
                    cursor = cursor.saturating_add(on_len);
                    if i + 1 < code.len() {
                        cursor = cursor.saturating_add(dot_s);
                    }
                }
                cursor = cursor.saturating_add(dot_s * 3);
            }
        }
    }

    let mut out = Vec::with_capacity(n);
    for (i, &amp_id) in id_env.iter().enumerate() {
        let t = i as f64 / sr;
        let am_var = 0.30 * (TAU * TONE_30HZ * t - theta).cos();
        let fm_sc = 0.30 * (TAU * SUBCARRIER_9960HZ * t + beta * (TAU * TONE_30HZ * t).sin()).cos();
        let id_tone = f64::from(amp_id) * (TAU * ID_TONE_HZ * t).cos();
        out.push((1.0 + am_var + fm_sc + id_tone) as f32);
    }
    out
}

/// Seconds of audio searched for the Morse identifier. Stations repeat it at least every 30 s
/// and usually every 7-10 s, so a one-second bearing window never holds a whole one.
const IDENT_HISTORY_SEC: usize = 24;

/// Finds an identifier in `audio` that was not cut by the edges of the buffer.
fn complete_ident(audio: &[f32], sample_rate_hz: u32) -> Option<String> {
    // The carrier level would leak into the 10 ms tone detector.
    let mean = audio.iter().map(|&x| f64::from(x)).sum::<f64>() / audio.len().max(1) as f64;
    let ac: Vec<f32> = audio.iter().map(|&x| x - mean as f32).collect();
    let id = read_morse_id(&ac, sample_rate_hz)?;
    let words: Vec<&str> = id.text.split_whitespace().collect();
    let first = usize::from(id.cut_at_start);
    let last = words.len().checked_sub(usize::from(id.cut_at_end))?;
    words
        .get(first..last)?
        .iter()
        .find(|w| (2..=4).contains(&w.len()))
        .map(|w| (*w).to_string())
}

/// Clean-room VOR streaming decoder operating on composite AM-demodulated baseband audio.
pub struct VorDecoder {
    spec: DecoderSpec,
    window_sec: f64,
    buffer: Vec<f32>,
    ident_audio: Vec<f32>,
    buffered_sr: u32,
    reading_count: u64,
    elapsed_sec: f64,
}

impl VorDecoder {
    pub fn new(spec: DecoderSpec) -> Self {
        Self::with_window_sec(spec, 1.0)
    }

    pub fn with_window_sec(spec: DecoderSpec, window_sec: f64) -> Self {
        let window_sec = if window_sec.is_finite() {
            window_sec.clamp(0.25, 30.0)
        } else {
            1.0
        };
        Self {
            spec,
            window_sec,
            buffer: Vec::new(),
            ident_audio: Vec::new(),
            buffered_sr: 0,
            reading_count: 0,
            elapsed_sec: 0.0,
        }
    }

    pub fn total_readings(&self) -> u64 {
        self.reading_count
    }

    /// Feeds composite baseband audio and emits [`VorReading`]s for each complete window.
    pub fn process_baseband(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<VorReading> {
        if samples.is_empty() || sample_rate_hz < MIN_COMPOSITE_SR_HZ {
            return Vec::new();
        }
        if self.buffered_sr != sample_rate_hz {
            self.buffer.clear();
            self.ident_audio.clear();
            self.buffered_sr = sample_rate_hz;
        }
        self.buffer.extend_from_slice(samples);
        let win_len = (f64::from(sample_rate_hz) * self.window_sec).round() as usize;
        if win_len == 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        while self.buffer.len() >= win_len {
            let chunk: Vec<f32> = self.buffer.drain(..win_len).collect();
            self.ident_audio.extend_from_slice(&chunk);
            let keep = sample_rate_hz as usize * IDENT_HISTORY_SEC;
            let excess = self.ident_audio.len().saturating_sub(keep);
            self.ident_audio.drain(..excess);
            if let Some(mut reading) = analyze_vor_composite(&chunk, sample_rate_hz) {
                reading.station_id = complete_ident(&self.ident_audio, sample_rate_hz);
                self.reading_count += 1;
                out.push(reading);
            }
        }
        out
    }

    /// Flushes any remaining buffered audio (`>= 0.25 s`) as a final analysis window.
    pub fn flush(&mut self) -> Option<VorReading> {
        if self.buffered_sr < MIN_COMPOSITE_SR_HZ {
            self.buffer.clear();
            return None;
        }
        let chunk = std::mem::take(&mut self.buffer);
        let reading = analyze_vor_composite(&chunk, self.buffered_sr);
        if reading.is_some() {
            self.reading_count += 1;
        }
        reading
    }
}

impl StreamingDecoder for VorDecoder {
    fn spec(&self) -> &DecoderSpec {
        &self.spec
    }

    fn push_audio_or_iq(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<DecodedEvent> {
        let ts = self.elapsed_sec;
        if sample_rate_hz > 0 {
            self.elapsed_sec += samples.len() as f64 / f64::from(sample_rate_hz);
        }
        self.process_baseband(samples, sample_rate_hz)
            .into_iter()
            .map(|r| {
                let snr_min = r
                    .am_30hz_snr_db
                    .min(r.ref_30hz_snr_db)
                    .min(r.subcarrier_snr_db);
                let rounded_bearing = (r.bearing_deg * 100.0).round() / 100.0;
                let bearing_json = if rounded_bearing >= 360.0 {
                    0.0
                } else {
                    rounded_bearing
                };
                DecodedEvent {
                    decoder_id: self.spec.id.to_string(),
                    timestamp_utc: format!("{ts:.3}s"),
                    freq_hz: self.spec.default_freq_r1_hz,
                    snr_db_x10: Some((snr_min * 10.0).round() as i32),
                    payload: serde_json::json!({
                        "bearing_deg": bearing_json,
                        "station_id": r.station_id,
                        "am_30hz_snr_db": (r.am_30hz_snr_db * 10.0).round() / 10.0,
                        "subcarrier_snr_db": (r.subcarrier_snr_db * 10.0).round() / 10.0,
                        "ref_30hz_snr_db": (r.ref_30hz_snr_db * 10.0).round() / 10.0,
                        "fm_deviation_hz": (r.fm_deviation_hz * 10.0).round() / 10.0,
                        "carrier_quality": (r.carrier_quality * 1000.0).round() / 1000.0,
                    }),
                }
            })
            .collect()
    }

    fn reset(&mut self) {
        self.buffer.clear();
        self.ident_audio.clear();
        self.buffered_sr = 0;
        self.reading_count = 0;
        self.elapsed_sec = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composite_vor_bearing_and_morse_id_decode_accurately() {
        let fs = 48_000u32;
        for target in [0.0f64, 45.0, 123.5, 215.0, 317.8, 359.2] {
            let sig = synthesize_vor_composite(target, None, 1.0, fs);
            let r = analyze_vor_composite(&sig, fs).expect("vor reading");
            let err = ((f64::from(r.bearing_deg) - target + 540.0) % 360.0 - 180.0).abs();
            assert!(
                err < 0.5,
                "target {target}°, got {}° (err {err}°)",
                r.bearing_deg
            );
            assert!(
                (r.fm_deviation_hz - 480.0).abs() < 15.0,
                "unexpected fm dev {}",
                r.fm_deviation_hz
            );
            assert!(r.carrier_quality > 0.7);
        }

        // Full 3-letter Morse station ID decode
        let sig_id = synthesize_vor_composite(270.0, Some("MAD"), 4.0, fs);
        let r = analyze_vor_composite(&sig_id, fs).expect("vor with station id");
        assert_eq!(r.station_id.as_deref(), Some("MAD"));
    }

    fn simple_noise(seed: u64, len: usize, scale: f32) -> Vec<f32> {
        let mut s = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        (0..len)
            .map(|_| {
                s ^= s >> 12;
                s ^= s << 25;
                s ^= s >> 27;
                let u =
                    ((s.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32) / (1u32 << 24) as f32;
                (u * 2.0 - 1.0) * scale
            })
            .collect()
    }

    #[test]
    fn invalid_subcarrier_deviation_and_short_inputs_rejected() {
        let fs = 48_000u32;

        // Unmodulated 9960 Hz carrier + 30 Hz AM (zero FM deviation).
        let unmod_sc: Vec<f32> = (0..fs)
            .map(|i| {
                let t = f64::from(i) / f64::from(fs);
                (1.0 + 0.30 * (TAU * 30.0 * t).cos() + 0.30 * (TAU * 9_960.0 * t).cos()) as f32
            })
            .collect();
        assert!(analyze_vor_composite(&unmod_sc, fs).is_none());

        // Out-of-spec FM deviations: ±100 Hz (< 240 Hz gate) and ±900 Hz (> 720 Hz gate).
        for dev_hz in [100.0f64, 900.0] {
            let beta = dev_hz / TONE_30HZ;
            let sig: Vec<f32> = (0..fs)
                .map(|i| {
                    let t = f64::from(i) / f64::from(fs);
                    let am = 0.30 * (TAU * TONE_30HZ * t).cos();
                    let sc = 0.30
                        * (TAU * SUBCARRIER_9960HZ * t + beta * (TAU * TONE_30HZ * t).sin()).cos();
                    (1.0 + am + sc) as f32
                })
                .collect();
            assert!(
                analyze_vor_composite(&sig, fs).is_none(),
                "expected rejection for ±{dev_hz} Hz deviation"
            );
        }

        // Pure 1020 Hz audio tone alone, sub-Nyquist SR, and too-short buffer.
        let cw_only: Vec<f32> = (0..fs)
            .map(|i| (0.5 * (TAU * ID_TONE_HZ * f64::from(i) / f64::from(fs)).cos()) as f32)
            .collect();
        assert!(analyze_vor_composite(&cw_only, fs).is_none());

        let valid = synthesize_vor_composite(90.0, None, 1.0, fs);
        assert!(analyze_vor_composite(&valid, 16_000).is_none());
        assert!(analyze_vor_composite(&valid[..4_000], fs).is_none());
    }

    #[test]
    fn noise_silence_non_finite_and_low_snr_stability() {
        let spec = crate::DecoderRegistry.get("vor").expect("vor").clone();
        let fs = 48_000u32;

        // Non-finite inputs to low-level helpers must return None (never Some(NaN)).
        let good_tone: Vec<f32> = (0..1_200)
            .map(|i| (TAU * 30.0 * f64::from(i) / 3_600.0).cos() as f32)
            .collect();
        let mut nan_tone = good_tone.clone();
        nan_tone[10] = f32::NAN;
        assert!(estimate_bearing_deg(&good_tone, &nan_tone, 3_600).is_none());
        assert!(estimate_bearing_deg(&[f32::INFINITY; 128], &good_tone, 3_600).is_none());
        assert!(decode_morse_id_1020hz(&vec![f32::NAN; 24_000], fs).is_none());
        assert!(decode_morse_id_1020hz(&vec![f32::INFINITY; 24_000], fs).is_none());

        // Bearing wrap boundary stays strictly in [0.0, 360.0).
        let tiny_neg_var: Vec<f32> = (0..3_600)
            .map(|i| (TAU * 30.0 * f64::from(i) / 3_600.0 + 1e-9).cos() as f32)
            .collect();
        let ref_tone: Vec<f32> = (0..3_600)
            .map(|i| (TAU * 30.0 * f64::from(i) / 3_600.0).cos() as f32)
            .collect();
        let b = estimate_bearing_deg(&ref_tone, &tiny_neg_var, 3_600).expect("wrap bearing");
        assert!((0.0..360.0).contains(&b), "out-of-range bearing {b}");

        for buf in [
            vec![0.0f32; fs as usize],
            vec![1.0f32; fs as usize],
            vec![f32::NAN; fs as usize],
            vec![f32::INFINITY; fs as usize],
            vec![f32::NEG_INFINITY; fs as usize],
            simple_noise(0x1357_2468, fs as usize, 1.0),
        ] {
            assert!(analyze_vor_composite(&buf, fs).is_none());
            let mut dec = VorDecoder::new(spec.clone());
            assert_eq!(dec.process_baseband(&buf, fs), []);
        }

        // Heavy AWGN on valid VOR either rejects cleanly or yields strictly bounded finite fields.
        let mut degraded = synthesize_vor_composite(180.0, None, 1.0, fs);
        let awgn = simple_noise(0xBEEF_0042, degraded.len(), 0.9);
        for (s, n) in degraded.iter_mut().zip(awgn) {
            *s += n;
        }
        if let Some(r) = analyze_vor_composite(&degraded, fs) {
            assert!(r.bearing_deg.is_finite() && (0.0..360.0).contains(&r.bearing_deg));
            assert!(r.carrier_quality.is_finite() && (0.0..=1.0).contains(&r.carrier_quality));
            assert!(r.am_30hz_snr_db.is_finite());
            assert!(r.subcarrier_snr_db.is_finite());
            assert!(r.ref_30hz_snr_db.is_finite());
            assert!(r.fm_deviation_hz.is_finite());
        }
    }

    #[test]
    fn deterministic_repeatability_fixed_seed() {
        let spec = crate::DecoderRegistry.get("vor").expect("vor").clone();
        let fs = 48_000u32;
        let mut sig = synthesize_vor_composite(237.5, None, 1.0, fs);
        let noise = simple_noise(0xCAFE_BABE, sig.len(), 0.15);
        for (s, n) in sig.iter_mut().zip(noise) {
            *s += n;
        }
        let mut d1 = VorDecoder::new(spec.clone());
        let mut d2 = VorDecoder::new(spec);
        assert_eq!(d1.push_audio_or_iq(&sig, fs), d2.push_audio_or_iq(&sig, fs));
    }
}
