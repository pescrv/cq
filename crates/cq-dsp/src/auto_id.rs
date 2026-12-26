//! Deterministic signal feature extraction and Auto-ID classification over
//! baseband IQ samples and FFT-shifted dBFS spectra.
//!
//! All analysis routines perform zero heap allocations and handle empty, short,
//! silent, and non-finite inputs safely without panicking or emitting `NaN`.

use std::f32::consts::{LN_10, PI};

use num_complex::Complex32;

use crate::{SpectrumEngine, DBFS_FLOOR};

/// Number of signal modes ranked by [`classify_signal`].
pub const AUTO_ID_MODE_COUNT: usize = 7;

/// Histogram bins used for zero-alloc percentile noise-floor estimation.
const HIST_BINS: usize = 256;

/// High-level signal mode classified by deterministic Auto-ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignalMode {
    Cw,
    Nfm,
    Wfm,
    Am,
    Ssb,
    DigitalFsk,
    Noise,
}

impl SignalMode {
    /// Human-readable mode label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cw => "CW",
            Self::Nfm => "NFM",
            Self::Wfm => "WFM",
            Self::Am => "AM",
            Self::Ssb => "SSB",
            Self::DigitalFsk => "Digital/FSK",
            Self::Noise => "Noise",
        }
    }

    /// Recommended decoder identifiers for this signal class.
    pub const fn decoder_hints(self) -> &'static [&'static str] {
        match self {
            Self::Cw => &["cw"],
            Self::Nfm => &["nfm", "aprs", "pocsag"],
            Self::Wfm => &["wfm", "rds"],
            Self::Am => &["am", "acars", "noaa-apt"],
            Self::Ssb => &["ssb", "ft8", "ft4"],
            Self::DigitalFsk => &["fsk", "aprs", "pocsag", "ais"],
            Self::Noise => &[],
        }
    }

    /// Deterministic tie-breaking rank (lower wins equal confidence).
    const fn tie_order(self) -> u8 {
        match self {
            Self::Noise => 0,
            Self::Cw => 1,
            Self::Nfm => 2,
            Self::Wfm => 3,
            Self::Am => 4,
            Self::Ssb => 5,
            Self::DigitalFsk => 6,
        }
    }
}

/// Deterministic signal features extracted from baseband IQ and its spectrum.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SignalFeatures {
    /// Sample rate used to interpret IQ and spectrum data, in Hz.
    pub sample_rate_hz: f32,
    /// Number of finite IQ samples analyzed.
    pub valid_iq_samples: usize,
    /// Number of finite spectrum bins analyzed.
    pub valid_spectrum_bins: usize,
    /// Mean RF power in dBFS.
    pub mean_power_dbfs: f32,
    /// Peak instantaneous power in dBFS.
    pub peak_power_dbfs: f32,
    /// Peak-to-average power ratio in dB (`>= 0.0`).
    pub papr_db: f32,
    /// 99% occupied bandwidth (0.5% to 99.5% cumulative signal power), in Hz.
    pub obw_99_hz: f32,
    /// Center offset of the 99% occupied band relative to baseband DC, in Hz.
    pub center_offset_hz: f32,
    /// Peak spectrum bin offset relative to baseband DC, in Hz.
    pub peak_offset_hz: f32,
    /// Estimated noise floor in dBFS (15th percentile of valid spectrum bins).
    pub noise_floor_dbfs: f32,
    /// Peak-to-noise-floor SNR in dB (`>= 0.0`).
    pub snr_db: f32,
    /// Wiener spectral flatness (geometric mean / arithmetic mean) in `[0.0, 1.0]`.
    pub spectral_flatness: f32,
    /// Envelope coefficient of variation (`stddev(|s|) / mean(|s|)`, `>= 0.0`).
    pub envelope_variation: f32,
    /// Constant-envelope score in `[0.0, 1.0]`.
    pub constant_envelope_score: f32,
    /// Narrowband carrier dominance score in `[0.0, 1.0]`.
    pub carrier_score: f32,
    /// Whether a strong narrowband carrier is detected.
    pub carrier_present: bool,
    /// Sideband symmetry around the peak bin in `[0.0, 1.0]` (`1.0` = symmetric).
    pub spectral_symmetry: f32,
    /// Fraction of valid IQ samples near zero amplitude (`[0.0, 1.0]`).
    pub silence_fraction: f32,
    /// RMS instantaneous frequency deviation around the circular mean, in Hz.
    pub freq_dev_rms_hz: f32,
    /// Instantaneous-frequency bimodality score in `[0.0, 1.0]` for FSK vs analog FM.
    pub fsk_bimodality_score: f32,
}

/// Ranked classification candidate with recommended decoder hints.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModeCandidate {
    /// Identified signal mode.
    pub mode: SignalMode,
    /// Deterministic confidence score in `[0.0, 1.0]` (candidates sum to `1.0`).
    pub confidence: f32,
    /// Recommended decoder identifiers.
    pub decoders: &'static [&'static str],
}

/// Full deterministic Auto-ID result containing extracted features and ranked modes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutoIdReport {
    /// Extracted signal features.
    pub features: SignalFeatures,
    /// All modes ranked from highest to lowest confidence.
    pub candidates: [ModeCandidate; AUTO_ID_MODE_COUNT],
}

impl AutoIdReport {
    /// Highest-ranked mode candidate.
    pub fn top_candidate(&self) -> ModeCandidate {
        self.candidates[0]
    }

    /// Highest-ranked signal mode.
    pub fn top_mode(&self) -> SignalMode {
        self.candidates[0].mode
    }

