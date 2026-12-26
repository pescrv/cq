//! Multi-VFO channelizer fan-out over shared zero-retune [`VfoSlice`]s.
//!
//! Reuses `cq_dsp` NCO, SIMD half-band ×2 decimator cascade, and analog demodulators.
//! Every attached channel must lie strictly within `±0.42 * sample_rate_hz` of the active LO.

use cq_dsp::demod::{
    AmDemod, AmMode, CwDemod, DeEmphasis, NfmConfig, NfmDemod, Sideband, SsbDemod, WfmDemod,
};
use cq_dsp::{
    mean_power_dbfs, ChannelFilter, HalfBandCascade, HalfBandOrder, IqBlock, Nco, SimpleSquelch,
};
use num_complex::Complex32;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{ArbiterError, DeviceArbiter, VfoSlice, USABLE_PASSBAND_RATIO};

/// Errors produced by [`MultiVfoChannelizer`].
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ChannelizerError {
    #[error("arbiter error: {0}")]
    Arbiter(#[from] ArbiterError),
    #[error("invalid sample rate: {0} Hz")]
    InvalidSampleRate(u32),
    #[error("VFO {freq_hz} Hz (bw {bandwidth_hz} Hz) is outside ±0.42*Fs usable passband of LO {center_freq_hz} Hz @ {sample_rate_hz} Hz")]
    OutsideUsablePassband {
        freq_hz: u64,
        bandwidth_hz: u32,
        center_freq_hz: u64,
        sample_rate_hz: u32,
    },
    #[error("channel slice {0} not found")]
    UnknownSlice(u64),
    #[error("duplicate channel slice {0}")]
    DuplicateSlice(u64),
}

/// Supported per-VFO demodulation modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VfoDemodKind {
    RawIq,
    Nfm,
    WfmEu,
    WfmUs,
    Am,
    Sam,
    Usb,
    Lsb,
    Cw,
}

/// Configuration for a single fan-out VFO channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VfoChannelConfig {
    pub slice: VfoSlice,
    pub demod: VfoDemodKind,
    pub squelch_threshold_dbfs: Option<f32>,
    pub squelch_hysteresis_db: f32,
    /// Preferred maximum decimated channel rate in Hz (e.g., `48_000` for audio).
    pub target_rate_hz: u32,
}

impl VfoChannelConfig {
    /// Construct a standard NFM channel config (e.g., 2m/70cm repeater or APRS).
    pub fn nfm(slice: VfoSlice) -> Self {
        Self {
            slice,
            demod: VfoDemodKind::Nfm,
            squelch_threshold_dbfs: None,
            squelch_hysteresis_db: 3.0,
            target_rate_hz: 48_000,
        }
    }

    /// Construct a raw decimated IQ channel config (e.g., for downstream decoders).
    pub fn raw_iq(slice: VfoSlice, target_rate_hz: u32) -> Self {
        Self {
            slice,
            demod: VfoDemodKind::RawIq,
            squelch_threshold_dbfs: None,
            squelch_hysteresis_db: 3.0,
            target_rate_hz,
        }
    }
}

/// Optional per-channel behaviour beyond [`VfoChannelConfig`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VfoChannelOptions {
    /// Overrides the FM de-emphasis implied by [`VfoDemodKind`].
    pub de_emphasis: Option<DeEmphasis>,
    /// Also return the filtered channel IQ of demodulated channels in [`VfoOutput::iq`].
    pub emit_iq: bool,
}

/// Per-channel output produced for one input [`IqBlock`].
#[derive(Debug, Clone)]
pub struct VfoOutput {
    pub slice_id: u64,
    pub owner: String,
    pub freq_hz: u64,
    pub output_rate_hz: u32,
    pub power_dbfs: f32,
    pub squelch_open: bool,
    pub ctcss_tone_hz: Option<f32>,
    pub iq: Vec<Complex32>,
    pub audio: Vec<f32>,
    pub sequence: u64,
    pub discontinuity: bool,
}

enum DemodEngine {
    RawIq,
    Nfm(Box<NfmDemod>),
    Wfm(Box<WfmDemod>),
    Am(Box<AmDemod>),
    Ssb(Box<SsbDemod>),
    Cw(Box<CwDemod>),
}

