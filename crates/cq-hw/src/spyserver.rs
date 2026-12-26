//! Airspy `SpyServer` binary protocol TCP client (`SpyServerSource`).
//!
//! Supports protocol handshake (`CMD_HELLO`), `MSG_TYPE_DEVICE_INFO`, `MSG_TYPE_CLIENT_SYNC`,
//! `SETTING_*` / `CMD_SET_SETTING`, and `MSG_TYPE_INT16_IQ` / `MSG_TYPE_UINT8_IQ` decoding.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::time::Duration;

use cq_dsp::IqBlock;
use cq_protocol::{DeviceInfo, DeviceRole};
use num_complex::Complex32;

use crate::sigmf::{ci16_le_to_complex, cu8_to_complex};
use crate::{connect_tcp_with_timeout, HwError, SdrBackend, DROP_SHUTDOWN_TIMEOUT};

/// Standard `SpyServer` protocol version (`2.0.1700`).
pub const SPYSERVER_PROTOCOL_VERSION: u32 = (2u32 << 24) | 0x06A4;

/// Default `SpyServer` TCP port.
pub const DEFAULT_SPYSERVER_PORT: u16 = 5555;

/// Default connect and socket I/O timeout for `SpyServer` connections.
pub const DEFAULT_SPYSERVER_TIMEOUT: Duration = Duration::from_secs(5);

/// Client command header length (`cmd_type: u32`, `body_size: u32`).
pub const SPYSERVER_CMD_HEADER_LEN: usize = 8;

/// Server message header length (5 × `u32` little-endian fields).
pub const SPYSERVER_MSG_HEADER_LEN: usize = 20;

/// `MSG_TYPE_DEVICE_INFO` payload length (12 × `u32` little-endian fields).
pub const SPYSERVER_DEVICE_INFO_LEN: usize = 48;

/// `MSG_TYPE_CLIENT_SYNC` payload length (9 × `u32` little-endian fields).
pub const SPYSERVER_CLIENT_SYNC_LEN: usize = 36;

// Client -> Server command types.
pub const CMD_HELLO: u32 = 0;
pub const CMD_GET_SETTING: u32 = 1;
pub const CMD_SET_SETTING: u32 = 2;
pub const CMD_PING: u32 = 3;

// SpyServer settings IDs.
pub const SETTING_STREAMING_MODE: u32 = 0;
pub const SETTING_STREAMING_ENABLED: u32 = 1;
pub const SETTING_GAIN: u32 = 2;
pub const SETTING_IQ_FORMAT: u32 = 100;
pub const SETTING_IQ_FREQUENCY: u32 = 101;
pub const SETTING_IQ_DECIMATION: u32 = 102;
pub const SETTING_IQ_DIGITAL_GAIN: u32 = 103;
pub const SETTING_FFT_FORMAT: u32 = 200;
pub const SETTING_FFT_FREQUENCY: u32 = 201;
pub const SETTING_FFT_DECIMATION: u32 = 202;
pub const SETTING_FFT_DB_OFFSET: u32 = 203;
pub const SETTING_FFT_DB_RANGE: u32 = 204;
pub const SETTING_FFT_DISPLAY_PIXELS: u32 = 205;

// Stream mode bitmask values.
pub const STREAM_MODE_IQ_ONLY: u32 = 0x01;
pub const STREAM_MODE_AF_ONLY: u32 = 0x02;
pub const STREAM_MODE_FFT_ONLY: u32 = 0x04;
pub const STREAM_MODE_IQ_FFT: u32 = 0x05;

// IQ stream format IDs.
pub const STREAM_FORMAT_INVALID: u32 = 0;
pub const STREAM_FORMAT_UINT8: u32 = 1;
pub const STREAM_FORMAT_INT16: u32 = 2;
pub const STREAM_FORMAT_INT24: u32 = 3;
pub const STREAM_FORMAT_FLOAT: u32 = 4;

// Server -> Client message types.
pub const MSG_TYPE_DEVICE_INFO: u32 = 0;
pub const MSG_TYPE_CLIENT_SYNC: u32 = 1;
pub const MSG_TYPE_UINT8_IQ: u32 = 100;
pub const MSG_TYPE_INT16_IQ: u32 = 101;
pub const MSG_TYPE_INT24_IQ: u32 = 102;
pub const MSG_TYPE_FLOAT_IQ: u32 = 103;
pub const MSG_TYPE_UINT8_FFT: u32 = 300;
pub const MSG_TYPE_PONG: u32 = 400;

/// Upper bound on server message payload bytes to guard against malformed headers.
const MAX_SPYSERVER_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Upper bound on samples requested in a single `read_block` call.
const MAX_SPYSERVER_BLOCK_SAMPLES: usize = 16 * 1024 * 1024;

/// Maximum number of handshake non-`DEVICE_INFO` frames skipped before giving up.
const MAX_HANDSHAKE_FRAMES: usize = 16;

/// Maximum consecutive non-IQ or empty-IQ frames processed in `read_block` before aborting.
const MAX_SPYSERVER_NON_IQ_FRAMES: usize = 1024;

/// Maximum length of the client identifier sent in `CMD_HELLO`.
const MAX_SPYSERVER_CLIENT_NAME_LEN: usize = 4096;

/// Hardware family identifier reported in `MSG_TYPE_DEVICE_INFO`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpyServerDeviceType {
    Invalid,
    AirspyOne,
    AirspyHf,
    RtlSdr,
    Other(u32),
}

impl SpyServerDeviceType {
    pub const fn from_u32(raw: u32) -> Self {
        match raw {
            0 => Self::Invalid,
            1 => Self::AirspyOne,
            2 => Self::AirspyHf,
            3 => Self::RtlSdr,
            other => Self::Other(other),
        }
    }

    pub const fn as_u32(self) -> u32 {
        match self {
            Self::Invalid => 0,
            Self::AirspyOne => 1,
            Self::AirspyHf => 2,
            Self::RtlSdr => 3,
            Self::Other(v) => v,
        }
    }
}

/// Requested IQ wire format (`SETTING_IQ_FORMAT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpyServerIqFormat {
    Uint8,
    Int16,
}

impl SpyServerIqFormat {
    pub const fn as_u32(self) -> u32 {
        match self {
            Self::Uint8 => STREAM_FORMAT_UINT8,
            Self::Int16 => STREAM_FORMAT_INT16,
        }
    }
}

