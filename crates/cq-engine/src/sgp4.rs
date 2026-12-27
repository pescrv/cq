//! TLE parsing and disk cache, SGP4 propagation (the `sgp4` crate), pass prediction,
//! and Doppler schedules.
//!
//! Positions come out of SGP4 in the TEME frame and are rotated to Earth-fixed coordinates by
//! GMST alone: polar motion and UT1-UTC (tens of metres, under a second) are ignored. Elevations
//! are geometric, without atmospheric refraction.

use std::f64::consts::{PI, TAU};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum accepted cached TLE JSON file size (64 KiB) to guard against
/// corrupted or unexpectedly huge files during cache loads.
const MAX_TLE_CACHE_BYTES: usize = 64 * 1024;
static TLE_CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Speed of light in km/s.
const SPEED_OF_LIGHT_KM_S: f64 = 299_792.458;
/// Earth equatorial radius in km (WGS-84).
const EARTH_RADIUS_KM: f64 = 6_378.137;
/// Earth flattening factor (WGS-84).
const EARTH_FLATTENING: f64 = 1.0 / 298.257_223_563;
/// Seconds per solar day.
const SECS_PER_DAY: f64 = 86_400.0;
/// Unix epoch in Julian Date.
const UNIX_EPOCH_JD: f64 = 2_440_587.5;
/// Earth sidereal rotation rate (rad/s).
const EARTH_OMEGA_RAD_S: f64 = 7.292_115_146_7e-5;
/// Passes shorter than this can be missed by [`predict_passes`] whatever step is asked for.
const MAX_PASS_STEP_S: f64 = 60.0;
/// Longest window [`predict_passes`] searches, as a number of steps.
const MAX_PASS_STEPS: f64 = 2_000_000.0;

/// Errors returned by TLE parsing, caching, and pass prediction.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum OrbitError {
    #[error("invalid TLE line length (expected >= 69 chars): line {line}")]
    InvalidLineLength { line: u8 },
    #[error("invalid TLE line number prefix on line {line}")]
    InvalidLinePrefix { line: u8 },
    #[error("invalid TLE checksum on line {line}: expected {expected}, got {actual}")]
    BadChecksum { line: u8, expected: u8, actual: u8 },
    #[error("failed to parse TLE field `{field}`: {value}")]
    ParseField { field: &'static str, value: String },
    #[error("TLE cache I/O error: {0}")]
    CacheIo(String),
    #[error("TLE not found in cache for NORAD ID {0}")]
    NotCached(u32),
    #[error("invalid prediction time window")]
    InvalidWindow,
    #[error("SGP4 cannot propagate these elements: {0}")]
    Propagation(String),
}

/// Parsed Two-Line Element (TLE) orbital parameter set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tle {
    pub name: String,
    pub norad_id: u32,
    pub line1: String,
    pub line2: String,
    pub epoch_unix_s: f64,
    pub bstar: f64,
    pub inclination_deg: f64,
    pub raan_deg: f64,
    pub eccentricity: f64,
    pub arg_perigee_deg: f64,
    pub mean_anomaly_deg: f64,
    pub mean_motion_rev_day: f64,
}

impl Tle {
    /// Parse a 2-line or 3-line (with satellite name) TLE block.
    pub fn parse(text: &str) -> Result<Self, OrbitError> {
        let raw_lines: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();

        let (name, line1, line2) = match raw_lines.as_slice() {
            [l1, l2] => ("UNKNOWN".to_string(), *l1, *l2),
            [n, l1, l2] => ((*n).to_string(), *l1, *l2),
            _ => {
                return Err(OrbitError::ParseField {
                    field: "tle_lines",
                    value: format!("expected 2 or 3 non-empty lines, got {}", raw_lines.len()),
                });
            }
        };

        validate_tle_line(1, line1)?;
        validate_tle_line(2, line2)?;

        let norad_id = parse_u32_field("norad_id", line1.get(2..7).unwrap_or("").trim())?;
        let epoch_year_2d = parse_u32_field("epoch_year", line1.get(18..20).unwrap_or("").trim())?;
        let epoch_year = if epoch_year_2d >= 57 {
            1900 + epoch_year_2d
        } else {
            2000 + epoch_year_2d
        };
        let epoch_day = parse_f64_field("epoch_day", line1.get(20..32).unwrap_or("").trim())?;
        let epoch_unix_s = year_and_doy_to_unix_s(epoch_year as i32, epoch_day);

        let bstar = parse_tle_exponent(line1.get(53..61).unwrap_or(" 00000-0"))?;

        let inclination_deg =
            parse_f64_field("inclination", line2.get(8..16).unwrap_or("").trim())?;
        let raan_deg = parse_f64_field("raan", line2.get(17..25).unwrap_or("").trim())?;
        let ecc_digits = line2.get(26..33).unwrap_or("").trim();
        let eccentricity = parse_f64_field("eccentricity", &format!("0.{ecc_digits}"))?;
        let arg_perigee_deg =
            parse_f64_field("arg_perigee", line2.get(34..42).unwrap_or("").trim())?;
        let mean_anomaly_deg =
            parse_f64_field("mean_anomaly", line2.get(43..51).unwrap_or("").trim())?;
        let mean_motion_rev_day =
            parse_f64_field("mean_motion", line2.get(52..63).unwrap_or("").trim())?;
        if mean_motion_rev_day <= 0.0 {
            return Err(OrbitError::ParseField {
                field: "mean_motion",
                value: mean_motion_rev_day.to_string(),
            });
        }
        if !(0.0..1.0).contains(&eccentricity) {
            return Err(OrbitError::ParseField {
                field: "eccentricity",
                value: eccentricity.to_string(),
            });
        }

        Ok(Self {
            name,
            norad_id,
            line1: line1.to_string(),
            line2: line2.to_string(),
            epoch_unix_s,
            bstar,
            inclination_deg,
            raan_deg,
            eccentricity,
            arg_perigee_deg,
            mean_anomaly_deg,
            mean_motion_rev_day,
        })
    }

