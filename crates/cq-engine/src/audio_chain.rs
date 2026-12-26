//! Demodulates one VFO of a wideband IQ stream into continuous 48 kHz mono audio.

use cq_dsp::{AudioDecimator, DeEmphasis, FarrowResamplerF32, IqBlock};
use num_complex::Complex32;
use serde::{Deserialize, Serialize};

use crate::{
    ChannelizerError, MultiVfoChannelizer, VfoChannelConfig, VfoChannelOptions, VfoDemodKind,
    VfoSlice,
};

/// Sample rate of all audio produced by [`AudioChain`].
pub const LIVE_AUDIO_RATE_HZ: u32 = 48_000;

/// Hysteresis of the user squelch.
const SQUELCH_HYSTERESIS_DB: f32 = 3.0;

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

    const fn demod(self) -> VfoDemodKind {
        match self {
            Self::Nfm => VfoDemodKind::Nfm,
            Self::Wfm => VfoDemodKind::WfmEu,
            Self::Am => VfoDemodKind::Am,
            Self::Sam => VfoDemodKind::Sam,
            Self::Usb => VfoDemodKind::Usb,
            Self::Lsb => VfoDemodKind::Lsb,
            Self::Cw => VfoDemodKind::Cw,
        }
    }

    /// Minimum decimated channel rate. SSB/CW run slower so their Hilbert filter reaches
    /// low audio frequencies; broadcast FM needs its full ~200 kHz deviation bandwidth.
    const fn channel_rate_hz(self) -> u32 {
        match self {
            Self::Wfm => 192_000,
            Self::Nfm | Self::Am | Self::Sam => 48_000,
            Self::Usb | Self::Lsb | Self::Cw => 24_000,
        }
    }

    /// Post-demodulation audio low-pass `(cutoff, transition)` in Hz. For broadcast FM the
    /// stopband starts below the 19 kHz stereo pilot.
    fn audio_filter_hz(self, bandwidth_hz: u32) -> (f64, f64) {
        match self {
            Self::Wfm => (16_800.0, 3_600.0),
            Self::Nfm => (4_000.0, 2_500.0),
            Self::Am | Self::Sam => ((f64::from(bandwidth_hz) * 0.5).max(1_500.0), 2_500.0),
            Self::Usb | Self::Lsb | Self::Cw => {
                (f64::from(bandwidth_hz).max(1_500.0) + 500.0, 2_500.0)
            }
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

/// Peak-following audio AGC with instant attack and slow release.
#[derive(Debug, Clone)]
struct AudioAgc {
    envelope: f32,
    release: f32,
}

impl AudioAgc {
    const TARGET: f32 = 0.4;
    const MAX_GAIN: f32 = 10_000.0;

    fn new(rate_hz: f32) -> Self {
        Self {
            envelope: 0.0,
            release: (-1.0 / (0.4 * rate_hz)).exp(),
        }
    }

    fn process(&mut self, samples: &mut [f32]) {
        for s in samples {
            self.envelope = (self.envelope * self.release).max(s.abs());
            *s *= (Self::TARGET / self.envelope.max(1.0e-12)).min(Self::MAX_GAIN);
        }
    }
}

/// Offset, channel filter, demodulator, squelch, anti-alias filter and resampler of one VFO.
pub struct AudioChain {
    channelizer: MultiVfoChannelizer,
    decimator: AudioDecimator,
    resampler: FarrowResamplerF32,
    agc: Option<AudioAgc>,
    decimated: Vec<f32>,
    resampled: Vec<f32>,
    iq: Vec<Complex32>,
}

impl AudioChain {
    /// Build the chain, failing when the VFO lies outside the usable passband.
    pub fn new(
        settings: &ChannelSettings,
        center_freq_hz: u64,
        sample_rate_hz: u32,
        max_block_samples: usize,
    ) -> Result<Self, ChannelizerError> {
        let mode = settings.mode;
        // Offsets are relative; a virtual LO keeps recordings centered near 0 Hz valid.
        let lo = center_freq_hz.max(u64::from(sample_rate_hz));
        let freq_hz = (lo as f64 + settings.offset_hz).round().max(0.0) as u64;
        let mut channelizer = MultiVfoChannelizer::new(lo, sample_rate_hz, max_block_samples)?;
        channelizer.add_channel_with(
            VfoChannelConfig {
                slice: VfoSlice {
                    slice_id: 0,
                    device_id: String::new(),
                    owner: "live".to_string(),
                    freq_hz,
                    bandwidth_hz: settings.bandwidth_hz,
                },
                demod: mode.demod(),
                squelch_threshold_dbfs: settings.squelch_dbfs,
                squelch_hysteresis_db: SQUELCH_HYSTERESIS_DB,
                target_rate_hz: mode.channel_rate_hz(),
            },
            VfoChannelOptions {
                de_emphasis: Some(settings.de_emphasis),
                emit_iq: true,
            },
        )?;
        let rate = channelizer.channel_rate_hz(0).unwrap_or(sample_rate_hz);
        // Keep at least twice the audio rate ahead of the cubic interpolator.
        let decimation = (rate / (2 * LIVE_AUDIO_RATE_HZ)).max(1);
        let (cutoff, transition) = mode.audio_filter_hz(settings.bandwidth_hz);
        let audio_nyquist = f64::from(rate.min(LIVE_AUDIO_RATE_HZ)) * 0.5;
        let decimated_rate = f64::from(rate) / f64::from(decimation);
        Ok(Self {
            channelizer,
            decimator: AudioDecimator::new(
                cutoff.min(audio_nyquist * 0.9),
                transition,
                f64::from(rate),
                decimation as usize,
            ),
            resampler: FarrowResamplerF32::new(decimated_rate, f64::from(LIVE_AUDIO_RATE_HZ)),
            agc: mode
                .needs_agc()
                .then(|| AudioAgc::new(LIVE_AUDIO_RATE_HZ as f32)),
            decimated: Vec::new(),
            resampled: Vec::new(),
            iq: Vec::new(),
        })
    }

    /// Process one block and append its 48 kHz audio to `audio`.
    pub fn process(&mut self, block: &IqBlock, audio: &mut Vec<f32>) -> ChannelReading {
        if block.discontinuity {
            self.decimator.reset();
        }
        let Some(out) = self.channelizer.process_block(block).pop() else {
            return ChannelReading {
                power_dbfs: cq_dsp::DBFS_FLOOR,
                squelch_open: false,
            };
        };
        self.decimated.resize(out.audio.len(), 0.0);
        let n = self.decimator.process(&out.audio, &mut self.decimated);
        let room = (n as f64 / self.resampler.ratio()).ceil() as usize + 4;
        self.resampled.resize(room, 0.0);
        let (_, produced) = self
            .resampler
            .process(&self.decimated[..n], &mut self.resampled);
        let samples = &mut self.resampled[..produced];
        if out.squelch_open {
            if let Some(agc) = self.agc.as_mut() {
                agc.process(samples);
            }
        } else {
            samples.fill(0.0);
        }
        audio.extend(samples.iter().map(|s| s.clamp(-1.0, 1.0)));
        self.iq = out.iq;
        ChannelReading {
            power_dbfs: out.power_dbfs,
            squelch_open: out.squelch_open,
        }
    }

    /// Filtered channel IQ of the last processed block.
    pub fn channel_iq(&self) -> &[Complex32] {
        &self.iq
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
        let mut chain = AudioChain::new(cfg, 145_000_000, fs, 16_384).expect("chain");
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
    fn rejects_channels_outside_the_usable_passband() {
        assert!(matches!(
            AudioChain::new(&settings(LiveMode::Nfm, 500_000.0), 145_000_000, FS, 4_096),
            Err(ChannelizerError::OutsideUsablePassband { .. })
        ));
        assert!(AudioChain::new(&settings(LiveMode::Wfm, 0.0), 0, 48_000, 4_096).is_err());
        assert!(AudioChain::new(&settings(LiveMode::Nfm, -10_000.0), 0, 48_000, 4_096).is_ok());
    }
}
