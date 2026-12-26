//! Standard `rtl_tcp` network SDR client (`RTL0` 12-byte handshake + 5-byte commands).

use std::fmt;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::time::Duration;

use cq_dsp::IqBlock;
use cq_protocol::{DeviceInfo, DeviceRole};

use crate::sigmf::cu8_to_complex;
use crate::{
    connect_tcp_with_timeout, rtlsdr_tuner_freq_bounds, validate_rtlsdr_sample_rate, HwError,
    SdrBackend, RTLSDR_DIRECT_SAMPLING_MAX_HZ,
};

/// Magic header sent by `rtl_tcp` servers during connection handshake.
pub const RTL_TCP_MAGIC: [u8; 4] = *b"RTL0";

/// Exact length of the `rtl_tcp` handshake header in bytes.
pub const RTL_TCP_HEADER_LEN: usize = 12;

/// Default read/write timeout for `rtl_tcp` TCP sockets.
pub const DEFAULT_RTL_TCP_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum number of complex samples accepted in a single `read_block` call.
const MAX_RTL_TCP_BLOCK_SAMPLES: usize = 8 * 1024 * 1024;

/// Tuner IC identifiers reported in bytes `4..8` of the `RTL0` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RtlTcpTunerType {
    Unknown,
    E4000,
    Fc0012,
    Fc0013,
    Fc2580,
    R820T,
    R828D,
    Other(u32),
}

impl RtlTcpTunerType {
    /// Decode the big-endian `u32` tuner type code from `RTL0`.
    pub const fn from_u32(value: u32) -> Self {
        match value {
            0 => Self::Unknown,
            1 => Self::E4000,
            2 => Self::Fc0012,
            3 => Self::Fc0013,
            4 => Self::Fc2580,
            5 => Self::R820T,
            6 => Self::R828D,
            other => Self::Other(other),
        }
    }

    /// Encode this tuner type back to its wire integer value.
    pub const fn as_u32(self) -> u32 {
        match self {
            Self::Unknown => 0,
            Self::E4000 => 1,
            Self::Fc0012 => 2,
            Self::Fc0013 => 3,
            Self::Fc2580 => 4,
            Self::R820T => 5,
            Self::R828D => 6,
            Self::Other(v) => v,
        }
    }
}

impl fmt::Display for RtlTcpTunerType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown => f.write_str("Unknown"),
            Self::E4000 => f.write_str("E4000"),
            Self::Fc0012 => f.write_str("FC0012"),
            Self::Fc0013 => f.write_str("FC0013"),
            Self::Fc2580 => f.write_str("FC2580"),
            Self::R820T => f.write_str("R820T"),
            Self::R828D => f.write_str("R828D"),
            Self::Other(v) => write!(f, "Tuner({v})"),
        }
    }
}

/// Parsed 12-byte `RTL0` dongle metadata header received on connect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtlTcpDongleInfo {
    pub tuner_type: RtlTcpTunerType,
    pub gain_count: u32,
}

impl RtlTcpDongleInfo {
    /// Parse and validate a 12-byte `RTL0` header.
    pub fn parse(header: [u8; RTL_TCP_HEADER_LEN]) -> Result<Self, HwError> {
        if header[0..4] != RTL_TCP_MAGIC {
            return Err(HwError::Protocol(format!(
                "invalid rtl_tcp magic: expected {:?}, got {:?}",
                RTL_TCP_MAGIC,
                &header[0..4]
            )));
        }
        let tuner_raw = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
        let gain_count = u32::from_be_bytes([header[8], header[9], header[10], header[11]]);
        Ok(Self {
            tuner_type: RtlTcpTunerType::from_u32(tuner_raw),
            gain_count,
        })
    }

    /// Encode this dongle header back to the 12-byte `RTL0` wire representation.
    pub fn encode(self) -> [u8; RTL_TCP_HEADER_LEN] {
        let mut out = [0u8; RTL_TCP_HEADER_LEN];
        out[0..4].copy_from_slice(&RTL_TCP_MAGIC);
        out[4..8].copy_from_slice(&self.tuner_type.as_u32().to_be_bytes());
        out[8..12].copy_from_slice(&self.gain_count.to_be_bytes());
        out
    }
}

