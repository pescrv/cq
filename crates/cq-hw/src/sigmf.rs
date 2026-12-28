//! `SigMF` v1.0.0 streaming reader (`SigMfSource`), writer (`SigMfSink`),
//! and `.sigmf-meta` JSON schema validation.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use cq_dsp::IqBlock;
use cq_protocol::{DeviceInfo, DeviceRole};
use num_complex::Complex32;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::time::{format_utc, parse_utc, BlockTime};
use crate::{HwError, SdrBackend};

/// Current `SigMF` specification version emitted by [`SigMfSink`].
pub const SIGMF_VERSION: &str = "1.0.0";

/// Maximum byte size accepted in a single `SigMfSource::read_block` request.
const MAX_SIGMF_BLOCK_BYTES: usize = 64 * 1024 * 1024;

/// Maximum byte size accepted for a `.sigmf-meta` JSON metadata file.
const MAX_SIGMF_META_BYTES: u64 = 16 * 1024 * 1024;

/// Exact IEEE-754 `f64` representation of `2^64` (exclusive upper bound for `u64` frequencies).
const TWO_POW_64: f64 = 18_446_744_073_709_551_616.0;

/// Supported `SigMF` complex IQ sample datatypes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SigMfDataType {
    /// Little-endian 32-bit IEEE float complex pairs (`I, Q`).
    #[serde(rename = "cf32_le")]
    Cf32Le,
    /// Unsigned 8-bit integer complex pairs (`I, Q`, centered at 127.5).
    #[serde(rename = "cu8")]
    Cu8,
    /// Little-endian signed 16-bit integer complex pairs (`I, Q`).
    #[serde(rename = "ci16_le")]
    Ci16Le,
}

impl SigMfDataType {
    /// Canonical `SigMF` `core:datatype` string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cf32Le => "cf32_le",
            Self::Cu8 => "cu8",
            Self::Ci16Le => "ci16_le",
        }
    }

    /// Parse a `core:datatype` string into a supported complex format.
    pub fn parse(value: &str) -> Result<Self, HwError> {
        match value {
            "cf32_le" => Ok(Self::Cf32Le),
            "cu8" => Ok(Self::Cu8),
            "ci16_le" => Ok(Self::Ci16Le),
            other => Err(HwError::InvalidSigMf(format!(
                "unsupported core:datatype '{other}' (expected cf32_le, cu8, or ci16_le)"
            ))),
        }
    }

    /// Number of bytes occupied by a single complex `(I, Q)` sample.
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            Self::Cf32Le => 8,
            Self::Cu8 => 2,
            Self::Ci16Le => 4,
        }
    }
}

/// Convert a single unsigned 8-bit `(I, Q)` sample into normalized `Complex32`.
#[inline]
pub fn cu8_to_complex(i: u8, q: u8) -> Complex32 {
    Complex32::new(
        (f32::from(i) - 127.5) / 127.5,
        (f32::from(q) - 127.5) / 127.5,
    )
}

/// Convert a normalized `Complex32` sample into unsigned 8-bit `(I, Q)`.
#[inline]
pub fn complex_to_cu8(s: Complex32) -> [u8; 2] {
    let to_u8 = |v: f32| {
        if v.is_nan() {
            128
        } else {
            (v.clamp(-1.0, 1.0) * 127.5 + 127.5).round() as u8
        }
    };
    [to_u8(s.re), to_u8(s.im)]
}

/// Convert a little-endian signed 16-bit `(I, Q)` sample into normalized `Complex32`.
#[inline]
pub fn ci16_le_to_complex(bytes: [u8; 4]) -> Complex32 {
    let i = i16::from_le_bytes([bytes[0], bytes[1]]);
    let q = i16::from_le_bytes([bytes[2], bytes[3]]);
    Complex32::new(f32::from(i) / 32_768.0, f32::from(q) / 32_768.0)
}

/// Convert a normalized `Complex32` sample into little-endian signed 16-bit `(I, Q)`.
#[inline]
pub fn complex_to_ci16_le(s: Complex32) -> [u8; 4] {
    let to_i16 = |v: f32| {
        if v.is_nan() {
            0
        } else {
            (v.clamp(-1.0, 1.0) * 32_768.0)
                .round()
                .clamp(-32_768.0, 32_767.0) as i16
        }
    };
    let i = to_i16(s.re).to_le_bytes();
    let q = to_i16(s.im).to_le_bytes();
    [i[0], i[1], q[0], q[1]]
}

/// Departure from the sample count that starts a new capture segment. `core:datetime` is
/// written with millisecond resolution.
pub(crate) const TIME_JUMP_S: f64 = 0.002;

/// `SigMF` v1.0.0 `global` object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SigMfGlobal {
    #[serde(rename = "core:datatype")]
    pub datatype: String,
    #[serde(rename = "core:version")]
    pub version: String,
    #[serde(rename = "core:sample_rate", skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<f64>,
    #[serde(rename = "core:num_channels", skip_serializing_if = "Option::is_none")]
    pub num_channels: Option<u32>,
    #[serde(rename = "core:offset", skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    #[serde(rename = "core:sha512", skip_serializing_if = "Option::is_none")]
    pub sha512: Option<String>,
    #[serde(rename = "core:description", skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "core:author", skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(rename = "core:hw", skip_serializing_if = "Option::is_none")]
    pub hw: Option<String>,
    #[serde(rename = "core:license", skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(flatten)]
    pub extensions: BTreeMap<String, Value>,
}

/// `SigMF` v1.0.0 `captures` array element.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SigMfCapture {
    #[serde(rename = "core:sample_start")]
    pub sample_start: u64,
    #[serde(rename = "core:frequency", skip_serializing_if = "Option::is_none")]
    pub frequency: Option<f64>,
    #[serde(rename = "core:datetime", skip_serializing_if = "Option::is_none")]
    pub datetime: Option<String>,
    #[serde(flatten)]
    pub extensions: BTreeMap<String, Value>,
}

/// `SigMF` v1.0.0 `annotations` array element.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SigMfAnnotation {
    #[serde(rename = "core:sample_start")]
    pub sample_start: u64,
    #[serde(rename = "core:sample_count", skip_serializing_if = "Option::is_none")]
    pub sample_count: Option<u64>,
    #[serde(
        rename = "core:freq_lower_edge",
        skip_serializing_if = "Option::is_none"
    )]
    pub freq_lower_edge: Option<f64>,
    #[serde(
        rename = "core:freq_upper_edge",
        skip_serializing_if = "Option::is_none"
    )]
    pub freq_upper_edge: Option<f64>,
    #[serde(rename = "core:label", skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(rename = "core:comment", skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(flatten)]
    pub extensions: BTreeMap<String, Value>,
}