    /// Prepare the SGP4 model. Do this once when propagating many instants.
    pub fn propagator(&self) -> Result<Propagator, OrbitError> {
        let fail = |e: &dyn std::fmt::Display| OrbitError::Propagation(e.to_string());
        let elements = ::sgp4::Elements::from_tle(
            Some(self.name.clone()),
            self.line1.as_bytes(),
            self.line2.as_bytes(),
        )
        .map_err(|e| fail(&e))?;
        // WGS-72 and the AFSPC expressions are what published TLEs are fitted with.
        let constants = ::sgp4::Constants::from_elements_afspc_compatibility_mode(&elements)
            .map_err(|e| fail(&e))?;
        Ok(Propagator {
            constants,
            epoch_unix_s: self.epoch_unix_s,
        })
    }

    /// Compute satellite topocentric look angles and range-rate at `unix_s`.
    pub fn propagate(
        &self,
        observer: ObserverLocation,
        unix_s: f64,
    ) -> Result<SatLookAngles, OrbitError> {
        self.propagator()?.look(observer, unix_s)
    }
}

/// An SGP4 model initialised from one TLE.
pub struct Propagator {
    constants: ::sgp4::Constants,
    epoch_unix_s: f64,
}

impl Propagator {
    /// Earth-fixed position (km) and velocity (km/s), the latter relative to the turning Earth.
    pub fn state_ecef(&self, unix_s: f64) -> Result<([f64; 3], [f64; 3]), OrbitError> {
        self.ecef(unix_s)
    }

    fn ecef(&self, unix_s: f64) -> Result<([f64; 3], [f64; 3]), OrbitError> {
        let minutes = (unix_s - self.epoch_unix_s) / 60.0;
        let teme = self
            .constants
            .propagate_afspc_compatibility_mode(::sgp4::MinutesSinceEpoch(minutes))
            .map_err(|e| OrbitError::Propagation(e.to_string()))?;
        let (r, v) = (teme.position, teme.velocity);
        let (sin_g, cos_g) = gmst_rad(unix_s).sin_cos();
        let r_ecef = [
            cos_g * r[0] + sin_g * r[1],
            -sin_g * r[0] + cos_g * r[1],
            r[2],
        ];
        let v_ecef = [
            cos_g * v[0] + sin_g * v[1] + EARTH_OMEGA_RAD_S * r_ecef[1],
            -sin_g * v[0] + cos_g * v[1] - EARTH_OMEGA_RAD_S * r_ecef[0],
            v[2],
        ];
        Ok((r_ecef, v_ecef))
    }

    /// Topocentric look angles and range-rate from `observer` at `unix_s`.
    pub fn look(
        &self,
        observer: ObserverLocation,
        unix_s: f64,
    ) -> Result<SatLookAngles, OrbitError> {
        let (r_ecef, v_ecef) = self.ecef(unix_s)?;
        let obs_ecef = observer.to_ecef_km();
        let diff = [
            r_ecef[0] - obs_ecef[0],
            r_ecef[1] - obs_ecef[1],
            r_ecef[2] - obs_ecef[2],
        ];

        let range_km = (diff[0] * diff[0] + diff[1] * diff[1] + diff[2] * diff[2]).sqrt();
        let range_rate_km_s = if range_km > 1.0e-9 {
            (diff[0] * v_ecef[0] + diff[1] * v_ecef[1] + diff[2] * v_ecef[2]) / range_km
        } else {
            0.0
        };

        let (sin_lat, cos_lat) = observer.lat_deg.to_radians().sin_cos();
        let (sin_lon, cos_lon) = observer.lon_deg.to_radians().sin_cos();

        // Topocentric SEZ (South-East-Zenith) frame.
        let south = sin_lat * cos_lon * diff[0] + sin_lat * sin_lon * diff[1] - cos_lat * diff[2];
        let east = -sin_lon * diff[0] + cos_lon * diff[1];
        let zenith = cos_lat * cos_lon * diff[0] + cos_lat * sin_lon * diff[1] + sin_lat * diff[2];

        let el_rad = (zenith / range_km.max(1.0e-9)).clamp(-1.0, 1.0).asin();
        let mut az_rad = east.atan2(-south);
        if az_rad < 0.0 {
            az_rad += TAU;
        }

        Ok(SatLookAngles {
            unix_s,
            azimuth_deg: az_rad.to_degrees(),
            elevation_deg: el_rad.to_degrees(),
            range_km,
            range_rate_km_s,
        })
    }

