//! Pass times and ground tracks of the weather satellites CQ can receive (`satellite.passes`).
//!
//! Elements come from `CelesTrak`, fetched in the background with `curl` and cached on disk. A
//! satellite without elements has no passes: nothing here is ever made up.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use cq_engine::{predict_passes, CachedTle, ObserverLocation, Tle, TleDiskCache};
use serde::Serialize;

pub struct Satellite {
    pub norad_id: u32,
    pub name: &'static str,
    pub freq_hz: u64,
}

/// The satellites with a 137 MHz picture downlink that CQ decodes: Meteor-M LRPT. The NOAA APT
/// satellites were retired in 2025.
pub const SATELLITES: [Satellite; 2] = [
    Satellite {
        norad_id: 57166,
        name: "Meteor-M N2-3",
        freq_hz: 137_900_000,
    },
    Satellite {
        norad_id: 59051,
        name: "Meteor-M N2-4",
        freq_hz: 137_900_000,
    },
];

/// `CelesTrak` updates a few times a day and asks clients not to fetch more often.
const REFRESH_AFTER_S: u64 = 12 * 3600;
const RETRY_AFTER_S: u64 = 600;
/// Elements this old no longer give usable pass times.
const MAX_TLE_AGE_S: f64 = 14.0 * 86_400.0;

const HORIZON_S: f64 = 48.0 * 3600.0;
/// Passes are found from this long ago, so that one in progress keeps its real start.
const LOOK_BACK_S: f64 = 1800.0;
const STEP_S: f64 = 30.0;
/// Lower passes are hopeless with a simple antenna at 137 MHz.
const MIN_PEAK_ELEVATION_DEG: f64 = 5.0;
/// Ground track drawn around now: a little behind, about one orbit ahead.
const TRACK_BEHIND_S: u32 = 600;
const TRACK_AHEAD_S: u32 = 6000;
const TRACK_STEP_S: usize = 60;

type Fetch = dyn Fn(u32) -> Result<String, String> + Send + Sync;

#[derive(Default)]
struct Entries {
    tle: BTreeMap<u32, CachedTle>,
    fetching: BTreeSet<u32>,
    /// Last attempt and why it failed.
    failed: BTreeMap<u32, (u64, String)>,
}

/// Elements of the listed satellites, shared by all clients.
pub struct TleStore {
    fetch: Box<Fetch>,
    entries: Mutex<Entries>,
}

impl Default for TleStore {
    fn default() -> Self {
        Self::new(Box::new(fetch_celestrak))
    }
}

