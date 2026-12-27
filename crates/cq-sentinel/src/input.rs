//! Device URI parsing/opening (`--device`) and offline file input loaders (`--input`).

use std::fmt;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use cq_hw::{
    ci16_le_to_complex, cu8_to_complex, HwError, PlutoIiodClient, RtlTcpSource, SdrBackend,
    SigMfSource, SimDevice, SpyServerSource, DEFAULT_IIOD_PORT, DEFAULT_SPYSERVER_PORT,
};
use num_complex::Complex32;

/// Default TCP port used by `rtl_tcp` when omitted from `rtl_tcp://<host>`.
pub const DEFAULT_RTL_TCP_PORT: u16 = 1234;

/// Safety cap for in-memory WAV loading (~256 MiB as `f32`).
const MAX_IN_MEMORY_SAMPLES: usize = 64 * 1024 * 1024;

/// Maximum WAV `fmt ` chunk size we will allocate and read.
const MAX_WAV_FMT_CHUNK_BYTES: u64 = 1024;

/// Exclusive upper bound (`2^64`, exact in IEEE 754 `f64`) for safe `f64 -> u64` conversion.
const U64_UPPER_BOUND_F64: f64 = 18_446_744_073_709_551_616.0;

const WAV_EXT_PCM_GUID: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];
const WAV_EXT_IEEE_FLOAT_GUID: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

/// Settings of a native `rtlsdr://[index][?gain=..&ppm=..&bias_tee=..]` receiver.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RtlSdrSpec {
    pub index: u32,
    /// Manual tuner gain in tenths of a dB; `None` is automatic gain.
    pub gain_tenth_db: Option<i32>,
    /// Crystal frequency correction.
    pub ppm: i32,
    /// `None` leaves the bias tee as it is.
    pub bias_tee: Option<bool>,
}

impl RtlSdrSpec {
    fn parse(rest: &str) -> Result<Self, String> {
        let (index, query) = rest.split_once('?').unwrap_or((rest, ""));
        let mut spec = Self::default();
        if !index.is_empty() {
            spec.index = index
                .bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| index.parse().ok())
                .flatten()
                .ok_or_else(|| {
                    format!("invalid rtlsdr:// device index '{index}' (expected rtlsdr://0, rtlsdr://1, ...)")
                })?;
        }
        let mut seen = Vec::new();
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            if seen.contains(&key) {
                return Err(format!("duplicate rtlsdr:// option '{key}'"));
            }
            seen.push(key);
            let bad = |expected: &str| {
                format!("invalid rtlsdr:// option {key}='{value}' (expected {expected})")
            };
            match key {
                "gain" if value == "auto" => spec.gain_tenth_db = None,
                "gain" => {
                    let db: f64 = value
                        .parse()
                        .ok()
                        .filter(|db| (-100.0..=100.0).contains(db))
                        .ok_or_else(|| bad("auto or dB in -100..=100"))?;
                    spec.gain_tenth_db = Some((db * 10.0).round() as i32);
                }
                "ppm" => {
                    spec.ppm = value
                        .parse()
                        .ok()
                        .filter(|ppm| (-1000..=1000).contains(ppm))
                        .ok_or_else(|| bad("an integer in -1000..=1000"))?;
                }
                "bias_tee" => {
                    spec.bias_tee = Some(match value {
                        "1" | "true" | "on" => true,
                        "0" | "false" | "off" => false,
                        _ => return Err(bad("on or off")),
                    });
                }
                _ => {
                    return Err(format!(
                        "unknown rtlsdr:// option '{key}' (supported: gain, ppm, bias_tee)"
                    ))
                }
            }
        }
        Ok(spec)
    }

    pub fn gain_db(&self) -> Option<f32> {
        self.gain_tenth_db.map(|g| g as f32 / 10.0)
    }
}

