//! Demodulates one VFO of a wideband IQ stream into continuous 48 kHz mono audio. This is the only
//! audio receiver in CQ: live serve, replay, `tune` and MCP all use it.

use cq_dsp::demod::{AmDemod, AmMode, NfmConfig, NfmDemod, WfmDemod};
use cq_dsp::{
    mean_power_dbfs, AudioDecimator, Channelizer, DeEmphasis, ImpulseBlanker, IqBlock, Resampler,
    Rotator, SimpleSquelch,
};
use num_complex::Complex32;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::within_usable_passband;

/// Sample rate of all audio produced by [`AudioChain`].
pub const LIVE_AUDIO_RATE_HZ: u32 = 48_000;

/// Hysteresis of the user squelch.
const SQUELCH_HYSTERESIS_DB: f32 = 3.0;

/// Pitch of a CW carrier exactly on the dial frequency.
const CW_PITCH_HZ: f64 = 700.0;

/// Channel rate of SSB and CW. Their filters are narrow, and cost less to run slowly.
const NARROW_RATE_HZ: u32 = 24_000;

/// Width of the SSB and CW filter skirts.
const NARROW_TRANSITION_HZ: f64 = 200.0;

/// Errors produced by [`AudioChain`].
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ChannelizerError {
    #[error("invalid sample rate: {0} Hz")]
    InvalidSampleRate(u32),
    #[error("VFO {freq_hz} Hz (bw {bandwidth_hz} Hz) is outside ±0.42*Fs usable passband of LO {center_freq_hz} Hz @ {sample_rate_hz} Hz")]
    OutsideUsablePassband {
        freq_hz: u64,
        bandwidth_hz: u32,
        center_freq_hz: u64,
        sample_rate_hz: u32,
    },
}

/// Analog mode selectable on a live VFO.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LiveMode {
    Nfm,
    Wfm,
    Am,
    Sam,
    Usb,
    Lsb,
    Cw,
}

impl LiveMode {
    /// Parse a client mode name (`FM` is an alias of `NFM`, as used by `rigctl`).
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name.trim().to_ascii_uppercase().as_str() {
            "NFM" | "FM" => Self::Nfm,
            "WFM" => Self::Wfm,
            "AM" => Self::Am,
            "SAM" => Self::Sam,
            "USB" => Self::Usb,
            "LSB" => Self::Lsb,
            "CW" => Self::Cw,
            _ => return None,
        })
    }

    pub const fn default_bandwidth_hz(self) -> u32 {
        match self {
            Self::Nfm => 12_500,
            Self::Wfm => 200_000,
            Self::Am | Self::Sam => 10_000,
            Self::Usb | Self::Lsb => 2_700,
            Self::Cw => 500,
        }
    }

    /// Accepted bandwidth range in Hz.
    pub const fn bandwidth_range_hz(self) -> (u32, u32) {
        match self {
            Self::Nfm => (5_000, 50_000),
            Self::Wfm => (100_000, 250_000),
            Self::Am | Self::Sam => (2_000, 20_000),
            Self::Usb | Self::Lsb => (500, 6_000),
            Self::Cw => (50, 2_400),
        }
    }

    /// Audio low-pass `(cutoff, transition)` in Hz after the FM and AM demodulators.
    fn audio_filter_hz(self, bandwidth_hz: u32) -> (f64, f64) {
        match self {
            Self::Nfm => (4_000.0, 2_500.0),
            _ => ((f64::from(bandwidth_hz) * 0.5).max(1_500.0), 2_500.0),
        }
    }

    /// Modes whose audio level follows RF level need automatic gain.
    const fn needs_agc(self) -> bool {
        !matches!(self, Self::Nfm | Self::Wfm)
    }
}

/// Settings of the demodulated VFO.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChannelSettings {
    /// Offset from the tuned center frequency in Hz.
    pub offset_hz: f64,
    pub mode: LiveMode,
    pub bandwidth_hz: u32,
    /// Squelch threshold on in-channel power, `None` when the squelch is off.
    pub squelch_dbfs: Option<f32>,
    /// De-emphasis applied to the FM modes.
    pub de_emphasis: DeEmphasis,
}

/// Measurements of one processed block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChannelReading {
    pub power_dbfs: f32,
    pub squelch_open: bool,
}

