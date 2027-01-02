//! Shared wire protocol, hardware lease types, Thin-Stream framing, `rigctl`, Bridge RPC,
//! and curated MCP schemas for CQ.
//!
//! Licensed under `MIT OR Apache-2.0` to encourage ecosystem integrations.

pub mod frames;
pub mod mcp;
pub mod rigctl;
pub mod rpc;
pub mod thin_stream;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use frames::{
    IqPoint, SaudFrame, SconFrame, SfftFrame, SimgFrame, SmtrFrame, WireFrame, SAUD_HEADER_LEN,
    SCON_HEADER_LEN, SFFT_BIN_COUNT_MASK, SFFT_FLAG_U8, SFFT_HEADER_LEN, SIMG_HEADER_LEN,
    SMTR_PACKET_LEN,
};
pub use mcp::{
    curated_mcp_resources, curated_mcp_tools, enforce_response_budget, BudgetedJson, JobId,
    JobState, JobStatus, McpResourceDefinition, McpSafetyMode, McpToolDefinition,
    MCP_RESPONSE_BUDGET_BYTES, UI_PANEL_MIME, UI_PANEL_URI,
};
pub use rigctl::{
    parse_rigctl_command, RigctlCommand, RigctlParseError, RigctlResponse, DEFAULT_RIGCTL_PORT,
};
pub use rpc::{
    AprsIgateConfigureParams, AprsIgateStatus, AudioConfigureParams, BridgePingResult,
    BridgeRemoteState, BridgeRpcCall, BridgeRpcEvent, BridgeRpcRequest, BridgeRpcResponse,
    DecoderActivateParams, DecoderFrameEvent, DecoderSetEnabledParams, DecoderStatus,
    DecodersListResult, FftSetRangeParams, FftWindow, FrontendConfigureParams,
    HardwareControlOption, HardwareControlSchema, HardwareSourceSchema, HistoryKind,
    HistoryQueryParams, RadioSetBandwidthParams, RadioSetDeemphasisParams, RadioSetDspParams,
    RadioSetModeParams, RadioSetSquelchParams, RadioState, RecorderControlParams, RecorderState,
    ReplayConfigureParams, ReplayDumpLastParams, ReplayDumpResult, ReplayState,
    RigctlSetEnabledParams, RigctlState, SatellitePassesParams, SfftEncoding, SigmfAnnotation,
    SigmfLoadParams, SigmfState, SourceQueryParams, SourceSelectParams, SourceSetParams,
    SweepStartParams, TunerSetFrequencyParams, TxBackend, TxConfigureParams, TxModMode,
    TxSendCwParams, TxSetArmedParams, TxSetPttParams, TxState, VfoCreateParams, VfoRemoveParams,
    VfoSelectParams, VfoSetBandwidthParams, VfoSetOffsetParams, VfoSummary, WindowWatchParams,
};
pub use thin_stream::{
    ThinStreamAudioCodec, ThinStreamBudget, ThinStreamConfig, ThinStreamPacket,
    THIN_STREAM_DEFAULT_BYTES_PER_SEC, THIN_STREAM_MAX_BYTES_PER_SEC,
    THIN_STREAM_MIN_BYTES_PER_SEC,
};

/// Length in bytes of the fixed binary frame header.
pub const FRAME_HEADER_LEN: usize = 16;

/// Errors returned while decoding binary frames.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProtocolError {
    #[error("frame too short: expected at least {expected} bytes, got {actual}")]
    TooShort { expected: usize, actual: usize },
    #[error("unknown frame tag: {0:?}")]
    UnknownTag([u8; 4]),
    #[error("payload length mismatch: header declares {declared} bytes, buffer has {actual}")]
    LengthMismatch { declared: usize, actual: usize },
    #[error("empty payload for frame tag {0}")]
    EmptyPayload(&'static str),
    #[error("invalid field `{field}` in frame tag {tag}")]
    InvalidField {
        tag: &'static str,
        field: &'static str,
    },
}

/// Four-byte magic tags shared across `CQ Sentinel` and `CQ Studio`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BinaryFrameTag {
    /// Spectrum FFT line (`SFFT`).
    Fft,
    /// Demodulated audio PCM/Opus packet (`SAUD`).
    Audio,
    /// Signal meter / SNR / squelch telemetry (`SMTR`).
    Meter,
    /// Constellation / symbol scatter points (`SCON`).
    Constellation,
    /// Progressive weather-satellite imagery row/tile (`SIMG`).
    SatelliteImage,
}