/// Standard 5-byte `rtl_tcp` control commands (`[opcode: u8][param: u32 BE]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RtlTcpCommand {
    /// `0x01`: set center frequency in Hz.
    SetFreq(u32),
    /// `0x02`: set sample rate in Hz.
    SetSampleRate(u32),
    /// `0x03`: set tuner gain mode (`false` = auto, `true` = manual).
    SetGainMode(bool),
    /// `0x04`: set manual tuner gain in tenths of a dB.
    SetGain(i32),
    /// `0x05`: set frequency correction in ppm.
    SetFreqCorrection(i32),
    /// `0x06`: set IF stage gain (stage in upper 16 bits, tenths of dB in lower 16 bits).
    SetIfGain { stage: u16, gain_tenth_db: i16 },
    /// `0x07`: enable/disable RTL2832 test counter mode.
    SetTestMode(bool),
    /// `0x08`: enable/disable RTL2832 digital AGC.
    SetAgcMode(bool),
    /// `0x09`: direct sampling mode (`0` = off, `1` = I-ADC, `2` = Q-ADC).
    SetDirectSampling(u32),
    /// `0x0a`: enable/disable offset tuning.
    SetOffsetTuning(bool),
    /// `0x0b`: set RTL2832 crystal frequency in Hz.
    SetRtlXtal(u32),
    /// `0x0c`: set tuner crystal frequency in Hz.
    SetTunerXtal(u32),
    /// `0x0d`: set gain by table index.
    SetGainByIndex(u32),
    /// `0x0e`: enable/disable bias tee (`rtl-sdr-blog` extension).
    SetBiasTee(bool),
}

impl RtlTcpCommand {
    /// Encode command as the 5-byte wire packet `[opcode][param BE]`.
    pub const fn encode(self) -> [u8; 5] {
        let (opcode, param): (u8, u32) = match self {
            Self::SetFreq(hz) => (0x01, hz),
            Self::SetSampleRate(hz) => (0x02, hz),
            Self::SetGainMode(manual) => (0x03, if manual { 1 } else { 0 }),
            Self::SetGain(tenth_db) => (0x04, tenth_db as u32),
            Self::SetFreqCorrection(ppm) => (0x05, ppm as u32),
            Self::SetIfGain {
                stage,
                gain_tenth_db,
            } => (
                0x06,
                ((stage as u32) << 16) | ((gain_tenth_db as u16) as u32),
            ),
            Self::SetTestMode(on) => (0x07, if on { 1 } else { 0 }),
            Self::SetAgcMode(on) => (0x08, if on { 1 } else { 0 }),
            Self::SetDirectSampling(mode) => (0x09, mode),
            Self::SetOffsetTuning(on) => (0x0a, if on { 1 } else { 0 }),
            Self::SetRtlXtal(hz) => (0x0b, hz),
            Self::SetTunerXtal(hz) => (0x0c, hz),
            Self::SetGainByIndex(idx) => (0x0d, idx),
            Self::SetBiasTee(on) => (0x0e, if on { 1 } else { 0 }),
        };
        let p = param.to_be_bytes();
        [opcode, p[0], p[1], p[2], p[3]]
    }
}

/// Network `rtl_tcp` client implementing [`SdrBackend`].
pub struct RtlTcpSource {
    stream: TcpStream,
    info: DeviceInfo,
    dongle: RtlTcpDongleInfo,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    direct_sampling: bool,
    sample_cursor: u64,
    sequence: u64,
    raw_buf: Vec<u8>,
}

impl RtlTcpSource {
    /// Connect to an `rtl_tcp` server using [`DEFAULT_RTL_TCP_TIMEOUT`].
    pub fn connect(addr: impl ToSocketAddrs) -> Result<Self, HwError> {
        Self::connect_timeout(addr, DEFAULT_RTL_TCP_TIMEOUT)
    }

    /// Connect to an `rtl_tcp` server with an explicit connect and I/O timeout.
    pub fn connect_timeout(addr: impl ToSocketAddrs, timeout: Duration) -> Result<Self, HwError> {
        let stream = connect_tcp_with_timeout("rtl_tcp", addr, timeout)?;
        Self::from_stream(stream)
    }

