//! Pure-Rust ITU bandplan parser, embedded registry, and frequency lookup API.
//!
//! Zero external TOML crate dependency — parses the curated `bandplans/itu-*.toml`
//! subset (`[meta]`, `[[bands]]` with multi-line `segments`, `[[utility]]`, and
//! `[[repeaters]]`) with typed [`BandplanError`] diagnostics.

use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use cq_protocol::ItuRegion;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Default frequency tolerance (`±12.5 kHz`) for matching nearby repeaters.
pub const DEFAULT_REPEATER_TOLERANCE_HZ: u64 = 12_500;

const EMBEDDED_ITU_R1_ES: &str = include_str!("../../../bandplans/itu-r1-es.toml");
const EMBEDDED_ITU_R1_EU: &str = include_str!("../../../bandplans/itu-r1-eu.toml");
const EMBEDDED_ITU_R2_US: &str = include_str!("../../../bandplans/itu-r2-us.toml");
const EMBEDDED_ITU_R3_JP: &str = include_str!("../../../bandplans/itu-r3-jp.toml");

static R1_ES_PLAN: OnceLock<Bandplan> = OnceLock::new();
static R1_EU_PLAN: OnceLock<Bandplan> = OnceLock::new();
static R2_US_PLAN: OnceLock<Bandplan> = OnceLock::new();
static R3_JP_PLAN: OnceLock<Bandplan> = OnceLock::new();

/// Errors returned while loading or parsing a bandplan TOML file.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum BandplanError {
    #[error("I/O error reading bandplan `{path}`: {message}")]
    Io { path: String, message: String },
    #[error("TOML syntax error at line {line}: {message}")]
    Syntax { line: usize, message: String },
    #[error("invalid value for `{field}` at line {line}: {message}")]
    InvalidValue {
        line: usize,
        field: String,
        message: String,
    },
    #[error("missing required field `{field}` in `{section}`")]
    MissingField {
        section: &'static str,
        field: &'static str,
    },
    #[error("inverted frequency range in `{context}`: {start_hz} Hz > {end_hz} Hz")]
    InvertedRange {
        context: String,
        start_hz: u64,
        end_hz: u64,
    },
    #[error("unsupported ITU region {region} in [meta] (expected 1, 2, or 3)")]
    InvalidRegion { region: u8 },
}

/// Bandplan metadata from `[meta]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BandplanMeta {
    pub id: String,
    pub name: String,
    pub region: u8,
    pub country: Option<String>,
    pub dxcc: Option<u32>,
    pub cq_zone: Option<u8>,
    pub itu_zone: Option<u8>,
    pub regulatory_authority: Option<String>,
    pub updated: Option<String>,
    pub sources: Vec<String>,
}

/// Mode sub-band inside an amateur [`BandAllocation`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BandSegment {
    pub start_hz: u64,
    pub end_hz: u64,
    pub mode: String,
    pub label: Option<String>,
    pub max_bw_hz: Option<u32>,
}

/// Primary/secondary band allocation from `[[bands]]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BandAllocation {
    pub name: String,
    pub service: String,
    pub start_hz: u64,
    pub end_hz: u64,
    pub notes: Option<String>,
    pub segments: Vec<BandSegment>,
}

impl BandAllocation {
    /// Return `true` when `freq_hz` falls within `[start_hz, end_hz]`.
    pub fn contains(&self, freq_hz: u64) -> bool {
        freq_hz >= self.start_hz && freq_hz <= self.end_hz
    }

    /// Return `true` when this band is an amateur allocation.
    pub fn is_amateur(&self) -> bool {
        self.service.eq_ignore_ascii_case("amateur")
    }
}

/// Receive-only utility/telemetry allocation from `[[utility]]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UtilityService {
    pub name: String,
    pub start_hz: u64,
    pub end_hz: u64,
    pub mode: String,
    pub channel_step_hz: Option<u32>,
    pub notes: Option<String>,
}

impl UtilityService {
    /// Return `true` when `freq_hz` falls within `[start_hz, end_hz]`.
    pub fn contains(&self, freq_hz: u64) -> bool {
        freq_hz >= self.start_hz && freq_hz <= self.end_hz
    }
}

/// Repeater entry from `[[repeaters]]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepeaterEntry {
    pub callsign: String,
    pub channel: Option<String>,
    pub band: Option<String>,
    pub rx_hz: u64,
    pub tx_hz: u64,
    pub offset_hz: Option<i64>,
    pub mode: String,
    pub location: Option<String>,
    pub verified: bool,
    pub source: Option<String>,
}

/// Nearby repeater match returned by [`Bandplan::lookup_with_tolerance`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepeaterMatch {
    pub repeater: RepeaterEntry,
    /// Signed offset `freq_hz - repeater.rx_hz` in Hz.
    pub delta_hz: i64,
}

/// Deterministic lookup result for a single frequency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BandLookup {
    pub freq_hz: u64,
    pub band: Option<BandAllocation>,
    pub segment: Option<BandSegment>,
    pub utilities: Vec<UtilityService>,
    pub nearby_repeaters: Vec<RepeaterMatch>,
}

impl BandLookup {
    /// Return `true` when no band, segment, utility, or nearby repeater matched.
    pub fn is_empty(&self) -> bool {
        self.band.is_none()
            && self.segment.is_none()
            && self.utilities.is_empty()
            && self.nearby_repeaters.is_empty()
    }
}

/// Parsed regional bandplan containing metadata, amateur bands, utility services, and repeaters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bandplan {
    pub meta: BandplanMeta,
    pub bands: Vec<BandAllocation>,
    pub utilities: Vec<UtilityService>,
    pub repeaters: Vec<RepeaterEntry>,
}

