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
    fn push_audio_or_iq(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<DecodedEvent>;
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
}