impl DemodEngine {
    fn from_kind(
        kind: VfoDemodKind,
        channel_rate_hz: u32,
        bandwidth_hz: u32,
        de_emphasis: Option<DeEmphasis>,
    ) -> Self {
        let sr = channel_rate_hz as f32;
        // SSB occupies one side of the carrier, so its audio spans the whole bandwidth.
        let ssb_cutoff = (bandwidth_hz as f32).clamp(1_200.0, (sr * 0.45).max(1_200.0));
        let audio_cutoff = (bandwidth_hz as f32 * 0.5).clamp(1_200.0, (sr * 0.45).max(1_200.0));
        match kind {
            VfoDemodKind::RawIq => Self::RawIq,
            VfoDemodKind::Nfm => {
                let mut cfg = NfmConfig::standard(sr);
                // The channel squelch is the only gate: the demodulator's own -50 dBFS
                // default would silently mute weak stations.
                cfg.squelch_threshold_dbfs = f32::MIN;
                cfg.de_emphasis = de_emphasis.unwrap_or(cfg.de_emphasis);
                Self::Nfm(Box::new(NfmDemod::new(cfg)))
            }
            VfoDemodKind::WfmEu => Self::Wfm(Box::new(WfmDemod::new(
                sr,
                75_000.0,
                de_emphasis.unwrap_or(DeEmphasis::Eu50us),
            ))),
            VfoDemodKind::WfmUs => Self::Wfm(Box::new(WfmDemod::new(
                sr,
                75_000.0,
                de_emphasis.unwrap_or(DeEmphasis::Us75us),
            ))),
            VfoDemodKind::Am => {
                Self::Am(Box::new(AmDemod::new(sr, audio_cutoff, AmMode::Envelope)))
            }
            VfoDemodKind::Sam => Self::Am(Box::new(AmDemod::new(
                sr,
                audio_cutoff,
                AmMode::Synchronous,
            ))),
            VfoDemodKind::Usb => Self::Ssb(Box::new(SsbDemod::new(sr, Sideband::Usb, ssb_cutoff))),
            VfoDemodKind::Lsb => Self::Ssb(Box::new(SsbDemod::new(sr, Sideband::Lsb, ssb_cutoff))),
            VfoDemodKind::Cw => {
                let bw = (bandwidth_hz as f32).clamp(100.0, 2_400.0);
                Self::Cw(Box::new(CwDemod::new(sr, 700.0, bw)))
            }
        }
    }

    fn reset(&mut self) {
        match self {
            Self::RawIq => {}
            Self::Nfm(d) => d.reset(),
            Self::Wfm(d) => d.reset(),
            Self::Am(d) => d.reset(),
            Self::Ssb(d) => d.reset(),
            Self::Cw(d) => d.reset(),
        }
    }
}

/// Longest channel-selection FIR (bounds CPU for very narrow CW filters).
const MAX_CHANNEL_TAPS: usize = 511;

/// Filter restricting a demodulated channel to its VFO bandwidth, so that audio, squelch and
/// reported power all refer to that channel and not to the wider decimated rate.
fn channel_filter(kind: VfoDemodKind, bandwidth_hz: u32, rate_hz: u32) -> Option<ChannelFilter> {
    let bw = f64::from(bandwidth_hz);
    let rate = f64::from(rate_hz);
    let (low, high) = match kind {
        VfoDemodKind::RawIq => return None,
        VfoDemodKind::Usb => (100.0_f64.min(bw * 0.25), bw),
        VfoDemodKind::Lsb => (-bw, -(100.0_f64.min(bw * 0.25))),
        _ => (-bw * 0.5, bw * 0.5),
    };
    (low.abs().max(high.abs()) < rate * 0.5)
        .then(|| ChannelFilter::new(low, high, (bw * 0.2).max(200.0), rate, MAX_CHANNEL_TAPS))
}

struct VfoChannelState {
    config: VfoChannelConfig,
    emit_iq: bool,
    nco: Nco,
    decimator: HalfBandCascade,
    filter: Option<ChannelFilter>,
    channel_rate_hz: u32,
    squelch: Option<SimpleSquelch>,
    demod: DemodEngine,
    shift_scratch: Vec<Complex32>,
    decim_scratch: Vec<Complex32>,
    audio_scratch: Vec<f32>,
    blocks_processed: u64,
}