/// Top-level `SigMF` v1.0.0 `.sigmf-meta` document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SigMfMeta {
    pub global: SigMfGlobal,
    #[serde(default)]
    pub captures: Vec<SigMfCapture>,
    #[serde(default)]
    pub annotations: Vec<SigMfAnnotation>,
}

impl SigMfMeta {
    /// Construct a minimal valid `SigMF` v1.0.0 metadata document.
    pub fn new(datatype: SigMfDataType, sample_rate_hz: u32, center_freq_hz: u64) -> Self {
        Self {
            global: SigMfGlobal {
                datatype: datatype.as_str().to_string(),
                version: SIGMF_VERSION.to_string(),
                sample_rate: Some(f64::from(sample_rate_hz)),
                num_channels: Some(1),
                offset: None,
                sha512: None,
                description: None,
                author: None,
                hw: None,
                license: None,
                extensions: BTreeMap::new(),
            },
            captures: vec![SigMfCapture {
                sample_start: 0,
                frequency: Some(center_freq_hz as f64),
                datetime: None,
                extensions: BTreeMap::new(),
            }],
            annotations: Vec::new(),
        }
    }

    /// Parse and validate a `.sigmf-meta` JSON string.
    pub fn from_json_str(json: &str) -> Result<Self, HwError> {
        let meta: Self = serde_json::from_str(json)
            .map_err(|err| HwError::InvalidSigMf(format!("invalid .sigmf-meta JSON: {err}")))?;
        meta.validate()?;
        Ok(meta)
    }

    /// Serialize this metadata document as pretty-printed JSON.
    pub fn to_json_pretty(&self) -> Result<String, HwError> {
        serde_json::to_string_pretty(self)
            .map_err(|err| HwError::InvalidSigMf(format!("failed to serialize metadata: {err}")))
    }

    /// Validate `SigMF` v1.0.0 invariants and supported sample format.
    pub fn validate(&self) -> Result<SigMfDataType, HwError> {
        // Validate semantic version major == 1 (SigMF 1.x.y).
        let version = self.global.version.trim();
        let mut parts = version.split('.');
        let major_ok = parts.next() == Some("1");
        let minor_ok = parts.next().is_some_and(|p| p.parse::<u32>().is_ok());
        let patch_ok = parts.next().is_none_or(|p| {
            let core = p.split(['-', '+']).next().unwrap_or("");
            core.parse::<u32>().is_ok()
        });
        let no_extra = parts.next().is_none();
        if !major_ok || !minor_ok || !patch_ok || !no_extra {
            return Err(HwError::InvalidSigMf(format!(
                "unsupported core:version '{version}' (expected SigMF 1.x)"
            )));
        }

        let datatype = SigMfDataType::parse(&self.global.datatype)?;

        if let Some(sr) = self.global.sample_rate {
            if !sr.is_finite() || sr <= 0.0 {
                return Err(HwError::InvalidSigMf(format!(
                    "core:sample_rate must be finite and > 0, got {sr}"
                )));
            }
        }

        if let Some(ch) = self.global.num_channels {
            if ch == 0 {
                return Err(HwError::InvalidSigMf(
                    "core:num_channels must be >= 1".to_string(),
                ));
            }
        }

        let mut prev_start = 0u64;
        for (idx, cap) in self.captures.iter().enumerate() {
            if idx > 0 && cap.sample_start < prev_start {
                return Err(HwError::InvalidSigMf(format!(
                    "captures[{idx}].core:sample_start ({}) precedes previous capture ({prev_start})",
                    cap.sample_start
                )));
            }
            if let Some(freq) = cap.frequency {
                if !freq.is_finite() || freq < 0.0 || freq.round() >= TWO_POW_64 {
                    return Err(HwError::InvalidSigMf(format!(
                        "captures[{idx}].core:frequency must be finite and in 0..=u64::MAX, got {freq}"
                    )));
                }
            }
            prev_start = cap.sample_start;
        }

        for (idx, ann) in self.annotations.iter().enumerate() {
            if let Some(lo) = ann.freq_lower_edge {
                if !lo.is_finite() {
                    return Err(HwError::InvalidSigMf(format!(
                        "annotations[{idx}].core:freq_lower_edge must be finite, got {lo}"
                    )));
                }
            }
            if let Some(hi) = ann.freq_upper_edge {
                if !hi.is_finite() {
                    return Err(HwError::InvalidSigMf(format!(
                        "annotations[{idx}].core:freq_upper_edge must be finite, got {hi}"
                    )));
                }
            }
            if let (Some(lo), Some(hi)) = (ann.freq_lower_edge, ann.freq_upper_edge) {
                if lo > hi {
                    return Err(HwError::InvalidSigMf(format!(
                        "annotations[{idx}] has invalid frequency bounds ({lo}..={hi})"
                    )));
                }
            }
        }

        Ok(datatype)
    }
}

/// Companion `.sigmf-meta` and `.sigmf-data` file paths resolved from a single path argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigMfPathPair {
    pub meta: PathBuf,
    pub data: PathBuf,
}

impl SigMfPathPair {
    /// Resolve a `.sigmf-meta` path, `.sigmf-data` path, or bare stem into both companion paths.
    pub fn resolve(path: impl AsRef<Path>) -> Self {
        let p = path.as_ref();
        let file_name = p.file_name().unwrap_or_default();
        if file_name == OsStr::new(".sigmf-meta") || file_name == OsStr::new(".sigmf-data") {
            let parent = p.parent().unwrap_or_else(|| Path::new(""));
            return Self {
                meta: parent.join(".sigmf-meta"),
                data: parent.join(".sigmf-data"),
            };
        }
        let ext = p.extension();
        if ext == Some(OsStr::new("sigmf-meta")) || ext == Some(OsStr::new("sigmf-data")) {
            Self {
                meta: p.with_extension("sigmf-meta"),
                data: p.with_extension("sigmf-data"),
            }
        } else {
            let mut meta_os = p.as_os_str().to_os_string();
            meta_os.push(".sigmf-meta");
            let mut data_os = p.as_os_str().to_os_string();
            data_os.push(".sigmf-data");
            Self {
                meta: PathBuf::from(meta_os),
                data: PathBuf::from(data_os),
            }
        }
    }
}

