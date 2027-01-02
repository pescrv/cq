//! Thin-Stream packet framing and bandwidth budgeting (80–300 KB/s LAN/Tailscale).

use serde::{Deserialize, Serialize};

use crate::frames::{SFFT_HEADER_LEN, SMTR_PACKET_LEN};
use crate::{BinaryFrameHeader, BinaryFrameTag, ProtocolError, FRAME_HEADER_LEN};

/// Lower bound of the Thin-Stream target budget (80 KB/s).
pub const THIN_STREAM_MIN_BYTES_PER_SEC: u32 = 80 * 1024;
/// Default balanced Thin-Stream budget (150 KB/s).
pub const THIN_STREAM_DEFAULT_BYTES_PER_SEC: u32 = 150 * 1024;
/// Upper bound of the Thin-Stream target budget (300 KB/s).
pub const THIN_STREAM_MAX_BYTES_PER_SEC: u32 = 300 * 1024;

/// Audio encoding carried inside Thin-Stream packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThinStreamAudioCodec {
    #[default]
    Opus,
    Pcm16,
}

/// Remote Thin-Stream bandwidth profile (compute where the antenna is).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThinStreamConfig {
    pub fft_fps: u8,
    pub fft_bins: u16,
    pub audio_bitrate_kbps: u16,
    pub allow_raw_iq_on_lan: bool,
}

impl Default for ThinStreamConfig {
    fn default() -> Self {
        Self {
            fft_fps: 20,
            fft_bins: 1024,
            audio_bitrate_kbps: 32,
            allow_raw_iq_on_lan: false,
        }
    }
}

impl ThinStreamConfig {
    /// Estimated steady-state bytes/sec including FFT (`SFFT`), audio, and meter (`SMTR` at 20 Hz).
    pub fn estimated_bytes_per_sec(&self) -> u32 {
        let fft_frame_bytes =
            (SFFT_HEADER_LEN as u32).saturating_add(u32::from(self.fft_bins).saturating_mul(4));
        let fft_bps = u32::from(self.fft_fps).saturating_mul(fft_frame_bytes);
        let audio_bps = (u32::from(self.audio_bitrate_kbps).saturating_mul(1000)) / 8;
        let meter_bps = 20u32.saturating_mul(SMTR_PACKET_LEN as u32);
        fft_bps.saturating_add(audio_bps).saturating_add(meter_bps)
    }

    /// Estimated steady-state wire bytes/sec using quantized `u8` `SFFT` bins, including the
    /// 16-byte `BinaryFrameHeader` envelope on both `SFFT` and `SMTR`.
    pub fn estimated_bytes_per_sec_u8(&self) -> u32 {
        let sfft_wire = (FRAME_HEADER_LEN as u32)
            .saturating_add(SFFT_HEADER_LEN as u32)
            .saturating_add(u32::from(self.fft_bins));
        let smtr_wire = (FRAME_HEADER_LEN as u32).saturating_add(SMTR_PACKET_LEN as u32);
        let spectrum_bps =
            u32::from(self.fft_fps).saturating_mul(sfft_wire.saturating_add(smtr_wire));
        let audio_bps = (u32::from(self.audio_bitrate_kbps).saturating_mul(1000)) / 8;
        spectrum_bps.saturating_add(audio_bps)
    }

    /// Returns true if the estimated throughput does not exceed
    /// `THIN_STREAM_MAX_BYTES_PER_SEC` (300 KB/s, upper bound only).
    pub fn is_within_budget(&self) -> bool {
        let bps = self.estimated_bytes_per_sec();
        bps <= THIN_STREAM_MAX_BYTES_PER_SEC
    }

    /// Select a conservative Thin-Stream profile that fits inside `budget_bytes_per_sec`.
    pub fn for_budget(budget_bytes_per_sec: u32) -> Self {
        let clamped = budget_bytes_per_sec
            .clamp(THIN_STREAM_MIN_BYTES_PER_SEC, THIN_STREAM_MAX_BYTES_PER_SEC);
        if clamped < 120 * 1024 {
            Self {
                fft_fps: 15,
                fft_bins: 1024,
                audio_bitrate_kbps: 24,
                allow_raw_iq_on_lan: false,
            }
        } else if clamped < 220 * 1024 {
            Self::default()
        } else {
            Self {
                fft_fps: 30,
                fft_bins: 1536,
                audio_bitrate_kbps: 64,
                allow_raw_iq_on_lan: false,
            }
        }
    }
}

