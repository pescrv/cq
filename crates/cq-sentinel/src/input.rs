//! Device URI parsing/opening (`--device`) and offline file input loaders (`--input`).

use std::fmt;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use cq_hw::{
    ci16_le_to_complex, cu8_to_complex, HwError, PlutoIiodClient, RtlTcpSource, SdrBackend,
    SigMfSource, SimDevice, SpyServerSource, DEFAULT_IIOD_PORT, DEFAULT_SPYSERVER_PORT,
};

/// Default TCP port used by `rtl_tcp` when omitted from `rtl_tcp://<host>`.
pub const DEFAULT_RTL_TCP_PORT: u16 = 1234;

/// Safety cap for in-memory sample loading on UTC-windowed decoders (~256 MiB as `f32`).
pub const MAX_IN_MEMORY_SAMPLES: usize = 64 * 1024 * 1024;

const WAV_EXT_PCM_GUID: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];
const WAV_EXT_IEEE_FLOAT_GUID: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

/// Parsed `--device` backend selector URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceUri {
    Sim,
    RtlTcp { addr: String },
    Pluto { addr: String },
    SpyServer { addr: String },
    SigMf { path: String },
}

impl DeviceUri {
    /// Parse a `--device` value (`sim`, `rtl_tcp://...`, `pluto://...`, `spyserver://...`, `sigmf://...`).
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(
                "empty --device value (expected sim, rtl_tcp://host[:port], pluto://host[:port], spyserver://host[:port], or sigmf://path)"
                    .to_string(),
            );
        }
        if trimmed.eq_ignore_ascii_case("sim") {
            return Ok(Self::Sim);
        }
        let Some((scheme, rest)) = trimmed.split_once("://") else {
            return Err(format!(
                "invalid --device '{raw}': expected sim, rtl_tcp://host[:port], pluto://host[:port], spyserver://host[:port], or sigmf://path"
            ));
        };
        match scheme.to_ascii_lowercase().as_str() {
            "rtl_tcp" => Ok(Self::RtlTcp {
                addr: parse_host_port(rest, DEFAULT_RTL_TCP_PORT, "rtl_tcp")?,
            }),
            "pluto" => Ok(Self::Pluto {
                addr: parse_host_port(rest, DEFAULT_IIOD_PORT, "pluto")?,
            }),
            "spyserver" => Ok(Self::SpyServer {
                addr: parse_host_port(rest, DEFAULT_SPYSERVER_PORT, "spyserver")?,
            }),
            "sigmf" => {
                if rest.is_empty() {
                    return Err("invalid sigmf:// URI: missing path".to_string());
                }
                Ok(Self::SigMf {
                    path: rest.to_string(),
                })
            }
            other => Err(format!(
                "unsupported --device scheme '{other}://': expected sim, rtl_tcp://, pluto://, spyserver://, or sigmf://"
            )),
        }
    }
}

impl fmt::Display for DeviceUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sim => f.write_str("sim"),
            Self::RtlTcp { addr } => write!(f, "rtl_tcp://{addr}"),
            Self::Pluto { addr } => write!(f, "pluto://{addr}"),
            Self::SpyServer { addr } => write!(f, "spyserver://{addr}"),
            Self::SigMf { path } => write!(f, "sigmf://{path}"),
        }
    }
}

fn parse_port(raw: &str, scheme: &str) -> Result<u16, String> {
    let port: u16 = raw
        .parse()
        .map_err(|_| format!("invalid {scheme}:// port '{raw}' (expected 1..=65535)"))?;
    if port == 0 {
        return Err(format!("invalid {scheme}:// port '0' (expected 1..=65535)"));
    }
    Ok(port)
}

