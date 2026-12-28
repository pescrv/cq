//! Declarative decoder registry, traits, and clean-room protocol decoders for CQ.
//!
//! Status notes (zero-hype verification tracking):
//! - **Synthetic golden fixture verified (`DecoderStatus::Experimental`)**:
//!   `adsb`, `ais`, `aprs`, `acars`, `cw`, `dmr`, `lora`, `pocsag`, `vor`, `ft8`, `ft4`,
//!   `noaa-apt`, `meteor-lrpt`.
//!   These are verified against deterministic synthesized RF oracle fixtures in
//!   `tests/rf_verification.rs`. Real external captures (WA8LMF TNC Test CD, WSJT-X `jt9`
//!   files, `readsb` IQ recordings, `SatDump` passes, DMR/LoRa/VOR OTA captures, and HIL soak
//!   tests) are **pending**; decoders remain `Experimental` until external reference parity
//!   is run (`B-03`).
//! - `lora` and `meteor-lrpt` also decode short real recordings (`tests/lora_vectors.rs`,
//!   `tests/meteor_vectors.rs`). No complete satellite pass has been decoded yet.

pub mod acars;
pub mod adsb;
pub mod ais;
pub mod aprs;
pub mod cw;
pub mod dmr;
pub mod fft;
pub mod ft4;
pub mod ft8;
pub mod ft8_common;
mod ldpc_osd;
pub mod lora;
pub mod meteor_lrpt;
pub mod noaa_apt;
pub mod pocsag;
pub mod vor;

use cq_protocol::ItuRegion;
use serde::{Deserialize, Serialize};

/// Execution model of a protocol decoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecoderKind {
    Streaming,
    UtcWindowed,
}

/// Implementation status tracked transparently in CLI and docs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecoderStatus {
    /// Spec declared only; no factory implementation yet.
    Planned,
    /// Clean-room module wired into the registry with framing/DSP primitives only.
    Scaffolded,
    /// Implemented and verified against synthetic RF oracle fixtures; external parity pending.
    Experimental,
    /// Verified against real-world reference captures and parity gates.
    Verified,
}

/// Canonical metadata for a clean-room decoder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecoderSpec {
    pub id: &'static str,
    pub display_name: &'static str,
    pub kind: DecoderKind,
    pub default_freq_r1_hz: u64,
    pub default_freq_r2_hz: u64,
    pub bandwidth_hz: u32,
    pub status: DecoderStatus,
}

impl DecoderSpec {
    pub const fn default_freq_hz(&self, region: ItuRegion) -> u64 {
        match region {
            ItuRegion::ItuR2Us => self.default_freq_r2_hz,
            ItuRegion::ItuR1Es | ItuRegion::ItuR3Jp => self.default_freq_r1_hz,
        }
    }
}

/// Receive-chain output a decoder consumes through `push_audio_or_iq` / `decode_window`.
///
/// [`DecoderSpec::input`] is the single declaration of this contract: anything that owns raw IQ
/// (CLI, `serve`, MCP) must demodulate to the declared kind and rate before feeding the decoder.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DecoderInput {
    /// Unfiltered FM discriminator output (instantaneous frequency), `+1.0` at
    /// `full_scale_hz` above the channel centre.
    FmDiscriminator {
        sample_rate_hz: u32,
        bandwidth_hz: u32,
        full_scale_hz: f32,
        shaping: DiscriminatorShaping,
    },
    /// FM-demodulated audio without de-emphasis, `±1.0` at `full_scale_hz` deviation.
    FmAudio {
        sample_rate_hz: u32,
        bandwidth_hz: u32,
        full_scale_hz: f32,
    },
    /// AM envelope normalized to the mean carrier level (`1 + m(t)`).
    AmEnvelope {
        sample_rate_hz: u32,
        bandwidth_hz: u32,
    },
    /// Upper-sideband audio covering `low_hz..=high_hz` above the dial frequency. The dial sits
    /// `dial_offset_hz` from the requested frequency (zero for FT8/FT4, negative for CW so that
    /// a carrier exactly on the requested frequency lands mid-passband).
    UsbAudio {
        sample_rate_hz: u32,
        low_hz: f32,
        high_hz: f32,
        dial_offset_hz: f32,
    },
    /// Interleaved complex baseband `[I0, Q0, I1, Q1, ...]` centred on the signal.
    ComplexIq {
        sample_rate_hz: u32,
        bandwidth_hz: u32,
        /// Scale to unit RMS because the decoder's loop gains depend on signal amplitude.
        normalize_power: bool,
    },
}

/// Post-discriminator pulse shaping expected before symbol slicing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DiscriminatorShaping {
    /// The decoder has its own matched filter.
    None,
    /// Low-pass at the given cutoff, for decoders that slice raw samples.
    LowPass { cutoff_hz: f32 },
    /// Root-raised-cosine matched filter.
    RootRaisedCosine { symbol_rate_hz: f32, alpha: f32 },
}

impl DecoderInput {
    /// Short name used in CLI/MCP output.
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::FmDiscriminator { .. } => "fm_discriminator",
            Self::FmAudio { .. } => "fm_audio",
            Self::AmEnvelope { .. } => "am_envelope",
            Self::UsbAudio { .. } => "usb_audio",
            Self::ComplexIq { .. } => "complex_iq",
        }
    }

    /// RF bandwidth the front end has to pass, in Hz.
    pub fn rf_bandwidth_hz(&self) -> f64 {
        match *self {
            Self::FmDiscriminator { bandwidth_hz, .. }
            | Self::FmAudio { bandwidth_hz, .. }
            | Self::AmEnvelope { bandwidth_hz, .. }
            | Self::ComplexIq { bandwidth_hz, .. } => f64::from(bandwidth_hz),
            Self::UsbAudio {
                low_hz, high_hz, ..
            } => f64::from(high_hz - low_hz),
        }
    }
}

impl DecoderSpec {
    /// [`Self::input`], with the channel `modulation` needs when this is the `lora` decoder.
    pub fn input_for(&self, modulation: Option<lora::LoraModulation>) -> DecoderInput {
        match modulation.filter(|_| self.id == "lora") {
            // One sample per chip.
            Some(m) => DecoderInput::ComplexIq {
                sample_rate_hz: m.bandwidth_hz,
                bandwidth_hz: m.bandwidth_hz,
                normalize_power: false,
            },
            None => self.input(),
        }
    }