impl Bandplan {
    /// Return the embedded reference bandplan for `region`.
    pub fn for_region(region: ItuRegion) -> &'static Self {
        match region {
            ItuRegion::ItuR1Es => R1_ES_PLAN.get_or_init(|| {
                Self::parse_toml(EMBEDDED_ITU_R1_ES)
                    .expect("embedded bandplans/itu-r1-es.toml must parse cleanly")
            }),
            ItuRegion::ItuR2Us => R2_US_PLAN.get_or_init(|| {
                Self::parse_toml(EMBEDDED_ITU_R2_US)
                    .expect("embedded bandplans/itu-r2-us.toml must parse cleanly")
            }),
            ItuRegion::ItuR3Jp => R3_JP_PLAN.get_or_init(|| {
                Self::parse_toml(EMBEDDED_ITU_R3_JP)
                    .expect("embedded bandplans/itu-r3-jp.toml must parse cleanly")
            }),
        }
    }

    /// Return the embedded Europe (IARU Region 1) reference bandplan.
    pub fn embedded_eu() -> &'static Self {
        R1_EU_PLAN.get_or_init(|| {
            Self::parse_toml(EMBEDDED_ITU_R1_EU)
                .expect("embedded bandplans/itu-r1-eu.toml must parse cleanly")
        })
    }

    /// Return all 4 embedded bandplans in stable order (`es`, `eu`, `us`, `jp`).
    pub fn all_embedded() -> [&'static Self; 4] {
        [
            Self::for_region(ItuRegion::ItuR1Es),
            Self::embedded_eu(),
            Self::for_region(ItuRegion::ItuR2Us),
            Self::for_region(ItuRegion::ItuR3Jp),
        ]
    }

    /// Load and parse a bandplan TOML file from disk.
    pub fn from_file(path: &Path) -> Result<Self, BandplanError> {
        let content = fs::read_to_string(path).map_err(|err| BandplanError::Io {
            path: path.display().to_string(),
            message: err.to_string(),
        })?;
        Self::parse_toml(&content)
    }

    /// Parse a bandplan TOML document using the pure-Rust subset parser.
    pub fn parse_toml(input: &str) -> Result<Self, BandplanError> {
        let mut parser = Parser::new();
        parser.parse(input)
    }

    /// Look up amateur band, segment, utilities, and nearby repeaters (within
    /// [`DEFAULT_REPEATER_TOLERANCE_HZ`]) for `freq_hz`.
    pub fn lookup(&self, freq_hz: u64) -> BandLookup {
        self.lookup_with_tolerance(freq_hz, DEFAULT_REPEATER_TOLERANCE_HZ)
    }

    /// Look up frequency allocations using a custom repeater matching tolerance in Hz.
    pub fn lookup_with_tolerance(&self, freq_hz: u64, repeater_tolerance_hz: u64) -> BandLookup {
        let band = self.bands.iter().find(|b| b.contains(freq_hz)).cloned();

        let segment = band.as_ref().and_then(|b| {
            b.segments
                .iter()
                .find(|s| freq_hz >= s.start_hz && freq_hz <= s.end_hz)
                .cloned()
        });

        let utilities = self
            .utilities
            .iter()
            .filter(|u| u.contains(freq_hz))
            .cloned()
            .collect();

        let mut nearby_repeaters: Vec<RepeaterMatch> = self
            .repeaters
            .iter()
            .filter_map(|r| {
                let abs_delta = freq_hz.abs_diff(r.rx_hz);
                if abs_delta <= repeater_tolerance_hz {
                    let delta_hz = (i128::from(freq_hz) - i128::from(r.rx_hz))
                        .clamp(i128::from(i64::MIN), i128::from(i64::MAX))
                        as i64;
                    Some(RepeaterMatch {
                        repeater: r.clone(),
                        delta_hz,
                    })
                } else {
                    None
                }
            })
            .collect();

        nearby_repeaters.sort_by(|a, b| {
            a.delta_hz
                .unsigned_abs()
                .cmp(&b.delta_hz.unsigned_abs())
                .then_with(|| a.repeater.callsign.cmp(&b.repeater.callsign))
        });

        BandLookup {
            freq_hz,
            band,
            segment,
            utilities,
            nearby_repeaters,
        }
    }

    /// Return all bands overlapping `[start_hz, end_hz]`. Returns empty when `start_hz > end_hz`.
    pub fn bands_in_range(&self, start_hz: u64, end_hz: u64) -> Vec<&BandAllocation> {
        if start_hz > end_hz {
            return Vec::new();
        }
        self.bands
            .iter()
            .filter(|b| b.start_hz <= end_hz && b.end_hz >= start_hz)
            .collect()
    }

    /// Return `true` if `freq_hz` lies inside any amateur band in this bandplan.
    pub fn is_amateur_freq(&self, freq_hz: u64) -> bool {
        self.bands
            .iter()
            .any(|b| b.is_amateur() && b.contains(freq_hz))
    }

    /// Produce a concise, deterministic human-readable label for a frequency peak
    /// (for `rf_survey_band` / `scan` labeling).
    pub fn label_for_frequency(&self, freq_hz: u64) -> Option<String> {
        let lookup = self.lookup(freq_hz);

        if let Some(rep_match) = lookup.nearby_repeaters.first() {
            let r = &rep_match.repeater;
            let ch = r.channel.as_deref().unwrap_or("RPT");
            return Some(format!("{} {} ({})", ch, r.callsign, r.mode));
        }

        if let Some(band) = &lookup.band {
            if let Some(seg) = &lookup.segment {
                if let Some(label) = &seg.label {
                    return Some(format!("{} — {}", band.name, label));
                }
                return Some(format!("{} — {}", band.name, seg.mode));
            }
            return Some(band.name.clone());
        }

        if let Some(util) = lookup.utilities.first() {
            return Some(format!("{} ({})", util.name, util.mode));
        }

        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    None,
    Meta,
    Band,
    Utility,
    Repeater,
}

#[derive(Default)]
struct MetaBuilder {
    id: Option<String>,
    name: Option<String>,
    region: Option<u8>,
    country: Option<String>,
    dxcc: Option<u32>,
    cq_zone: Option<u8>,
    itu_zone: Option<u8>,
    regulatory_authority: Option<String>,
    updated: Option<String>,
    sources: Vec<String>,
}