fn parse_host_port(authority: &str, default_port: u16, scheme: &str) -> Result<String, String> {
    if authority.is_empty() {
        return Err(format!("invalid {scheme}:// URI: missing host"));
    }
    if authority.contains(char::is_whitespace) || authority.contains(['/', '?', '#']) {
        return Err(format!(
            "invalid {scheme}:// URI authority '{authority}': expected host[:port]"
        ));
    }

    if let Some(after_open) = authority.strip_prefix('[') {
        let Some((host, remainder)) = after_open.split_once(']') else {
            return Err(format!(
                "invalid {scheme}:// URI authority '{authority}': unclosed IPv6 bracket"
            ));
        };
        if host.is_empty() {
            return Err(format!("invalid {scheme}:// URI: empty IPv6 host"));
        }
        let port = if remainder.is_empty() {
            default_port
        } else if let Some(port_str) = remainder.strip_prefix(':') {
            parse_port(port_str, scheme)?
        } else {
            return Err(format!(
                "invalid {scheme}:// URI authority '{authority}': expected [ipv6][:port]"
            ));
        };
        return Ok(format!("[{host}]:{port}"));
    }

    if let Some((host, port_str)) = authority.split_once(':') {
        if host.is_empty() {
            return Err(format!("invalid {scheme}:// URI: missing host"));
        }
        if port_str.contains(':') {
            return Err(format!(
                "invalid {scheme}:// URI authority '{authority}': wrap IPv6 hosts in brackets"
            ));
        }
        let port = parse_port(port_str, scheme)?;
        Ok(format!("{host}:{port}"))
    } else {
        Ok(format!("{authority}:{default_port}"))
    }
}

/// Resolve the effective [`DeviceUri`] from optional `--device` and legacy `--sigmf` flags.
/// Defaults to [`DeviceUri::Sim`] when both are omitted.
pub fn resolve_device_uri(device: Option<&str>, sigmf: Option<&str>) -> Result<DeviceUri, String> {
    match (device, sigmf) {
        (Some(_), Some(_)) => Err("cannot specify both --device and --sigmf".to_string()),
        (Some(uri), None) => DeviceUri::parse(uri),
        (None, Some(path)) => Ok(DeviceUri::SigMf {
            path: path.to_string(),
        }),
        (None, None) => Ok(DeviceUri::Sim),
    }
}

/// Instantiate and configure an [`SdrBackend`] for the parsed [`DeviceUri`].
pub fn open_device(
    spec: &DeviceUri,
    center_freq_hz: u64,
    sample_rate_hz: u32,
) -> Result<Box<dyn SdrBackend>, String> {
    match spec {
        DeviceUri::Sim => Ok(Box::new(SimDevice::multi_carrier_preset(
            center_freq_hz,
            sample_rate_hz,
            cq_hw::DEFAULT_SIM_SEED,
        ))),
        DeviceUri::SigMf { path } => {
            let mut src = SigMfSource::open(path)
                .map_err(|e| format!("failed to open SigMF '{path}': {e}"))?;
            let _ = src.tune(center_freq_hz);
            Ok(Box::new(src))
        }
        DeviceUri::RtlTcp { addr } => {
            let mut src = RtlTcpSource::connect(addr.as_str())
                .map_err(|e| format!("failed to connect rtl_tcp://{addr}: {e}"))?;
            src.set_sample_rate(sample_rate_hz)
                .map_err(|e| format!("rtl_tcp://{addr} set_sample_rate failed: {e}"))?;
            src.tune(center_freq_hz)
                .map_err(|e| format!("rtl_tcp://{addr} tune failed: {e}"))?;
            Ok(Box::new(src))
        }
        DeviceUri::Pluto { addr } => {
            let mut src = PlutoIiodClient::connect(addr.as_str())
                .map_err(|e| format!("failed to connect pluto://{addr}: {e}"))?;
            src.set_sample_rate(sample_rate_hz)
                .map_err(|e| format!("pluto://{addr} set_sample_rate failed: {e}"))?;
            src.tune(center_freq_hz)
                .map_err(|e| format!("pluto://{addr} tune failed: {e}"))?;
            Ok(Box::new(src))
        }
        DeviceUri::SpyServer { addr } => {
            let mut src = SpyServerSource::connect(addr.as_str())
                .map_err(|e| format!("failed to connect spyserver://{addr}: {e}"))?;
            src.set_sample_rate(sample_rate_hz)
                .map_err(|e| format!("spyserver://{addr} set_sample_rate failed: {e}"))?;
            src.tune(center_freq_hz)
                .map_err(|e| format!("spyserver://{addr} tune failed: {e}"))?;
            Ok(Box::new(src))
        }
    }
}

/// Supported raw interleaved complex IQ binary file formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawIqFormat {
    Cu8,
    Cf32Le,
    Ci16Le,
}

impl RawIqFormat {
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            Self::Cu8 => 2,
            Self::Ci16Le => 4,
            Self::Cf32Le => 8,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cu8 => "cu8",
            Self::Cf32Le => "cf32_le",
            Self::Ci16Le => "ci16_le",
        }
    }
}

