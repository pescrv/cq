//! Wire-compatible binary frame codecs matching `SdrppBridgeClient.ts` exact layouts.
//!
//! All multi-byte numeric fields are little-endian:
//! - `SFFT` (32-byte header): `[magic:4][bin_count:u32][center_freq_hz:f64][sample_rate_hz:f64][min_db:f32][max_db:f32]` + `bin_count * f32`
//! - `SAUD` (16-byte header): `[magic:4][sample_rate_hz:u32][channels:u16][frames:u16][seq:u32]` + `frames * channels * i16`
//! - `SMTR` (fixed 20 bytes): `[magic:4][peak_mag:f32][rms_dbfs:f32][clip_ratio:f32][vfo_snr_db:f32]`
//! - `SCON` (16-byte header): `[magic:4][count:u32][snr_db:f32][flags:u32]` + `count * 2 * f32`
//! - `SIMG` (32-byte header): `[magic:4][width:u32][row_index:u32][row_count:u32][channels:u16][flags:u16][seq:u32][timestamp_ms:u64]` + `width * row_count * channels * u8`

use serde::{Deserialize, Serialize};

use crate::ProtocolError;

/// Header size for `SFFT` spectrum frames.
pub const SFFT_HEADER_LEN: usize = 32;
/// Bit 31 of `SFFT`'s `bin_count_and_flags` word indicates quantized `u8` bins.
pub const SFFT_FLAG_U8: u32 = 0x8000_0000;
/// Mask for the bin count stored in bits `0..30` of `SFFT`'s `bin_count_and_flags` word.
pub const SFFT_BIN_COUNT_MASK: u32 = 0x7FFF_FFFF;
/// Header size for `SAUD` PCM audio frames.
pub const SAUD_HEADER_LEN: usize = 16;
/// Fixed packet size for `SMTR` RF meter telemetry frames.
pub const SMTR_PACKET_LEN: usize = 20;
/// Header size for `SCON` constellation frames.
pub const SCON_HEADER_LEN: usize = 16;
/// Header size for `SIMG` progressive satellite imagery frames.
pub const SIMG_HEADER_LEN: usize = 32;

/// Spectrum FFT line (`SFFT`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SfftFrame {
    pub center_freq_hz: f64,
    pub sample_rate_hz: f64,
    pub min_db: f32,
    pub max_db: f32,
    pub bins: Vec<f32>,
}

impl SfftFrame {
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        if self.bins.is_empty() {
            return Err(ProtocolError::EmptyPayload("SFFT"));
        }
        let bin_count =
            u32::try_from(self.bins.len()).map_err(|_| ProtocolError::InvalidField {
                tag: "SFFT",
                field: "bin_count",
            })?;
        let payload_bytes = self
            .bins
            .len()
            .checked_mul(4)
            .ok_or(ProtocolError::InvalidField {
                tag: "SFFT",
                field: "bin_count",
            })?;
        let total_len =
            SFFT_HEADER_LEN
                .checked_add(payload_bytes)
                .ok_or(ProtocolError::InvalidField {
                    tag: "SFFT",
                    field: "bin_count",
                })?;
        let mut out = Vec::with_capacity(total_len);
        out.extend_from_slice(b"SFFT");
        out.extend_from_slice(&bin_count.to_le_bytes());
        out.extend_from_slice(&self.center_freq_hz.to_le_bytes());
        out.extend_from_slice(&self.sample_rate_hz.to_le_bytes());
        out.extend_from_slice(&self.min_db.to_le_bytes());
        out.extend_from_slice(&self.max_db.to_le_bytes());
        for &bin in &self.bins {
            out.extend_from_slice(&bin.to_le_bytes());
        }
        Ok(out)
    }

    /// Encode an `SFFT` frame using quantized `u8` bins (bit 31 set in `bin_count_and_flags`).
    pub fn encode_u8(&self) -> Result<Vec<u8>, ProtocolError> {
        if self.bins.is_empty() {
            return Err(ProtocolError::EmptyPayload("SFFT"));
        }
        if self.bins.len() > SFFT_BIN_COUNT_MASK as usize {
            return Err(ProtocolError::InvalidField {
                tag: "SFFT",
                field: "bin_count",
            });
        }
        if !self.min_db.is_finite() || !self.max_db.is_finite() || self.max_db <= self.min_db {
            return Err(ProtocolError::InvalidField {
                tag: "SFFT",
                field: "max_db",
            });
        }
        let bin_count_and_flags = (self.bins.len() as u32) | SFFT_FLAG_U8;
        let total_len =
            SFFT_HEADER_LEN
                .checked_add(self.bins.len())
                .ok_or(ProtocolError::InvalidField {
                    tag: "SFFT",
                    field: "bin_count",
                })?;
        let span = self.max_db - self.min_db;
        let mut out = Vec::with_capacity(total_len);
        out.extend_from_slice(b"SFFT");
        out.extend_from_slice(&bin_count_and_flags.to_le_bytes());
        out.extend_from_slice(&self.center_freq_hz.to_le_bytes());
        out.extend_from_slice(&self.sample_rate_hz.to_le_bytes());
        out.extend_from_slice(&self.min_db.to_le_bytes());
        out.extend_from_slice(&self.max_db.to_le_bytes());
        for &db in &self.bins {
            let q = if db.is_finite() {
                (((db - self.min_db) / span).clamp(0.0, 1.0) * 255.0).round() as u8
            } else {
                0u8
            };
            out.push(q);
        }
        Ok(out)
    }
    /// Validate that metadata and all FFT bins are finite and physically sane.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.bins.is_empty() {
            return Err(ProtocolError::EmptyPayload("SFFT"));
        }
        if !self.center_freq_hz.is_finite() || self.center_freq_hz < 0.0 {
            return Err(ProtocolError::InvalidField {
                tag: "SFFT",
                field: "center_freq_hz",
            });
        }
        if !self.sample_rate_hz.is_finite() || self.sample_rate_hz <= 0.0 {
            return Err(ProtocolError::InvalidField {
                tag: "SFFT",
                field: "sample_rate_hz",
            });
        }
        if !self.min_db.is_finite() {
            return Err(ProtocolError::InvalidField {
                tag: "SFFT",
                field: "min_db",
            });
        }
        if !self.max_db.is_finite() || self.max_db < self.min_db {
            return Err(ProtocolError::InvalidField {
                tag: "SFFT",
                field: "max_db",
            });
        }
        if self.bins.iter().any(|b| !b.is_finite()) {
            return Err(ProtocolError::InvalidField {
                tag: "SFFT",
                field: "bins",
            });
        }
        Ok(())
    }

    /// Decode an `SFFT` frame strictly: rejects trailing bytes and validates finite fields.
    pub fn decode_strict(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let frame = Self::decode(bytes)?;
        let raw_count = u32::from_le_bytes(slice4(bytes, 4));
        let is_u8 = (raw_count & SFFT_FLAG_U8) != 0;
        let expected_payload = if is_u8 {
            frame.bins.len()
        } else {
            frame
                .bins
                .len()
                .checked_mul(4)
                .ok_or(ProtocolError::InvalidField {
                    tag: "SFFT",
                    field: "bin_count",
                })?
        };
        let actual_payload = bytes.len() - SFFT_HEADER_LEN;
        if actual_payload != expected_payload {
            return Err(ProtocolError::LengthMismatch {
                declared: expected_payload,
                actual: actual_payload,
            });
        }
        frame.validate()?;
        Ok(frame)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < SFFT_HEADER_LEN {
            return Err(ProtocolError::TooShort {
                expected: SFFT_HEADER_LEN,
                actual: bytes.len(),
            });
        }
        check_magic(bytes, *b"SFFT")?;
        let raw_count = u32::from_le_bytes(slice4(bytes, 4));
        let is_u8 = (raw_count & SFFT_FLAG_U8) != 0;
        let bin_count = (raw_count & SFFT_BIN_COUNT_MASK) as usize;
        if bin_count == 0 {
            return Err(ProtocolError::EmptyPayload("SFFT"));
        }
        let payload_len = if is_u8 {
            bin_count
        } else {
            bin_count
                .checked_mul(4)
                .ok_or(ProtocolError::InvalidField {
                    tag: "SFFT",
                    field: "bin_count",
                })?
        };
        let actual_payload = bytes.len() - SFFT_HEADER_LEN;
        if actual_payload < payload_len {
            return Err(ProtocolError::LengthMismatch {
                declared: payload_len,
                actual: actual_payload,
            });
        }
        let center_freq_hz = f64::from_le_bytes(slice8(bytes, 8));
        let sample_rate_hz = f64::from_le_bytes(slice8(bytes, 16));
        let min_db = f32::from_le_bytes(slice4(bytes, 24));
        let max_db = f32::from_le_bytes(slice4(bytes, 28));
        let mut bins = Vec::with_capacity(bin_count);
        if is_u8 {
            if !min_db.is_finite() || !max_db.is_finite() || max_db <= min_db {
                return Err(ProtocolError::InvalidField {
                    tag: "SFFT",
                    field: "max_db",
                });
            }
            let scale = (max_db - min_db) / 255.0;
            for i in 0..bin_count {
                let byte = bytes[SFFT_HEADER_LEN + i];
                bins.push(min_db + f32::from(byte) * scale);
            }
        } else {
            for i in 0..bin_count {
                let off = SFFT_HEADER_LEN + i * 4;
                bins.push(f32::from_le_bytes(slice4(bytes, off)));
            }
        }
        Ok(Self {
            center_freq_hz,
            sample_rate_hz,
            min_db,
            max_db,
            bins,
        })
    }
}