impl MetaBuilder {
    fn build(self) -> Result<BandplanMeta, BandplanError> {
        let id = self.id.ok_or(BandplanError::MissingField {
            section: "meta",
            field: "id",
        })?;
        let name = self.name.ok_or(BandplanError::MissingField {
            section: "meta",
            field: "name",
        })?;
        let region = self.region.ok_or(BandplanError::MissingField {
            section: "meta",
            field: "region",
        })?;
        if !(1..=3).contains(&region) {
            return Err(BandplanError::InvalidRegion { region });
        }
        Ok(BandplanMeta {
            id,
            name,
            region,
            country: self.country,
            dxcc: self.dxcc,
            cq_zone: self.cq_zone,
            itu_zone: self.itu_zone,
            regulatory_authority: self.regulatory_authority,
            updated: self.updated,
            sources: self.sources,
        })
    }
}

#[derive(Default)]
struct BandBuilder {
    name: Option<String>,
    service: Option<String>,
    start_hz: Option<u64>,
    end_hz: Option<u64>,
    notes: Option<String>,
    segments: Vec<BandSegment>,
}

impl BandBuilder {
    fn build(self) -> Result<BandAllocation, BandplanError> {
        let name = self.name.ok_or(BandplanError::MissingField {
            section: "bands",
            field: "name",
        })?;
        let service = self.service.ok_or(BandplanError::MissingField {
            section: "bands",
            field: "service",
        })?;
        let start_hz = self.start_hz.ok_or(BandplanError::MissingField {
            section: "bands",
            field: "start_hz",
        })?;
        let end_hz = self.end_hz.ok_or(BandplanError::MissingField {
            section: "bands",
            field: "end_hz",
        })?;
        if start_hz > end_hz {
            return Err(BandplanError::InvertedRange {
                context: format!("band `{name}`"),
                start_hz,
                end_hz,
            });
        }
        Ok(BandAllocation {
            name,
            service,
            start_hz,
            end_hz,
            notes: self.notes,
            segments: self.segments,
        })
    }
}

#[derive(Default)]
struct UtilityBuilder {
    name: Option<String>,
    start_hz: Option<u64>,
    end_hz: Option<u64>,
    mode: Option<String>,
    channel_step_hz: Option<u32>,
    notes: Option<String>,
}

impl UtilityBuilder {
    fn build(self) -> Result<UtilityService, BandplanError> {
        let name = self.name.ok_or(BandplanError::MissingField {
            section: "utility",
            field: "name",
        })?;
        let start_hz = self.start_hz.ok_or(BandplanError::MissingField {
            section: "utility",
            field: "start_hz",
        })?;
        let end_hz = self.end_hz.ok_or(BandplanError::MissingField {
            section: "utility",
            field: "end_hz",
        })?;
        let mode = self.mode.ok_or(BandplanError::MissingField {
            section: "utility",
            field: "mode",
        })?;
        if start_hz > end_hz {
            return Err(BandplanError::InvertedRange {
                context: format!("utility `{name}`"),
                start_hz,
                end_hz,
            });
        }
        Ok(UtilityService {
            name,
            start_hz,
            end_hz,
            mode,
            channel_step_hz: self.channel_step_hz,
            notes: self.notes,
        })
    }
}

#[derive(Default)]
struct RepeaterBuilder {
    callsign: Option<String>,
    channel: Option<String>,
    band: Option<String>,
    rx_hz: Option<u64>,
    tx_hz: Option<u64>,
    offset_hz: Option<i64>,
    mode: Option<String>,
    location: Option<String>,
    verified: bool,
    source: Option<String>,
}

impl RepeaterBuilder {
    fn build(self) -> Result<RepeaterEntry, BandplanError> {
        let callsign = self.callsign.ok_or(BandplanError::MissingField {
            section: "repeaters",
            field: "callsign",
        })?;
        let rx_hz = self.rx_hz.ok_or(BandplanError::MissingField {
            section: "repeaters",
            field: "rx_hz",
        })?;
        let tx_hz = self.tx_hz.ok_or(BandplanError::MissingField {
            section: "repeaters",
            field: "tx_hz",
        })?;
        let mode = self.mode.ok_or(BandplanError::MissingField {
            section: "repeaters",
            field: "mode",
        })?;
        Ok(RepeaterEntry {
            callsign,
            channel: self.channel,
            band: self.band,
            rx_hz,
            tx_hz,
            offset_hz: self.offset_hz,
            mode,
            location: self.location,
            verified: self.verified,
            source: self.source,
        })
    }
}

struct Parser {
    section: Section,
    saw_meta: bool,
    meta: MetaBuilder,
    cur_band: Option<BandBuilder>,
    cur_utility: Option<UtilityBuilder>,
    cur_repeater: Option<RepeaterBuilder>,
    bands: Vec<BandAllocation>,
    utilities: Vec<UtilityService>,
    repeaters: Vec<RepeaterEntry>,
}

impl Parser {
    fn new() -> Self {
        Self {
            section: Section::None,
            saw_meta: false,
            meta: MetaBuilder::default(),
            cur_band: None,
            cur_utility: None,
            cur_repeater: None,
            bands: Vec::new(),
            utilities: Vec::new(),
            repeaters: Vec::new(),
        }
    }

    fn flush_section(&mut self) -> Result<(), BandplanError> {
        if let Some(b) = self.cur_band.take() {
            self.bands.push(b.build()?);
        }
        if let Some(u) = self.cur_utility.take() {
            self.utilities.push(u.build()?);
        }
        if let Some(r) = self.cur_repeater.take() {
            self.repeaters.push(r.build()?);
        }
        Ok(())
    }