/// Parsed 20-byte `SpyServer` message header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpyServerMessageHeader {
    pub protocol_id: u32,
    pub message_type: u32,
    pub stream_type: u32,
    pub sequence_number: u32,
    pub body_size: u32,
}

impl SpyServerMessageHeader {
    pub fn parse(buf: [u8; SPYSERVER_MSG_HEADER_LEN]) -> Self {
        Self {
            protocol_id: read_u32_le(&buf, 0),
            message_type: read_u32_le(&buf, 4),
            stream_type: read_u32_le(&buf, 8),
            sequence_number: read_u32_le(&buf, 12),
            body_size: read_u32_le(&buf, 16),
        }
    }

    pub fn encode(self) -> [u8; SPYSERVER_MSG_HEADER_LEN] {
        let mut out = [0u8; SPYSERVER_MSG_HEADER_LEN];
        out[0..4].copy_from_slice(&self.protocol_id.to_le_bytes());
        out[4..8].copy_from_slice(&self.message_type.to_le_bytes());
        out[8..12].copy_from_slice(&self.stream_type.to_le_bytes());
        out[12..16].copy_from_slice(&self.sequence_number.to_le_bytes());
        out[16..20].copy_from_slice(&self.body_size.to_le_bytes());
        out
    }
}

/// Parsed 48-byte `MSG_TYPE_DEVICE_INFO` payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpyServerDeviceInfo {
    pub device_type: SpyServerDeviceType,
    pub device_serial: u32,
    pub maximum_sample_rate: u32,
    pub maximum_bandwidth: u32,
    pub decimation_stage_count: u32,
    pub gain_stage_count: u32,
    pub maximum_gain_index: u32,
    pub minimum_frequency: u32,
    pub maximum_frequency: u32,
    pub resolution: u32,
    pub minimum_iq_decimation: u32,
    pub forced_iq_format: u32,
}

impl SpyServerDeviceInfo {
    pub fn parse(buf: &[u8]) -> Result<Self, HwError> {
        if buf.len() < SPYSERVER_DEVICE_INFO_LEN {
            return Err(HwError::Protocol(format!(
                "MSG_TYPE_DEVICE_INFO too short: expected {SPYSERVER_DEVICE_INFO_LEN} bytes, got {}",
                buf.len()
            )));
        }
        Ok(Self {
            device_type: SpyServerDeviceType::from_u32(read_u32_le(buf, 0)),
            device_serial: read_u32_le(buf, 4),
            maximum_sample_rate: read_u32_le(buf, 8),
            maximum_bandwidth: read_u32_le(buf, 12),
            decimation_stage_count: read_u32_le(buf, 16),
            gain_stage_count: read_u32_le(buf, 20),
            maximum_gain_index: read_u32_le(buf, 24),
            minimum_frequency: read_u32_le(buf, 28),
            maximum_frequency: read_u32_le(buf, 32),
            resolution: read_u32_le(buf, 36),
            minimum_iq_decimation: read_u32_le(buf, 40),
            forced_iq_format: read_u32_le(buf, 44),
        })
    }

    pub fn encode(self) -> [u8; SPYSERVER_DEVICE_INFO_LEN] {
        let mut out = [0u8; SPYSERVER_DEVICE_INFO_LEN];
        let fields = [
            self.device_type.as_u32(),
            self.device_serial,
            self.maximum_sample_rate,
            self.maximum_bandwidth,
            self.decimation_stage_count,
            self.gain_stage_count,
            self.maximum_gain_index,
            self.minimum_frequency,
            self.maximum_frequency,
            self.resolution,
            self.minimum_iq_decimation,
            self.forced_iq_format,
        ];
        for (i, val) in fields.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&val.to_le_bytes());
        }
        out
    }
}

/// Parsed 36-byte `MSG_TYPE_CLIENT_SYNC` payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpyServerClientSync {
    pub can_control: bool,
    pub gain: u32,
    pub device_center_frequency: u32,
    pub iq_center_frequency: u32,
    pub fft_center_frequency: u32,
    pub minimum_iq_center_frequency: u32,
    pub maximum_iq_center_frequency: u32,
    pub minimum_fft_center_frequency: u32,
    pub maximum_fft_center_frequency: u32,
}

impl SpyServerClientSync {
    pub fn parse(buf: &[u8]) -> Result<Self, HwError> {
        if buf.len() < SPYSERVER_CLIENT_SYNC_LEN {
            return Err(HwError::Protocol(format!(
                "MSG_TYPE_CLIENT_SYNC too short: expected {SPYSERVER_CLIENT_SYNC_LEN} bytes, got {}",
                buf.len()
            )));
        }
        Ok(Self {
            can_control: read_u32_le(buf, 0) != 0,
            gain: read_u32_le(buf, 4),
            device_center_frequency: read_u32_le(buf, 8),
            iq_center_frequency: read_u32_le(buf, 12),
            fft_center_frequency: read_u32_le(buf, 16),
            minimum_iq_center_frequency: read_u32_le(buf, 20),
            maximum_iq_center_frequency: read_u32_le(buf, 24),
            minimum_fft_center_frequency: read_u32_le(buf, 28),
            maximum_fft_center_frequency: read_u32_le(buf, 32),
        })
    }

    pub fn encode(self) -> [u8; SPYSERVER_CLIENT_SYNC_LEN] {
        let mut out = [0u8; SPYSERVER_CLIENT_SYNC_LEN];
        let fields = [
            u32::from(self.can_control),
            self.gain,
            self.device_center_frequency,
            self.iq_center_frequency,
            self.fft_center_frequency,
            self.minimum_iq_center_frequency,
            self.maximum_iq_center_frequency,
            self.minimum_fft_center_frequency,
            self.maximum_fft_center_frequency,
        ];
        for (i, val) in fields.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&val.to_le_bytes());
        }
        out
    }
}

/// Encode a `CMD_HELLO` handshake packet (`CommandHeader` + `protocol_version` + `client_name`).
pub fn encode_hello(client_name: &str) -> Vec<u8> {
    let body_size = 4 + client_name.len();
    let mut packet = Vec::with_capacity(SPYSERVER_CMD_HEADER_LEN + body_size);
    packet.extend_from_slice(&CMD_HELLO.to_le_bytes());
    packet.extend_from_slice(&(body_size as u32).to_le_bytes());
    packet.extend_from_slice(&SPYSERVER_PROTOCOL_VERSION.to_le_bytes());
    packet.extend_from_slice(client_name.as_bytes());
    packet
}