/// Streaming complex IQ file reader backed by either `SigMfSource` or a raw IQ file.
pub enum IqFileReader {
    SigMf {
        source: Box<SigMfSource>,
        sample_rate_hz: u32,
        center_freq_hz: Option<u64>,
        format: &'static str,
    },
    Raw {
        reader: BufReader<File>,
        format: RawIqFormat,
        sample_rate_hz: u32,
        scratch: Vec<u8>,
    },
}

impl IqFileReader {
    pub fn sample_rate_hz(&self) -> u32 {
        match self {
            Self::SigMf { sample_rate_hz, .. } | Self::Raw { sample_rate_hz, .. } => {
                *sample_rate_hz
            }
        }
    }

    pub fn center_freq_hz(&self) -> Option<u64> {
        match self {
            Self::SigMf { center_freq_hz, .. } => *center_freq_hz,
            Self::Raw { .. } => None,
        }
    }

    pub fn format_name(&self) -> &'static str {
        match self {
            Self::SigMf { format, .. } => format,
            Self::Raw { format, .. } => format.as_str(),
        }
    }

    /// Read up to `max_complex_samples` complex samples as interleaved `[I0, Q0, I1, Q1, ...]`.
    /// Returns an empty `Vec` on clean EOF.
    pub fn read_interleaved_iq(&mut self, max_complex_samples: usize) -> Result<Vec<f32>, String> {
        if max_complex_samples == 0 {
            return Ok(Vec::new());
        }
        match self {
            Self::SigMf { source, .. } => match source.read_block(max_complex_samples) {
                Ok(block) => {
                    let mut out = Vec::with_capacity(block.samples.len() * 2);
                    for s in block.samples {
                        out.push(s.re);
                        out.push(s.im);
                    }
                    Ok(out)
                }
                Err(HwError::EndOfStream) => Ok(Vec::new()),
                Err(err) => Err(format!("failed to read SigMF IQ samples: {err}")),
            },
            Self::Raw {
                reader,
                format,
                scratch,
                ..
            } => {
                let bps = format.bytes_per_sample();
                let want_bytes = max_complex_samples.saturating_mul(bps);
                scratch.resize(want_bytes, 0);
                let mut filled = 0usize;
                while filled < want_bytes {
                    match reader.read(&mut scratch[filled..want_bytes]) {
                        Ok(0) => break,
                        Ok(n) => filled += n,
                        Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(err) => return Err(format!("failed to read raw IQ file: {err}")),
                    }
                }
                let count = filled / bps;
                let data = &scratch[..count * bps];
                let mut out = Vec::with_capacity(count * 2);
                match format {
                    RawIqFormat::Cu8 => {
                        for chunk in data.chunks_exact(2) {
                            let c = cu8_to_complex(chunk[0], chunk[1]);
                            out.push(c.re);
                            out.push(c.im);
                        }
                    }
                    RawIqFormat::Ci16Le => {
                        for chunk in data.chunks_exact(4) {
                            let c = ci16_le_to_complex([chunk[0], chunk[1], chunk[2], chunk[3]]);
                            out.push(c.re);
                            out.push(c.im);
                        }
                    }
                    RawIqFormat::Cf32Le => {
                        for chunk in data.chunks_exact(8) {
                            out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
                            out.push(f32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]));
                        }
                    }
                }
                Ok(out)
            }
        }
    }
}

/// Decoded offline input passed via `cq-sentinel decode --input <path>`.
pub enum DecodedInput {
    /// Mono real-valued audio samples normalized to `[-1.0, 1.0]`.
    Audio {
        samples: Vec<f32>,
        sample_rate_hz: u32,
        format: &'static str,
    },
    /// Streaming complex IQ input (`SigMF` or raw `cu8`/`cf32`/`ci16`).
    Iq(IqFileReader),
}

enum DetectedInputKind {
    Wav,
    SigMf,
    Raw(RawIqFormat),
}

