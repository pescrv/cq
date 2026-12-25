//! Declarative decoder registry and traits for streaming and UTC-windowed protocols.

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
    Planned,
    Experimental,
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

/// Trait implemented by continuous streaming decoders (ADS-B, APRS, AIS, CW, DMR, etc.).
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
        status: DecoderStatus::Planned,
    },
    DecoderSpec {
        id: "ais",
        display_name: "AIS (Maritime VHF)",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 161_975_000,
        default_freq_r2_hz: 161_975_000,
        bandwidth_hz: 25_000,
        status: DecoderStatus::Planned,
    },
    DecoderSpec {
        id: "aprs",
        display_name: "APRS (AX.25 1200 AFSK)",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 144_800_000,
        default_freq_r2_hz: 144_390_000,
        bandwidth_hz: 12_500,
        status: DecoderStatus::Planned,
    },
    DecoderSpec {
        id: "acars",
        display_name: "ACARS (VHF AM)",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 131_725_000,
        default_freq_r2_hz: 131_550_000,
        bandwidth_hz: 12_500,
        status: DecoderStatus::Planned,
    },
    DecoderSpec {
        id: "cw",
        display_name: "CW Skimmer",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 7_020_000,
        default_freq_r2_hz: 7_020_000,
        bandwidth_hz: 2_400,
        status: DecoderStatus::Planned,
    },
    DecoderSpec {
        id: "dmr",
        display_name: "DMR (Tier II)",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 438_800_000,
        default_freq_r2_hz: 444_000_000,
        bandwidth_hz: 12_500,
        status: DecoderStatus::Planned,
    },
    DecoderSpec {
        id: "ft8",
        display_name: "FT8 (40m)",
        kind: DecoderKind::UtcWindowed,
        default_freq_r1_hz: 7_074_000,
        default_freq_r2_hz: 7_074_000,
        bandwidth_hz: 3_000,
        status: DecoderStatus::Planned,
    },
    DecoderSpec {
        id: "ft4",
        display_name: "FT4 (40m)",
        kind: DecoderKind::UtcWindowed,
        default_freq_r1_hz: 7_047_500,
        default_freq_r2_hz: 7_047_500,
        bandwidth_hz: 3_000,
        status: DecoderStatus::Planned,
    },
    DecoderSpec {
        id: "lora",
        display_name: "LoRa CSS (ISM)",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 868_100_000,
        default_freq_r2_hz: 906_875_000,
        bandwidth_hz: 125_000,
        status: DecoderStatus::Planned,
    },
    DecoderSpec {
        id: "pocsag",
        display_name: "POCSAG Pager",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 169_650_000,
        default_freq_r2_hz: 152_480_000,
        bandwidth_hz: 12_500,
        status: DecoderStatus::Planned,
    },
    DecoderSpec {
        id: "vor",
        display_name: "VHF Omnidirectional Range (VOR)",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 112_000_000,
        default_freq_r2_hz: 112_000_000,
        bandwidth_hz: 25_000,
        status: DecoderStatus::Planned,
    },
    DecoderSpec {
        id: "noaa-apt",
        display_name: "NOAA APT",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 137_620_000,
        default_freq_r2_hz: 137_620_000,
        bandwidth_hz: 40_000,
        status: DecoderStatus::Planned,
    },
    DecoderSpec {
        id: "meteor-lrpt",
        display_name: "Meteor-M2 LRPT",
        kind: DecoderKind::Streaming,
        default_freq_r1_hz: 137_900_000,
        default_freq_r2_hz: 137_900_000,
        bandwidth_hz: 120_000,
        status: DecoderStatus::Planned,
    },
];

/// Read-only registry of all canonical CQ clean-room decoder specifications.
#[derive(Debug, Default)]
pub struct DecoderRegistry;

impl DecoderRegistry {
    pub fn all(&self) -> &'static [DecoderSpec] {
        CANONICAL_DECODERS
    }

    pub fn get(&self, id: &str) -> Option<&'static DecoderSpec> {
        CANONICAL_DECODERS.iter().find(|d| d.id == id)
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

        let aprs = reg.get("aprs").expect("aprs");
        assert_eq!(aprs.default_freq_hz(ItuRegion::ItuR1Es), 144_800_000);
        assert_eq!(aprs.default_freq_hz(ItuRegion::ItuR2Us), 144_390_000);

        let ft8 = reg.get("ft8").expect("ft8");
        assert_eq!(ft8.default_freq_hz(ItuRegion::ItuR1Es), 7_074_000);
        assert_eq!(ft8.kind, DecoderKind::UtcWindowed);

        let meteor = reg.get("meteor-lrpt").expect("meteor-lrpt");
        assert_eq!(meteor.default_freq_hz(ItuRegion::ItuR1Es), 137_900_000);
    }
}
