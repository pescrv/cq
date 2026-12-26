//! Zero-allocation analog demodulators: NFM (+ CTCSS, squelch, burst rejection),
//! WFM (50/75 µs de-emphasis), AM/SAM (PLL synchronous AM), SSB (USB/LSB phasing), and CW.

use std::f32::consts::{FRAC_1_SQRT_2, PI, TAU};

use num_complex::Complex32;

use crate::{clamp_f64_to_f32, mean_power_dbfs, SimpleSquelch};

/// Standard 50-tone EIA/TIA CTCSS (PL) sub-audible tone frequencies in Hz.
pub const CTCSS_TONES_HZ: [f32; 50] = [
    67.0, 69.3, 71.9, 74.4, 77.0, 79.7, 82.5, 85.4, 88.5, 91.5, 94.8, 97.4, 100.0, 103.5, 107.2,
    110.9, 114.8, 118.8, 123.0, 127.3, 131.8, 136.5, 141.3, 146.2, 151.4, 156.7, 159.8, 162.2,
    165.5, 167.9, 171.3, 173.8, 177.3, 179.9, 183.5, 186.2, 189.9, 192.8, 196.6, 199.5, 203.5,
    206.5, 210.7, 218.1, 225.7, 229.1, 233.6, 241.8, 250.3, 254.1,
];

/// FM de-emphasis time constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DeEmphasis {
    /// Disabled (e.g., raw discriminator output for packet decoders).
    Off,
    /// 50 µs (Europe / ITU Region 1, Japan, Australia).
    #[default]
    Eu50us,
    /// 75 µs (North America / Americas).
    Us75us,
}

impl DeEmphasis {
    pub const fn tau_secs(self) -> Option<f32> {
        match self {
            Self::Off => None,
            Self::Eu50us => Some(50.0e-6),
            Self::Us75us => Some(75.0e-6),
        }
    }
}

/// One-pole IIR de-emphasis filter.
#[derive(Debug, Clone)]
pub struct DeEmphasisFilter {
    alpha: f32,
    state: f32,
}

impl DeEmphasisFilter {
    pub fn new(mode: DeEmphasis, sample_rate_hz: f32) -> Self {
        let alpha = match mode.tau_secs() {
            Some(tau) if sample_rate_hz.is_finite() && sample_rate_hz > 0.0 => {
                (-1.0 / (tau * sample_rate_hz)).exp().clamp(0.0, 0.999_999)
            }
            _ => 0.0,
        };
        Self { alpha, state: 0.0 }
    }

    pub fn reset(&mut self) {
        self.state = 0.0;
    }

    #[inline]
    pub fn process_sample(&mut self, x: f32) -> f32 {
        if !x.is_finite() {
            return 0.0;
        }
        if self.alpha <= 0.0 {
            return x;
        }
        let alpha = f64::from(self.alpha);
        let y = (1.0 - alpha) * f64::from(x) + alpha * f64::from(self.state);
        if y.is_finite() {
            let y_clamped = clamp_f64_to_f32(y);
            self.state = y_clamped;
            y_clamped
        } else {
            self.state = 0.0;
            0.0
        }
    }
}

/// One-pole DC-blocking high-pass filter.
#[derive(Debug, Clone)]
pub struct DcBlocker {
    r: f32,
    prev_in: f32,
    prev_out: f32,
}

impl DcBlocker {
    pub fn new(r: f32) -> Self {
        Self {
            r: if r.is_finite() {
                r.clamp(0.5, 0.9999)
            } else {
                0.995
            },
            prev_in: 0.0,
            prev_out: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.prev_in = 0.0;
        self.prev_out = 0.0;
    }

    #[inline]
    pub fn process_sample(&mut self, x: f32) -> f32 {
        if !x.is_finite() {
            return 0.0;
        }
        let y =
            f64::from(x) - f64::from(self.prev_in) + f64::from(self.r) * f64::from(self.prev_out);
        if y.is_finite() {
            let y_clamped = clamp_f64_to_f32(y);
            self.prev_in = x;
            self.prev_out = y_clamped;
            y_clamped
        } else {
            self.prev_in = 0.0;
            self.prev_out = 0.0;
            0.0
        }
    }
}

/// Direct Form II Transposed second-order biquad filter (low-pass).
#[derive(Debug, Clone)]
pub struct BiquadLpf {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl BiquadLpf {
    pub fn new(cutoff_hz: f32, sample_rate_hz: f32, q: f32) -> Self {
        let sr = if sample_rate_hz.is_finite() {
            f64::from(sample_rate_hz.max(1.0))
        } else {
            1.0
        };
        let fc_max = sr * 0.45;
        let fc = if cutoff_hz.is_finite() {
            f64::from(cutoff_hz).clamp(fc_max.min(1.0), fc_max)
        } else {
            fc_max.min(1.0)
        };
        let q = if q.is_finite() {
            f64::from(q.max(0.1))
        } else {
            f64::from(FRAC_1_SQRT_2)
        };
        let omega = std::f64::consts::TAU * fc / sr;
        let (sin_w, cos_w) = omega.sin_cos();
        let alpha = sin_w.max(0.0) / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: (((1.0 - cos_w) * 0.5) / a0) as f32,
            b1: ((1.0 - cos_w) / a0) as f32,
            b2: (((1.0 - cos_w) * 0.5) / a0) as f32,
            a1: ((-2.0 * cos_w) / a0) as f32,
            a2: ((1.0 - alpha) / a0) as f32,
            z1: 0.0,
            z2: 0.0,
        }
    }

    pub fn butterworth(cutoff_hz: f32, sample_rate_hz: f32) -> Self {
        Self::new(cutoff_hz, sample_rate_hz, FRAC_1_SQRT_2)
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[inline]
    pub fn process_sample(&mut self, x: f32) -> f32 {
        if !x.is_finite() {
            return 0.0;
        }
        let x64 = f64::from(x);
        let y = f64::from(self.b0) * x64 + f64::from(self.z1);
        let z1 = f64::from(self.b1) * x64 - f64::from(self.a1) * y + f64::from(self.z2);
        let z2 = f64::from(self.b2) * x64 - f64::from(self.a2) * y;
        if y.is_finite() && z1.is_finite() && z2.is_finite() {
            self.z1 = clamp_f64_to_f32(z1);
            self.z2 = clamp_f64_to_f32(z2);
            clamp_f64_to_f32(y)
        } else {
            self.z1 = 0.0;
            self.z2 = 0.0;
            0.0
        }
    }
}

/// Quadrature polar FM discriminator returning instantaneous phase delta in radians.
#[derive(Debug, Clone, Default)]
pub struct FmDiscriminator {
    prev: Complex32,
}

impl FmDiscriminator {
    pub fn new() -> Self {
        Self {
            prev: Complex32::new(1.0, 0.0),
        }
    }

    pub fn reset(&mut self) {
        self.prev = Complex32::new(1.0, 0.0);
    }