/// Streaming `SigMF` v1.0.0 reader implementing [`SdrBackend`].
pub struct SigMfSource {
    info: DeviceInfo,
    meta: SigMfMeta,
    datatype: SigMfDataType,
    reader: BufReader<File>,
    data_path: PathBuf,
    sample_rate_hz: u32,
    center_freq_hz: u64,
    capture_idx: usize,
    sample_cursor: u64,
    block_start: u64,
    sequence: u64,
    loop_on_eof: bool,
    scratch: Vec<u8>,
}

impl SigMfSource {
    /// Open and validate a `SigMF` v1.0.0 recording from `.sigmf-meta`, `.sigmf-data`, or stem path.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, HwError> {
        let pair = SigMfPathPair::resolve(path);
        let meta_raw = read_meta_bounded(&pair.meta)?;
        let meta = SigMfMeta::from_json_str(&meta_raw)?;
        let datatype = meta.validate()?;

        if meta.global.num_channels.unwrap_or(1) != 1 {
            return Err(HwError::InvalidSigMf(format!(
                "only single-channel complex SigMF streams are supported (got {})",
                meta.global.num_channels.unwrap_or(1)
            )));
        }

        let sample_rate_raw = meta.global.sample_rate.ok_or_else(|| {
            HwError::InvalidSigMf("missing or invalid core:sample_rate".to_string())
        })?;
        let sample_rate_rounded = sample_rate_raw.round();
        if !sample_rate_rounded.is_finite()
            || sample_rate_rounded < 1.0
            || sample_rate_rounded > f64::from(u32::MAX)
        {
            return Err(HwError::InvalidSigMf(format!(
                "core:sample_rate out of u32 range: {sample_rate_raw}"
            )));
        }
        let sample_rate_hz = sample_rate_rounded as u32;

        let center_freq_hz = meta
            .captures
            .first()
            .and_then(|c| c.frequency)
            .map_or(0, |f| f.round() as u64);

        let file = File::open(&pair.data).map_err(|err| {
            HwError::Io(format!("failed to open '{}': {err}", pair.data.display()))
        })?;
        let data_meta = file.metadata().map_err(|err| {
            HwError::Io(format!("failed to stat '{}': {err}", pair.data.display()))
        })?;
        if data_meta.is_dir() {
            return Err(HwError::InvalidSigMf(format!(
                "data path '{}' is a directory",
                pair.data.display()
            )));
        }
        let data_len = data_meta.len();
        let bps = datatype.bytes_per_sample() as u64;
        if data_len % bps != 0 {
            return Err(HwError::InvalidSigMf(format!(
                "data file '{}' length {data_len} is not a multiple of {bps} bytes ({})",
                pair.data.display(),
                datatype.as_str()
            )));
        }

        let info = DeviceInfo {
            id: format!("sigmf:{}", pair.data.display()),
            label: format!("SigMF ({})", datatype.as_str()),
            driver: "sigmf".to_string(),
            min_freq_hz: 0,
            max_freq_hz: 100_000_000_000,
            max_sample_rate_hz: sample_rate_hz,
            role: DeviceRole::Shared,
            can_tx: false,
        };

        Ok(Self {
            info,
            meta,
            datatype,
            reader: BufReader::new(file),
            data_path: pair.data,
            sample_rate_hz,
            center_freq_hz,
            capture_idx: 0,
            sample_cursor: 0,
            block_start: 0,
            sequence: 0,
            loop_on_eof: false,
            scratch: Vec::new(),
        })
    }

    /// Enable or disable seamless looping when EOF is reached.
    pub fn set_loop(&mut self, enabled: bool) {
        self.loop_on_eof = enabled;
    }

    /// Rewind the stream back to sample 0.
    pub fn rewind(&mut self) -> Result<(), HwError> {
        self.reader.seek(SeekFrom::Start(0)).map_err(|err| {
            HwError::Io(format!(
                "failed to rewind '{}': {err}",
                self.data_path.display()
            ))
        })?;
        self.sample_cursor = 0;
        self.capture_idx = 0;
        self.center_freq_hz = self
            .meta
            .captures
            .first()
            .and_then(|c| c.frequency)
            .map_or(0, |f| f.round() as u64);
        Ok(())
    }

    /// Borrow parsed `SigMF` metadata.
    pub fn meta(&self) -> &SigMfMeta {
        &self.meta
    }

    /// Sample storage format of this recording.
    pub fn data_type(&self) -> SigMfDataType {
        self.datatype
    }

    /// Total number of complex samples read so far.
    pub fn samples_read(&self) -> u64 {
        self.sample_cursor
    }

    /// Recorded UTC time of a sample, from the last capture at or before it that is dated.
    fn recorded_unix_s(&self, sample: u64) -> Option<f64> {
        let (start, unix_s) = self
            .meta
            .captures
            .iter()
            .take_while(|c| c.sample_start <= sample)
            .filter_map(|c| Some((c.sample_start, parse_utc(c.datetime.as_deref()?)?)))
            .last()?;
        // The file's own rate: `set_sample_rate` only changes what playback reports.
        Some(unix_s + (sample - start) as f64 / self.meta.global.sample_rate?)
    }

    fn advance_capture_freq(&mut self) {
        while self.capture_idx + 1 < self.meta.captures.len()
            && self.meta.captures[self.capture_idx + 1].sample_start <= self.sample_cursor
        {
            self.capture_idx += 1;
            if let Some(freq) = self.meta.captures[self.capture_idx].frequency {
                self.center_freq_hz = freq.round() as u64;
            }
        }
    }

    fn decode_scratch(&self, byte_len: usize, out: &mut Vec<Complex32>) {
        let bps = self.datatype.bytes_per_sample();
        let count = byte_len / bps;
        let data = &self.scratch[..count * bps];
        match self.datatype {
            SigMfDataType::Cf32Le => {
                for chunk in data.chunks_exact(8) {
                    let re = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                    let im = f32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
                    out.push(Complex32::new(re, im));
                }
            }
            SigMfDataType::Cu8 => {
                for chunk in data.chunks_exact(2) {
                    out.push(cu8_to_complex(chunk[0], chunk[1]));
                }
            }
            SigMfDataType::Ci16Le => {
                for chunk in data.chunks_exact(4) {
                    out.push(ci16_le_to_complex([chunk[0], chunk[1], chunk[2], chunk[3]]));
                }
            }
        }
    }
}