/// Timing and level of the audio AGC.
#[derive(Debug, Clone, Copy)]
struct AgcProfile {
    target: f32,
    /// Zero follows a louder signal at once.
    attack_s: f32,
    release_s: f32,
    max_gain: f32,
}

impl AgcProfile {
    /// Listening live: nothing ever exceeds the target, not even a station that appears
    /// after silence.
    const LIVE: Self = Self {
        target: 0.4,
        attack_s: 0.0,
        release_s: 0.4,
        max_gain: 10_000.0,
    };
    /// Recordings are often short, so a click must not turn the volume down for long, and
    /// weak captures are brought up further.
    const RECORDING: Self = Self {
        target: 0.5,
        attack_s: 0.002,
        release_s: 0.5,
        max_gain: 500_000.0,
    };
}

/// Peak-following audio AGC.
#[derive(Debug, Clone)]
struct AudioAgc {
    profile: AgcProfile,
    envelope: f32,
    attack: f32,
    release: f32,
}

impl AudioAgc {
    fn new(profile: AgcProfile) -> Self {
        let per_sample = |seconds: f32| (-1.0 / (seconds * LIVE_AUDIO_RATE_HZ as f32)).exp();
        Self {
            profile,
            envelope: 0.0,
            attack: 1.0 - per_sample(profile.attack_s),
            release: per_sample(profile.release_s),
        }
    }

    fn process(&mut self, samples: &mut [f32]) {
        for s in samples {
            let level = s.abs();
            let released = self.envelope * self.release;
            self.envelope = if level > released {
                released + self.attack * (level - released)
            } else {
                released
            };
            *s *= (self.profile.target / self.envelope.max(1.0e-12)).min(self.profile.max_gain);
        }
    }
}

enum Demod {
    /// The resampler keeps 15 kHz of programme audio and removes the 19 kHz stereo pilot.
    Wfm(Box<WfmDemod>, Box<Resampler>),
    Nfm(Box<NfmDemod>, Box<AudioDecimator>),
    Am(Box<AmDemod>, Box<AudioDecimator>),
    /// SSB and CW: the channel filter selects the sideband, which is then shifted back to
    /// audio frequencies.
    Product(Rotator, Box<Resampler>),
}

/// Where the channel filter of a mode sits relative to the dial, and what it produces.
#[allow(clippy::struct_field_names)] // All frequencies, and the unit matters.
struct ChannelPlan {
    center_hz: f64,
    width_hz: f64,
    rate_hz: u32,
    transition_hz: Option<f64>,
    /// Frequency the filtered channel centre is heard at, for SSB and CW.
    pitch_hz: f64,
}

impl ChannelPlan {
    fn new(mode: LiveMode, bandwidth_hz: u32) -> Self {
        let width = f64::from(bandwidth_hz);
        let around_dial = |rate_hz| Self {
            center_hz: 0.0,
            width_hz: width,
            rate_hz,
            transition_hz: None,
            pitch_hz: 0.0,
        };
        let narrow = |center_hz, width_hz, pitch_hz| Self {
            center_hz,
            width_hz,
            rate_hz: NARROW_RATE_HZ,
            transition_hz: Some(NARROW_TRANSITION_HZ),
            pitch_hz,
        };
        // SSB occupies one side of the carrier, so its audio spans the whole bandwidth.
        let low = 100.0_f64.min(width * 0.25);
        let (center, span) = ((low + width) * 0.5, width - low);
        match mode {
            // The skirt is centred on the channel edge: the noise bandwidth is the channel
            // bandwidth, and a neighbour 12.5 kHz away is stopped.
            LiveMode::Nfm => Self {
                width_hz: width * 0.8,
                transition_hz: Some(width * 0.2),
                ..around_dial(if bandwidth_hz > 40_000 {
                    2 * LIVE_AUDIO_RATE_HZ
                } else {
                    LIVE_AUDIO_RATE_HZ
                })
            },
            LiveMode::Wfm if bandwidth_hz > 220_000 => around_dial(288_000),
            LiveMode::Wfm => around_dial(240_000),
            LiveMode::Am | LiveMode::Sam => around_dial(LIVE_AUDIO_RATE_HZ),
            LiveMode::Usb => narrow(center, span, center),
            LiveMode::Lsb => narrow(-center, span, -center),
            LiveMode::Cw => narrow(0.0, width, CW_PITCH_HZ),
        }
    }
}