/// Demodulated interleaved signed 16-bit PCM audio chunk (`SAUD`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaudFrame {
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub frames: u16,
    pub seq: u32,
    pub pcm: Vec<i16>,
}

impl SaudFrame {
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        if self.channels == 0 || self.frames == 0 {
            return Err(ProtocolError::EmptyPayload("SAUD"));
        }
        let expected_samples = (self.frames as usize)
            .checked_mul(self.channels as usize)
            .ok_or(ProtocolError::InvalidField {
                tag: "SAUD",
                field: "sample_count",
            })?;
        let declared_bytes =
            expected_samples
                .checked_mul(2)
                .ok_or(ProtocolError::InvalidField {
                    tag: "SAUD",
                    field: "sample_count",
                })?;
        if self.pcm.len() != expected_samples {
            let actual_bytes =
                self.pcm
                    .len()
                    .checked_mul(2)
                    .ok_or(ProtocolError::InvalidField {
                        tag: "SAUD",
                        field: "sample_count",
                    })?;
            return Err(ProtocolError::LengthMismatch {
                declared: declared_bytes,
                actual: actual_bytes,
            });
        }
        let total_len =
            SAUD_HEADER_LEN
                .checked_add(declared_bytes)
                .ok_or(ProtocolError::InvalidField {
                    tag: "SAUD",
                    field: "sample_count",
                })?;
        let mut out = Vec::with_capacity(total_len);
        out.extend_from_slice(b"SAUD");
        out.extend_from_slice(&self.sample_rate_hz.to_le_bytes());
        out.extend_from_slice(&self.channels.to_le_bytes());
        out.extend_from_slice(&self.frames.to_le_bytes());
        out.extend_from_slice(&self.seq.to_le_bytes());
        for &sample in &self.pcm {
            out.extend_from_slice(&sample.to_le_bytes());
        }
        Ok(out)
    }

    /// Validate that sample rate and dimensions are non-zero and match `pcm.len()`.
    /// Validate that metadata and all FFT bins are finite and physically sane.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.channels == 0 || self.frames == 0 {
            return Err(ProtocolError::EmptyPayload("SAUD"));
        }
        if self.sample_rate_hz == 0 {
            return Err(ProtocolError::InvalidField {
                tag: "SAUD",
                field: "sample_rate_hz",
            });
        }
        let expected_samples = (self.frames as usize)
            .checked_mul(self.channels as usize)
            .ok_or(ProtocolError::InvalidField {
                tag: "SAUD",
                field: "sample_count",
            })?;
        if self.pcm.len() != expected_samples {
            let declared = expected_samples
                .checked_mul(2)
                .ok_or(ProtocolError::InvalidField {
                    tag: "SAUD",
                    field: "sample_count",
                })?;
            let actual = self
                .pcm
                .len()
                .checked_mul(2)
                .ok_or(ProtocolError::InvalidField {
                    tag: "SAUD",
                    field: "sample_count",
                })?;
            return Err(ProtocolError::LengthMismatch { declared, actual });
        }
        Ok(())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < SAUD_HEADER_LEN {
            return Err(ProtocolError::TooShort {
                expected: SAUD_HEADER_LEN,
                actual: bytes.len(),
            });
        }
        check_magic(bytes, *b"SAUD")?;
        let sample_rate_hz = u32::from_le_bytes(slice4(bytes, 4));
        let channels = u16::from_le_bytes(slice2(bytes, 8));
        let frames = u16::from_le_bytes(slice2(bytes, 10));
        let seq = u32::from_le_bytes(slice4(bytes, 12));
        if channels == 0 || frames == 0 {
            return Err(ProtocolError::EmptyPayload("SAUD"));
        }
        let sample_count = (frames as usize).checked_mul(channels as usize).ok_or(
            ProtocolError::InvalidField {
                tag: "SAUD",
                field: "sample_count",
            },
        )?;
        let payload_len = sample_count
            .checked_mul(2)
            .ok_or(ProtocolError::InvalidField {
                tag: "SAUD",
                field: "sample_count",
            })?;
        let actual_payload = bytes.len() - SAUD_HEADER_LEN;
        if actual_payload < payload_len {
            return Err(ProtocolError::LengthMismatch {
                declared: payload_len,
                actual: actual_payload,
            });
        }
        let mut pcm = Vec::with_capacity(sample_count);
        for i in 0..sample_count {
            let off = SAUD_HEADER_LEN + i * 2;
            pcm.push(i16::from_le_bytes(slice2(bytes, off)));
        }
        Ok(Self {
            sample_rate_hz,
            channels,
            frames,
            seq,
            pcm,
        })
    }

    /// Decode an `SAUD` frame strictly: rejects trailing bytes and zero `sample_rate_hz`.
    pub fn decode_strict(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let frame = Self::decode(bytes)?;
        let expected_payload =
            frame
                .pcm
                .len()
                .checked_mul(2)
                .ok_or(ProtocolError::InvalidField {
                    tag: "SAUD",
                    field: "sample_count",
                })?;
        let actual_payload = bytes.len() - SAUD_HEADER_LEN;
        if actual_payload != expected_payload {
            return Err(ProtocolError::LengthMismatch {
                declared: expected_payload,
                actual: actual_payload,
            });
        }
        frame.validate()?;
        Ok(frame)
    }
}

/// Signal meter / peak / clipping / VFO SNR telemetry (`SMTR`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SmtrFrame {
    pub peak_mag: f32,
    pub rms_dbfs: f32,
    pub clip_ratio: f32,
    pub vfo_snr_db: f32,
}

impl SmtrFrame {
    pub fn encode(self) -> [u8; SMTR_PACKET_LEN] {
        let mut out = [0u8; SMTR_PACKET_LEN];
        out[0..4].copy_from_slice(b"SMTR");
        out[4..8].copy_from_slice(&self.peak_mag.to_le_bytes());
        out[8..12].copy_from_slice(&self.rms_dbfs.to_le_bytes());
        out[12..16].copy_from_slice(&self.clip_ratio.to_le_bytes());
        out[16..20].copy_from_slice(&self.vfo_snr_db.to_le_bytes());
        out
    }

    /// Validate that all meter telemetry floats are finite.
    pub fn validate(self) -> Result<(), ProtocolError> {
        if !self.peak_mag.is_finite() {
            return Err(ProtocolError::InvalidField {
                tag: "SMTR",
                field: "peak_mag",
            });
        }
        if !self.rms_dbfs.is_finite() {
            return Err(ProtocolError::InvalidField {
                tag: "SMTR",
                field: "rms_dbfs",
            });
        }
        if !self.clip_ratio.is_finite() {
            return Err(ProtocolError::InvalidField {
                tag: "SMTR",
                field: "clip_ratio",
            });
        }
        if !self.vfo_snr_db.is_finite() {
            return Err(ProtocolError::InvalidField {
                tag: "SMTR",
                field: "vfo_snr_db",
            });
        }
        Ok(())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < SMTR_PACKET_LEN {
            return Err(ProtocolError::TooShort {
                expected: SMTR_PACKET_LEN,
                actual: bytes.len(),
            });
        }
        check_magic(bytes, *b"SMTR")?;
        Ok(Self {
            peak_mag: f32::from_le_bytes(slice4(bytes, 4)),
            rms_dbfs: f32::from_le_bytes(slice4(bytes, 8)),
            clip_ratio: f32::from_le_bytes(slice4(bytes, 12)),
            vfo_snr_db: f32::from_le_bytes(slice4(bytes, 16)),
        })
    }