    /// Perform the 12-byte `RTL0` handshake over an already-connected [`TcpStream`].
    pub fn from_stream(mut stream: TcpStream) -> Result<Self, HwError> {
        let mut header = [0u8; RTL_TCP_HEADER_LEN];
        stream.read_exact(&mut header).map_err(|err| {
            HwError::Protocol(format!("failed to read rtl_tcp RTL0 handshake: {err}"))
        })?;
        let dongle = RtlTcpDongleInfo::parse(header)?;

        let peer = stream
            .peer_addr()
            .map_or_else(|_| "unknown".to_string(), |a| a.to_string());
        let (min_freq_hz, max_freq_hz) = rtlsdr_tuner_freq_bounds(dongle.tuner_type.as_u32());
        let info = DeviceInfo {
            id: format!("rtl_tcp:{peer}"),
            label: format!(
                "rtl_tcp ({}, {} gains)",
                dongle.tuner_type, dongle.gain_count
            ),
            driver: "rtl_tcp".to_string(),
            min_freq_hz,
            max_freq_hz,
            max_sample_rate_hz: 3_200_000,
            role: DeviceRole::Shared,
            can_tx: false,
        };

        Ok(Self {
            stream,
            info,
            dongle,
            center_freq_hz: 100_000_000,
            sample_rate_hz: 2_048_000,
            direct_sampling: false,
            sample_cursor: 0,
            sequence: 0,
            raw_buf: Vec::new(),
        })
    }

    /// Parsed `RTL0` handshake header reported by the server.
    pub fn dongle_info(&self) -> RtlTcpDongleInfo {
        self.dongle
    }

    /// Send a raw 5-byte [`RtlTcpCommand`] to the server.
    pub fn send_command(&mut self, cmd: RtlTcpCommand) -> Result<(), HwError> {
        let packet = cmd.encode();
        self.stream
            .write_all(&packet)
            .map_err(|err| HwError::Io(format!("failed to send rtl_tcp command: {err}")))?;
        if let RtlTcpCommand::SetDirectSampling(mode) = cmd {
            self.direct_sampling = mode != 0;
        }
        Ok(())
    }

    /// Set crystal frequency correction in parts-per-million (ppm).
    pub fn set_freq_correction_ppm(&mut self, ppm: i32) -> Result<(), HwError> {
        self.send_command(RtlTcpCommand::SetFreqCorrection(ppm))
    }

    /// Enable or disable internal RTL2832 digital AGC.
    pub fn set_agc_mode(&mut self, enabled: bool) -> Result<(), HwError> {
        self.send_command(RtlTcpCommand::SetAgcMode(enabled))
    }

    /// Configure direct sampling mode (`0` = off, `1` = I-ADC, `2` = Q-ADC).
    pub fn set_direct_sampling(&mut self, mode: u32) -> Result<(), HwError> {
        if mode > 2 {
            return Err(HwError::Protocol(format!(
                "invalid rtl_tcp direct sampling mode {mode} (expected 0, 1, or 2)"
            )));
        }
        self.send_command(RtlTcpCommand::SetDirectSampling(mode))
    }

    /// Enable or disable offset tuning.
    pub fn set_offset_tuning(&mut self, enabled: bool) -> Result<(), HwError> {
        self.send_command(RtlTcpCommand::SetOffsetTuning(enabled))
    }

    /// Enable or disable bias tee (`rtl-sdr-blog` extension command `0x0e`).
    pub fn set_bias_tee(&mut self, enabled: bool) -> Result<(), HwError> {
        self.send_command(RtlTcpCommand::SetBiasTee(enabled))
    }

    /// Enable or disable RTL2832 test counter mode.
    pub fn set_test_mode(&mut self, enabled: bool) -> Result<(), HwError> {
        self.send_command(RtlTcpCommand::SetTestMode(enabled))
    }
}