impl SdrBackend for SigMfSource {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn tune(&mut self, center_freq_hz: u64) -> Result<(), HwError> {
        // Override reported center frequency for playback inspection without modifying the file.
        self.center_freq_hz = center_freq_hz;
        Ok(())
    }

    fn set_sample_rate(&mut self, sample_rate_hz: u32) -> Result<(), HwError> {
        if sample_rate_hz == 0 {
            return Err(HwError::InvalidSampleRate(sample_rate_hz));
        }
        self.sample_rate_hz = sample_rate_hz;
        Ok(())
    }

    fn set_gain(&mut self, _gain_db: Option<f32>) -> Result<(), HwError> {
        Ok(())
    }

    fn block_time(&self) -> BlockTime {
        BlockTime::Recorded(self.recorded_unix_s(self.block_start))
    }

    fn recording_hw(&self) -> Option<String> {
        self.meta.global.hw.clone()
    }

    fn read_block(&mut self, num_samples: usize) -> Result<IqBlock, HwError> {
        let bps = self.datatype.bytes_per_sample();
        let requested_bytes = num_samples.checked_mul(bps).ok_or_else(|| {
            HwError::InvalidSigMf(format!("SigMF read_block size {num_samples} overflows"))
        })?;
        if requested_bytes > MAX_SIGMF_BLOCK_BYTES {
            return Err(HwError::InvalidSigMf(format!(
                "SigMF read_block bytes {requested_bytes} exceeds limit {MAX_SIGMF_BLOCK_BYTES}"
            )));
        }
        self.scratch.resize(requested_bytes, 0);

        let first_sample = self.sample_cursor;
        let mut samples = Vec::with_capacity(num_samples);
        let mut discontinuity = false;
        let mut remaining_bytes = requested_bytes;

        while remaining_bytes > 0 {
            let mut filled = 0;
            while filled < remaining_bytes {
                match self.reader.read(&mut self.scratch[filled..remaining_bytes]) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(err) => {
                        return Err(HwError::Io(format!(
                            "failed to read '{}': {err}",
                            self.data_path.display()
                        )));
                    }
                }
            }

            let aligned = (filled / bps) * bps;
            if aligned > 0 {
                self.decode_scratch(aligned, &mut samples);
                remaining_bytes -= aligned;
            }

            if filled < remaining_bytes + aligned {
                if filled != aligned {
                    return Err(HwError::InvalidSigMf(format!(
                        "truncated sample at EOF in '{}' ({} trailing bytes, expected multiple of {bps})",
                        self.data_path.display(),
                        filled - aligned
                    )));
                }
                if self.loop_on_eof && (self.sample_cursor > 0 || !samples.is_empty()) {
                    self.rewind()?;
                    discontinuity = true;
                    continue;
                }
                break;
            }
        }

        if samples.is_empty() && num_samples > 0 {
            return Err(HwError::EndOfStream);
        }

        self.advance_capture_freq();
        // A block that wrapped to the start of a looped file is dated by its first sample.
        self.block_start = first_sample;
        let timestamp_ns = ((u128::from(self.sample_cursor) * 1_000_000_000u128)
            / u128::from(self.sample_rate_hz)) as u64;
        self.sample_cursor = self.sample_cursor.saturating_add(samples.len() as u64);
        let seq = self.sequence;
        self.sequence += 1;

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

/// Streaming `SigMF` v1.0.0 writer emitting paired `.sigmf-data` and `.sigmf-meta` files.
pub struct SigMfSink {
    paths: SigMfPathPair,
    meta: SigMfMeta,
    datatype: SigMfDataType,
    writer: Option<BufWriter<File>>,
    samples_written: u64,
    last_freq_hz: u64,
    finalized: bool,
    scratch: Vec<u8>,
}

impl SigMfSink {
    /// Create a new `SigMF` v1.0.0 recording pair at the given path (stem, `.sigmf-meta`, or `.sigmf-data`).
    pub fn create(
        path: impl AsRef<Path>,
        datatype: SigMfDataType,
        sample_rate_hz: u32,
        center_freq_hz: u64,
    ) -> Result<Self, HwError> {
        if sample_rate_hz == 0 {
            return Err(HwError::InvalidSampleRate(sample_rate_hz));
        }
        let paths = SigMfPathPair::resolve(path);
        let file = File::create(&paths.data).map_err(|err| {
            HwError::Io(format!(
                "failed to create '{}': {err}",
                paths.data.display()
            ))
        })?;
        let meta = SigMfMeta::new(datatype, sample_rate_hz, center_freq_hz);
        Ok(Self {
            paths,
            meta,
            datatype,
            writer: Some(BufWriter::new(file)),
            samples_written: 0,
            last_freq_hz: center_freq_hz,
            finalized: false,
            scratch: Vec::new(),
        })
    }

    /// Set `global.core:description`.
    pub fn set_description(&mut self, description: impl Into<String>) {
        self.meta.global.description = Some(description.into());
    }

    /// Set `global.core:hw`.
    pub fn set_hw(&mut self, hw: impl Into<String>) {
        self.meta.global.hw = Some(hw.into());
    }

    /// Date the first capture segment: UTC time of the first sample.
    pub fn set_start_time(&mut self, unix_s: f64) {
        if let Some(first) = self.meta.captures.first_mut() {
            first.datetime = Some(format_utc(unix_s));
        }
    }

    /// Set `global.core:author`.
    pub fn set_author(&mut self, author: impl Into<String>) {
        self.meta.global.author = Some(author.into());
    }

    /// Set `global.core:license`.
    pub fn set_license(&mut self, license: impl Into<String>) {
        self.meta.global.license = Some(license.into());
    }

    /// Append a `core` annotation entry to the recording metadata.
    pub fn add_annotation(&mut self, annotation: SigMfAnnotation) {
        self.meta.annotations.push(annotation);
    }

    /// Record a new capture segment at the current sample offset.
    pub fn record_capture(&mut self, center_freq_hz: u64, datetime: Option<String>) {
        self.last_freq_hz = center_freq_hz;
        self.meta.captures.push(SigMfCapture {
            sample_start: self.samples_written,
            frequency: Some(center_freq_hz as f64),
            datetime,
            extensions: BTreeMap::new(),
        });
    }

