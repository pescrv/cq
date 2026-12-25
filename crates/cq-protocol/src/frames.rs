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
        let mut out = Vec::with_capacity(SFFT_HEADER_LEN + payload_bytes);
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

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < SFFT_HEADER_LEN {
            return Err(ProtocolError::TooShort {
                expected: SFFT_HEADER_LEN,
                actual: bytes.len(),
            });
        }
        check_magic(bytes, *b"SFFT")?;
        let bin_count = u32::from_le_bytes(slice4(bytes, 4)) as usize;
        if bin_count == 0 {
            return Err(ProtocolError::EmptyPayload("SFFT"));
        }
        let payload_len = bin_count
            .checked_mul(4)
            .ok_or(ProtocolError::InvalidField {
                tag: "SFFT",
                field: "bin_count",
            })?;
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
        for i in 0..bin_count {
            let off = SFFT_HEADER_LEN + i * 4;
            bins.push(f32::from_le_bytes(slice4(bytes, off)));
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
        let expected_samples = (self.frames as usize) * (self.channels as usize);
        if expected_samples == 0 || self.pcm.len() != expected_samples {
            return Err(ProtocolError::LengthMismatch {
                declared: expected_samples * 2,
                actual: self.pcm.len() * 2,
            });
        }
        let mut out = Vec::with_capacity(SAUD_HEADER_LEN + expected_samples * 2);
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
        let sample_count = (frames as usize) * (channels as usize);
        if sample_count == 0 {
            return Err(ProtocolError::EmptyPayload("SAUD"));
        }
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
        let mut out = Vec::with_capacity(SCON_HEADER_LEN + payload_len);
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
        let expected_len = self
            .expected_pixel_len()
            .ok_or(ProtocolError::InvalidField {
                tag: "SIMG",
                field: "dimensions",
            })?;
        if expected_len == 0 || self.pixels.len() != expected_len {
            return Err(ProtocolError::LengthMismatch {
                declared: expected_len,
                actual: self.pixels.len(),
            });
        }
        let mut out = Vec::with_capacity(SIMG_HEADER_LEN + expected_len);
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
        let expected_len = (width as usize)
            .checked_mul(row_count as usize)
            .and_then(|px| px.checked_mul(channels as usize))
            .ok_or(ProtocolError::InvalidField {
                tag: "SIMG",
                field: "dimensions",
            })?;
        if expected_len == 0 {
            return Err(ProtocolError::EmptyPayload("SIMG"));
        }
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
}
