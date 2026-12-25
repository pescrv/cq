//! Thin-Stream packet framing and bandwidth budgeting (80–300 KB/s LAN/Tailscale).

use serde::{Deserialize, Serialize};

use crate::frames::{SFFT_HEADER_LEN, SMTR_PACKET_LEN};
use crate::{BinaryFrameHeader, BinaryFrameTag, ProtocolError};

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
        let fft_frame_bytes = SFFT_HEADER_LEN as u32 + u32::from(self.fft_bins) * 4;
        let fft_bps = u32::from(self.fft_fps).saturating_mul(fft_frame_bytes);
        let audio_bps = (u32::from(self.audio_bitrate_kbps).saturating_mul(1000)) / 8;
        let meter_bps = 20 * SMTR_PACKET_LEN as u32;
        fft_bps.saturating_add(audio_bps).saturating_add(meter_bps)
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
        if self.used_bytes_per_sec.saturating_add(frame_len) <= self.limit_bytes_per_sec {
            self.used_bytes_per_sec += frame_len;
            true
        } else {
            self.dropped_frames = self.dropped_frames.saturating_add(1);
            false
        }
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
}