    fn parse(&mut self, input: &str) -> Result<Bandplan, BandplanError> {
        let lines: Vec<&str> = input.lines().collect();
        let mut idx = 0_usize;

        while idx < lines.len() {
            let line_no = idx + 1;
            let raw = strip_comment(lines[idx], line_no)?;
            let trimmed = raw.trim();
            idx += 1;

            if trimmed.is_empty() {
                continue;
            }

            if trimmed.starts_with("[[") && trimmed.ends_with("]]") {
                let name = trimmed[2..trimmed.len() - 2].trim();
                self.flush_section()?;
                match name {
                    "bands" => {
                        self.section = Section::Band;
                        self.cur_band = Some(BandBuilder::default());
                    }
                    "utility" => {
                        self.section = Section::Utility;
                        self.cur_utility = Some(UtilityBuilder::default());
                    }
                    "repeaters" => {
                        self.section = Section::Repeater;
                        self.cur_repeater = Some(RepeaterBuilder::default());
                    }
                    other => {
                        return Err(BandplanError::Syntax {
                            line: line_no,
                            message: format!("unknown array-of-tables section `[[{other}]]`"),
                        });
                    }
                }
                continue;
            }

            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                let name = trimmed[1..trimmed.len() - 1].trim();
                self.flush_section()?;
                if name == "meta" {
                    self.section = Section::Meta;
                    self.saw_meta = true;
                } else {
                    return Err(BandplanError::Syntax {
                        line: line_no,
                        message: format!("unknown table section `[{name}]`"),
                    });
                }
                continue;
            }

            let Some((raw_key, raw_val)) = trimmed.split_once('=') else {
                return Err(BandplanError::Syntax {
                    line: line_no,
                    message: format!("expected `key = value`, got `{trimmed}`"),
                });
            };
            let key = raw_key.trim();
            if key.is_empty()
                || !key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            {
                return Err(BandplanError::Syntax {
                    line: line_no,
                    message: format!("invalid key `{key}`"),
                });
            }

            let mut value_buf = raw_val.trim().to_string();
            if value_buf.starts_with('[') {
                while !array_is_balanced(&value_buf, line_no)? {
                    if idx >= lines.len() {
                        return Err(BandplanError::Syntax {
                            line: line_no,
                            message: format!("unclosed array for key `{key}`"),
                        });
                    }
                    let cont_line_no = idx + 1;
                    let cont = strip_comment(lines[idx], cont_line_no)?;
                    value_buf.push('\n');
                    value_buf.push_str(cont.trim());
                    idx += 1;
                }
            }

            self.assign(line_no, key, value_buf.trim())?;
        }

        self.flush_section()?;

        if !self.saw_meta {
            return Err(BandplanError::MissingField {
                section: "meta",
                field: "[meta]",
            });
        }

        let meta = std::mem::take(&mut self.meta).build()?;
        Ok(Bandplan {
            meta,
            bands: std::mem::take(&mut self.bands),
            utilities: std::mem::take(&mut self.utilities),
            repeaters: std::mem::take(&mut self.repeaters),
        })
    }

    fn assign(&mut self, line: usize, key: &str, val: &str) -> Result<(), BandplanError> {
        match self.section {
            Section::None => Err(BandplanError::Syntax {
                line,
                message: format!("key `{key}` appears outside any section"),
            }),
            Section::Meta => {
                match key {
                    "id" => self.meta.id = Some(parse_string(val, line, key)?),
                    "name" => self.meta.name = Some(parse_string(val, line, key)?),
                    "region" => {
                        self.meta.region = Some(parse_narrow_u::<u8>(val, line, key, "u8")?);
                    }
                    "country" => self.meta.country = Some(parse_string(val, line, key)?),
                    "dxcc" => self.meta.dxcc = Some(parse_narrow_u::<u32>(val, line, key, "u32")?),
                    "cq_zone" => {
                        self.meta.cq_zone = Some(parse_narrow_u::<u8>(val, line, key, "u8")?);
                    }
                    "itu_zone" => {
                        self.meta.itu_zone = Some(parse_narrow_u::<u8>(val, line, key, "u8")?);
                    }
                    "regulatory_authority" => {
                        self.meta.regulatory_authority = Some(parse_string(val, line, key)?);
                    }
                    "updated" => self.meta.updated = Some(parse_string(val, line, key)?),
                    "sources" => self.meta.sources = parse_string_array(val, line, key)?,
                    _ => {}
                }
                Ok(())
            }
            Section::Band => {
                let b = self.cur_band.as_mut().expect("active band builder");
                match key {
                    "name" => b.name = Some(parse_string(val, line, key)?),
                    "service" => b.service = Some(parse_string(val, line, key)?),
                    "start_hz" => b.start_hz = Some(parse_u64(val, line, key)?),
                    "end_hz" => b.end_hz = Some(parse_u64(val, line, key)?),
                    "notes" => b.notes = Some(parse_string(val, line, key)?),
                    "segments" => {
                        let band_name = b.name.as_deref().unwrap_or("unnamed");
                        b.segments = parse_segments_array(val, line, band_name)?;
                    }
                    _ => {}
                }
                Ok(())
            }
            Section::Utility => {
                let u = self.cur_utility.as_mut().expect("active utility builder");
                match key {
                    "name" => u.name = Some(parse_string(val, line, key)?),
                    "start_hz" => u.start_hz = Some(parse_u64(val, line, key)?),
                    "end_hz" => u.end_hz = Some(parse_u64(val, line, key)?),
                    "mode" => u.mode = Some(parse_string(val, line, key)?),
                    "channel_step_hz" => {
                        u.channel_step_hz = Some(parse_narrow_u::<u32>(val, line, key, "u32")?);
                    }
                    "notes" => u.notes = Some(parse_string(val, line, key)?),
                    _ => {}
                }
                Ok(())
            }
            Section::Repeater => {
                let r = self.cur_repeater.as_mut().expect("active repeater builder");
                match key {
                    "callsign" => r.callsign = Some(parse_string(val, line, key)?),
                    "channel" => r.channel = Some(parse_string(val, line, key)?),
                    "band" => r.band = Some(parse_string(val, line, key)?),
                    "rx_hz" => r.rx_hz = Some(parse_u64(val, line, key)?),
                    "tx_hz" => r.tx_hz = Some(parse_u64(val, line, key)?),
                    "offset_hz" => r.offset_hz = Some(parse_i64(val, line, key)?),
                    "mode" => r.mode = Some(parse_string(val, line, key)?),
                    "location" => r.location = Some(parse_string(val, line, key)?),
                    "verified" => r.verified = parse_bool(val, line, key)?,
                    "source" => r.source = Some(parse_string(val, line, key)?),
                    _ => {}
                }
                Ok(())
            }
        }
    }
}