    /// Stream an [`IqBlock`] whose first sample was taken at `unix_s` (if known) into
    /// `.sigmf-data`. A new capture segment starts whenever `block.center_freq_hz` changes or
    /// the time does not follow on from the previous samples.
    pub fn write_block(&mut self, block: &IqBlock, unix_s: Option<f64>) -> Result<(), HwError> {
        let retuned = block.center_freq_hz != self.last_freq_hz;
        let dated = unix_s.map(format_utc);
        if self.samples_written == 0 {
            // Nothing precedes this block, so it describes the first segment.
            self.meta.captures.truncate(1);
            if let Some(first) = self.meta.captures.first_mut() {
                first.frequency = Some(block.center_freq_hz as f64);
                first.datetime = dated;
                self.last_freq_hz = block.center_freq_hz;
            }
        } else if retuned || unix_s.is_some_and(|t| self.jumps_to(t)) {
            self.record_capture(block.center_freq_hz, dated);
        }
        self.write_samples(&block.samples)
    }

    /// Whether the next sample, taken at `unix_s`, leaves a gap or overlap in time.
    fn jumps_to(&self, unix_s: f64) -> bool {
        let Some(rate) = self.meta.global.sample_rate else {
            return false;
        };
        self.meta
            .captures
            .last()
            .and_then(|c| Some((c.sample_start, parse_utc(c.datetime.as_deref()?)?)))
            .is_some_and(|(start, t0)| {
                let expected = t0 + (self.samples_written - start) as f64 / rate;
                (unix_s - expected).abs() > TIME_JUMP_S
            })
    }

    /// Stream raw complex IQ samples into `.sigmf-data`.
    pub fn write_samples(&mut self, samples: &[Complex32]) -> Result<(), HwError> {
        let Some(writer) = self.writer.as_mut() else {
            return Err(HwError::Io("SigMfSink already finalized".to_string()));
        };
        let bps = self.datatype.bytes_per_sample();
        self.scratch.clear();
        self.scratch.reserve(samples.len().saturating_mul(bps));
        match self.datatype {
            SigMfDataType::Cf32Le => {
                for s in samples {
                    self.scratch.extend_from_slice(&s.re.to_le_bytes());
                    self.scratch.extend_from_slice(&s.im.to_le_bytes());
                }
            }
            SigMfDataType::Cu8 => {
                for s in samples {
                    self.scratch.extend_from_slice(&complex_to_cu8(*s));
                }
            }
            SigMfDataType::Ci16Le => {
                for s in samples {
                    self.scratch.extend_from_slice(&complex_to_ci16_le(*s));
                }
            }
        }
        writer.write_all(&self.scratch).map_err(|err| {
            HwError::Io(format!(
                "failed to write '{}': {err}",
                self.paths.data.display()
            ))
        })?;
        self.samples_written = self.samples_written.saturating_add(samples.len() as u64);
        Ok(())
    }

    /// Append samples already encoded in this sink's datatype.
    pub fn write_encoded(&mut self, bytes: &[u8]) -> Result<(), HwError> {
        let bps = self.datatype.bytes_per_sample();
        if bytes.len() % bps != 0 {
            return Err(HwError::InvalidSigMf(format!(
                "encoded length {} is not a multiple of {bps} bytes",
                bytes.len()
            )));
        }
        let Some(writer) = self.writer.as_mut() else {
            return Err(HwError::Io("SigMfSink already finalized".to_string()));
        };
        writer.write_all(bytes).map_err(|err| {
            HwError::Io(format!(
                "failed to write '{}': {err}",
                self.paths.data.display()
            ))
        })?;
        self.samples_written = self
            .samples_written
            .saturating_add((bytes.len() / bps) as u64);
        Ok(())
    }

    /// Flush `.sigmf-data` and write the current `.sigmf-meta` JSON to disk.
    pub fn flush_meta(&mut self) -> Result<(), HwError> {
        if let Some(writer) = self.writer.as_mut() {
            writer.flush().map_err(|err| {
                HwError::Io(format!(
                    "failed to flush '{}': {err}",
                    self.paths.data.display()
                ))
            })?;
        }
        self.meta.validate()?;
        let json = self.meta.to_json_pretty()?;
        fs::write(&self.paths.meta, json).map_err(|err| {
            HwError::Io(format!(
                "failed to write '{}': {err}",
                self.paths.meta.display()
            ))
        })?;
        Ok(())
    }

    /// Finalize the recording, flushing `.sigmf-data` and writing `.sigmf-meta`.
    pub fn finish(mut self) -> Result<SigMfMeta, HwError> {
        self.flush_meta()?;
        self.writer.take();
        self.finalized = true;
        Ok(self.meta.clone())
    }

    /// Total complex samples written so far.
    pub fn samples_written(&self) -> u64 {
        self.samples_written
    }

    /// Size of `.sigmf-data` including buffered samples.
    pub fn bytes_written(&self) -> u64 {
        self.samples_written
            .saturating_mul(self.datatype.bytes_per_sample() as u64)
    }

