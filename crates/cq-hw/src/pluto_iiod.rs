//! Pure-Rust ADALM-Pluto (`PlutoSDR`) TCP `iiod` client with embedded AD9361 FIR profiles.
//!
//! Speaks the `libiio` `iiod` line protocol directly over TCP (default port `30431`) with
//! zero `libiio`, zero `libxml2`, and zero proprietary vendor SDK dependencies.

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::time::Duration;

use cq_dsp::IqBlock;
use cq_protocol::{DeviceInfo, DeviceRole};
use num_complex::Complex32;

use crate::{connect_tcp_with_timeout, HwError, SdrBackend, DROP_SHUTDOWN_TIMEOUT};

/// Default TCP port exposed by `iiod` on `PlutoSDR` (`pluto.local:30431` / `192.168.2.1:30431`).
pub const DEFAULT_IIOD_PORT: u16 = 30431;

/// Default connect and socket I/O timeout for `iiod` TCP connections.
pub const DEFAULT_IIOD_TIMEOUT: Duration = Duration::from_secs(5);

/// AD9361 PHY control device name on `PlutoSDR`.
pub const PLUTO_PHY_DEVICE: &str = "ad9361-phy";

/// AD9361 RX streaming DMA device name on `PlutoSDR`.
pub const PLUTO_RX_DEVICE: &str = "cf-ad9361-lpc";

/// AD9361 TX streaming DMA device name on `PlutoSDR`.
pub const PLUTO_TX_DEVICE: &str = "cf-ad9361-dds-core-lpc";

/// AD9361 12-bit signed ADC full-scale denominator (right-aligned in 16-bit LE samples).
pub const AD9361_ADC_FULL_SCALE: f32 = 2048.0;

/// Default enabled channel bitmask for RX I/Q (`voltage0` = bit 0, `voltage1` = bit 1).
pub const PLUTO_RX_IQ_MASK: u64 = 0x03;

/// Default RX buffer sample count opened on `cf-ad9361-lpc`.
pub const PLUTO_DEFAULT_BUFFER_SAMPLES: usize = 16_384;

/// Maximum `iiod` `READ` payload size accepted to avoid unbounded allocations from malformed replies.
const MAX_IIOD_ATTR_BYTES: usize = 256 * 1024;

/// Maximum `iiod` `READBUF` payload size accepted in a single call.
const MAX_IIOD_READBUF_BYTES: usize = 16 * 1024 * 1024;

/// Maximum length of a single `iiod` line-protocol response header.
const MAX_IIOD_LINE_BYTES: usize = 4096;

/// Channel direction qualifier in `iiod` line-protocol commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IioDirection {
    Input,
    Output,
}

impl IioDirection {
    /// Wire token used by `iiod` (`input` or `output`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::Output => "output",
        }
    }
}

/// AD9361 RX gain control mode (`gain_control_mode` attribute).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlutoGainMode {
    Manual,
    SlowAttack,
    FastAttack,
    Hybrid,
}

impl PlutoGainMode {
    /// String value expected by the Linux AD9361 driver.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::SlowAttack => "slow_attack",
            Self::FastAttack => "fast_attack",
            Self::Hybrid => "hybrid",
        }
    }

    /// Parse a `gain_control_mode` attribute reply.
    pub fn parse(value: &str) -> Result<Self, HwError> {
        match value.trim() {
            "manual" => Ok(Self::Manual),
            "slow_attack" => Ok(Self::SlowAttack),
            "fast_attack" => Ok(Self::FastAttack),
            "hybrid" => Ok(Self::Hybrid),
            other => Err(HwError::Protocol(format!(
                "unknown AD9361 gain_control_mode: '{other}'"
            ))),
        }
    }
}

/// Embedded AD9361 FIR coefficient profile suitable for writing to `filter_fir_config`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ad9361FirProfile {
    pub name: &'static str,
    pub rx_gain_db: i8,
    pub rx_decimation: u8,
    pub tx_gain_db: i8,
    pub tx_interpolation: u8,
    pub rx_taps: &'static [i16],
    pub tx_taps: &'static [i16],
}

impl Ad9361FirProfile {
    /// Validate AD9361 hardware constraints (tap count multiple of 16, 16..=128 taps,
    /// supported decimation/interpolation factor 1, 2, or 4).
    pub fn validate(&self) -> Result<(), HwError> {
        if !matches!(self.rx_decimation, 1 | 2 | 4) {
            return Err(HwError::Protocol(format!(
                "FIR profile '{}' has unsupported RX decimation {}",
                self.name, self.rx_decimation
            )));
        }
        if !matches!(self.tx_interpolation, 1 | 2 | 4) {
            return Err(HwError::Protocol(format!(
                "FIR profile '{}' has unsupported TX interpolation {}",
                self.name, self.tx_interpolation
            )));
        }
        for (label, taps) in [("RX", self.rx_taps), ("TX", self.tx_taps)] {
            if taps.is_empty() || taps.len() > 128 || taps.len() % 16 != 0 {
                return Err(HwError::Protocol(format!(
                    "FIR profile '{}' {label} tap count {} must be a multiple of 16 in 16..=128",
                    self.name,
                    taps.len()
                )));
            }
        }
        Ok(())
    }

    /// Format this profile into the text accepted by the AD9361 `filter_fir_config` attribute.
    pub fn format_iio_filter_config(&self) -> String {
        let mut out = String::with_capacity(64 + self.rx_taps.len().max(self.tx_taps.len()) * 14);
        let _ = writeln!(
            out,
            "RX 3 GAIN {} DEC {}",
            self.rx_gain_db, self.rx_decimation
        );
        let _ = writeln!(
            out,
            "TX 3 GAIN {} INT {}",
            self.tx_gain_db, self.tx_interpolation
        );
        if self.rx_taps.len() == self.tx_taps.len() {
            for (&tx, &rx) in self.tx_taps.iter().zip(self.rx_taps.iter()) {
                let _ = writeln!(out, "{tx},{rx}");
            }
        } else {
            let max_len = self.tx_taps.len().max(self.rx_taps.len());
            for i in 0..max_len {
                let tx = self.tx_taps.get(i).copied().unwrap_or(0);
                let rx = self.rx_taps.get(i).copied().unwrap_or(0);
                let _ = writeln!(out, "{tx},{rx}");
            }
        }
        out
    }

    /// Sum of RX taps (equals `32768` for unity DC gain in Q15 scaling).
    pub fn rx_dc_gain(&self) -> i64 {
        self.rx_taps.iter().map(|&t| i64::from(t)).sum()
    }
}