fn strip_comment(line: &str, line_no: usize) -> Result<&str, BandplanError> {
    let bytes = line.as_bytes();
    let mut in_str = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
        } else if b == b'"' {
            in_str = true;
        } else if b == b'#' {
            return Ok(&line[..i]);
        }
    }
    if in_str {
        return Err(BandplanError::Syntax {
            line: line_no,
            message: "unclosed string literal".to_string(),
        });
    }
    Ok(line)
}

fn array_is_balanced(buf: &str, line_no: usize) -> Result<bool, BandplanError> {
    let mut depth = 0_i32;
    let mut in_str = false;
    let mut escaped = false;
    for b in buf.bytes() {
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
        } else {
            match b {
                b'"' => in_str = true,
                b'[' => depth += 1,
                b']' => {
                    depth -= 1;
                    if depth < 0 {
                        return Err(BandplanError::Syntax {
                            line: line_no,
                            message: "unexpected `]`".to_string(),
                        });
                    }
                }
                _ => {}
            }
        }
    }
    Ok(depth == 0 && !in_str)
}

fn parse_string(val: &str, line: usize, field: &str) -> Result<String, BandplanError> {
    let s = val.trim();
    if s.len() < 2 || !s.starts_with('"') || !s.ends_with('"') {
        return Err(BandplanError::InvalidValue {
            line,
            field: field.to_string(),
            message: format!("expected quoted string, got `{s}`"),
        });
    }
    let inner = &s[1..s.len() - 1];
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some(other) => {
                    return Err(BandplanError::InvalidValue {
                        line,
                        field: field.to_string(),
                        message: format!("unsupported escape sequence `\\{other}`"),
                    });
                }
                None => {
                    return Err(BandplanError::InvalidValue {
                        line,
                        field: field.to_string(),
                        message: "trailing backslash in string".to_string(),
                    });
                }
            }
        } else if ch == '"' {
            return Err(BandplanError::InvalidValue {
                line,
                field: field.to_string(),
                message: "unexpected unescaped `\"` inside string literal".to_string(),
            });
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

fn has_invalid_underscores(s: &str) -> bool {
    s.starts_with('_')
        || s.ends_with('_')
        || s.contains("__")
        || s.contains("-_")
        || s.contains("+_")
}

fn parse_u64(val: &str, line: usize, field: &str) -> Result<u64, BandplanError> {
    let raw = val.trim();
    if has_invalid_underscores(raw) {
        return Err(BandplanError::InvalidValue {
            line,
            field: field.to_string(),
            message: format!("invalid underscore placement in `{raw}`"),
        });
    }
    let cleaned: String = raw.chars().filter(|&c| c != '_').collect();
    cleaned
        .parse::<u64>()
        .map_err(|_| BandplanError::InvalidValue {
            line,
            field: field.to_string(),
            message: format!("expected unsigned integer, got `{raw}`"),
        })
}

fn parse_narrow_u<T>(
    val: &str,
    line: usize,
    field: &str,
    type_name: &str,
) -> Result<T, BandplanError>
where
    T: TryFrom<u64>,
{
    let n = parse_u64(val, line, field)?;
    T::try_from(n).map_err(|_| BandplanError::InvalidValue {
        line,
        field: field.to_string(),
        message: format!("value {n} overflows `{type_name}`"),
    })
}

fn parse_i64(val: &str, line: usize, field: &str) -> Result<i64, BandplanError> {
    let raw = val.trim();
    if has_invalid_underscores(raw) {
        return Err(BandplanError::InvalidValue {
            line,
            field: field.to_string(),
            message: format!("invalid underscore placement in `{raw}`"),
        });
    }
    let cleaned: String = raw.chars().filter(|&c| c != '_').collect();
    cleaned
        .parse::<i64>()
        .map_err(|_| BandplanError::InvalidValue {
            line,
            field: field.to_string(),
            message: format!("expected signed integer, got `{raw}`"),
        })
}

fn parse_bool(val: &str, line: usize, field: &str) -> Result<bool, BandplanError> {
    match val.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(BandplanError::InvalidValue {
            line,
            field: field.to_string(),
            message: format!("expected `true` or `false`, got `{other}`"),
        }),
    }
}

fn split_top_level(input: &str, delim: char, line: usize) -> Result<Vec<&str>, BandplanError> {
    let mut parts = Vec::new();
    let mut start = 0_usize;
    let mut in_str = false;
    let mut escaped = false;
    let mut brace_depth = 0_i32;

    for (i, ch) in input.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => brace_depth += 1,
            '}' => {
                brace_depth -= 1;
                if brace_depth < 0 {
                    return Err(BandplanError::Syntax {
                        line,
                        message: "unexpected `}` in inline table".to_string(),
                    });
                }
            }
            c if c == delim && brace_depth == 0 => {
                parts.push(&input[start..i]);
                start = i + ch.len_utf8();
            }
            _ => {}
        }
    }
    if brace_depth != 0 {
        return Err(BandplanError::Syntax {
            line,
            message: "unclosed `{` in inline table".to_string(),
        });
    }
    if in_str {
        return Err(BandplanError::Syntax {
            line,
            message: "unclosed string literal".to_string(),
        });
    }
    parts.push(&input[start..]);
    Ok(parts)
}

fn parse_string_array(val: &str, line: usize, field: &str) -> Result<Vec<String>, BandplanError> {
    let s = val.trim();
    if !s.starts_with('[') || !s.ends_with(']') {
        return Err(BandplanError::InvalidValue {
            line,
            field: field.to_string(),
            message: "expected string array `[...]`".to_string(),
        });
    }
    let inner = s[1..s.len() - 1].trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for item in split_top_level(inner, ',', line)? {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        out.push(parse_string(trimmed, line, field)?);
    }
    Ok(out)
}