    /// The point on the WGS-84 ellipsoid below the satellite, and its height.
    pub fn subpoint(&self, unix_s: f64) -> Result<SubPoint, OrbitError> {
        let (at, _) = self.ecef(unix_s)?;
        let e2 = EARTH_FLATTENING * (2.0 - EARTH_FLATTENING);
        let z = at[2];
        let p = at[0].hypot(at[1]);
        let mut lat = z.atan2(p * (1.0 - e2));
        let mut n = EARTH_RADIUS_KM;
        for _ in 0..6 {
            n = EARTH_RADIUS_KM / (1.0 - e2 * lat.sin() * lat.sin()).sqrt();
            lat = (z + e2 * n * lat.sin()).atan2(p);
        }
        // Valid at any latitude, unlike `p / cos(lat) - n`.
        let alt_km = p * lat.cos() + z * lat.sin() - EARTH_RADIUS_KM * EARTH_RADIUS_KM / n;
        Ok(SubPoint {
            lat_deg: lat.to_degrees(),
            lon_deg: at[1].atan2(at[0]).to_degrees(),
            alt_km,
        })
    }
}

/// Where a satellite is over the Earth.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SubPoint {
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub alt_km: f64,
}

/// Ground-station observer coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ObserverLocation {
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub alt_m: f64,
}

impl ObserverLocation {
    fn to_ecef_km(self) -> [f64; 3] {
        let lat = self.lat_deg.to_radians();
        let lon = self.lon_deg.to_radians();
        let (sin_lat, cos_lat) = lat.sin_cos();
        let (sin_lon, cos_lon) = lon.sin_cos();
        let e2 = 2.0 * EARTH_FLATTENING - EARTH_FLATTENING * EARTH_FLATTENING;
        let n = EARTH_RADIUS_KM / (1.0 - e2 * sin_lat * sin_lat).sqrt();
        let alt_km = self.alt_m * 1.0e-3;
        [
            (n + alt_km) * cos_lat * cos_lon,
            (n + alt_km) * cos_lat * sin_lon,
            (n * (1.0 - e2) + alt_km) * sin_lat,
        ]
    }
}

/// Topocentric satellite look angles and radial velocity at an instant.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SatLookAngles {
    pub unix_s: f64,
    pub azimuth_deg: f64,
    pub elevation_deg: f64,
    pub range_km: f64,
    pub range_rate_km_s: f64,
}

impl SatLookAngles {
    /// Compute the Doppler-shifted received frequency in Hz with sub-Hz precision.
    pub fn doppler_freq_hz(self, nominal_freq_hz: f64) -> f64 {
        nominal_freq_hz * (1.0 - self.range_rate_km_s / SPEED_OF_LIGHT_KM_S)
    }

    /// Compute the Doppler shift offset `f_rx - f_0` in Hz.
    pub fn doppler_shift_hz(self, nominal_freq_hz: f64) -> f64 {
        -nominal_freq_hz * (self.range_rate_km_s / SPEED_OF_LIGHT_KM_S)
    }
}

/// Predicted satellite pass window over an observer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PassWindow {
    pub name: String,
    pub norad_id: u32,
    pub aos_unix_s: f64,
    pub tca_unix_s: f64,
    pub los_unix_s: f64,
    pub max_elevation_deg: f64,
    pub aos_azimuth_deg: f64,
    pub los_azimuth_deg: f64,
    pub downlink_freq_hz: f64,
}

/// Single sub-Hz Doppler tuning point in a continuous schedule.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DopplerScheduleEntry {
    pub unix_s: f64,
    pub freq_hz: f64,
    pub shift_hz: f64,
    pub elevation_deg: f64,
    pub azimuth_deg: f64,
    pub range_rate_km_s: f64,
}

/// Time-ordered Doppler frequency schedule supporting linear sub-Hz interpolation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DopplerSchedule {
    pub norad_id: u32,
    pub nominal_freq_hz: f64,
    pub entries: Vec<DopplerScheduleEntry>,
}

impl DopplerSchedule {
    /// Interpolate the target frequency in Hz (sub-Hz precision) at any timestamp `unix_s`.
    pub fn interpolate_freq_hz(&self, unix_s: f64) -> Option<f64> {
        if !unix_s.is_finite() {
            return None;
        }
        let first = self.entries.first()?;
        if unix_s <= first.unix_s {
            return Some(first.freq_hz);
        }
        let last = self.entries.last()?;
        if unix_s >= last.unix_s {
            return Some(last.freq_hz);
        }
        let idx = self.entries.partition_point(|e| e.unix_s < unix_s);
        let hi = self.entries.get(idx)?;
        let lo = idx.checked_sub(1).and_then(|i| self.entries.get(i))?;
        let span = hi.unix_s - lo.unix_s;
        if span <= 1.0e-9 {
            return Some(lo.freq_hz);
        }
        let t = (unix_s - lo.unix_s) / span;
        Some(lo.freq_hz + t * (hi.freq_hz - lo.freq_hz))
    }
}