/// 64-tap symmetric Blackman-windowed sinc low-pass FIR (`fc = 0.22 * Fs_in`, DC gain `32768`).
pub const AD9361_TAPS_DECIM2_64: [i16; 64] = [
    0, 0, 0, 3, 2, -8, -9, 14, 27, -13, -56, -5, 93, 52, -124, -140, 127, 271, -66, -430, -97, 582,
    404, -663, -892, 574, 1622, -134, -2812, -1257, 6038, 13281, 13281, 6038, -1257, -2812, -134,
    1622, 574, -892, -663, 404, 582, -97, -430, -66, 271, 127, -140, -124, 52, 93, -5, -56, -13,
    27, 14, -9, -8, 2, 3, 0, 0, 0,
];

/// 64-tap symmetric Blackman-windowed sinc low-pass FIR (`fc = 0.11 * Fs_in`, DC gain `32768`).
pub const AD9361_TAPS_DECIM4_64: [i16; 64] = [
    0, 0, 1, 2, 1, -5, -14, -20, -16, 7, 42, 74, 76, 27, -70, -176, -228, -164, 33, 304, 517, 518,
    210, -361, -982, -1316, -1027, 67, 1875, 4017, 5931, 7061, 7061, 5931, 4017, 1875, 67, -1027,
    -1316, -982, -361, 210, 518, 517, 304, 33, -164, -228, -176, -70, 27, 76, 74, 42, 7, -16, -20,
    -14, -5, 1, 2, 1, 0, 0,
];

/// Embedded 2× decimation/interpolation FIR profile (0 dB gain, 64 taps).
pub const PLUTO_FIR_DECIM2: Ad9361FirProfile = Ad9361FirProfile {
    name: "pluto_decim2_64",
    rx_gain_db: 0,
    rx_decimation: 2,
    tx_gain_db: 0,
    tx_interpolation: 2,
    rx_taps: &AD9361_TAPS_DECIM2_64,
    tx_taps: &AD9361_TAPS_DECIM2_64,
};

/// Embedded 4× decimation/interpolation FIR profile enabling sub-2 MSPS sample rates on `PlutoSDR`.
pub const PLUTO_FIR_DECIM4: Ad9361FirProfile = Ad9361FirProfile {
    name: "pluto_decim4_64",
    rx_gain_db: 0,
    rx_decimation: 4,
    tx_gain_db: 0,
    tx_interpolation: 4,
    rx_taps: &AD9361_TAPS_DECIM4_64,
    tx_taps: &AD9361_TAPS_DECIM4_64,
};

/// Format a `READ` line command for a device attribute.
pub fn format_read_device_attr(device: &str, attr: &str) -> String {
    format!("READ {device} {attr}\n")
}

/// Format a `READ` line command for a channel attribute.
pub fn format_read_channel_attr(
    device: &str,
    dir: IioDirection,
    channel: &str,
    attr: &str,
) -> String {
    format!("READ {device} {} {channel} {attr}\n", dir.as_str())
}

/// Format a `WRITE` command header (caller immediately writes `value.len()` raw bytes).
pub fn format_write_device_attr(device: &str, attr: &str, len: usize) -> String {
    format!("WRITE {device} {attr} {len}\n")
}

/// Format a `WRITE` channel command header (caller immediately writes `value.len()` raw bytes).
pub fn format_write_channel_attr(
    device: &str,
    dir: IioDirection,
    channel: &str,
    attr: &str,
    len: usize,
) -> String {
    format!("WRITE {device} {} {channel} {attr} {len}\n", dir.as_str())
}

/// Format an `OPEN` buffer command.
pub fn format_open_cmd(device: &str, samples_count: usize, mask: u64, cyclic: bool) -> String {
    if cyclic {
        format!("OPEN {device} {samples_count} {mask:08x} CYCLIC\n")
    } else {
        format!("OPEN {device} {samples_count} {mask:08x}\n")
    }
}

/// Format a `CLOSE` buffer command.
pub fn format_close_cmd(device: &str) -> String {
    format!("CLOSE {device}\n")
}

/// Format a `READBUF` streaming command.
pub fn format_readbuf_cmd(device: &str, bytes: usize) -> String {
    format!("READBUF {device} {bytes}\n")
}

/// Convert AD9361 12-bit-in-16-bit LE interleaved `(I, Q)` bytes into normalized `Complex32`.
pub fn ad9361_ci16_le_to_complex(bytes: [u8; 4]) -> Complex32 {
    let i = i16::from_le_bytes([bytes[0], bytes[1]]);
    let q = i16::from_le_bytes([bytes[2], bytes[3]]);
    Complex32::new(
        (f32::from(i) / AD9361_ADC_FULL_SCALE).clamp(-1.0, 1.0),
        (f32::from(q) / AD9361_ADC_FULL_SCALE).clamp(-1.0, 1.0),
    )
}

/// Pure-Rust `PlutoSDR` client communicating with `iiod` over TCP.
pub struct PlutoIiodClient {
    reader: BufReader<TcpStream>,
    info: DeviceInfo,
    center_freq_hz: u64,
    sample_rate_hz: u32,
    rf_bandwidth_hz: u32,
    buffer_open: bool,
    buffer_samples: usize,
    sample_cursor: u64,
    sequence: u64,
    raw_buf: Vec<u8>,
}

impl PlutoIiodClient {
    /// Connect to an `iiod` TCP server using [`DEFAULT_IIOD_TIMEOUT`].
    pub fn connect(addr: impl ToSocketAddrs) -> Result<Self, HwError> {
        Self::connect_timeout(addr, DEFAULT_IIOD_TIMEOUT)
    }

    /// Connect to an `iiod` TCP server with an explicit connect and I/O timeout.
    pub fn connect_timeout(addr: impl ToSocketAddrs, timeout: Duration) -> Result<Self, HwError> {
        let stream = connect_tcp_with_timeout("iiod", addr, timeout)?;
        Ok(Self::from_stream(stream))
    }

    /// Wrap an already-connected [`TcpStream`] pointing at an `iiod` server.
    pub fn from_stream(stream: TcpStream) -> Self {
        let peer = stream
            .peer_addr()
            .map_or_else(|_| "unknown".to_string(), |a| a.to_string());
        let info = DeviceInfo {
            id: format!("pluto:{peer}"),
            label: format!("PlutoSDR iiod ({peer})"),
            driver: "pluto-iiod".to_string(),
            min_freq_hz: 70_000_000,
            max_freq_hz: 6_000_000_000,
            max_sample_rate_hz: 61_440_000,
            role: DeviceRole::Shared,
            can_tx: false,
        };
        Self {
            reader: BufReader::new(stream),
            info,
            center_freq_hz: 145_775_000,
            sample_rate_hz: 2_500_000,
            rf_bandwidth_hz: 2_000_000,
            buffer_open: false,
            buffer_samples: PLUTO_DEFAULT_BUFFER_SAMPLES,
            sample_cursor: 0,
            sequence: 0,
            raw_buf: Vec::new(),
        }
    }