    /// Companion `.sigmf-meta` and `.sigmf-data` paths.
    pub fn paths(&self) -> &SigMfPathPair {
        &self.paths
    }
}

impl Drop for SigMfSink {
    fn drop(&mut self) {
        if !self.finalized {
            let _ = self.flush_meta();
        }
    }
}

fn read_meta_bounded(path: &Path) -> Result<String, HwError> {
    let file = File::open(path)
        .map_err(|err| HwError::Io(format!("failed to read '{}': {err}", path.display())))?;
    let meta = file
        .metadata()
        .map_err(|err| HwError::Io(format!("failed to stat '{}': {err}", path.display())))?;
    if meta.is_dir() {
        return Err(HwError::InvalidSigMf(format!(
            "metadata path '{}' is a directory",
            path.display()
        )));
    }
    if meta.len() > MAX_SIGMF_META_BYTES {
        return Err(HwError::InvalidSigMf(format!(
            "metadata file '{}' size {} exceeds limit {MAX_SIGMF_META_BYTES}",
            path.display(),
            meta.len()
        )));
    }
    let mut bytes = Vec::new();
    file.take(MAX_SIGMF_META_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| HwError::Io(format!("failed to read '{}': {err}", path.display())))?;
    if (bytes.len() as u64) > MAX_SIGMF_META_BYTES {
        return Err(HwError::InvalidSigMf(format!(
            "metadata file '{}' exceeds limit {MAX_SIGMF_META_BYTES} bytes",
            path.display()
        )));
    }
    String::from_utf8(bytes).map_err(|err| {
        HwError::InvalidSigMf(format!(
            "metadata file '{}' is not valid UTF-8: {err}",
            path.display()
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_stem(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let pid = std::process::id();
        std::env::temp_dir().join(format!("cq_hw_sigmf_{tag}_{pid}_{nanos}"))
    }

    fn cleanup_pair(pair: &SigMfPathPair) {
        let _ = fs::remove_file(&pair.meta);
        let _ = fs::remove_file(&pair.data);
    }

    #[test]
    fn round_trip_cf32_cu8_ci16() {
        let samples: Vec<Complex32> = (0..128)
            .map(|i| {
                let t = (i as f32) / 128.0;
                Complex32::new(
                    (t * std::f32::consts::TAU).cos() * 0.8,
                    (t * std::f32::consts::TAU).sin() * 0.8,
                )
            })
            .collect();

        for (dt, tol) in [
            (SigMfDataType::Cf32Le, 1.0e-6_f32),
            (SigMfDataType::Ci16Le, 1.0e-4_f32),
            (SigMfDataType::Cu8, 1.0e-2_f32),
        ] {
            let stem = unique_temp_stem(dt.as_str());
            let pair = SigMfPathPair::resolve(&stem);

            let mut sink = SigMfSink::create(&stem, dt, 2_048_000, 145_775_000).expect("sink");
            sink.set_description("CQ round-trip test");
            sink.set_hw("SimDevice");
            sink.write_samples(&samples[..64]).expect("write first");
            sink.write_block(
                &IqBlock::new(samples[64..].to_vec(), 438_800_000, 2_048_000, 0, 1, false),
                None,
            )
            .expect("write second");
            sink.add_annotation(SigMfAnnotation {
                sample_start: 16,
                sample_count: Some(32),
                freq_lower_edge: Some(145_770_000.0),
                freq_upper_edge: Some(145_780_000.0),
                label: Some("carrier".to_string()),
                comment: None,
                extensions: BTreeMap::new(),
            });
            let meta = sink.finish().expect("finish");
            assert_eq!(meta.captures.len(), 2);
            assert_eq!(meta.global.version, SIGMF_VERSION);

            let mut src = SigMfSource::open(&pair.meta).expect("source");
            assert_eq!(src.data_type(), dt);
            let b0 = src.read_block(64).expect("b0");
            let b1 = src.read_block(64).expect("b1");
            assert_eq!(b0.center_freq_hz, 145_775_000);
            assert_eq!(b1.center_freq_hz, 438_800_000);
            for (orig, got) in samples
                .iter()
                .zip(b0.samples.iter().chain(b1.samples.iter()))
            {
                assert!((orig.re - got.re).abs() <= tol, "{dt:?} re mismatch");
                assert!((orig.im - got.im).abs() <= tol, "{dt:?} im mismatch");
            }
            assert_eq!(src.read_block(16).err(), Some(HwError::EndOfStream));

            src.set_loop(true);
            let looped = src.read_block(16).expect("looped");
            assert_eq!(looped.samples.len(), 16);
            assert!(looped.discontinuity);

            cleanup_pair(&pair);
        }
    }

    #[test]
    fn meta_validation_rejects_bad_version_datatype_and_order() {
        let bad_version = r#"{
            "global": { "core:datatype": "cf32_le", "core:version": "2.0.0", "core:sample_rate": 1000000 },
            "captures": [{ "core:sample_start": 0 }]
        }"#;
        assert!(matches!(
            SigMfMeta::from_json_str(bad_version),
            Err(HwError::InvalidSigMf(_))
        ));

        let bad_dt = r#"{
            "global": { "core:datatype": "cf64_be", "core:version": "1.0.0", "core:sample_rate": 1000000 },
            "captures": []
        }"#;
        assert!(matches!(
            SigMfMeta::from_json_str(bad_dt),
            Err(HwError::InvalidSigMf(_))
        ));

        let bad_order = r#"{
            "global": { "core:datatype": "cu8", "core:version": "1.0.0", "core:sample_rate": 2048000 },
            "captures": [{ "core:sample_start": 100 }, { "core:sample_start": 50 }]
        }"#;
        assert!(matches!(
            SigMfMeta::from_json_str(bad_order),
            Err(HwError::InvalidSigMf(_))
        ));

        let with_ext = r#"{
            "global": {
                "core:datatype": "ci16_le",
                "core:version": "1.0.0",
                "core:sample_rate": 2048000,
                "cq:station": "EA4JGC"
            },
            "captures": [{ "core:sample_start": 0, "core:frequency": 145775000 }]
        }"#;
        let parsed = SigMfMeta::from_json_str(with_ext).expect("valid meta with extension");
        assert_eq!(
            parsed.global.extensions.get("cq:station"),
            Some(&Value::String("EA4JGC".to_string()))
        );
    }

    #[test]
    fn rejects_invalid_sample_rates_channels_and_annotation_bounds() {
        let stem = unique_temp_stem("invalid");
        let pair = SigMfPathPair::resolve(&stem);
        assert!(matches!(
            SigMfSink::create(&stem, SigMfDataType::Cf32Le, 0, 145_775_000),
            Err(HwError::InvalidSampleRate(0))
        ));

        for bad in [
            r#"{"global":{"core:datatype":"cf32_le","core:version":"1.0.0","core:sample_rate":-1.0},"captures":[]}"#,
            r#"{"global":{"core:datatype":"cf32_le","core:version":"1.0.0","core:num_channels":0},"captures":[]}"#,
            r#"{"global":{"core:datatype":"cf32_le","core:version":"1.0.0","core:sample_rate":1000},"captures":[],"annotations":[{"core:sample_start":0,"core:freq_lower_edge":200.0,"core:freq_upper_edge":100.0}]}"#,
        ] {
            assert!(matches!(
                SigMfMeta::from_json_str(bad),
                Err(HwError::InvalidSigMf(_))
            ));
        }

        let two_ch = r#"{"global":{"core:datatype":"cf32_le","core:version":"1.0.0","core:sample_rate":1000,"core:num_channels":2},"captures":[]}"#;
        fs::write(&pair.meta, two_ch).expect("write meta");
        fs::write(&pair.data, []).expect("write data");
        assert!(matches!(
            SigMfSource::open(&pair.meta),
            Err(HwError::InvalidSigMf(_))
        ));
        cleanup_pair(&pair);
    }

    #[test]
    fn rejects_nonfinite_scaling_malformed_json_mismatched_data_len_and_oversized_reads() {
        // Non-finite complex sample scaling produces deterministic neutral/clamped outputs.
        assert_eq!(
            complex_to_cu8(Complex32::new(f32::NAN, f32::NAN)),
            [128, 128]
        );
        assert_eq!(
            complex_to_cu8(Complex32::new(f32::INFINITY, f32::NEG_INFINITY)),
            [255, 0]
        );
        assert_eq!(
            complex_to_ci16_le(Complex32::new(f32::NAN, f32::NAN)),
            [0, 0, 0, 0]
        );

        // Missing required fields, invalid JSON, extra version segment, and non-finite annotation edge.
        for bad in [
            "{not valid json",
            "{}",
            r#"{"global":{"core:version":"1.0.0"}}"#,
            r#"{"global":{"core:datatype":"cf32_le"}}"#,
            r#"{"global":{"core:datatype":"cf32_le","core:version":"1.0.0.4","core:sample_rate":1000}}"#,
            r#"{"global":{"core:datatype":"cf32_le","core:version":"1.0.0","core:sample_rate":1000},"annotations":[{"core:sample_start":0,"core:freq_lower_edge":1e309}]}"#,
            r#"{"global":{"core:datatype":"cf32_le","core:version":"1.0.0","core:sample_rate":1e309}}"#,
            r#"{"global":{"core:datatype":"cf32_le","core:version":"1.0.0","core:sample_rate":1000},"captures":[{"core:sample_start":0,"core:frequency":-1.0}]}"#,
        ] {
            assert!(
                matches!(SigMfMeta::from_json_str(bad), Err(HwError::InvalidSigMf(_))),
                "expected InvalidSigMf for: {bad}"
            );
        }

        // sample_rate exceeding u32::MAX rejected by SigMfSource::open.
        let stem = unique_temp_stem("edge");
        let pair = SigMfPathPair::resolve(&stem);
        let huge_sr = r#"{"global":{"core:datatype":"cf32_le","core:version":"1.0.0","core:sample_rate":1e20},"captures":[]}"#;
        fs::write(&pair.meta, huge_sr).expect("write meta");
        fs::write(&pair.data, []).expect("write data");
        assert!(matches!(
            SigMfSource::open(&pair.meta),
            Err(HwError::InvalidSigMf(_))
        ));
        cleanup_pair(&pair);

        // Mismatched .sigmf-data byte length rejected by SigMfSource::open.
        for (dt, bad_bytes) in [
            ("cf32_le", &[0u8; 5][..]),
            ("ci16_le", &[0u8; 3][..]),
            ("cu8", &[0u8; 1][..]),
        ] {
            let s = unique_temp_stem(&format!("mismatch_{dt}"));
            let p = SigMfPathPair::resolve(&s);
            let meta = format!(
                r#"{{"global":{{"core:datatype":"{dt}","core:version":"1.0.0","core:sample_rate":1000000}},"captures":[]}}"#
            );
            fs::write(&p.meta, meta).expect("write meta");
            fs::write(&p.data, bad_bytes).expect("write data");
            assert!(matches!(
                SigMfSource::open(&p.meta),
                Err(HwError::InvalidSigMf(_))
            ));
            cleanup_pair(&p);
        }

        // Missing core:sample_rate rejected by SigMfSource::open.
        let no_sr = unique_temp_stem("no_sr");
        let no_sr_pair = SigMfPathPair::resolve(&no_sr);
        fs::write(
            &no_sr_pair.meta,
            r#"{"global":{"core:datatype":"cu8","core:version":"1.0.0"},"captures":[]}"#,
        )
        .expect("write meta");
        fs::write(&no_sr_pair.data, []).expect("write data");
        assert!(matches!(
            SigMfSource::open(&no_sr_pair.meta),
            Err(HwError::InvalidSigMf(_))
        ));
        cleanup_pair(&no_sr_pair);

        // Oversized read_block rejected cleanly without allocating.
        let ov_stem = unique_temp_stem("oversized");
        let ov_pair = SigMfPathPair::resolve(&ov_stem);
        let sink = SigMfSink::create(&ov_stem, SigMfDataType::Cf32Le, 1_000_000, 145_775_000)
            .expect("sink");
        sink.finish().expect("finish");
        let mut src = SigMfSource::open(&ov_pair.meta).expect("open");
        assert!(matches!(
            src.read_block(MAX_SIGMF_BLOCK_BYTES / 8 + 1),
            Err(HwError::InvalidSigMf(_))
        ));
        assert!(matches!(
            src.read_block(usize::MAX),
            Err(HwError::InvalidSigMf(_))
        ));
        cleanup_pair(&ov_pair);
    }

    #[test]
    fn handles_non_utf8_paths_and_huge_capture_frequency() {
        // Non-ASCII UTF-8 stem and dot-containing stem preserve full filename.
        let non_ascii = SigMfPathPair::resolve("/tmp/grabación_μ.v2.sigmf-meta");
        assert_eq!(
            non_ascii.meta,
            PathBuf::from("/tmp/grabación_μ.v2.sigmf-meta")
        );
        assert_eq!(
            non_ascii.data,
            PathBuf::from("/tmp/grabación_μ.v2.sigmf-data")
        );
        let dotted_stem = SigMfPathPair::resolve("/tmp/cap.v2");
        assert_eq!(dotted_stem.meta, PathBuf::from("/tmp/cap.v2.sigmf-meta"));
        assert_eq!(dotted_stem.data, PathBuf::from("/tmp/cap.v2.sigmf-data"));
        let dotfile = SigMfPathPair::resolve("/tmp/.sigmf-meta");
        assert_eq!(dotfile.meta, PathBuf::from("/tmp/.sigmf-meta"));
        assert_eq!(dotfile.data, PathBuf::from("/tmp/.sigmf-data"));

        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let raw_meta = Path::new(OsStr::from_bytes(b"/tmp/rec_\xff.sigmf-meta"));
            let resolved = SigMfPathPair::resolve(raw_meta);
            assert_eq!(
                resolved.meta.as_os_str().as_bytes(),
                b"/tmp/rec_\xff.sigmf-meta"
            );
            assert_eq!(
                resolved.data.as_os_str().as_bytes(),
                b"/tmp/rec_\xff.sigmf-data"
            );

            let raw_stem = Path::new(OsStr::from_bytes(b"/tmp/rec_\xff"));
            let resolved_stem = SigMfPathPair::resolve(raw_stem);
            assert_eq!(
                resolved_stem.meta.as_os_str().as_bytes(),
                b"/tmp/rec_\xff.sigmf-meta"
            );
            assert_eq!(
                resolved_stem.data.as_os_str().as_bytes(),
                b"/tmp/rec_\xff.sigmf-data"
            );
        }

        // Capture frequency exceeding u64::MAX rejected instead of saturating.
        let huge_freq = r#"{"global":{"core:datatype":"cf32_le","core:version":"1.0.0","core:sample_rate":1000},"captures":[{"core:sample_start":0,"core:frequency":1e25}]}"#;
        assert!(matches!(
            SigMfMeta::from_json_str(huge_freq),
            Err(HwError::InvalidSigMf(_))
        ));
    }