    /// Decode an `SMTR` frame strictly: requires exact packet length and finite floats.
    pub fn decode_strict(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let frame = Self::decode(bytes)?;
        if bytes.len() != SMTR_PACKET_LEN {
            return Err(ProtocolError::LengthMismatch {
                declared: SMTR_PACKET_LEN - 4,
                actual: bytes.len() - 4,
            });
        }
        frame.validate()?;
        Ok(frame)
    }
}

/// Single I/Q constellation point.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct IqPoint {
    pub i: f32,
    pub q: f32,
}

/// Constellation / symbol scatter plot frame (`SCON`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SconFrame {
    pub snr_db: f32,
    pub flags: u32,
    pub points: Vec<IqPoint>,
}

impl SconFrame {
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        if self.points.is_empty() {
            return Err(ProtocolError::EmptyPayload("SCON"));
        }
        let count = u32::try_from(self.points.len()).map_err(|_| ProtocolError::InvalidField {
            tag: "SCON",
            field: "count",
        })?;
        let payload_len = self
            .points
            .len()
            .checked_mul(8)
            .ok_or(ProtocolError::InvalidField {
                tag: "SCON",
                field: "count",
            })?;
        let total_len =
            SCON_HEADER_LEN
                .checked_add(payload_len)
                .ok_or(ProtocolError::InvalidField {
                    tag: "SCON",
                    field: "count",
                })?;
        let mut out = Vec::with_capacity(total_len);
        out.extend_from_slice(b"SCON");
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&self.snr_db.to_le_bytes());
        out.extend_from_slice(&self.flags.to_le_bytes());
        for pt in &self.points {
            out.extend_from_slice(&pt.i.to_le_bytes());
            out.extend_from_slice(&pt.q.to_le_bytes());
        }
        Ok(out)
    }

    /// Validate that `snr_db` and all constellation I/Q points are finite.
    /// Validate that metadata and all FFT bins are finite and physically sane.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.points.is_empty() {
            return Err(ProtocolError::EmptyPayload("SCON"));
        }
        if !self.snr_db.is_finite() {
            return Err(ProtocolError::InvalidField {
                tag: "SCON",
                field: "snr_db",
            });
        }
        if self
            .points
            .iter()
            .any(|pt| !pt.i.is_finite() || !pt.q.is_finite())
        {
            return Err(ProtocolError::InvalidField {
                tag: "SCON",
                field: "points",
            });
        }
        Ok(())
    }

    /// Decode an `SCON` frame strictly: rejects trailing bytes and validates finite fields.
    pub fn decode_strict(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let frame = Self::decode(bytes)?;
        let expected_payload =
            frame
                .points
                .len()
                .checked_mul(8)
                .ok_or(ProtocolError::InvalidField {
                    tag: "SCON",
                    field: "count",
                })?;
        let actual_payload = bytes.len() - SCON_HEADER_LEN;
        if actual_payload != expected_payload {
            return Err(ProtocolError::LengthMismatch {
                declared: expected_payload,
                actual: actual_payload,
            });
        }
        frame.validate()?;
        Ok(frame)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < SCON_HEADER_LEN {
            return Err(ProtocolError::TooShort {
                expected: SCON_HEADER_LEN,
                actual: bytes.len(),
            });
        }
        check_magic(bytes, *b"SCON")?;
        let count = u32::from_le_bytes(slice4(bytes, 4)) as usize;
        if count == 0 {
            return Err(ProtocolError::EmptyPayload("SCON"));
        }
        let payload_len = count.checked_mul(8).ok_or(ProtocolError::InvalidField {
            tag: "SCON",
            field: "count",
        })?;
        let actual_payload = bytes.len() - SCON_HEADER_LEN;
        if actual_payload < payload_len {
            return Err(ProtocolError::LengthMismatch {
                declared: payload_len,
                actual: actual_payload,
            });
        }
        let snr_db = f32::from_le_bytes(slice4(bytes, 8));
        let flags = u32::from_le_bytes(slice4(bytes, 12));
        let mut points = Vec::with_capacity(count);
        for idx in 0..count {
            let off = SCON_HEADER_LEN + idx * 8;
            points.push(IqPoint {
                i: f32::from_le_bytes(slice4(bytes, off)),
                q: f32::from_le_bytes(slice4(bytes, off + 4)),
            });
        }
        Ok(Self {
            snr_db,
            flags,
            points,
        })
    }
}

/// Progressive weather-satellite imagery row/tile (`SIMG`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimgFrame {
    pub width: u32,
    pub row_index: u32,
    pub row_count: u32,
    /// Pixel channels (e.g. `1` for grayscale APT, `3` for RGB LRPT, `4` for RGBA).
    pub channels: u16,
    /// Format/status flags (e.g. bit 0 = final pass tile).
    pub flags: u16,
    pub seq: u32,
    pub timestamp_ms: u64,
    pub pixels: Vec<u8>,
}

impl SimgFrame {
    pub const FLAG_FINAL_TILE: u16 = 0x0001;

    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        if self.width == 0 || self.row_count == 0 || self.channels == 0 {
            return Err(ProtocolError::EmptyPayload("SIMG"));
        }
        let expected_len = self
            .expected_pixel_len()
            .ok_or(ProtocolError::InvalidField {
                tag: "SIMG",
                field: "dimensions",
            })?;
        if self.pixels.len() != expected_len {
            return Err(ProtocolError::LengthMismatch {
                declared: expected_len,
                actual: self.pixels.len(),
            });
        }
        let total_len =
            SIMG_HEADER_LEN
                .checked_add(expected_len)
                .ok_or(ProtocolError::InvalidField {
                    tag: "SIMG",
                    field: "dimensions",
                })?;
        let mut out = Vec::with_capacity(total_len);
        out.extend_from_slice(b"SIMG");
        out.extend_from_slice(&self.width.to_le_bytes());
        out.extend_from_slice(&self.row_index.to_le_bytes());
        out.extend_from_slice(&self.row_count.to_le_bytes());
        out.extend_from_slice(&self.channels.to_le_bytes());
        out.extend_from_slice(&self.flags.to_le_bytes());
        out.extend_from_slice(&self.seq.to_le_bytes());
        out.extend_from_slice(&self.timestamp_ms.to_le_bytes());
        out.extend_from_slice(&self.pixels);
        Ok(out)
    }

    /// Validate that tile dimensions are non-zero, do not overflow, and match `pixels.len()`.
    /// Validate that metadata and all FFT bins are finite and physically sane.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.width == 0 || self.row_count == 0 || self.channels == 0 {
            return Err(ProtocolError::EmptyPayload("SIMG"));
        }
        let expected_len = self
            .expected_pixel_len()
            .ok_or(ProtocolError::InvalidField {
                tag: "SIMG",
                field: "dimensions",
            })?;
        if self.pixels.len() != expected_len {
            return Err(ProtocolError::LengthMismatch {
                declared: expected_len,
                actual: self.pixels.len(),
            });
        }
        Ok(())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < SIMG_HEADER_LEN {
            return Err(ProtocolError::TooShort {
                expected: SIMG_HEADER_LEN,
                actual: bytes.len(),
            });
        }
        check_magic(bytes, *b"SIMG")?;
        let width = u32::from_le_bytes(slice4(bytes, 4));
        let row_index = u32::from_le_bytes(slice4(bytes, 8));
        let row_count = u32::from_le_bytes(slice4(bytes, 12));
        let channels = u16::from_le_bytes(slice2(bytes, 16));
        let flags = u16::from_le_bytes(slice2(bytes, 18));
        let seq = u32::from_le_bytes(slice4(bytes, 20));
        let timestamp_ms = u64::from_le_bytes(slice8(bytes, 24));
        if width == 0 || row_count == 0 || channels == 0 {
            return Err(ProtocolError::EmptyPayload("SIMG"));
        }
        let expected_len = (width as usize)
            .checked_mul(row_count as usize)
            .and_then(|px| px.checked_mul(channels as usize))
            .ok_or(ProtocolError::InvalidField {
                tag: "SIMG",
                field: "dimensions",
            })?;
        let actual_payload = bytes.len() - SIMG_HEADER_LEN;
        if actual_payload != expected_len {
            return Err(ProtocolError::LengthMismatch {
                declared: expected_len,
                actual: actual_payload,
            });
        }
        Ok(Self {
            width,
            row_index,
            row_count,
            channels,
            flags,
            seq,
            timestamp_ms,
            pixels: bytes[SIMG_HEADER_LEN..].to_vec(),
        })
    }

    /// Decode an `SIMG` frame strictly (same rules as [`Self::decode`]).
    pub fn decode_strict(bytes: &[u8]) -> Result<Self, ProtocolError> {
        Self::decode(bytes)
    }

    fn expected_pixel_len(&self) -> Option<usize> {
        (self.width as usize)
            .checked_mul(self.row_count as usize)?
            .checked_mul(self.channels as usize)
    }
}