impl VfoChannelState {
    fn new(
        config: VfoChannelConfig,
        options: VfoChannelOptions,
        center_freq_hz: u64,
        sample_rate_hz: u32,
        max_block_samples: usize,
    ) -> Self {
        let freq_offset_hz = config.slice.freq_hz as f64 - center_freq_hz as f64;
        // Shift target frequency to baseband (0 Hz) by mixing with -offset.
        let nco = Nco::new((-freq_offset_hz) as f32, sample_rate_hz as f32);

        let target = config.target_rate_hz.max(1);
        let stages = compute_decimation_stages(sample_rate_hz, target, config.slice.bandwidth_hz);
        let decimation = 1_u32 << stages;
        let channel_rate_hz = (sample_rate_hz / decimation).max(1);

        let decimator = HalfBandCascade::new(stages, HalfBandOrder::Standard23, max_block_samples);
        let squelch = config.squelch_threshold_dbfs.map(|th| {
            // Non-finite thresholds must fail closed (never fall back to 0.0 dBFS).
            let safe_th = if th.is_finite() { th } else { f32::MAX };
            SimpleSquelch::new(safe_th, config.squelch_hysteresis_db)
        });
        let demod = DemodEngine::from_kind(
            config.demod,
            channel_rate_hz,
            config.slice.bandwidth_hz,
            options.de_emphasis,
        );
        let filter = channel_filter(config.demod, config.slice.bandwidth_hz, channel_rate_hz);

        let max_decim = max_block_samples.div_ceil(decimation as usize).max(64);
        Self {
            config,
            emit_iq: options.emit_iq,
            nco,
            decimator,
            filter,
            channel_rate_hz,
            squelch,
            demod,
            shift_scratch: Vec::with_capacity(max_block_samples),
            decim_scratch: vec![Complex32::new(0.0, 0.0); max_decim],
            audio_scratch: vec![0.0; max_decim],
            blocks_processed: 0,
        }
    }

    fn retune_lo(&mut self, center_freq_hz: u64, sample_rate_hz: u32) {
        let freq_offset_hz = self.config.slice.freq_hz as f64 - center_freq_hz as f64;
        self.nco = Nco::new((-freq_offset_hz) as f32, sample_rate_hz as f32);
        self.decimator.reset();
        if let Some(f) = self.filter.as_mut() {
            f.reset();
        }
        self.demod.reset();
    }

    fn process_block(&mut self, block: &IqBlock) -> VfoOutput {
        if block.discontinuity {
            self.decimator.reset();
            if let Some(f) = self.filter.as_mut() {
                f.reset();
            }
            self.demod.reset();
            if let Some(sq) = self.squelch.as_mut() {
                sq.reset();
            }
        }

        // Copy into reusable scratch buffer and frequency-shift to DC.
        self.shift_scratch.clear();
        self.shift_scratch.extend_from_slice(&block.samples);
        self.nco.mix_in_place(&mut self.shift_scratch);

        // Decimate through SIMD half-band cascade.
        let required_decim = self
            .shift_scratch
            .len()
            .div_ceil(self.decimator.decimation_factor().max(1))
            .max(1);
        if self.decim_scratch.len() < required_decim {
            self.decim_scratch
                .resize(required_decim, Complex32::new(0.0, 0.0));
        }
        let n_out = self
            .decimator
            .process(&self.shift_scratch, &mut self.decim_scratch);
        if let Some(f) = self.filter.as_mut() {
            f.process_in_place(&mut self.decim_scratch[..n_out]);
        }
        let decimated = &self.decim_scratch[..n_out];

        let raw_power_dbfs = mean_power_dbfs(decimated);
        let power_dbfs = if raw_power_dbfs.is_finite() {
            raw_power_dbfs
        } else {
            f32::NEG_INFINITY
        };
        let squelch_open = self
            .squelch
            .as_mut()
            .is_none_or(|sq| raw_power_dbfs.is_finite() && sq.update(raw_power_dbfs));

        if self.audio_scratch.len() < n_out {
            self.audio_scratch.resize(n_out, 0.0);
        }

        let mut ctcss_tone_hz = None;
        let mut iq_out = Vec::new();
        if self.emit_iq && !matches!(self.demod, DemodEngine::RawIq) {
            iq_out.extend_from_slice(decimated);
        }

        let audio = &mut self.audio_scratch[..n_out];
        let audio_len = match &mut self.demod {
            DemodEngine::RawIq => {
                iq_out.extend_from_slice(decimated);
                0
            }
            DemodEngine::Nfm(d) => {
                ctcss_tone_hz = d.process(decimated, audio).ctcss_hz;
                n_out
            }
            DemodEngine::Wfm(d) => d.process(decimated, audio),
            DemodEngine::Am(d) => d.process(decimated, audio),
            DemodEngine::Ssb(d) => d.process(decimated, audio),
            DemodEngine::Cw(d) => d.process(decimated, audio),
        };
        let mut audio_out = audio[..audio_len].to_vec();
        if !squelch_open {
            audio_out.fill(0.0);
        }

        self.blocks_processed = self.blocks_processed.saturating_add(1);

        VfoOutput {
            slice_id: self.config.slice.slice_id,
            owner: self.config.slice.owner.clone(),
            freq_hz: self.config.slice.freq_hz,
            output_rate_hz: self.channel_rate_hz,
            power_dbfs,
            squelch_open,
            ctcss_tone_hz,
            iq: iq_out,
            audio: audio_out,
            sequence: block.sequence,
            discontinuity: block.discontinuity,
        }
    }
}