fn fetch_celestrak(norad_id: u32) -> Result<String, String> {
    let url = format!("https://celestrak.org/NORAD/elements/gp.php?CATNR={norad_id}&FORMAT=TLE");
    let out = Command::new("curl")
        .args(["--silent", "--show-error", "--fail", "--proto", "=https"])
        .args(["--max-time", "20", "--max-filesize", "4096"])
        .args([
            "--user-agent",
            concat!("cq-sentinel/", env!("CARGO_PKG_VERSION")),
        ])
        .arg(url)
        .output()
        .map_err(|e| format!("cannot run curl: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    String::from_utf8(out.stdout).map_err(|_| "reply is not text".to_string())
}

fn now_unix_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

fn millis(unix_s: f64) -> i64 {
    (unix_s * 1000.0).round() as i64
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TleInfo {
    epoch_ms: i64,
    fetched_ms: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Position {
    lat_deg: f64,
    lon_deg: f64,
    alt_km: f64,
    elevation_deg: f64,
    azimuth_deg: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SatelliteStatus {
    norad_id: u32,
    name: &'static str,
    freq_hz: u64,
    tle: Option<TleInfo>,
    fetching: bool,
    /// Why there are no elements, or no passes.
    error: Option<String>,
    position: Option<Position>,
    /// Latitude and longitude, oldest first.
    track: Vec<[f64; 2]>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Pass {
    norad_id: u32,
    name: &'static str,
    freq_hz: u64,
    aos_ms: i64,
    los_ms: i64,
    max_elevation_deg: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    satellites: Vec<SatelliteStatus>,
    /// In progress or to come, earliest first.
    passes: Vec<Pass>,
}

impl TleStore {
    pub fn new(fetch: Box<Fetch>) -> Self {
        Self {
            fetch,
            entries: Mutex::default(),
        }
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, Entries> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The cached elements of one satellite, starting a fetch if they are due for one.
    fn elements(self: &Arc<Self>, id: u32, cache: Option<&TleDiskCache>, now: u64) -> Elements {
        let mut entries = self.entries();
        if let Entry::Vacant(slot) = entries.tle.entry(id) {
            // A missing or damaged file is simply fetched again.
            if let Some(Ok((cached, _))) = cache.map(|c| c.load(id, now)) {
                slot.insert(cached);
            }
        }
        let cached = entries.tle.get(&id).cloned();
        let due = cached
            .as_ref()
            .is_none_or(|c| now.saturating_sub(c.fetched_unix_s) >= REFRESH_AFTER_S)
            && entries
                .failed
                .get(&id)
                .is_none_or(|(at, _)| now.saturating_sub(*at) >= RETRY_AFTER_S);
        if due && entries.fetching.insert(id) {
            let store = Arc::clone(self);
            let cache = cache.cloned();
            std::thread::spawn(move || store.refresh(id, cache.as_ref(), now));
        }
        Elements {
            cached,
            fetching: entries.fetching.contains(&id),
            error: entries.failed.get(&id).map(|(_, why)| why.clone()),
        }
    }

    fn refresh(&self, id: u32, cache: Option<&TleDiskCache>, now: u64) {
        let fetched = (self.fetch)(id).and_then(|text| {
            let tle = Tle::parse(&text).map_err(|e| format!("bad TLE from server: {e}"))?;
            if tle.norad_id != id {
                return Err(format!("server sent NORAD {} for {id}", tle.norad_id));
            }
            tle.propagator().map_err(|e| e.to_string())?;
            Ok(tle)
        });
        if let (Ok(tle), Some(cache)) = (&fetched, cache) {
            if let Err(err) = cache.store(tle, now) {
                eprintln!("cq-sentinel serve: warning: cannot cache TLE: {err}");
            }
        }
        let mut entries = self.entries();
        entries.fetching.remove(&id);
        match fetched {
            Ok(tle) => {
                entries.failed.remove(&id);
                let entry = CachedTle {
                    tle,
                    fetched_unix_s: now,
                };
                entries.tle.insert(id, entry);
            }
            Err(why) => {
                eprintln!("cq-sentinel serve: warning: TLE fetch for NORAD {id} failed: {why}");
                entries.failed.insert(id, (now, why));
            }
        }
    }

    /// Where the satellites are and when they next pass over `observer`.
    pub fn report(self: &Arc<Self>, observer: ObserverLocation, data_dir: Option<&Path>) -> Report {
        self.report_at(observer, data_dir, now_unix_s())
    }

    fn report_at(
        self: &Arc<Self>,
        observer: ObserverLocation,
        data_dir: Option<&Path>,
        now: f64,
    ) -> Report {
        let dir: Option<PathBuf> = data_dir.map(|d| d.join("tle"));
        let cache = dir.map(|d| TleDiskCache::new(d, REFRESH_AFTER_S));
        let mut satellites = Vec::new();
        let mut passes = Vec::new();
        for sat in &SATELLITES {
            let found = self.elements(sat.norad_id, cache.as_ref(), now as u64);
            let mut status = SatelliteStatus {
                norad_id: sat.norad_id,
                name: sat.name,
                freq_hz: sat.freq_hz,
                tle: found.cached.as_ref().map(|c| TleInfo {
                    epoch_ms: millis(c.tle.epoch_unix_s),
                    fetched_ms: millis(c.fetched_unix_s as f64),
                }),
                fetching: found.fetching,
                error: found.error,
                position: None,
                track: Vec::new(),
            };
            if let Some(cached) = found.cached {
                if now - cached.tle.epoch_unix_s > MAX_TLE_AGE_S {
                    status
                        .error
                        .get_or_insert_with(|| "TLE too old".to_string());
                } else {
                    match predict(sat, &cached.tle, observer, now) {
                        Ok((position, track, found)) => {
                            status.position = Some(position);
                            status.track = track;
                            passes.extend(found);
                        }
                        Err(why) => status.error = Some(why),
                    }
                }
            }
            satellites.push(status);
        }
        passes.sort_by_key(|p: &Pass| p.aos_ms);
        Report { satellites, passes }
    }
}

struct Elements {
    cached: Option<CachedTle>,
    fetching: bool,
    error: Option<String>,
}

type Prediction = (Position, Vec<[f64; 2]>, Vec<Pass>);

fn predict(
    sat: &Satellite,
    tle: &Tle,
    observer: ObserverLocation,
    now: f64,
) -> Result<Prediction, String> {
    let why = |e: cq_engine::OrbitError| e.to_string();
    let model = tle.propagator().map_err(why)?;
    let here = model.subpoint(now).map_err(why)?;
    let look = model.look(observer, now).map_err(why)?;
    let position = Position {
        lat_deg: here.lat_deg,
        lon_deg: here.lon_deg,
        alt_km: here.alt_km,
        elevation_deg: look.elevation_deg,
        azimuth_deg: look.azimuth_deg,
    };
    let track = (0..=TRACK_BEHIND_S + TRACK_AHEAD_S)
        .step_by(TRACK_STEP_S)
        .map(|s| {
            let p = model.subpoint(now - f64::from(TRACK_BEHIND_S) + f64::from(s))?;
            Ok([p.lat_deg, p.lon_deg])
        })
        .collect::<Result<_, _>>()
        .map_err(why)?;
    // Horizon to horizon.
    let passes = predict_passes(
        tle,
        observer,
        now - LOOK_BACK_S,
        now + HORIZON_S,
        STEP_S,
        0.0,
        sat.freq_hz as f64,
    )
    .map_err(why)?
    .into_iter()
    .filter(|p| p.los_unix_s > now && p.max_elevation_deg >= MIN_PEAK_ELEVATION_DEG)
    .map(|p| Pass {
        norad_id: sat.norad_id,
        name: sat.name,
        freq_hz: sat.freq_hz,
        aos_ms: millis(p.aos_unix_s),
        los_ms: millis(p.los_unix_s),
        max_elevation_deg: p.max_elevation_deg,
    })
    .collect();
    Ok((position, track, passes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    /// Elements as `CelesTrak` published them on 2026-12-27.
    const N2_3: &str = "METEOR-M2 3\n\
        1 57166U 23091A   26360.61627876 -.00000031  00000+0  52210-5 0  9999\n\
        2 57166  98.5837  51.3913 0003471 346.7822  13.3266 14.24059041181906\n";
    const N2_4: &str = "METEOR-M2 4\n\
        1 59051U 24039A   26357.19117347 -.00000032  00000+0  53053-5 0  9990\n\
        2 59051  98.7301 314.3654 0006936 352.2989   7.8081 14.22446726146135\n";
    /// 2026-12-27 12:00 UTC.
    const NOW: f64 = 1_798_372_800.0;
    /// Puerta del Sol, Madrid.
    const SOL: ObserverLocation = ObserverLocation {
        lat_deg: 40.4169,
        lon_deg: -3.7035,
        alt_m: 650.0,
    };

    #[allow(clippy::unnecessary_wraps)] // It stands in for the fetch.
    fn sample(id: u32) -> Result<String, String> {
        Ok(if id == 57166 { N2_3 } else { N2_4 }.to_string())
    }

    fn settled(store: &Arc<TleStore>, dir: Option<&Path>, now: f64) -> Report {
        for _ in 0..500 {
            let report = store.report_at(SOL, dir, now);
            if report.satellites.iter().all(|s| !s.fetching) {
                return report;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("fetch did not finish");
    }

    #[test]
    fn without_elements_there_are_no_passes_and_the_reason_is_given() {
        let store = Arc::new(TleStore::new(Box::new(|_| Err("no route".to_string()))));
        let report = settled(&store, None, NOW);
        assert!(report.passes.is_empty());
        for sat in report.satellites {
            assert!(sat.tle.is_none() && sat.position.is_none() && sat.track.is_empty());
            assert_eq!(sat.error.as_deref(), Some("no route"));
        }
    }

    #[test]
    fn wrong_or_garbled_replies_are_refused() {
        for reply in ["No GP data found", N2_3] {
            let store = Arc::new(TleStore::new(Box::new(move |_| Ok(reply.to_string()))));
            let report = settled(&store, None, NOW);
            let n2_4 = &report.satellites[1];
            assert!(n2_4.tle.is_none() && n2_4.error.is_some(), "{reply}");
        }
    }

    #[test]
    fn fetched_elements_give_passes_and_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("cq-satellites-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let calls = Arc::new(AtomicU32::new(0));
        let counted = Arc::clone(&calls);
        let store = Arc::new(TleStore::new(Box::new(move |id| {
            counted.fetch_add(1, Ordering::SeqCst);
            sample(id)
        })));
        let report = settled(&store, Some(&dir), NOW);
        assert_eq!(calls.load(Ordering::SeqCst), 2, "one fetch per satellite");
        assert!(report.passes.len() >= 8, "two days of two satellites");
        for pass in &report.passes {
            let minutes = (pass.los_ms - pass.aos_ms) as f64 / 60_000.0;
            assert!((4.0..17.0).contains(&minutes), "{minutes} min");
            assert!((5.0..=90.0).contains(&pass.max_elevation_deg));
        }
        assert!(report.passes.windows(2).all(|p| p[0].aos_ms <= p[1].aos_ms));
        assert!(report.satellites.iter().all(|s| s.track.len() == 111));

        // A new process reads the cache and, being fresh, asks nobody.
        let offline = Arc::new(TleStore::new(Box::new(|_| panic!("must not fetch"))));
        let again = settled(&offline, Some(&dir), NOW + 60.0);
        assert!(again.satellites.iter().all(|s| s.tle.is_some()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pass_in_progress_keeps_its_start() {
        let store = Arc::new(TleStore::new(Box::new(sample)));
        let first = settled(&store, None, NOW).passes.remove(0);
        let middle = (first.aos_ms + first.los_ms) as f64 / 2000.0;
        let during = settled(&store, None, middle).passes.remove(0);
        assert!((during.aos_ms - first.aos_ms).abs() < 1000);
    }

    #[test]
    fn elements_past_two_weeks_are_not_used() {
        let store = Arc::new(TleStore::new(Box::new(sample)));
        let report = settled(&store, None, NOW + 30.0 * 86_400.0);
        assert!(report.passes.is_empty());
        assert!(report
            .satellites
            .iter()
            .all(|s| s.tle.is_some() && s.position.is_none()));
    }
}