impl Demod {
    fn new(settings: &ChannelSettings, plan: &ChannelPlan) -> Self {
        let mode = settings.mode;
        let rate = plan.rate_hz as f32;
        let low_pass = || {
            let (cutoff, transition) = mode.audio_filter_hz(settings.bandwidth_hz);
            Box::new(AudioDecimator::new(
                cutoff,
                transition,
                f64::from(plan.rate_hz),
                (plan.rate_hz / LIVE_AUDIO_RATE_HZ) as usize,
            ))
        };
        let am = |kind| {
            let cutoff = (settings.bandwidth_hz as f32 * 0.5).max(1_200.0);
            Self::Am(Box::new(AmDemod::new(rate, cutoff, kind)), low_pass())
        };
        match mode {
            LiveMode::Wfm => Self::Wfm(
                Box::new(WfmDemod::new(rate, 75_000.0, settings.de_emphasis)),
                Box::new(Resampler::new(
                    f64::from(plan.rate_hz),
                    f64::from(LIVE_AUDIO_RATE_HZ),
                    15_000.0,
                    18_500.0,
                )),
            ),
            LiveMode::Nfm => {
                let mut config = NfmConfig::standard(rate);
                // The channel squelch is the only gate: the demodulator's own -50 dBFS
                // default would silently mute weak stations.
                config.squelch_threshold_dbfs = f32::MIN;
                config.de_emphasis = settings.de_emphasis;
                Self::Nfm(Box::new(NfmDemod::new(config)), low_pass())
            }
            LiveMode::Am => am(AmMode::Envelope),
            LiveMode::Sam => am(AmMode::Synchronous),
            LiveMode::Usb | LiveMode::Lsb | LiveMode::Cw => {
                let pass = plan.width_hz * 0.5;
                let (from, to) = (f64::from(plan.rate_hz), f64::from(LIVE_AUDIO_RATE_HZ));
                Self::Product(
                    Rotator::new(plan.pitch_hz, to),
                    Box::new(Resampler::new(from, to, pass, from - pass)),
                )
            }
        }
    }
}

/// Offset, channel filter, demodulator, squelch and audio filter of one VFO.
pub struct AudioChain {
    settings: ChannelSettings,
    /// NFM only, on the input rate, ahead of the channel filter.
    blanker: Option<ImpulseBlanker>,
    blanked: Vec<Complex32>,
    channelizer: Channelizer,
    demod: Demod,
    squelch: Option<SimpleSquelch>,
    agc: Option<AudioAgc>,
    ctcss_hz: Option<f32>,
    /// Channel IQ of the last block.
    iq: Vec<Complex32>,
    scratch: Vec<f32>,
    filtered: Vec<f32>,
    complex: Vec<Complex32>,
}

impl AudioChain {
    /// Build the chain for a live tuner, failing when the VFO lies outside the usable passband.
    pub fn new(
        settings: &ChannelSettings,
        center_freq_hz: u64,
        sample_rate_hz: u32,
    ) -> Result<Self, ChannelizerError> {
        // Offsets are relative; a virtual LO keeps recordings centered near 0 Hz valid.
        let lo = center_freq_hz.max(u64::from(sample_rate_hz));
        let freq_hz = (lo as f64 + settings.offset_hz).round().max(0.0) as u64;
        if sample_rate_hz != 0
            && !within_usable_passband(lo, sample_rate_hz, freq_hz, settings.bandwidth_hz)
        {
            return Err(ChannelizerError::OutsideUsablePassband {
                freq_hz,
                bandwidth_hz: settings.bandwidth_hz,
                center_freq_hz: lo,
                sample_rate_hz,
            });
        }
        let mut chain = Self::over_full_band(settings, sample_rate_hz)?;
        chain.channelizer = chain.channelizer.causal();
        chain.agc = chain.agc.map(|_| AudioAgc::new(AgcProfile::LIVE));
        Ok(chain)
    }