    #[inline]
    pub fn process_sample(&mut self, s: Complex32) -> f32 {
        if !s.re.is_finite() || !s.im.is_finite() {
            self.prev = Complex32::new(1.0, 0.0);
            return 0.0;
        }
        let re =
            f64::from(s.re) * f64::from(self.prev.re) + f64::from(s.im) * f64::from(self.prev.im);
        let im =
            f64::from(s.im) * f64::from(self.prev.re) - f64::from(s.re) * f64::from(self.prev.im);
        self.prev = s;
        if re.is_finite() && im.is_finite() {
            im.atan2(re) as f32
        } else {
            0.0
        }
    }
}

/// Zero-allocation Goertzel bank detecting standard 50-tone CTCSS sub-audible tones.
#[derive(Debug, Clone)]
pub struct CtcssDetector {
    coeffs: [f64; CTCSS_TONES_HZ.len()],
    s1: [f64; CTCSS_TONES_HZ.len()],
    s2: [f64; CTCSS_TONES_HZ.len()],
    window_samples: usize,
    count: usize,
    energy_sum: f64,
    min_snr_db: f32,
    min_amplitude: f32,
    last_tone_hz: Option<f32>,
    last_snr_db: f32,
}

impl CtcssDetector {
    /// Create a CTCSS detector operating at `sample_rate_hz`.
    ///
    /// Uses a 400 ms analysis window (2.5 Hz bin resolution) so closely spaced
    /// tones such as `67.0 Hz` and `69.3 Hz` are resolved cleanly.
    pub fn new(sample_rate_hz: f32) -> Self {
        let sr = if sample_rate_hz.is_finite() {
            sample_rate_hz.clamp(1.0, 1.0e7)
        } else {
            1.0
        };
        let sr64 = f64::from(sr);
        let mut coeffs = [0.0_f64; CTCSS_TONES_HZ.len()];
        for (i, &tone) in CTCSS_TONES_HZ.iter().enumerate() {
            coeffs[i] = 2.0 * (std::f64::consts::TAU * f64::from(tone) / sr64).cos();
        }
        let window_samples = ((sr * 0.40) as usize).max(64);
        Self {
            coeffs,
            s1: [0.0; CTCSS_TONES_HZ.len()],
            s2: [0.0; CTCSS_TONES_HZ.len()],
            window_samples,
            count: 0,
            energy_sum: 0.0,
            min_snr_db: 10.0,
            min_amplitude: 0.01,
            last_tone_hz: None,
            last_snr_db: 0.0,
        }
    }

    pub fn set_thresholds(&mut self, min_snr_db: f32, min_amplitude: f32) {
        if min_snr_db.is_finite() {
            self.min_snr_db = min_snr_db;
        }
        if min_amplitude.is_finite() {
            self.min_amplitude = min_amplitude.max(0.0);
        }
    }

    pub fn reset(&mut self) {
        self.s1 = [0.0; CTCSS_TONES_HZ.len()];
        self.s2 = [0.0; CTCSS_TONES_HZ.len()];
        self.count = 0;
        self.energy_sum = 0.0;
        self.last_tone_hz = None;
        self.last_snr_db = 0.0;
    }

    pub fn detected_tone_hz(&self) -> Option<f32> {
        self.last_tone_hz
    }

    pub fn last_snr_db(&self) -> f32 {
        self.last_snr_db
    }

    /// Feed a single discriminator sample into all 50 Goertzel bins (zero allocations).
    #[inline]
    pub fn process_sample(&mut self, x: f32) {
        if !x.is_finite() {
            return;
        }
        let x64 = f64::from(x);
        let e = self.energy_sum + x64 * x64;
        if e.is_finite() {
            self.energy_sum = e;
        }
        for i in 0..CTCSS_TONES_HZ.len() {
            let s0 = x64 + self.coeffs[i] * self.s1[i] - self.s2[i];
            if s0.is_finite() {
                self.s2[i] = self.s1[i];
                self.s1[i] = s0;
            } else {
                self.s2[i] = 0.0;
                self.s1[i] = 0.0;
            }
        }
        self.count += 1;
        if self.count >= self.window_samples {
            self.finalize_window();
        }
    }