/// Decoded binary frame across all five CQ / `SDRStudio` wire tags.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum WireFrame {
    Fft(SfftFrame),
    Audio(SaudFrame),
    Meter(SmtrFrame),
    Constellation(SconFrame),
    SatelliteImage(SimgFrame),
}

impl WireFrame {
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        match self {
            Self::Fft(f) => f.encode(),
            Self::Audio(a) => a.encode(),
            Self::Meter(m) => Ok(m.encode().to_vec()),
            Self::Constellation(c) => c.encode(),
            Self::SatelliteImage(i) => i.encode(),
        }
    }

    /// Validate the contained frame against strict finiteness and dimension rules.
    /// Validate that metadata and all FFT bins are finite and physically sane.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Fft(f) => f.validate(),
            Self::Audio(a) => a.validate(),
            Self::Meter(m) => m.validate(),
            Self::Constellation(c) => c.validate(),
            Self::SatelliteImage(i) => i.validate(),
        }
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < 4 {
            return Err(ProtocolError::TooShort {
                expected: 4,
                actual: bytes.len(),
            });
        }
        let tag = [bytes[0], bytes[1], bytes[2], bytes[3]];
        match &tag {
            b"SFFT" => Ok(Self::Fft(SfftFrame::decode(bytes)?)),
            b"SAUD" => Ok(Self::Audio(SaudFrame::decode(bytes)?)),
            b"SMTR" => Ok(Self::Meter(SmtrFrame::decode(bytes)?)),
            b"SCON" => Ok(Self::Constellation(SconFrame::decode(bytes)?)),
            b"SIMG" => Ok(Self::SatelliteImage(SimgFrame::decode(bytes)?)),
            other => Err(ProtocolError::UnknownTag(*other)),
        }
    }

    /// Decode any CQ binary frame strictly: rejects trailing bytes and validates contents.
    pub fn decode_strict(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < 4 {
            return Err(ProtocolError::TooShort {
                expected: 4,
                actual: bytes.len(),
            });
        }
        let tag = [bytes[0], bytes[1], bytes[2], bytes[3]];
        match &tag {
            b"SFFT" => Ok(Self::Fft(SfftFrame::decode_strict(bytes)?)),
            b"SAUD" => Ok(Self::Audio(SaudFrame::decode_strict(bytes)?)),
            b"SMTR" => Ok(Self::Meter(SmtrFrame::decode_strict(bytes)?)),
            b"SCON" => Ok(Self::Constellation(SconFrame::decode_strict(bytes)?)),
            b"SIMG" => Ok(Self::SatelliteImage(SimgFrame::decode_strict(bytes)?)),
            other => Err(ProtocolError::UnknownTag(*other)),
        }
    }
}

fn check_magic(bytes: &[u8], expected: [u8; 4]) -> Result<(), ProtocolError> {
    let found = [bytes[0], bytes[1], bytes[2], bytes[3]];
    if found != expected {
        return Err(ProtocolError::UnknownTag(found));
    }
    Ok(())
}

fn slice2(bytes: &[u8], start: usize) -> [u8; 2] {
    [bytes[start], bytes[start + 1]]
}

fn slice4(bytes: &[u8], start: usize) -> [u8; 4] {
    [
        bytes[start],
        bytes[start + 1],
        bytes[start + 2],
        bytes[start + 3],
    ]
}