    /// Build the chain for a recording, which is usable up to its edges. The caller checks
    /// that the channel is inside it.
    pub fn over_full_band(
        settings: &ChannelSettings,
        sample_rate_hz: u32,
    ) -> Result<Self, ChannelizerError> {
        if sample_rate_hz == 0 {
            return Err(ChannelizerError::InvalidSampleRate(sample_rate_hz));
        }
        let plan = ChannelPlan::new(settings.mode, settings.bandwidth_hz);
        let squelch = settings.squelch_dbfs.map(|threshold| {
            // Non-finite thresholds must fail closed (never fall back to 0.0 dBFS).
            let safe = if threshold.is_finite() {
                threshold
            } else {
                f32::MAX
            };
            SimpleSquelch::new(safe, SQUELCH_HYSTERESIS_DB)
        });
        Ok(Self {
            settings: *settings,
            blanker: (settings.mode == LiveMode::Nfm).then(|| ImpulseBlanker::new(sample_rate_hz)),
            blanked: Vec::new(),
            channelizer: Channelizer::with_transition(
                sample_rate_hz,
                settings.offset_hz + plan.center_hz,
                plan.width_hz,
                plan.rate_hz,
                plan.transition_hz,
            ),
            demod: Demod::new(settings, &plan),
            squelch,
            agc: settings
                .mode
                .needs_agc()
                .then(|| AudioAgc::new(AgcProfile::RECORDING)),
            ctcss_hz: None,
            iq: Vec::new(),
            scratch: Vec::new(),
            filtered: Vec::new(),
            complex: Vec::new(),
        })
    }

    /// Process one block and append its 48 kHz audio to `audio`.
    pub fn process(&mut self, block: &IqBlock, audio: &mut Vec<f32>) -> ChannelReading {
        if block.discontinuity {
            if let Some(blanker) = self.blanker.as_mut() {
                blanker.reset();
            }
            self.channelizer.reset();
            self.demod = Demod::new(
                &self.settings,
                &ChannelPlan::new(self.settings.mode, self.settings.bandwidth_hz),
            );
            if let Some(squelch) = self.squelch.as_mut() {
                squelch.reset();
            }
        }
        self.process_samples(&block.samples, audio)
    }

    /// [`Self::process`] for samples that continue the stream.
    pub fn process_samples(
        &mut self,
        samples: &[Complex32],
        audio: &mut Vec<f32>,
    ) -> ChannelReading {
        self.iq.clear();
        let input = match self.blanker.as_mut() {
            Some(blanker) => {
                self.blanked.clear();
                blanker.process(samples, &mut self.blanked);
                &self.blanked
            }
            None => samples,
        };
        self.channelizer.process(input, &mut self.iq);
        let power_dbfs = mean_power_dbfs(&self.iq);
        let squelch_open = self
            .squelch
            .as_mut()
            .is_none_or(|squelch| power_dbfs.is_finite() && squelch.update(power_dbfs));

        let n = self.iq.len();
        self.scratch.clear();
        self.scratch.resize(n, 0.0);
        let first = audio.len();
        let filtered = &mut self.filtered;
        let mut low_pass = |low_pass: &mut AudioDecimator, demodulated: &[f32]| {
            // One more than the input divided down, for what the decimator held back.
            filtered.resize(demodulated.len() + 1, 0.0);
            let produced = low_pass.process(demodulated, filtered);
            audio.extend_from_slice(&filtered[..produced]);
        };
        match &mut self.demod {
            Demod::Wfm(demod, to_audio) => {
                demod.process(&self.iq, &mut self.scratch);
                let real: Vec<Complex32> = self
                    .scratch
                    .iter()
                    .map(|&x| Complex32::new(x, 0.0))
                    .collect();
                self.complex.clear();
                to_audio.process(&real, &mut self.complex);
                audio.extend(self.complex.iter().map(|s| s.re));
            }
            Demod::Nfm(demod, filter) => {
                let stats = demod.process(&self.iq, &mut self.scratch);
                if squelch_open {
                    self.ctcss_hz = stats.ctcss_hz;
                } else {
                    demod.reset_ctcss();
                    self.ctcss_hz = None;
                }
                low_pass(filter, &self.scratch);
            }
            Demod::Am(demod, filter) => {
                demod.process(&self.iq, &mut self.scratch);
                low_pass(filter, &self.scratch);
            }
            Demod::Product(osc, to_audio) => {
                self.complex.clear();
                to_audio.process(&self.iq, &mut self.complex);
                audio.extend(self.complex.iter().map(|&s| (s * osc.next()).re));
                osc.renormalize();
            }
        }
        let produced = &mut audio[first..];
        if squelch_open {
            if let Some(agc) = self.agc.as_mut() {
                agc.process(produced);
            }
        } else {
            produced.fill(0.0);
        }
        // Soft-limit peaks above 0.80 (normal speech/tones remain unity gain) so
        // post-filter overshoot on off-carrier noise never hard-clips WAV output.
        for x in produced {
            const KNEE: f32 = 0.80;
            const HEADROOM: f32 = 0.18;
            let ax = x.abs();
            *x = if !x.is_finite() {
                0.0
            } else if ax <= KNEE {
                *x
            } else {
                x.signum() * (KNEE + HEADROOM * ((ax - KNEE) / HEADROOM).tanh())
            };
        }
        ChannelReading {
            power_dbfs,
            squelch_open,
        }
    }