    fn finalize_window(&mut self) {
        let n = self.count as f64;
        let inv_n2 = 1.0 / (n * n).max(1.0);
        let mut best_idx = 0_usize;
        let mut best_pow = 0.0_f64;
        let mut sum_pow = 0.0_f64;

        for i in 0..CTCSS_TONES_HZ.len() {
            let s1 = self.s1[i];
            let s2 = self.s2[i];
            let p = (s1 * s1 + s2 * s2 - self.coeffs[i] * s1 * s2).max(0.0) * 4.0 * inv_n2;
            if p.is_finite() {
                sum_pow += p;
                if p > best_pow {
                    best_pow = p;
                    best_idx = i;
                }
            }
        }

        if best_pow.is_finite() && sum_pow.is_finite() {
            let avg_other =
                ((sum_pow - best_pow) / ((CTCSS_TONES_HZ.len() - 1) as f64)).max(1.0e-12);
            let snr_db = (10.0 * (best_pow.max(1.0e-12) / avg_other).log10()) as f32;
            let est_amp = best_pow.sqrt() as f32;

            self.last_snr_db = if snr_db.is_finite() { snr_db } else { 0.0 };
            if snr_db.is_finite()
                && est_amp.is_finite()
                && snr_db >= self.min_snr_db
                && est_amp >= self.min_amplitude
            {
                self.last_tone_hz = Some(CTCSS_TONES_HZ[best_idx]);
            } else {
                self.last_tone_hz = None;
            }
        } else {
            self.last_snr_db = 0.0;
            self.last_tone_hz = None;
        }

        self.s1 = [0.0; CTCSS_TONES_HZ.len()];
        self.s2 = [0.0; CTCSS_TONES_HZ.len()];
        self.count = 0;
        self.energy_sum = 0.0;
    }
}

/// Configuration for [`NfmDemod`].
#[derive(Debug, Clone, Copy)]
pub struct NfmConfig {
    pub sample_rate_hz: f32,
    pub max_deviation_hz: f32,
    pub de_emphasis: DeEmphasis,
    pub audio_cutoff_hz: f32,
    pub squelch_threshold_dbfs: f32,
    pub squelch_hysteresis_db: f32,
    /// Instantaneous deviation multiple above which isolated wideband bursts are muted.
    /// Continuous noise (an empty channel) is not muted; that is the squelch's job.
    pub burst_reject_ratio: f32,
    /// Hold duration (in samples) after a detected wideband burst.
    pub burst_hold_samples: usize,
}

impl NfmConfig {
    pub fn standard(sample_rate_hz: f32) -> Self {
        let sr = if sample_rate_hz.is_finite() && sample_rate_hz > 0.0 {
            sample_rate_hz.min(1.0e7)
        } else {
            1.0
        };
        Self {
            sample_rate_hz,
            max_deviation_hz: 5_000.0,
            de_emphasis: DeEmphasis::Eu50us,
            audio_cutoff_hz: 3_000.0,
            squelch_threshold_dbfs: -50.0,
            squelch_hysteresis_db: 3.0,
            burst_reject_ratio: 1.8,
            burst_hold_samples: ((sr * 0.002) as usize).max(16),
        }
    }
}

/// Telemetry snapshot emitted by [`NfmDemod::process`].
#[derive(Debug, Clone, Copy, Default)]
pub struct NfmStats {
    pub rf_power_dbfs: f32,
    pub squelch_open: bool,
    pub ctcss_hz: Option<f32>,
    pub ctcss_snr_db: f32,
    pub burst_rejected_samples: usize,
}

/// Narrowband FM demodulator with CTCSS detection, hysteresis squelch, and burst rejection.
pub struct NfmDemod {
    disc: FmDiscriminator,
    inv_max_dphi: f32,
    de_emph: DeEmphasisFilter,
    lpf: BiquadLpf,
    dc_block: DcBlocker,
    squelch: SimpleSquelch,
    ctcss: CtcssDetector,
    burst_threshold_rad: f32,
    burst_hold_samples: usize,
    burst_hold_remaining: usize,
    burst_rejected_total: u64,
    /// Running share of samples flagged as bursts, and its per-sample smoothing factor.
    burst_density: f32,
    burst_density_alpha: f32,
    noise_like: bool,
    prev_raw: f32,
}

/// Isolated impulses flag a small share of the samples; noise without a carrier flags nearly all
/// of them. Above the first share burst rejection stands aside, below the second it resumes.
const BURST_DENSITY_NOISE: f32 = 0.25;
const BURST_DENSITY_IMPULSIVE: f32 = 0.10;

impl NfmDemod {
    pub fn new(config: NfmConfig) -> Self {
        let sr = if config.sample_rate_hz.is_finite() {
            config.sample_rate_hz.max(1.0)
        } else {
            1.0
        };
        let dev = if config.max_deviation_hz.is_finite() {
            config.max_deviation_hz.max(100.0)
        } else {
            100.0
        };
        let max_dphi = (std::f64::consts::TAU * f64::from(dev) / f64::from(sr)) as f32;
        let inv_max_dphi = if max_dphi.is_finite() && max_dphi > 1.0e-12 {
            1.0 / max_dphi
        } else {
            0.0
        };
        let ratio = if config.burst_reject_ratio.is_finite() {
            config.burst_reject_ratio.max(1.1)
        } else {
            1.8
        };
        Self {
            disc: FmDiscriminator::new(),
            inv_max_dphi,
            de_emph: DeEmphasisFilter::new(config.de_emphasis, sr),
            lpf: BiquadLpf::butterworth(config.audio_cutoff_hz, sr),
            dc_block: DcBlocker::new(0.995),
            squelch: SimpleSquelch::new(
                config.squelch_threshold_dbfs,
                config.squelch_hysteresis_db,
            ),
            ctcss: CtcssDetector::new(sr),
            burst_threshold_rad: (max_dphi * ratio).min(PI * 0.95),
            burst_hold_samples: config.burst_hold_samples,
            burst_hold_remaining: 0,
            burst_rejected_total: 0,
            burst_density: 0.0,
            // Ten hold times (20 ms by default), so one impulse alone reaches about 10 %.
            burst_density_alpha: 1.0 / (config.burst_hold_samples.max(16) as f32 * 10.0),
            noise_like: false,
            prev_raw: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.disc.reset();
        self.de_emph.reset();
        self.lpf.reset();
        self.dc_block.reset();
        self.squelch.reset();
        self.ctcss.reset();
        self.burst_hold_remaining = 0;
        self.burst_rejected_total = 0;
        self.burst_density = 0.0;
        self.noise_like = false;
        self.prev_raw = 0.0;
    }

    pub fn total_burst_rejected(&self) -> u64 {
        self.burst_rejected_total
    }

    pub fn is_squelch_open(&self) -> bool {
        self.squelch.is_open()
    }

    pub fn ctcss_tone_hz(&self) -> Option<f32> {
        self.ctcss.detected_tone_hz()
    }

    /// Demodulate `input` IQ samples into `output` audio samples (zero allocations).
    pub fn process(&mut self, input: &[Complex32], output: &mut [f32]) -> NfmStats {
        if input.is_empty() {
            return NfmStats {
                rf_power_dbfs: crate::DBFS_FLOOR,
                squelch_open: self.squelch.is_open(),
                ctcss_hz: self.ctcss.detected_tone_hz(),
                ctcss_snr_db: self.ctcss.last_snr_db(),
                burst_rejected_samples: 0,
            };
        }
        let rf_power_dbfs = mean_power_dbfs(input);
        let squelch_open = self.squelch.update(rf_power_dbfs);
        let n = input.len().min(output.len());
        let mut burst_rejected = 0_usize;

        for i in 0..n {
            let dphi = self.disc.process_sample(input[i]);
            let norm = (dphi * self.inv_max_dphi).clamp(-4.0, 4.0);
            let slew = (norm - self.prev_raw).abs();
            self.prev_raw = norm;

            // Detect impulsive wideband deviation spikes or extreme slew bursts.
            if dphi.abs() > self.burst_threshold_rad || slew > 2.2 {
                self.burst_hold_remaining = self.burst_hold_samples;
            }

            let flagged = self.burst_hold_remaining > 0;
            self.burst_hold_remaining = self.burst_hold_remaining.saturating_sub(1);
            let target = if flagged { 1.0 } else { 0.0 };
            self.burst_density += self.burst_density_alpha * (target - self.burst_density);
            self.noise_like = self.burst_density
                > if self.noise_like {
                    BURST_DENSITY_IMPULSIVE
                } else {
                    BURST_DENSITY_NOISE
                };

            if flagged && !self.noise_like {
                burst_rejected += 1;
                self.burst_rejected_total = self.burst_rejected_total.saturating_add(1);
                output[i] = 0.0;
                continue;
            }

            // Feed raw pre-de-emphasis discriminator to CTCSS detector when squelch is open.
            if squelch_open {
                self.ctcss.process_sample(norm);
                let y = self.de_emph.process_sample(norm);
                let y = self.lpf.process_sample(y);
                let y = self.dc_block.process_sample(y);
                output[i] = y;
            } else {
                output[i] = 0.0;
            }
        }

        NfmStats {
            rf_power_dbfs,
            squelch_open,
            ctcss_hz: self.ctcss.detected_tone_hz(),
            ctcss_snr_db: self.ctcss.last_snr_db(),
            burst_rejected_samples: burst_rejected,
        }
    }
}

/// Wideband broadcast FM mono demodulator with selectable 50/75 µs de-emphasis.
#[derive(Debug, Clone)]
pub struct WfmDemod {
    disc: FmDiscriminator,
    inv_max_dphi: f32,
    de_emph: DeEmphasisFilter,
    lpf: BiquadLpf,
    dc_block: DcBlocker,
}

impl WfmDemod {
    pub fn new(sample_rate_hz: f32, max_deviation_hz: f32, de_emphasis: DeEmphasis) -> Self {
        let sr = if sample_rate_hz.is_finite() {
            sample_rate_hz.max(1.0)
        } else {
            1.0
        };
        let dev = if max_deviation_hz.is_finite() {
            max_deviation_hz.max(1_000.0)
        } else {
            1_000.0
        };
        let max_dphi = (std::f64::consts::TAU * f64::from(dev) / f64::from(sr)) as f32;
        let inv_max_dphi = if max_dphi.is_finite() && max_dphi > 1.0e-12 {
            1.0 / max_dphi
        } else {
            0.0
        };
        Self {
            disc: FmDiscriminator::new(),
            inv_max_dphi,
            de_emph: DeEmphasisFilter::new(de_emphasis, sr),
            lpf: BiquadLpf::butterworth(15_000.0, sr),
            // ~30 Hz corner at any channel rate; a fixed pole would cut bass below ~200 Hz.
            dc_block: DcBlocker::new((-TAU * 30.0 / sr).exp()),
        }
    }