impl BinaryFrameTag {
    pub const fn as_bytes(self) -> [u8; 4] {
        match self {
            Self::Fft => *b"SFFT",
            Self::Audio => *b"SAUD",
            Self::Meter => *b"SMTR",
            Self::Constellation => *b"SCON",
            Self::SatelliteImage => *b"SIMG",
        }
    }

    pub fn from_bytes(bytes: [u8; 4]) -> Result<Self, ProtocolError> {
        match &bytes {
            b"SFFT" => Ok(Self::Fft),
            b"SAUD" => Ok(Self::Audio),
            b"SMTR" => Ok(Self::Meter),
            b"SCON" => Ok(Self::Constellation),
            b"SIMG" => Ok(Self::SatelliteImage),
            other => Err(ProtocolError::UnknownTag(*other)),
        }
    }
}

/// Fixed 16-byte header prefixing binary WebSocket / Thin-Stream frames.
///
/// Layout (little-endian): `[tag: 4B][version: u16][flags: u16][sequence: u32][payload_len: u32]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BinaryFrameHeader {
    pub tag: BinaryFrameTag,
    pub version: u16,
    pub flags: u16,
    pub sequence: u32,
    pub payload_len: u32,
}

impl BinaryFrameHeader {
    pub const CURRENT_VERSION: u16 = 1;

    pub fn new(tag: BinaryFrameTag, sequence: u32, payload_len: u32) -> Self {
        Self {
            tag,
            version: Self::CURRENT_VERSION,
            flags: 0,
            sequence,
            payload_len,
        }
    }

    pub fn encode(self) -> [u8; FRAME_HEADER_LEN] {
        let mut buf = [0u8; FRAME_HEADER_LEN];
        buf[0..4].copy_from_slice(&self.tag.as_bytes());
        buf[4..6].copy_from_slice(&self.version.to_le_bytes());
        buf[6..8].copy_from_slice(&self.flags.to_le_bytes());
        buf[8..12].copy_from_slice(&self.sequence.to_le_bytes());
        buf[12..16].copy_from_slice(&self.payload_len.to_le_bytes());
        buf
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < FRAME_HEADER_LEN {
            return Err(ProtocolError::TooShort {
                expected: FRAME_HEADER_LEN,
                actual: bytes.len(),
            });
        }
        let tag = BinaryFrameTag::from_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])?;
        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        let flags = u16::from_le_bytes([bytes[6], bytes[7]]);
        let sequence = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        let payload_len = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
        Ok(Self {
            tag,
            version,
            flags,
            sequence,
            payload_len,
        })
    }

    /// Encode header followed by payload into a single contiguous buffer.
    pub fn frame(self, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(FRAME_HEADER_LEN.saturating_add(payload.len()));
        out.extend_from_slice(&self.encode());
        out.extend_from_slice(payload);
        out
    }

    /// Decode a full frame buffer and validate declared payload length.
    pub fn unframe(bytes: &[u8]) -> Result<(Self, &[u8]), ProtocolError> {
        let header = Self::decode(bytes)?;
        let payload = &bytes[FRAME_HEADER_LEN..];
        let declared = header.payload_len as usize;
        if payload.len() != declared {
            return Err(ProtocolError::LengthMismatch {
                declared,
                actual: payload.len(),
            });
        }
        Ok((header, payload))
    }
}

/// Assignment role for multi-dongle deployments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceRole {
    /// Dedicated to autonomous `watch` and satellite passes.
    Sentinel,
    /// Reserved for interactive `CQ Studio` tuning.
    Interactive,
    /// Available to any consumer via `DeviceArbiter` priority rules.
    Shared,
}

/// Metadata describing an SDR receiver/transceiver backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: String,
    pub label: String,
    pub driver: String,
    pub min_freq_hz: u64,
    pub max_freq_hz: u64,
    pub max_sample_rate_hz: u32,
    pub role: DeviceRole,
    pub can_tx: bool,
}