    /// Filtered channel IQ of the last processed block.
    pub fn channel_iq(&self) -> &[Complex32] {
        &self.iq
    }

    /// Last CTCSS tone detected (NFM only).
    pub fn ctcss_hz(&self) -> Option<f32> {
        self.ctcss_hz
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use super::*;

    const FS: u32 = 1_024_000;

    fn settings(mode: LiveMode, offset_hz: f64) -> ChannelSettings {
        ChannelSettings {
            offset_hz,
            mode,
            bandwidth_hz: mode.default_bandwidth_hz(),
            squelch_dbfs: None,
            de_emphasis: DeEmphasis::Eu50us,
        }
    }

    /// Run `signal(t)` through a chain in 10 ms blocks and return the settled audio.
    fn demod(
        cfg: &ChannelSettings,
        fs: u32,
        secs: f64,
        signal: impl Fn(f64) -> Complex32,
    ) -> Vec<f32> {
        let mut chain = AudioChain::new(cfg, 145_000_000, fs).expect("chain");
        let total = (f64::from(fs) * secs) as usize;
        let step = fs as usize / 100;
        let mut audio = Vec::new();
        for start in (0..total).step_by(step) {
            let samples = (start..start + step)
                .map(|i| signal(i as f64 / f64::from(fs)))
                .collect();
            chain.process(
                &IqBlock::new(samples, 145_000_000, fs, 0, 0, false),
                &mut audio,
            );
        }
        let expected = f64::from(LIVE_AUDIO_RATE_HZ) * secs;
        assert!(
            (audio.len() as f64 - expected).abs() < 50.0,
            "48 kHz output length {} vs {expected}",
            audio.len()
        );
        audio.split_off(audio.len() / 3)
    }

    fn cis(amp: f64, phase: f64) -> Complex32 {
        Complex32::new((amp * phase.cos()) as f32, (amp * phase.sin()) as f32)
    }

    fn fm(amp: f64, offset: f64, tone: f64, dev: f64, t: f64) -> Complex32 {
        cis(
            amp,
            TAU * offset * t - dev / tone * ((TAU * tone * t).cos() - 1.0),
        )
    }

    fn amplitude(audio: &[f32], freq: f64) -> f64 {
        let (mut re, mut im) = (0.0, 0.0);
        for (i, &x) in audio.iter().enumerate() {
            let p = TAU * freq * i as f64 / f64::from(LIVE_AUDIO_RATE_HZ);
            re += f64::from(x) * p.cos();
            im += f64::from(x) * p.sin();
        }
        2.0 * re.hypot(im) / audio.len() as f64
    }

    /// Fraction of the audio power carried by a tone at `freq`.
    fn purity(audio: &[f32], freq: f64) -> f64 {
        let total: f64 = audio.iter().map(|&x| f64::from(x) * f64::from(x)).sum();
        amplitude(audio, freq).powi(2) * 0.5 * audio.len() as f64 / total.max(1.0e-30)
    }

    #[test]
    fn nfm_recovers_tone_and_ignores_the_adjacent_channel() {
        // The neighbour 25 kHz away is 20 dB stronger than the wanted station.
        let audio = demod(&settings(LiveMode::Nfm, 100_000.0), FS, 0.5, |t| {
            fm(0.03, 100_000.0, 1_000.0, 2_500.0, t) + fm(0.3, 125_000.0, 1_700.0, 2_500.0, t)
        });
        assert!(
            purity(&audio, 1_000.0) > 0.98,
            "{}",
            purity(&audio, 1_000.0)
        );
        assert!((0.35..0.6).contains(&amplitude(&audio, 1_000.0)));
    }

    /// White Gaussian noise of power `power`, one sample per call.
    fn noise(power: f64) -> impl FnMut() -> Complex32 {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut uniform = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ((state >> 11) as f64 + 1.0) / (1_u64 << 53) as f64
        };
        move || {
            let amplitude = (-power * uniform().ln()).sqrt();
            cis(amplitude, TAU * uniform())
        }
    }