/// Predict satellite passes above `min_elevation_deg` in `[start_unix_s, end_unix_s]`.
pub fn predict_passes(
    tle: &Tle,
    observer: ObserverLocation,
    start_unix_s: f64,
    end_unix_s: f64,
    step_s: f64,
    min_elevation_deg: f64,
    downlink_freq_hz: f64,
) -> Result<Vec<PassWindow>, OrbitError> {
    if !start_unix_s.is_finite()
        || !end_unix_s.is_finite()
        || !step_s.is_finite()
        || !min_elevation_deg.is_finite()
        || !downlink_freq_hz.is_finite()
        || !observer.lat_deg.is_finite()
        || !observer.lon_deg.is_finite()
        || !observer.alt_m.is_finite()
        || step_s <= 0.0
        || end_unix_s <= start_unix_s
        || start_unix_s + step_s <= start_unix_s
        || (end_unix_s - start_unix_s) / step_s.min(MAX_PASS_STEP_S) > MAX_PASS_STEPS
    {
        return Err(OrbitError::InvalidWindow);
    }

    let model = tle.propagator()?;
    let look = |t: f64| model.look(observer, t);
    let step_s = step_s.min(MAX_PASS_STEP_S);
    // The instant between `below` and `above` where the threshold is crossed, to 0.1 s.
    let crossing = |mut below: f64, mut above: f64| -> Result<f64, OrbitError> {
        while (above - below).abs() > 0.1 {
            let mid = 0.5 * (below + above);
            if look(mid)?.elevation_deg >= min_elevation_deg {
                above = mid;
            } else {
                below = mid;
            }
        }
        Ok(above)
    };
    // Elevation has one maximum in a pass: narrow in on it around the best sample.
    let culmination = |aos: f64, los: f64, best: f64| -> Result<(f64, f64), OrbitError> {
        let mut low = (best - step_s).max(aos);
        let mut high = (best + step_s).min(los);
        while high - low > 0.1 {
            let third = (high - low) / 3.0;
            if look(low + third)?.elevation_deg < look(high - third)?.elevation_deg {
                low += third;
            } else {
                high -= third;
            }
        }
        let tca = 0.5 * (low + high);
        Ok((tca, look(tca)?.elevation_deg))
    };
    let window = |aos: f64, los: f64, best: f64| -> Result<PassWindow, OrbitError> {
        let (tca, max_elevation_deg) = culmination(aos, los, best)?;
        Ok(PassWindow {
            name: tle.name.clone(),
            norad_id: tle.norad_id,
            aos_unix_s: aos,
            tca_unix_s: tca,
            los_unix_s: los,
            max_elevation_deg,
            aos_azimuth_deg: look(aos)?.azimuth_deg,
            los_azimuth_deg: look(los)?.azimuth_deg,
            downlink_freq_hz,
        })
    };

    let mut passes = Vec::new();
    // AOS, and the highest sample so far, of the pass in progress.
    let mut pass: Option<(f64, f64, f64)> = None;
    let mut previous = start_unix_s;
    let mut t = start_unix_s;
    loop {
        let elevation = look(t)?.elevation_deg;
        match (&mut pass, elevation >= min_elevation_deg) {
            (None, true) => {
                let aos = if t > start_unix_s {
                    crossing(previous, t)?
                } else {
                    t
                };
                pass = Some((aos, t, elevation));
            }
            (Some((_, best, high)), true) if elevation > *high => {
                *best = t;
                *high = elevation;
            }
            (Some((aos, best, _)), false) => {
                passes.push(window(*aos, crossing(t, previous)?, *best)?);
                pass = None;
            }
            _ => {}
        }
        if t >= end_unix_s {
            break;
        }
        previous = t;
        t = (t + step_s).min(end_unix_s);
    }
    if let Some((aos, best, _)) = pass {
        passes.push(window(aos, end_unix_s, best)?);
    }

    Ok(passes)
}

/// Generate a continuous sub-Hz Doppler frequency schedule over `[start_unix_s, end_unix_s]`.
pub fn generate_doppler_schedule(
    tle: &Tle,
    observer: ObserverLocation,
    nominal_freq_hz: f64,
    start_unix_s: f64,
    end_unix_s: f64,
    step_s: f64,
) -> Result<DopplerSchedule, OrbitError> {
    if !start_unix_s.is_finite()
        || !end_unix_s.is_finite()
        || !step_s.is_finite()
        || !nominal_freq_hz.is_finite()
        || !observer.lat_deg.is_finite()
        || !observer.lon_deg.is_finite()
        || !observer.alt_m.is_finite()
        || step_s <= 0.0
        || end_unix_s < start_unix_s
        || start_unix_s + step_s <= start_unix_s
    {
        return Err(OrbitError::InvalidWindow);
    }

    let model = tle.propagator()?;
    let mut entries = Vec::new();
    let mut t = start_unix_s;
    while t <= end_unix_s + 1.0e-9 {
        let look = model.look(observer, t)?;
        entries.push(DopplerScheduleEntry {
            unix_s: t,
            freq_hz: look.doppler_freq_hz(nominal_freq_hz),
            shift_hz: look.doppler_shift_hz(nominal_freq_hz),
            elevation_deg: look.elevation_deg,
            azimuth_deg: look.azimuth_deg,
            range_rate_km_s: look.range_rate_km_s,
        });
        let next_t = t + step_s;
        if next_t <= t {
            break;
        }
        t = next_t;
    }

    Ok(DopplerSchedule {
        norad_id: tle.norad_id,
        nominal_freq_hz,
        entries,
    })
}

/// Cached TLE entry with fetch timestamp for TTL staleness checks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CachedTle {
    pub tle: Tle,
    pub fetched_unix_s: u64,
}

