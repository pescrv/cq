//! Clean-room DMR Tier II (ETSI TS 102 361-1) decoder scaffold.
//!
//! Provides honest **scaffolded** primitives (`DecoderStatus::Scaffolded`):
//! - 4800 baud 4FSK symbol rate constants & dibit slicer (`+3/+1/-1/-3`).
//! - Canonical 48-bit BS/MS voice and data sync word correlator.
//! - Does **not** claim AMBE+2 voice decoding or full Layer 2/3 BPTC/Golay/QR FEC.

use crate::{DecodedEvent, DecoderSpec, StreamingDecoder};

/// DMR symbol rate (4800 symbols/sec, 9600 bps raw).
pub const SYMBOL_RATE_HZ: f64 = 4_800.0;
/// Length of a DMR sync pattern in bits (24 dibits = 48 bits).
pub const SYNC_BITS: usize = 48;

/// ETSI TS 102 361-1 Table 9.2 sync patterns (48-bit MSB-first).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DmrSyncKind {
    BsData,
    BsVoice,
    MsData,
    MsVoice,
}

impl DmrSyncKind {
    pub const ALL: [(Self, u64); 4] = [
        (Self::BsData, 0xDFF5_7D75_DF5D),
        (Self::BsVoice, 0x755F_D7DF_75F7),
        (Self::MsData, 0xD5D7_F77F_D757),
        (Self::MsVoice, 0x7F7D_5DD5_7DFD),
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BsData => "bs_data",
            Self::BsVoice => "bs_voice",
            Self::MsData => "ms_data",
            Self::MsVoice => "ms_voice",
        }
    }
}

/// Slices a normalized 4FSK discriminator sample into a 2-bit Gray-coded dibit.
#[inline]
pub fn slice_dibit(sample: f32) -> u8 {
    if sample >= 0.5 {
        0b01 // +3 deviation
    } else if sample >= 0.0 {
        0b00 // +1 deviation
    } else if sample >= -0.5 {
        0b10 // -1 deviation
    } else {
        0b11 // -3 deviation
    }
}

/// Matches a 48-bit word against ETSI DMR Tier II sync patterns within `max_dist`.
pub fn match_sync(word48: u64, max_dist: u32) -> Option<(DmrSyncKind, u32)> {
    let masked = word48 & 0xFFFF_FFFF_FFFF;
    let mut best: Option<(DmrSyncKind, u32)> = None;
    for &(kind, pat) in &DmrSyncKind::ALL {
        let dist = (masked ^ pat).count_ones();
        if dist <= max_dist && best.is_none_or(|(_, d)| dist < d) {
            best = Some((kind, dist));
        }
    }
    best
}

/// Scaffolded DMR Tier II streaming decoder (sync-word detector only).
pub struct DmrDecoder {
    spec: DecoderSpec,
    symbol_acc: f64,
    shift: u64,
    seen_bits: usize,
    elapsed_sec: f64,
}

impl DmrDecoder {
    pub fn new(spec: DecoderSpec) -> Self {
        Self {
            spec,
            symbol_acc: 0.0,
            shift: 0,
            seen_bits: 0,
            elapsed_sec: 0.0,
        }
    }
}

impl StreamingDecoder for DmrDecoder {
    fn spec(&self) -> &DecoderSpec {
        &self.spec
    }

    fn push_audio_or_iq(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<DecodedEvent> {
        if samples.is_empty() || sample_rate_hz < 9_600 {
            return Vec::new();
        }
        let sps = f64::from(sample_rate_hz) / SYMBOL_RATE_HZ;
        let ts = self.elapsed_sec;
        self.elapsed_sec += samples.len() as f64 / f64::from(sample_rate_hz);

        let mut events = Vec::new();
        let mut idx = self.symbol_acc;
        while (idx as usize) < samples.len() {
            let dibit = slice_dibit(samples[idx as usize]);
            self.shift = ((self.shift << 2) | u64::from(dibit)) & 0xFFFF_FFFF_FFFF;
            self.seen_bits += 2;
            if self.seen_bits >= SYNC_BITS {
                if let Some((kind, dist)) = match_sync(self.shift, 2) {
                    events.push(DecodedEvent {
                        decoder_id: self.spec.id.to_string(),
                        timestamp_utc: format!("{ts:.3}s"),
                        freq_hz: self.spec.default_freq_r1_hz,
                        snr_db_x10: None,
                        payload: serde_json::json!({
                            "status": "scaffolded",
                            "sync_kind": kind.as_str(),
                            "hamming_distance": dist,
                        }),
                    });
                    self.seen_bits = 0;
                }
            }
            idx += sps;
        }
        self.symbol_acc = idx - samples.len() as f64;
        events
    }

    fn reset(&mut self) {
        self.symbol_acc = 0.0;
        self.shift = 0;
        self.seen_bits = 0;
        self.elapsed_sec = 0.0;
    }
}