fn detect_input_kind(path: &Path) -> Result<DetectedInputKind, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    if let Some(ext) = ext.as_deref() {
        match ext {
            "sigmf-meta" | "sigmf-data" => return Ok(DetectedInputKind::SigMf),
            "wav" => return Ok(DetectedInputKind::Wav),
            "cu8" | "u8" => return Ok(DetectedInputKind::Raw(RawIqFormat::Cu8)),
            "cf32" | "cf32_le" | "fc32" => return Ok(DetectedInputKind::Raw(RawIqFormat::Cf32Le)),
            "ci16" | "cs16" | "sc16" => return Ok(DetectedInputKind::Raw(RawIqFormat::Ci16Le)),
            _ => {}
        }
    }

    // Content-based fallback when extension is unrecognized or missing.
    let mut file =
        File::open(path).map_err(|e| format!("failed to open input '{}': {e}", path.display()))?;
    let mut magic = [0u8; 12];
    let n = file
        .read(&mut magic)
        .map_err(|e| format!("failed to sniff input '{}': {e}", path.display()))?;
    if n >= 12 && &magic[0..4] == b"RIFF" && &magic[8..12] == b"WAVE" {
        return Ok(DetectedInputKind::Wav);
    }
    if n > 0 && magic[0] == b'{' {
        return Ok(DetectedInputKind::SigMf);
    }

    Err(format!(
        "unsupported input format for '{}': expected .wav, .sigmf-meta/.sigmf-data, .cu8, .cf32, or .ci16",
        path.display()
    ))
}

/// Open an offline file input for `cq-sentinel decode --input <path>`.
pub fn open_decode_input(
    path: &str,
    sample_rate_override: Option<u32>,
    default_sample_rate_hz: u32,
) -> Result<DecodedInput, String> {
    if sample_rate_override == Some(0) {
        return Err("--sample-rate must be greater than 0".to_string());
    }
    let file_path = Path::new(path);
    match detect_input_kind(file_path)? {
        DetectedInputKind::Wav => {
            let (samples, wav_rate, format) = load_wav_mono(file_path)?;
            let sample_rate_hz = sample_rate_override.unwrap_or(wav_rate);
            Ok(DecodedInput::Audio {
                samples,
                sample_rate_hz,
                format,
            })
        }
        DetectedInputKind::SigMf => {
            let source = SigMfSource::open(file_path)
                .map_err(|e| format!("failed to open SigMF input '{path}': {e}"))?;
            let meta_rate = source.info().max_sample_rate_hz;
            let sample_rate_hz = sample_rate_override.unwrap_or(meta_rate);
            let center_freq_hz = source
                .meta()
                .captures
                .first()
                .and_then(|c| c.frequency)
                .map(|f| f.round() as u64);
            let format = match source.data_type() {
                cq_hw::SigMfDataType::Cf32Le => "sigmf_cf32_le",
                cq_hw::SigMfDataType::Cu8 => "sigmf_cu8",
                cq_hw::SigMfDataType::Ci16Le => "sigmf_ci16_le",
            };
            Ok(DecodedInput::Iq(IqFileReader::SigMf {
                source: Box::new(source),
                sample_rate_hz,
                center_freq_hz,
                format,
            }))
        }
        DetectedInputKind::Raw(format) => {
            let file = File::open(file_path)
                .map_err(|e| format!("failed to open raw IQ input '{path}': {e}"))?;
            let sample_rate_hz = sample_rate_override.unwrap_or(default_sample_rate_hz);
            if sample_rate_hz == 0 {
                return Err("--sample-rate must be greater than 0".to_string());
            }
            Ok(DecodedInput::Iq(IqFileReader::Raw {
                reader: BufReader::new(file),
                format,
                sample_rate_hz,
                scratch: Vec::new(),
            }))
        }
    }
}

#[derive(Clone, Copy)]
enum WavEncoding {
    Pcm16Le,
    Float32Le,
}

fn skip_wav_pad(reader: &mut BufReader<File>, chunk_len: u64) -> Result<(), String> {
    let pad = chunk_len & 1;
    if pad > 0 {
        reader
            .seek(SeekFrom::Current(pad as i64))
            .map_err(|e| format!("failed to skip WAV pad byte: {e}"))?;
    }
    Ok(())
}