/// Simple JSON disk cache for TLE sets.
#[derive(Debug, Clone)]
pub struct TleDiskCache {
    dir: PathBuf,
    ttl_secs: u64,
}

impl TleDiskCache {
    /// Default TLE refresh TTL (24 hours).
    pub const DEFAULT_TTL_SECS: u64 = 86_400;

    pub fn new(dir: impl Into<PathBuf>, ttl_secs: u64) -> Self {
        Self {
            dir: dir.into(),
            ttl_secs,
        }
    }

    pub fn path_for(&self, norad_id: u32) -> PathBuf {
        self.dir.join(format!("norad-{norad_id}.json"))
    }

    /// Persist a TLE to disk atomically (same-directory temp file + sync + rename).
    pub fn store(&self, tle: &Tle, fetched_unix_s: u64) -> Result<PathBuf, OrbitError> {
        fs::create_dir_all(&self.dir)
            .map_err(|e| OrbitError::CacheIo(format!("create cache dir: {e}")))?;
        let path = self.path_for(tle.norad_id);
        let entry = CachedTle {
            tle: tle.clone(),
            fetched_unix_s,
        };
        let json = serde_json::to_string_pretty(&entry)
            .map_err(|e| OrbitError::CacheIo(format!("serialize TLE: {e}")))?;

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = TLE_CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = self.dir.join(format!(
            ".norad-{}.{}.{nanos}.{seq}.tmp",
            tle.norad_id,
            std::process::id()
        ));

        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|e| OrbitError::CacheIo(format!("create temp TLE cache file: {e}")))?;

        let write_res = (|| -> std::io::Result<()> {
            file.write_all(json.as_bytes())?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp_path, &path)?;
            Ok(())
        })();

        if let Err(e) = write_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(OrbitError::CacheIo(format!("write TLE cache: {e}")));
        }

        Ok(path)
    }

    /// Load a cached TLE by NORAD ID. Returns `(entry, is_stale)`.
    ///
    /// Rejects missing entries with [`OrbitError::NotCached`] and corrupted,
    /// empty, truncated, oversized, non-file, or mismatched entries with
    /// [`OrbitError::CacheIo`] without panicking.
    pub fn load(&self, norad_id: u32, now_unix_s: u64) -> Result<(CachedTle, bool), OrbitError> {
        let path = self.path_for(norad_id);
        let meta = match fs::metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(OrbitError::NotCached(norad_id));
            }
            Err(e) => return Err(OrbitError::CacheIo(format!("stat TLE cache: {e}"))),
        };
        if !meta.is_file() {
            return Err(OrbitError::CacheIo(format!(
                "TLE cache path is not a regular file: {}",
                path.display()
            )));
        }
        if meta.len() > MAX_TLE_CACHE_BYTES as u64 {
            return Err(OrbitError::CacheIo(format!(
                "TLE cache file exceeds maximum size ({} bytes > {MAX_TLE_CACHE_BYTES})",
                meta.len()
            )));
        }

        let file = fs::File::open(&path)
            .map_err(|e| OrbitError::CacheIo(format!("open TLE cache: {e}")))?;
        let mut buf = Vec::with_capacity(meta.len() as usize);
        file.take(MAX_TLE_CACHE_BYTES as u64 + 1)
            .read_to_end(&mut buf)
            .map_err(|e| OrbitError::CacheIo(format!("read TLE cache: {e}")))?;
        if buf.len() > MAX_TLE_CACHE_BYTES {
            return Err(OrbitError::CacheIo(format!(
                "TLE cache file exceeds maximum size ({} bytes > {MAX_TLE_CACHE_BYTES})",
                buf.len()
            )));
        }

        let raw = std::str::from_utf8(&buf)
            .map_err(|e| OrbitError::CacheIo(format!("invalid UTF-8 in TLE cache: {e}")))?;
        let entry: CachedTle = serde_json::from_str(raw)
            .map_err(|e| OrbitError::CacheIo(format!("parse TLE cache: {e}")))?;
        if entry.tle.norad_id != norad_id {
            return Err(OrbitError::CacheIo(format!(
                "TLE cache NORAD ID mismatch: expected {norad_id}, got {}",
                entry.tle.norad_id
            )));
        }
        if !entry.tle.epoch_unix_s.is_finite()
            || !entry.tle.mean_motion_rev_day.is_finite()
            || entry.tle.mean_motion_rev_day <= 0.0
            || !(0.0..1.0).contains(&entry.tle.eccentricity)
            || !entry.tle.bstar.is_finite()
            || !entry.tle.inclination_deg.is_finite()
            || !entry.tle.raan_deg.is_finite()
            || !entry.tle.arg_perigee_deg.is_finite()
            || !entry.tle.mean_anomaly_deg.is_finite()
        {
            return Err(OrbitError::CacheIo(
                "TLE cache contains invalid orbital parameters".to_string(),
            ));
        }

        let age = now_unix_s.saturating_sub(entry.fetched_unix_s);
        Ok((entry, age > self.ttl_secs))
    }

    pub fn cache_dir(&self) -> &Path {
        &self.dir
    }
}