    pub fn broadcast_eu(sample_rate_hz: f32) -> Self {
        Self::new(sample_rate_hz, 75_000.0, DeEmphasis::Eu50us)
    }

    pub fn broadcast_us(sample_rate_hz: f32) -> Self {
        Self::new(sample_rate_hz, 75_000.0, DeEmphasis::Us75us)
    }

    pub fn reset(&mut self) {
        self.disc.reset();
        self.de_emph.reset();
        self.lpf.reset();
        self.dc_block.reset();
    }

    pub fn process(&mut self, input: &[Complex32], output: &mut [f32]) -> usize {
        let n = input.len().min(output.len());
        for i in 0..n {
            let dphi = self.disc.process_sample(input[i]);
            let norm = dphi * self.inv_max_dphi;
            let y = self.de_emph.process_sample(norm);
            let y = self.lpf.process_sample(y);
            output[i] = self.dc_block.process_sample(y);
        }
        n
    }
}

/// AM demodulation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AmMode {
    /// Non-coherent envelope detector (`|s[n]|`).
    #[default]
    Envelope,
    /// Synchronous AM using a second-order carrier-tracking PLL.
    Synchronous,
}

/// AM / Synchronous AM (SAM) demodulator.
#[derive(Debug, Clone)]
pub struct AmDemod {
    mode: AmMode,
    sample_rate_hz: f32,
    lpf: BiquadLpf,
    dc_block: DcBlocker,
    pll_phase: f32,
    pll_freq: f32,
    pll_kp: f32,
    pll_ki: f32,
    max_pll_freq: f32,
    lock_metric: f32,
}

impl AmDemod {
    pub fn new(sample_rate_hz: f32, audio_cutoff_hz: f32, mode: AmMode) -> Self {
        let sr = if sample_rate_hz.is_finite() {
            sample_rate_hz.max(1.0)
        } else {
            1.0
        };
        // Critically damped 2nd-order PLL loop (~35 Hz loop bandwidth).
        let bw = (TAU * 35.0 / sr).clamp(1.0e-4, 0.25);
        let zeta = FRAC_1_SQRT_2;
        let denom = 1.0 + 2.0 * zeta * bw + bw * bw;
        let pll_prop = (4.0 * zeta * bw) / denom;
        let pll_integ = (4.0 * bw * bw) / denom;
        let max_pll_freq = (TAU * 2_500.0 / sr).min(PI);

        Self {
            mode,
            sample_rate_hz: sr,
            lpf: BiquadLpf::butterworth(audio_cutoff_hz, sr),
            dc_block: DcBlocker::new(0.995),
            pll_phase: 0.0,
            pll_freq: 0.0,
            pll_kp: pll_prop,
            pll_ki: pll_integ,
            max_pll_freq,
            lock_metric: 0.0,
        }
    }

    pub fn mode(&self) -> AmMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: AmMode) {
        self.mode = mode;
    }

    pub fn reset(&mut self) {
        self.lpf.reset();
        self.dc_block.reset();
        self.pll_phase = 0.0;
        self.pll_freq = 0.0;
        self.lock_metric = 0.0;
    }

    /// Estimated residual carrier offset tracked by the SAM PLL, in Hz.
    pub fn carrier_offset_hz(&self) -> f32 {
        self.pll_freq * self.sample_rate_hz / TAU
    }

    /// `true` when the SAM PLL reports coherent carrier lock.
    pub fn is_carrier_locked(&self) -> bool {
        self.mode == AmMode::Synchronous && self.lock_metric > 0.6
    }

    pub fn process(&mut self, input: &[Complex32], output: &mut [f32]) -> usize {
        const MAX_F64: f64 = f32::MAX as f64;
        let n = input.len().min(output.len());
        for i in 0..n {
            let s = input[i];
            let det = if !s.re.is_finite() || !s.im.is_finite() {
                0.0
            } else {
                match self.mode {
                    AmMode::Envelope => {
                        let mag = f64::from(s.re).hypot(f64::from(s.im));
                        if mag.is_finite() {
                            mag.min(MAX_F64) as f32
                        } else {
                            0.0
                        }
                    }
                    AmMode::Synchronous => {
                        let (sin_p, cos_p) = self.pll_phase.sin_cos();
                        let s_re = f64::from(s.re);
                        let s_im = f64::from(s.im);
                        let c = f64::from(cos_p);
                        let sn = f64::from(sin_p);
                        let mixed_re = s_re * c + s_im * sn;
                        let mixed_im = s_im * c - s_re * sn;
                        let mag = mixed_re.hypot(mixed_im);
                        let valid_mag = mag > 1.0e-6 && mag.is_finite();
                        let err = if valid_mag {
                            mixed_im.atan2(mixed_re) as f32
                        } else {
                            0.0
                        };
                        self.pll_freq = (self.pll_freq + self.pll_ki * err)
                            .clamp(-self.max_pll_freq, self.max_pll_freq);
                        self.pll_phase += self.pll_freq + self.pll_kp * err;
                        if self.pll_phase >= TAU {
                            self.pll_phase -= TAU;
                        } else if self.pll_phase <= -TAU {
                            self.pll_phase += TAU;
                        }
                        let coh = if valid_mag {
                            (mixed_re / mag).abs() as f32
                        } else {
                            0.0
                        };
                        let next_lock = 0.99 * self.lock_metric + 0.01 * coh;
                        if next_lock.is_finite() {
                            self.lock_metric = next_lock;
                        }
                        if mixed_re.is_finite() {
                            mixed_re.clamp(-MAX_F64, MAX_F64) as f32
                        } else {
                            0.0
                        }
                    }
                }
            };
            let y = self.dc_block.process_sample(det);
            output[i] = self.lpf.process_sample(y);
        }
        n
    }
}

/// SSB sideband selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sideband {
    #[default]
    Usb,
    Lsb,
}

const HILBERT_PAIRS: usize = 16;
const HILBERT_LEN: usize = HILBERT_PAIRS * 4 - 1; // 63 taps (odd, antisymmetric)
const HILBERT_CENTER: usize = HILBERT_LEN / 2; // 31

/// Phasing (Hilbert-transform FIR) SSB demodulator for USB and LSB.
///
/// Zero heap allocations in [`Self::process`]. Only odd-indexed antisymmetric
/// taps are non-zero (16 multiply-adds per sample).
#[derive(Debug, Clone)]
pub struct SsbDemod {
    sideband: Sideband,
    taps: [f32; HILBERT_PAIRS],
    i_hist: [f32; HILBERT_LEN],
    q_hist: [f32; HILBERT_LEN],
    idx: usize,
    lpf: BiquadLpf,
    dc_block: DcBlocker,
}