fn slice8(bytes: &[u8], start: usize) -> [u8; 8] {
    [
        bytes[start],
        bytes[start + 1],
        bytes[start + 2],
        bytes[start + 3],
        bytes[start + 4],
        bytes[start + 5],
        bytes[start + 6],
        bytes[start + 7],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sfft_round_trip_matches_bridge_layout() {
        let frame = SfftFrame {
            center_freq_hz: 145_500_000.0,
            sample_rate_hz: 2_048_000.0,
            min_db: -120.0,
            max_db: -10.0,
            bins: vec![-95.5, -80.25, -42.0, -90.0],
        };
        let bytes = frame.encode().expect("encode sfft");
        assert_eq!(bytes.len(), 32 + 4 * 4);
        assert_eq!(&bytes[0..4], b"SFFT");
        assert_eq!(u32::from_le_bytes(slice4(&bytes, 4)), 4);
        assert!((f64::from_le_bytes(slice8(&bytes, 8)) - 145_500_000.0).abs() < f64::EPSILON);
        assert!((f64::from_le_bytes(slice8(&bytes, 16)) - 2_048_000.0).abs() < f64::EPSILON);
        assert!((f32::from_le_bytes(slice4(&bytes, 24)) - (-120.0)).abs() < f32::EPSILON);
        assert!((f32::from_le_bytes(slice4(&bytes, 28)) - (-10.0)).abs() < f32::EPSILON);

        let decoded = SfftFrame::decode(&bytes).expect("decode sfft");
        assert_eq!(decoded, frame);
        assert_eq!(WireFrame::decode(&bytes).unwrap(), WireFrame::Fft(frame));
    }

    #[test]
    fn saud_round_trip_matches_bridge_layout() {
        let frame = SaudFrame {
            sample_rate_hz: 48_000,
            channels: 2,
            frames: 3,
            seq: 99,
            pcm: vec![-1000, 1000, 0, 500, -500, 32767],
        };
        let bytes = frame.encode().expect("encode saud");
        assert_eq!(bytes.len(), 16 + 6 * 2);
        assert_eq!(&bytes[0..4], b"SAUD");
        assert_eq!(u32::from_le_bytes(slice4(&bytes, 4)), 48_000);
        assert_eq!(u16::from_le_bytes(slice2(&bytes, 8)), 2);
        assert_eq!(u16::from_le_bytes(slice2(&bytes, 10)), 3);
        assert_eq!(u32::from_le_bytes(slice4(&bytes, 12)), 99);

        let decoded = SaudFrame::decode(&bytes).expect("decode saud");
        assert_eq!(decoded, frame);
        assert_eq!(WireFrame::decode(&bytes).unwrap(), WireFrame::Audio(frame));
    }

    #[test]
    fn smtr_round_trip_matches_bridge_layout() {
        let frame = SmtrFrame {
            peak_mag: 0.75,
            rms_dbfs: -18.5,
            clip_ratio: 0.001,
            vfo_snr_db: 24.25,
        };
        let bytes = frame.encode();
        assert_eq!(bytes.len(), SMTR_PACKET_LEN);
        assert_eq!(&bytes[0..4], b"SMTR");
        let decoded = SmtrFrame::decode(&bytes).expect("decode smtr");
        assert_eq!(decoded, frame);
        assert_eq!(WireFrame::decode(&bytes).unwrap(), WireFrame::Meter(frame));
    }

    #[test]
    fn scon_round_trip_matches_bridge_layout() {
        let frame = SconFrame {
            snr_db: 14.5,
            flags: 3,
            points: vec![
                IqPoint { i: 0.707, q: 0.707 },
                IqPoint {
                    i: -0.707,
                    q: 0.707,
                },
            ],
        };
        let bytes = frame.encode().expect("encode scon");
        assert_eq!(bytes.len(), 16 + 2 * 8);
        assert_eq!(&bytes[0..4], b"SCON");
        let decoded = SconFrame::decode(&bytes).expect("decode scon");
        assert_eq!(decoded, frame);
        assert_eq!(
            WireFrame::decode(&bytes).unwrap(),
            WireFrame::Constellation(frame)
        );
    }

    #[test]
    fn simg_round_trip() {
        let frame = SimgFrame {
            width: 4,
            row_index: 12,
            row_count: 2,
            channels: 3,
            flags: SimgFrame::FLAG_FINAL_TILE,
            seq: 55,
            timestamp_ms: 1_735_150_000_000,
            pixels: (0..24u8).collect(),
        };
        let bytes = frame.encode().expect("encode simg");
        assert_eq!(bytes.len(), SIMG_HEADER_LEN + 24);
        assert_eq!(&bytes[0..4], b"SIMG");
        let decoded = SimgFrame::decode(&bytes).expect("decode simg");
        assert_eq!(decoded, frame);
        assert_eq!(
            WireFrame::decode(&bytes).unwrap(),
            WireFrame::SatelliteImage(frame)
        );
    }

    #[test]
    fn rejects_malformed_and_truncated_frames() {
        assert_eq!(
            WireFrame::decode(&[0u8; 2]),
            Err(ProtocolError::TooShort {
                expected: 4,
                actual: 2
            })
        );
        assert_eq!(
            WireFrame::decode(b"XXXX1234"),
            Err(ProtocolError::UnknownTag(*b"XXXX"))
        );

        let mut short_sfft = vec![0u8; SFFT_HEADER_LEN];
        short_sfft[0..4].copy_from_slice(b"SFFT");
        short_sfft[4..8].copy_from_slice(&10u32.to_le_bytes());
        assert_eq!(
            SfftFrame::decode(&short_sfft),
            Err(ProtocolError::LengthMismatch {
                declared: 40,
                actual: 0
            })
        );

        let mut zero_saud = vec![0u8; SAUD_HEADER_LEN];
        zero_saud[0..4].copy_from_slice(b"SAUD");
        assert_eq!(
            SaudFrame::decode(&zero_saud),
            Err(ProtocolError::EmptyPayload("SAUD"))
        );

        assert_eq!(
            SmtrFrame::decode(&[0u8; 10]),
            Err(ProtocolError::TooShort {
                expected: SMTR_PACKET_LEN,
                actual: 10
            })
        );

        let mut short_scon = vec![0u8; SCON_HEADER_LEN + 4];
        short_scon[0..4].copy_from_slice(b"SCON");
        short_scon[4..8].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(
            SconFrame::decode(&short_scon),
            Err(ProtocolError::LengthMismatch {
                declared: 16,
                actual: 4
            })
        );

        let mut bad_simg = vec![0u8; SIMG_HEADER_LEN + 3];
        bad_simg[0..4].copy_from_slice(b"SIMG");
        bad_simg[4..8].copy_from_slice(&4u32.to_le_bytes());
        bad_simg[12..16].copy_from_slice(&1u32.to_le_bytes());
        bad_simg[16..18].copy_from_slice(&1u16.to_le_bytes());
        assert_eq!(
            SimgFrame::decode(&bad_simg),
            Err(ProtocolError::LengthMismatch {
                declared: 4,
                actual: 3
            })
        );
    }

    #[test]
    fn sfft_non_finite_floats_round_trip_bits() {
        let frame = SfftFrame {
            center_freq_hz: f64::NAN,
            sample_rate_hz: f64::INFINITY,
            min_db: f32::NEG_INFINITY,
            max_db: -0.0_f32,
            bins: vec![
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                -0.0_f32,
                0.0_f32,
            ],
        };
        let bytes = frame.encode().expect("encode non-finite sfft");
        let decoded = SfftFrame::decode(&bytes).expect("decode non-finite sfft");
        assert!(decoded.center_freq_hz.is_nan());
        assert_eq!(decoded.sample_rate_hz.to_bits(), f64::INFINITY.to_bits());
        assert_eq!(decoded.min_db.to_bits(), f32::NEG_INFINITY.to_bits());
        assert_eq!(decoded.max_db.to_bits(), (-0.0_f32).to_bits());
        assert_eq!(decoded.bins.len(), frame.bins.len());
        for (got, expected) in decoded.bins.iter().zip(&frame.bins) {
            assert_eq!(got.to_bits(), expected.to_bits());
        }
    }

    #[test]
    fn sfft_boundary_and_overflow_cases() {
        let empty = SfftFrame {
            center_freq_hz: 100.0,
            sample_rate_hz: 200.0,
            min_db: -100.0,
            max_db: 0.0,
            bins: Vec::new(),
        };
        assert_eq!(empty.encode(), Err(ProtocolError::EmptyPayload("SFFT")));

        for len in 0..SFFT_HEADER_LEN {
            assert_eq!(
                SfftFrame::decode(&vec![0u8; len]),
                Err(ProtocolError::TooShort {
                    expected: SFFT_HEADER_LEN,
                    actual: len,
                })
            );
        }

        let mut wrong_magic = vec![0u8; SFFT_HEADER_LEN];
        wrong_magic[0..4].copy_from_slice(b"SAUD");
        assert_eq!(
            SfftFrame::decode(&wrong_magic),
            Err(ProtocolError::UnknownTag(*b"SAUD"))
        );

        let mut zero_bins = vec![0u8; SFFT_HEADER_LEN];
        zero_bins[0..4].copy_from_slice(b"SFFT");
        assert_eq!(
            SfftFrame::decode(&zero_bins),
            Err(ProtocolError::EmptyPayload("SFFT"))
        );

        // Max u32 bin_count must fail cleanly without allocating or panicking.
        let mut max_bins = vec![0u8; SFFT_HEADER_LEN];
        max_bins[0..4].copy_from_slice(b"SFFT");
        max_bins[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            SfftFrame::decode(&max_bins),
            Err(ProtocolError::LengthMismatch { actual: 0, .. }
                | ProtocolError::InvalidField {
                    tag: "SFFT",
                    field: "bin_count",
                })
        ));

        // Trailing bytes are tolerated by SFFT decode (reads declared bin_count).
        let mut one_bin_extra = SfftFrame {
            center_freq_hz: 1.0,
            sample_rate_hz: 2.0,
            min_db: -10.0,
            max_db: 10.0,
            bins: vec![-5.0],
        }
        .encode()
        .expect("encode sfft");
        one_bin_extra.push(0xAA);
        let decoded = SfftFrame::decode(&one_bin_extra).expect("trailing byte tolerated");
        assert_eq!(decoded.bins, vec![-5.0]);

        // Truncated by 1 byte fails.
        let short_by_one = &one_bin_extra[..SFFT_HEADER_LEN + 3];
        assert_eq!(
            SfftFrame::decode(short_by_one),
            Err(ProtocolError::LengthMismatch {
                declared: 4,
                actual: 3,
            })
        );
    }

    #[test]
    fn saud_boundary_and_overflow_cases() {
        let extremes = SaudFrame {
            sample_rate_hz: u32::MAX,
            channels: 2,
            frames: 2,
            seq: u32::MAX,
            pcm: vec![i16::MIN, 0, i16::MAX, -1],
        };
        let wire = extremes.encode().expect("encode saud extremes");
        assert_eq!(SaudFrame::decode(&wire).expect("decode saud"), extremes);

        let zero_frames = SaudFrame {
            sample_rate_hz: 48_000,
            channels: 2,
            frames: 0,
            seq: 0,
            pcm: Vec::new(),
        };
        assert_eq!(
            zero_frames.encode(),
            Err(ProtocolError::EmptyPayload("SAUD"))
        );

        let mismatched = SaudFrame {
            sample_rate_hz: 48_000,
            channels: 2,
            frames: 2,
            seq: 0,
            pcm: vec![1, 2, 3],
        };
        assert_eq!(
            mismatched.encode(),
            Err(ProtocolError::LengthMismatch {
                declared: 8,
                actual: 6,
            })
        );

        // Max u16 dimensions must not overflow or panic on encode or decode.
        let huge_encode = SaudFrame {
            sample_rate_hz: 48_000,
            channels: u16::MAX,
            frames: u16::MAX,
            seq: 0,
            pcm: Vec::new(),
        };
        assert!(matches!(
            huge_encode.encode(),
            Err(ProtocolError::LengthMismatch { actual: 0, .. }
                | ProtocolError::InvalidField {
                    tag: "SAUD",
                    field: "sample_count",
                })
        ));

        for len in 0..SAUD_HEADER_LEN {
            assert_eq!(
                SaudFrame::decode(&vec![0u8; len]),
                Err(ProtocolError::TooShort {
                    expected: SAUD_HEADER_LEN,
                    actual: len,
                })
            );
        }

        let mut wrong_magic = vec![0u8; SAUD_HEADER_LEN];
        wrong_magic[0..4].copy_from_slice(b"SFFT");
        assert_eq!(
            SaudFrame::decode(&wrong_magic),
            Err(ProtocolError::UnknownTag(*b"SFFT"))
        );

        let mut zero_ch = vec![0u8; SAUD_HEADER_LEN];
        zero_ch[0..4].copy_from_slice(b"SAUD");
        zero_ch[10..12].copy_from_slice(&4u16.to_le_bytes());
        assert_eq!(
            SaudFrame::decode(&zero_ch),
            Err(ProtocolError::EmptyPayload("SAUD"))
        );

        let mut max_dims = vec![0u8; SAUD_HEADER_LEN];
        max_dims[0..4].copy_from_slice(b"SAUD");
        max_dims[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
        max_dims[10..12].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(matches!(
            SaudFrame::decode(&max_dims),
            Err(ProtocolError::LengthMismatch { actual: 0, .. }
                | ProtocolError::InvalidField {
                    tag: "SAUD",
                    field: "sample_count",
                })
        ));

        let truncated = &wire[..wire.len() - 1];
        assert_eq!(
            SaudFrame::decode(truncated),
            Err(ProtocolError::LengthMismatch {
                declared: 8,
                actual: 7,
            })
        );
    }

    #[test]
    fn smtr_non_finite_and_boundary_cases() {
        let frame = SmtrFrame {
            peak_mag: f32::NAN,
            rms_dbfs: f32::NEG_INFINITY,
            clip_ratio: f32::INFINITY,
            vfo_snr_db: -0.0_f32,
        };
        let wire = frame.encode();
        let decoded = SmtrFrame::decode(&wire).expect("decode non-finite smtr");
        assert!(decoded.peak_mag.is_nan());
        assert_eq!(decoded.rms_dbfs.to_bits(), f32::NEG_INFINITY.to_bits());
        assert_eq!(decoded.clip_ratio.to_bits(), f32::INFINITY.to_bits());
        assert_eq!(decoded.vfo_snr_db.to_bits(), (-0.0_f32).to_bits());

        for len in 0..SMTR_PACKET_LEN {
            assert_eq!(
                SmtrFrame::decode(&vec![0u8; len]),
                Err(ProtocolError::TooShort {
                    expected: SMTR_PACKET_LEN,
                    actual: len,
                })
            );
        }

        let mut wrong_magic = [0u8; SMTR_PACKET_LEN];
        wrong_magic[0..4].copy_from_slice(b"SCON");
        assert_eq!(
            SmtrFrame::decode(&wrong_magic),
            Err(ProtocolError::UnknownTag(*b"SCON"))
        );

        let mut extra = wire.to_vec();
        extra.push(0x42);
        let decoded_extra = SmtrFrame::decode(&extra).expect("trailing byte tolerated");
        assert_eq!(decoded_extra.vfo_snr_db.to_bits(), (-0.0_f32).to_bits());
    }

    #[test]
    fn scon_non_finite_and_boundary_cases() {
        let frame = SconFrame {
            snr_db: f32::NAN,
            flags: u32::MAX,
            points: vec![
                IqPoint {
                    i: f32::INFINITY,
                    q: f32::NEG_INFINITY,
                },
                IqPoint {
                    i: f32::NAN,
                    q: -0.0_f32,
                },
            ],
        };
        let wire = frame.encode().expect("encode non-finite scon");
        let decoded = SconFrame::decode(&wire).expect("decode non-finite scon");
        assert!(decoded.snr_db.is_nan());
        assert_eq!(decoded.flags, u32::MAX);
        assert_eq!(decoded.points[0].i.to_bits(), f32::INFINITY.to_bits());
        assert_eq!(decoded.points[0].q.to_bits(), f32::NEG_INFINITY.to_bits());
        assert!(decoded.points[1].i.is_nan());
        assert_eq!(decoded.points[1].q.to_bits(), (-0.0_f32).to_bits());

        let empty = SconFrame {
            snr_db: 0.0,
            flags: 0,
            points: Vec::new(),
        };
        assert_eq!(empty.encode(), Err(ProtocolError::EmptyPayload("SCON")));

        for len in 0..SCON_HEADER_LEN {
            assert_eq!(
                SconFrame::decode(&vec![0u8; len]),
                Err(ProtocolError::TooShort {
                    expected: SCON_HEADER_LEN,
                    actual: len,
                })
            );
        }

        let mut wrong_magic = vec![0u8; SCON_HEADER_LEN];
        wrong_magic[0..4].copy_from_slice(b"SIMG");
        assert_eq!(
            SconFrame::decode(&wrong_magic),
            Err(ProtocolError::UnknownTag(*b"SIMG"))
        );

        let mut zero_count = vec![0u8; SCON_HEADER_LEN];
        zero_count[0..4].copy_from_slice(b"SCON");
        assert_eq!(
            SconFrame::decode(&zero_count),
            Err(ProtocolError::EmptyPayload("SCON"))
        );

        let mut max_count = vec![0u8; SCON_HEADER_LEN];
        max_count[0..4].copy_from_slice(b"SCON");
        max_count[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            SconFrame::decode(&max_count),
            Err(ProtocolError::LengthMismatch { actual: 0, .. }
                | ProtocolError::InvalidField {
                    tag: "SCON",
                    field: "count",
                })
        ));

        let truncated = &wire[..SCON_HEADER_LEN + 7];
        assert_eq!(
            SconFrame::decode(truncated),
            Err(ProtocolError::LengthMismatch {
                declared: 16,
                actual: 7,
            })
        );
    }

    #[test]
    fn simg_boundary_cases() {
        let max_meta = SimgFrame {
            width: 1,
            row_index: u32::MAX,
            row_count: 1,
            channels: 1,
            flags: u16::MAX,
            seq: u32::MAX,
            timestamp_ms: u64::MAX,
            pixels: vec![0xAB],
        };
        let wire = max_meta.encode().expect("encode simg max metadata");
        assert_eq!(SimgFrame::decode(&wire).expect("decode simg"), max_meta);

        // Zero-length dimensions fail on both encode and decode.
        for (w, h, ch) in [(0, 4, 3), (4, 0, 3), (4, 4, 0)] {
            let frame = SimgFrame {
                width: w,
                row_index: 0,
                row_count: h,
                channels: ch,
                flags: 0,
                seq: 0,
                timestamp_ms: 0,
                pixels: Vec::new(),
            };
            assert_eq!(frame.encode(), Err(ProtocolError::EmptyPayload("SIMG")));

            let mut buf = vec![0u8; SIMG_HEADER_LEN];
            buf[0..4].copy_from_slice(b"SIMG");
            buf[4..8].copy_from_slice(&w.to_le_bytes());
            buf[12..16].copy_from_slice(&h.to_le_bytes());
            buf[16..18].copy_from_slice(&ch.to_le_bytes());
            assert_eq!(
                SimgFrame::decode(&buf),
                Err(ProtocolError::EmptyPayload("SIMG"))
            );
        }

        for len in 0..SIMG_HEADER_LEN {
            assert_eq!(
                SimgFrame::decode(&vec![0u8; len]),
                Err(ProtocolError::TooShort {
                    expected: SIMG_HEADER_LEN,
                    actual: len,
                })
            );
        }

        let mut wrong_magic = vec![0u8; SIMG_HEADER_LEN];
        wrong_magic[0..4].copy_from_slice(b"SMTR");
        assert_eq!(
            SimgFrame::decode(&wrong_magic),
            Err(ProtocolError::UnknownTag(*b"SMTR"))
        );

        // Trailing extra byte is rejected for SIMG (strict equality).
        let mut with_extra = wire;
        with_extra.push(0xFF);
        assert_eq!(
            SimgFrame::decode(&with_extra),
            Err(ProtocolError::LengthMismatch {
                declared: 1,
                actual: 2,
            })
        );
    }

    #[test]
    fn simg_mul_overflow_cases() {
        // Integer multiplication overflow in width * row_count * channels.
        for (w, h, ch) in [
            (u32::MAX, u32::MAX, 2u16),
            (u32::MAX, u32::MAX, u16::MAX),
            (1u32 << 31, 1u32 << 31, 4u16),
        ] {
            let frame = SimgFrame {
                width: w,
                row_index: 0,
                row_count: h,
                channels: ch,
                flags: 0,
                seq: 0,
                timestamp_ms: 0,
                pixels: Vec::new(),
            };
            assert_eq!(
                frame.encode(),
                Err(ProtocolError::InvalidField {
                    tag: "SIMG",
                    field: "dimensions",
                })
            );

            let mut buf = vec![0u8; SIMG_HEADER_LEN];
            buf[0..4].copy_from_slice(b"SIMG");
            buf[4..8].copy_from_slice(&w.to_le_bytes());
            buf[12..16].copy_from_slice(&h.to_le_bytes());
            buf[16..18].copy_from_slice(&ch.to_le_bytes());
            assert_eq!(
                SimgFrame::decode(&buf),
                Err(ProtocolError::InvalidField {
                    tag: "SIMG",
                    field: "dimensions",
                })
            );
        }

        // (u32::MAX, u32::MAX, 0): zero-dimension check runs before mul, so EmptyPayload on all platforms.
        let mut zero_ch_max_dims = vec![0u8; SIMG_HEADER_LEN];
        zero_ch_max_dims[0..4].copy_from_slice(b"SIMG");
        zero_ch_max_dims[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        zero_ch_max_dims[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            SimgFrame::decode(&zero_ch_max_dims),
            Err(ProtocolError::EmptyPayload("SIMG"))
        );

        // Large non-overflowing dimension fails with LengthMismatch without allocation.
        let mut large_valid_dims = vec![0u8; SIMG_HEADER_LEN];
        large_valid_dims[0..4].copy_from_slice(b"SIMG");
        large_valid_dims[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        large_valid_dims[12..16].copy_from_slice(&1u32.to_le_bytes());
        large_valid_dims[16..18].copy_from_slice(&1u16.to_le_bytes());
        assert_eq!(
            SimgFrame::decode(&large_valid_dims),
            Err(ProtocolError::LengthMismatch {
                declared: u32::MAX as usize,
                actual: 0,
            })
        );
    }

    #[test]
    fn wire_frame_encode_round_trips_and_rejects_short_or_bad_tags() {
        let frames = vec![
            WireFrame::Fft(SfftFrame {
                center_freq_hz: 145_500_000.0,
                sample_rate_hz: 2_048_000.0,
                min_db: -110.0,
                max_db: -20.0,
                bins: vec![-80.0, -70.0],
            }),
            WireFrame::Audio(SaudFrame {
                sample_rate_hz: 48_000,
                channels: 1,
                frames: 2,
                seq: 1,
                pcm: vec![-100, 100],
            }),
            WireFrame::Meter(SmtrFrame {
                peak_mag: 0.5,
                rms_dbfs: -20.0,
                clip_ratio: 0.0,
                vfo_snr_db: 12.0,
            }),
            WireFrame::Constellation(SconFrame {
                snr_db: 9.5,
                flags: 0,
                points: vec![IqPoint { i: 1.0, q: 0.0 }],
            }),
            WireFrame::SatelliteImage(SimgFrame {
                width: 2,
                row_index: 0,
                row_count: 1,
                channels: 1,
                flags: 0,
                seq: 2,
                timestamp_ms: 1234,
                pixels: vec![10, 20],
            }),
        ];
        for frame in frames {
            let wire = frame.encode().expect("encode wireframe");
            assert_eq!(WireFrame::decode(&wire).expect("decode wireframe"), frame);
        }

        for len in 0..4 {
            assert_eq!(
                WireFrame::decode(&vec![0u8; len]),
                Err(ProtocolError::TooShort {
                    expected: 4,
                    actual: len,
                })
            );
        }
        assert_eq!(
            WireFrame::decode(b"sfft\x00\x00"),
            Err(ProtocolError::UnknownTag(*b"sfft"))
        );

        let empty_fft = WireFrame::Fft(SfftFrame {
            center_freq_hz: 0.0,
            sample_rate_hz: 0.0,
            min_db: 0.0,
            max_db: 0.0,
            bins: Vec::new(),
        });
        assert_eq!(empty_fft.encode(), Err(ProtocolError::EmptyPayload("SFFT")));
    }

    #[test]
    fn sfft_decode_strict_rejects_non_finite_invalid_and_trailing_bytes() {
        let valid_sfft = SfftFrame {
            center_freq_hz: 145_500_000.0,
            sample_rate_hz: 2_048_000.0,
            min_db: -120.0,
            max_db: -10.0,
            bins: vec![-90.0, -80.0],
        };
        let mut sfft_bytes = valid_sfft.encode().expect("encode sfft");
        assert_eq!(
            SfftFrame::decode_strict(&sfft_bytes).expect("strict sfft"),
            valid_sfft
        );
        assert_eq!(
            WireFrame::decode_strict(&sfft_bytes).expect("strict wireframe sfft"),
            WireFrame::Fft(valid_sfft.clone())
        );
        sfft_bytes.push(0x00);
        assert_eq!(
            SfftFrame::decode_strict(&sfft_bytes),
            Err(ProtocolError::LengthMismatch {
                declared: 8,
                actual: 9,
            })
        );
        let bad_sffts = [
            (
                SfftFrame {
                    center_freq_hz: -1.0,
                    ..valid_sfft.clone()
                },
                "center_freq_hz",
            ),
            (
                SfftFrame {
                    center_freq_hz: f64::NAN,
                    ..valid_sfft.clone()
                },
                "center_freq_hz",
            ),
            (
                SfftFrame {
                    sample_rate_hz: 0.0,
                    ..valid_sfft.clone()
                },
                "sample_rate_hz",
            ),
            (
                SfftFrame {
                    sample_rate_hz: f64::INFINITY,
                    ..valid_sfft.clone()
                },
                "sample_rate_hz",
            ),
            (
                SfftFrame {
                    min_db: f32::NEG_INFINITY,
                    ..valid_sfft.clone()
                },
                "min_db",
            ),
            (
                SfftFrame {
                    min_db: -10.0,
                    max_db: -20.0,
                    ..valid_sfft.clone()
                },
                "max_db",
            ),
            (
                SfftFrame {
                    bins: vec![-50.0, f32::NAN],
                    ..valid_sfft
                },
                "bins",
            ),
        ];
        for (frame, expected_field) in bad_sffts {
            let wire = frame.encode().expect("encode raw");
            assert_eq!(
                SfftFrame::decode_strict(&wire),
                Err(ProtocolError::InvalidField {
                    tag: "SFFT",
                    field: expected_field,
                })
            );
        }
    }

    #[test]
    fn saud_decode_strict_rejects_trailing_bytes_and_zero_sample_rate() {
        let valid_saud = SaudFrame {
            sample_rate_hz: 48_000,
            channels: 1,
            frames: 2,
            seq: 1,
            pcm: vec![1, -1],
        };
        let mut saud_bytes = valid_saud.encode().expect("encode saud");
        assert_eq!(
            SaudFrame::decode_strict(&saud_bytes).expect("strict saud"),
            valid_saud
        );
        saud_bytes.push(0xAA);
        assert_eq!(
            SaudFrame::decode_strict(&saud_bytes),
            Err(ProtocolError::LengthMismatch {
                declared: 4,
                actual: 5,
            })
        );
        let zero_rate_saud = SaudFrame {
            sample_rate_hz: 0,
            ..valid_saud
        };
        assert_eq!(
            SaudFrame::decode_strict(&zero_rate_saud.encode().expect("encode zero rate")),
            Err(ProtocolError::InvalidField {
                tag: "SAUD",
                field: "sample_rate_hz",
            })
        );
    }

    #[test]
    fn smtr_decode_strict_rejects_non_finite_and_trailing_bytes() {
        let valid_smtr = SmtrFrame {
            peak_mag: 0.5,
            rms_dbfs: -20.0,
            clip_ratio: 0.0,
            vfo_snr_db: 12.0,
        };
        let mut smtr_bytes = valid_smtr.encode().to_vec();
        assert_eq!(
            SmtrFrame::decode_strict(&smtr_bytes).expect("strict smtr"),
            valid_smtr
        );
        smtr_bytes.push(0x01);
        assert_eq!(
            SmtrFrame::decode_strict(&smtr_bytes),
            Err(ProtocolError::LengthMismatch {
                declared: 16,
                actual: 17,
            })
        );
        for (frame, field) in [
            (
                SmtrFrame {
                    peak_mag: f32::NAN,
                    ..valid_smtr
                },
                "peak_mag",
            ),
            (
                SmtrFrame {
                    rms_dbfs: f32::NEG_INFINITY,
                    ..valid_smtr
                },
                "rms_dbfs",
            ),
            (
                SmtrFrame {
                    clip_ratio: f32::INFINITY,
                    ..valid_smtr
                },
                "clip_ratio",
            ),
            (
                SmtrFrame {
                    vfo_snr_db: f32::NAN,
                    ..valid_smtr
                },
                "vfo_snr_db",
            ),
        ] {
            assert_eq!(
                SmtrFrame::decode_strict(&frame.encode()),
                Err(ProtocolError::InvalidField { tag: "SMTR", field })
            );
        }
    }

    #[test]
    fn scon_and_simg_decode_strict_reject_non_finite_and_trailing_bytes() {
        let valid_scon = SconFrame {
            snr_db: 10.0,
            flags: 0,
            points: vec![IqPoint { i: 0.7, q: -0.7 }],
        };
        let mut scon_bytes = valid_scon.encode().expect("encode scon");
        assert_eq!(
            SconFrame::decode_strict(&scon_bytes).expect("strict scon"),
            valid_scon
        );
        scon_bytes.push(0xFF);
        assert_eq!(
            SconFrame::decode_strict(&scon_bytes),
            Err(ProtocolError::LengthMismatch {
                declared: 8,
                actual: 9,
            })
        );
        let bad_snr = SconFrame {
            snr_db: f32::INFINITY,
            ..valid_scon.clone()
        };
        assert_eq!(
            SconFrame::decode_strict(&bad_snr.encode().expect("encode bad snr")),
            Err(ProtocolError::InvalidField {
                tag: "SCON",
                field: "snr_db",
            })
        );
        let bad_pt = SconFrame {
            points: vec![IqPoint {
                i: 0.0,
                q: f32::NAN,
            }],
            ..valid_scon
        };
        assert_eq!(
            SconFrame::decode_strict(&bad_pt.encode().expect("encode bad pt")),
            Err(ProtocolError::InvalidField {
                tag: "SCON",
                field: "points",
            })
        );

        assert_eq!(
            WireFrame::decode_strict(&[1, 2]),
            Err(ProtocolError::TooShort {
                expected: 4,
                actual: 2,
            })
        );
        assert_eq!(
            WireFrame::decode_strict(b"BAD!"),
            Err(ProtocolError::UnknownTag(*b"BAD!"))
        );

        let bad_simg = WireFrame::SatelliteImage(SimgFrame {
            width: 2,
            row_index: 0,
            row_count: 1,
            channels: 1,
            flags: 0,
            seq: 0,
            timestamp_ms: 0,
            pixels: vec![0u8; 1],
        });
        assert_eq!(
            bad_simg.validate(),
            Err(ProtocolError::LengthMismatch {
                declared: 2,
                actual: 1,
            })
        );
    }

    #[test]
    fn sfft_u8_round_trip_saturation_and_canonical_vector() {
        let frame = SfftFrame {
            center_freq_hz: 145_500_000.0,
            sample_rate_hz: 2_048_000.0,
            min_db: -110.0,
            max_db: -10.0,
            bins: vec![-120.0, -60.0, -10.0, 5.0],
        };
        let bytes = frame.encode_u8().expect("encode sfft u8");
        assert_eq!(bytes.len(), SFFT_HEADER_LEN + 4);
        assert_eq!(&bytes[0..4], b"SFFT");
        assert_eq!(u32::from_le_bytes(slice4(&bytes, 4)), SFFT_FLAG_U8 | 4);
        // Quantized bytes: -120 -> 0 (sat), -60 -> 128 (0.5 * 255 rounded), -10 -> 255, 5 -> 255 (sat)
        assert_eq!(&bytes[SFFT_HEADER_LEN..], &[0, 128, 255, 255]);

        let decoded = SfftFrame::decode(&bytes).expect("decode sfft u8");
        let strict = SfftFrame::decode_strict(&bytes).expect("decode_strict sfft u8");
        assert_eq!(decoded, strict);
        assert_eq!(decoded.bins.len(), 4);
        assert!((decoded.bins[0] - (-110.0)).abs() < 1e-4);
        assert!((decoded.bins[2] - (-10.0)).abs() < 1e-4);
        assert!((decoded.bins[3] - (-10.0)).abs() < 1e-4);

        let max_err = (frame.max_db - frame.min_db) / 510.0 + 1e-4;
        assert!((decoded.bins[1] - (-60.0)).abs() <= max_err);

        // Non-finite bin saturates to 0.
        let non_finite = SfftFrame {
            bins: vec![f32::NAN, f32::INFINITY, f32::NEG_INFINITY],
            ..frame.clone()
        };
        let nf_bytes = non_finite.encode_u8().expect("encode non-finite u8");
        assert_eq!(&nf_bytes[SFFT_HEADER_LEN..], &[0, 0, 0]);

        // Reject invalid encode_u8 bounds.
        let bad_bounds = SfftFrame {
            min_db: -10.0,
            max_db: -10.0,
            ..frame.clone()
        };
        assert_eq!(
            bad_bounds.encode_u8(),
            Err(ProtocolError::InvalidField {
                tag: "SFFT",
                field: "max_db",
            })
        );

        // Reject bin_count == 0 with u8 flag.
        let mut zero_u8 = vec![0u8; SFFT_HEADER_LEN];
        zero_u8[0..4].copy_from_slice(b"SFFT");
        zero_u8[4..8].copy_from_slice(&SFFT_FLAG_U8.to_le_bytes());
        assert_eq!(
            SfftFrame::decode(&zero_u8),
            Err(ProtocolError::EmptyPayload("SFFT"))
        );

        // Reject invalid min/max on decode.
        let mut bad_range = bytes.clone();
        bad_range[24..28].copy_from_slice(&(-10.0_f32).to_le_bytes());
        bad_range[28..32].copy_from_slice(&(-20.0_f32).to_le_bytes());
        assert_eq!(
            SfftFrame::decode(&bad_range),
            Err(ProtocolError::InvalidField {
                tag: "SFFT",
                field: "max_db",
            })
        );

        // Reject truncated u8 payload.
        assert_eq!(
            SfftFrame::decode(&bytes[..bytes.len() - 1]),
            Err(ProtocolError::LengthMismatch {
                declared: 4,
                actual: 3,
            })
        );

        // Reject trailing byte in decode_strict.
        let mut with_extra = bytes.clone();
        with_extra.push(0xAA);
        assert_eq!(
            SfftFrame::decode_strict(&with_extra),
            Err(ProtocolError::LengthMismatch {
                declared: 4,
                actual: 5,
            })
        );

        // Canonical 4-bin hex vector shared with JS tests.
        let mut hex = String::with_capacity(bytes.len() * 2);
        for b in &bytes {
            use std::fmt::Write;
            let _ = write!(hex, "{b:02x}");
        }
        assert_eq!(
            hex,
            "5346465404000080000000c04e58a1410000000000403f410000dcc2000020c10080ffff"
        );
    }
}