fn validate_tle_line(line_num: u8, line: &str) -> Result<(), OrbitError> {
    if !line.is_ascii() {
        return Err(OrbitError::ParseField {
            field: "tle_line",
            value: format!("line {line_num} contains non-ASCII characters"),
        });
    }
    if line.len() < 69 {
        return Err(OrbitError::InvalidLineLength { line: line_num });
    }
    let expected_prefix = (b'0' + line_num) as char;
    if !line.starts_with(expected_prefix) {
        return Err(OrbitError::InvalidLinePrefix { line: line_num });
    }
    let expected = compute_tle_checksum(&line[..68]);
    let actual = line
        .as_bytes()
        .get(68)
        .copied()
        .and_then(|b| (b.is_ascii_digit()).then_some(b - b'0'))
        .ok_or(OrbitError::BadChecksum {
            line: line_num,
            expected,
            actual: 255,
        })?;
    if actual != expected {
        return Err(OrbitError::BadChecksum {
            line: line_num,
            expected,
            actual,
        });
    }
    Ok(())
}

fn compute_tle_checksum(prefix: &str) -> u8 {
    let sum: u32 = prefix
        .bytes()
        .map(|b| match b {
            b'0'..=b'9' => u32::from(b - b'0'),
            b'-' => 1,
            _ => 0,
        })
        .sum();
    (sum % 10) as u8
}

fn parse_u32_field(field: &'static str, s: &str) -> Result<u32, OrbitError> {
    s.parse::<u32>().map_err(|_| OrbitError::ParseField {
        field,
        value: s.to_string(),
    })
}

fn parse_f64_field(field: &'static str, s: &str) -> Result<f64, OrbitError> {
    let val = s.parse::<f64>().map_err(|_| OrbitError::ParseField {
        field,
        value: s.to_string(),
    })?;
    if !val.is_finite() {
        return Err(OrbitError::ParseField {
            field,
            value: s.to_string(),
        });
    }
    Ok(val)
}