/// Encode a `CMD_SET_SETTING` packet (`CommandHeader` + `setting` + `value`).
pub fn encode_set_setting(setting: u32, value: u32) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&CMD_SET_SETTING.to_le_bytes());
    out[4..8].copy_from_slice(&8u32.to_le_bytes());
    out[8..12].copy_from_slice(&setting.to_le_bytes());
    out[12..16].copy_from_slice(&value.to_le_bytes());
    out
}

/// Encode a `CMD_GET_SETTING` packet (`CommandHeader` + `setting`).
pub fn encode_get_setting(setting: u32) -> [u8; 12] {
    let mut out = [0u8; 12];
    out[0..4].copy_from_slice(&CMD_GET_SETTING.to_le_bytes());
    out[4..8].copy_from_slice(&4u32.to_le_bytes());
    out[8..12].copy_from_slice(&setting.to_le_bytes());
    out
}

/// Decode a `MSG_TYPE_UINT8_IQ` frame body into normalized `Complex32` samples.
pub fn decode_uint8_iq(body: &[u8]) -> Vec<Complex32> {
    let aligned = (body.len() / 2) * 2;
    let mut out = Vec::with_capacity(aligned / 2);
    for pair in body[..aligned].chunks_exact(2) {
        out.push(cu8_to_complex(pair[0], pair[1]));
    }
    out
}