fn parse_segments_array(
    val: &str,
    line: usize,
    band_name: &str,
) -> Result<Vec<BandSegment>, BandplanError> {
    let s = val.trim();
    if !s.starts_with('[') || !s.ends_with(']') {
        return Err(BandplanError::InvalidValue {
            line,
            field: "segments".to_string(),
            message: "expected array of inline tables `[ { ... } ]`".to_string(),
        });
    }
    let inner = s[1..s.len() - 1].trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }

    let mut segments = Vec::new();
    for item in split_top_level(inner, ',', line)? {
        let t = item.trim();
        if t.is_empty() {
            continue;
        }
        if !t.starts_with('{') || !t.ends_with('}') {
            return Err(BandplanError::Syntax {
                line,
                message: format!("expected inline table `{{ ... }}` in segments, got `{t}`"),
            });
        }
        let body = t[1..t.len() - 1].trim();
        let mut start_hz: Option<u64> = None;
        let mut end_hz: Option<u64> = None;
        let mut mode: Option<String> = None;
        let mut label: Option<String> = None;
        let mut max_bw_hz: Option<u32> = None;

        for kv in split_top_level(body, ',', line)? {
            let entry = kv.trim();
            if entry.is_empty() {
                continue;
            }
            let Some((k, v)) = entry.split_once('=') else {
                return Err(BandplanError::Syntax {
                    line,
                    message: format!("expected `key = value` in segment table, got `{entry}`"),
                });
            };
            let key = k.trim();
            let val = v.trim();
            match key {
                "start_hz" => start_hz = Some(parse_u64(val, line, "segments.start_hz")?),
                "end_hz" => end_hz = Some(parse_u64(val, line, "segments.end_hz")?),
                "mode" => mode = Some(parse_string(val, line, "segments.mode")?),
                "label" => label = Some(parse_string(val, line, "segments.label")?),
                "max_bw_hz" => {
                    max_bw_hz = Some(parse_narrow_u::<u32>(
                        val,
                        line,
                        "segments.max_bw_hz",
                        "u32",
                    )?);
                }
                _ => {}
            }
        }

        let start_hz = start_hz.ok_or(BandplanError::MissingField {
            section: "bands.segments",
            field: "start_hz",
        })?;
        let end_hz = end_hz.ok_or(BandplanError::MissingField {
            section: "bands.segments",
            field: "end_hz",
        })?;
        let mode = mode.ok_or(BandplanError::MissingField {
            section: "bands.segments",
            field: "mode",
        })?;
        if start_hz > end_hz {
            return Err(BandplanError::InvertedRange {
                context: format!("segment in band `{band_name}`"),
                start_hz,
                end_hz,
            });
        }
        segments.push(BandSegment {
            start_hz,
            end_hz,
            mode,
            label,
            max_bw_hz,
        });
    }
    Ok(segments)
}

#[cfg(test)]
mod tests {
    use cq_hw::TxSafetyInterlock;

    use super::*;

    #[test]
    fn all_four_embedded_bandplans_parse_and_match_key_allocations() {
        let all = Bandplan::all_embedded();
        assert_eq!(all.len(), 4);
        assert_eq!(all[0].meta.id, "itu-r1-es");
        assert_eq!(all[1].meta.id, "itu-r1-eu");
        assert_eq!(all[2].meta.id, "itu-r2-us");
        assert_eq!(all[3].meta.id, "itu-r3-jp");

        let es = Bandplan::for_region(ItuRegion::ItuR1Es);
        let es_40m = es.bands.iter().find(|b| b.name == "40m").expect("ES 40m");
        assert_eq!((es_40m.start_hz, es_40m.end_hz), (7_000_000, 7_200_000));
        let es_2m = es.bands.iter().find(|b| b.name == "2m").expect("ES 2m");
        assert_eq!((es_2m.start_hz, es_2m.end_hz), (144_000_000, 146_000_000));

        // Key repeater, APRS, weather sat, and ADS-B lookups in Spain.
        let r7 = es.lookup(145_775_000);
        assert_eq!(r7.band.as_ref().map(|b| b.name.as_str()), Some("2m"));
        assert_eq!(
            r7.nearby_repeaters
                .first()
                .map(|m| m.repeater.callsign.as_str()),
            Some("ED5YAQ")
        );
        assert_eq!(
            r7.nearby_repeaters
                .first()
                .and_then(|m| m.repeater.channel.as_deref()),
            Some("R7")
        );
        assert!(r7.nearby_repeaters[0].repeater.verified);
        assert_eq!(
            es.label_for_frequency(145_775_000).as_deref(),
            Some("R7 ED5YAQ (FM)")
        );

        let aprs = es.lookup(144_800_000);
        assert!(aprs
            .segment
            .as_ref()
            .and_then(|s| s.label.as_deref())
            .is_some_and(|l| l.contains("APRS")));

        let wx = es.lookup(137_900_000);
        assert!(wx.band.is_none());
        assert_eq!(wx.utilities.len(), 1);
        assert!(wx.utilities[0].name.contains("NOAA") || wx.utilities[0].name.contains("Meteor"));

        let adsb = es.lookup(1_090_000_000);
        assert_eq!(adsb.utilities.len(), 1);
        assert_eq!(adsb.utilities[0].mode, "ADSB");
        assert_eq!(
            es.label_for_frequency(1_090_000_000).as_deref(),
            Some("ADS-B 1090ES (ADSB)")
        );

        // US Region 2 wider 40m and 2m allocations.
        let us = Bandplan::for_region(ItuRegion::ItuR2Us);
        let us_40m = us.bands.iter().find(|b| b.name == "40m").expect("US 40m");
        assert_eq!((us_40m.start_hz, us_40m.end_hz), (7_000_000, 7_300_000));
        let us_2m = us.bands.iter().find(|b| b.name == "2m").expect("US 2m");
        assert_eq!((us_2m.start_hz, us_2m.end_hz), (144_000_000, 148_000_000));
    }