fn parse_tle_exponent(raw: &str) -> Result<f64, OrbitError> {
    let s = raw.trim();
    if s.is_empty() || s == "00000-0" || s == "00000+0" {
        return Ok(0.0);
    }
    let (sign, rest) = if let Some(r) = s.strip_prefix('-') {
        (-1.0, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (1.0, r)
    } else {
        (1.0, s)
    };
    let exp_pos = rest
        .rfind(['+', '-'])
        .ok_or_else(|| OrbitError::ParseField {
            field: "bstar",
            value: raw.to_string(),
        })?;
    let mantissa: f64 = parse_f64_field("bstar_mantissa", &format!("0.{}", &rest[..exp_pos]))?;
    let exp: i32 = rest[exp_pos..]
        .parse::<i32>()
        .map_err(|_| OrbitError::ParseField {
            field: "bstar_exp",
            value: raw.to_string(),
        })?;
    let val = sign * mantissa * 10.0_f64.powi(exp);
    if !val.is_finite() {
        return Err(OrbitError::ParseField {
            field: "bstar",
            value: raw.to_string(),
        });
    }
    Ok(val)
}

fn year_and_doy_to_unix_s(year: i32, doy: f64) -> f64 {
    // Days from 1970-01-01 to `year`-01-01 via civil-from-days inverse.
    let y = i64::from(year);
    let mut days = 0_i64;
    if y >= 1970 {
        for yr in 1970..y {
            days += if is_leap_year(yr) { 366 } else { 365 };
        }
    } else {
        for yr in y..1970 {
            days -= if is_leap_year(yr) { 366 } else { 365 };
        }
    }
    (days as f64 + (doy - 1.0)) * SECS_PER_DAY
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

/// Greenwich Mean Sidereal Time (GMST) in radians for a Unix timestamp.
fn gmst_rad(unix_s: f64) -> f64 {
    let jd = unix_s / SECS_PER_DAY + UNIX_EPOCH_JD;
    let d = jd - 2_451_545.0;
    let t = d / 36_525.0;
    let gmst_deg =
        280.460_618_37 + 360.985_647_366_29 * d + 0.000_387_933 * t * t - t * t * t / 38_710_000.0;
    (gmst_deg.rem_euclid(360.0)) * (PI / 180.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ISS_TLE: &str = "\
ISS (ZARYA)
1 25544U 98067A   24001.50000000  .00016717  00000+0  30000-3 0  9992
2 25544  51.6416 247.4627 0006703 130.5360 325.0288 15.49815350432100";

    fn with_valid_checksum(line_68: &str) -> String {
        let cs = compute_tle_checksum(&line_68[..68]);
        format!("{}{cs}", &line_68[..68])
    }

    fn sample_tle() -> Tle {
        let mut lines = ISS_TLE.lines();
        let name = lines.next().expect("name");
        let l1 = with_valid_checksum(lines.next().expect("l1"));
        let l2 = with_valid_checksum(lines.next().expect("l2"));
        Tle::parse(&format!("{name}\n{l1}\n{l2}")).expect("parse valid TLE")
    }

    #[test]
    fn parses_tle_and_rejects_bad_checksum() {
        let tle = sample_tle();
        assert_eq!(tle.norad_id, 25544);
        assert_eq!(tle.name, "ISS (ZARYA)");
        assert!((tle.inclination_deg - 51.6416).abs() < 1.0e-4);
        assert!(tle.mean_motion_rev_day > 15.0);

        let mut lines = ISS_TLE.lines();
        let name = lines.next().expect("name");
        let l1 = with_valid_checksum(lines.next().expect("l1"));
        let l2 = lines.next().expect("l2");
        let bad_l2 = format!(
            "{}{}",
            &l2[..68],
            (compute_tle_checksum(&l2[..68]) + 1) % 10
        );
        let err = Tle::parse(&format!("{name}\n{l1}\n{bad_l2}"));
        assert!(matches!(err, Err(OrbitError::BadChecksum { line: 2, .. })));
    }

    #[test]
    fn predicts_pass_and_continuous_sub_hz_doppler() {
        let tle = sample_tle();
        let madrid = ObserverLocation {
            lat_deg: 40.4168,
            lon_deg: -3.7038,
            alt_m: 667.0,
        };
        let start = tle.epoch_unix_s;
        let end = start + 24.0 * 3600.0;
        let passes = predict_passes(&tle, madrid, start, end, 30.0, 5.0, 145_800_000.0)
            .expect("predict passes");
        assert!(!passes.is_empty(), "expected at least one ISS pass in 24h");

        let pass = &passes[0];
        assert!(pass.max_elevation_deg >= 5.0);
        assert!(pass.los_unix_s > pass.aos_unix_s);

        let sched = generate_doppler_schedule(
            &tle,
            madrid,
            145_800_000.0,
            pass.aos_unix_s,
            pass.los_unix_s,
            1.0,
        )
        .expect("doppler schedule");
        assert!(sched.entries.len() >= 2);
        let first_f = sched.entries.first().expect("first").freq_hz;
        let last_f = sched.entries.last().expect("last").freq_hz;
        // As satellite approaches then recedes, Doppler transitions from higher to lower frequency.
        assert!(
            first_f > last_f,
            "expected approaching freq ({first_f}) > receding ({last_f})"
        );
        let mid_t = 0.5 * (pass.aos_unix_s + pass.los_unix_s);
        let interp = sched.interpolate_freq_hz(mid_t).expect("interp");
        assert!(interp.is_finite());
        assert!(interp < first_f && interp > last_f);
    }

    #[test]
    fn disk_cache_round_trip_and_ttl() {
        let tle = sample_tle();
        let dir =
            std::env::temp_dir().join(format!("cq-engine-tle-cache-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cache = TleDiskCache::new(&dir, 3600);
        cache.store(&tle, 1_000_000).expect("store");

        let (loaded, stale) = cache.load(25544, 1_001_000).expect("load fresh");
        assert!(!stale);
        assert_eq!(loaded.tle.norad_id, 25544);

        let (_, stale_later) = cache.load(25544, 1_010_000).expect("load stale");
        assert!(stale_later);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_cache_atomic_write_leaves_no_temp_files_and_overwrites_cleanly() {
        let tle = sample_tle();
        let dir = std::env::temp_dir().join(format!(
            "cq-engine-tle-atomic-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        let cache = TleDiskCache::new(&dir, 3600);

        let path = cache.store(&tle, 1_000_000).expect("initial store");
        let entries: Vec<_> = fs::read_dir(&dir)
            .expect("read dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["norad-25544.json".to_string()]);

        // Overwrite with newer timestamp and verify no leftover temp files.
        let mut updated = tle.clone();
        updated.name = "ISS (UPDATED)".to_string();
        let path2 = cache.store(&updated, 1_002_000).expect("overwrite store");
        assert_eq!(path, path2);
        let entries_after: Vec<_> = fs::read_dir(&dir)
            .expect("read dir after")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries_after, vec!["norad-25544.json".to_string()]);

        let (loaded, stale) = cache.load(25544, 1_003_000).expect("load overwritten");
        assert!(!stale);
        assert_eq!(loaded.fetched_unix_s, 1_002_000);
        assert_eq!(loaded.tle.name, "ISS (UPDATED)");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_cache_handles_corrupt_empty_truncated_and_invalid_entries() {
        let tle = sample_tle();
        let dir = std::env::temp_dir().join(format!(
            "cq-engine-tle-corrupt-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create dir");
        let cache = TleDiskCache::new(&dir, 3600);
        let path = cache.path_for(25544);

        // Empty file.
        fs::write(&path, "").expect("write empty");
        assert!(matches!(
            cache.load(25544, 100),
            Err(OrbitError::CacheIo(_))
        ));

        // Truncated JSON.
        fs::write(&path, "{\"tle\": {\"name\": \"ISS\"").expect("write truncated");
        assert!(matches!(
            cache.load(25544, 100),
            Err(OrbitError::CacheIo(_))
        ));

        // Invalid UTF-8 bytes.
        fs::write(&path, [0xff_u8, 0xfe, 0x00, 0x80]).expect("write invalid utf8");
        assert!(matches!(
            cache.load(25544, 100),
            Err(OrbitError::CacheIo(_))
        ));

        // Oversized file.
        let huge = vec![b' '; MAX_TLE_CACHE_BYTES + 1];
        fs::write(&path, huge).expect("write oversized");
        assert!(matches!(
            cache.load(25544, 100),
            Err(OrbitError::CacheIo(_))
        ));

        // Mismatched NORAD ID.
        let mut wrong = tle.clone();
        wrong.norad_id = 43013;
        let json = serde_json::to_string(&CachedTle {
            tle: wrong,
            fetched_unix_s: 100,
        })
        .expect("serialize");
        fs::write(&path, json).expect("write wrong id");
        assert!(matches!(
            cache.load(25544, 100),
            Err(OrbitError::CacheIo(_))
        ));

        // Zero mean motion and eccentricity >= 1.0 inside otherwise valid JSON.
        let mut bad_orbit = tle.clone();
        bad_orbit.mean_motion_rev_day = 0.0;
        let bad_json = serde_json::to_string(&CachedTle {
            tle: bad_orbit,
            fetched_unix_s: 100,
        })
        .expect("serialize");
        fs::write(&path, bad_json).expect("write bad orbit");
        assert!(matches!(
            cache.load(25544, 100),
            Err(OrbitError::CacheIo(_))
        ));

        let mut bad_ecc = tle;
        bad_ecc.eccentricity = 1.0;
        let bad_ecc_json = serde_json::to_string(&CachedTle {
            tle: bad_ecc,
            fetched_unix_s: 100,
        })
        .expect("serialize");
        fs::write(&path, bad_ecc_json).expect("write bad ecc");
        assert!(matches!(
            cache.load(25544, 100),
            Err(OrbitError::CacheIo(_))
        ));

        // Directory standing at cache file path.
        fs::remove_file(&path).expect("remove file");
        fs::create_dir(&path).expect("create dir at cache path");
        assert!(matches!(
            cache.load(25544, 100),
            Err(OrbitError::CacheIo(_))
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sgp4_guards_non_ascii_tle_nan_interp_and_sub_ulp_step() {
        // Non-ASCII UTF-8 line >= 69 bytes must not panic during slice/checksum check.
        let non_ascii_l1 = format!("1 {}", "é".repeat(40));
        let non_ascii_l2 = format!("2 {}", "é".repeat(40));
        assert!(matches!(
            Tle::parse(&format!("{non_ascii_l1}\n{non_ascii_l2}")),
            Err(OrbitError::ParseField {
                field: "tle_line",
                ..
            })
        ));

        // Zero mean motion must be rejected instead of producing NaN orbital state.
        let mut lines = ISS_TLE.lines();
        let _name = lines.next().expect("name");
        let l1 = with_valid_checksum(lines.next().expect("l1"));
        let l2 = lines.next().expect("l2");
        let mut zero_mm = l2.as_bytes().to_vec();
        zero_mm[52..63].copy_from_slice(b" 0.00000000");
        let zero_mm_str = with_valid_checksum(std::str::from_utf8(&zero_mm).expect("ascii"));
        assert!(matches!(
            Tle::parse(&format!("{l1}\n{zero_mm_str}")),
            Err(OrbitError::ParseField {
                field: "mean_motion",
                ..
            })
        ));

        // Non-finite interpolation timestamps return None instead of panicking.
        let tle = sample_tle();
        let madrid = ObserverLocation {
            lat_deg: 40.4168,
            lon_deg: -3.7038,
            alt_m: 667.0,
        };
        let sched = generate_doppler_schedule(
            &tle,
            madrid,
            145_800_000.0,
            tle.epoch_unix_s,
            tle.epoch_unix_s + 10.0,
            1.0,
        )
        .expect("schedule");
        assert_eq!(sched.interpolate_freq_hz(f64::NAN), None);
        assert_eq!(sched.interpolate_freq_hz(f64::INFINITY), None);
        assert_eq!(sched.interpolate_freq_hz(f64::NEG_INFINITY), None);

        // Sub-ULP step_s relative to Unix timestamp must return InvalidWindow rather than loop.
        assert_eq!(
            predict_passes(
                &tle,
                madrid,
                tle.epoch_unix_s,
                tle.epoch_unix_s + 60.0,
                1.0e-12,
                5.0,
                145_800_000.0,
            )
            .err(),
            Some(OrbitError::InvalidWindow)
        );
        assert_eq!(
            generate_doppler_schedule(
                &tle,
                madrid,
                145_800_000.0,
                tle.epoch_unix_s,
                tle.epoch_unix_s + 60.0,
                1.0e-12,
            )
            .err(),
            Some(OrbitError::InvalidWindow)
        );
        assert_eq!(
            predict_passes(
                &tle,
                madrid,
                tle.epoch_unix_s,
                tle.epoch_unix_s + 60.0,
                1.0,
                f64::NAN,
                145_800_000.0,
            )
            .err(),
            Some(OrbitError::InvalidWindow)
        );
    }

    #[test]
    fn rejects_non_finite_observer_coordinates() {
        let tle = sample_tle();
        let bad_obs = ObserverLocation {
            lat_deg: f64::NAN,
            lon_deg: -3.7,
            alt_m: 0.0,
        };
        assert_eq!(
            predict_passes(
                &tle,
                bad_obs,
                tle.epoch_unix_s,
                tle.epoch_unix_s + 60.0,
                1.0,
                5.0,
                145_800_000.0,
            )
            .err(),
            Some(OrbitError::InvalidWindow)
        );
        assert_eq!(
            generate_doppler_schedule(
                &tle,
                bad_obs,
                145_800_000.0,
                tle.epoch_unix_s,
                tle.epoch_unix_s + 60.0,
                1.0,
            )
            .err(),
            Some(OrbitError::InvalidWindow)
        );
    }
}