    /// Send `HELP` and return the server's response line.
    pub fn help(&mut self) -> Result<String, HwError> {
        self.write_all(b"HELP\n")?;
        let line = self.read_line_trimmed()?;
        Ok(line)
    }

    /// Read a device-level attribute via `READ <device> <attr>`.
    pub fn read_device_attr(&mut self, device: &str, attr: &str) -> Result<String, HwError> {
        let cmd = format_read_device_attr(device, attr);
        self.write_all(cmd.as_bytes())?;
        self.read_attr_payload()
    }

    /// Read a channel attribute via `READ <device> <input|output> <channel> <attr>`.
    pub fn read_channel_attr(
        &mut self,
        device: &str,
        dir: IioDirection,
        channel: &str,
        attr: &str,
    ) -> Result<String, HwError> {
        let cmd = format_read_channel_attr(device, dir, channel, attr);
        self.write_all(cmd.as_bytes())?;
        self.read_attr_payload()
    }

    /// Write a device-level attribute via `WRITE <device> <attr> <len>\n<data>`.
    pub fn write_device_attr(
        &mut self,
        device: &str,
        attr: &str,
        value: &str,
    ) -> Result<usize, HwError> {
        let payload = value.as_bytes();
        let header = format_write_device_attr(device, attr, payload.len());
        self.write_all(header.as_bytes())?;
        self.write_all(payload)?;
        self.read_status_nonneg("WRITE")
    }

    /// Write a channel attribute via `WRITE <device> <input|output> <channel> <attr> <len>\n<data>`.
    pub fn write_channel_attr(
        &mut self,
        device: &str,
        dir: IioDirection,
        channel: &str,
        attr: &str,
        value: &str,
    ) -> Result<usize, HwError> {
        let payload = value.as_bytes();
        let header = format_write_channel_attr(device, dir, channel, attr, payload.len());
        self.write_all(header.as_bytes())?;
        self.write_all(payload)?;
        self.read_status_nonneg("WRITE")
    }

    /// Open a streaming buffer via `OPEN <device> <samples_count> <mask> [CYCLIC]`.
    pub fn open_buffer(
        &mut self,
        device: &str,
        samples_count: usize,
        mask: u64,
        cyclic: bool,
    ) -> Result<(), HwError> {
        if samples_count == 0 {
            return Err(HwError::Protocol(
                "iiod OPEN samples_count must be > 0".to_string(),
            ));
        }
        let cmd = format_open_cmd(device, samples_count, mask, cyclic);
        self.write_all(cmd.as_bytes())?;
        let _ = self.read_status_nonneg("OPEN")?;
        if device == PLUTO_RX_DEVICE {
            self.buffer_open = true;
            self.buffer_samples = samples_count;
        }
        Ok(())
    }

    /// Close a streaming buffer via `CLOSE <device>`.
    pub fn close_buffer(&mut self, device: &str) -> Result<(), HwError> {
        let cmd = format_close_cmd(device);
        self.write_all(cmd.as_bytes())?;
        let _ = self.read_status_nonneg("CLOSE")?;
        if device == PLUTO_RX_DEVICE {
            self.buffer_open = false;
        }
        Ok(())
    }

    /// Open the default AD9361 RX IQ stream (`cf-ad9361-lpc`, I+Q channels `0x03`).
    pub fn open_rx_buffer(&mut self, samples_count: usize) -> Result<(), HwError> {
        self.open_buffer(PLUTO_RX_DEVICE, samples_count, PLUTO_RX_IQ_MASK, false)
    }

    /// Close the AD9361 RX IQ stream if currently open.
    pub fn close_rx_buffer(&mut self) -> Result<(), HwError> {
        if self.buffer_open {
            self.close_buffer(PLUTO_RX_DEVICE)?;
        }
        Ok(())
    }

    /// Query whether the RX DMA buffer is currently open.
    pub fn is_rx_buffer_open(&self) -> bool {
        self.buffer_open
    }

    /// Read the RX LO frequency (`ad9361-phy` `output` `altvoltage0` `frequency`).
    pub fn get_rx_lo_freq(&mut self) -> Result<u64, HwError> {
        let raw = self.read_channel_attr(
            PLUTO_PHY_DEVICE,
            IioDirection::Output,
            "altvoltage0",
            "frequency",
        )?;
        parse_u64_attr("RX LO frequency", &raw)
    }

    /// Set the RX LO frequency in Hz.
    pub fn set_rx_lo_freq(&mut self, freq_hz: u64) -> Result<(), HwError> {
        if freq_hz == 0 || freq_hz > self.info.max_freq_hz {
            return Err(HwError::Protocol(format!(
                "AD9361 RX LO frequency {freq_hz} Hz out of range (1..={} Hz)",
                self.info.max_freq_hz
            )));
        }
        let _ = self.write_channel_attr(
            PLUTO_PHY_DEVICE,
            IioDirection::Output,
            "altvoltage0",
            "frequency",
            &freq_hz.to_string(),
        )?;
        self.center_freq_hz = freq_hz;
        Ok(())
    }

    /// Read the TX LO frequency (`ad9361-phy` `output` `altvoltage1` `frequency`).
    pub fn get_tx_lo_freq(&mut self) -> Result<u64, HwError> {
        let raw = self.read_channel_attr(
            PLUTO_PHY_DEVICE,
            IioDirection::Output,
            "altvoltage1",
            "frequency",
        )?;
        parse_u64_attr("TX LO frequency", &raw)
    }

    /// Read the baseband sampling frequency (`ad9361-phy` `input` `voltage0` `sampling_frequency`).
    pub fn get_sample_rate(&mut self) -> Result<u32, HwError> {
        let raw = self.read_channel_attr(
            PLUTO_PHY_DEVICE,
            IioDirection::Input,
            "voltage0",
            "sampling_frequency",
        )?;
        let rate = parse_u64_attr("sampling_frequency", &raw)?;
        let rate_u32 = u32::try_from(rate)
            .map_err(|_| HwError::Protocol(format!("sample rate overflows u32: {rate}")))?;
        if rate_u32 == 0 {
            return Err(HwError::InvalidSampleRate(0));
        }
        Ok(rate_u32)
    }

    /// Read the RX analog RF bandwidth (`ad9361-phy` `input` `voltage0` `rf_bandwidth`).
    pub fn get_rf_bandwidth(&mut self) -> Result<u32, HwError> {
        let raw = self.read_channel_attr(
            PLUTO_PHY_DEVICE,
            IioDirection::Input,
            "voltage0",
            "rf_bandwidth",
        )?;
        let bw = parse_u64_attr("rf_bandwidth", &raw)?;
        let bw_u32 = u32::try_from(bw)
            .map_err(|_| HwError::Protocol(format!("rf_bandwidth overflows u32: {bw}")))?;
        if bw_u32 == 0 {
            return Err(HwError::InvalidSampleRate(0));
        }
        Ok(bw_u32)
    }