/// Strict preemption priority hierarchy for `HardwareLease`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeasePriority {
    IdleScan = 0,
    Mcp = 1,
    Ui = 2,
    SatPass = 3,
    Tx = 4,
}

/// Mandatory regional ITU allocation profile for TX safety interlocks and bandplans.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ItuRegion {
    ItuR1Es,
    ItuR2Us,
    ItuR3Jp,
}

/// Supported analog/raw demodulation modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DemodMode {
    Wfm,
    Nfm,
    Am,
    Sam,
    Usb,
    Lsb,
    Cw,
    Raw,
}

/// Status outcome for an individual `cq-sentinel doctor` check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Pass,
    Warn,
    Fail,
    Info,
}

/// Single diagnostic check returned by `cq-sentinel doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub id: String,
    pub status: CheckStatus,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
}

/// Structured report emitted by `cq-sentinel doctor --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorReport {
    pub version: String,
    pub os: String,
    pub arch: String,
    pub healthy: bool,
    pub checks: Vec<DoctorCheck>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_frame_round_trip() {
        let payload = [1u8, 2, 3, 4, 5];
        let header = BinaryFrameHeader::new(BinaryFrameTag::Fft, 42, payload.len() as u32);
        let wire = header.frame(&payload);
        let (decoded, body) = BinaryFrameHeader::unframe(&wire).expect("valid frame");
        assert_eq!(decoded, header);
        assert_eq!(body, payload);
    }

    #[test]
    fn binary_frame_rejects_bad_tag_and_short_buffer() {
        assert_eq!(
            BinaryFrameHeader::decode(&[0u8; 4]),
            Err(ProtocolError::TooShort {
                expected: FRAME_HEADER_LEN,
                actual: 4,
            })
        );
        let mut bad = [0u8; FRAME_HEADER_LEN];
        bad[0..4].copy_from_slice(b"NOPE");
        assert_eq!(
            BinaryFrameHeader::decode(&bad),
            Err(ProtocolError::UnknownTag(*b"NOPE"))
        );
    }

    #[test]
    fn binary_frame_rejects_length_mismatch() {
        let header = BinaryFrameHeader::new(BinaryFrameTag::SatelliteImage, 7, 10);
        let mut wire = header.encode().to_vec();
        wire.extend_from_slice(&[0u8; 4]);
        assert_eq!(
            BinaryFrameHeader::unframe(&wire),
            Err(ProtocolError::LengthMismatch {
                declared: 10,
                actual: 4,
            })
        );
    }

    #[test]
    fn lease_priority_order_is_strict() {
        assert!(LeasePriority::Tx > LeasePriority::SatPass);
        assert!(LeasePriority::SatPass > LeasePriority::Ui);
        assert!(LeasePriority::Ui > LeasePriority::Mcp);
        assert!(LeasePriority::Mcp > LeasePriority::IdleScan);
    }

    #[test]
    fn doctor_report_and_mcp_defaults_serialize_json() {
        let report = DoctorReport {
            version: "0.0.1".to_string(),
            os: "linux".to_string(),
            arch: "aarch64".to_string(),
            healthy: true,
            checks: vec![DoctorCheck {
                id: "sim".to_string(),
                status: CheckStatus::Pass,
                summary: "ok".to_string(),
                remediation: None,
            }],
        };
        let json = serde_json::to_string(&report).expect("serialize");
        let parsed: DoctorReport = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, report);
        assert_eq!(McpSafetyMode::default(), McpSafetyMode::RxOnly);
    }

    #[test]
    fn binary_frame_header_tag_round_trip_and_zero_payload() {
        for tag in [
            BinaryFrameTag::Fft,
            BinaryFrameTag::Audio,
            BinaryFrameTag::Meter,
            BinaryFrameTag::Constellation,
            BinaryFrameTag::SatelliteImage,
        ] {
            let bytes = tag.as_bytes();
            assert_eq!(BinaryFrameTag::from_bytes(bytes), Ok(tag));
            let header = BinaryFrameHeader::new(tag, u32::MAX, 0);
            let wire = header.frame(&[]);
            assert_eq!(wire.len(), FRAME_HEADER_LEN);
            let (decoded, body) = BinaryFrameHeader::unframe(&wire).expect("unframe empty");
            assert_eq!(decoded, header);
            assert_eq!(body, [] as [u8; 0]);
        }
    }
}