/// Bandwidth accounting snapshot for a Thin-Stream link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThinStreamBudget {
    pub limit_bytes_per_sec: u32,
    pub used_bytes_per_sec: u32,
    pub dropped_frames: u64,
}

impl ThinStreamBudget {
    pub const fn new(limit_bytes_per_sec: u32) -> Self {
        Self {
            limit_bytes_per_sec,
            used_bytes_per_sec: 0,
            dropped_frames: 0,
        }
    }

    /// Check whether a packet of `frame_len` bytes fits within the remaining budget.
    pub fn try_consume(&mut self, frame_len: u32) -> bool {
        if let Some(next) = self.used_bytes_per_sec.checked_add(frame_len) {
            if next <= self.limit_bytes_per_sec {
                self.used_bytes_per_sec = next;
                return true;
            }
        }
        self.dropped_frames = self.dropped_frames.saturating_add(1);
        false
    }

    pub fn reset_window(&mut self) {
        self.used_bytes_per_sec = 0;
    }

    pub fn remaining_bytes(&self) -> u32 {
        self.limit_bytes_per_sec
            .saturating_sub(self.used_bytes_per_sec)
    }
}

/// Framed Thin-Stream packet using the 16-byte `BinaryFrameHeader` envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThinStreamPacket {
    pub header: BinaryFrameHeader,
    pub payload: Vec<u8>,
}