impl SdrBackend for RtlTcpSource {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn tune(&mut self, center_freq_hz: u64) -> Result<(), HwError> {
        let freq_u32 = u32::try_from(center_freq_hz).map_err(|_| {
            HwError::Protocol(format!(
                "rtl_tcp frequency {center_freq_hz} Hz exceeds u32 protocol range"
            ))
        })?;
        if self.direct_sampling {
            if center_freq_hz > RTLSDR_DIRECT_SAMPLING_MAX_HZ {
                return Err(HwError::Protocol(format!(
                    "rtl_tcp direct-sampling frequency {center_freq_hz} Hz exceeds {RTLSDR_DIRECT_SAMPLING_MAX_HZ} Hz"
                )));
            }
        } else if !(self.info.min_freq_hz..=self.info.max_freq_hz).contains(&center_freq_hz) {
            return Err(HwError::Protocol(format!(
                "rtl_tcp frequency {center_freq_hz} Hz out of range ({}..={} Hz)",
                self.info.min_freq_hz, self.info.max_freq_hz
            )));
        }
        self.send_command(RtlTcpCommand::SetFreq(freq_u32))?;
        self.center_freq_hz = center_freq_hz;
        Ok(())
    }

    fn set_sample_rate(&mut self, sample_rate_hz: u32) -> Result<(), HwError> {
        validate_rtlsdr_sample_rate(sample_rate_hz)?;
        self.send_command(RtlTcpCommand::SetSampleRate(sample_rate_hz))?;
        self.sample_rate_hz = sample_rate_hz;
        Ok(())
    }

    fn set_gain(&mut self, gain_db: Option<f32>) -> Result<(), HwError> {
        match gain_db {
            None => self.send_command(RtlTcpCommand::SetGainMode(false)),
            Some(db) => {
                if !db.is_finite() {
                    return Err(HwError::Protocol(format!(
                        "rtl_tcp gain must be finite, got {db}"
                    )));
                }
                let scaled = (f64::from(db) * 10.0).round();
                if !scaled.is_finite()
                    || scaled < f64::from(i32::MIN)
                    || scaled > f64::from(i32::MAX)
                {
                    return Err(HwError::Protocol(format!(
                        "rtl_tcp gain {db} dB out of i32 tenth-dB range"
                    )));
                }
                let tenth_db = scaled as i32;
                self.send_command(RtlTcpCommand::SetGainMode(true))?;
                self.send_command(RtlTcpCommand::SetGain(tenth_db))
            }
        }
    }

    fn read_block(&mut self, num_samples: usize) -> Result<IqBlock, HwError> {
        if num_samples > MAX_RTL_TCP_BLOCK_SAMPLES {
            return Err(HwError::Protocol(format!(
                "rtl_tcp read_block size {num_samples} exceeds limit {MAX_RTL_TCP_BLOCK_SAMPLES}"
            )));
        }
        let needed_bytes = num_samples.checked_mul(2).ok_or_else(|| {
            HwError::Protocol(format!("rtl_tcp read_block size {num_samples} overflows"))
        })?;
        self.raw_buf.resize(needed_bytes, 0);
        self.stream
            .read_exact(&mut self.raw_buf[..needed_bytes])
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::UnexpectedEof {
                    HwError::EndOfStream
                } else {
                    HwError::Io(format!("failed to read rtl_tcp IQ stream: {err}"))
                }
            })?;

        let mut samples = Vec::with_capacity(num_samples);
        for pair in self.raw_buf[..needed_bytes].chunks_exact(2) {
            samples.push(cu8_to_complex(pair[0], pair[1]));
        }

        let timestamp_ns = ((u128::from(self.sample_cursor) * 1_000_000_000u128)
            / u128::from(self.sample_rate_hz.max(1))) as u64;
        self.sample_cursor = self.sample_cursor.saturating_add(num_samples as u64);
        let seq = self.sequence;
        self.sequence = self.sequence.saturating_add(1);

        Ok(IqBlock::new(
            samples,
            self.center_freq_hz,
            self.sample_rate_hz,
            timestamp_ns,
            seq,
            false,
        ))
    }
}

impl Drop for RtlTcpSource {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn header_and_command_wire_encoding() {
        let info = RtlTcpDongleInfo {
            tuner_type: RtlTcpTunerType::R828D,
            gain_count: 29,
        };
        let encoded = info.encode();
        assert_eq!(&encoded[0..4], b"RTL0");
        assert_eq!(RtlTcpDongleInfo::parse(encoded).expect("parse"), info);

        let mut bad = encoded;
        bad[0..4].copy_from_slice(b"NOPE");
        assert!(matches!(
            RtlTcpDongleInfo::parse(bad),
            Err(HwError::Protocol(_))
        ));