    /// SINAD in dB of a 1 kHz tone received in noise at `cnr_db` in 12.5 kHz, with 21 µs
    /// pulses of `pulse` times the carrier 100 times a second.
    fn nfm_sinad_db(cnr_db: f64, pulse: f64) -> f64 {
        let noise_power = 10.0_f64.powf(-cnr_db / 10.0) * f64::from(FS) / 12_500.0 * 0.04;
        let noise = std::cell::RefCell::new(noise(noise_power));
        let audio = demod(&settings(LiveMode::Nfm, 0.0), FS, 2.0, |t| {
            let sample = (t * f64::from(FS)).round() as usize;
            let impulse = if sample % (FS as usize / 100) < 22 {
                cis(0.2 * pulse, 2.0)
            } else {
                Complex32::default()
            };
            fm(0.2, 0.0, 1_000.0, 3_000.0, t) + noise.borrow_mut()() + impulse
        });
        // Whole tone periods, so that tone and residual separate exactly.
        let audio = &audio[..audio.len() / 48 * 48];
        let mean = audio.iter().sum::<f32>() / audio.len() as f32;
        let power = audio
            .iter()
            .map(|x| f64::from(x - mean).powi(2))
            .sum::<f64>()
            / audio.len() as f64;
        let tone = amplitude(audio, 1_000.0).powi(2) / 2.0;
        10.0 * (power / (power - tone)).log10()
    }

    #[test]
    fn nfm_near_threshold_is_not_blanked() {
        // The blanker this replaced muted noise clicks here and gave about 11 dB.
        let sinad = nfm_sinad_db(9.0, 0.0);
        assert!(sinad > 17.0, "{sinad} dB");
    }

    #[test]
    fn nfm_removes_impulse_noise() {
        // About 13 dB without blanking.
        let sinad = nfm_sinad_db(60.0, 30.0);
        assert!(sinad > 40.0, "{sinad} dB");
    }

    #[test]
    fn weak_nfm_is_audible_when_the_squelch_is_off() {
        let audio = demod(&settings(LiveMode::Nfm, -50_000.0), FS, 0.3, |t| {
            fm(0.001, -50_000.0, 1_000.0, 2_500.0, t)
        });
        assert!(purity(&audio, 1_000.0) > 0.98);
    }

    #[test]
    fn squelch_measures_the_channel_not_its_neighbourhood() {
        let mut cfg = settings(LiveMode::Nfm, 0.0);
        cfg.squelch_dbfs = Some(-50.0);
        let off_channel = demod(&cfg, FS, 0.2, |t| {
            fm(0.5, 20_000.0, 1_000.0, 2_500.0, t) + cis(1.0e-4, TAU * 500.0 * t)
        });
        assert!(off_channel.iter().all(|&x| x == 0.0));
        let on_channel = demod(&cfg, FS, 0.2, |t| fm(0.1, 0.0, 1_000.0, 2_500.0, t));
        assert!(purity(&on_channel, 1_000.0) > 0.98);
    }

    #[test]
    fn wfm_handles_full_broadcast_deviation_and_removes_the_pilot() {
        for fs in [1_024_000, 2_048_000, 2_400_000, 250_000] {
            let audio = demod(&settings(LiveMode::Wfm, 0.0), fs, 0.2, |t| {
                // 1 kHz program at 67.5 kHz deviation plus a 19 kHz pilot at 7.5 kHz.
                let phase = 67.5 * (1.0 - (TAU * 1_000.0 * t).cos())
                    + 7_500.0 / 19_000.0 * (1.0 - (TAU * 19_000.0 * t).cos());
                cis(0.3, phase)
            });
            assert!(purity(&audio, 1_000.0) > 0.995, "fs {fs}");
            assert!((0.7..1.0).contains(&amplitude(&audio, 1_000.0)), "fs {fs}");
            assert!(amplitude(&audio, 19_000.0) < 0.001, "fs {fs}");
        }
    }