impl ThinStreamPacket {
    pub fn new(
        tag: BinaryFrameTag,
        sequence: u32,
        payload: Vec<u8>,
    ) -> Result<Self, ProtocolError> {
        let len = u32::try_from(payload.len()).map_err(|_| ProtocolError::InvalidField {
            tag: "THIN",
            field: "payload_len",
        })?;
        Ok(Self {
            header: BinaryFrameHeader::new(tag, sequence, len),
            payload,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        self.header.frame(&self.payload)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let (header, payload) = BinaryFrameHeader::unframe(bytes)?;
        Ok(Self {
            header,
            payload: payload.to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_thin_stream_config_fits_in_budget() {
        let cfg = ThinStreamConfig::default();
        let bps = cfg.estimated_bytes_per_sec();
        assert!(
            (THIN_STREAM_MIN_BYTES_PER_SEC..=THIN_STREAM_MAX_BYTES_PER_SEC).contains(&bps),
            "default profile {bps} B/s should fall in 80-300 KB/s"
        );
        assert!(cfg.is_within_budget());
        assert!(!cfg.allow_raw_iq_on_lan);
    }

    #[test]
    fn thin_stream_for_budget_scales_gracefully() {
        let low = ThinStreamConfig::for_budget(80 * 1024);
        let high = ThinStreamConfig::for_budget(300 * 1024);
        assert!(low.estimated_bytes_per_sec() <= high.estimated_bytes_per_sec());
        assert!(low.is_within_budget());
        assert!(high.is_within_budget());
    }

    #[test]
    fn budget_tracks_drops_and_resets() {
        let mut budget = ThinStreamBudget::new(1000);
        assert!(budget.try_consume(600));
        assert!(!budget.try_consume(500));
        assert_eq!(budget.dropped_frames, 1);
        assert_eq!(budget.remaining_bytes(), 400);
        budget.reset_window();
        assert_eq!(budget.remaining_bytes(), 1000);
    }

    #[test]
    fn thin_stream_is_within_budget_checks_upper_bound_only() {
        let minimal = ThinStreamConfig {
            fft_fps: 1,
            fft_bins: 64,
            audio_bitrate_kbps: 0,
            allow_raw_iq_on_lan: false,
        };
        assert!(minimal.estimated_bytes_per_sec() < THIN_STREAM_MIN_BYTES_PER_SEC);
        assert!(minimal.is_within_budget());

        let excessive = ThinStreamConfig {
            fft_fps: 60,
            fft_bins: 4096,
            audio_bitrate_kbps: 128,
            allow_raw_iq_on_lan: false,
        };
        assert!(excessive.estimated_bytes_per_sec() > THIN_STREAM_MAX_BYTES_PER_SEC);
        assert!(!excessive.is_within_budget());
    }

    #[test]
    fn thin_stream_packet_round_trip() {
        let pkt = ThinStreamPacket::new(BinaryFrameTag::Fft, 12, vec![1, 2, 3, 4]).unwrap();
        let wire = pkt.encode();
        let decoded = ThinStreamPacket::decode(&wire).unwrap();
        assert_eq!(decoded, pkt);
    }

    #[test]
    fn thin_stream_packet_handles_truncation_bad_tags_versions_and_wraparound() {
        use crate::FRAME_HEADER_LEN;

        // Zero-length payload across all tags round-trips cleanly.
        for tag in [
            BinaryFrameTag::Fft,
            BinaryFrameTag::Audio,
            BinaryFrameTag::Meter,
            BinaryFrameTag::Constellation,
            BinaryFrameTag::SatelliteImage,
        ] {
            let pkt = ThinStreamPacket::new(tag, 0, Vec::new()).expect("empty payload packet");
            let wire = pkt.encode();
            assert_eq!(wire.len(), FRAME_HEADER_LEN);
            assert_eq!(ThinStreamPacket::decode(&wire).expect("decode empty"), pkt);
        }

        // Sequence wraparound: u32::MAX -> 0 preserves exact sequence values.
        let seq_max = u32::MAX;
        let seq_next = seq_max.wrapping_add(1);
        assert_eq!(seq_next, 0);
        let p_max = ThinStreamPacket::new(BinaryFrameTag::Audio, seq_max, vec![0xAA]).unwrap();
        let p_zero = ThinStreamPacket::new(BinaryFrameTag::Audio, seq_next, vec![0xBB]).unwrap();
        assert_eq!(
            ThinStreamPacket::decode(&p_max.encode())
                .unwrap()
                .header
                .sequence,
            u32::MAX
        );
        assert_eq!(
            ThinStreamPacket::decode(&p_zero.encode())
                .unwrap()
                .header
                .sequence,
            0
        );

        // Truncated envelopes at every length 0..FRAME_HEADER_LEN.
        let valid_wire = p_max.encode();
        for len in 0..FRAME_HEADER_LEN {
            assert_eq!(
                ThinStreamPacket::decode(&valid_wire[..len]),
                Err(ProtocolError::TooShort {
                    expected: FRAME_HEADER_LEN,
                    actual: len,
                })
            );
        }

        // Truncated payload and extra trailing byte fail length check.
        assert_eq!(
            ThinStreamPacket::decode(&valid_wire[..FRAME_HEADER_LEN]),
            Err(ProtocolError::LengthMismatch {
                declared: 1,
                actual: 0,
            })
        );
        let mut with_extra = valid_wire.clone();
        with_extra.push(0xCC);
        assert_eq!(
            ThinStreamPacket::decode(&with_extra),
            Err(ProtocolError::LengthMismatch {
                declared: 1,
                actual: 2,
            })
        );

        // Declared u32::MAX payload on header-only buffer fails without allocation.
        let mut huge_len = [0u8; FRAME_HEADER_LEN];
        huge_len[0..4].copy_from_slice(b"SFFT");
        huge_len[4..6].copy_from_slice(&BinaryFrameHeader::CURRENT_VERSION.to_le_bytes());
        huge_len[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            ThinStreamPacket::decode(&huge_len),
            Err(ProtocolError::LengthMismatch {
                declared: u32::MAX as usize,
                actual: 0,
            })
        );

        // Invalid tags (unknown, lowercase, zero bytes).
        for bad_tag in [*b"NOPE", *b"sfft", *b"\0\0\0\0", *b"\xff\xff\xff\xff"] {
            let mut bad = [0u8; FRAME_HEADER_LEN];
            bad[0..4].copy_from_slice(&bad_tag);
            assert_eq!(
                ThinStreamPacket::decode(&bad),
                Err(ProtocolError::UnknownTag(bad_tag))
            );
        }

        // Non-CURRENT_VERSION values decode cleanly without panic and preserve the version field.
        for version in [0u16, 2u16, u16::MAX] {
            let mut wire = [0u8; FRAME_HEADER_LEN];
            wire[0..4].copy_from_slice(b"SMTR");
            wire[4..6].copy_from_slice(&version.to_le_bytes());
            wire[6..8].copy_from_slice(&0x8001u16.to_le_bytes());
            wire[8..12].copy_from_slice(&7u32.to_le_bytes());
            wire[12..16].copy_from_slice(&0u32.to_le_bytes());
            let decoded = ThinStreamPacket::decode(&wire).expect("decode header version");
            assert_eq!(decoded.header.version, version);
            assert_eq!(decoded.header.flags, 0x8001);
            assert_eq!(decoded.header.sequence, 7);
            assert_eq!(decoded.payload, [] as [u8; 0]);
        }
    }

    #[test]
    fn budget_boundary_and_overflow_accounting() {
        // Exact boundary consumption and zero-byte packet handling.
        let mut exact = ThinStreamBudget::new(100);
        assert!(exact.try_consume(0));
        assert!(exact.try_consume(40));
        assert_eq!(exact.remaining_bytes(), 60);
        assert!(exact.try_consume(60));
        assert_eq!(exact.remaining_bytes(), 0);
        assert!(exact.try_consume(0));
        assert!(!exact.try_consume(1));
        assert_eq!(exact.dropped_frames, 1);
        assert_eq!(exact.used_bytes_per_sec, 100);

        // Zero-budget window permits only zero-byte packets.
        let mut zero = ThinStreamBudget::new(0);
        assert!(zero.try_consume(0));
        assert!(!zero.try_consume(1));
        assert_eq!(zero.dropped_frames, 1);
        assert_eq!(zero.remaining_bytes(), 0);

        // u32::MAX budget must reject further non-zero packets without overflow/wraparound.
        let mut max_budget = ThinStreamBudget::new(u32::MAX);
        assert!(max_budget.try_consume(u32::MAX));
        assert_eq!(max_budget.remaining_bytes(), 0);
        assert!(!max_budget.try_consume(1));
        assert!(!max_budget.try_consume(u32::MAX));
        assert_eq!(max_budget.used_bytes_per_sec, u32::MAX);
        assert_eq!(max_budget.dropped_frames, 2);

        // Resetting clears usage while preserving cumulative dropped frame counter.
        max_budget.reset_window();
        assert_eq!(max_budget.remaining_bytes(), u32::MAX);
        assert_eq!(max_budget.dropped_frames, 2);

        // dropped_frames saturates at u64::MAX.
        max_budget.dropped_frames = u64::MAX;
        assert!(max_budget.try_consume(u32::MAX - 5));
        assert!(!max_budget.try_consume(6));
        assert_eq!(max_budget.dropped_frames, u64::MAX);
    }

    #[test]
    fn thin_stream_for_budget_clamps_and_selects_expected_tiers() {
        let low_clamp = ThinStreamConfig::for_budget(0);
        let low_edge = ThinStreamConfig::for_budget(120 * 1024 - 1);
        assert_eq!(low_clamp, low_edge);
        assert!(low_clamp.is_within_budget());

        let mid_start = ThinStreamConfig::for_budget(120 * 1024);
        let mid_edge = ThinStreamConfig::for_budget(220 * 1024 - 1);
        assert_eq!(mid_start, ThinStreamConfig::default());
        assert_eq!(mid_edge, ThinStreamConfig::default());

        let high_start = ThinStreamConfig::for_budget(220 * 1024);
        let high_clamp = ThinStreamConfig::for_budget(u32::MAX);
        assert_eq!(high_start, high_clamp);
        assert!(high_clamp.is_within_budget());

        // Maximum possible config fields must not overflow estimated_bytes_per_sec.
        let extreme = ThinStreamConfig {
            fft_fps: u8::MAX,
            fft_bins: u16::MAX,
            audio_bitrate_kbps: u16::MAX,
            allow_raw_iq_on_lan: true,
        };
        assert!(!extreme.is_within_budget());
        assert!(extreme.estimated_bytes_per_sec() > THIN_STREAM_MAX_BYTES_PER_SEC);
    }

    #[test]
    fn estimated_bytes_per_sec_u8_reduces_spectrum_and_scales_linearly() {
        let cfg30 = ThinStreamConfig {
            fft_fps: 30,
            fft_bins: 1024,
            audio_bitrate_kbps: 0,
            allow_raw_iq_on_lan: false,
        };
        let f32_bps = cfg30.estimated_bytes_per_sec();
        let u8_bps = cfg30.estimated_bytes_per_sec_u8();
        // 30 * ((16 + 32 + 1024) + (16 + 20)) = 30 * 1108 = 33_240
        assert_eq!(u8_bps, 33_240);
        assert!(u8_bps * 3 < f32_bps);

        let cfg60 = ThinStreamConfig {
            fft_fps: 60,
            ..cfg30.clone()
        };
        assert_eq!(cfg60.estimated_bytes_per_sec_u8(), u8_bps * 2);

        let cfg_double_bins = ThinStreamConfig {
            fft_bins: 2048,
            ..cfg30
        };
        assert_eq!(
            cfg_double_bins.estimated_bytes_per_sec_u8(),
            u8_bps + 30 * 1024
        );
    }
}