impl SsbDemod {
    pub fn new(sample_rate_hz: f32, sideband: Sideband, audio_cutoff_hz: f32) -> Self {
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
            taps,
            i_hist: [0.0; HILBERT_LEN],
            q_hist: [0.0; HILBERT_LEN],
            idx: 0,
            lpf: BiquadLpf::butterworth(audio_cutoff_hz, sample_rate_hz),
            dc_block: DcBlocker::new(0.995),
        }
    }

    pub fn sideband(&self) -> Sideband {
        self.sideband
    }

    pub fn set_sideband(&mut self, sideband: Sideband) {
        self.sideband = sideband;
    }

    pub fn reset(&mut self) {
        self.i_hist = [0.0; HILBERT_LEN];
        self.q_hist = [0.0; HILBERT_LEN];
        self.idx = 0;
        self.lpf.reset();
        self.dc_block.reset();
    }

    pub fn process(&mut self, input: &[Complex32], output: &mut [f32]) -> usize {
        const MAX_F64: f64 = f32::MAX as f64;
        let n = input.len().min(output.len());
        let sign = match self.sideband {
            Sideband::Usb => -1.0_f64,
            Sideband::Lsb => 1.0_f64,
        };
        for i in 0..n {
            let re = if input[i].re.is_finite() {
                input[i].re
            } else {
                0.0
            };
            let im = if input[i].im.is_finite() {
                input[i].im
            } else {
                0.0
            };
            self.i_hist[self.idx] = re;
            self.q_hist[self.idx] = im;

            let center = (self.idx + HILBERT_LEN - HILBERT_CENTER) % HILBERT_LEN;
            let i_del = f64::from(self.i_hist[center]);

            let mut q_hilb = 0.0_f64;
            for k in 0..HILBERT_PAIRS {
                let d = 2 * k + 1;
                let past = f64::from(self.q_hist[(center + HILBERT_LEN - d) % HILBERT_LEN]);
                let future = f64::from(self.q_hist[(center + d) % HILBERT_LEN]);
                q_hilb += f64::from(self.taps[k]) * (past - future);
            }

            let raw64 = 0.5 * (i_del + sign * q_hilb);
            let raw = if raw64.is_finite() {
                raw64.clamp(-MAX_F64, MAX_F64) as f32
            } else {
                0.0
            };
            let y = self.lpf.process_sample(raw);
            output[i] = self.dc_block.process_sample(y);

            self.idx = (self.idx + 1) % HILBERT_LEN;
        }
        n
    }
}

/// Narrowband CW (Morse) demodulator with selectable IF filter width and BFO pitch.
#[derive(Debug, Clone)]
pub struct CwDemod {
    i_lpf_1: BiquadLpf,
    i_lpf_2: BiquadLpf,
    q_lpf_1: BiquadLpf,
    q_lpf_2: BiquadLpf,
    bfo_phase: f32,
    bfo_inc: f32,
}

impl CwDemod {
    /// Create a CW demodulator centered at baseband DC, shifted up to `pitch_hz`.
    ///
    /// `bandwidth_hz` sets the total double-sided passband width (each I/Q LPF
    /// runs at `bandwidth_hz / 2`).
    pub fn new(sample_rate_hz: f32, pitch_hz: f32, bandwidth_hz: f32) -> Self {
        let sr = if sample_rate_hz.is_finite() {
            sample_rate_hz.max(1.0)
        } else {
            1.0
        };
        let half_bw = if bandwidth_hz.is_finite() {
            (bandwidth_hz * 0.5).max(50.0)
        } else {
            50.0
        };
        let bfo_inc = if pitch_hz.is_finite() {
            let cycles = (f64::from(pitch_hz) / f64::from(sr)).rem_euclid(1.0);
            (cycles * std::f64::consts::TAU) as f32
        } else {
            0.0
        };
        Self {
            i_lpf_1: BiquadLpf::butterworth(half_bw, sr),
            i_lpf_2: BiquadLpf::butterworth(half_bw, sr),
            q_lpf_1: BiquadLpf::butterworth(half_bw, sr),
            q_lpf_2: BiquadLpf::butterworth(half_bw, sr),
            bfo_phase: 0.0,
            bfo_inc,
        }
    }

    pub fn reset(&mut self) {
        self.i_lpf_1.reset();
        self.i_lpf_2.reset();
        self.q_lpf_1.reset();
        self.q_lpf_2.reset();
        self.bfo_phase = 0.0;
    }