    /// Set the RX analog RF bandwidth in Hz.
    pub fn set_rf_bandwidth(&mut self, bandwidth_hz: u32) -> Result<(), HwError> {
        if bandwidth_hz == 0 || bandwidth_hz > self.info.max_sample_rate_hz {
            return Err(HwError::InvalidSampleRate(bandwidth_hz));
        }
        let _ = self.write_channel_attr(
            PLUTO_PHY_DEVICE,
            IioDirection::Input,
            "voltage0",
            "rf_bandwidth",
            &bandwidth_hz.to_string(),
        )?;
        self.rf_bandwidth_hz = bandwidth_hz;
        Ok(())
    }

    /// Read the current AD9361 RX gain control mode.
    pub fn get_gain_control_mode(&mut self) -> Result<PlutoGainMode, HwError> {
        let raw = self.read_channel_attr(
            PLUTO_PHY_DEVICE,
            IioDirection::Input,
            "voltage0",
            "gain_control_mode",
        )?;
        PlutoGainMode::parse(&raw)
    }

    /// Set the AD9361 RX gain control mode.
    pub fn set_gain_control_mode(&mut self, mode: PlutoGainMode) -> Result<(), HwError> {
        let _ = self.write_channel_attr(
            PLUTO_PHY_DEVICE,
            IioDirection::Input,
            "voltage0",
            "gain_control_mode",
            mode.as_str(),
        )?;
        Ok(())
    }

    /// Read the RX hardware gain in dB (strips optional trailing `" dB"` suffix).
    pub fn get_hardware_gain_db(&mut self) -> Result<f32, HwError> {
        let raw = self.read_channel_attr(
            PLUTO_PHY_DEVICE,
            IioDirection::Input,
            "voltage0",
            "hardwaregain",
        )?;
        let trimmed = raw.trim();
        let numeric = trimmed.strip_suffix("dB").unwrap_or(trimmed).trim();
        let val = numeric.parse::<f32>().map_err(|err| {
            HwError::Protocol(format!("invalid AD9361 hardwaregain '{raw}': {err}"))
        })?;
        if !val.is_finite() {
            return Err(HwError::Protocol(format!(
                "non-finite AD9361 hardwaregain '{raw}'"
            )));
        }
        Ok(val)
    }

    /// Set the RX hardware gain in dB (caller should select [`PlutoGainMode::Manual`] first).
    pub fn set_hardware_gain_db(&mut self, gain_db: f32) -> Result<(), HwError> {
        if !gain_db.is_finite() {
            return Err(HwError::Protocol(format!(
                "AD9361 hardwaregain must be finite, got {gain_db}"
            )));
        }
        if !(-10.0..=80.0).contains(&gain_db) {
            return Err(HwError::Protocol(format!(
                "AD9361 hardwaregain {gain_db} dB out of supported envelope (-10.0..=80.0 dB)"
            )));
        }
        let formatted = format!("{gain_db:.1}");
        let _ = self.write_channel_attr(
            PLUTO_PHY_DEVICE,
            IioDirection::Input,
            "voltage0",
            "hardwaregain",
            &formatted,
        )?;
        Ok(())
    }

    /// Upload an embedded [`Ad9361FirProfile`] into `ad9361-phy` `filter_fir_config`.
    pub fn apply_fir_profile(&mut self, profile: &Ad9361FirProfile) -> Result<(), HwError> {
        profile.validate()?;
        let config = profile.format_iio_filter_config();
        let _ = self.write_device_attr(PLUTO_PHY_DEVICE, "filter_fir_config", &config)?;
        Ok(())
    }

    /// Enable or disable the AD9361 RX FIR filter (`filter_fir_en`).
    pub fn set_fir_enabled(&mut self, enabled: bool) -> Result<(), HwError> {
        let value = if enabled { "1" } else { "0" };
        let _ = self.write_channel_attr(
            PLUTO_PHY_DEVICE,
            IioDirection::Input,
            "voltage0",
            "filter_fir_en",
            value,
        )?;
        Ok(())
    }

    /// Cached RX RF bandwidth in Hz.
    pub fn rf_bandwidth_hz(&self) -> u32 {
        self.rf_bandwidth_hz
    }

    fn write_all(&mut self, data: &[u8]) -> Result<(), HwError> {
        self.reader
            .get_mut()
            .write_all(data)
            .map_err(|err| HwError::Io(format!("iiod write error: {err}")))
    }

    fn read_line_trimmed(&mut self) -> Result<String, HwError> {
        let mut buf = Vec::new();
        let mut too_long = false;
        loop {
            let available = self.reader.fill_buf().map_err(|err| {
                if err.kind() == std::io::ErrorKind::UnexpectedEof {
                    HwError::EndOfStream
                } else {
                    HwError::Io(format!("iiod read error: {err}"))
                }
            })?;
            if available.is_empty() {
                if too_long {
                    return Err(HwError::Protocol(format!(
                        "iiod response line exceeds limit {MAX_IIOD_LINE_BYTES}"
                    )));
                }
                if buf.is_empty() {
                    return Err(HwError::EndOfStream);
                }
                break;
            }
            if let Some(pos) = available.iter().position(|&b| b == b'\n') {
                if !too_long && buf.len().saturating_add(pos + 1) <= MAX_IIOD_LINE_BYTES {
                    buf.extend_from_slice(&available[..=pos]);
                } else {
                    too_long = true;
                }
                self.reader.consume(pos + 1);
                break;
            }
            let chunk_len = available.len();
            if !too_long && buf.len().saturating_add(chunk_len) <= MAX_IIOD_LINE_BYTES {
                buf.extend_from_slice(available);
            } else {
                too_long = true;
                buf.clear();
            }
            self.reader.consume(chunk_len);
        }
        if too_long {
            return Err(HwError::Protocol(format!(
                "iiod response line exceeds limit {MAX_IIOD_LINE_BYTES}"
            )));
        }
        let text = String::from_utf8(buf)
            .map_err(|err| HwError::Protocol(format!("non-UTF-8 iiod response line: {err}")))?;
        Ok(text.trim_end_matches(['\r', '\n']).to_string())
    }

    fn read_status_i64(&mut self, op: &str) -> Result<i64, HwError> {
        let line = self.read_line_trimmed()?;
        line.trim()
            .parse::<i64>()
            .map_err(|err| HwError::Protocol(format!("invalid iiod {op} status '{line}': {err}")))
    }

    fn read_status_nonneg(&mut self, op: &str) -> Result<usize, HwError> {
        let code = self.read_status_i64(op)?;
        if code < 0 {
            return Err(HwError::DeviceError(format!(
                "iiod {op} failed with errno {code}"
            )));
        }
        usize::try_from(code)
            .map_err(|_| HwError::Protocol(format!("iiod {op} status overflows usize: {code}")))
    }