impl fmt::Display for RtlSdrSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "rtlsdr://{}", self.index)?;
        let mut options = Vec::new();
        if let Some(gain) = self.gain_db() {
            options.push(format!("gain={gain}"));
        }
        if self.ppm != 0 {
            options.push(format!("ppm={}", self.ppm));
        }
        if let Some(on) = self.bias_tee {
            options.push(format!("bias_tee={}", if on { "on" } else { "off" }));
        }
        if options.is_empty() {
            Ok(())
        } else {
            write!(f, "?{}", options.join("&"))
        }
    }
}

/// Parsed `--device` backend selector URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceUri {
    Sim,
    RtlSdr(RtlSdrSpec),
    RtlTcp { addr: String },
    Pluto { addr: String },
    SpyServer { addr: String },
    SigMf { path: String },
}

impl DeviceUri {
    /// Parse a `--device` value (`sim`, `rtlsdr://...`, `rtl_tcp://...`, `pluto://...`, `spyserver://...`, `sigmf://...`).
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(
                "empty --device value (expected sim, rtlsdr://[index], rtl_tcp://host[:port], pluto://host[:port], spyserver://host[:port], or sigmf://path)"
                    .to_string(),
            );
        }
        if trimmed.contains('\0') {
            return Err("invalid --device value: contains NUL byte".to_string());
        }
        if trimmed.eq_ignore_ascii_case("sim") {
            return Ok(Self::Sim);
        }
        let Some((scheme, rest)) = trimmed.split_once("://") else {
            return Err(format!(
                "invalid --device '{raw}': expected sim, rtlsdr://[index], rtl_tcp://host[:port], pluto://host[:port], spyserver://host[:port], or sigmf://path"
            ));
        };
        match scheme.to_ascii_lowercase().as_str() {
            "rtlsdr" => Ok(Self::RtlSdr(RtlSdrSpec::parse(rest)?)),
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
                validate_sigmf_path(rest)?;
                Ok(Self::SigMf {
                    path: rest.to_string(),
                })
            }
            other => Err(format!(
                "unsupported --device scheme '{other}://': expected sim, rtlsdr://[index], rtl_tcp://, pluto://, spyserver://, or sigmf://"
            )),
        }
    }
}

impl fmt::Display for DeviceUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sim => f.write_str("sim"),
            Self::RtlSdr(spec) => spec.fmt(f),
            Self::RtlTcp { addr } => write!(f, "rtl_tcp://{addr}"),
            Self::Pluto { addr } => write!(f, "pluto://{addr}"),
            Self::SpyServer { addr } => write!(f, "spyserver://{addr}"),
            Self::SigMf { path } => write!(f, "sigmf://{path}"),
        }
    }
}

fn validate_sigmf_path(path: &str) -> Result<(), String> {
    if path.trim().is_empty() {
        return Err("invalid sigmf:// URI: missing path".to_string());
    }
    if path.contains('\0') {
        return Err("invalid sigmf:// URI: path contains NUL byte".to_string());
    }
    Ok(())
}