fn parse_wav_fmt_chunk(
    reader: &mut BufReader<File>,
    path: &Path,
    chunk_len: u64,
) -> Result<(WavEncoding, u16, u32), String> {
    if chunk_len < 16 {
        return Err(format!(
            "invalid WAV fmt chunk length {chunk_len} in '{}'",
            path.display()
        ));
    }
    let fmt_len = usize::try_from(chunk_len)
        .map_err(|_| "WAV fmt chunk exceeds addressable size".to_string())?;
    let mut fmt_buf = vec![0u8; fmt_len];
    reader
        .read_exact(&mut fmt_buf)
        .map_err(|e| format!("failed to read WAV fmt chunk: {e}"))?;
    let audio_format = u16::from_le_bytes([fmt_buf[0], fmt_buf[1]]);
    let channels = u16::from_le_bytes([fmt_buf[2], fmt_buf[3]]);
    let sample_rate_hz = u32::from_le_bytes([fmt_buf[4], fmt_buf[5], fmt_buf[6], fmt_buf[7]]);
    let bits_per_sample = u16::from_le_bytes([fmt_buf[14], fmt_buf[15]]);

    if channels == 0 || sample_rate_hz == 0 {
        return Err(format!(
            "invalid WAV parameters (channels={channels}, sample_rate={sample_rate_hz})"
        ));
    }

    let encoding = match (audio_format, bits_per_sample) {
        (1, 16) => WavEncoding::Pcm16Le,
        (3, 32) => WavEncoding::Float32Le,
        (0xFFFE, 16) if fmt_buf.len() >= 40 && fmt_buf[24..40] == WAV_EXT_PCM_GUID => {
            WavEncoding::Pcm16Le
        }
        (0xFFFE, 32) if fmt_buf.len() >= 40 && fmt_buf[24..40] == WAV_EXT_IEEE_FLOAT_GUID => {
            WavEncoding::Float32Le
        }
        _ => {
            return Err(format!(
                "unsupported WAV encoding in '{}' (format={audio_format}, bits={bits_per_sample}); expected PCM16 or IEEE float32",
                path.display()
            ));
        }
    };
    skip_wav_pad(reader, chunk_len)?;
    Ok((encoding, channels, sample_rate_hz))
}

fn read_wav_data_mono(
    reader: &mut BufReader<File>,
    path: &Path,
    chunk_len: u64,
    encoding: WavEncoding,
    channels: u16,
) -> Result<Vec<f32>, String> {
    let bytes_per_sample = match encoding {
        WavEncoding::Pcm16Le => 2usize,
        WavEncoding::Float32Le => 4usize,
    };
    let ch = usize::from(channels);
    let frame_bytes = bytes_per_sample * ch;
    let data_len = usize::try_from(chunk_len)
        .map_err(|_| "WAV data chunk exceeds addressable size".to_string())?;
    let frame_count = data_len / frame_bytes;
    if frame_count > MAX_IN_MEMORY_SAMPLES {
        return Err(format!(
            "WAV '{}' exceeds max in-memory sample limit ({frame_count} > {MAX_IN_MEMORY_SAMPLES})",
            path.display()
        ));
    }
    let mut raw = vec![0u8; data_len];
    reader
        .read_exact(&mut raw)
        .map_err(|e| format!("failed to read WAV data chunk: {e}"))?;
    skip_wav_pad(reader, chunk_len)?;

    let inv_ch = 1.0_f32 / ch as f32;
    let mut mono = Vec::with_capacity(frame_count);
    for frame in raw.chunks_exact(frame_bytes) {
        let mut acc = 0.0_f32;
        match encoding {
            WavEncoding::Pcm16Le => {
                for s in frame.chunks_exact(2) {
                    acc += f32::from(i16::from_le_bytes([s[0], s[1]])) / 32_768.0;
                }
            }
            WavEncoding::Float32Le => {
                for s in frame.chunks_exact(4) {
                    acc += f32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                }
            }
        }
        mono.push(acc * inv_ch);
    }
    Ok(mono)
}