/// Decode a `MSG_TYPE_INT16_IQ` frame body into normalized `Complex32` samples.
pub fn decode_int16_iq(body: &[u8]) -> Vec<Complex32> {
    let aligned = (body.len() / 4) * 4;
    let mut out = Vec::with_capacity(aligned / 4);
    for chunk in body[..aligned].chunks_exact(4) {
        out.push(ci16_le_to_complex([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    out
}

/// Network `SpyServer` TCP client implementing [`SdrBackend`].
pub struct SpyServerSource {
    stream: TcpStream,
    info: DeviceInfo,
    server_info: SpyServerDeviceInfo,
    client_sync: Option<SpyServerClientSync>,
    iq_format: SpyServerIqFormat,
    iq_decimation: u32,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    streaming_enabled: bool,
    sample_cursor: u64,
    sequence: u64,
    last_iq_sequence: Option<u32>,
    pending_discontinuity: bool,
    sample_fifo: VecDeque<Complex32>,
    body_buf: Vec<u8>,
}

impl SpyServerSource {
    /// Connect to a `SpyServer` endpoint using [`DEFAULT_SPYSERVER_TIMEOUT`].
    pub fn connect(addr: impl ToSocketAddrs) -> Result<Self, HwError> {
        Self::connect_timeout(addr, DEFAULT_SPYSERVER_TIMEOUT, "cq-hw")
    }

    /// Connect to a `SpyServer` endpoint with explicit timeout and client identifier string.
    pub fn connect_timeout(
        addr: impl ToSocketAddrs,
        timeout: Duration,
        client_name: &str,
    ) -> Result<Self, HwError> {
        let stream = connect_tcp_with_timeout("SpyServer", addr, timeout)?;
        Self::from_stream(stream, client_name)
    }

    /// Perform the `CMD_HELLO` handshake and read initial `MSG_TYPE_DEVICE_INFO` over `stream`.
    pub fn from_stream(mut stream: TcpStream, client_name: &str) -> Result<Self, HwError> {
        if client_name.len() > MAX_SPYSERVER_CLIENT_NAME_LEN {
            return Err(HwError::Protocol(format!(
                "SpyServer client_name length {} exceeds limit {MAX_SPYSERVER_CLIENT_NAME_LEN}",
                client_name.len()
            )));
        }
        let hello = encode_hello(client_name);
        stream
            .write_all(&hello)
            .map_err(|err| HwError::Io(format!("failed to send SpyServer CMD_HELLO: {err}")))?;

        let mut server_info: Option<SpyServerDeviceInfo> = None;
        let mut client_sync: Option<SpyServerClientSync> = None;
        let mut body_buf = Vec::new();

        for _ in 0..MAX_HANDSHAKE_FRAMES {
            let hdr = read_msg_header(&mut stream)?;
            read_msg_body(&mut stream, hdr.body_size, &mut body_buf)?;
            match hdr.message_type {
                MSG_TYPE_DEVICE_INFO => {
                    server_info = Some(SpyServerDeviceInfo::parse(&body_buf)?);
                    break;
                }
                MSG_TYPE_CLIENT_SYNC => {
                    client_sync = Some(SpyServerClientSync::parse(&body_buf)?);
                }
                _ => {}
            }
        }

        let server_info = server_info.ok_or_else(|| {
            HwError::Protocol("SpyServer did not send MSG_TYPE_DEVICE_INFO".to_string())
        })?;

        let iq_format = if server_info.forced_iq_format == STREAM_FORMAT_UINT8 {
            SpyServerIqFormat::Uint8
        } else {
            SpyServerIqFormat::Int16
        };
        let iq_decimation = server_info.minimum_iq_decimation;
        let sample_rate_hz = effective_rate(server_info.maximum_sample_rate, iq_decimation);
        let center_freq_hz = client_sync
            .map(|s| u64::from(s.iq_center_frequency))
            .filter(|&f| f > 0)
            .unwrap_or_else(|| u64::from(server_info.minimum_frequency));

        let peer = stream
            .peer_addr()
            .map_or_else(|_| "unknown".to_string(), |a| a.to_string());
        let info = DeviceInfo {
            id: format!("spyserver:{peer}"),
            label: format!(
                "SpyServer ({:?}, serial {:08x})",
                server_info.device_type, server_info.device_serial
            ),
            driver: "spyserver".to_string(),
            min_freq_hz: u64::from(server_info.minimum_frequency),
            max_freq_hz: u64::from(server_info.maximum_frequency),
            max_sample_rate_hz: server_info.maximum_sample_rate,
            role: DeviceRole::Shared,
            can_tx: false,
        };

        let mut source = Self {
            stream,
            info,
            server_info,
            client_sync,
            iq_format,
            iq_decimation,
            center_freq_hz,
            sample_rate_hz,
            streaming_enabled: false,
            sample_cursor: 0,
            sequence: 0,
            last_iq_sequence: None,
            pending_discontinuity: false,
            sample_fifo: VecDeque::new(),
            body_buf,
        };

        // Select IQ-only streaming and negotiated format upfront.
        source.set_setting(SETTING_STREAMING_MODE, STREAM_MODE_IQ_ONLY)?;
        source.set_iq_format(iq_format)?;
        Ok(source)
    }

    /// Server device capabilities from `MSG_TYPE_DEVICE_INFO`.
    pub fn device_info(&self) -> SpyServerDeviceInfo {
        self.server_info
    }

    /// Most recent `MSG_TYPE_CLIENT_SYNC` state received from the server, if any.
    pub fn client_sync(&self) -> Option<SpyServerClientSync> {
        self.client_sync
    }

    /// Send a raw `CMD_SET_SETTING` command to the server.
    pub fn set_setting(&mut self, setting: u32, value: u32) -> Result<(), HwError> {
        let pkt = encode_set_setting(setting, value);
        self.stream
            .write_all(&pkt)
            .map_err(|err| HwError::Io(format!("failed to send SpyServer setting: {err}")))
    }

    /// Request a specific IQ wire format (`Uint8` or `Int16`).
    pub fn set_iq_format(&mut self, format: SpyServerIqFormat) -> Result<(), HwError> {
        self.set_setting(SETTING_IQ_FORMAT, format.as_u32())?;
        self.iq_format = format;
        Ok(())
    }

    /// Set IQ decimation stage (`sample_rate = maximum_sample_rate >> decimation`).
    pub fn set_iq_decimation(&mut self, stage: u32) -> Result<(), HwError> {
        let min_stage = self.server_info.minimum_iq_decimation;
        let max_stage = self.server_info.decimation_stage_count.max(min_stage);
        let clamped = stage.clamp(min_stage, max_stage);
        self.set_setting(SETTING_IQ_DECIMATION, clamped)?;
        self.iq_decimation = clamped;
        self.sample_rate_hz = effective_rate(self.server_info.maximum_sample_rate, clamped);
        Ok(())
    }

    /// Enable or disable IQ streaming (`SETTING_STREAMING_ENABLED`).
    pub fn set_streaming_enabled(&mut self, enabled: bool) -> Result<(), HwError> {
        self.set_setting(SETTING_STREAMING_ENABLED, u32::from(enabled))?;
        self.streaming_enabled = enabled;
        Ok(())
    }

    /// Current effective IQ sample rate in Hz after `SETTING_IQ_DECIMATION`.
    pub fn effective_sample_rate_hz(&self) -> u32 {
        self.sample_rate_hz
    }

    fn pump_next_message(&mut self) -> Result<(), HwError> {
        let hdr = read_msg_header(&mut self.stream)?;
        read_msg_body(&mut self.stream, hdr.body_size, &mut self.body_buf)?;
        match hdr.message_type {
            MSG_TYPE_DEVICE_INFO => {
                self.server_info = SpyServerDeviceInfo::parse(&self.body_buf)?;
            }
            MSG_TYPE_CLIENT_SYNC => {
                let sync = SpyServerClientSync::parse(&self.body_buf)?;
                if sync.iq_center_frequency > 0 {
                    self.center_freq_hz = u64::from(sync.iq_center_frequency);
                }
                self.client_sync = Some(sync);
            }
            MSG_TYPE_UINT8_IQ => {
                self.track_iq_sequence(hdr.sequence_number);
                self.sample_fifo.extend(decode_uint8_iq(&self.body_buf));
            }
            MSG_TYPE_INT16_IQ => {
                self.track_iq_sequence(hdr.sequence_number);
                self.sample_fifo.extend(decode_int16_iq(&self.body_buf));
            }
            _ => {}
        }
        Ok(())
    }

    fn track_iq_sequence(&mut self, seq: u32) {
        if let Some(prev) = self.last_iq_sequence {
            if seq != prev.wrapping_add(1) {
                self.pending_discontinuity = true;
            }
        }
        self.last_iq_sequence = Some(seq);
    }
}

impl SdrBackend for SpyServerSource {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn tune(&mut self, center_freq_hz: u64) -> Result<(), HwError> {
        let freq_u32 = u32::try_from(center_freq_hz).map_err(|_| {
            HwError::Protocol(format!(
                "SpyServer frequency {center_freq_hz} Hz exceeds u32 protocol range"
            ))
        })?;
        if freq_u32 == 0 {
            return Err(HwError::Protocol(
                "SpyServer frequency must be greater than 0 Hz".to_string(),
            ));
        }
        let min_f = self.server_info.minimum_frequency;
        let max_f = self.server_info.maximum_frequency;
        if max_f > 0 && min_f <= max_f && (freq_u32 < min_f || freq_u32 > max_f) {
            return Err(HwError::Protocol(format!(
                "SpyServer frequency {freq_u32} Hz outside server range {min_f}..={max_f} Hz"
            )));
        }
        self.set_setting(SETTING_IQ_FREQUENCY, freq_u32)?;
        self.center_freq_hz = center_freq_hz;
        Ok(())
    }

    fn set_sample_rate(&mut self, sample_rate_hz: u32) -> Result<(), HwError> {
        if sample_rate_hz == 0 {
            return Err(HwError::InvalidSampleRate(sample_rate_hz));
        }
        let max_rate = self.server_info.maximum_sample_rate.max(1);
        let min_stage = self.server_info.minimum_iq_decimation;
        let max_stage = self.server_info.decimation_stage_count.max(min_stage);

        let mut best_stage = min_stage;
        let mut best_diff = u32::MAX;
        for stage in min_stage..=max_stage {
            let candidate = effective_rate(max_rate, stage);
            let diff = candidate.abs_diff(sample_rate_hz);
            if diff < best_diff {
                best_diff = diff;
                best_stage = stage;
            }
        }
        self.set_iq_decimation(best_stage)
    }

    fn set_gain(&mut self, gain_db: Option<f32>) -> Result<(), HwError> {
        let index = match gain_db {
            None => 0,
            Some(db) => {
                if !db.is_finite() {
                    return Err(HwError::Protocol(format!(
                        "SpyServer gain must be finite, got {db}"
                    )));
                }
                (db.round().max(0.0) as u32).min(self.server_info.maximum_gain_index)
            }
        };
        self.set_setting(SETTING_GAIN, index)
    }

    fn read_block(&mut self, num_samples: usize) -> Result<IqBlock, HwError> {
        if num_samples > MAX_SPYSERVER_BLOCK_SAMPLES {
            return Err(HwError::Protocol(format!(
                "SpyServer read_block size {num_samples} exceeds limit {MAX_SPYSERVER_BLOCK_SAMPLES}"
            )));
        }
        if num_samples == 0 {
            let timestamp_ns = ((u128::from(self.sample_cursor) * 1_000_000_000u128)
                / u128::from(self.sample_rate_hz.max(1))) as u64;
            let seq = self.sequence;
            self.sequence += 1;
            return Ok(IqBlock::new(
                Vec::new(),
                self.center_freq_hz,
                self.sample_rate_hz,
                timestamp_ns,
                seq,
                false,
            ));
        }
        if !self.streaming_enabled {
            self.set_streaming_enabled(true)?;
        }
        let mut idle_frames = 0usize;
        while self.sample_fifo.len() < num_samples {
            let before = self.sample_fifo.len();
            self.pump_next_message()?;
            if self.sample_fifo.len() > before {
                idle_frames = 0;
            } else {
                idle_frames += 1;
                if idle_frames >= MAX_SPYSERVER_NON_IQ_FRAMES {
                    return Err(HwError::Protocol(format!(
                        "SpyServer sent {idle_frames} consecutive non-IQ/empty frames"
                    )));
                }
            }
        }
        let samples: Vec<Complex32> = self.sample_fifo.drain(..num_samples).collect();
        let discontinuity = self.pending_discontinuity;
        self.pending_discontinuity = false;

        let timestamp_ns = ((u128::from(self.sample_cursor) * 1_000_000_000u128)
            / u128::from(self.sample_rate_hz.max(1))) as u64;
        self.sample_cursor = self.sample_cursor.saturating_add(samples.len() as u64);
        let seq = self.sequence;
        self.sequence = self.sequence.saturating_add(1);

        Ok(IqBlock::new(
            samples,
            self.center_freq_hz,
            self.sample_rate_hz,
            timestamp_ns,
            seq,
            discontinuity,
        ))
    }
}

impl Drop for SpyServerSource {
    fn drop(&mut self) {
        let _ = self.stream.set_write_timeout(Some(DROP_SHUTDOWN_TIMEOUT));
        if self.streaming_enabled {
            let pkt = encode_set_setting(SETTING_STREAMING_ENABLED, 0);
            let _ = self.stream.write_all(&pkt);
            self.streaming_enabled = false;
        }
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

fn effective_rate(max_rate: u32, decimation_stage: u32) -> u32 {
    let shift = decimation_stage.min(31);
    (max_rate >> shift).max(1)
}

fn read_u32_le(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

fn read_msg_header(stream: &mut TcpStream) -> Result<SpyServerMessageHeader, HwError> {
    let mut hdr = [0u8; SPYSERVER_MSG_HEADER_LEN];
    stream.read_exact(&mut hdr).map_err(|err| {
        if err.kind() == std::io::ErrorKind::UnexpectedEof {
            HwError::EndOfStream
        } else {
            HwError::Io(format!("failed to read SpyServer message header: {err}"))
        }
    })?;
    let parsed = SpyServerMessageHeader::parse(hdr);
    let expected_major = SPYSERVER_PROTOCOL_VERSION >> 24;
    let actual_major = parsed.protocol_id >> 24;
    if actual_major != expected_major {
        return Err(HwError::Protocol(format!(
            "invalid SpyServer protocol version 0x{:08x} (expected major {expected_major})",
            parsed.protocol_id
        )));
    }
    Ok(parsed)
}

fn read_msg_body(stream: &mut TcpStream, body_size: u32, buf: &mut Vec<u8>) -> Result<(), HwError> {
    let len = body_size as usize;
    if len > MAX_SPYSERVER_BODY_BYTES {
        return Err(HwError::Protocol(format!(
            "SpyServer message body {len} exceeds limit {MAX_SPYSERVER_BODY_BYTES}"
        )));
    }
    buf.resize(len, 0);
    if len == 0 {
        return Ok(());
    }
    stream.read_exact(&mut buf[..len]).map_err(|err| {
        if err.kind() == std::io::ErrorKind::UnexpectedEof {
            HwError::EndOfStream
        } else {
            HwError::Io(format!("failed to read SpyServer message body: {err}"))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    fn read_cmd(sock: &mut TcpStream) -> (u32, Vec<u8>) {
        let mut hdr = [0u8; SPYSERVER_CMD_HEADER_LEN];
        sock.read_exact(&mut hdr).expect("read cmd hdr");
        let cmd_type = read_u32_le(&hdr, 0);
        let body_size = read_u32_le(&hdr, 4) as usize;
        let mut body = vec![0u8; body_size];
        if body_size > 0 {
            sock.read_exact(&mut body).expect("read cmd body");
        }
        (cmd_type, body)
    }

    #[test]
    fn wire_headers_and_payloads_roundtrip() {
        let dev = SpyServerDeviceInfo {
            device_type: SpyServerDeviceType::AirspyOne,
            device_serial: 0xDEAD_BEEF,
            maximum_sample_rate: 10_000_000,
            maximum_bandwidth: 8_000_000,
            decimation_stage_count: 5,
            gain_stage_count: 1,
            maximum_gain_index: 21,
            minimum_frequency: 24_000_000,
            maximum_frequency: 1_800_000_000,
            resolution: 12,
            minimum_iq_decimation: 1,
            forced_iq_format: STREAM_FORMAT_INVALID,
        };
        let encoded = dev.encode();
        assert_eq!(SpyServerDeviceInfo::parse(&encoded).expect("parse"), dev);

        let sync = SpyServerClientSync {
            can_control: true,
            gain: 10,
            device_center_frequency: 145_500_000,
            iq_center_frequency: 145_500_000,
            fft_center_frequency: 145_500_000,
            minimum_iq_center_frequency: 140_500_000,
            maximum_iq_center_frequency: 150_500_000,
            minimum_fft_center_frequency: 140_500_000,
            maximum_fft_center_frequency: 150_500_000,
        };
        assert_eq!(
            SpyServerClientSync::parse(&sync.encode()).expect("sync"),
            sync
        );
    }

    fn write_frame(
        sock: &mut TcpStream,
        message_type: u32,
        stream_type: u32,
        sequence_number: u32,
        body: &[u8],
    ) {
        sock.write_all(
            &SpyServerMessageHeader {
                protocol_id: SPYSERVER_PROTOCOL_VERSION,
                message_type,
                stream_type,
                sequence_number,
                body_size: body.len() as u32,
            }
            .encode(),
        )
        .expect("write hdr");
        sock.write_all(body).expect("write body");
    }

    fn spawn_mock_spyserver(listener: TcpListener) -> thread::JoinHandle<Vec<(u32, u32)>> {
        thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let (cmd, body) = read_cmd(&mut sock);
            assert_eq!(cmd, CMD_HELLO);
            assert_eq!(read_u32_le(&body, 0), SPYSERVER_PROTOCOL_VERSION);
            assert_eq!(&body[4..], b"cq-hw");

            let sync = SpyServerClientSync {
                can_control: true,
                gain: 8,
                device_center_frequency: 145_500_000,
                iq_center_frequency: 145_500_000,
                fft_center_frequency: 145_500_000,
                minimum_iq_center_frequency: 140_000_000,
                maximum_iq_center_frequency: 150_000_000,
                minimum_fft_center_frequency: 140_000_000,
                maximum_fft_center_frequency: 150_000_000,
            };
            write_frame(&mut sock, MSG_TYPE_CLIENT_SYNC, 0, 0, &sync.encode());

            let dev = SpyServerDeviceInfo {
                device_type: SpyServerDeviceType::AirspyOne,
                device_serial: 0x0123_4567,
                maximum_sample_rate: 10_000_000,
                maximum_bandwidth: 8_000_000,
                decimation_stage_count: 5,
                gain_stage_count: 1,
                maximum_gain_index: 21,
                minimum_frequency: 24_000_000,
                maximum_frequency: 1_800_000_000,
                resolution: 12,
                minimum_iq_decimation: 1,
                forced_iq_format: STREAM_FORMAT_INVALID,
            };
            write_frame(&mut sock, MSG_TYPE_DEVICE_INFO, 0, 1, &dev.encode());

            let mut settings = Vec::new();
            for _ in 0..6 {
                let (cmd_type, cmd_body) = read_cmd(&mut sock);
                assert_eq!(cmd_type, CMD_SET_SETTING);
                settings.push((read_u32_le(&cmd_body, 0), read_u32_le(&cmd_body, 4)));
            }

            let mut i16_body = Vec::new();
            for (i, q) in [(16_384i16, -16_384i16), (-32_768i16, 16_384i16)] {
                i16_body.extend_from_slice(&i.to_le_bytes());
                i16_body.extend_from_slice(&q.to_le_bytes());
            }
            write_frame(
                &mut sock,
                MSG_TYPE_INT16_IQ,
                STREAM_MODE_IQ_ONLY,
                10,
                &i16_body,
            );
            // Intentional sequence gap (10 -> 13) verifies discontinuity tracking.
            write_frame(
                &mut sock,
                MSG_TYPE_UINT8_IQ,
                STREAM_MODE_IQ_ONLY,
                13,
                &[255u8, 128, 0, 255],
            );
            settings
        })
    }

    #[test]
    fn loopback_handshake_settings_int16_and_uint8_iq_with_discontinuity() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = spawn_mock_spyserver(listener);

        let mut client = SpyServerSource::connect(addr).expect("connect");
        assert_eq!(
            client.device_info().device_type,
            SpyServerDeviceType::AirspyOne
        );
        assert_eq!(client.effective_sample_rate_hz(), 5_000_000);
        assert!(client.client_sync().expect("sync").can_control);

        client.tune(435_500_000).expect("tune");
        client.set_sample_rate(2_500_000).expect("sr");
        assert_eq!(client.effective_sample_rate_hz(), 2_500_000);
        client.set_gain(Some(14.0)).expect("gain");

        let b0 = client.read_block(2).expect("b0");
        assert!(!b0.discontinuity);
        assert_eq!(b0.center_freq_hz, 435_500_000);
        assert_eq!(b0.sample_rate_hz, 2_500_000);
        assert!((b0.samples[0].re - 0.5).abs() < 1.0e-4);
        assert!((b0.samples[0].im + 0.5).abs() < 1.0e-4);
        assert!((b0.samples[1].re + 1.0).abs() < 1.0e-4);
        assert!((b0.samples[1].im - 0.5).abs() < 1.0e-4);

        let b1 = client.read_block(2).expect("b1");
        assert!(b1.discontinuity);
        assert!((b1.samples[0].re - 1.0).abs() < 1.0e-4);
        assert!((b1.samples[1].re + 1.0).abs() < 1.0e-4);
        assert!((b1.samples[1].im - 1.0).abs() < 1.0e-4);

        let received = server.join().expect("server join");
        assert_eq!(
            received,
            vec![
                (SETTING_STREAMING_MODE, STREAM_MODE_IQ_ONLY),
                (SETTING_IQ_FORMAT, STREAM_FORMAT_INT16),
                (SETTING_IQ_FREQUENCY, 435_500_000),
                (SETTING_IQ_DECIMATION, 2),
                (SETTING_GAIN, 14),
                (SETTING_STREAMING_ENABLED, 1),
            ]
        );
    }

    #[test]
    fn rejects_oversized_body_missing_device_info_and_handles_malformed_ranges() {
        // Odd/unaligned IQ payloads truncate trailing incomplete bytes cleanly.
        assert_eq!(decode_uint8_iq(&[128, 128, 255]).len(), 1);
        assert_eq!(decode_int16_iq(&[0, 0, 0, 0, 1, 2]).len(), 1);
        assert!(matches!(
            SpyServerDeviceInfo::parse(&[0u8; 10]),
            Err(HwError::Protocol(_))
        ));
        assert!(matches!(
            SpyServerClientSync::parse(&[0u8; 10]),
            Err(HwError::Protocol(_))
        ));

        // Oversized body_size (> 16 MiB) must be rejected immediately without allocating.
        let big_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let big_addr = big_listener.local_addr().expect("addr");
        let big_srv = thread::spawn(move || {
            let (mut sock, _) = big_listener.accept().expect("accept");
            let _ = read_cmd(&mut sock);
            let hdr = SpyServerMessageHeader {
                protocol_id: SPYSERVER_PROTOCOL_VERSION,
                message_type: MSG_TYPE_DEVICE_INFO,
                stream_type: 0,
                sequence_number: 0,
                body_size: (MAX_SPYSERVER_BODY_BYTES + 1) as u32,
            };
            sock.write_all(&hdr.encode()).expect("write hdr");
        });
        assert!(matches!(
            SpyServerSource::connect(big_addr),
            Err(HwError::Protocol(_))
        ));
        big_srv.join().expect("join");

        // Missing MSG_TYPE_DEVICE_INFO after MAX_HANDSHAKE_FRAMES returns Protocol error.
        let no_info_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let no_info_addr = no_info_listener.local_addr().expect("addr");
        let no_info_srv = thread::spawn(move || {
            let (mut sock, _) = no_info_listener.accept().expect("accept");
            let _ = read_cmd(&mut sock);
            for seq in 0..MAX_HANDSHAKE_FRAMES {
                write_frame(&mut sock, MSG_TYPE_PONG, 0, seq as u32, &[]);
            }
        });
        assert!(matches!(
            SpyServerSource::connect(no_info_addr),
            Err(HwError::Protocol(_))
        ));
        no_info_srv.join().expect("join");

        // Truncated frame body returns EndOfStream.
        let trunc_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let trunc_addr = trunc_listener.local_addr().expect("addr");
        let trunc_srv = thread::spawn(move || {
            let (mut sock, _) = trunc_listener.accept().expect("accept");
            let _ = read_cmd(&mut sock);
            let hdr = SpyServerMessageHeader {
                protocol_id: SPYSERVER_PROTOCOL_VERSION,
                message_type: MSG_TYPE_DEVICE_INFO,
                stream_type: 0,
                sequence_number: 0,
                body_size: SPYSERVER_DEVICE_INFO_LEN as u32,
            };
            sock.write_all(&hdr.encode()).expect("write hdr");
            sock.write_all(&[0u8; 8]).expect("write truncated body");
        });
        assert!(matches!(
            SpyServerSource::connect(trunc_addr),
            Err(HwError::EndOfStream)
        ));
        trunc_srv.join().expect("join");

        // Malformed minimum_iq_decimation > decimation_stage_count must not panic in set_iq_decimation.
        let mal_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let mal_addr = mal_listener.local_addr().expect("addr");
        let mal_srv = thread::spawn(move || {
            let (mut sock, _) = mal_listener.accept().expect("accept");
            let _ = read_cmd(&mut sock);
            let dev = SpyServerDeviceInfo {
                device_type: SpyServerDeviceType::RtlSdr,
                device_serial: 1,
                maximum_sample_rate: 2_048_000,
                maximum_bandwidth: 2_048_000,
                decimation_stage_count: 1,
                gain_stage_count: 1,
                maximum_gain_index: 20,
                minimum_frequency: 24_000_000,
                maximum_frequency: 1_766_000_000,
                resolution: 8,
                minimum_iq_decimation: 3,
                forced_iq_format: STREAM_FORMAT_UINT8,
            };
            write_frame(&mut sock, MSG_TYPE_DEVICE_INFO, 0, 0, &dev.encode());
            // Read mode, format, and decimation settings.
            for _ in 0..3 {
                let _ = read_cmd(&mut sock);
            }
        });
        let mut client = SpyServerSource::connect(mal_addr).expect("connect");
        client.set_iq_decimation(0).expect("no panic");
        assert!(matches!(
            client.tune(u64::from(u32::MAX) + 1),
            Err(HwError::Protocol(_))
        ));
        assert_eq!(
            client.set_sample_rate(0).err(),
            Some(HwError::InvalidSampleRate(0))
        );
        mal_srv.join().expect("join");
    }

    #[test]
    fn rejects_invalid_protocol_version_truncated_headers_and_bad_requests() {
        // Command framing helpers.
        let hello = encode_hello("test-cli");
        assert_eq!(read_u32_le(&hello, 0), CMD_HELLO);
        assert_eq!(read_u32_le(&hello, 4) as usize, 4 + "test-cli".len());
        assert_eq!(read_u32_le(&hello, 8), SPYSERVER_PROTOCOL_VERSION);
        assert_eq!(&hello[12..], b"test-cli");

        let get_pkt = encode_get_setting(SETTING_GAIN);
        assert_eq!(read_u32_le(&get_pkt, 0), CMD_GET_SETTING);
        assert_eq!(read_u32_le(&get_pkt, 4), 4);
        assert_eq!(read_u32_le(&get_pkt, 8), SETTING_GAIN);

        let set_pkt = encode_set_setting(SETTING_IQ_FREQUENCY, 145_775_000);
        assert_eq!(read_u32_le(&set_pkt, 0), CMD_SET_SETTING);
        assert_eq!(read_u32_le(&set_pkt, 4), 8);
        assert_eq!(read_u32_le(&set_pkt, 8), SETTING_IQ_FREQUENCY);
        assert_eq!(read_u32_le(&set_pkt, 12), 145_775_000);

        assert_eq!(
            SpyServerDeviceType::from_u32(77),
            SpyServerDeviceType::Other(77)
        );
        assert_eq!(SpyServerDeviceType::Other(77).as_u32(), 77);

        // Wrong protocol major version must fail before allocating/reading body_size.
        let bad_ver_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let bad_ver_addr = bad_ver_listener.local_addr().expect("addr");
        let bad_ver_srv = thread::spawn(move || {
            let (mut sock, _) = bad_ver_listener.accept().expect("accept");
            let _ = read_cmd(&mut sock);
            let hdr = SpyServerMessageHeader {
                protocol_id: 0xDEAD_BEEF,
                message_type: MSG_TYPE_DEVICE_INFO,
                stream_type: 0,
                sequence_number: 0,
                body_size: u32::MAX,
            };
            sock.write_all(&hdr.encode()).expect("write hdr");
        });
        assert!(matches!(
            SpyServerSource::connect(bad_ver_addr),
            Err(HwError::Protocol(_))
        ));
        bad_ver_srv.join().expect("join");

        // Truncated 20-byte message header returns EndOfStream.
        let trunc_hdr_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let trunc_hdr_addr = trunc_hdr_listener.local_addr().expect("addr");
        let trunc_hdr_srv = thread::spawn(move || {
            let (mut sock, _) = trunc_hdr_listener.accept().expect("accept");
            let _ = read_cmd(&mut sock);
            sock.write_all(&[0u8; 10]).expect("write short hdr");
        });
        assert_eq!(
            SpyServerSource::connect(trunc_hdr_addr).err(),
            Some(HwError::EndOfStream)
        );
        trunc_hdr_srv.join().expect("join");

        // Empty 0-byte header EOF returns EndOfStream.
        let eof_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let eof_addr = eof_listener.local_addr().expect("addr");
        let eof_srv = thread::spawn(move || {
            let (mut sock, _) = eof_listener.accept().expect("accept");
            let _ = read_cmd(&mut sock);
        });
        assert_eq!(
            SpyServerSource::connect(eof_addr).err(),
            Some(HwError::EndOfStream)
        );
        eof_srv.join().expect("join");

        // Non-finite gain and oversized read_block are rejected cleanly.
        let ok_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let ok_addr = ok_listener.local_addr().expect("addr");
        let ok_srv = thread::spawn(move || {
            let (mut sock, _) = ok_listener.accept().expect("accept");
            let _ = read_cmd(&mut sock);
            let dev = SpyServerDeviceInfo {
                device_type: SpyServerDeviceType::AirspyHf,
                device_serial: 42,
                maximum_sample_rate: 768_000,
                maximum_bandwidth: 600_000,
                decimation_stage_count: 3,
                gain_stage_count: 1,
                maximum_gain_index: 8,
                minimum_frequency: 9_000,
                maximum_frequency: 31_000_000,
                resolution: 18,
                minimum_iq_decimation: 0,
                forced_iq_format: STREAM_FORMAT_INT16,
            };
            write_frame(&mut sock, MSG_TYPE_DEVICE_INFO, 0, 0, &dev.encode());
            let _ = read_cmd(&mut sock);
            let _ = read_cmd(&mut sock);
        });
        let mut client = SpyServerSource::connect(ok_addr).expect("connect");
        assert!(matches!(
            client.set_gain(Some(f32::NAN)),
            Err(HwError::Protocol(_))
        ));
        assert!(matches!(
            client.set_gain(Some(f32::NEG_INFINITY)),
            Err(HwError::Protocol(_))
        ));
        assert!(matches!(
            client.read_block(MAX_SPYSERVER_BLOCK_SAMPLES + 1),
            Err(HwError::Protocol(_))
        ));
        ok_srv.join().expect("join");
    }

    #[test]
    fn guards_against_non_iq_spin_zero_rate_and_oversized_client_name() {
        assert_eq!(effective_rate(10_000_000, 32), 1);
        assert_eq!(effective_rate(10_000_000, u32::MAX), 1);
        assert_eq!(effective_rate(0, 0), 1);
        assert_eq!(decode_uint8_iq(&[]).len(), 0);
        assert_eq!(decode_uint8_iq(&[128]).len(), 0);
        assert_eq!(decode_int16_iq(&[]).len(), 0);
        assert_eq!(decode_int16_iq(&[1, 2, 3]).len(), 0);

        // Oversized client_name rejected before writing CMD_HELLO.
        let name_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let name_addr = name_listener.local_addr().expect("addr");
        let name_srv = thread::spawn(move || {
            let (_sock, _) = name_listener.accept().expect("accept");
        });
        let huge_name = "x".repeat(MAX_SPYSERVER_CLIENT_NAME_LEN + 1);
        assert!(matches!(
            SpyServerSource::connect_timeout(name_addr, DEFAULT_SPYSERVER_TIMEOUT, &huge_name),
            Err(HwError::Protocol(_))
        ));
        name_srv.join().expect("join");

        // Zero maximum_sample_rate, read_block(0), and endless non-IQ PONG frames fail safely.
        let spin_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let spin_addr = spin_listener.local_addr().expect("addr");
        let spin_srv = thread::spawn(move || {
            let (mut sock, _) = spin_listener.accept().expect("accept");
            let _ = read_cmd(&mut sock);
            let dev = SpyServerDeviceInfo {
                device_type: SpyServerDeviceType::RtlSdr,
                device_serial: 7,
                maximum_sample_rate: 0,
                maximum_bandwidth: 0,
                decimation_stage_count: 2,
                gain_stage_count: 1,
                maximum_gain_index: 10,
                minimum_frequency: 24_000_000,
                maximum_frequency: 1_766_000_000,
                resolution: 8,
                minimum_iq_decimation: 0,
                forced_iq_format: STREAM_FORMAT_UINT8,
            };
            write_frame(&mut sock, MSG_TYPE_DEVICE_INFO, 0, 0, &dev.encode());
            // mode, format, set_sample_rate decimation, streaming_enabled
            for _ in 0..4 {
                let _ = read_cmd(&mut sock);
            }
            for seq in 0..MAX_SPYSERVER_NON_IQ_FRAMES {
                write_frame(&mut sock, MSG_TYPE_PONG, 0, seq as u32, &[]);
            }
        });
        let mut client = SpyServerSource::connect(spin_addr).expect("connect");
        assert_eq!(client.effective_sample_rate_hz(), 1);
        client.set_sample_rate(1_000_000).expect("no div-by-zero");
        let empty = client.read_block(0).expect("zero-len read");
        assert_eq!(empty.samples.len(), 0);
        assert!(matches!(client.read_block(1), Err(HwError::Protocol(_))));
        spin_srv.join().expect("join");
    }

    #[test]
    fn enforces_timeout_freq_bounds_and_disables_streaming_on_drop() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let srv = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let _ = read_cmd(&mut sock);
            let dev = SpyServerDeviceInfo {
                device_type: SpyServerDeviceType::AirspyOne,
                device_serial: 99,
                maximum_sample_rate: 10_000_000,
                maximum_bandwidth: 8_000_000,
                decimation_stage_count: 5,
                gain_stage_count: 1,
                maximum_gain_index: 21,
                minimum_frequency: 24_000_000,
                maximum_frequency: 1_800_000_000,
                resolution: 12,
                minimum_iq_decimation: 0,
                forced_iq_format: STREAM_FORMAT_INT16,
            };
            write_frame(&mut sock, MSG_TYPE_DEVICE_INFO, 0, 0, &dev.encode());
            let mut settings = Vec::new();
            for _ in 0..4 {
                let (cmd_type, cmd_body) = read_cmd(&mut sock);
                assert_eq!(cmd_type, CMD_SET_SETTING);
                settings.push((read_u32_le(&cmd_body, 0), read_u32_le(&cmd_body, 4)));
            }
            settings
        });

        assert!(matches!(
            SpyServerSource::connect_timeout(addr, Duration::ZERO, "cq-hw"),
            Err(HwError::Unavailable(_))
        ));

        let mut client =
            SpyServerSource::connect_timeout(addr, Duration::from_millis(500), "cq-hw")
                .expect("connect");
        assert!(matches!(client.tune(0), Err(HwError::Protocol(_))));
        assert!(matches!(client.tune(1_000_000), Err(HwError::Protocol(_))));
        assert!(matches!(
            client.tune(2_000_000_000),
            Err(HwError::Protocol(_))
        ));
        client.set_streaming_enabled(true).expect("enable stream");
        drop(client);

        let settings = srv.join().expect("join");
        assert_eq!(settings[2], (SETTING_STREAMING_ENABLED, 1));
        assert_eq!(settings[3], (SETTING_STREAMING_ENABLED, 0));
    }
}