    #[test]
    fn cross_checks_bandplan_against_tx_safety_interlock() {
        let es_plan = Bandplan::for_region(ItuRegion::ItuR1Es);
        let es_guard = TxSafetyInterlock::new(ItuRegion::ItuR1Es);
        assert!(!es_plan.is_amateur_freq(7_250_000));
        assert!(es_guard.validate_tx_frequency(7_250_000).is_err());
        assert!(!es_plan.is_amateur_freq(147_000_000));
        assert!(es_guard.validate_tx_frequency(147_000_000).is_err());
        assert!(es_plan.is_amateur_freq(7_074_000));
        assert!(es_guard.validate_tx_frequency(7_074_000).is_ok());
        assert!(es_plan.is_amateur_freq(145_775_000));
        assert!(es_guard.validate_tx_frequency(145_775_000).is_ok());

        let us_plan = Bandplan::for_region(ItuRegion::ItuR2Us);
        let us_guard = TxSafetyInterlock::new(ItuRegion::ItuR2Us);
        assert!(us_plan.is_amateur_freq(7_250_000));
        assert!(us_guard.validate_tx_frequency(7_250_000).is_ok());
        assert!(us_plan.is_amateur_freq(147_000_000));
        assert!(us_guard.validate_tx_frequency(147_000_000).is_ok());

        // Japan Region 3 shares 7.200 MHz / 146.000 MHz upper edges with Region 1.
        let jp_plan = Bandplan::for_region(ItuRegion::ItuR3Jp);
        let jp_guard = TxSafetyInterlock::new(ItuRegion::ItuR3Jp);
        assert!(!jp_plan.is_amateur_freq(7_250_000));
        assert!(jp_guard.validate_tx_frequency(7_250_000).is_err());
        assert!(!jp_plan.is_amateur_freq(147_000_000));
        assert!(jp_guard.validate_tx_frequency(147_000_000).is_err());
    }

    #[test]
    fn bands_in_range_and_out_of_band_lookups() {
        let es = Bandplan::for_region(ItuRegion::ItuR1Es);
        let vhf = es.bands_in_range(50_000_000, 146_000_000);
        let names: Vec<&str> = vhf.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, vec!["6m", "2m"]);
        assert_eq!(es.bands_in_range(200_000_000, 100_000_000).len(), 0);

        let empty = es.lookup(999_000_000);
        assert!(empty.is_empty());
        assert!(es.label_for_frequency(999_000_000).is_none());