/// Choose the number of ×2 half-band stages so output rate stays >= `max(target_rate_hz, bandwidth_hz)`.
fn compute_decimation_stages(sample_rate_hz: u32, target_rate_hz: u32, bandwidth_hz: u32) -> usize {
    let min_rate = target_rate_hz.max(bandwidth_hz).max(1);
    let mut rate = sample_rate_hz;
    let mut stages = 0_usize;
    while rate / 2 >= min_rate && stages < 8 {
        rate /= 2;
        stages += 1;
    }
    stages
}

/// Check whether `freq_hz ± bandwidth_hz/2` lies strictly inside `±0.42 * sample_rate_hz` of `center_freq_hz`.
pub fn within_usable_passband(
    center_freq_hz: u64,
    sample_rate_hz: u32,
    freq_hz: u64,
    bandwidth_hz: u32,
) -> bool {
    if sample_rate_hz == 0 {
        return false;
    }
    let offset = freq_hz.abs_diff(center_freq_hz) as f64;
    let half_bw = f64::from(bandwidth_hz) * 0.5;
    let usable_half = f64::from(sample_rate_hz) * USABLE_PASSBAND_RATIO;
    offset + half_bw <= usable_half
}

/// Fan-out channelizer that slices a single shared LO stream into multiple independent VFOs.
pub struct MultiVfoChannelizer {
    center_freq_hz: u64,
    sample_rate_hz: u32,
    max_block_samples: usize,
    channels: Vec<VfoChannelState>,
}

impl MultiVfoChannelizer {
    pub fn new(
        center_freq_hz: u64,
        sample_rate_hz: u32,
        max_block_samples: usize,
    ) -> Result<Self, ChannelizerError> {
        if sample_rate_hz == 0 {
            return Err(ChannelizerError::InvalidSampleRate(sample_rate_hz));
        }
        Ok(Self {
            center_freq_hz,
            sample_rate_hz,
            max_block_samples: max_block_samples.max(64),
            channels: Vec::new(),
        })
    }

    pub fn center_freq_hz(&self) -> u64 {
        self.center_freq_hz
    }