fn load_wav_mono(path: &Path) -> Result<(Vec<f32>, u32, &'static str), String> {
    let file =
        File::open(path).map_err(|e| format!("failed to open WAV '{}': {e}", path.display()))?;
    let mut reader = BufReader::new(file);

    let mut riff_hdr = [0u8; 12];
    reader
        .read_exact(&mut riff_hdr)
        .map_err(|e| format!("invalid WAV header in '{}': {e}", path.display()))?;
    if &riff_hdr[0..4] != b"RIFF" || &riff_hdr[8..12] != b"WAVE" {
        return Err(format!("'{}' is not a RIFF/WAVE file", path.display()));
    }

    let mut fmt_info: Option<(WavEncoding, u16, u32)> = None;
    let mut samples: Option<Vec<f32>> = None;
    let mut chunk_hdr = [0u8; 8];

    loop {
        match reader.read_exact(&mut chunk_hdr) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(err) => return Err(format!("failed to read WAV chunk header: {err}")),
        }
        let chunk_id = &chunk_hdr[0..4];
        let chunk_len = u64::from(u32::from_le_bytes([
            chunk_hdr[4],
            chunk_hdr[5],
            chunk_hdr[6],
            chunk_hdr[7],
        ]));

        if chunk_id == b"fmt " {
            fmt_info = Some(parse_wav_fmt_chunk(&mut reader, path, chunk_len)?);
        } else if chunk_id == b"data" {
            let Some((encoding, channels, _)) = fmt_info else {
                return Err(format!(
                    "WAV '{}' has data chunk before fmt chunk",
                    path.display()
                ));
            };
            samples = Some(read_wav_data_mono(
                &mut reader,
                path,
                chunk_len,
                encoding,
                channels,
            )?);
        } else {
            let pad = chunk_len & 1;
            reader
                .seek(SeekFrom::Current((chunk_len + pad) as i64))
                .map_err(|e| format!("failed to skip WAV chunk: {e}"))?;
        }
    }

    let Some((encoding, _, sample_rate_hz)) = fmt_info else {
        return Err(format!("WAV '{}' missing fmt chunk", path.display()));
    };
    let Some(mono) = samples else {
        return Err(format!("WAV '{}' missing data chunk", path.display()));
    };
    let fmt_name = match encoding {
        WavEncoding::Pcm16Le => "wav_s16le",
        WavEncoding::Float32Le => "wav_f32le",
    };
    Ok((mono, sample_rate_hz, fmt_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_uri_parses_all_supported_schemes() {
        assert_eq!(DeviceUri::parse("sim").unwrap(), DeviceUri::Sim);
        assert_eq!(DeviceUri::parse("SIM").unwrap(), DeviceUri::Sim);
        assert_eq!(
            DeviceUri::parse("rtl_tcp://127.0.0.1:1234").unwrap(),
            DeviceUri::RtlTcp {
                addr: "127.0.0.1:1234".to_string()
            }
        );
        assert_eq!(
            DeviceUri::parse("rtl_tcp://sdr.local").unwrap(),
            DeviceUri::RtlTcp {
                addr: "sdr.local:1234".to_string()
            }
        );
        assert_eq!(
            DeviceUri::parse("pluto://pluto.local").unwrap(),
            DeviceUri::Pluto {
                addr: format!("pluto.local:{DEFAULT_IIOD_PORT}")
            }
        );
        assert_eq!(
            DeviceUri::parse("pluto://192.168.2.1:30431").unwrap(),
            DeviceUri::Pluto {
                addr: "192.168.2.1:30431".to_string()
            }
        );
        assert_eq!(
            DeviceUri::parse("spyserver://[::1]:5555").unwrap(),
            DeviceUri::SpyServer {
                addr: "[::1]:5555".to_string()
            }
        );
        assert_eq!(
            DeviceUri::parse("spyserver://airspy.example").unwrap(),
            DeviceUri::SpyServer {
                addr: format!("airspy.example:{DEFAULT_SPYSERVER_PORT}")
            }
        );
        assert_eq!(
            DeviceUri::parse("sigmf:///tmp/capture.sigmf-meta").unwrap(),
            DeviceUri::SigMf {
                path: "/tmp/capture.sigmf-meta".to_string()
            }
        );
    }

    #[test]
    fn device_uri_rejects_malformed_inputs() {
        for bad in [
            "",
            "   ",
            "rtlsdr",
            "usb://0",
            "rtl_tcp://",
            "rtl_tcp://:1234",
            "rtl_tcp://host:0",
            "rtl_tcp://host:99999",
            "rtl_tcp://host:abc",
            "pluto://host:30431/extra",
            "spyserver://[::1",
            "spyserver://::1:5555",
            "sigmf://",
        ] {
            assert!(
                DeviceUri::parse(bad).is_err(),
                "expected error for URI '{bad}'"
            );
        }
    }

    #[test]
    fn resolve_device_uri_defaults_to_sim_and_rejects_conflicts() {
        assert_eq!(resolve_device_uri(None, None).unwrap(), DeviceUri::Sim);
        assert_eq!(
            resolve_device_uri(None, Some("/tmp/a.sigmf-meta")).unwrap(),
            DeviceUri::SigMf {
                path: "/tmp/a.sigmf-meta".to_string()
            }
        );
        assert!(resolve_device_uri(Some("sim"), Some("/tmp/a.sigmf-meta")).is_err());
    }
}