        assert_eq!(
            RtlTcpCommand::SetFreq(145_775_000).encode(),
            [0x01, 0x08, 0xB0, 0x59, 0x98]
        );
        assert_eq!(
            RtlTcpCommand::SetSampleRate(2_048_000).encode(),
            [0x02, 0x00, 0x1F, 0x40, 0x00]
        );
        assert_eq!(
            RtlTcpCommand::SetGainMode(true).encode(),
            [0x03, 0x00, 0x00, 0x00, 0x01]
        );
        assert_eq!(
            RtlTcpCommand::SetGain(421).encode(),
            [0x04, 0x00, 0x00, 0x01, 0xA5]
        );
        assert_eq!(
            RtlTcpCommand::SetBiasTee(true).encode(),
            [0x0e, 0x00, 0x00, 0x00, 0x01]
        );
    }

    #[test]
    fn loopback_handshake_commands_and_iq_stream() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("local addr");

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let hdr = RtlTcpDongleInfo {
                tuner_type: RtlTcpTunerType::R828D,
                gain_count: 29,
            };
            sock.write_all(&hdr.encode()).expect("write hdr");
            // Stream 4 complex cu8 samples: (255, 128), (0, 127), (128, 255), (127, 0)
            sock.write_all(&[255, 128, 0, 127, 128, 255, 127, 0])
                .expect("write iq");