    fn read_attr_payload(&mut self) -> Result<String, HwError> {
        let len = self.read_status_nonneg("READ")?;
        if len > MAX_IIOD_ATTR_BYTES {
            return Err(HwError::Protocol(format!(
                "iiod READ payload length {len} exceeds limit {MAX_IIOD_ATTR_BYTES}"
            )));
        }
        let mut buf = vec![0u8; len];
        self.reader.read_exact(&mut buf).map_err(|err| {
            if err.kind() == std::io::ErrorKind::UnexpectedEof {
                HwError::EndOfStream
            } else {
                HwError::Io(format!("iiod READ payload error: {err}"))
            }
        })?;
        let text = String::from_utf8_lossy(&buf);
        Ok(text.trim_end_matches(['\0', '\r', '\n']).to_string())
    }

    fn read_buf_raw(&mut self, requested_bytes: usize) -> Result<(u64, usize), HwError> {
        let cmd = format_readbuf_cmd(PLUTO_RX_DEVICE, requested_bytes);
        self.write_all(cmd.as_bytes())?;
        let byte_count = self.read_status_i64("READBUF")?;
        if byte_count == 0 {
            return Err(HwError::EndOfStream);
        }
        if byte_count < 0 {
            return Err(HwError::DeviceError(format!(
                "iiod READBUF failed with errno {byte_count}"
            )));
        }
        let byte_count = usize::try_from(byte_count).map_err(|_| {
            HwError::Protocol(format!("iiod READBUF length overflows usize: {byte_count}"))
        })?;
        if byte_count > MAX_IIOD_READBUF_BYTES {
            return Err(HwError::Protocol(format!(
                "iiod READBUF length {byte_count} exceeds limit {MAX_IIOD_READBUF_BYTES}"
            )));
        }
        let mask_line = self.read_line_trimmed()?;
        let mask_trimmed = mask_line.trim();
        let mask_hex = mask_trimmed
            .strip_prefix("0x")
            .or_else(|| mask_trimmed.strip_prefix("0X"))
            .unwrap_or(mask_trimmed);
        let mask = u64::from_str_radix(mask_hex, 16).map_err(|err| {
            HwError::Protocol(format!("invalid iiod READBUF mask '{mask_line}': {err}"))
        })?;

        self.raw_buf.resize(byte_count, 0);
        self.reader
            .read_exact(&mut self.raw_buf[..byte_count])
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::UnexpectedEof {
                    HwError::EndOfStream
                } else {
                    HwError::Io(format!("iiod READBUF data error: {err}"))
                }
            })?;
        Ok((mask, byte_count))
    }
}

impl SdrBackend for PlutoIiodClient {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn tune(&mut self, center_freq_hz: u64) -> Result<(), HwError> {
        self.set_rx_lo_freq(center_freq_hz)
    }

    fn set_sample_rate(&mut self, sample_rate_hz: u32) -> Result<(), HwError> {
        if sample_rate_hz == 0 || sample_rate_hz > self.info.max_sample_rate_hz {
            return Err(HwError::InvalidSampleRate(sample_rate_hz));
        }
        let _ = self.write_channel_attr(
            PLUTO_PHY_DEVICE,
            IioDirection::Input,
            "voltage0",
            "sampling_frequency",
            &sample_rate_hz.to_string(),
        )?;
        self.sample_rate_hz = sample_rate_hz;
        Ok(())
    }

    fn set_gain(&mut self, gain_db: Option<f32>) -> Result<(), HwError> {
        match gain_db {
            None => self.set_gain_control_mode(PlutoGainMode::SlowAttack),
            Some(db) => {
                self.set_gain_control_mode(PlutoGainMode::Manual)?;
                self.set_hardware_gain_db(db)
            }
        }
    }