fn parse_port(raw: &str, scheme: &str) -> Result<u16, String> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "invalid {scheme}:// port '{raw}' (expected 1..=65535)"
        ));
    }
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
    if authority.contains(|c: char| {
        c.is_whitespace() || c.is_control() || matches!(c, '/' | '?' | '#' | '@' | '\\')
    }) {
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
        let valid_ipv6 = match host.split_once('%') {
            Some((ip, zone)) => ip.parse::<std::net::Ipv6Addr>().is_ok() && !zone.is_empty(),
            None => host.parse::<std::net::Ipv6Addr>().is_ok(),
        };
        if !valid_ipv6 {
            return Err(format!(
                "invalid {scheme}:// URI authority '{authority}': invalid IPv6 host"
            ));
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

    if authority.contains(['[', ']']) {
        return Err(format!(
            "invalid {scheme}:// URI authority '{authority}': unexpected IPv6 bracket"
        ));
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
/// When both are omitted it is the dongle of [`autodetected_device`], else [`DeviceUri::Sim`].
pub fn resolve_device_uri(device: Option<&str>, sigmf: Option<&str>) -> Result<DeviceUri, String> {
    match (device, sigmf) {
        (Some(_), Some(_)) => Err("cannot specify both --device and --sigmf".to_string()),
        (Some(uri), None) => DeviceUri::parse(uri),
        (None, Some(path)) => {
            validate_sigmf_path(path)?;
            Ok(DeviceUri::SigMf {
                path: path.to_string(),
            })
        }
        (None, None) => Ok(autodetected_device()
            .map_or(DeviceUri::Sim, |_| DeviceUri::RtlSdr(RtlSdrSpec::default()))),
    }
}

/// The `--device` URI to use when none is given: the first RTL-SDR dongle, if one is plugged in.
///
/// `CQ_AUTODETECT=0` turns this off.
pub fn autodetected_device() -> Option<String> {
    if cfg!(test) || std::env::var_os("CQ_AUTODETECT").is_some_and(|v| v == "0") {
        return None;
    }
    if rtlsdr_count() == 0 {
        return None;
    }
    eprintln!("cq-sentinel: found an RTL-SDR dongle, using rtlsdr://0 (set --device to override)");
    Some("rtlsdr://0".to_string())
}

#[cfg(feature = "hw-rtlsdr-c")]
fn rtlsdr_count() -> usize {
    cq_hw::rtlsdr_c::enumerate_devices().len()
}

#[cfg(all(feature = "hw-rtlsdr", not(feature = "hw-rtlsdr-c")))]
fn rtlsdr_count() -> usize {
    cq_hw::rtlsdr::device_count()
}

#[cfg(not(any(feature = "hw-rtlsdr", feature = "hw-rtlsdr-c")))]
fn rtlsdr_count() -> usize {
    0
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
        DeviceUri::RtlSdr(spec) => open_rtlsdr(spec, center_freq_hz, sample_rate_hz),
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

#[cfg(feature = "hw-rtlsdr-c")]
fn open_rtlsdr(
    spec: &RtlSdrSpec,
    center_freq_hz: u64,
    sample_rate_hz: u32,
) -> Result<Box<dyn SdrBackend>, String> {
    let fail = |step: &str, e: HwError| format!("{spec} {step} failed: {e}");
    let mut dev = cq_hw::rtlsdr_c::RtlSdrDevice::open(spec.index).map_err(|e| fail("open", e))?;
    // librtlsdr rejects a correction equal to the current one, which is 0 after opening.
    if spec.ppm != 0 {
        dev.set_freq_correction_ppm(spec.ppm)
            .map_err(|e| fail("set ppm", e))?;
    }
    dev.set_sample_rate(sample_rate_hz)
        .map_err(|e| fail("set_sample_rate", e))?;
    dev.set_gain(spec.gain_db())
        .map_err(|e| fail("set_gain", e))?;
    dev.tune(center_freq_hz).map_err(|e| fail("tune", e))?;
    if let Some(on) = spec.bias_tee {
        dev.set_bias_tee(on).map_err(|e| fail("set bias tee", e))?;
    }
    Ok(Box::new(dev))
}

#[cfg(all(feature = "hw-rtlsdr", not(feature = "hw-rtlsdr-c")))]
fn open_rtlsdr(
    spec: &RtlSdrSpec,
    center_freq_hz: u64,
    sample_rate_hz: u32,
) -> Result<Box<dyn SdrBackend>, String> {
    let options = cq_hw::rtlsdr::RtlSdrOptions {
        index: spec.index,
        center_freq_hz,
        sample_rate_hz,
        gain_db: spec.gain_db(),
        ppm: spec.ppm,
        bias_tee: spec.bias_tee.unwrap_or(false),
    };
    let dev = cq_hw::rtlsdr::RtlSdrDevice::open(options)
        .map_err(|e: HwError| format!("{spec} open failed: {e}"))?;
    Ok(Box::new(dev))
}

#[cfg(not(any(feature = "hw-rtlsdr", feature = "hw-rtlsdr-c")))]
fn open_rtlsdr(
    spec: &RtlSdrSpec,
    _center_freq_hz: u64,
    _sample_rate_hz: u32,
) -> Result<Box<dyn SdrBackend>, String> {
    Err(format!(
        "{spec}: this cq-sentinel was built without native RTL-SDR support. Rebuild with the `hw-rtlsdr` feature (on by default), or run `rtl_tcp` and use --device rtl_tcp://127.0.0.1:1234"
    ))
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

    /// UTC time of the first sample (`core:datetime` of the first `SigMF` capture), if recorded.
    pub fn start_utc(&self) -> Option<&str> {
        match self {
            Self::SigMf { source, .. } => source.meta().captures.first()?.datetime.as_deref(),
            Self::Raw { .. } => None,
        }
    }

    /// Read up to `max_complex_samples` complex samples. Returns an empty `Vec` on clean EOF.
    pub fn read_iq(&mut self, max_complex_samples: usize) -> Result<Vec<Complex32>, String> {
        if max_complex_samples == 0 {
            return Ok(Vec::new());
        }
        match self {
            Self::SigMf { source, .. } => match source.read_block(max_complex_samples) {
                Ok(block) => Ok(block.samples),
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
                Ok(match format {
                    RawIqFormat::Cu8 => data
                        .chunks_exact(2)
                        .map(|c| cu8_to_complex(c[0], c[1]))
                        .collect(),
                    RawIqFormat::Ci16Le => data
                        .chunks_exact(4)
                        .map(|c| ci16_le_to_complex([c[0], c[1], c[2], c[3]]))
                        .collect(),
                    RawIqFormat::Cf32Le => data
                        .chunks_exact(8)
                        .map(|c| {
                            Complex32::new(
                                f32::from_le_bytes([c[0], c[1], c[2], c[3]]),
                                f32::from_le_bytes([c[4], c[5], c[6], c[7]]),
                            )
                        })
                        .collect(),
                })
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
    if path.trim().is_empty() {
        return Err("input path must not be empty".to_string());
    }
    if path.contains('\0') {
        return Err("input path contains NUL byte".to_string());
    }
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
            if sample_rate_hz == 0 {
                return Err("SigMF sample rate must be greater than 0".to_string());
            }
            let center_freq_hz = source
                .meta()
                .captures
                .first()
                .and_then(|c| c.frequency)
                .and_then(|f| {
                    let rounded = f.round();
                    (rounded.is_finite() && (0.0..U64_UPPER_BOUND_F64).contains(&rounded))
                        .then_some(rounded as u64)
                });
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
    if !(16..=MAX_WAV_FMT_CHUNK_BYTES).contains(&chunk_len) {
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
    if let (Ok(meta), Ok(pos)) = (reader.get_ref().metadata(), reader.stream_position()) {
        let remaining = meta.len().saturating_sub(pos);
        if chunk_len > remaining {
            return Err(format!(
                "truncated WAV '{}' data chunk (declared {chunk_len} bytes, only {remaining} remaining)",
                path.display()
            ));
        }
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
            "sim\0",
            "rtlsdr",
            "usb://0",
            "rtl_tcp://",
            "rtl_tcp://:1234",
            "rtl_tcp://host:",
            "rtl_tcp://host:0",
            "rtl_tcp://host:+1234",
            "rtl_tcp://host:-1",
            "rtl_tcp://host:65536",
            "rtl_tcp://host:99999",
            "rtl_tcp://host:99999999999999999999",
            "rtl_tcp://host:abc",
            "rtl_tcp://user:pass@host:1234",
            "rtl_tcp://host]:1234",
            "rtl_tcp://host\n:1234",
            "pluto://host:30431/extra",
            "pluto://host:30431?foo=bar",
            "pluto://host:30431#frag",
            "spyserver://[::1",
            "spyserver://[]:5555",
            "spyserver://[::1]:",
            "spyserver://[::1]:0",
            "spyserver://[::1]:+5555",
            "spyserver://[::1]:65536",
            "spyserver://[not-ipv6]:5555",
            "spyserver://[::1%]:5555",
            "spyserver://::1:5555",
            "sigmf://",
            "sigmf://   ",
            "sigmf:///tmp/a\0b.sigmf-meta",
        ] {
            assert!(
                DeviceUri::parse(bad).is_err(),
                "expected error for URI '{bad}'"
            );
        }
    }

    #[test]
    fn device_uri_supports_non_ascii_sigmf_and_ipv6_zone() {
        assert_eq!(
            DeviceUri::parse("sigmf:///tmp/señal_📡/captura.sigmf-meta").unwrap(),
            DeviceUri::SigMf {
                path: "/tmp/señal_📡/captura.sigmf-meta".to_string()
            }
        );
        assert_eq!(
            DeviceUri::parse("rtl_tcp://[fe80::1%eth0]:1234").unwrap(),
            DeviceUri::RtlTcp {
                addr: "[fe80::1%eth0]:1234".to_string()
            }
        );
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
        assert!(resolve_device_uri(None, Some("")).is_err());
        assert!(resolve_device_uri(None, Some("   ")).is_err());
        assert!(resolve_device_uri(None, Some("/tmp/a\0b.sigmf-meta")).is_err());
        assert!(resolve_device_uri(Some(""), None).is_err());
    }

    #[test]
    fn rtlsdr_uri_parses_index_and_options() {
        for raw in ["rtlsdr://", "rtlsdr://0", "RTLSDR://0?gain=auto"] {
            assert_eq!(
                DeviceUri::parse(raw).unwrap(),
                DeviceUri::RtlSdr(RtlSdrSpec::default()),
                "{raw}"
            );
        }
        let full = DeviceUri::parse("rtlsdr://2?gain=28.0&ppm=-3&bias_tee=on").unwrap();
        assert_eq!(
            full,
            DeviceUri::RtlSdr(RtlSdrSpec {
                index: 2,
                gain_tenth_db: Some(280),
                ppm: -3,
                bias_tee: Some(true),
            })
        );
        assert_eq!(DeviceUri::parse(&full.to_string()).unwrap(), full);
        for bad in [
            "rtlsdr://-1",
            "rtlsdr://+1",
            "rtlsdr://one",
            "rtlsdr://0/",
            "rtlsdr://4294967296",
            "rtlsdr://0?gain=loud",
            "rtlsdr://0?gain=nan",
            "rtlsdr://0?ppm=1.5",
            "rtlsdr://0?bias_tee",
            "rtlsdr://0?agc=1",
            "rtlsdr://0?ppm=1&ppm=2",
        ] {
            assert!(DeviceUri::parse(bad).is_err(), "expected error for {bad}");
        }
    }

    #[test]
    fn open_decode_input_rejects_invalid_paths_and_non_ascii_missing_and_bogus_wav_headers() {
        assert!(open_decode_input("", None, 48_000).is_err());
        assert!(open_decode_input("   ", None, 48_000).is_err());
        assert!(open_decode_input("/tmp/a\0b.wav", None, 48_000).is_err());
        assert!(open_decode_input("/tmp/nonexistent-señal-📡.wav", None, 48_000).is_err());
        assert!(open_decode_input("/tmp/nonexistent-señal.wav", Some(0), 48_000).is_err());

        // Craft a WAV with an absurd fmt chunk length to verify we fail without huge allocation.
        let dir =
            std::env::temp_dir().join(format!("cq-sentinel-input-señal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create non-ascii temp dir");
        let bad_fmt_path = dir.join("bad_fmt_📡.wav");
        let mut bad_fmt = Vec::new();
        bad_fmt.extend_from_slice(b"RIFF");
        bad_fmt.extend_from_slice(&40u32.to_le_bytes());
        bad_fmt.extend_from_slice(b"WAVE");
        bad_fmt.extend_from_slice(b"fmt ");
        bad_fmt.extend_from_slice(&0x7fff_ffffu32.to_le_bytes());
        std::fs::write(&bad_fmt_path, &bad_fmt).expect("write bad fmt wav");
        let err = open_decode_input(bad_fmt_path.to_str().expect("utf8"), None, 48_000)
            .err()
            .expect("must reject oversized fmt chunk");
        assert!(err.contains("fmt chunk length"), "unexpected error: {err}");

        // Craft a WAV claiming 16 MiB of data in a tiny file (must reject without allocating).
        let trunc_data_path = dir.join("trunc_data_📡.wav");
        let mut trunc_data = Vec::new();
        trunc_data.extend_from_slice(b"RIFF");
        trunc_data.extend_from_slice(&36u32.to_le_bytes());
        trunc_data.extend_from_slice(b"WAVE");
        trunc_data.extend_from_slice(b"fmt ");
        trunc_data.extend_from_slice(&16u32.to_le_bytes());
        trunc_data.extend_from_slice(&1u16.to_le_bytes()); // PCM
        trunc_data.extend_from_slice(&1u16.to_le_bytes()); // mono
        trunc_data.extend_from_slice(&48_000u32.to_le_bytes());
        trunc_data.extend_from_slice(&96_000u32.to_le_bytes());
        trunc_data.extend_from_slice(&2u16.to_le_bytes());
        trunc_data.extend_from_slice(&16u16.to_le_bytes());
        trunc_data.extend_from_slice(b"data");
        trunc_data.extend_from_slice(&(16 * 1024 * 1024u32).to_le_bytes());
        std::fs::write(&trunc_data_path, &trunc_data).expect("write trunc data wav");
        let err = open_decode_input(trunc_data_path.to_str().expect("utf8"), None, 48_000)
            .err()
            .expect("must reject truncated data chunk");
        assert!(err.contains("truncated"), "unexpected error: {err}");

        // Valid minimal PCM16 mono WAV at non-ASCII path loads cleanly.
        let valid_path = dir.join("ok_señal_📡.wav");
        let mut valid_wav = Vec::new();
        valid_wav.extend_from_slice(b"RIFF");
        valid_wav.extend_from_slice(&40u32.to_le_bytes());
        valid_wav.extend_from_slice(b"WAVE");
        valid_wav.extend_from_slice(b"fmt ");
        valid_wav.extend_from_slice(&16u32.to_le_bytes());
        valid_wav.extend_from_slice(&1u16.to_le_bytes());
        valid_wav.extend_from_slice(&1u16.to_le_bytes());
        valid_wav.extend_from_slice(&48_000u32.to_le_bytes());
        valid_wav.extend_from_slice(&96_000u32.to_le_bytes());
        valid_wav.extend_from_slice(&2u16.to_le_bytes());
        valid_wav.extend_from_slice(&16u16.to_le_bytes());
        valid_wav.extend_from_slice(b"data");
        valid_wav.extend_from_slice(&4u32.to_le_bytes());
        valid_wav.extend_from_slice(&0i16.to_le_bytes());
        valid_wav.extend_from_slice(&16_384i16.to_le_bytes());
        std::fs::write(&valid_path, &valid_wav).expect("write valid wav");
        match open_decode_input(valid_path.to_str().expect("utf8"), None, 48_000)
            .expect("open valid non-ascii wav")
        {
            DecodedInput::Audio {
                samples,
                sample_rate_hz,
                format,
            } => {
                assert_eq!(sample_rate_hz, 48_000);
                assert_eq!(format, "wav_s16le");
                assert_eq!(samples.len(), 2);
                assert!((samples[1] - 0.5).abs() < 1e-4);
            }
            DecodedInput::Iq(_) => panic!("expected Audio variant"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