    /// Declares what this decoder's sample input really is. Rates are the native rates of the
    /// decoder modules, so none of them has to fall back to its internal linear resampler.
    pub fn input(&self) -> DecoderInput {
        match self.id {
            // 9600 bps GMSK, h = 0.5. 5 samples/bit; demodulated coherently from I/Q.
            "ais" => DecoderInput::ComplexIq {
                sample_rate_hz: ais::DEMOD_SR_HZ,
                bandwidth_hz: 18_000,
                normalize_power: false,
            },
            // Direct FSK +/-4.5 kHz at 512/1200/2400 bps; the decoder slices raw samples.
            "pocsag" => DecoderInput::FmDiscriminator {
                sample_rate_hz: 24_000,
                bandwidth_hz: 16_000,
                full_scale_hz: 4_500.0,
                shaping: DiscriminatorShaping::LowPass { cutoff_hz: 2_000.0 },
            },
            // 4FSK: outer symbols +/-1944 Hz are sliced at +/-0.75.
            "dmr" => DecoderInput::FmDiscriminator {
                sample_rate_hz: 48_000,
                bandwidth_hz: 12_500,
                full_scale_hz: 1_944.0 / 0.75,
                shaping: DiscriminatorShaping::RootRaisedCosine {
                    symbol_rate_hz: 4_800.0,
                    alpha: 0.2,
                },
            },
            "aprs" => DecoderInput::FmAudio {
                sample_rate_hz: aprs::DEMOD_SR_HZ,
                bandwidth_hz: 14_000,
                full_scale_hz: 5_000.0,
            },
            "acars" => DecoderInput::AmEnvelope {
                sample_rate_hz: acars::AUDIO_SR_HZ,
                bandwidth_hz: 9_000,
            },
            // The 9960 Hz +/-480 Hz subcarrier has to survive.
            "vor" => DecoderInput::AmEnvelope {
                sample_rate_hz: 48_000,
                bandwidth_hz: 25_000,
            },
            "ft8" | "ft4" => DecoderInput::UsbAudio {
                sample_rate_hz: ft8::AUDIO_SR_HZ,
                low_hz: 100.0,
                high_hz: 3_100.0,
                dial_offset_hz: 0.0,
            },
            "cw" => DecoderInput::UsbAudio {
                sample_rate_hz: cw::AUDIO_SR_HZ,
                low_hz: 250.0,
                high_hz: 2_750.0,
                dial_offset_hz: -1_500.0,
            },
            // The decoder interpolates the envelope linearly, which smears the 0.5 us chips
            // of a 2 MSPS capture; band-limited interpolation has to happen before that.
            "adsb" => DecoderInput::ComplexIq {
                sample_rate_hz: 4_000_000,
                bandwidth_hz: 1_800_000,
                normalize_power: false,
            },
            // 15 samples per 4160 Hz APT word; +/-17 kHz deviation plus Doppler.
            "noaa-apt" => DecoderInput::ComplexIq {
                sample_rate_hz: 62_400,
                bandwidth_hz: 46_000,
                normalize_power: false,
            },
            // 4 samples per 72 kBd symbol.
            "meteor-lrpt" => DecoderInput::ComplexIq {
                sample_rate_hz: 288_000,
                bandwidth_hz: 130_000,
                normalize_power: true,
            },
            // One sample per chip at 125 kHz.
            "lora" => DecoderInput::ComplexIq {
                sample_rate_hz: 125_000,
                bandwidth_hz: 125_000,
                normalize_power: false,
            },
            other => unreachable!("decoder '{other}' has no declared input kind"),
        }
    }
}

/// Normalized event emitted by any decoder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodedEvent {
    pub decoder_id: String,
    pub timestamp_utc: String,
    pub freq_hz: u64,
    pub snr_db_x10: Option<i32>,
    pub payload: serde_json::Value,
}

/// Trait implemented by continuous streaming decoders (ADS-B, APRS, AIS, CW, POCSAG, NOAA APT, etc.).
pub trait StreamingDecoder: Send {
    fn spec(&self) -> &DecoderSpec;
    /// Feeds samples of the kind declared by [`DecoderSpec::input`].
    fn push_audio_or_iq(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<DecodedEvent>;
    /// Emits messages still buffered when the stream ends.
    fn flush_events(&mut self) -> Vec<DecodedEvent> {
        Vec::new()
    }
    /// Says that the samples are FM-demodulated audio from another receiver, for a decoder
    /// that normally takes I/Q (`ais`).
    fn set_audio_input(&mut self) {}
    /// Tells decoders whose output depends on the RF channel which one they are listening to.
    fn set_channel_freq_hz(&mut self, _freq_hz: u64) {}
    /// Which `LoRa` sync word to accept (`None`: any). Does nothing in other decoders.
    fn set_sync_word(&mut self, _sync_word: Option<u8>) {}
    /// Spreading factor and bandwidth of `LoRa`; drops what was buffered. The input rate becomes
    /// the bandwidth, see [`DecoderSpec::input_for`]. Does nothing in other decoders.
    fn set_modulation(&mut self, _modulation: lora::LoraModulation) {}
    /// Lines of pictures completed since the last call.
    fn take_image(&mut self) -> Vec<meteor_lrpt::MsuMrOutput> {
        Vec::new()
    }
    /// Exchanges the unfinished picture, so that it can go on in another decoder after an
    /// interruption. Does nothing in decoders without pictures.
    fn swap_imager(&mut self, _imager: &mut meteor_lrpt::MsuMrImager) {}
    fn reset(&mut self);
}

/// Trait implemented by slot-synchronized decoders (FT8, FT4).
pub trait UtcWindowedDecoder: Send {
    fn spec(&self) -> &DecoderSpec;
    fn decode_window(
        &mut self,
        samples: &[f32],
        sample_rate_hz: u32,
        slot_start_utc: &str,
    ) -> Vec<DecodedEvent>;
}

const CANONICAL_DECODERS: &[DecoderSpec] = &[
    DecoderSpec {
        id: "adsb",
        display_name: "ADS-B (1090ES)",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 1_090_000_000,
        default_freq_r2_hz: 1_090_000_000,
        bandwidth_hz: 2_000_000,
        status: DecoderStatus::Experimental,
    },
    DecoderSpec {
        id: "ais",
        display_name: "AIS (Maritime VHF)",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 161_975_000,
        default_freq_r2_hz: 161_975_000,
        bandwidth_hz: 25_000,
        status: DecoderStatus::Experimental,
    },
    DecoderSpec {
        id: "aprs",
        display_name: "APRS (AX.25 1200 AFSK)",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 144_800_000,
        default_freq_r2_hz: 144_390_000,
        bandwidth_hz: 12_500,
        status: DecoderStatus::Experimental,
    },
    DecoderSpec {
        id: "acars",
        display_name: "ACARS (VHF AM)",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 131_725_000,
        default_freq_r2_hz: 131_550_000,
        bandwidth_hz: 12_500,
        status: DecoderStatus::Experimental,
    },
    DecoderSpec {
        id: "cw",
        display_name: "CW Skimmer",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 7_020_000,
        default_freq_r2_hz: 7_020_000,
        bandwidth_hz: 2_400,
        status: DecoderStatus::Experimental,
    },
    DecoderSpec {
        id: "dmr",
        display_name: "DMR (Tier II)",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 438_800_000,
        default_freq_r2_hz: 444_000_000,
        bandwidth_hz: 12_500,
        status: DecoderStatus::Experimental,
    },
    DecoderSpec {
        id: "ft8",
        display_name: "FT8 (40m)",
        kind: DecoderKind::UtcWindowed,
        default_freq_r1_hz: 7_074_000,
        default_freq_r2_hz: 7_074_000,
        bandwidth_hz: 3_000,
        status: DecoderStatus::Experimental,
    },
    DecoderSpec {
        id: "ft4",
        display_name: "FT4 (40m)",
        kind: DecoderKind::UtcWindowed,
        default_freq_r1_hz: 7_047_500,
        default_freq_r2_hz: 7_047_500,
        bandwidth_hz: 3_000,
        status: DecoderStatus::Experimental,
    },
    DecoderSpec {
        id: "lora",
        display_name: "LoRa CSS (ISM)",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 868_100_000,
        default_freq_r2_hz: 906_875_000,
        bandwidth_hz: 125_000,
        status: DecoderStatus::Experimental,
    },
    DecoderSpec {
        id: "pocsag",
        display_name: "POCSAG Pager",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 169_650_000,
        default_freq_r2_hz: 152_480_000,
        bandwidth_hz: 12_500,
        status: DecoderStatus::Experimental,
    },
    DecoderSpec {
        id: "vor",
        display_name: "VHF Omnidirectional Range (VOR)",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 112_000_000,
        default_freq_r2_hz: 112_000_000,
        bandwidth_hz: 25_000,
        status: DecoderStatus::Experimental,
    },
    DecoderSpec {
        id: "noaa-apt",
        display_name: "NOAA APT",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 137_620_000,
        default_freq_r2_hz: 137_620_000,
        bandwidth_hz: 40_000,
        status: DecoderStatus::Experimental,
    },
    DecoderSpec {
        id: "meteor-lrpt",
        display_name: "Meteor-M2 LRPT",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 137_900_000,
        default_freq_r2_hz: 137_900_000,
        bandwidth_hz: 120_000,
        status: DecoderStatus::Experimental,
    },
];

/// Read-only registry and factory for all canonical CQ clean-room decoder specifications.
#[derive(Debug, Default)]
pub struct DecoderRegistry;

impl DecoderRegistry {
    pub fn all(&self) -> &'static [DecoderSpec] {
        CANONICAL_DECODERS
    }