    pub fn sample_rate_hz(&self) -> u32 {
        self.sample_rate_hz
    }

    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }

    pub fn channel_rate_hz(&self, slice_id: u64) -> Option<u32> {
        self.channels
            .iter()
            .find(|c| c.config.slice.slice_id == slice_id)
            .map(|c| c.channel_rate_hz)
    }

    pub fn blocks_processed(&self, slice_id: u64) -> Option<u64> {
        self.channels
            .iter()
            .find(|c| c.config.slice.slice_id == slice_id)
            .map(|c| c.blocks_processed)
    }

    /// Attach a [`VfoChannelConfig`], verifying the zero-retune `±0.42 * Fs` constraint
    /// and rejecting duplicate `slice_id` values.
    pub fn add_channel(&mut self, config: VfoChannelConfig) -> Result<(), ChannelizerError> {
        self.add_channel_with(config, VfoChannelOptions::default())
    }

    /// [`Self::add_channel`] with explicit [`VfoChannelOptions`].
    pub fn add_channel_with(
        &mut self,
        config: VfoChannelConfig,
        options: VfoChannelOptions,
    ) -> Result<(), ChannelizerError> {
        if self
            .channels
            .iter()
            .any(|c| c.config.slice.slice_id == config.slice.slice_id)
        {
            return Err(ChannelizerError::DuplicateSlice(config.slice.slice_id));
        }
        if !within_usable_passband(
            self.center_freq_hz,
            self.sample_rate_hz,
            config.slice.freq_hz,
            config.slice.bandwidth_hz,
        ) {
            return Err(ChannelizerError::OutsideUsablePassband {
                freq_hz: config.slice.freq_hz,
                bandwidth_hz: config.slice.bandwidth_hz,
                center_freq_hz: self.center_freq_hz,
                sample_rate_hz: self.sample_rate_hz,
            });
        }
        let state = VfoChannelState::new(
            config,
            options,
            self.center_freq_hz,
            self.sample_rate_hz,
            self.max_block_samples,
        );
        self.channels.push(state);
        Ok(())
    }

    /// Allocate a shared [`VfoSlice`] on `arbiter` and immediately register it on this channelizer.
    #[allow(clippy::too_many_arguments)]
    pub fn attach_via_arbiter(
        &mut self,
        arbiter: &mut DeviceArbiter,
        device_id: &str,
        owner: impl Into<String>,
        freq_hz: u64,
        bandwidth_hz: u32,
        demod: VfoDemodKind,
        target_rate_hz: u32,
    ) -> Result<VfoSlice, ChannelizerError> {
        let lease = arbiter
            .active_lease(device_id)
            .ok_or_else(|| ArbiterError::NoActiveLease(device_id.to_string()))?;
        if !within_usable_passband(
            lease.center_freq_hz,
            lease.sample_rate_hz,
            freq_hz,
            bandwidth_hz,
        ) {
            return Err(ArbiterError::OutsideUsablePassband {
                freq_hz,
                bandwidth_hz,
                center_freq_hz: lease.center_freq_hz,
                sample_rate_hz: lease.sample_rate_hz,
            }
            .into());
        }
        if !within_usable_passband(
            self.center_freq_hz,
            self.sample_rate_hz,
            freq_hz,
            bandwidth_hz,
        ) {
            return Err(ChannelizerError::OutsideUsablePassband {
                freq_hz,
                bandwidth_hz,
                center_freq_hz: self.center_freq_hz,
                sample_rate_hz: self.sample_rate_hz,
            });
        }
        let slice = arbiter.attach_vfo_slice(device_id, owner, freq_hz, bandwidth_hz)?;
        let slice_id = slice.slice_id;
        let config = VfoChannelConfig {
            slice: slice.clone(),
            demod,
            squelch_threshold_dbfs: None,
            squelch_hysteresis_db: 3.0,
            target_rate_hz,
        };
        if let Err(err) = self.add_channel(config) {
            arbiter.detach_vfo_slice(device_id, slice_id);
            return Err(err);
        }
        Ok(slice)
    }

    /// Remove a channel by `slice_id`.
    pub fn remove_channel(&mut self, slice_id: u64) -> Result<(), ChannelizerError> {
        let idx = self
            .channels
            .iter()
            .position(|c| c.config.slice.slice_id == slice_id)
            .ok_or(ChannelizerError::UnknownSlice(slice_id))?;
        self.channels.remove(idx);
        Ok(())
    }

    /// Update the active LO center frequency and prune any channels that fall outside `±0.42 * Fs`.
    pub fn retune_lo(&mut self, new_center_freq_hz: u64) -> Vec<VfoSlice> {
        self.center_freq_hz = new_center_freq_hz;
        let sr = self.sample_rate_hz;
        let mut evicted = Vec::new();
        let mut kept = Vec::with_capacity(self.channels.len());
        for mut ch in self.channels.drain(..) {
            if within_usable_passband(
                new_center_freq_hz,
                sr,
                ch.config.slice.freq_hz,
                ch.config.slice.bandwidth_hz,
            ) {
                ch.retune_lo(new_center_freq_hz, sr);
                kept.push(ch);
            } else {
                evicted.push(ch.config.slice);
            }
        }
        self.channels = kept;
        evicted
    }

    /// Process one incoming wideband [`IqBlock`] across all attached VFO channels.
    pub fn process_block(&mut self, block: &IqBlock) -> Vec<VfoOutput> {
        self.channels
            .iter_mut()
            .map(|ch| ch.process_block(block))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use cq_protocol::{DeviceInfo, DeviceRole, LeasePriority};

    use super::*;

    fn test_device() -> DeviceInfo {
        DeviceInfo {
            id: "rtlsdr:0".to_string(),
            label: "RTL-SDR Blog V4".to_string(),
            driver: "sim".to_string(),
            min_freq_hz: 500_000,
            max_freq_hz: 1_766_000_000,
            max_sample_rate_hz: 2_400_000,
            role: DeviceRole::Shared,
            can_tx: false,
        }
    }

    fn tone_block(offset_hz: f32, sample_rate_hz: u32, center_freq_hz: u64, n: usize) -> IqBlock {
        let samples = (0..n)
            .map(|i| {
                let phase = TAU * offset_hz * (i as f32) / (sample_rate_hz as f32);
                Complex32::new(phase.cos(), phase.sin()) * 0.5
            })
            .collect();
        IqBlock::new(samples, center_freq_hz, sample_rate_hz, 0, 0, false)
    }

    #[test]
    fn fan_out_isolates_in_band_tone_per_vfo() {
        let center = 145_700_000;
        let sr = 1_024_000;
        let mut arb = DeviceArbiter::new();
        arb.register_device(test_device());
        arb.acquire_lease("rtlsdr:0", "watch", LeasePriority::IdleScan, center, sr)
            .expect("lease");

        let mut chan = MultiVfoChannelizer::new(center, sr, 4096).expect("channelizer");
        let s_on = chan
            .attach_via_arbiter(
                &mut arb,
                "rtlsdr:0",
                "r7-on-tone",
                center + 100_000,
                12_500,
                VfoDemodKind::RawIq,
                64_000,
            )
            .expect("attach s_on");
        let s_off = chan
            .attach_via_arbiter(
                &mut arb,
                "rtlsdr:0",
                "aprs-quiet",
                center - 200_000,
                12_500,
                VfoDemodKind::RawIq,
                64_000,
            )
            .expect("attach s_off");

        let block = tone_block(100_000.0, sr, center, 4096);
        let outputs = chan.process_block(&block);
        assert_eq!(outputs.len(), 2);

        let out_on = outputs
            .iter()
            .find(|o| o.slice_id == s_on.slice_id)
            .expect("on");
        let out_off = outputs
            .iter()
            .find(|o| o.slice_id == s_off.slice_id)
            .expect("off");

        assert!(
            out_on.power_dbfs > out_off.power_dbfs + 20.0,
            "expected on-channel tone ({} dBFS) >> off-channel ({} dBFS)",
            out_on.power_dbfs,
            out_off.power_dbfs
        );
        assert_ne!(out_on.iq, [] as [Complex32; 0]);
        assert_eq!(chan.channel_rate_hz(s_on.slice_id), Some(64_000));
    }

    #[test]
    fn rejects_vfo_outside_usable_passband_and_evicts_on_retune() {
        let center = 145_700_000;
        let sr = 2_048_000;
        let mut chan = MultiVfoChannelizer::new(center, sr, 2048).expect("channelizer");

        let ok = VfoChannelConfig::nfm(VfoSlice {
            slice_id: 1,
            device_id: "rtlsdr:0".to_string(),
            owner: "r7".to_string(),
            freq_hz: 145_775_000,
            bandwidth_hz: 12_500,
        });
        assert!(chan.add_channel(ok).is_ok());

        let too_far = VfoChannelConfig::nfm(VfoSlice {
            slice_id: 2,
            device_id: "rtlsdr:0".to_string(),
            owner: "adsb".to_string(),
            freq_hz: 1_090_000_000,
            bandwidth_hz: 2_000_000,
        });
        assert!(matches!(
            chan.add_channel(too_far),
            Err(ChannelizerError::OutsideUsablePassband { .. })
        ));

        let evicted = chan.retune_lo(137_900_000);
        assert_eq!(evicted.len(), 1);
        assert_eq!(evicted[0].slice_id, 1);
        assert_eq!(chan.channel_count(), 0);
    }

    #[test]
    fn rejects_duplicate_slice_id_and_avoids_dangling_arbiter_slice() {
        let center = 145_700_000;
        let sr = 2_000_000;
        let mut chan = MultiVfoChannelizer::new(center, sr, 512).expect("chan");

        let cfg = VfoChannelConfig::nfm(VfoSlice {
            slice_id: 7,
            device_id: "rtlsdr:0".to_string(),
            owner: "a".to_string(),
            freq_hz: 145_775_000,
            bandwidth_hz: 12_500,
        });
        assert!(chan.add_channel(cfg.clone()).is_ok());
        assert_eq!(
            chan.add_channel(cfg),
            Err(ChannelizerError::DuplicateSlice(7))
        );
        assert_eq!(chan.channel_count(), 1);

        // Arbiter has a wider passband than the channelizer; attach_via_arbiter must fail
        // before creating a dangling slice in the arbiter.
        let mut arb = DeviceArbiter::new();
        arb.register_device(test_device());
        arb.acquire_lease(
            "rtlsdr:0",
            "watch",
            LeasePriority::IdleScan,
            center,
            2_400_000,
        )
        .expect("lease");
        // 145_700_000 + 900_000 is within ±0.42*2.4M (±1.008M) but outside ±0.42*2.0M (±840k).
        assert!(matches!(
            chan.attach_via_arbiter(
                &mut arb,
                "rtlsdr:0",
                "mismatch",
                center + 900_000,
                12_500,
                VfoDemodKind::RawIq,
                64_000,
            ),
            Err(ChannelizerError::OutsideUsablePassband { .. })
        ));
        assert_eq!(arb.slices("rtlsdr:0"), []);
    }

    #[test]
    fn handles_empty_and_non_finite_blocks_across_all_demods() {
        let center = 145_700_000;
        let sr = 256_000;
        let mut chan = MultiVfoChannelizer::new(center, sr, 512).expect("chan");

        let demods = [
            VfoDemodKind::RawIq,
            VfoDemodKind::Nfm,
            VfoDemodKind::WfmEu,
            VfoDemodKind::WfmUs,
            VfoDemodKind::Am,
            VfoDemodKind::Sam,
            VfoDemodKind::Usb,
            VfoDemodKind::Lsb,
            VfoDemodKind::Cw,
        ];
        for (i, &demod) in demods.iter().enumerate() {
            chan.add_channel(VfoChannelConfig {
                slice: VfoSlice {
                    slice_id: (i + 1) as u64,
                    device_id: "rtlsdr:0".to_string(),
                    owner: format!("ch-{i}"),
                    freq_hz: center,
                    bandwidth_hz: 12_500,
                },
                demod,
                squelch_threshold_dbfs: Some(f32::NAN),
                squelch_hysteresis_db: f32::INFINITY,
                target_rate_hz: 48_000,
            })
            .expect("add demod channel");
        }

        // Empty block produces finite power floor and no panic.
        let empty = IqBlock::new(Vec::new(), center, sr, 0, 0, false);
        let out_empty = chan.process_block(&empty);
        assert_eq!(out_empty.len(), demods.len());
        assert!(out_empty.iter().all(|o| o.power_dbfs.is_finite()));

        // Non-finite samples must not panic or open fail-closed squelch.
        let bad = IqBlock::new(
            vec![
                Complex32::new(f32::NAN, f32::INFINITY),
                Complex32::new(f32::NEG_INFINITY, f32::NAN),
            ],
            center,
            sr,
            0,
            1,
            true,
        );
        let out_bad = chan.process_block(&bad);
        assert_eq!(out_bad.len(), demods.len());
        assert!(out_bad.iter().all(|o| o.power_dbfs.is_finite()));
        assert!(out_bad.iter().all(|o| !o.squelch_open));

        // blocks_processed saturates at u64::MAX.
        chan.channels[0].blocks_processed = u64::MAX;
        let _ = chan.process_block(&empty);
        assert_eq!(chan.blocks_processed(1), Some(u64::MAX));
    }

    #[test]
    fn non_finite_squelch_threshold_fails_closed_even_on_full_scale_carrier() {
        let center = 145_700_000;
        let sr = 256_000;
        let mut chan = MultiVfoChannelizer::new(center, sr, 512).expect("chan");

        for (i, th) in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY]
            .iter()
            .enumerate()
        {
            chan.add_channel(VfoChannelConfig {
                slice: VfoSlice {
                    slice_id: (i + 1) as u64,
                    device_id: "rtlsdr:0".to_string(),
                    owner: format!("sq-{i}"),
                    freq_hz: center,
                    bandwidth_hz: 12_500,
                },
                demod: VfoDemodKind::Nfm,
                squelch_threshold_dbfs: Some(*th),
                squelch_hysteresis_db: 3.0,
                target_rate_hz: 48_000,
            })
            .expect("add channel");
        }

        // Full-scale DC carrier (~0.0 dBFS): NaN/±Inf threshold must stay fail-closed.
        let full_scale = IqBlock::new(vec![Complex32::new(1.0, 0.0); 512], center, sr, 0, 0, false);
        let outputs = chan.process_block(&full_scale);
        assert_eq!(outputs.len(), 3);
        assert!(outputs.iter().all(|o| o.power_dbfs.is_finite()));
        assert!(outputs.iter().all(|o| !o.squelch_open));
        assert!(outputs.iter().all(|o| o.audio.iter().all(|&a| a == 0.0)));
    }

    #[test]
    fn attach_via_arbiter_rolls_back_slice_on_duplicate_id_and_discontinuity_resets_squelch() {
        let center = 145_700_000;
        let sr = 256_000;
        let mut arb = DeviceArbiter::new();
        arb.register_device(test_device());
        arb.acquire_lease("rtlsdr:0", "watch", LeasePriority::IdleScan, center, sr)
            .expect("lease");

        let mut chan = MultiVfoChannelizer::new(center, sr, 512).expect("chan");
        // Seed channel with slice_id = 1, then force arbiter to also return slice_id = 1 (via saturation).
        let s1 = chan
            .attach_via_arbiter(
                &mut arb,
                "rtlsdr:0",
                "first",
                center,
                12_500,
                VfoDemodKind::Nfm,
                48_000,
            )
            .expect("first attach");
        assert_eq!(arb.slices("rtlsdr:0").len(), 1);

        // Pre-populate a channel with slice_id = u64::MAX and saturate arbiter next_id.
        chan.add_channel(VfoChannelConfig {
            slice: VfoSlice {
                slice_id: u64::MAX,
                device_id: "rtlsdr:0".to_string(),
                owner: "sentinel".to_string(),
                freq_hz: center,
                bandwidth_hz: 12_500,
            },
            demod: VfoDemodKind::Nfm,
            squelch_threshold_dbfs: Some(-20.0),
            squelch_hysteresis_db: 10.0,
            target_rate_hz: 48_000,
        })
        .expect("seed sentinel");
        arb.next_id = u64::MAX - 1;
        assert_eq!(
            chan.attach_via_arbiter(
                &mut arb,
                "rtlsdr:0",
                "dup",
                center,
                12_500,
                VfoDemodKind::RawIq,
                48_000,
            ),
            Err(ChannelizerError::DuplicateSlice(u64::MAX))
        );
        // Arbiter must have rolled back the dangling duplicate slice, leaving only s1.
        assert_eq!(arb.slices("rtlsdr:0"), std::slice::from_ref(&s1));

        // Open squelch on sentinel with strong carrier, then send empty discontinuity block.
        let loud = IqBlock::new(vec![Complex32::new(0.8, 0.0); 512], center, sr, 0, 0, false);
        let out_loud = chan.process_block(&loud);
        let sent_loud = out_loud
            .iter()
            .find(|o| o.slice_id == u64::MAX)
            .expect("sentinel loud");
        assert!(sent_loud.squelch_open);

        let gap = IqBlock::new(Vec::new(), center, sr, 0, 1, true);
        let out_gap = chan.process_block(&gap);
        let sent_gap = out_gap
            .iter()
            .find(|o| o.slice_id == u64::MAX)
            .expect("sentinel gap");
        assert!(!sent_gap.squelch_open);
    }
}