    #[test]
    fn handles_missing_files_directories_and_midstream_truncation() {
        // Missing .sigmf-meta and missing .sigmf-data return Io errors.
        let missing = unique_temp_stem("missing");
        let missing_pair = SigMfPathPair::resolve(&missing);
        assert!(matches!(
            SigMfSource::open(&missing_pair.meta),
            Err(HwError::Io(_))
        ));
        fs::write(
            &missing_pair.meta,
            r#"{"global":{"core:datatype":"cu8","core:version":"1.0.0","core:sample_rate":1000000},"captures":[]}"#,
        )
        .expect("write meta");
        assert!(matches!(
            SigMfSource::open(&missing_pair.meta),
            Err(HwError::Io(_))
        ));
        cleanup_pair(&missing_pair);

        // Non-UTF-8 .sigmf-meta rejected with InvalidSigMf.
        let bad_utf8 = unique_temp_stem("bad_utf8");
        let bad_utf8_pair = SigMfPathPair::resolve(&bad_utf8);
        fs::write(&bad_utf8_pair.meta, [0xFFu8, 0xFE, 0x80, 0x00]).expect("write bad utf8");
        fs::write(&bad_utf8_pair.data, []).expect("write data");
        assert!(matches!(
            SigMfSource::open(&bad_utf8_pair.meta),
            Err(HwError::InvalidSigMf(_))
        ));
        cleanup_pair(&bad_utf8_pair);

        // Directory passed as .sigmf-meta or .sigmf-data rejected cleanly with InvalidSigMf.
        let dir_stem = unique_temp_stem("dir");
        let dir_pair = SigMfPathPair::resolve(&dir_stem);
        fs::create_dir(&dir_pair.meta).expect("mkdir meta");
        assert!(matches!(
            SigMfSource::open(&dir_pair.meta),
            Err(HwError::InvalidSigMf(_))
        ));
        let _ = fs::remove_dir(&dir_pair.meta);
        fs::write(
            &dir_pair.meta,
            r#"{"global":{"core:datatype":"cu8","core:version":"1.0.0","core:sample_rate":1000000},"captures":[]}"#,
        )
        .expect("write meta");
        fs::create_dir(&dir_pair.data).expect("mkdir data");
        assert!(matches!(
            SigMfSource::open(&dir_pair.meta),
            Err(HwError::InvalidSigMf(_))
        ));
        let _ = fs::remove_dir(&dir_pair.data);
        let _ = fs::remove_file(&dir_pair.meta);

        // Truncation mid-sample after open() surfaces InvalidSigMf rather than silently dropping bytes.
        let trunc_stem = unique_temp_stem("midtrunc");
        let trunc_pair = SigMfPathPair::resolve(&trunc_stem);
        fs::write(
            &trunc_pair.meta,
            r#"{"global":{"core:datatype":"ci16_le","core:version":"1.0.0","core:sample_rate":1000000},"captures":[]}"#,
        )
        .expect("write meta");
        fs::write(&trunc_pair.data, [0u8; 8]).expect("write 2 samples");
        let mut src = SigMfSource::open(&trunc_pair.meta).expect("open");
        fs::write(&trunc_pair.data, [0u8; 5]).expect("truncate mid-sample");
        assert!(matches!(src.read_block(2), Err(HwError::InvalidSigMf(_))));
        cleanup_pair(&trunc_pair);
    }