    pub fn get(&self, id: &str) -> Option<&'static DecoderSpec> {
        CANONICAL_DECODERS.iter().find(|d| d.id == id)
    }

    /// Instantiates a streaming decoder implementation if available for `id`.
    pub fn create_streaming(&self, id: &str) -> Option<Box<dyn StreamingDecoder>> {
        let spec = self.get(id)?.clone();
        match id {
            "adsb" => Some(Box::new(adsb::AdsbDecoder::new(spec))),
            "ais" => Some(Box::new(ais::AisDecoder::new(spec))),
            "aprs" => Some(Box::new(aprs::AprsDecoder::new(spec))),
            "acars" => Some(Box::new(acars::AcarsDecoder::new(spec))),
            "cw" => Some(Box::new(cw::CwDecoder::new(spec))),
            "dmr" => Some(Box::new(dmr::DmrDecoder::new(spec))),
            "lora" => Some(Box::new(lora::LoraDecoder::new(spec))),
            "pocsag" => Some(Box::new(pocsag::PocsagDecoder::new(spec))),
            "vor" => Some(Box::new(vor::VorDecoder::new(spec))),
            "noaa-apt" => Some(Box::new(noaa_apt::NoaaAptDecoder::new(spec))),
            "meteor-lrpt" => Some(Box::new(meteor_lrpt::MeteorLrptDecoder::new(spec))),
            _ => None,
        }
    }

    /// Instantiates a UTC-windowed decoder implementation if available for `id`.
    pub fn create_utc_windowed(&self, id: &str) -> Option<Box<dyn UtcWindowedDecoder>> {
        let spec = self.get(id)?.clone();
        match id {
            "ft8" => Some(Box::new(ft8::Ft8Decoder::new(spec))),
            "ft4" => Some(Box::new(ft4::Ft4Decoder::new(spec))),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_contains_all_13_canonical_decoders() {
        let reg = DecoderRegistry;
        assert_eq!(reg.all().len(), 13);

        let adsb = reg.get("adsb").expect("adsb");
        assert_eq!(adsb.default_freq_hz(ItuRegion::ItuR1Es), 1_090_000_000);
        assert_eq!(adsb.status, DecoderStatus::Experimental);

        let aprs = reg.get("aprs").expect("aprs");
        assert_eq!(aprs.default_freq_hz(ItuRegion::ItuR1Es), 144_800_000);
        assert_eq!(aprs.default_freq_hz(ItuRegion::ItuR2Us), 144_390_000);
        assert_eq!(aprs.status, DecoderStatus::Experimental);

        let ft8 = reg.get("ft8").expect("ft8");
        assert_eq!(ft8.default_freq_hz(ItuRegion::ItuR1Es), 7_074_000);
        assert_eq!(ft8.kind, DecoderKind::UtcWindowed);
        assert_eq!(ft8.status, DecoderStatus::Experimental);

        let meteor = reg.get("meteor-lrpt").expect("meteor-lrpt");
        assert_eq!(meteor.default_freq_hz(ItuRegion::ItuR1Es), 137_900_000);
        assert_eq!(meteor.status, DecoderStatus::Experimental);
    }

    #[test]
    fn registry_factories_construct_all_13_canonical_decoders() {
        let reg = DecoderRegistry;
        for id in [
            "adsb",
            "ais",
            "aprs",
            "acars",
            "cw",
            "dmr",
            "lora",
            "pocsag",
            "vor",
            "noaa-apt",
            "meteor-lrpt",
        ] {
            let dec = reg.create_streaming(id).expect("streaming factory");
            assert_eq!(dec.spec().id, id);
            assert_eq!(dec.spec().status, DecoderStatus::Experimental);
        }
        for id in ["ft8", "ft4"] {
            let dec = reg.create_utc_windowed(id).expect("utc windowed factory");
            assert_eq!(dec.spec().id, id);
            assert_eq!(dec.spec().status, DecoderStatus::Experimental);
        }
    }

    #[test]
    fn every_registered_decoder_declares_a_consistent_input() {
        for spec in DecoderRegistry.all() {
            let input = spec.input();
            let bw = input.rf_bandwidth_hz();
            assert!(bw > 0.0, "{}: {input:?}", spec.id);
            let rate = match input {
                DecoderInput::FmDiscriminator { sample_rate_hz, .. }
                | DecoderInput::FmAudio { sample_rate_hz, .. }
                | DecoderInput::AmEnvelope { sample_rate_hz, .. }
                | DecoderInput::UsbAudio { sample_rate_hz, .. }
                | DecoderInput::ComplexIq { sample_rate_hz, .. } => sample_rate_hz,
            };
            assert!(f64::from(rate) >= bw, "{}: {input:?}", spec.id);
        }
    }

    #[test]
    fn wave5_registry_metadata_is_accurate_and_experimental() {
        let reg = DecoderRegistry;
        let all = reg.all();

        let mut seen_ids = std::collections::BTreeSet::new();
        for spec in all {
            assert!(
                seen_ids.insert(spec.id),
                "duplicate decoder id: {}",
                spec.id
            );
            assert!(
                !spec.display_name.trim().is_empty(),
                "empty display name for {}",
                spec.id
            );
            assert!(spec.bandwidth_hz > 0, "zero bandwidth for {}", spec.id);
            assert_eq!(
                spec.status,
                DecoderStatus::Experimental,
                "decoder {} must remain Experimental until external parity",
                spec.id
            );
            let lower = spec.display_name.to_ascii_lowercase();
            for forbidden in [
                "verified",
                "certified",
                "production",
                "field-tested",
                "hardware",
            ] {
                assert!(
                    !lower.contains(forbidden),
                    "overstated claim '{forbidden}' in display_name for {}",
                    spec.id
                );
            }
        }

        let dmr = reg.get("dmr").expect("dmr");
        assert_eq!(dmr.display_name, "DMR (Tier II)");
        assert_eq!(dmr.kind, DecoderKind::Streaming);
        assert_eq!(dmr.default_freq_hz(ItuRegion::ItuR1Es), 438_800_000);
        assert_eq!(dmr.default_freq_hz(ItuRegion::ItuR2Us), 444_000_000);
        assert_eq!(dmr.default_freq_hz(ItuRegion::ItuR3Jp), 438_800_000);
        assert_eq!(dmr.bandwidth_hz, 12_500);
        assert!(reg.create_streaming("dmr").is_some());
        assert!(reg.create_utc_windowed("dmr").is_none());

        let lora = reg.get("lora").expect("lora");
        assert_eq!(lora.display_name, "LoRa CSS (ISM)");
        assert_eq!(lora.kind, DecoderKind::Streaming);
        assert_eq!(lora.default_freq_hz(ItuRegion::ItuR1Es), 868_100_000);
        assert_eq!(lora.default_freq_hz(ItuRegion::ItuR2Us), 906_875_000);
        assert_eq!(lora.default_freq_hz(ItuRegion::ItuR3Jp), 868_100_000);
        assert_eq!(lora.bandwidth_hz, 125_000);
        assert!(reg.create_streaming("lora").is_some());
        assert!(reg.create_utc_windowed("lora").is_none());

        let vor = reg.get("vor").expect("vor");
        assert_eq!(vor.display_name, "VHF Omnidirectional Range (VOR)");
        assert_eq!(vor.kind, DecoderKind::Streaming);
        assert_eq!(vor.default_freq_hz(ItuRegion::ItuR1Es), 112_000_000);
        assert_eq!(vor.default_freq_hz(ItuRegion::ItuR2Us), 112_000_000);
        assert_eq!(vor.bandwidth_hz, 25_000);
        assert!(reg.create_streaming("vor").is_some());
        assert!(reg.create_utc_windowed("vor").is_none());
    }

    #[test]
    fn wave1_non_finite_and_zero_boundary_safety() {
        let reg = DecoderRegistry;
        let poison = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            0.0,
            f32::MAX,
            f32::MIN,
            1.0,
            -1.0,
        ];
        let one = [0.5f32];
        let empty: [f32; 0] = [];

        for id in ["adsb", "ais", "aprs", "acars", "cw", "pocsag", "noaa-apt"] {
            let mut dec = reg.create_streaming(id).expect("wave 1 streaming decoder");
            for sr in [0u32, 1, 8_000, 12_000, 24_000, 48_000, 2_000_000, u32::MAX] {
                assert_eq!(dec.push_audio_or_iq(&empty, sr), []);
                assert_eq!(dec.push_audio_or_iq(&one, sr), []);
                let _ = dec.push_audio_or_iq(&poison, sr);
            }
            dec.reset();
        }

        for id in ["ft8", "ft4"] {
            let mut dec = reg
                .create_utc_windowed(id)
                .expect("wave 1 windowed decoder");
            for sr in [0u32, 1, 12_000, 48_000] {
                assert_eq!(dec.decode_window(&empty, sr, "00:00:00"), []);
                assert_eq!(dec.decode_window(&one, sr, "00:00:00"), []);
                assert_eq!(dec.decode_window(&poison, sr, "00:00:00"), []);
            }
        }

        let mut pocsag_zero =
            pocsag::PocsagDecoder::with_baud(reg.get("pocsag").unwrap().clone(), 0);
        assert_eq!(pocsag_zero.process_discriminator(&poison, 24_000), []);
        assert_eq!(pocsag_zero.flush(), []);

        let mut apt = noaa_apt::NoaaAptDecoder::new(reg.get("noaa-apt").unwrap().clone());
        assert_eq!(apt.push_am_audio(&poison, 16_000), []);
        assert_eq!(apt.process_interleaved_iq(&poison, 48_000), []);

        let mut cw = cw::CwDecoder::new(reg.get("cw").unwrap().clone());
        let _ = cw.process_audio(&poison, 12_000);
        let _ = cw.flush();
    }

    #[test]
    fn wave1_malformed_helpers_do_not_panic_or_poison() {
        // ACARS
        assert_eq!(acars::crc16_arinc618(&[]), 0);

        // ADS-B
        assert_eq!(adsb::cpr_nl(f64::NAN), 1);
        assert_eq!(adsb::cpr_nl(f64::INFINITY), 1);
        assert_eq!(adsb::cpr_nl(f64::NEG_INFINITY), 1);
        assert_eq!(adsb::cpr_mod(f64::NAN, 60.0), 0.0);
        assert_eq!(adsb::cpr_mod(10.0, 0.0), 0.0);
        assert!(adsb::AdsbDecoder::parse_short_frame(&[0; 7], -10.0).is_none());

        // AIS bitfield bounds
        assert_eq!(ais::get_bits_unsigned(&[], 0, 8), 0);
        assert_eq!(ais::get_bits_unsigned(&[0xFF], 0, 0), 0);
        assert_eq!(ais::get_bits_unsigned(&[0xFF], usize::MAX, 8), 0);
        assert_eq!(ais::get_bits_unsigned(&[0xFF; 8], 0, 40), 0xFFFF_FFFF);
        assert_eq!(ais::get_bits_signed(&[], 0, 0), 0);
        assert_eq!(
            ais::get_bits_signed(&[0x80, 0x00, 0x00, 0x00], 0, 32),
            i32::MIN
        );
        assert_eq!(ais::get_bits_signed(&[0xFF], 4, 16), -4096);
        let _ = ais::decode_six_bit_string(&[0x41], 0, 10);

        // APRS truncated callsign & multi-byte UTF-8 / out-of-range position
        assert_eq!(aprs::decode_ax25_callsign(&[]), "");
        assert_eq!(aprs::decode_ax25_callsign(&[0x82; 6]), "");
        assert!(aprs::parse_aprs_position("!éééééééééééééééé").is_none());
        assert!(aprs::parse_aprs_position("!9999.99N/19999.99W-").is_none());
        assert!(aprs::parse_aprs_position("!4065.00N/00300.00W-").is_none());
        assert!(aprs::parse_aprs_position("!4000.00N/00365.00W-").is_none());

        // FT8/FT4 common
        assert_eq!(
            ft8_common::compute_crc14(&[0xAA], 82),
            ft8_common::compute_crc14(&[0xAA, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 82)
        );
        let mut nan_llr = [1.0f32; ft8_common::LDPC_N];
        nan_llr[5] = f32::NAN;
        nan_llr[10] = f32::INFINITY;
        let mut plain = [0u8; ft8_common::LDPC_N];
        assert_eq!(
            ft8_common::bp_decode(&nan_llr, 10, &mut plain),
            ft8_common::LDPC_M
        );
        ft8_common::normalize_llrs(&mut nan_llr);
        assert!(nan_llr.iter().all(|v| v.is_finite()));
        assert_eq!(
            ft8_common::resample_linear(&[1.0, 2.0], 12_000, 0),
            [] as [f32; 0]
        );
        let _ = ft8_common::pack_std_message_77("CQ", "EA1ABC", "AA");

        // NOAA APT
        assert_eq!(
            noaa_apt::normalized_sync_corr(&[0.0; 40], usize::MAX, &noaa_apt::SYNC_A_TEMPLATE),
            -1.0
        );
        let mut nan_buf = [0.0f32; 39];
        nan_buf[10] = f32::NAN;
        assert_eq!(
            noaa_apt::normalized_sync_corr(&nan_buf, 0, &noaa_apt::SYNC_A_TEMPLATE),
            -1.0
        );

        // POCSAG
        let _ = pocsag::correct_codeword(0);
        let _ = pocsag::correct_codeword(u32::MAX);
    }

    #[test]
    fn wave2_non_finite_and_zero_boundary_safety() {
        let reg = DecoderRegistry;
        let poison = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            0.0,
            f32::MAX,
            f32::MIN,
            1.0,
            -1.0,
        ];
        let one = [0.5f32];
        let empty: [f32; 0] = [];

        for id in ["dmr", "lora", "vor", "meteor-lrpt"] {
            let mut dec = reg.create_streaming(id).expect("wave 2 streaming decoder");
            for sr in [
                0u32,
                1,
                8_000,
                12_000,
                24_000,
                48_000,
                125_000,
                288_000,
                2_000_000,
                u32::MAX,
            ] {
                assert_eq!(dec.push_audio_or_iq(&empty, sr), []);
                assert_eq!(dec.push_audio_or_iq(&one, sr), []);
                let _ = dec.push_audio_or_iq(&poison, sr);
            }
            dec.reset();
        }
    }

    #[test]
    fn wave2_dmr_and_lora_malformed_helpers() {
        let reg = DecoderRegistry;

        // DMR: sample-rate switch from u32::MAX must not leave symbol_acc wedged;
        // NaN in left payload region must yield 0.0 dB SNR (not NaN or bogus 45 dB).
        let mut dmr_dec = dmr::DmrDecoder::new(reg.get("dmr").unwrap().clone());
        let _ = dmr_dec.process_discriminator(&[0.75; 16], u32::MAX);
        let mut csbk = [0x87, 0x00, 1, 2, 3, 4, 5, 6, 7, 8, 0, 0];
        let crc = dmr::crc16_ccitt(&csbk[..10]) ^ 0xA5A5;
        csbk[10..12].copy_from_slice(&crc.to_be_bytes());
        let dibits = dmr::build_data_burst_dibits(
            dmr::DmrSyncKind::MsData,
            1,
            dmr::DmrDataType::Csbk,
            &csbk,
            None,
        );
        let disc: Vec<f32> = dibits
            .iter()
            .flat_map(|&d| std::iter::repeat_n(dmr::dibit_to_symbol(d), 5))
            .collect();
        let bursts = dmr_dec.process_discriminator(&disc, 24_000);
        assert_eq!(bursts.len(), 1);
        assert_eq!(bursts[0].crc_valid, Some(true));
        let mut left_nan = disc.clone();
        left_nan[5] = f32::NAN;
        dmr_dec.reset();
        let bursts_nan = dmr_dec.process_discriminator(&left_nan, 24_000);
        assert_eq!(bursts_nan.len(), 1);
        assert_eq!(bursts_nan[0].snr_db.to_bits(), 0.0f32.to_bits());

        // LoRa: shift overflow on invalid SF, interleave/deinterleave bounds, sub-Nyquist SR,
        // zero bandwidth, and usize::MAX min_preamble_symbols.
        let bad_cfg = lora::LoraConfig {
            spreading_factor: 64,
            bandwidth_hz: 0,
            min_preamble_symbols: usize::MAX,
            ..lora::LoraConfig::default()
        };
        assert_eq!(bad_cfg.symbol_bins(), 1 << 12);
        assert_eq!(lora::diagonal_interleave(&[], 0, 0), [] as [u16; 0]);
        assert_eq!(lora::diagonal_interleave(&[1], 5, 8), [] as [u16; 0]);
        assert_eq!(lora::diagonal_deinterleave(&[1], 0, 0), [] as [u8; 0]);
        assert_eq!(lora::diagonal_deinterleave(&[1], 17, 8), [] as [u8; 0]);
        let mut lora_bad =
            lora::LoraDecoder::with_config(reg.get("lora").unwrap().clone(), bad_cfg);
        assert_eq!(lora_bad.process_iq(&[0.5; 16], 125_000), []);
        let mut lora_std = lora::LoraDecoder::new(reg.get("lora").unwrap().clone());
        assert_eq!(lora_std.process_iq(&[0.5; 64], 1), []);
    }

    #[test]
    fn wave2_vor_and_meteor_malformed_helpers() {
        let reg = DecoderRegistry;

        // VOR: single Inf in estimate_bearing_deg, single NaN in Morse ID, ±f32::MAX DC overflow,
        // invalid synthesize_vor_composite args, and non-finite window_sec.
        let tone: Vec<f32> = (0..128)
            .map(|i| (std::f64::consts::TAU * 30.0 * f64::from(i) / 3_600.0).cos() as f32)
            .collect();
        let mut one_inf = tone.clone();
        one_inf[7] = f32::INFINITY;
        assert!(vor::estimate_bearing_deg(&tone, &one_inf, 3_600).is_none());
        let mut morse_nan = vec![0.0f32; 24_000];
        morse_nan[100] = f32::NAN;
        assert!(vor::decode_morse_id_1020hz(&morse_nan, 48_000).is_none());
        let extreme_dc: Vec<f32> = (0..24_000)
            .map(|i| if i == 0 { f32::MAX } else { -f32::MAX })
            .collect();
        assert!(vor::analyze_vor_composite(&extreme_dc, 48_000).is_none());
        assert_eq!(
            vor::synthesize_vor_composite(90.0, None, f64::NAN, 48_000),
            [] as [f32; 0]
        );
        assert_eq!(
            vor::synthesize_vor_composite(90.0, None, f64::INFINITY, 48_000),
            [] as [f32; 0]
        );
        assert_eq!(
            vor::synthesize_vor_composite(90.0, None, -1.0, 48_000),
            [] as [f32; 0]
        );
        assert_eq!(
            vor::synthesize_vor_composite(f64::NAN, None, 1.0, 48_000),
            [] as [f32; 0]
        );
        assert_eq!(
            vor::synthesize_vor_composite(90.0, None, 1.0, 0),
            [] as [f32; 0]
        );
        let mut vor_inf =
            vor::VorDecoder::with_window_sec(reg.get("vor").unwrap().clone(), f64::INFINITY);
        assert_eq!(vor_inf.process_baseband(&vec![0.0f32; 128], 48_000), []);

        // Meteor-M2 LRPT: correlate_asm_soft offset overflow, rrc_taps edge params,
        // OqpskDemodulator non-finite config and sub-symbol sample rate.
        assert_eq!(meteor_lrpt::rrc_taps(0.0, 0.6, 8), vec![1.0]);
        assert_eq!(meteor_lrpt::rrc_taps(4.0, f64::NAN, 8), vec![1.0]);
        assert_eq!(meteor_lrpt::rrc_taps(4.0, 0.6, 0), vec![1.0]);
        assert_eq!(meteor_lrpt::rrc_taps(1e9, 0.6, 8), vec![1.0]);
        let mut demod_bad = meteor_lrpt::OqpskDemodulator::new(meteor_lrpt::OqpskDemodConfig {
            sample_rate_hz: 288_000,
            rrc_alpha: f32::NAN,
            carrier_bw: f32::INFINITY,
            timing_bw: f32::NAN,
            ..meteor_lrpt::OqpskDemodConfig::default()
        });
        let syms = demod_bad.push_iq(&[f32::MAX, -f32::MAX, 0.5, -0.5, 0.5, 0.5, -0.5, 0.5]);
        assert!(syms.iter().all(|s| s.is_finite()));
        assert!(demod_bad.lock_metric().is_finite());
        let mut demod_low_sr = meteor_lrpt::OqpskDemodulator::new(meteor_lrpt::OqpskDemodConfig {
            sample_rate_hz: 1,
            ..meteor_lrpt::OqpskDemodConfig::default()
        });
        assert_eq!(demod_low_sr.push_iq(&[0.5; 64]).len(), 0);
    }

    #[test]
    fn w25_adsb_crc24_cpr_and_extreme_amplitude_hardening() {
        // CRC-24 single-bit syndrome boundary checks (bits 8..112 only; >24-bit rejected).
        assert_eq!(adsb::find_single_bit_fix_112(0), None);
        for &bit in &[8usize, 111] {
            let mut msg = [0u8; 14];
            msg[bit >> 3] = 1u8 << (7 - (bit & 7));
            let rx = (u32::from(msg[11]) << 16) | (u32::from(msg[12]) << 8) | u32::from(msg[13]);
            let syn = (adsb::compute_mode_s_crc24(&msg[..11]) ^ rx) & 0x00FF_FFFF;
            assert_eq!(adsb::find_single_bit_fix_112(syn), Some(bit));
            assert_eq!(adsb::find_single_bit_fix_112(syn | 0x0100_0000), None);
        }
        // DF/CA byte bit flip (0..8) is intentionally not rewritten by find_single_bit_fix_112.
        let df_flip = [0x01u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            adsb::find_single_bit_fix_112(adsb::compute_mode_s_crc24(&df_flip[..11])),
            None
        );

        // CPR NL monotonic & boundary checks (equator=59, poles=1).
        assert_eq!(adsb::cpr_nl(0.0), 59);
        assert_eq!(adsb::cpr_nl(10.47), 59);
        assert_eq!(adsb::cpr_nl(86.9), 2);
        assert_eq!(adsb::cpr_nl(87.0), 1);
        assert_eq!(adsb::cpr_nl(-87.0), 1);
        assert_eq!(adsb::cpr_nl(89.99), 1);
        assert_eq!(adsb::cpr_nl(f64::NAN), 1);
        let mut prev_nl = 59;
        for deg in 0..=90 {
            let nl = adsb::cpr_nl(f64::from(deg));
            assert!(
                (1..=59).contains(&nl) && nl <= prev_nl,
                "NL not monotonic at {deg}°: {nl} > {prev_nl}"
            );
            prev_nl = nl;
        }

        // cpr_mod strictly in [0, b) even when (-tiny) + b rounds to b.
        let m = adsb::cpr_mod(-1e-20, 60.0);
        assert!((0.0..60.0).contains(&m), "cpr_mod returned {m}");
        assert_eq!(adsb::cpr_mod(10.0, -5.0), 0.0);
        assert_eq!(adsb::cpr_mod(10.0, 0.0), 0.0);

        // parse_short_frame sanitizes non-finite RSSI.
        let mut df11 = [11u8 << 3, 0x34, 0x51, 0xC8, 0, 0, 0];
        let crc11 = adsb::compute_mode_s_crc24(&df11[..4]);
        df11[4] = ((crc11 >> 16) & 0xFF) as u8;
        df11[5] = ((crc11 >> 8) & 0xFF) as u8;
        df11[6] = (crc11 & 0xFF) as u8;
        let parsed = adsb::AdsbDecoder::parse_short_frame(&df11, f32::INFINITY).expect("df11");
        assert!(parsed.rssi_db.is_finite());
        assert_eq!(parsed.rssi_db, 0.0);

        // Extreme amplitudes (f32::MAX) must never produce Inf/NaN RSSI or panic.
        let spec = DecoderRegistry.get("adsb").expect("adsb").clone();
        let mut dec = adsb::AdsbDecoder::new(spec);
        let extreme: Vec<f32> = (0..2200)
            .map(|i| match i % 8 {
                0 => f32::MAX,
                1 => -f32::MAX,
                2 => f32::NAN,
                3 => f32::INFINITY,
                _ => 0.0,
            })
            .collect();
        let frames = dec.process_interleaved_iq(&extreme, 2_048_000, f64::NAN);
        assert!(frames.iter().all(|f| f.rssi_db.is_finite()));
    }

    fn mod_aprs_afsk_24k(frames: &[Vec<u8>]) -> Vec<f32> {
        let mut bits = Vec::new();
        let push_flag = |b: &mut Vec<u8>| {
            for k in 0..8 {
                b.push((0x7E >> k) & 1);
            }
        };
        for frame in frames {
            for _ in 0..16 {
                push_flag(&mut bits);
            }
            let mut ones = 0u8;
            for &byte in frame {
                for k in 0..8 {
                    let bit = (byte >> k) & 1;
                    bits.push(bit);
                    if bit != 0 {
                        ones += 1;
                        if ones == 5 {
                            bits.push(0);
                            ones = 0;
                        }
                    } else {
                        ones = 0;
                    }
                }
            }
            for _ in 0..4 {
                push_flag(&mut bits);
            }
        }
        let mut audio = Vec::with_capacity(bits.len() * 20);
        let mut level = false;
        let mut phase = 0.0f64;
        for bit in bits {
            if bit == 0 {
                level = !level;
            }
            let f = if level { 1200.0 } else { 2200.0 };
            for _ in 0..20 {
                phase += std::f64::consts::TAU * f / 24_000.0;
                if phase > std::f64::consts::TAU {
                    phase -= std::f64::consts::TAU;
                }
                audio.push(0.65 * phase.sin() as f32);
            }
        }
        audio
    }

    #[test]
    fn w25_aprs_hdlc_oversize_addr_ext_and_extreme_amplitude_hardening() {
        // Strict ASCII digit check rejects signed/whitespace fields accepted by f64::parse.
        assert!(aprs::parse_aprs_position("!+4025.00N/00342.20W-").is_none());
        assert!(aprs::parse_aprs_position("!4025.00N/+0342.20W-").is_none());
        assert!(aprs::parse_aprs_position("! 425.00N/00342.20W-").is_none());
        assert!(aprs::parse_aprs_position("!9000.01N/00000.00E-").is_none());
        assert!(aprs::parse_aprs_position("!0000.00N/18000.01W-").is_none());
        let eq = aprs::parse_aprs_position("!0000.00N/00000.00E-").expect("equator");
        assert_eq!((eq.0, eq.1), (0.0, 0.0));
        let pole = aprs::parse_aprs_position("!9000.00N/18000.00W-").expect("pole/dateline");
        assert_eq!((pole.0, pole.1), (90.0, -180.0));

        let make_valid_frame = || {
            let mut f = Vec::new();
            for (call, ssid, last) in [("APRS", 0u8, false), ("EA1AAA", 1u8, true)] {
                let bytes = call.as_bytes();
                for i in 0..6 {
                    f.push((bytes.get(i).copied().unwrap_or(b' ')) << 1);
                }
                f.push(0x60 | ((ssid & 0x0F) << 1) | u8::from(last));
            }
            f.push(0x03);
            f.push(0xF0);
            f.extend_from_slice(b"!4025.00N/00342.20W-OK");
            let fcs = aprs::crc16_ccitt_ax25(&f);
            f.push((fcs & 0xFF) as u8);
            f.push((fcs >> 8) as u8);
            f
        };

        // 1. Oversized frame (> 512 bytes) is aborted; following valid frame still decodes.
        let mut oversized = vec![0x41u8; 530];
        let fcs_big = aprs::crc16_ccitt_ax25(&oversized);
        oversized.push((fcs_big & 0xFF) as u8);
        oversized.push((fcs_big >> 8) as u8);

        // 2. Malformed frame whose address-extension bits never terminate (valid FCS).
        let mut unterminated = vec![0x82u8; 18]; // LSB=0 on every byte -> more_addrs stays true
        let fcs_u = aprs::crc16_ccitt_ax25(&unterminated);
        unterminated.push((fcs_u & 0xFF) as u8);
        unterminated.push((fcs_u >> 8) as u8);

        let valid = make_valid_frame();
        let mut audio = vec![
            f32::MAX,
            -f32::MAX,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ];
        audio.extend(vec![0.0f32; 400]); // flush poison out of 20-tap correlator
        audio.extend(mod_aprs_afsk_24k(&[oversized, unterminated, valid]));

        let spec = DecoderRegistry.get("aprs").expect("aprs").clone();
        let mut dec = aprs::AprsDecoder::new(spec);
        let pkts = dec.process_audio(&audio, 24_000);
        assert_eq!(pkts.len(), 1, "expected only valid APRS packet: {pkts:?}");
        assert_eq!(pkts[0].source, "EA1AAA-1");

        // Resampling overflow check with alternating ±f32::MAX.
        dec.reset();
        let alt_max = [f32::MAX, -f32::MAX, f32::MAX, -f32::MAX, 0.0, 0.0];
        assert_eq!(dec.process_audio(&alt_max, 48_000), []);
    }

    #[test]
    fn w25_ais_acars_cw_extreme_amplitude_and_hdlc_bounds() {
        // AIS decode_six_bit_string overflow / OOM safety.
        assert_eq!(ais::decode_six_bit_string(&[0x41], usize::MAX, 10), "");
        assert_eq!(ais::decode_six_bit_string(&[], 0, usize::MAX), "");

        let reg = DecoderRegistry;
        let extreme: Vec<f32> = (0..1024)
            .map(|i| if i % 2 == 0 { f32::MAX } else { -f32::MAX })
            .collect();

        let mut ais_dec = ais::AisDecoder::new(reg.get("ais").unwrap().clone());
        assert_eq!(ais_dec.process_discriminator(&extreme, 48_000), []);
        assert_eq!(ais_dec.process_discriminator(&extreme, 24_000), []);

        let mut acars_dec = acars::AcarsDecoder::new(reg.get("acars").unwrap().clone());
        assert_eq!(acars_dec.process_audio(&extreme, 24_000), []);
        assert_eq!(acars_dec.process_audio(&extreme, 48_000), []);

        let mut cw_dec = cw::CwDecoder::new(reg.get("cw").unwrap().clone());
        let _ = cw_dec.process_audio(&extreme, 12_000);
        let _ = cw_dec.flush();
    }

    #[test]
    fn w25_ft8_ft4_llr_resample_and_grid_boundary_hardening() {
        // normalize_llrs handles extreme finite amplitudes without overflowing variance to Inf.
        let mut huge = [1e20f32; ft8_common::LDPC_N];
        for (i, v) in huge.iter_mut().enumerate() {
            if i % 2 == 0 {
                *v = -1e20;
            }
        }
        ft8_common::normalize_llrs(&mut huge);
        assert!(huge.iter().all(|v| v.is_finite()));
        let mean = huge.iter().map(|&v| f64::from(v)).sum::<f64>() / ft8_common::LDPC_N as f64;
        let var = huge
            .iter()
            .map(|&v| (f64::from(v) - mean).powi(2))
            .sum::<f64>()
            / ft8_common::LDPC_N as f64;
        assert!(
            (var - 24.0).abs() < 1e-2,
            "expected variance ~24.0, got {var}"
        );

        let mut max_llr = [f32::MAX; ft8_common::LDPC_N];
        for (i, v) in max_llr.iter_mut().enumerate() {
            if i % 2 == 0 {
                *v = -f32::MAX;
            }
        }
        ft8_common::normalize_llrs(&mut max_llr);
        assert!(max_llr.iter().all(|v| v.is_finite()));

        // resample_linear guards src_sr==0, OOM upsample, and ±f32::MAX subtraction overflow.
        assert_eq!(
            ft8_common::resample_linear(&[1.0, 2.0], 0, 12_000),
            [] as [f32; 0]
        );
        assert_eq!(
            ft8_common::resample_linear(&[0.0, 0.0], 1, u32::MAX),
            [] as [f32; 0]
        );
        let interp = ft8_common::resample_linear(&[f32::MAX, -f32::MAX], 12_000, 24_000);
        assert!(interp.iter().all(|v| v.is_finite()));

        // unpack_std_message igrid4 boundary: 32_399=RR99, 32_400=None (no AA00 wrap), 32_402=RRR.
        let with_igrid4 = |igrid4: u16| -> [u8; 10] {
            let mut p = ft8_common::pack_std_message_77("CQ", "EA1ABC", "AA00");
            p[7] = (p[7] & 0xE0) | ((igrid4 >> 10) & 0x1F) as u8;
            p[8] = ((igrid4 >> 2) & 0xFF) as u8;
            p[9] = ((igrid4 & 0x03) << 6) as u8 | (1 << 3);
            p
        };
        assert_eq!(
            ft8_common::unpack_std_message(&with_igrid4(32_399))
                .expect("RR99")
                .grid,
            "RR99"
        );
        assert!(ft8_common::unpack_std_message(&with_igrid4(32_400)).is_none());
        assert_eq!(
            ft8_common::unpack_std_message(&with_igrid4(32_402))
                .expect("RRR")
                .extra,
            "RRR"
        );
        assert_eq!(
            ft8_common::unpack_std_message(&with_igrid4(32_403))
                .expect("RR73")
                .extra,
            "RR73"
        );
        assert_eq!(
            ft8_common::unpack_std_message(&with_igrid4(32_404))
                .expect("73")
                .extra,
            "73"
        );

        // Sub-Nyquist sample rates (< 6000 Hz) return empty immediately without upsampling.
        let reg = DecoderRegistry;
        let mut ft8_dec = ft8::Ft8Decoder::new(reg.get("ft8").unwrap().clone());
        let mut ft4_dec = ft4::Ft4Decoder::new(reg.get("ft4").unwrap().clone());
        for sr in [0u32, 1, 4_000, 5_999] {
            assert_eq!(ft8_dec.decode_slot(&[0.5; 64], sr), []);
            assert_eq!(ft4_dec.decode_slot(&[0.5; 64], sr), []);
        }
    }

    #[test]
    fn w25_meteor_lrpt_and_vor_bounds_hardening() {
        let reg = DecoderRegistry;
        // Meteor-M2 LRPT stays Experimental until complete passes are compared with SatDump.
        assert_eq!(
            reg.get("meteor-lrpt").expect("meteor-lrpt").status,
            DecoderStatus::Experimental
        );
        assert_eq!(meteor_lrpt::rrc_taps(4.0, -0.1, 8), vec![1.0]);
        assert_eq!(meteor_lrpt::rrc_taps(4.0, 1.5, 8), vec![1.0]);

        // MsuMrDemux bounds partial buffer at max CCSDS Space Packet size (6 + 65_536).
        let mut demux = meteor_lrpt::MsuMrDemux::new();
        let mut hdr_data = [0u8; meteor_lrpt::MPDU_DATA_LEN];
        hdr_data[0] = 0x00;
        hdr_data[1] = 64; // APID 64
        hdr_data[4] = 0xFF;
        hdr_data[5] = 0xFF; // max data_len = 65_536
        let start = meteor_lrpt::CaduFrame {
            vcdu_version: 1,
            scid: 0x1A,
            vcid: 5,
            counter: 0,
            signaling: 0,
            mpdu_header_ptr: 0,
            mpdu_data: hdr_data,
            rs_stats: meteor_lrpt::RsFrameStats::default(),
        };
        assert_eq!(demux.push_cadu(&start), []);
        for c in 1..=80u32 {
            let cont = meteor_lrpt::CaduFrame {
                counter: c,
                mpdu_header_ptr: 0x7FF,
                mpdu_data: [0xAA; meteor_lrpt::MPDU_DATA_LEN],
                ..start.clone()
            };
            assert_eq!(demux.push_cadu(&cont), []);
        }
        // Recovery: valid Space Packet immediately following the dropped oversized stream.
        let pkt = meteor_lrpt::MsuMrPacket {
            apid: 70,
            seq_flags: 0b11,
            seq_count: 1,
            payload: vec![0x01, 0x02, 0x03, 0x04],
        };
        let encoded = pkt.encode();
        let mut good_data = [0xAA; meteor_lrpt::MPDU_DATA_LEN];
        good_data[..encoded.len()].copy_from_slice(&encoded);
        let good = meteor_lrpt::CaduFrame {
            counter: 81,
            mpdu_header_ptr: 0,
            mpdu_data: good_data,
            ..start
        };
        let recovered = demux.push_cadu(&good);
        assert_eq!(recovered, vec![pkt]);

        // OQPSK demodulator stays finite under alternating ±f32::MAX.
        let mut demod =
            meteor_lrpt::OqpskDemodulator::new(meteor_lrpt::OqpskDemodConfig::default());
        let extreme: Vec<f32> = (0..128)
            .map(|i| if i % 2 == 0 { f32::MAX } else { -f32::MAX })
            .collect();
        let mut syms = demod.push_iq(&extreme);
        syms.extend(demod.flush());
        assert!(syms.iter().all(|s| s.is_finite()));
        assert!(demod.lock_metric().is_finite() && (0.0..=1.0).contains(&demod.lock_metric()));

        // VorDecoder clamps huge finite window_sec cleanly.
        let mut vor_huge = vor::VorDecoder::with_window_sec(reg.get("vor").unwrap().clone(), 1e30);
        assert_eq!(vor_huge.process_baseband(&vec![0.0f32; 48_000], 48_000), []);
    }
}