    #[test]
    fn de_emphasis_selection_changes_high_frequency_level() {
        let level = |de_emphasis| {
            let mut cfg = settings(LiveMode::Wfm, 0.0);
            cfg.de_emphasis = de_emphasis;
            let audio = demod(&cfg, FS, 0.2, |t| fm(0.3, 0.0, 5_000.0, 30_000.0, t));
            20.0 * amplitude(&audio, 5_000.0).log10()
        };
        let (off, eu, us) = (
            level(DeEmphasis::Off),
            level(DeEmphasis::Eu50us),
            level(DeEmphasis::Us75us),
        );
        // First-order RC response at 5 kHz: -5.4 dB for 50 us and -8.2 dB for 75 us.
        assert!((off - eu - 5.4).abs() < 0.5, "{off} {eu}");
        assert!((off - us - 8.2).abs() < 0.5, "{off} {us}");
    }

    #[test]
    fn am_recovers_modulation_independently_of_rf_level() {
        for amp in [0.3, 0.003] {
            let audio = demod(&settings(LiveMode::Am, 30_000.0), FS, 1.5, |t| {
                cis(
                    amp * (1.0 + 0.6 * (TAU * 1_000.0 * t).sin()),
                    TAU * 30_000.0 * t,
                )
            });
            assert!(purity(&audio, 1_000.0) > 0.98, "amp {amp}");
            assert!(amplitude(&audio, 1_000.0) > 0.2, "amp {amp}");
        }
    }

    #[test]
    fn ssb_selects_the_requested_sideband() {
        // 1 kHz above and 1.6 kHz below the suppressed carrier.
        let signal = |t: f64| cis(0.05, TAU * 21_000.0 * t) + cis(0.05, TAU * 18_400.0 * t);
        let usb = demod(&settings(LiveMode::Usb, 20_000.0), FS, 0.4, signal);
        let lsb = demod(&settings(LiveMode::Lsb, 20_000.0), FS, 0.4, signal);
        assert!(purity(&usb, 1_000.0) > 0.99, "{}", purity(&usb, 1_000.0));
        assert!(purity(&lsb, 1_600.0) > 0.99, "{}", purity(&lsb, 1_600.0));
        // 2.4 kHz audio must survive the default 2.7 kHz bandwidth.
        let high = demod(&settings(LiveMode::Usb, 20_000.0), FS, 0.4, |t| {
            cis(0.05, TAU * 20_500.0 * t) + cis(0.05, TAU * 22_400.0 * t)
        });
        assert!(amplitude(&high, 2_400.0) > 0.4 * amplitude(&high, 500.0));
    }

    #[test]
    fn cw_carrier_becomes_the_pitch_tone() {
        let audio = demod(&settings(LiveMode::Cw, 5_000.0), FS, 0.5, |t| {
            cis(0.02, TAU * 5_000.0 * t) + cis(0.02, TAU * 7_000.0 * t)
        });
        assert!(purity(&audio, 700.0) > 0.99, "{}", purity(&audio, 700.0));
    }

    #[test]
    fn a_new_live_chain_has_audio_and_channel_iq_from_its_first_block() {
        // Live blocks are about 10 ms, shorter than the delay of the SSB and CW filters.
        for mode in [LiveMode::Usb, LiveMode::Cw, LiveMode::Nfm, LiveMode::Wfm] {
            let mut chain = AudioChain::new(&settings(mode, 0.0), 145_000_000, FS).expect("chain");
            let block = vec![cis(0.1, 0.0); 10_240];
            let mut audio = Vec::new();
            chain.process_samples(&block, &mut audio);
            assert!(chain.channel_iq().len() >= 64, "{mode:?}");
            assert!(audio.len() > 400, "{mode:?}: {}", audio.len());
        }
    }

    #[test]
    fn rejects_channels_outside_the_usable_passband() {
        assert!(matches!(
            AudioChain::new(&settings(LiveMode::Nfm, 500_000.0), 145_000_000, FS),
            Err(ChannelizerError::OutsideUsablePassband { .. })
        ));
        assert!(AudioChain::new(&settings(LiveMode::Wfm, 0.0), 0, 48_000).is_err());
        assert!(AudioChain::new(&settings(LiveMode::Nfm, -10_000.0), 0, 48_000).is_ok());
    }
}