    #[test]
    fn capture_segments_are_dated_and_read_back() {
        let stem = unique_temp_stem("dated");
        let mut sink =
            SigMfSink::create(&stem, SigMfDataType::Cu8, 1_000, 100_000_000).expect("sink");
        let block = |freq| {
            IqBlock::new(
                vec![Complex32::new(0.0, 0.0); 500],
                freq,
                1_000,
                0,
                0,
                false,
            )
        };
        let t0 = 1_767_225_600.0; // 2026-01-01T00:00:00Z
        sink.write_block(&block(100_000_000), Some(t0))
            .expect("first");
        sink.write_block(&block(100_000_000), Some(t0 + 0.5))
            .expect("contiguous");
        sink.write_block(&block(101_000_000), Some(t0 + 1.0))
            .expect("retuned");
        sink.write_block(&block(101_000_000), Some(t0 + 9.0))
            .expect("after a gap");
        let meta = sink.finish().expect("finish");
        let segments: Vec<_> = meta
            .captures
            .iter()
            .map(|c| (c.sample_start, c.datetime.clone().unwrap_or_default()))
            .collect();
        assert_eq!(
            segments,
            [
                (0, "2026-01-01T00:00:00.000Z".to_string()),
                (1_000, "2026-01-01T00:00:01.000Z".to_string()),
                (1_500, "2026-01-01T00:00:09.000Z".to_string()),
            ]
        );

        let mut source = SigMfSource::open(&stem).expect("open");
        for expected in [0.0, 0.5, 1.0, 9.0] {
            source.read_block(500).expect("read");
            assert_eq!(
                source.block_time(),
                BlockTime::Recorded(Some(t0 + expected))
            );
        }
        let pair = SigMfPathPair::resolve(&stem);
        let _ = fs::remove_file(pair.meta);
        let _ = fs::remove_file(pair.data);
    }
}