            let mut cmds = [[0u8; 5]; 4];
            for cmd in &mut cmds {
                sock.read_exact(cmd).expect("read cmd");
            }
            cmds
        });

        let mut client = RtlTcpSource::connect(addr).expect("connect");
        assert_eq!(client.dongle_info().tuner_type, RtlTcpTunerType::R828D);
        assert_eq!(client.dongle_info().gain_count, 29);

        client.tune(145_775_000).expect("tune");
        client.set_sample_rate(2_048_000).expect("sr");
        client.set_gain(Some(42.1)).expect("gain");

        let block = client.read_block(4).expect("read block");
        assert_eq!(block.samples.len(), 4);
        assert_eq!(block.center_freq_hz, 145_775_000);
        assert_eq!(block.sample_rate_hz, 2_048_000);
        assert!((block.samples[0].re - 1.0).abs() < 1.0e-5);
        assert!((block.samples[1].re + 1.0).abs() < 1.0e-5);
        assert!((block.samples[2].im - 1.0).abs() < 1.0e-5);
        assert!((block.samples[3].im + 1.0).abs() < 1.0e-5);

        let received = server.join().expect("server join");
        assert_eq!(received[0], RtlTcpCommand::SetFreq(145_775_000).encode());
        assert_eq!(
            received[1],
            RtlTcpCommand::SetSampleRate(2_048_000).encode()
        );
        assert_eq!(received[2], RtlTcpCommand::SetGainMode(true).encode());
        assert_eq!(received[3], RtlTcpCommand::SetGain(421).encode());
    }

    #[test]
    fn rejects_truncated_handshake_bad_magic_and_out_of_range_params() {
        // Negative ppm and negative IF gain encode as two's complement big-endian.
        assert_eq!(
            RtlTcpCommand::SetFreqCorrection(-5).encode(),
            [0x05, 0xFF, 0xFF, 0xFF, 0xFB]
        );
        assert_eq!(
            RtlTcpCommand::SetIfGain {
                stage: 2,
                gain_tenth_db: -10
            }
            .encode(),
            [0x06, 0x00, 0x02, 0xFF, 0xF6]
        );

        // Truncated handshake (< 12 bytes).
        let short_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let short_addr = short_listener.local_addr().expect("addr");
        let short_srv = thread::spawn(move || {
            let (mut sock, _) = short_listener.accept().expect("accept");
            sock.write_all(b"RTL0\x00\x00").expect("short hdr");
        });
        assert!(matches!(
            RtlTcpSource::connect(short_addr),
            Err(HwError::Protocol(_))
        ));
        short_srv.join().expect("join");

        // Bad magic header.
        let bad_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let bad_addr = bad_listener.local_addr().expect("addr");
        let bad_srv = thread::spawn(move || {
            let (mut sock, _) = bad_listener.accept().expect("accept");
            sock.write_all(b"BAD!\x00\x00\x00\x05\x00\x00\x00\x1d")
                .expect("bad hdr");
        });
        assert!(matches!(
            RtlTcpSource::connect(bad_addr),
            Err(HwError::Protocol(_))
        ));
        bad_srv.join().expect("join");

        // Valid handshake followed by parameter errors, auto-gain, zero-len read, and truncated IQ EOF.
        let eof_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let eof_addr = eof_listener.local_addr().expect("addr");
        let eof_srv = thread::spawn(move || {
            let (mut sock, _) = eof_listener.accept().expect("accept");
            let hdr = RtlTcpDongleInfo {
                tuner_type: RtlTcpTunerType::R820T,
                gain_count: 10,
            };
            sock.write_all(&hdr.encode()).expect("hdr");
            // Only 1 sample (2 bytes) before closing, while client asks for 4 samples.
            sock.write_all(&[128, 128]).expect("partial iq");
            let mut cmd = [0u8; 5];
            sock.read_exact(&mut cmd).expect("read auto gain cmd");
            cmd
        });

        let mut client = RtlTcpSource::connect(eof_addr).expect("connect");
        assert_eq!(client.info().min_freq_hz, 24_000_000);
        assert!(matches!(
            client.tune(u64::from(u32::MAX) + 1),
            Err(HwError::Protocol(_))
        ));
        assert_eq!(
            client.set_sample_rate(0).err(),
            Some(HwError::InvalidSampleRate(0))
        );
        client.set_gain(None).expect("auto gain");
        let empty = client.read_block(0).expect("zero-len read");
        assert_eq!(empty.samples.len(), 0);
        assert_eq!(client.read_block(4).err(), Some(HwError::EndOfStream));

        let auto_cmd = eof_srv.join().expect("join");
        assert_eq!(auto_cmd, RtlTcpCommand::SetGainMode(false).encode());
    }

    #[test]
    fn handles_empty_handshake_oversized_reads_nonfinite_gain_and_all_commands() {
        // Tuner enum round-trip and Display for unknown vendor ID.
        let other = RtlTcpTunerType::from_u32(99);
        assert_eq!(other, RtlTcpTunerType::Other(99));
        assert_eq!(other.as_u32(), 99);
        assert_eq!(other.to_string(), "Tuner(99)");

        // Verify remaining 5-byte command wire framings.
        assert_eq!(
            RtlTcpCommand::SetTestMode(true).encode(),
            [0x07, 0x00, 0x00, 0x00, 0x01]
        );
        assert_eq!(
            RtlTcpCommand::SetAgcMode(true).encode(),
            [0x08, 0x00, 0x00, 0x00, 0x01]
        );
        assert_eq!(
            RtlTcpCommand::SetDirectSampling(2).encode(),
            [0x09, 0x00, 0x00, 0x00, 0x02]
        );
        assert_eq!(
            RtlTcpCommand::SetOffsetTuning(true).encode(),
            [0x0a, 0x00, 0x00, 0x00, 0x01]
        );
        assert_eq!(
            RtlTcpCommand::SetRtlXtal(28_800_000).encode(),
            [0x0b, 0x01, 0xB7, 0x74, 0x00]
        );
        assert_eq!(
            RtlTcpCommand::SetTunerXtal(28_800_000).encode(),
            [0x0c, 0x01, 0xB7, 0x74, 0x00]
        );
        assert_eq!(
            RtlTcpCommand::SetGainByIndex(12).encode(),
            [0x0d, 0x00, 0x00, 0x00, 0x0C]
        );

        // Immediate 0-byte EOF during handshake.
        let eof_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let eof_addr = eof_listener.local_addr().expect("addr");
        let eof_srv = thread::spawn(move || {
            let (_sock, _) = eof_listener.accept().expect("accept");
        });
        assert!(matches!(
            RtlTcpSource::connect(eof_addr),
            Err(HwError::Protocol(_))
        ));
        eof_srv.join().expect("join");

        // Oversized read_block and non-finite gain are rejected before touching the wire.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let srv = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let hdr = RtlTcpDongleInfo {
                tuner_type: RtlTcpTunerType::E4000,
                gain_count: 14,
            };
            sock.write_all(&hdr.encode()).expect("hdr");
        });
        let mut client = RtlTcpSource::connect(addr).expect("connect");
        assert!(matches!(
            client.set_gain(Some(f32::NAN)),
            Err(HwError::Protocol(_))
        ));
        assert!(matches!(
            client.set_gain(Some(f32::INFINITY)),
            Err(HwError::Protocol(_))
        ));
        assert!(matches!(
            client.read_block(MAX_RTL_TCP_BLOCK_SAMPLES + 1),
            Err(HwError::Protocol(_))
        ));
        assert!(matches!(
            client.read_block(usize::MAX),
            Err(HwError::Protocol(_))
        ));
        srv.join().expect("join");
    }

    #[test]
    fn rejects_overflowing_finite_gain_and_handles_partial_tcp_reads() {
        // Finite gains that overflow i32 tenths-of-dB must be rejected before sending.
        let ov_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let ov_addr = ov_listener.local_addr().expect("addr");
        let ov_srv = thread::spawn(move || {
            let (mut sock, _) = ov_listener.accept().expect("accept");
            let hdr = RtlTcpDongleInfo {
                tuner_type: RtlTcpTunerType::R820T,
                gain_count: 29,
            };
            sock.write_all(&hdr.encode()).expect("hdr");
            let mut cmds = [[0u8; 5]; 2];
            for cmd in &mut cmds {
                sock.read_exact(cmd).expect("cmd");
            }
            cmds
        });
        let mut ov_client = RtlTcpSource::connect(ov_addr).expect("connect");
        for bad_gain in [f32::MAX, f32::MIN, 3.0e8_f32, -3.0e8_f32] {
            assert!(
                matches!(
                    ov_client.set_gain(Some(bad_gain)),
                    Err(HwError::Protocol(_))
                ),
                "expected rejection for gain {bad_gain}"
            );
        }
        ov_client.set_gain(Some(-1.5)).expect("valid negative gain");
        let cmds = ov_srv.join().expect("join");
        assert_eq!(cmds[0], RtlTcpCommand::SetGainMode(true).encode());
        assert_eq!(cmds[1], RtlTcpCommand::SetGain(-15).encode());

        // Handshake and IQ bytes split across multiple short TCP writes, ending mid-sample.
        let split_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let split_addr = split_listener.local_addr().expect("addr");
        let split_srv = thread::spawn(move || {
            let (mut sock, _) = split_listener.accept().expect("accept");
            let hdr = RtlTcpDongleInfo {
                tuner_type: RtlTcpTunerType::R828D,
                gain_count: 29,
            }
            .encode();
            for chunk in hdr.chunks(3) {
                sock.write_all(chunk).expect("hdr chunk");
                sock.flush().expect("flush");
            }
            for byte in [255u8, 128, 0, 127, 128] {
                sock.write_all(&[byte]).expect("iq byte");
                sock.flush().expect("flush");
            }
        });
        let mut split_client = RtlTcpSource::connect(split_addr).expect("connect");
        let block = split_client.read_block(2).expect("2 complete samples");
        assert_eq!(block.samples.len(), 2);
        // Only 1 trailing byte remains for sample 3 -> EndOfStream.
        assert_eq!(split_client.read_block(1).err(), Some(HwError::EndOfStream));
        split_srv.join().expect("join");
    }

    #[test]
    fn enforces_rate_freq_direct_sampling_and_timeout_guards() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let srv = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let hdr = RtlTcpDongleInfo {
                tuner_type: RtlTcpTunerType::E4000,
                gain_count: 18,
            };
            sock.write_all(&hdr.encode()).expect("hdr");
            // Expect: SetDirectSampling(2), SetFreq(7_074_000), SetDirectSampling(0), SetFreq(2_100_000_000)
            let mut cmds = [[0u8; 5]; 4];
            for cmd in &mut cmds {
                sock.read_exact(cmd).expect("cmd");
            }
            cmds
        });

        let mut client =
            RtlTcpSource::connect_timeout(addr, Duration::from_millis(500)).expect("connect");
        assert_eq!(client.info().max_freq_hz, 2_200_000_000);

        // Zero timeout rejected upfront.
        assert!(matches!(
            RtlTcpSource::connect_timeout(addr, Duration::ZERO),
            Err(HwError::Unavailable(_))
        ));

        // Invalid RTL2832U sample rates rejected before touching the wire.
        for bad_rate in [0, 100_000, 225_000, 300_001, 500_000, 900_000, 3_200_001] {
            assert_eq!(
                client.set_sample_rate(bad_rate).err(),
                Some(HwError::InvalidSampleRate(bad_rate))
            );
        }

        // Invalid direct sampling mode and out-of-range frequencies rejected.
        assert!(matches!(
            client.set_direct_sampling(3),
            Err(HwError::Protocol(_))
        ));
        assert!(matches!(client.tune(0), Err(HwError::Protocol(_))));
        assert!(matches!(
            client.tune(2_200_000_001),
            Err(HwError::Protocol(_))
        ));

        // Direct sampling allows HF frequencies up to 28.8 MHz and rejects higher.
        assert!(client.tune(7_074_000).is_err(), "below the R820T range");
        client.set_direct_sampling(2).expect("direct sampling on");
        assert!(matches!(client.tune(28_800_001), Err(HwError::Protocol(_))));
        client.tune(7_074_000).expect("hf direct tune");
        client.set_direct_sampling(0).expect("direct sampling off");
        client.tune(2_100_000_000).expect("e4000 high tune");

        let cmds = srv.join().expect("join");
        assert_eq!(cmds[0], RtlTcpCommand::SetDirectSampling(2).encode());
        assert_eq!(cmds[1], RtlTcpCommand::SetFreq(7_074_000).encode());
        assert_eq!(cmds[2], RtlTcpCommand::SetDirectSampling(0).encode());
        assert_eq!(cmds[3], RtlTcpCommand::SetFreq(2_100_000_000).encode());
    }

    #[test]
    fn handles_abrupt_server_disconnect_silent_timeout_and_clean_drop() {
        // Silent server triggers read timeout instead of hanging indefinitely.
        let silent_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let silent_addr = silent_listener.local_addr().expect("addr");
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let silent_srv = thread::spawn(move || {
            let (mut sock, _) = silent_listener.accept().expect("accept");
            let hdr = RtlTcpDongleInfo {
                tuner_type: RtlTcpTunerType::R820T,
                gain_count: 29,
            };
            sock.write_all(&hdr.encode()).expect("hdr");
            // Wait until client times out and drops cleanly.
            let mut byte = [0u8; 1];
            let res = sock.read(&mut byte);
            let _ = done_tx.send(res.unwrap_or(0));
        });

        let mut client =
            RtlTcpSource::connect_timeout(silent_addr, Duration::from_millis(80)).expect("connect");
        let read_err = client.read_block(16).expect_err("timeout error");
        assert!(matches!(read_err, HwError::Io(_)));
        // Dropping client immediately shuts down the socket so the server wakes up with EOF.
        drop(client);
        let eof_bytes = done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("server observed shutdown");
        assert_eq!(eof_bytes, 0);
        silent_srv.join().expect("join");

        // Abrupt server shutdown mid-stream (e.g. SIGTERM abort) returns clean error without panic.
        let abrupt_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let abrupt_addr = abrupt_listener.local_addr().expect("addr");
        let (drop_tx, drop_rx) = std::sync::mpsc::channel();
        let abrupt_srv = thread::spawn(move || {
            let (mut sock, _) = abrupt_listener.accept().expect("accept");
            let hdr = RtlTcpDongleInfo {
                tuner_type: RtlTcpTunerType::R828D,
                gain_count: 29,
            };
            sock.write_all(&hdr.encode()).expect("hdr");
            drop_rx.recv().expect("wait for trigger");
            let _ = sock.shutdown(Shutdown::Both);
            drop(sock);
        });

        let mut abrupt_client =
            RtlTcpSource::connect_timeout(abrupt_addr, Duration::from_millis(500))
                .expect("connect");
        drop_tx.send(()).expect("trigger close");
        let err = abrupt_client.read_block(64).expect_err("abrupt EOF");
        assert!(matches!(err, HwError::EndOfStream | HwError::Io(_)));
        // Subsequent writes/reads on the dead socket also fail cleanly without panicking.
        assert!(abrupt_client.tune(145_775_000).is_err() || abrupt_client.read_block(8).is_err());
        drop(abrupt_client);
        abrupt_srv.join().expect("join");
    }
}