    pub fn process(&mut self, input: &[Complex32], output: &mut [f32]) -> usize {
        const MAX_F64: f64 = f32::MAX as f64;
        let n = input.len().min(output.len());
        for i in 0..n {
            let fi = self
                .i_lpf_2
                .process_sample(self.i_lpf_1.process_sample(input[i].re));
            let fq = self
                .q_lpf_2
                .process_sample(self.q_lpf_1.process_sample(input[i].im));
            let (sin_p, cos_p) = self.bfo_phase.sin_cos();
            let y = f64::from(fi) * f64::from(cos_p) - f64::from(fq) * f64::from(sin_p);
            output[i] = if y.is_finite() {
                y.clamp(-MAX_F64, MAX_F64) as f32
            } else {
                0.0
            };
            self.bfo_phase += self.bfo_inc;
            if self.bfo_phase >= TAU {
                self.bfo_phase -= TAU;
            } else if self.bfo_phase < 0.0 {
                self.bfo_phase += TAU;
            }
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms_f32(s: &[f32]) -> f32 {
        let sum: f32 = s.iter().map(|x| x * x).sum();
        (sum / (s.len().max(1) as f32)).sqrt()
    }

    #[test]
    fn nfm_detects_ctcss_tone_enforces_squelch_and_rejects_burst() {
        let sr = 48_000.0_f32;
        let max_dev = 5_000.0_f32;
        let ctcss_hz = 123.0_f32;
        let mut demod = NfmDemod::new(NfmConfig {
            squelch_threshold_dbfs: -20.0,
            squelch_hysteresis_db: 3.0,
            ..NfmConfig::standard(sr)
        });

        // Low-level signal stays squelched.
        let quiet = vec![Complex32::new(0.01, 0.0); 480];
        let mut audio = vec![0.0_f32; 480];
        let stats = demod.process(&quiet, &mut audio);
        assert!(!stats.squelch_open);
        assert!(audio.iter().all(|&x| x == 0.0));

        // 0.6s FM carrier modulated with 1 kHz voice + 123.0 Hz CTCSS tone.
        let total = 28_800_usize;
        let mut iq = Vec::with_capacity(total);
        let mut phase = 0.0_f32;
        for i in 0..total {
            let t = (i as f32) / sr;
            let mod_sig = 0.6 * (TAU * 1_000.0 * t).sin() + 0.15 * (TAU * ctcss_hz * t).sin();
            phase += TAU * max_dev * mod_sig / sr;
            iq.push(Complex32::new(phase.cos(), phase.sin()));
        }
        // Inject a sharp wideband deviation burst mid-stream.
        for s in &mut iq[14_000..14_020] {
            phase += PI * 0.85;
            *s = Complex32::new(phase.cos(), phase.sin());
        }

        let mut out = vec![0.0_f32; total];
        let stats = demod.process(&iq, &mut out);
        assert!(stats.squelch_open);
        assert_eq!(stats.ctcss_hz, Some(123.0), "stats={stats:?}");
        assert!(
            stats.burst_rejected_samples >= 20,
            "expected burst rejection, got {}",
            stats.burst_rejected_samples
        );
    }

    /// Gaussian complex noise with unit power.
    fn complex_noise(n: usize) -> Vec<Complex32> {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut uniform = move || {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            ((state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32 + 1.0) / 16_777_217.0
        };
        (0..n)
            .map(|_| {
                let r = (-uniform().ln()).sqrt();
                let (s, c) = (TAU * uniform()).sin_cos();
                Complex32::new(r * c, r * s)
            })
            .collect()
    }

    fn fm_tone(n: usize, sr: f32, tone_hz: f32, deviation_hz: f32) -> Vec<Complex32> {
        let index = deviation_hz / tone_hz;
        (0..n)
            .map(|i| {
                let phase = index * (1.0 - (TAU * tone_hz * (i as f32) / sr).cos());
                Complex32::new(phase.cos(), phase.sin())
            })
            .collect()
    }

    /// Amplitude of `tone_hz` and RMS of everything else, over whole tone periods.
    fn tone_and_residual(audio: &[f32], sr: f32, tone_hz: f32) -> (f32, f32) {
        let n = audio.len() as f32;
        let (mut re, mut im, mut mean) = (0.0_f32, 0.0_f32, 0.0_f32);
        for (i, &x) in audio.iter().enumerate() {
            let (s, c) = (TAU * tone_hz * (i as f32) / sr).sin_cos();
            re += x * c;
            im += x * s;
            mean += x;
        }
        let amp = 2.0 * re.hypot(im) / n;
        let power = audio.iter().map(|x| x * x).sum::<f32>() / n - (mean / n).powi(2);
        (amp, (power - amp * amp / 2.0).max(0.0).sqrt())
    }

    fn nfm_squelch_off(sr: f32, burst_hold_samples: usize) -> NfmDemod {
        NfmDemod::new(NfmConfig {
            squelch_threshold_dbfs: -115.0,
            burst_hold_samples,
            ..NfmConfig::standard(sr)
        })
    }

    #[test]
    fn nfm_empty_channel_is_hiss_with_squelch_off() {
        let sr = 48_000.0_f32;
        let white = complex_noise(48_000);
        // The same noise through a 12.5 kHz channel filter, as the receiver delivers it.
        let mut re = [0, 1].map(|_| BiquadLpf::butterworth(6_250.0, sr));
        let mut im = re.clone();
        let channel: Vec<Complex32> = white
            .iter()
            .map(|s| {
                Complex32::new(
                    re.iter_mut().fold(s.re, |x, f| f.process_sample(x)),
                    im.iter_mut().fold(s.im, |x, f| f.process_sample(x)),
                )
            })
            .collect();
        for (name, noise) in [("white", white), ("channel", channel)] {
            let mut nfm = nfm_squelch_off(sr, 96);
            let mut audio = vec![0.0_f32; noise.len()];
            for (i, o) in noise.chunks(480).zip(audio.chunks_mut(480)) {
                assert!(nfm.process(i, o).squelch_open);
            }
            // At most the first 20 ms may still be treated as an impulse.
            let settled = &audio[960..];
            let silent = settled.iter().filter(|&&x| x == 0.0).count();
            assert!(silent < settled.len() / 100, "{name}: {silent} muted");
            for block in settled.chunks_exact(480) {
                assert!(rms_f32(block) > 0.05, "{name}: silent 10 ms block");
            }

            // The squelch still silences it.
            let mut closed = NfmDemod::new(NfmConfig {
                squelch_threshold_dbfs: 20.0,
                ..NfmConfig::standard(sr)
            });
            closed.process(&noise, &mut audio);
            assert!(audio.iter().all(|&x| x == 0.0), "{name}: squelch leaks");
        }
    }

    #[test]
    fn nfm_mutes_impulses_but_keeps_tone_snr() {
        let sr = 48_000.0_f32;
        let run = |iq: &[Complex32], hold: usize| {
            let mut nfm = nfm_squelch_off(sr, hold);
            let mut audio = vec![0.0_f32; iq.len()];
            let muted = nfm.process(iq, &mut audio).burst_rejected_samples;
            (audio, muted)
        };

        // A carrier 20 dB over the noise is never muted: same audio as with rejection disabled.
        let mut iq = fm_tone(48_000, sr, 1_000.0, 3_000.0);
        for (s, n) in iq.iter_mut().zip(complex_noise(48_000)) {
            *s += n * 0.1;
        }
        let (audio, muted) = run(&iq, 96);
        assert_eq!(muted, 0);
        assert_eq!(audio, run(&iq, 0).0);
        let (amp, residual) = tone_and_residual(&audio[4_800..], sr, 1_000.0);
        let snr_db = 20.0 * (amp * FRAC_1_SQRT_2 / residual).log10();
        assert!((amp - 0.56).abs() < 0.06, "tone amplitude {amp}");
        assert!(snr_db > 25.0, "tone SNR {snr_db} dB");

        // Ten strong 0.2 ms impulses per second on an unmodulated carrier are removed.
        let mut iq = vec![Complex32::new(1.0, 0.0); 48_000];
        for burst in iq.chunks_exact_mut(4_800) {
            for (k, s) in burst[2_400..2_410].iter_mut().enumerate() {
                let phase = PI * 0.85 * (k as f32);
                *s = Complex32::new(8.0 * phase.cos(), 8.0 * phase.sin());
            }
        }
        let peak = |audio: &[f32]| audio.iter().fold(0.0_f32, |m, x| m.max(x.abs()));
        let (audio, muted) = run(&iq, 96);
        let unprotected = peak(&run(&iq, 0).0);
        assert!((960..=1_200).contains(&muted), "muted {muted}");
        assert!(unprotected > 0.5, "impulses only reach {unprotected}");
        assert!(peak(&audio) < 0.02 * unprotected, "{}", peak(&audio));

        // Rejection comes back once a carrier replaces the noise.
        let mut mixed = complex_noise(24_000);
        mixed.extend(&iq);
        let (audio, _) = run(&mixed, 96);
        assert!(peak(&audio[24_000 + 4_800..]) < 0.02 * unprotected);
    }

    #[test]
    fn wfm_demodulates_1khz_tone_with_eu_deemphasis() {
        let sr = 240_000.0_f32;
        let max_dev = 75_000.0_f32;
        let n = 24_000_usize;
        let mut iq = Vec::with_capacity(n);
        let mut phase = 0.0_f32;
        for i in 0..n {
            let t = (i as f32) / sr;
            let m = 0.5 * (TAU * 1_000.0 * t).sin();
            phase += TAU * max_dev * m / sr;
            iq.push(Complex32::new(phase.cos(), phase.sin()));
        }
        let mut out = vec![0.0_f32; n];
        let mut wfm = WfmDemod::broadcast_eu(sr);
        wfm.process(&iq, &mut out);
        let amp = rms_f32(&out[4_000..]) * std::f32::consts::SQRT_2;
        assert!((amp - 0.5).abs() < 0.08, "expected ~0.5, got {amp}");
    }

    #[test]
    fn sam_locks_onto_offset_carrier() {
        let sr = 48_000.0_f32;
        let n = 24_000_usize;
        let cfo_hz = 120.0_f32;
        let iq: Vec<Complex32> = (0..n)
            .map(|i| {
                let t = (i as f32) / sr;
                let env = 1.0 + 0.6 * (TAU * 1_000.0 * t).sin();
                let p = TAU * cfo_hz * t;
                Complex32::new(env * p.cos(), env * p.sin())
            })
            .collect();

        let mut out = vec![0.0_f32; n];
        let mut sam = AmDemod::new(sr, 4_000.0, AmMode::Synchronous);
        sam.process(&iq, &mut out);
        assert!(sam.is_carrier_locked(), "SAM failed to lock");
        assert!(
            (sam.carrier_offset_hz() - cfo_hz).abs() < 5.0,
            "carrier offset est={} Hz",
            sam.carrier_offset_hz()
        );
        let audio_rms = rms_f32(&out[10_000..]);
        assert!((audio_rms - (0.6 / std::f32::consts::SQRT_2)).abs() < 0.08);
    }

    #[test]
    fn ssb_rejects_opposite_sideband() {
        let sr = 12_000.0_f32;
        let n = 4_096_usize;
        let gen = |freq_hz: f32| -> Vec<Complex32> {
            (0..n)
                .map(|i| {
                    let p = TAU * freq_hz * (i as f32) / sr;
                    Complex32::new(p.cos(), p.sin())
                })
                .collect()
        };

        let pos = gen(1_000.0);
        let neg = gen(-1_000.0);
        let mut out_pos = vec![0.0_f32; n];
        let mut out_neg = vec![0.0_f32; n];

        let mut usb = SsbDemod::new(sr, Sideband::Usb, 3_000.0);
        usb.process(&pos, &mut out_pos);
        usb.reset();
        usb.process(&neg, &mut out_neg);

        let upper_rej_db =
            20.0 * (rms_f32(&out_pos[512..]) / rms_f32(&out_neg[512..]).max(1.0e-7)).log10();
        assert!(
            upper_rej_db > 35.0,
            "USB opposite sideband rejection too low: {upper_rej_db} dB"
        );

        let mut lsb = SsbDemod::new(sr, Sideband::Lsb, 3_000.0);
        lsb.process(&neg, &mut out_neg);
        lsb.reset();
        lsb.process(&pos, &mut out_pos);
        let lower_rej_db =
            20.0 * (rms_f32(&out_neg[512..]) / rms_f32(&out_pos[512..]).max(1.0e-7)).log10();
        assert!(
            lower_rej_db > 35.0,
            "LSB opposite sideband rejection too low: {lower_rej_db} dB"
        );
    }

    #[test]
    fn cw_demod_passes_inband_tone_and_attenuates_adjacent_qrm() {
        let sr = 12_000.0_f32;
        let n = 4_096_usize;
        let desired: Vec<Complex32> = (0..n)
            .map(|i| {
                let p = TAU * 50.0 * (i as f32) / sr;
                Complex32::new(p.cos(), p.sin())
            })
            .collect();
        let qrm: Vec<Complex32> = (0..n)
            .map(|i| {
                let p = TAU * 1_500.0 * (i as f32) / sr;
                Complex32::new(p.cos(), p.sin())
            })
            .collect();

        let mut out_d = vec![0.0_f32; n];
        let mut out_q = vec![0.0_f32; n];
        let mut cw = CwDemod::new(sr, 700.0, 400.0);
        cw.process(&desired, &mut out_d);
        cw.reset();
        cw.process(&qrm, &mut out_q);

        let sel_db = 20.0 * (rms_f32(&out_d[512..]) / rms_f32(&out_q[512..]).max(1.0e-7)).log10();
        assert!(sel_db > 45.0, "CW selectivity too low: {sel_db} dB");
    }

    #[test]
    fn all_demods_handle_zero_len_silence_and_extreme_amplitude_without_nan() {
        let sr = 48_000.0_f32;
        let mut nfm = NfmDemod::new(NfmConfig {
            squelch_threshold_dbfs: -20.0,
            ..NfmConfig::standard(sr)
        });
        let mut wfm = WfmDemod::broadcast_eu(240_000.0);
        let mut am_env = AmDemod::new(sr, 4_000.0, AmMode::Envelope);
        let mut am_sam = AmDemod::new(sr, 4_000.0, AmMode::Synchronous);
        let mut usb = SsbDemod::new(12_000.0, Sideband::Usb, 3_000.0);
        let mut lsb = SsbDemod::new(12_000.0, Sideband::Lsb, 3_000.0);
        let mut cw = CwDemod::new(12_000.0, 700.0, 400.0);

        let mut empty_out = [];
        assert_eq!(nfm.process(&[], &mut empty_out).burst_rejected_samples, 0);
        assert_eq!(wfm.process(&[], &mut empty_out), 0);
        assert_eq!(am_env.process(&[], &mut empty_out), 0);
        assert_eq!(am_sam.process(&[], &mut empty_out), 0);
        assert_eq!(usb.process(&[], &mut empty_out), 0);
        assert_eq!(lsb.process(&[], &mut empty_out), 0);
        assert_eq!(cw.process(&[], &mut empty_out), 0);

        // Open NFM squelch, then verify zero-length input preserves squelch state and reset closes it.
        let carrier = vec![Complex32::new(1.0, 0.0); 128];
        let mut out = vec![0.0_f32; 128];
        assert!(nfm.process(&carrier, &mut out).squelch_open);
        assert!(nfm.process(&[], &mut empty_out).squelch_open);
        nfm.reset();
        assert!(!nfm.is_squelch_open());

        let silence = vec![Complex32::new(0.0, 0.0); 256];
        let high_amp: Vec<Complex32> = (0..256)
            .map(|i| {
                let p = TAU * 1_000.0 * (i as f32) / sr;
                Complex32::new(1.0e3 * p.cos(), 1.0e3 * p.sin())
            })
            .collect();
        let overflow_amp = vec![Complex32::new(1.0e20, -1.0e20); 256];

        for buf in [&silence, &high_amp, &overflow_amp] {
            let mut o = vec![0.0_f32; buf.len()];
            nfm.process(buf, &mut o);
            assert!(o.iter().all(|x| x.is_finite()), "NFM non-finite output");
            wfm.process(buf, &mut o);
            assert!(o.iter().all(|x| x.is_finite()), "WFM non-finite output");
            am_env.process(buf, &mut o);
            assert!(o.iter().all(|x| x.is_finite()), "AM env non-finite output");
            am_sam.process(buf, &mut o);
            assert!(o.iter().all(|x| x.is_finite()), "SAM non-finite output");
            usb.process(buf, &mut o);
            assert!(o.iter().all(|x| x.is_finite()), "USB non-finite output");
            lsb.process(buf, &mut o);
            assert!(o.iter().all(|x| x.is_finite()), "LSB non-finite output");
            cw.process(buf, &mut o);
            assert!(o.iter().all(|x| x.is_finite()), "CW non-finite output");
        }

        // After extreme amplitude, SAM must still track a normal offset carrier without NaN lock_metric.
        am_sam.reset();
        let recovery: Vec<Complex32> = (0..24_000)
            .map(|i| {
                let t = (i as f32) / sr;
                let env = 1.0 + 0.5 * (TAU * 1_000.0 * t).sin();
                let p = TAU * 100.0 * t;
                Complex32::new(env * p.cos(), env * p.sin())
            })
            .collect();
        let mut rec_out = vec![0.0_f32; recovery.len()];
        am_sam.process(&recovery, &mut rec_out);
        assert!(am_sam.is_carrier_locked());
        assert!(rec_out.iter().all(|x| x.is_finite()));
    }

    #[test]
    fn all_demods_recover_from_non_finite_samples_and_zero_or_extreme_params() {
        let bad_iq = [
            Complex32::new(f32::NAN, 0.0),
            Complex32::new(f32::INFINITY, f32::NEG_INFINITY),
            Complex32::new(0.0, f32::NAN),
            Complex32::new(f32::NEG_INFINITY, 1.0),
        ];
        let good_iq = vec![Complex32::new(0.5, 0.25); 64];

        let mut nfm = NfmDemod::new(NfmConfig {
            sample_rate_hz: f32::MAX,
            max_deviation_hz: 100.0,
            burst_reject_ratio: f32::NAN,
            ..NfmConfig::standard(f32::INFINITY)
        });
        let mut wfm = WfmDemod::new(f32::MAX, 1_000.0, DeEmphasis::Eu50us);
        let mut am_env = AmDemod::new(0.0, f32::NAN, AmMode::Envelope);
        let mut am_sam = AmDemod::new(f32::NAN, f32::INFINITY, AmMode::Synchronous);
        let mut ssb = SsbDemod::new(0.0, Sideband::Usb, f32::NAN);
        let mut cw = CwDemod::new(0.0, f32::NAN, f32::INFINITY);
        let mut cw_ext = CwDemod::new(12_000.0, f32::MAX, 400.0);
        let mut de = DeEmphasisFilter::new(DeEmphasis::Off, 0.0);
        assert_eq!(de.process_sample(f32::NAN), 0.0);
        let mut dc = DcBlocker::new(f32::NAN);
        assert_eq!(dc.process_sample(f32::INFINITY), 0.0);
        let mut bq = BiquadLpf::new(f32::NAN, f32::NAN, f32::NAN);
        assert_eq!(bq.process_sample(f32::NAN), 0.0);
        assert!(bq.process_sample(1.0).is_finite());

        for chunk in [&bad_iq[..], &good_iq[..]] {
            let mut o = vec![0.0_f32; chunk.len()];
            let stats = nfm.process(chunk, &mut o);
            assert!(stats.rf_power_dbfs.is_finite());
            assert!(o.iter().all(|x| x.is_finite()));
            wfm.process(chunk, &mut o);
            assert!(o.iter().all(|x| x.is_finite()));
            am_env.process(chunk, &mut o);
            assert!(o.iter().all(|x| x.is_finite()));
            am_sam.process(chunk, &mut o);
            assert!(am_sam.carrier_offset_hz().is_finite());
            assert!(o.iter().all(|x| x.is_finite()));
            ssb.process(chunk, &mut o);
            assert!(o.iter().all(|x| x.is_finite()));
            cw.process(chunk, &mut o);
            assert!(o.iter().all(|x| x.is_finite()));
            cw_ext.process(chunk, &mut o);
            assert!(o.iter().all(|x| x.is_finite()));
        }

        // 1-sample streaming across bad + good samples must stay finite in every demod.
        let mut s = [0.0_f32; 1];
        for &sample in bad_iq.iter().chain(good_iq.iter()) {
            let _ = nfm.process(std::slice::from_ref(&sample), &mut s);
            assert!(s[0].is_finite());
            let _ = wfm.process(std::slice::from_ref(&sample), &mut s);
            assert!(s[0].is_finite());
            let _ = am_sam.process(std::slice::from_ref(&sample), &mut s);
            assert!(s[0].is_finite());
            let _ = ssb.process(std::slice::from_ref(&sample), &mut s);
            assert!(s[0].is_finite());
            let _ = cw_ext.process(std::slice::from_ref(&sample), &mut s);
            assert!(s[0].is_finite());
        }
    }

    #[test]
    fn demods_and_filters_stay_stable_at_f32_max_subnormal_and_low_sr() {
        // BiquadLpf must remain strictly stable even at sr <= 2.22 Hz (no alpha < 0 pole outside unit circle).
        let mut bq_low = BiquadLpf::new(10.0, 1.0, 0.1);
        assert!(bq_low.a2 < 1.0, "unstable pole: a2={}", bq_low.a2);
        for _ in 0..200 {
            let y = bq_low.process_sample(1.0);
            assert!(y.is_finite() && y.abs() < 1.0e3, "y={y}");
        }

        // FmDiscriminator handles f32::MAX complex rotation accurately without overflow.
        let mut disc = FmDiscriminator::new();
        let s0 = Complex32::new(f32::MAX * 0.5, 0.0);
        let s1 = Complex32::new(0.0, f32::MAX * 0.5);
        let _ = disc.process_sample(s0);
        let dphi = disc.process_sample(s1);
        assert!((dphi - PI * 0.5).abs() < 1.0e-5, "dphi={dphi}");

        // CtcssDetector handles f32::MAX bursts across a full window without NaN/Inf.
        let mut ctcss = CtcssDetector::new(1_000.0);
        for i in 0..500 {
            let x = if i % 2 == 0 { f32::MAX } else { -f32::MAX };
            ctcss.process_sample(x);
        }
        assert!(ctcss.last_snr_db().is_finite());

        // DeEmphasisFilter & DcBlocker handle f32::MAX transitions without NaN.
        let mut de = DeEmphasisFilter::new(DeEmphasis::Eu50us, 48_000.0);
        let mut dc = DcBlocker::new(0.995);
        assert!(de.process_sample(f32::MAX).is_finite());
        assert!(de.process_sample(-f32::MAX).is_finite());
        assert!(dc.process_sample(f32::MAX).is_finite());
        assert!(dc.process_sample(-f32::MAX).is_finite());

        // AmDemod Envelope & SAM, SsbDemod, CwDemod stay finite on f32::MAX and subnormals.
        let sr = 48_000.0_f32;
        let max_iq = [
            Complex32::new(f32::MAX, -f32::MAX),
            Complex32::new(-f32::MAX, f32::MAX),
            Complex32::new(f32::from_bits(1), -f32::MIN_POSITIVE),
        ];
        let mut out = [0.0_f32; 3];
        let mut am_env = AmDemod::new(sr, 4_000.0, AmMode::Envelope);
        let mut am_sam = AmDemod::new(sr, 4_000.0, AmMode::Synchronous);
        let mut ssb = SsbDemod::new(12_000.0, Sideband::Usb, 3_000.0);
        let mut cw = CwDemod::new(12_000.0, 700.0, 400.0);
        am_env.process(&max_iq, &mut out);
        assert!(out.iter().all(|x| x.is_finite()));
        am_sam.process(&max_iq, &mut out);
        assert!(out.iter().all(|x| x.is_finite()));
        ssb.process(&max_iq, &mut out);
        assert!(out.iter().all(|x| x.is_finite()));
        cw.process(&max_iq, &mut out);
        assert!(out.iter().all(|x| x.is_finite()));
    }
}