    fn read_block(&mut self, num_samples: usize) -> Result<IqBlock, HwError> {
        let requested_bytes = num_samples.checked_mul(4).ok_or_else(|| {
            HwError::Protocol(format!("iiod read_block size {num_samples} overflows"))
        })?;
        if requested_bytes > MAX_IIOD_READBUF_BYTES {
            return Err(HwError::Protocol(format!(
                "iiod read_block bytes {requested_bytes} exceeds limit {MAX_IIOD_READBUF_BYTES}"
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
        if !self.buffer_open {
            self.open_rx_buffer(num_samples.max(self.buffer_samples))?;
        }
        let (_mask, byte_count) = self.read_buf_raw(requested_bytes)?;
        let aligned = (byte_count / 4) * 4;
        let mut samples = Vec::with_capacity(aligned / 4);
        for chunk in self.raw_buf[..aligned].chunks_exact(4) {
            samples.push(ad9361_ci16_le_to_complex([
                chunk[0], chunk[1], chunk[2], chunk[3],
            ]));
        }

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
            false,
        ))
    }
}

impl Drop for PlutoIiodClient {
    fn drop(&mut self) {
        let sock = self.reader.get_mut();
        let _ = sock.set_write_timeout(Some(DROP_SHUTDOWN_TIMEOUT));
        if self.buffer_open {
            let cmd = format_close_cmd(PLUTO_RX_DEVICE);
            let _ = sock.write_all(cmd.as_bytes());
            self.buffer_open = false;
        }
        let _ = sock.write_all(b"EXIT\n");
        let _ = sock.shutdown(Shutdown::Both);
    }
}

fn parse_u64_attr(name: &str, raw: &str) -> Result<u64, HwError> {
    raw.trim()
        .parse::<u64>()
        .map_err(|err| HwError::Protocol(format!("invalid AD9361 {name} '{raw}': {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn embedded_fir_profiles_are_valid_symmetric_and_unity_gain() {
        for profile in [&PLUTO_FIR_DECIM2, &PLUTO_FIR_DECIM4] {
            profile.validate().expect("valid FIR profile");
            assert_eq!(profile.rx_taps.len(), 64);
            assert_eq!(profile.rx_dc_gain(), 32_768);
            for i in 0..32 {
                assert_eq!(profile.rx_taps[i], profile.rx_taps[63 - i]);
            }
            let text = profile.format_iio_filter_config();
            assert!(text.starts_with(&format!(
                "RX 3 GAIN {} DEC {}\nTX 3 GAIN {} INT {}\n",
                profile.rx_gain_db,
                profile.rx_decimation,
                profile.tx_gain_db,
                profile.tx_interpolation
            )));
            assert!(text.contains("0,0\n"));
        }
    }

    #[test]
    fn ad9361_sample_conversion_scales_12bit_range() {
        let pos = ad9361_ci16_le_to_complex([0x00, 0x08, 0x00, 0x00]); // +2048, 0
        assert!((pos.re - 1.0).abs() < 1.0e-5);
        assert!(pos.im.abs() < 1.0e-5);

        let neg = ad9361_ci16_le_to_complex([0x00, 0x00, 0x00, 0xF8]); // 0, -2048
        assert!(neg.re.abs() < 1.0e-5);
        assert!((neg.im + 1.0).abs() < 1.0e-5);

        let mid = ad9361_ci16_le_to_complex([0x00, 0x04, 0x00, 0xFC]); // +1024, -1024
        assert!((mid.re - 0.5).abs() < 1.0e-5);
        assert!((mid.im + 0.5).abs() < 1.0e-5);
    }

    fn spawn_mock_iiod(listener: TcpListener) -> thread::JoinHandle<(bool, bool, bool)> {
        thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream);
            let mut attrs: HashMap<String, String> = HashMap::from([
                (
                    "ad9361-phy:output:altvoltage0:frequency".to_string(),
                    "2400000000".to_string(),
                ),
                (
                    "ad9361-phy:input:voltage0:sampling_frequency".to_string(),
                    "2500000".to_string(),
                ),
                (
                    "ad9361-phy:input:voltage0:rf_bandwidth".to_string(),
                    "2000000".to_string(),
                ),
                (
                    "ad9361-phy:input:voltage0:gain_control_mode".to_string(),
                    "slow_attack".to_string(),
                ),
                (
                    "ad9361-phy:input:voltage0:hardwaregain".to_string(),
                    "32.000000 dB".to_string(),
                ),
            ]);
            let (mut opened, mut closed, mut fir_written) = (false, false, false);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).expect("read line") == 0 {
                    break;
                }
                let parts: Vec<&str> = line.split_whitespace().collect();
                match parts.as_slice() {
                    ["HELP"] => {
                        reader
                            .get_mut()
                            .write_all(b"HELP READ WRITE OPEN CLOSE READBUF EXIT\n")
                            .expect("write help");
                    }
                    ["READ", dev, attr] => {
                        write_attr_reply(reader.get_mut(), attrs.get(&format!("{dev}:{attr}")));
                    }
                    ["READ", dev, dir, chan, attr] => {
                        let key = format!("{dev}:{dir}:{chan}:{attr}");
                        write_attr_reply(reader.get_mut(), attrs.get(&key));
                    }
                    ["WRITE", dev, attr, len_s] => {
                        let val = read_write_payload(&mut reader, len_s);
                        if *dev == PLUTO_PHY_DEVICE && *attr == "filter_fir_config" {
                            fir_written = val.contains("DEC 4");
                        }
                        attrs.insert(format!("{dev}:{attr}"), val);
                    }
                    ["WRITE", dev, dir, chan, attr, len_s] => {
                        let val = read_write_payload(&mut reader, len_s);
                        attrs.insert(format!("{dev}:{dir}:{chan}:{attr}"), val);
                    }
                    ["OPEN", dev, _samples, _mask] if *dev == PLUTO_RX_DEVICE => {
                        opened = true;
                        reader.get_mut().write_all(b"0\n").expect("open ack");
                    }
                    ["READBUF", dev, bytes_s] if *dev == PLUTO_RX_DEVICE && opened => {
                        assert_eq!(bytes_s.parse::<usize>().expect("bytes"), 16);
                        let mut raw = Vec::with_capacity(16);
                        for (i, q) in [(1024i16, -1024i16), (2048, 0), (0, -2048), (-512, 512)] {
                            raw.extend_from_slice(&i.to_le_bytes());
                            raw.extend_from_slice(&q.to_le_bytes());
                        }
                        reader
                            .get_mut()
                            .write_all(format!("{}\n00000003\n", raw.len()).as_bytes())
                            .expect("readbuf hdr");
                        reader.get_mut().write_all(&raw).expect("readbuf data");
                    }
                    ["CLOSE", dev] if *dev == PLUTO_RX_DEVICE => {
                        closed = true;
                        opened = false;
                        reader.get_mut().write_all(b"0\n").expect("close ack");
                    }
                    ["EXIT"] => break,
                    other => panic!("unexpected iiod command: {other:?}"),
                }
            }
            (opened, closed, fir_written)
        })
    }

    fn write_attr_reply(sock: &mut std::net::TcpStream, value: Option<&String>) {
        if let Some(val) = value {
            let payload = format!("{val}\n");
            let resp = format!("{}\n{payload}", payload.len());
            sock.write_all(resp.as_bytes()).expect("read reply");
        } else {
            sock.write_all(b"-2\n").expect("enoent");
        }
    }

    fn read_write_payload(reader: &mut BufReader<std::net::TcpStream>, len_s: &str) -> String {
        let len: usize = len_s.parse().expect("len");
        let mut buf = vec![0u8; len];
        reader.read_exact(&mut buf).expect("write body");
        reader
            .get_mut()
            .write_all(format!("{len}\n").as_bytes())
            .expect("write ack");
        String::from_utf8_lossy(&buf).to_string()
    }

    #[test]
    fn loopback_mock_iiod_handles_attrs_fir_open_readbuf_close_and_errors() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = spawn_mock_iiod(listener);

        let mut client = PlutoIiodClient::connect(addr).expect("connect");
        assert!(client.help().expect("help").contains("READBUF"));
        assert_eq!(client.get_rx_lo_freq().expect("lo"), 2_400_000_000);
        client.tune(435_000_000).expect("tune");
        assert_eq!(client.get_rx_lo_freq().expect("lo2"), 435_000_000);

        client.set_sample_rate(1_000_000).expect("sr");
        assert_eq!(client.get_sample_rate().expect("get sr"), 1_000_000);

        client.set_rf_bandwidth(800_000).expect("bw");
        assert_eq!(client.get_rf_bandwidth().expect("get bw"), 800_000);

        assert_eq!(
            client.get_gain_control_mode().expect("mode"),
            PlutoGainMode::SlowAttack
        );
        client.set_gain(Some(45.5)).expect("gain");
        assert_eq!(
            client.get_gain_control_mode().expect("mode manual"),
            PlutoGainMode::Manual
        );
        assert!((client.get_hardware_gain_db().expect("hwgain") - 45.5).abs() < 1.0e-3);

        client.apply_fir_profile(&PLUTO_FIR_DECIM4).expect("fir");
        client.set_fir_enabled(true).expect("fir en");

        // Negative errno propagation
        assert!(matches!(
            client.read_device_attr(PLUTO_PHY_DEVICE, "nonexistent"),
            Err(HwError::DeviceError(_))
        ));

        client.open_rx_buffer(4).expect("open");
        assert!(client.is_rx_buffer_open());
        let block = client.read_block(4).expect("read_block");
        assert_eq!(block.samples.len(), 4);
        assert_eq!(block.center_freq_hz, 435_000_000);
        assert_eq!(block.sample_rate_hz, 1_000_000);
        assert!((block.samples[0].re - 0.5).abs() < 1.0e-5);
        assert!((block.samples[0].im + 0.5).abs() < 1.0e-5);
        assert!((block.samples[1].re - 1.0).abs() < 1.0e-5);
        assert!((block.samples[2].im + 1.0).abs() < 1.0e-5);
        assert!((block.samples[3].re + 0.25).abs() < 1.0e-5);
        assert!((block.samples[3].im - 0.25).abs() < 1.0e-5);

        client.close_rx_buffer().expect("close");
        assert!(!client.is_rx_buffer_open());
        drop(client);

        let (still_open, closed, fir_written) = server.join().expect("server join");
        assert!(!still_open);
        assert!(closed);
        assert!(fir_written);
    }

    #[test]
    fn handles_framing_errors_oversized_lengths_and_validation() {
        // Out-of-range AD9361 12-bit samples clamp cleanly to [-1, 1].
        let sat_hi = ad9361_ci16_le_to_complex([0xFF, 0x7F, 0x00, 0x80]); // i16::MAX, i16::MIN
        assert_eq!(sat_hi.re, 1.0);
        assert_eq!(sat_hi.im, -1.0);

        // Gain mode parser rejects unknown strings.
        assert!(matches!(
            PlutoGainMode::parse("invalid_mode"),
            Err(HwError::Protocol(_))
        ));

        // FIR profile validation rejects invalid decimation, interpolation, and tap counts.
        let bad_decim = Ad9361FirProfile {
            rx_decimation: 3,
            ..PLUTO_FIR_DECIM2
        };
        assert!(matches!(bad_decim.validate(), Err(HwError::Protocol(_))));
        let bad_taps = Ad9361FirProfile {
            rx_taps: &[1, 2, 3],
            ..PLUTO_FIR_DECIM2
        };
        assert!(matches!(bad_taps.validate(), Err(HwError::Protocol(_))));

        // Exercise oversized READ/READBUF, errno, bad status, bad hex mask, zero-len EOF, and unaligned READBUF.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream);
            let mut line = String::new();

            // 1. Oversized READ length
            reader.read_line(&mut line).expect("read1");
            reader
                .get_mut()
                .write_all(format!("{}\n", MAX_IIOD_ATTR_BYTES + 1).as_bytes())
                .expect("reply1");

            // 2. Malformed status line
            line.clear();
            reader.read_line(&mut line).expect("read2");
            reader
                .get_mut()
                .write_all(b"NOT_A_NUMBER\n")
                .expect("reply2");

            // 3. OPEN succeeds
            line.clear();
            reader.read_line(&mut line).expect("open");
            reader.get_mut().write_all(b"0\n").expect("open ok");

            // 4. Oversized READBUF length
            line.clear();
            reader.read_line(&mut line).expect("rb1");
            reader
                .get_mut()
                .write_all(format!("{}\n", MAX_IIOD_READBUF_BYTES + 1).as_bytes())
                .expect("rb1 reply");

            // 5. READBUF returning 0 -> EndOfStream
            line.clear();
            reader.read_line(&mut line).expect("rb2");
            reader.get_mut().write_all(b"0\n").expect("rb2 reply");

            // 6. READBUF returning negative errno -> DeviceError
            line.clear();
            reader.read_line(&mut line).expect("rb3");
            reader.get_mut().write_all(b"-110\n").expect("rb3 reply");

            // 7. READBUF returning invalid hex mask -> Protocol
            line.clear();
            reader.read_line(&mut line).expect("rb4");
            reader
                .get_mut()
                .write_all(b"4\nZZZZZZZZ\n")
                .expect("rb4 reply");

            // 8. READBUF returning unaligned byte count (6 bytes = 1 complete complex sample)
            line.clear();
            reader.read_line(&mut line).expect("rb5");
            reader
                .get_mut()
                .write_all(b"6\n00000003\n\x00\x04\x00\xfc\xaa\xbb")
                .expect("rb5 reply");

            // 9. Truncated READ payload -> EndOfStream
            line.clear();
            reader.read_line(&mut line).expect("read3");
            reader.get_mut().write_all(b"16\nabcd").expect("reply3");
        });

        let mut client = PlutoIiodClient::connect(addr).expect("connect");
        assert!(matches!(
            client.read_device_attr(PLUTO_PHY_DEVICE, "big"),
            Err(HwError::Protocol(_))
        ));
        assert!(matches!(
            client.read_device_attr(PLUTO_PHY_DEVICE, "bad"),
            Err(HwError::Protocol(_))
        ));
        client.open_rx_buffer(4).expect("open");
        assert!(matches!(client.read_block(2), Err(HwError::Protocol(_))));
        assert_eq!(client.read_block(2).err(), Some(HwError::EndOfStream));
        assert!(matches!(client.read_block(2), Err(HwError::DeviceError(_))));
        assert!(matches!(client.read_block(2), Err(HwError::Protocol(_))));
        let unaligned = client.read_block(2).expect("unaligned read");
        assert_eq!(unaligned.samples.len(), 1);
        assert!((unaligned.samples[0].re - 0.5).abs() < 1.0e-5);
        assert!((unaligned.samples[0].im + 0.5).abs() < 1.0e-5);

        assert_eq!(
            client.set_sample_rate(0).err(),
            Some(HwError::InvalidSampleRate(0))
        );
        assert_eq!(
            client.set_rf_bandwidth(0).err(),
            Some(HwError::InvalidSampleRate(0))
        );

        assert_eq!(
            client.read_device_attr(PLUTO_PHY_DEVICE, "trunc").err(),
            Some(HwError::EndOfStream)
        );
        drop(client);
        server.join().expect("server join");
    }

    #[test]
    fn rejects_non_utf8_oversized_lines_nonfinite_gain_and_invalid_fir() {
        // FIR validation edge cases.
        let bad_interp = Ad9361FirProfile {
            tx_interpolation: 8,
            ..PLUTO_FIR_DECIM2
        };
        assert!(matches!(bad_interp.validate(), Err(HwError::Protocol(_))));
        let empty_taps = Ad9361FirProfile {
            tx_taps: &[],
            ..PLUTO_FIR_DECIM2
        };
        assert!(matches!(empty_taps.validate(), Err(HwError::Protocol(_))));
        let too_many_taps = Ad9361FirProfile {
            rx_taps: &[0i16; 144],
            ..PLUTO_FIR_DECIM2
        };
        assert!(matches!(
            too_many_taps.validate(),
            Err(HwError::Protocol(_))
        ));

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream);
            let mut line = String::new();

            // 1. Non-UTF-8 status line
            reader.read_line(&mut line).expect("r1");
            reader
                .get_mut()
                .write_all(&[0xFF, 0xFE, 0x80, b'\n'])
                .expect("non-utf8");

            // 2. Oversized line > MAX_IIOD_LINE_BYTES
            line.clear();
            reader.read_line(&mut line).expect("r2");
            let big_line = vec![b'9'; MAX_IIOD_LINE_BYTES + 64];
            reader.get_mut().write_all(&big_line).expect("big line");
            reader.get_mut().write_all(b"\n").expect("big nl");

            // 3. Non-finite hardwaregain reply ("NaN dB")
            line.clear();
            reader.read_line(&mut line).expect("r3");
            let payload = b"NaN dB\n";
            reader
                .get_mut()
                .write_all(format!("{}\n", payload.len()).as_bytes())
                .expect("len");
            reader.get_mut().write_all(payload).expect("nan");

            // 4. Non-finite hardwaregain reply ("inf dB")
            line.clear();
            reader.read_line(&mut line).expect("r4");
            let payload = b"inf dB\n";
            reader
                .get_mut()
                .write_all(format!("{}\n", payload.len()).as_bytes())
                .expect("len");
            reader.get_mut().write_all(payload).expect("inf");

            // 5. sampling_frequency overflowing u32
            line.clear();
            reader.read_line(&mut line).expect("r5");
            let payload = b"9999999999999\n";
            reader
                .get_mut()
                .write_all(format!("{}\n", payload.len()).as_bytes())
                .expect("len");
            reader.get_mut().write_all(payload).expect("overflow sr");

            // 6. Truncated EOF on HELP
            line.clear();
            reader.read_line(&mut line).expect("r6");
        });

        let mut client = PlutoIiodClient::connect(addr).expect("connect");
        assert!(matches!(
            client.read_device_attr(PLUTO_PHY_DEVICE, "bad_utf8"),
            Err(HwError::Protocol(_))
        ));
        assert!(matches!(
            client.read_device_attr(PLUTO_PHY_DEVICE, "huge_line"),
            Err(HwError::Protocol(_))
        ));
        assert!(matches!(
            client.get_hardware_gain_db(),
            Err(HwError::Protocol(_))
        ));
        assert!(matches!(
            client.get_hardware_gain_db(),
            Err(HwError::Protocol(_))
        ));
        assert!(matches!(
            client.get_sample_rate(),
            Err(HwError::Protocol(_))
        ));
        assert!(matches!(
            client.set_hardware_gain_db(f32::NAN),
            Err(HwError::Protocol(_))
        ));
        assert!(matches!(
            client.read_block(MAX_IIOD_READBUF_BYTES / 4 + 1),
            Err(HwError::Protocol(_))
        ));
        assert!(matches!(
            client.read_block(usize::MAX),
            Err(HwError::Protocol(_))
        ));
        assert_eq!(client.help().err(), Some(HwError::EndOfStream));
        drop(client);
        server.join().expect("server join");
    }

    #[test]
    fn rejects_zero_rates_zero_open_double_prefix_mask_and_truncated_readbuf() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream);
            let mut line = String::new();

            // 1. sampling_frequency = 0
            reader.read_line(&mut line).expect("r1");
            reader.get_mut().write_all(b"2\n0\n").expect("sr0");

            // 2. rf_bandwidth = 0
            line.clear();
            reader.read_line(&mut line).expect("r2");
            reader.get_mut().write_all(b"2\n0\n").expect("bw0");

            // 3. hardwaregain = "10.0 dBdB"
            line.clear();
            reader.read_line(&mut line).expect("r3");
            reader
                .get_mut()
                .write_all(b"10\n10.0 dBdB\n")
                .expect("bad gain");

            // 4. OPEN succeeds
            line.clear();
            reader.read_line(&mut line).expect("open");
            reader.get_mut().write_all(b"0\n").expect("open ok");

            // 5. READBUF with malformed double hex prefix "0x0x03"
            line.clear();
            reader.read_line(&mut line).expect("rb1");
            reader
                .get_mut()
                .write_all(b"4\n0x0x03\n")
                .expect("bad mask");

            // 6. READBUF claiming 16 bytes then closing after 6 bytes
            line.clear();
            reader.read_line(&mut line).expect("rb2");
            reader
                .get_mut()
                .write_all(b"16\n00000003\n\x00\x01\x02\x03\x04\x05")
                .expect("trunc rb");
        });

        let mut client = PlutoIiodClient::connect(addr).expect("connect");
        assert!(matches!(
            client.open_buffer(PLUTO_RX_DEVICE, 0, PLUTO_RX_IQ_MASK, false),
            Err(HwError::Protocol(_))
        ));
        let empty = client.read_block(0).expect("zero-len read before open");
        assert_eq!(empty.samples.len(), 0);
        assert!(!client.is_rx_buffer_open());

        assert_eq!(
            client.get_sample_rate().err(),
            Some(HwError::InvalidSampleRate(0))
        );
        assert_eq!(
            client.get_rf_bandwidth().err(),
            Some(HwError::InvalidSampleRate(0))
        );
        assert!(matches!(
            client.get_hardware_gain_db(),
            Err(HwError::Protocol(_))
        ));
        client.open_rx_buffer(4).expect("open");
        assert!(matches!(client.read_block(2), Err(HwError::Protocol(_))));
        assert_eq!(client.read_block(4).err(), Some(HwError::EndOfStream));
        drop(client);
        server.join().expect("server join");
    }

    #[test]
    fn enforces_freq_rate_bw_gain_timeout_bounds_and_clean_drop_on_dead_socket() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            // OPEN succeeds, then server drops abruptly leaving buffer_open == true.
            reader.read_line(&mut line).expect("open");
            reader.get_mut().write_all(b"0\n").expect("open ok");
        });

        assert!(matches!(
            PlutoIiodClient::connect_timeout(addr, Duration::ZERO),
            Err(HwError::Unavailable(_))
        ));

        let mut client =
            PlutoIiodClient::connect_timeout(addr, Duration::from_millis(500)).expect("connect");
        assert!(matches!(client.tune(0), Err(HwError::Protocol(_))));
        assert!(matches!(
            client.tune(6_000_000_001),
            Err(HwError::Protocol(_))
        ));
        assert_eq!(
            client.set_sample_rate(61_440_001).err(),
            Some(HwError::InvalidSampleRate(61_440_001))
        );
        assert_eq!(
            client.set_rf_bandwidth(61_440_001).err(),
            Some(HwError::InvalidSampleRate(61_440_001))
        );
        assert!(matches!(
            client.set_hardware_gain_db(-15.0),
            Err(HwError::Protocol(_))
        ));
        assert!(matches!(
            client.set_hardware_gain_db(85.0),
            Err(HwError::Protocol(_))
        ));

        client.open_rx_buffer(4).expect("open");
        server.join().expect("server exits");
        // Drop with buffer_open == true against closed peer must not panic or hang.
        drop(client);
    }
}