    /// Iterate over ranked candidates meeting `min_confidence`.
    pub fn candidates_above(&self, min_confidence: f32) -> impl Iterator<Item = &ModeCandidate> {
        let thresh = sanitize_finite(min_confidence, 0.0);
        self.candidates
            .iter()
            .filter(move |c| c.confidence >= thresh)
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct IqStats {
    valid_samples: usize,
    mean_power_dbfs: f32,
    peak_power_dbfs: f32,
    papr_db: f32,
    envelope_variation: f32,
    constant_envelope_score: f32,
    silence_fraction: f32,
    freq_dev_rms_hz: f32,
    fsk_bimodality_score: f32,
}

#[derive(Debug, Clone, Copy, Default)]
struct SpectrumStats {
    valid_bins: usize,
    obw_99_hz: f32,
    center_offset_hz: f32,
    peak_offset_hz: f32,
    noise_floor_dbfs: f32,
    snr_db: f32,
    spectral_flatness: f32,
    carrier_score: f32,
    carrier_present: bool,
    spectral_symmetry: f32,
}

#[inline]
fn sanitize_finite(v: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        fallback
    }
}

#[inline]
fn sanitize_db(db: f32) -> f32 {
    db.clamp(DBFS_FLOOR, 200.0)
}

#[inline]
fn wrap_pi(rad: f32) -> f32 {
    if !rad.is_finite() {
        return 0.0;
    }
    if rad > PI || rad < -PI {
        (rad + PI).rem_euclid(2.0 * PI) - PI
    } else {
        rad
    }
}

#[inline]
fn is_finite_iq(s: Complex32) -> bool {
    s.re.is_finite() && s.im.is_finite()
}

/// Extract deterministic signal features from baseband IQ and an FFT-shifted dBFS spectrum.
pub fn extract_features(
    iq: &[Complex32],
    spectrum_dbfs: &[f32],
    sample_rate_hz: f32,
) -> SignalFeatures {
    let sr = if sample_rate_hz.is_finite() && sample_rate_hz > 0.0 {
        sample_rate_hz
    } else {
        0.0
    };

    let iq_stats = analyze_iq(iq, sr);
    let spec_stats = analyze_spectrum(spectrum_dbfs, sr);

    SignalFeatures {
        sample_rate_hz: sr,
        valid_iq_samples: iq_stats.valid_samples,
        valid_spectrum_bins: spec_stats.valid_bins,
        mean_power_dbfs: iq_stats.mean_power_dbfs,
        peak_power_dbfs: iq_stats.peak_power_dbfs,
        papr_db: iq_stats.papr_db,
        obw_99_hz: spec_stats.obw_99_hz,
        center_offset_hz: spec_stats.center_offset_hz,
        peak_offset_hz: spec_stats.peak_offset_hz,
        noise_floor_dbfs: spec_stats.noise_floor_dbfs,
        snr_db: spec_stats.snr_db,
        spectral_flatness: spec_stats.spectral_flatness,
        envelope_variation: iq_stats.envelope_variation,
        constant_envelope_score: iq_stats.constant_envelope_score,
        carrier_score: spec_stats.carrier_score,
        carrier_present: spec_stats.carrier_present,
        spectral_symmetry: spec_stats.spectral_symmetry,
        silence_fraction: iq_stats.silence_fraction,
        freq_dev_rms_hz: iq_stats.freq_dev_rms_hz,
        fsk_bimodality_score: iq_stats.fsk_bimodality_score,
    }
}

/// Classify a pre-extracted [`SignalFeatures`] snapshot deterministically.
pub fn classify_features(features: SignalFeatures) -> AutoIdReport {
    let f = sanitize_features(features);
    let raw_scores = compute_mode_scores(&f);
    let total: f32 = raw_scores.iter().map(|(_, s)| *s).sum();

    let mut candidates = [ModeCandidate {
        mode: SignalMode::Noise,
        confidence: 0.0,
        decoders: &[],
    }; AUTO_ID_MODE_COUNT];

    for (idx, (mode, score)) in raw_scores.into_iter().enumerate() {
        let confidence = if total > 0.0 && total.is_finite() {
            (score / total).clamp(0.0, 1.0)
        } else if mode == SignalMode::Noise {
            1.0
        } else {
            0.0
        };
        candidates[idx] = ModeCandidate {
            mode,
            confidence,
            decoders: mode.decoder_hints(),
        };
    }

    candidates.sort_by(|a, b| {
        b.confidence
            .total_cmp(&a.confidence)
            .then_with(|| a.mode.tie_order().cmp(&b.mode.tie_order()))
    });

    AutoIdReport {
        features: f,
        candidates,
    }
}

/// Extract features and classify baseband IQ + FFT-shifted dBFS spectrum in one pass.
pub fn classify_signal(
    iq: &[Complex32],
    spectrum_dbfs: &[f32],
    sample_rate_hz: f32,
) -> AutoIdReport {
    classify_features(extract_features(iq, spectrum_dbfs, sample_rate_hz))
}

/// Run `spectrum` on `iq` (zero allocations) and classify the resulting signal.
pub fn identify_with_spectrum(
    iq: &[Complex32],
    sample_rate_hz: f32,
    spectrum: &mut SpectrumEngine,
) -> AutoIdReport {
    let bins = spectrum.process_block(iq);
    classify_signal(iq, bins, sample_rate_hz)
}

fn sanitize_features(mut f: SignalFeatures) -> SignalFeatures {
    f.sample_rate_hz = sanitize_finite(f.sample_rate_hz, 0.0).max(0.0);
    f.mean_power_dbfs = sanitize_db(sanitize_finite(f.mean_power_dbfs, DBFS_FLOOR));
    f.peak_power_dbfs = sanitize_db(sanitize_finite(f.peak_power_dbfs, DBFS_FLOOR));
    f.papr_db = sanitize_finite(f.papr_db, 0.0).max(0.0);
    f.obw_99_hz = sanitize_finite(f.obw_99_hz, 0.0).max(0.0);
    f.center_offset_hz = sanitize_finite(f.center_offset_hz, 0.0);
    f.peak_offset_hz = sanitize_finite(f.peak_offset_hz, 0.0);
    f.noise_floor_dbfs = sanitize_db(sanitize_finite(f.noise_floor_dbfs, DBFS_FLOOR));
    f.snr_db = sanitize_finite(f.snr_db, 0.0).max(0.0);
    f.spectral_flatness = sanitize_finite(f.spectral_flatness, 1.0).clamp(0.0, 1.0);
    f.envelope_variation = sanitize_finite(f.envelope_variation, 0.0).max(0.0);
    f.constant_envelope_score = sanitize_finite(f.constant_envelope_score, 0.0).clamp(0.0, 1.0);
    f.carrier_score = sanitize_finite(f.carrier_score, 0.0).clamp(0.0, 1.0);
    f.spectral_symmetry = sanitize_finite(f.spectral_symmetry, 0.0).clamp(0.0, 1.0);
    f.silence_fraction = sanitize_finite(f.silence_fraction, 0.0).clamp(0.0, 1.0);
    f.freq_dev_rms_hz = sanitize_finite(f.freq_dev_rms_hz, 0.0).max(0.0);
    f.fsk_bimodality_score = sanitize_finite(f.fsk_bimodality_score, 0.0).clamp(0.0, 1.0);
    f
}

fn for_each_active_pair<F: FnMut(f64, f64)>(iq: &[Complex32], active_thresh: f64, mut f: F) {
    let mut prev: Option<(Complex32, f64)> = None;
    for &s in iq {
        if !is_finite_iq(s) {
            prev = None;
            continue;
        }
        let re = f64::from(s.re);
        let im = f64::from(s.im);
        let p = re * re + im * im;
        if !p.is_finite() {
            prev = None;
            continue;
        }
        let env = p.sqrt();
        if let Some((ps, penv)) = prev {
            if env >= active_thresh && penv >= active_thresh {
                let prod_re =
                    f64::from(s.re) * f64::from(ps.re) + f64::from(s.im) * f64::from(ps.im);
                let prod_im =
                    f64::from(s.im) * f64::from(ps.re) - f64::from(s.re) * f64::from(ps.im);
                if prod_re.is_finite() && prod_im.is_finite() && (prod_re != 0.0 || prod_im != 0.0)
                {
                    f(prod_re, prod_im);
                }
            }
        }
        prev = Some((s, env));
    }
}

fn analyze_freq_deviation(iq: &[Complex32], active_thresh: f64, sample_rate_hz: f32) -> (f32, f32) {
    if sample_rate_hz <= 0.0 {
        return (0.0, 0.0);
    }

    let mut sum_cos = 0.0_f64;
    let mut sum_sin = 0.0_f64;
    let mut active_pairs = 0_usize;
    for_each_active_pair(iq, active_thresh, |prod_re, prod_im| {
        let norm = (prod_re * prod_re + prod_im * prod_im).sqrt();
        if norm > 1.0e-12 && norm.is_finite() {
            sum_cos += prod_re / norm;
            sum_sin += prod_im / norm;
            active_pairs += 1;
        }
    });
    if active_pairs < 4 {
        return (0.0, 0.0);
    }

    let mean_dphi = sum_sin.atan2(sum_cos) as f32;
    let mut m2 = 0.0_f64;
    let mut m4 = 0.0_f64;
    let mut pair_count = 0_usize;
    for_each_active_pair(iq, active_thresh, |prod_re, prod_im| {
        let dphi = prod_im.atan2(prod_re) as f32;
        let delta = f64::from(wrap_pi(dphi - mean_dphi));
        let d2 = delta * delta;
        m2 += d2;
        m4 += d2 * d2;
        pair_count += 1;
    });
    if pair_count < 4 {
        return (0.0, 0.0);
    }

    let var = m2 / (pair_count as f64);
    let rms_rad = var.sqrt() as f32;
    let dev_hz = sanitize_finite(rms_rad * sample_rate_hz / (2.0 * PI), 0.0).max(0.0);
    if var <= 1.0e-8 || dev_hz < 200.0 {
        return (dev_hz, 0.0);
    }

    // 2-FSK has kurtosis ≈ 1.0 (dwells at ±std), sine FM ≈ 1.5, voice/Gaussian FM ≈ 3.0.
    let kurtosis = sanitize_finite(((m4 / (pair_count as f64)) / (var * var)) as f32, 3.0);
    let kurt_score = (1.0 - (kurtosis - 1.05) / 0.40).clamp(0.0, 1.0);

    let center_band = 0.35 * rms_rad;
    let mut center_count = 0_usize;
    let mut total_dev = 0_usize;
    for_each_active_pair(iq, active_thresh, |prod_re, prod_im| {
        let dphi = prod_im.atan2(prod_re) as f32;
        if wrap_pi(dphi - mean_dphi).abs() < center_band {
            center_count += 1;
        }
        total_dev += 1;
    });
    let mid_frac = if total_dev > 0 {
        (center_count as f32) / (total_dev as f32)
    } else {
        1.0
    };
    let gap_score = (1.0 - mid_frac / 0.25).clamp(0.0, 1.0);
    (dev_hz, (0.6 * kurt_score + 0.4 * gap_score).clamp(0.0, 1.0))
}

fn analyze_iq(iq: &[Complex32], sample_rate_hz: f32) -> IqStats {
    let mut valid_count = 0_usize;
    let mut sum_pow = 0.0_f64;
    let mut max_pow = 0.0_f64;
    let mut sum_env = 0.0_f64;

    for &s in iq {
        if !is_finite_iq(s) {
            continue;
        }
        let re = f64::from(s.re);
        let im = f64::from(s.im);
        let p = re * re + im * im;
        if !p.is_finite() {
            continue;
        }
        valid_count += 1;
        sum_pow += p;
        if p > max_pow {
            max_pow = p;
        }
        sum_env += p.sqrt();
    }

    if valid_count == 0 {
        return IqStats {
            mean_power_dbfs: DBFS_FLOOR,
            peak_power_dbfs: DBFS_FLOOR,
            ..IqStats::default()
        };
    }

    let mean_pow = sum_pow / (valid_count as f64);
    let mean_env = sum_env / (valid_count as f64);
    let peak_env = max_pow.sqrt();
    let mean_power_dbfs = if mean_pow <= 1.0e-12 {
        DBFS_FLOOR
    } else {
        (10.0 * mean_pow.log10() as f32).max(DBFS_FLOOR)
    };
    let peak_power_dbfs = if max_pow <= 1.0e-12 {
        DBFS_FLOOR
    } else {
        (10.0 * max_pow.log10() as f32).max(DBFS_FLOOR)
    };
    let papr_db = if mean_pow > 1.0e-12 && max_pow >= mean_pow {
        (10.0 * (max_pow / mean_pow).log10() as f32).max(0.0)
    } else {
        0.0
    };

    if mean_env <= 1.0e-9 {
        return IqStats {
            valid_samples: valid_count,
            mean_power_dbfs,
            peak_power_dbfs,
            papr_db,
            silence_fraction: 1.0,
            ..IqStats::default()
        };
    }

    let silence_thresh = (peak_env * 0.05).max(1.0e-6);
    let active_thresh = (peak_env * 0.10).max(1.0e-6);
    let mut env_var_sum = 0.0_f64;
    let mut silence_count = 0_usize;
    for &s in iq {
        if !is_finite_iq(s) {
            continue;
        }
        let re = f64::from(s.re);
        let im = f64::from(s.im);
        let p = re * re + im * im;
        if !p.is_finite() {
            continue;
        }
        let env = p.sqrt();
        let diff = env - mean_env;
        env_var_sum += diff * diff;
        if env < silence_thresh {
            silence_count += 1;
        }
    }

    let std_env = (env_var_sum / (valid_count as f64)).sqrt();
    let envelope_variation = sanitize_finite((std_env / mean_env) as f32, 0.0).max(0.0);
    let constant_envelope_score = (1.0 - envelope_variation).clamp(0.0, 1.0);
    let silence_fraction = ((silence_count as f32) / (valid_count as f32)).clamp(0.0, 1.0);
    let (freq_dev_rms_hz, fsk_bimodality_score) =
        analyze_freq_deviation(iq, active_thresh, sample_rate_hz);

    IqStats {
        valid_samples: valid_count,
        mean_power_dbfs,
        peak_power_dbfs,
        papr_db,
        envelope_variation,
        constant_envelope_score,
        silence_fraction,
        freq_dev_rms_hz,
        fsk_bimodality_score,
    }
}

fn estimate_noise_floor(spectrum_dbfs: &[f32], min_db: f32, max_db: f32, valid_bins: usize) -> f32 {
    if (max_db - min_db) < 1.0e-4 {
        return min_db;
    }
    let span = (max_db - min_db).max(1.0e-6);
    let mut hist = [0_u32; HIST_BINS];
    for &raw in spectrum_dbfs {
        if !raw.is_finite() {
            continue;
        }
        let db = sanitize_db(raw);
        let pos = ((db - min_db) / span).clamp(0.0, 1.0);
        let b = ((pos * ((HIST_BINS - 1) as f32)) as usize).min(HIST_BINS - 1);
        hist[b] += 1;
    }
    let target = (valid_bins * 15) / 100;
    let mut cum = 0_usize;
    let mut floor_bin = 0_usize;
    for (b, &count) in hist.iter().enumerate() {
        cum += count as usize;
        if cum > target {
            floor_bin = b;
            break;
        }
    }
    min_db + (floor_bin as f32) / ((HIST_BINS - 1) as f32) * span
}

fn compute_obw_99(
    spectrum_dbfs: &[f32],
    max_db: f32,
    floor_gate_db: f32,
    use_excess: bool,
    sig_total: f64,
    bin_hz: f32,
    sample_rate_hz: f32,
) -> (f32, f32) {
    let n = spectrum_dbfs.len();
    if sig_total <= 0.0 || sample_rate_hz <= 0.0 || n == 0 {
        return (0.0, 0.0);
    }
    let low_target = 0.005 * sig_total;
    let high_target = 0.995 * sig_total;
    let mut running = 0.0_f64;
    let mut low_bin = 0_usize;
    let mut high_bin = n - 1;
    let mut found_low = false;

    for (i, &raw) in spectrum_dbfs.iter().enumerate() {
        if !raw.is_finite() {
            continue;
        }
        let db = sanitize_db(raw);
        if use_excess && db <= floor_gate_db {
            continue;
        }
        running += 10.0_f64.powf(f64::from(db - max_db) * 0.1);
        if !found_low && running >= low_target {
            low_bin = i;
            found_low = true;
        }
        if running >= high_target {
            high_bin = i;
            break;
        }
    }
    let width_bins = (high_bin.saturating_sub(low_bin) + 1).min(n) as f32;
    let obw = (width_bins * bin_hz).min(sample_rate_hz);
    let center = sanitize_finite(
        (0.5 * ((low_bin + high_bin) as f32) - (n / 2) as f32) * bin_hz,
        0.0,
    );
    (obw, center)
}

fn compute_carrier_and_symmetry(
    spectrum_dbfs: &[f32],
    peak_bin: usize,
    max_db: f32,
    floor_gate_db: f32,
    use_excess: bool,
    sig_total: f64,
    snr_db: f32,
) -> (f32, bool, f32) {
    let n = spectrum_dbfs.len();
    let core_half = (n / 512).clamp(1, 3);
    let core_start = peak_bin.saturating_sub(core_half);
    let core_end = (peak_bin + core_half).min(n - 1);
    let mut core_pow = 0.0_f64;
    for &raw in &spectrum_dbfs[core_start..=core_end] {
        if !raw.is_finite() {
            continue;
        }
        let db = sanitize_db(raw);
        if !use_excess || db > floor_gate_db {
            core_pow += 10.0_f64.powf(f64::from(db - max_db) * 0.1);
        }
    }
    let peak_conc = if sig_total > 0.0 {
        (core_pow / sig_total).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let carrier_score = if snr_db < 6.0 {
        0.0
    } else {
        (peak_conc * ((snr_db - 6.0) / 12.0).clamp(0.0, 1.0)).clamp(0.0, 1.0)
    };
    let carrier_present = snr_db >= 10.0 && peak_conc >= 0.25;

    let sb_span = (n / 4).max(1);
    let sb_gap = core_half + 1;
    let mut upper_pow = 0.0_f64;
    let mut lower_pow = 0.0_f64;
    for offset in sb_gap..=sb_span {
        if peak_bin + offset < n {
            let raw = spectrum_dbfs[peak_bin + offset];
            if raw.is_finite() {
                let db = sanitize_db(raw);
                if !use_excess || db > floor_gate_db {
                    upper_pow += 10.0_f64.powf(f64::from(db - max_db) * 0.1);
                }
            }
        }
        if peak_bin >= offset {
            let raw = spectrum_dbfs[peak_bin - offset];
            if raw.is_finite() {
                let db = sanitize_db(raw);
                if !use_excess || db > floor_gate_db {
                    lower_pow += 10.0_f64.powf(f64::from(db - max_db) * 0.1);
                }
            }
        }
    }
    let sb_sum = upper_pow + lower_pow;
    let spectral_symmetry = if sig_total <= 0.0 || sb_sum < 0.02 * sig_total {
        1.0
    } else {
        (upper_pow.min(lower_pow) / upper_pow.max(lower_pow)) as f32
    };
    (carrier_score, carrier_present, spectral_symmetry)
}

fn analyze_spectrum(spectrum_dbfs: &[f32], sample_rate_hz: f32) -> SpectrumStats {
    let n = spectrum_dbfs.len();
    if n == 0 {
        return SpectrumStats {
            noise_floor_dbfs: DBFS_FLOOR,
            spectral_flatness: 1.0,
            ..SpectrumStats::default()
        };
    }

    let mut valid_bins = 0_usize;
    let mut min_db = f32::INFINITY;
    let mut max_db = f32::NEG_INFINITY;
    let mut peak_bin = 0_usize;
    for (i, &raw) in spectrum_dbfs.iter().enumerate() {
        if !raw.is_finite() {
            continue;
        }
        let db = sanitize_db(raw);
        valid_bins += 1;
        if db < min_db {
            min_db = db;
        }
        if db > max_db {
            max_db = db;
            peak_bin = i;
        }
    }
    if valid_bins == 0 || max_db <= DBFS_FLOOR + 0.5 {
        return SpectrumStats {
            valid_bins,
            noise_floor_dbfs: DBFS_FLOOR,
            spectral_flatness: 1.0,
            ..SpectrumStats::default()
        };
    }

    let bin_hz = if sample_rate_hz > 0.0 {
        sample_rate_hz / (n as f32)
    } else {
        0.0
    };
    let peak_offset_hz = sanitize_finite(((peak_bin as f32) - (n / 2) as f32) * bin_hz, 0.0);
    let noise_floor_dbfs = estimate_noise_floor(spectrum_dbfs, min_db, max_db, valid_bins);
    let snr_db = (max_db - noise_floor_dbfs).max(0.0);
    let floor_gate_db = noise_floor_dbfs + 3.0;

    let mut sum_lin = 0.0_f64;
    let mut sum_db_rel = 0.0_f64;
    let mut excess_total = 0.0_f64;
    let mut all_total = 0.0_f64;
    for &raw in spectrum_dbfs {
        if !raw.is_finite() {
            continue;
        }
        let db = sanitize_db(raw);
        let rel = f64::from(db - max_db);
        let p = 10.0_f64.powf(rel * 0.1);
        sum_lin += p;
        sum_db_rel += rel;
        all_total += p;
        if db > floor_gate_db {
            excess_total += p;
        }
    }

    let mean_lin = sum_lin / (valid_bins as f64);
    let mean_log = (sum_db_rel / (valid_bins as f64)) * (f64::from(LN_10) * 0.1);
    let spectral_flatness = if mean_lin > 0.0 {
        sanitize_finite((mean_log.exp() / mean_lin) as f32, 1.0).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let use_excess = excess_total > 0.0 && snr_db >= 6.0;
    let sig_total = if use_excess { excess_total } else { all_total };
    let (obw_99_hz, center_offset_hz) = compute_obw_99(
        spectrum_dbfs,
        max_db,
        floor_gate_db,
        use_excess,
        sig_total,
        bin_hz,
        sample_rate_hz,
    );
    let (carrier_score, carrier_present, spectral_symmetry) = compute_carrier_and_symmetry(
        spectrum_dbfs,
        peak_bin,
        max_db,
        floor_gate_db,
        use_excess,
        sig_total,
        snr_db,
    );

    SpectrumStats {
        valid_bins,
        obw_99_hz,
        center_offset_hz,
        peak_offset_hz,
        noise_floor_dbfs,
        snr_db,
        spectral_flatness,
        carrier_score,
        carrier_present,
        spectral_symmetry,
    }
}

fn compute_mode_scores(f: &SignalFeatures) -> [(SignalMode, f32); AUTO_ID_MODE_COUNT] {
    // Empty, silent, or degenerate inputs unconditionally classify as Noise.
    if f.valid_iq_samples < 8
        || f.valid_spectrum_bins < 8
        || f.sample_rate_hz <= 0.0
        || f.mean_power_dbfs <= DBFS_FLOOR + 1.0
    {
        return [
            (SignalMode::Noise, 1.0),
            (SignalMode::Cw, 0.0),
            (SignalMode::Nfm, 0.0),
            (SignalMode::Wfm, 0.0),
            (SignalMode::Am, 0.0),
            (SignalMode::Ssb, 0.0),
            (SignalMode::DigitalFsk, 0.0),
        ];
    }

    let const_env = f.constant_envelope_score;
    let non_const_env = (1.0 - const_env).clamp(0.0, 1.0);
    let active_sig = ((f.snr_db - 6.0) / 10.0).clamp(0.0, 1.0);
    let narrow_spec = (1.0 - f.spectral_flatness / 0.55).clamp(0.0, 1.0);
    let signal_strength = active_sig * narrow_spec;

    // Noise: high spectral flatness or weak SNR above noise floor.
    let flatness_noise = ((f.spectral_flatness - 0.35) / 0.35).clamp(0.0, 1.0);
    let low_snr_noise = (1.0 - (f.snr_db - 3.0) / 10.0).clamp(0.0, 1.0);
    let mut noise = 0.05 + 1.4 * flatness_noise.max(low_snr_noise);

    // CW: very narrow OBW, low deviation, either strong steady carrier or keyed on-off envelope.
    let cw_bw = (1.0 - (f.obw_99_hz - 1_200.0) / 1_500.0).clamp(0.0, 1.0);
    let cw_dev = (1.0 - (f.freq_dev_rms_hz - 300.0) / 800.0).clamp(0.0, 1.0);
    let cw_carrier: f32 = if f.carrier_present { 1.0 } else { 0.0 };
    let cw_keyed = ((f.silence_fraction - 0.10) / 0.25).clamp(0.0, 1.0)
        * ((f.envelope_variation - 0.25) / 0.35).clamp(0.0, 1.0);
    let cw = signal_strength * cw_bw * cw_dev * (1.25 * cw_carrier.max(0.95 * cw_keyed) + 0.15);

    // WFM: constant envelope + wideband OBW / high RMS frequency deviation.
    let wfm_bw = ((f.obw_99_hz - 30_000.0) / 35_000.0).clamp(0.0, 1.0);
    let wfm_dev = ((f.freq_dev_rms_hz - 12_000.0) / 15_000.0).clamp(0.0, 1.0);
    let wfm = signal_strength * const_env * (0.6 * wfm_bw + 0.4 * wfm_dev) * 1.45;

    // Digital / FSK: constant envelope + bimodal instantaneous frequency distribution.
    let fsk_dev = ((f.freq_dev_rms_hz - 200.0) / 600.0).clamp(0.0, 1.0);
    let fsk_bw = (1.0 - (f.obw_99_hz - 40_000.0) / 40_000.0).clamp(0.0, 1.0);
    let fsk_modal = ((f.fsk_bimodality_score - 0.45) / 0.35).clamp(0.0, 1.0);
    let digital_fsk = signal_strength * const_env * fsk_dev * fsk_bw * fsk_modal * 1.55;

    // NFM: constant envelope + moderate OBW + non-bimodal smooth modulation.
    let nfm_bw_lo = ((f.obw_99_hz - 1_500.0) / 2_000.0).clamp(0.0, 1.0);
    let nfm_bw_hi = (1.0 - (f.obw_99_hz - 28_000.0) / 18_000.0).clamp(0.0, 1.0);
    let nfm_dev_lo = ((f.freq_dev_rms_hz - 400.0) / 1_000.0).clamp(0.0, 1.0);
    let nfm_not_fsk = (1.0 - 0.75 * fsk_modal).clamp(0.0, 1.0);
    let nfm_no_carrier = if f.carrier_present && f.obw_99_hz < 1_500.0 {
        0.2
    } else {
        1.0
    };
    let nfm = signal_strength
        * const_env
        * nfm_bw_lo
        * nfm_bw_hi
        * nfm_dev_lo
        * nfm_not_fsk
        * nfm_no_carrier
        * 1.35;

    // AM: non-constant envelope, strong carrier + symmetric sidebands, low silence.
    let am_carrier = if f.carrier_present {
        0.4 + 0.6 * f.carrier_score
    } else {
        0.0
    };
    let am_sym = ((f.spectral_symmetry - 0.35) / 0.40).clamp(0.0, 1.0);
    let am_env = ((f.envelope_variation - 0.08) / 0.18).clamp(0.0, 1.0);
    let am_bw_lo = ((f.obw_99_hz - 700.0) / 1_000.0).clamp(0.0, 1.0);
    let am_bw_hi = (1.0 - (f.obw_99_hz - 30_000.0) / 20_000.0).clamp(0.0, 1.0);
    let am_not_keyed = (1.0 - (f.silence_fraction - 0.15) / 0.25).clamp(0.0, 1.0);
    let am =
        signal_strength * am_carrier * am_sym * am_env * am_bw_lo * am_bw_hi * am_not_keyed * 1.45;

    // SSB: non-constant envelope, suppressed carrier or asymmetric spectrum, ~0.5–6 kHz OBW.
    let ssb_bw_lo = ((f.obw_99_hz - 400.0) / 600.0).clamp(0.0, 1.0);
    let ssb_bw_hi = (1.0 - (f.obw_99_hz - 5_500.0) / 4_000.0).clamp(0.0, 1.0);
    let ssb_asym = (1.0 - f.spectral_symmetry).clamp(0.0, 1.0);
    let ssb_no_carrier = if f.carrier_present { 0.25 } else { 1.0 };
    let ssb_not_keyed = (1.0 - (f.silence_fraction - 0.20) / 0.25).clamp(0.0, 1.0);
    let ssb_env = non_const_env.max(((f.envelope_variation - 0.06) / 0.20).clamp(0.0, 1.0));
    let ssb = signal_strength
        * ssb_bw_lo
        * ssb_bw_hi
        * ssb_env
        * ssb_not_keyed
        * (0.65 * ssb_no_carrier + 0.55 * ssb_asym)
        * 1.25;

    if flatness_noise < 0.2 && low_snr_noise < 0.2 {
        noise *= 0.25;
    }

    [
        (SignalMode::Cw, cw.max(0.0)),
        (SignalMode::Nfm, nfm.max(0.0)),
        (SignalMode::Wfm, wfm.max(0.0)),
        (SignalMode::Am, am.max(0.0)),
        (SignalMode::Ssb, ssb.max(0.0)),
        (SignalMode::DigitalFsk, digital_fsk.max(0.0)),
        (SignalMode::Noise, noise.max(0.0)),
    ]
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;
    use crate::{SpectrumConfig, WindowType};

    fn run_id(iq: &[Complex32], sr: f32, fft_size: usize) -> AutoIdReport {
        let mut spec = SpectrumEngine::new(SpectrumConfig {
            fft_size,
            window: WindowType::Hann,
            avg_alpha: 0.0,
            offset_db: 0.0,
        });
        identify_with_spectrum(iq, sr, &mut spec)
    }

    fn xorshift64(state: &mut u64) -> f32 {
        let mut x = *state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *state = x;
        ((x >> 40) as f32) / ((1_u64 << 24) as f32)
    }

    fn white_noise_iq(n: usize, amp: f32, seed: u64) -> Vec<Complex32> {
        let mut st = seed;
        (0..n)
            .map(|_| {
                let u1 = xorshift64(&mut st).max(1.0e-6);
                let u2 = xorshift64(&mut st);
                let mag = (-2.0 * u1.ln()).sqrt() * amp;
                let ang = TAU * u2;
                Complex32::new(mag * ang.cos(), mag * ang.sin())
            })
            .collect()
    }

    #[test]
    fn empty_short_silent_and_non_finite_inputs_are_safe() {
        let empty = classify_signal(&[], &[], 48_000.0);
        assert_eq!(empty.top_mode(), SignalMode::Noise);
        assert!((empty.top_candidate().confidence - 1.0).abs() < 1.0e-5);
        assert_eq!(empty.features.obw_99_hz, 0.0);

        let short_iq = [Complex32::new(0.5, -0.5); 3];
        let short_spec = [-20.0_f32; 2];
        let short_rep = classify_signal(&short_iq, &short_spec, 48_000.0);
        assert_eq!(short_rep.top_mode(), SignalMode::Noise);
        assert!(short_rep.features.obw_99_hz.is_finite());

        let nan_iq = [
            Complex32::new(f32::NAN, 0.0),
            Complex32::new(f32::INFINITY, f32::NEG_INFINITY),
            Complex32::new(0.0, f32::NAN),
            Complex32::new(0.5, 0.5),
        ];
        let nan_spec = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -10.0];
        let nan_rep = classify_signal(&nan_iq, &nan_spec, f32::NAN);
        assert_eq!(nan_rep.top_mode(), SignalMode::Noise);
        assert!(nan_rep.features.mean_power_dbfs.is_finite());
        assert!(nan_rep.features.papr_db.is_finite());
        assert!(nan_rep.features.spectral_flatness.is_finite());
        assert!(nan_rep.features.envelope_variation.is_finite());
        assert!(nan_rep.features.constant_envelope_score.is_finite());
        assert!(nan_rep.features.fsk_bimodality_score.is_finite());
        assert!(nan_rep.candidates.iter().all(|c| c.confidence.is_finite()));

        let silence = vec![Complex32::new(0.0, 0.0); 1024];
        let sil_rep = run_id(&silence, 48_000.0, 1024);
        assert_eq!(sil_rep.top_mode(), SignalMode::Noise);
        assert!(!sil_rep.features.carrier_present);

        // Zero sample rate, 1-sample inputs, and extreme finite IQ amplitudes must stay finite.
        let one_iq = [Complex32::new(1.0, 0.0)];
        let one_spec = [0.0_f32];
        let zero_sr = classify_signal(&one_iq, &one_spec, 0.0);
        assert_eq!(zero_sr.top_mode(), SignalMode::Noise);
        assert_eq!(zero_sr.features.sample_rate_hz, 0.0);
        assert_eq!(
            zero_sr.candidates_above(f32::NAN).count(),
            AUTO_ID_MODE_COUNT
        );

        let huge_fsk: Vec<Complex32> = (0..1024)
            .map(|i| {
                let p = if ((i / 20) % 2) == 0 {
                    0.3 * (i as f32)
                } else {
                    -0.3 * (i as f32)
                };
                Complex32::new(1.0e25 * p.cos(), 1.0e25 * p.sin())
            })
            .collect();
        let huge_rep = run_id(&huge_fsk, 48_000.0, 1024);
        assert!(huge_rep.features.freq_dev_rms_hz.is_finite());
        assert!(huge_rep.features.fsk_bimodality_score.is_finite());
        assert!(huge_rep.candidates.iter().all(|c| c.confidence.is_finite()));

        // f32::MAX IQ, odd buffer length, subnormals, and extreme direct SignalFeatures.
        let max_iq: Vec<Complex32> = (0..127)
            .map(|i| {
                let p = 0.2 * (i as f32);
                Complex32::new(f32::MAX * 0.5 * p.cos(), f32::MAX * 0.5 * p.sin())
            })
            .collect();
        let max_rep = run_id(&max_iq, f32::MAX, 127);
        assert!(max_rep.features.mean_power_dbfs.is_finite());
        assert!(max_rep.features.peak_offset_hz.is_finite());
        assert!(max_rep.features.center_offset_hz.is_finite());
        assert!(max_rep.candidates.iter().all(|c| c.confidence.is_finite()));

        let sub_iq = [Complex32::new(f32::from_bits(1), -f32::MIN_POSITIVE); 63];
        let sub_rep = run_id(&sub_iq, 48_000.0, 63);
        assert_eq!(sub_rep.top_mode(), SignalMode::Noise);

        let ext_feat = SignalFeatures {
            sample_rate_hz: f32::MAX,
            valid_iq_samples: 1024,
            valid_spectrum_bins: 1024,
            mean_power_dbfs: f32::MAX,
            peak_power_dbfs: f32::MAX,
            papr_db: f32::MAX,
            obw_99_hz: f32::MAX,
            center_offset_hz: f32::INFINITY,
            peak_offset_hz: f32::NEG_INFINITY,
            noise_floor_dbfs: f32::NAN,
            snr_db: f32::MAX,
            spectral_flatness: f32::NAN,
            envelope_variation: f32::MAX,
            constant_envelope_score: f32::NAN,
            carrier_score: f32::INFINITY,
            carrier_present: true,
            spectral_symmetry: f32::NEG_INFINITY,
            silence_fraction: f32::MAX,
            freq_dev_rms_hz: f32::MAX,
            fsk_bimodality_score: f32::MAX,
        };
        let ext_rep = classify_features(ext_feat);
        assert!(ext_rep.candidates.iter().all(|c| c.confidence.is_finite()));
    }

    #[test]
    fn classifies_white_noise_with_high_flatness() {
        let iq = white_noise_iq(4096, 0.1, 0xCAFE_BABE_1234_5678);
        let rep = run_id(&iq, 48_000.0, 1024);
        assert_eq!(rep.top_mode(), SignalMode::Noise, "rep={rep:?}");
        assert!(
            rep.features.spectral_flatness > 0.45,
            "flatness={}",
            rep.features.spectral_flatness
        );
        assert!(rep.features.papr_db > 4.0, "papr={}", rep.features.papr_db);
    }

    #[test]
    fn classifies_cw_carrier_deterministically() {
        let sr = 48_000.0_f32;
        let iq: Vec<Complex32> = (0..4096)
            .map(|i| {
                let p = TAU * 500.0 * (i as f32) / sr;
                Complex32::new(0.8 * p.cos(), 0.8 * p.sin())
            })
            .collect();
        let rep = run_id(&iq, sr, 1024);
        assert_eq!(rep.top_mode(), SignalMode::Cw, "rep={rep:?}");
        assert!(rep.features.carrier_present);
        assert!(rep.features.constant_envelope_score > 0.99);
        assert!(rep.features.obw_99_hz < 500.0);
        assert!(rep.features.papr_db < 0.1);
        assert!(rep.features.spectral_flatness < 0.05);
        assert_eq!(rep.top_candidate().decoders, &["cw"]);
    }

    #[test]
    fn classifies_nfm_wfm_am_ssb_and_fsk() {
        let sr = 48_000.0_f32;
        let n = 4096_usize;

        // NFM (5 kHz deviation, 1 kHz tone)
        let mut phase = 0.0_f32;
        let nfm_iq: Vec<Complex32> = (0..n)
            .map(|i| {
                let t = (i as f32) / sr;
                phase += TAU * 5_000.0 * (TAU * 1_000.0 * t).sin() / sr;
                Complex32::new(0.8 * phase.cos(), 0.8 * phase.sin())
            })
            .collect();
        let nfm_rep = run_id(&nfm_iq, sr, 1024);
        assert_eq!(nfm_rep.top_mode(), SignalMode::Nfm, "nfm={nfm_rep:?}");
        assert!(nfm_rep.features.constant_envelope_score > 0.95);
        assert!(nfm_rep.features.obw_99_hz > 5_000.0 && nfm_rep.features.obw_99_hz < 20_000.0);

        // WFM (75 kHz deviation at 240 kHz sample rate)
        let wfm_sr = 240_000.0_f32;
        let mut wphase = 0.0_f32;
        let wfm_iq: Vec<Complex32> = (0..n)
            .map(|i| {
                let t = (i as f32) / wfm_sr;
                wphase += TAU * 75_000.0 * (TAU * 1_000.0 * t).sin() / wfm_sr;
                Complex32::new(0.8 * wphase.cos(), 0.8 * wphase.sin())
            })
            .collect();
        let wfm_rep = run_id(&wfm_iq, wfm_sr, 1024);
        assert_eq!(wfm_rep.top_mode(), SignalMode::Wfm, "wfm={wfm_rep:?}");
        assert!(wfm_rep.features.obw_99_hz > 100_000.0);

        // AM (m = 0.7, 1.5 kHz tone)
        let am_iq: Vec<Complex32> = (0..n)
            .map(|i| {
                let t = (i as f32) / sr;
                let env = (1.0 + 0.7 * (TAU * 1_500.0 * t).sin()) / 1.7;
                Complex32::new(env, 0.0)
            })
            .collect();
        let am_rep = run_id(&am_iq, sr, 1024);
        assert_eq!(am_rep.top_mode(), SignalMode::Am, "am={am_rep:?}");
        assert!(am_rep.features.carrier_present);
        assert!(am_rep.features.spectral_symmetry > 0.7);

        // SSB multi-tone USB (400, 900, 1500, 2200 Hz positive frequencies only)
        let ssb_iq: Vec<Complex32> = (0..n)
            .map(|i| {
                let t = (i as f32) / sr;
                let mut acc = Complex32::new(0.0, 0.0);
                for f in [400.0_f32, 900.0, 1_500.0, 2_200.0] {
                    let p = TAU * f * t;
                    acc += Complex32::new(0.2 * p.cos(), 0.2 * p.sin());
                }
                acc
            })
            .collect();
        let ssb_rep = run_id(&ssb_iq, sr, 1024);
        assert_eq!(ssb_rep.top_mode(), SignalMode::Ssb, "ssb={ssb_rep:?}");
        assert!(ssb_rep.features.obw_99_hz > 1_000.0 && ssb_rep.features.obw_99_hz < 3_500.0);
        assert!(ssb_rep.features.spectral_symmetry < 0.75);
        assert!(ssb_rep.features.center_offset_hz > 500.0);

        // 2-FSK (±2.4 kHz shift, 1200 baud)
        let mut fphase = 0.0_f32;
        let fsk_iq: Vec<Complex32> = (0..n)
            .map(|i| {
                let sym = if ((i / 40) % 2) == 0 { 1.0 } else { -1.0 };
                fphase += TAU * 2_400.0 * sym / sr;
                Complex32::new(0.8 * fphase.cos(), 0.8 * fphase.sin())
            })
            .collect();
        let fsk_rep = run_id(&fsk_iq, sr, 1024);
        assert_eq!(
            fsk_rep.top_mode(),
            SignalMode::DigitalFsk,
            "fsk={fsk_rep:?}"
        );
        assert!(fsk_rep.features.fsk_bimodality_score > 0.8);
    }
}