        // Repeater tolerance check: +10 kHz matches ED5YAQ; +20 kHz does not.
        assert_eq!(es.lookup(145_785_000).nearby_repeaters.len(), 1);
        assert_eq!(es.lookup(145_785_000).nearby_repeaters[0].delta_hz, 10_000);
        assert_eq!(es.lookup(145_795_000).nearby_repeaters.len(), 0);
    }

    #[test]
    fn malformed_toml_and_inverted_ranges_return_errors() {
        assert!(matches!(
            Bandplan::parse_toml(""),
            Err(BandplanError::MissingField {
                section: "meta",
                field: "[meta]"
            })
        ));

        let inverted_band = r#"
[meta]
id = "bad"
name = "Bad"
region = 1

[[bands]]
name = "40m"
service = "amateur"
start_hz = 7_200_000
end_hz = 7_000_000
"#;
        assert!(matches!(
            Bandplan::parse_toml(inverted_band),
            Err(BandplanError::InvertedRange { .. })
        ));

        let bad_region = r#"
[meta]
id = "bad-region"
name = "Bad Region"
region = 9
"#;
        assert!(matches!(
            Bandplan::parse_toml(bad_region),
            Err(BandplanError::InvalidRegion { region: 9 })
        ));

        let unclosed_array = r#"
[meta]
id = "unclosed"
name = "Unclosed"
region = 1
sources = [ "a", "b"
"#;
        assert!(matches!(
            Bandplan::parse_toml(unclosed_array),
            Err(BandplanError::Syntax { .. })
        ));
    }

    #[test]
    fn boundary_frequencies_tolerances_and_label_fallbacks() {
        let doc = r#"
[meta]
id = "edge-test"
name = "Edge Test #1"
region = 1
sources = ["https://example.test/#anchor"]

[[bands]]
name = "2m"
service = "amateur"
start_hz = 144_000_000
end_hz = 146_000_000
segments = [
  { start_hz = 144_000_000, end_hz = 144_150_000, mode = "CW", max_bw_hz = 500 },
  { start_hz = 144_800_000, end_hz = 144_800_000, mode = "PKT", label = "APRS" },
]

[[utility]]
name = "Weather"
start_hz = 137_100_000
end_hz = 137_900_000
mode = "APT"

[[repeaters]]
callsign = "EA2B"
rx_hz = 145_710_000
tx_hz = 145_110_000
offset_hz = -600_000
mode = "FM"

[[repeaters]]
callsign = "EA1A"
rx_hz = 145_690_000
tx_hz = 145_090_000
offset_hz = -600_000
mode = "FM"
"#;
        let plan = Bandplan::parse_toml(doc).expect("parse edge plan");
        assert_eq!(plan.meta.name, "Edge Test #1");
        assert_eq!(plan.meta.sources, vec!["https://example.test/#anchor"]);

        // Exact band edges and ±1 Hz outside.
        assert!(plan.lookup(144_000_000).band.is_some());
        assert!(plan.lookup(146_000_000).band.is_some());
        assert!(plan.lookup(143_999_999).band.is_none());
        assert!(plan.lookup(146_000_001).band.is_none());

        // Extreme u64 boundaries must never overflow.
        assert!(plan.lookup(0).is_empty());
        assert!(plan.lookup(u64::MAX).is_empty());
        assert_eq!(plan.bands_in_range(0, u64::MAX).len(), 1);
        assert_eq!(plan.bands_in_range(144_000_000, 144_000_000).len(), 1);
        assert_eq!(plan.bands_in_range(146_000_000, 146_000_000).len(), 1);
        assert_eq!(plan.bands_in_range(146_000_001, 147_000_000).len(), 0);
        assert_eq!(plan.bands_in_range(146_000_000, 144_000_000).len(), 0);

        // Exact tolerance boundary, zero tolerance, and equidistant callsign tie-break.
        let eq_matches = plan
            .lookup_with_tolerance(145_700_000, 10_000)
            .nearby_repeaters;
        assert_eq!(eq_matches.len(), 2);
        assert_eq!(eq_matches[0].repeater.callsign, "EA1A");
        assert_eq!(eq_matches[0].delta_hz, 10_000);
        assert_eq!(eq_matches[1].repeater.callsign, "EA2B");
        assert_eq!(eq_matches[1].delta_hz, -10_000);
        assert_eq!(
            plan.lookup_with_tolerance(145_700_000, 9_999)
                .nearby_repeaters
                .len(),
            0
        );
        assert_eq!(
            plan.lookup_with_tolerance(145_690_000, 0)
                .nearby_repeaters
                .len(),
            1
        );

        // Label fallbacks across repeater (no channel), segment (no label), segment (label),
        // band without segment, utility only, and out-of-band.
        assert_eq!(
            plan.label_for_frequency(145_690_000).as_deref(),
            Some("RPT EA1A (FM)")
        );
        assert_eq!(
            plan.label_for_frequency(144_050_000).as_deref(),
            Some("2m — CW")
        );
        assert_eq!(
            plan.label_for_frequency(144_800_000).as_deref(),
            Some("2m — APRS")
        );
        assert_eq!(plan.label_for_frequency(145_500_000).as_deref(), Some("2m"));
        assert_eq!(
            plan.label_for_frequency(137_500_000).as_deref(),
            Some("Weather (APT)")
        );
        assert_eq!(plan.label_for_frequency(500_000_000), None);
    }

    #[test]
    fn parser_rejects_overflow_inverted_subranges_and_malformed_lines() {
        // Region 0, 4, and 257 (must NOT truncate 257 -> 1 as u8!).
        for region_str in ["0", "4", "257"] {
            let doc = format!("[meta]\nid = \"r\"\nname = \"R\"\nregion = {region_str}\n");
            let err = Bandplan::parse_toml(&doc);
            assert!(
                matches!(
                    err,
                    Err(BandplanError::InvalidRegion { .. } | BandplanError::InvalidValue { .. })
                ),
                "expected error for region = {region_str}, got {err:?}"
            );
        }

        // Narrow integer overflows.
        let zone_overflow = "[meta]\nid = \"r\"\nname = \"R\"\nregion = 1\ncq_zone = 300\n";
        assert!(matches!(
            Bandplan::parse_toml(zone_overflow),
            Err(BandplanError::InvalidValue { field, .. }) if field == "cq_zone"
        ));
        let bw_overflow = r#"
[meta]
id = "r"
name = "R"
region = 1

[[bands]]
name = "2m"
service = "amateur"
start_hz = 144_000_000
end_hz = 146_000_000
segments = [{ start_hz = 144_000_000, end_hz = 144_100_000, mode = "CW", max_bw_hz = 5_000_000_000 }]
"#;
        assert!(matches!(
            Bandplan::parse_toml(bw_overflow),
            Err(BandplanError::InvalidValue { field, .. }) if field == "segments.max_bw_hz"
        ));

        // Inverted utility and segment ranges.
        let inverted_util = r#"
[meta]
id = "u"
name = "U"
region = 1

[[utility]]
name = "Bad"
start_hz = 138_000_000
end_hz = 137_000_000
mode = "APT"
"#;
        assert!(matches!(
            Bandplan::parse_toml(inverted_util),
            Err(BandplanError::InvertedRange { .. })
        ));
        let inverted_seg = r#"
[meta]
id = "s"
name = "S"
region = 1

[[bands]]
name = "2m"
service = "amateur"
start_hz = 144_000_000
end_hz = 146_000_000
segments = [{ start_hz = 145_000_000, end_hz = 144_000_000, mode = "FM" }]
"#;
        assert!(matches!(
            Bandplan::parse_toml(inverted_seg),
            Err(BandplanError::InvertedRange { .. })
        ));

        // Malformed lines, missing commas / unescaped quotes, bad underscores, unknown sections.
        let cases = [
            "id = \"orphan\"\n",
            "[meta]\nno_equals_sign\n",
            "[meta]\nbad key = \"v\"\n",
            "[unknown]\nid = \"x\"\n",
            "[[unknown]]\nid = \"x\"\n",
            "[meta]\nid = \"x\"\nname = \"a\" \"b\"\nregion = 1\n",
            "[meta]\nid = \"x\"\nname = \"a\"\nregion = 1\nsources = [\"a\" \"b\"]\n",
            "[meta]\nid = \"x\"\nname = \"a\\z\"\nregion = 1\n",
            "[meta]\nid = \"x\"\nname = \"a\\\"\nregion = 1\n",
            "[meta]\nid = \"x\"\nname = \"a\"\nregion = 1\ndxcc = 1__0\n",
            "[meta]\nid = \"x\"\nname = \"a\"\nregion = 1\ndxcc = _10\n",
            "[meta]\nid = \"x\"\nname = \"a\"\nregion = 1\n\n[[repeaters]]\ncallsign = \"EA1\"\nrx_hz = 145_000_000\ntx_hz = 145_000_000\noffset_hz = -_600\nmode = \"FM\"\n",
            "[meta]\nid = \"x\"\nname = \"a\"\nregion = 1\n\n[[bands]]\nname = \"2m\"\nservice = \"amateur\"\nstart_hz = 144_000_000\nend_hz = 146_000_000\nsegments = [{ start_hz = 144_000_000, end_hz = 144_100_000, mode = \"CW\" ]\n",
        ];
        for (i, doc) in cases.iter().enumerate() {
            assert!(
                Bandplan::parse_toml(doc).is_err(),
                "case {i} should fail to parse:\n{doc}"
            );
        }

        // Missing file path returns Io error.
        let missing = Path::new("/nonexistent-cq-engine-bandplan-path.toml");
        assert!(matches!(
            Bandplan::from_file(missing),
            Err(BandplanError::Io { .. })
        ));
    }
}
