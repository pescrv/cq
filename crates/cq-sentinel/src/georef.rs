//! Where on the Earth the pixels of a Meteor picture are, to draw coastlines and borders on it.
//!
//! The imager scans across the flight direction of a satellite that points straight down. Each
//! line carries the time of day of the satellite's clock. Meteor-M is described as keeping Moscow
//! time, but N2-4 sent UTC on 2026-12-26, so the time of the recording tells which of the two it
//! is; it also gives the date. The position comes from the orbital elements (TLE).
//!
//! Map lines are Natural Earth, public domain (see `data/README.md`).

use cq_decoders::meteor_lrpt::{Swath, MSU_MR_HALF_SCAN_RAD};
use cq_engine::{Propagator, Tle};

const COASTLINE: &[u8] = include_bytes!("../data/coastline.bin");
const BORDERS: &[u8] = include_bytes!("../data/borders.bin");
/// Units per degree of the packed map lines.
const MAP_SCALE: f64 = 180.0;
const COAST_RGB: [u8; 3] = [255, 230, 0];
const BORDER_RGB: [u8; 3] = [255, 60, 60];

/// Seconds between two pixel rows: 8 rows every 1.231141 s.
const ROW_S: f64 = 1.231_141 / 8.0;
/// Moscow time, which the satellite's clock keeps, minus UTC.
const MSK_S: f64 = 3.0 * 3600.0;
/// How the imager of Meteor-M N2-4 is off its nominal attitude and time, fitted to the
/// coastlines of the pass of 2026-12-26. Not checked on other passes or on N2-3.
const ROLL_RAD: f64 = 0.0067;
const ROW_DELAY: f64 = 2.1;
/// Older or newer elements put the map visibly in the wrong place.
const MAX_TLE_AGE_S: f64 = 14.0 * 86_400.0;

const EQUATOR_KM: f64 = 6_378.137;
const E2: f64 = 0.006_694_379_990_14;
const EARTH_OMEGA_RAD_S: f64 = 7.292_115_146_7e-5;

type Vector = [f64; 3];

fn dot(a: Vector, b: Vector) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Vector, b: Vector) -> Vector {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn combine(a: Vector, share: f64, b: Vector) -> Vector {
    std::array::from_fn(|i| a[i] + share * b[i])
}

fn unit(a: Vector) -> Vector {
    let length = dot(a, a).sqrt();
    a.map(|v| v / length)
}

/// UTC of a time stamp of the satellite: read as UTC or as Moscow time, on the day, whichever
/// is closest to `recorded`. That must be right to within an hour and a half.
pub fn utc_of_line(time_us: i64, recorded_unix_s: f64) -> f64 {
    let clock = time_us.rem_euclid(86_400_000_000) as f64 / 1e6;
    let [utc, moscow] =
        [clock, clock - MSK_S].map(|t| t + ((recorded_unix_s - t) / 86_400.0).round() * 86_400.0);
    if (utc - recorded_unix_s).abs() < (moscow - recorded_unix_s).abs() {
        utc
    } else {
        moscow
    }
}

/// The satellite when it scanned one pixel row, in Earth-fixed coordinates.
struct View {
    at: Vector,
    /// Unit vectors: to the centre of the Earth, along the flight, and to the side on which
    /// the column numbers grow.
    down: Vector,
    ahead: Vector,
    side: Vector,
}

/// The views of all the rows of a picture.
pub struct Track {
    views: Vec<View>,
}

impl Track {
    /// `first_row_unix_s` is the time of the top row.
    pub fn new(tle: &Tle, first_row_unix_s: f64, rows: usize) -> Result<Self, String> {
        let age = (first_row_unix_s - tle.epoch_unix_s).abs();
        if age > MAX_TLE_AGE_S {
            return Err(format!(
                "the TLE is {:.0} days away from the pass (limit {:.0})",
                age / 86_400.0,
                MAX_TLE_AGE_S / 86_400.0
            ));
        }
        let model = tle.propagator().map_err(|e| e.to_string())?;
        let views = (0..rows.max(2))
            .map(|row| view(&model, first_row_unix_s + row as f64 * ROW_S))
            .collect::<Result<_, _>>()?;
        Ok(Self { views })
    }

    /// Height above the ground halfway through the picture.
    pub fn altitude_km(&self) -> f64 {
        let at = self.views[self.views.len() / 2].at;
        let radius = dot(at, at).sqrt();
        let sin_lat = at[2] / radius;
        let flattening = 1.0 / 298.257_223_563;
        radius - EQUATOR_KM * (1.0 - flattening * sin_lat * sin_lat)
    }

    /// The row in which a point of the ground is scanned, and its scan angle, positive towards
    /// higher columns. `None` if the picture does not show it.
    pub fn locate(&self, lat_deg: f64, lon_deg: f64) -> Option<(f64, f64)> {
        let (sin_lat, cos_lat) = lat_deg.to_radians().sin_cos();
        let (sin_lon, cos_lon) = lon_deg.to_radians().sin_cos();
        let normal = [cos_lat * cos_lon, cos_lat * sin_lon, sin_lat];
        let n = EQUATOR_KM / (1.0 - E2 * sin_lat * sin_lat).sqrt();
        let point = [n * normal[0], n * normal[1], n * (1.0 - E2) * sin_lat];
        // How far ahead of the scan line the point is; it falls as the satellite advances.
        let lead = |view: &View| dot(combine(point, -1.0, view.at), view.ahead);
        let (mut low, mut high) = (0, self.views.len() - 1);
        let (mut at_low, mut at_high) = (lead(&self.views[low]), lead(&self.views[high]));
        if at_low < 0.0 || at_high > 0.0 {
            return None;
        }
        while high - low > 1 {
            let middle = usize::midpoint(low, high);
            let value = lead(&self.views[middle]);
            if value > 0.0 {
                (low, at_low) = (middle, value);
            } else {
                (high, at_high) = (middle, value);
            }
        }
        let view = &self.views[low];
        // Over the horizon, on the other side of the Earth.
        if dot(combine(view.at, -1.0, point), normal) <= 0.0 {
            return None;
        }
        let to_point = combine(point, -1.0, view.at);
        let angle = dot(to_point, view.side).atan2(dot(to_point, view.down)) + ROLL_RAD;
        (angle.abs() <= MSU_MR_HALF_SCAN_RAD)
            .then_some((low as f64 + at_low / (at_low - at_high) + ROW_DELAY, angle))
    }
}

fn view(model: &Propagator, unix_s: f64) -> Result<View, String> {
    let (at, velocity) = model.state_ecef(unix_s).map_err(|e| e.to_string())?;
    // The satellite holds its attitude to its orbit, not to the turning ground.
    let inertial = [
        velocity[0] - EARTH_OMEGA_RAD_S * at[1],
        velocity[1] + EARTH_OMEGA_RAD_S * at[0],
        velocity[2],
    ];
    let down = unit(at.map(|v| -v));
    let ahead = unit(combine(inertial, -dot(inertial, down), down));
    Ok(View {
        at,
        down,
        ahead,
        side: cross(ahead, down),
    })
}

/// The lines of a packed map file, as (latitude, longitude) in degrees.
fn map_lines(mut data: &[u8]) -> impl Iterator<Item = Vec<(f64, f64)>> + '_ {
    std::iter::from_fn(move || {
        let (count, rest) = data.split_first_chunk::<2>()?;
        let (points, rest) = rest.split_at_checked(usize::from(u16::from_le_bytes(*count)) * 4)?;
        data = rest;
        let degrees = |b: &[u8]| f64::from(i16::from_le_bytes([b[0], b[1]])) / MAP_SCALE;
        Some(
            points
                .chunks_exact(4)
                .map(|p| (degrees(&p[2..]), degrees(&p[..2])))
                .collect(),
        )
    })
}

/// Draws coastlines and borders on an RGB picture corrected with `swath`.
///
/// Returns how many pixels were painted.
pub fn draw_map(picture: &mut [u8], swath: Swath, track: &Track) -> usize {
    let width = swath.corrected_width();
    let height = picture.len() / (3 * width);
    let mut painted = 0;
    for (data, colour) in [(BORDERS, BORDER_RGB), (COASTLINE, COAST_RGB)] {
        for line in map_lines(data) {
            for pair in line.windows(2) {
                let ((lat, lon), (to_lat, mut to_lon)) = (pair[0], pair[1]);
                // The short way round at the date line.
                if (to_lon - lon).abs() > 180.0 {
                    to_lon += 360f64.copysign(lon - to_lon);
                }
                let degrees = (to_lat - lat).hypot((to_lon - lon) * lat.to_radians().cos());
                // A point for every kilometre or less.
                let steps = (degrees * 120.0).ceil().max(1.0) as usize;
                // Skip what neither end nor the middle shows.
                if [0.0, 0.5, 1.0].iter().all(|&s| {
                    track
                        .locate(lat + s * (to_lat - lat), lon + s * (to_lon - lon))
                        .is_none()
                }) {
                    continue;
                }
                for step in 0..=steps {
                    let share = step as f64 / steps as f64;
                    let Some((row, angle)) =
                        track.locate(lat + share * (to_lat - lat), lon + share * (to_lon - lon))
                    else {
                        continue;
                    };
                    let column = swath.corrected_column(angle).round();
                    let row = row.round();
                    if column >= 0.0 && (column as usize) < width && (row as usize) < height {
                        let at = 3 * (row as usize * width + column as usize);
                        painted += usize::from(picture[at..at + 3] != colour);
                        picture[at..at + 3].copy_from_slice(&colour);
                    }
                }
            }
        }
    }
    painted
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Elements of Meteor-M N2-4 from Celestrak, December 2026.
    const TLE: &str = "METEOR-M2 4
1 59051U 24039A   26357.19117347 -.00000032  00000+0  53053-5 0  9990
2 59051  98.7301 314.3654 0006936 352.2989   7.8081 14.22446726146135";

    #[test]
    fn the_recording_tells_the_date_and_the_time_zone_of_the_satellites_clock() {
        // 2026-12-26T13:48:00Z.
        let recorded = 1_798_292_880.0;
        let clock = |h: i64, m: i64| (9_000 * 86_400 + h * 3_600 + m * 60) * 1_000_000;
        for stamp in [clock(13, 49), clock(16, 49)] {
            let utc = utc_of_line(stamp, recorded);
            assert!((utc - (recorded + 60.0)).abs() < 1e-3, "{utc}");
        }
        // Just after midnight UTC, with a recording from just before it.
        let utc = utc_of_line(5_000_000, 86_390.0 + 86_400.0);
        assert!((utc - 172_805.0).abs() < 1e-3, "{utc}");
    }

    #[test]
    fn what_is_below_the_satellite_is_in_the_middle_of_its_row() {
        let tle = Tle::parse(TLE).expect("tle");
        let start = tle.epoch_unix_s + 3_600.0;
        let track = Track::new(&tle, start, 800).expect("track");
        let below = tle
            .propagator()
            .expect("model")
            .subpoint(start + 400.0 * ROW_S)
            .expect("subpoint");
        let (row, angle) = track.locate(below.lat_deg, below.lon_deg).expect("seen");
        // The subpoint is taken along the ellipsoid's normal, a few km from the geocentre line.
        assert!((row - 400.0 - ROW_DELAY).abs() < 25.0, "row {row}");
        assert!((angle - ROLL_RAD).abs() < 0.01, "angle {angle}");
        assert!((790.0..870.0).contains(&track.altitude_km()));
        // The other side of the Earth is not in the picture.
        let lon = below.lon_deg + 180.0;
        assert_eq!(track.locate(-below.lat_deg, lon), None);
    }

    #[test]
    fn a_tle_from_another_month_is_refused() {
        let tle = Tle::parse(TLE).expect("tle");
        assert!(Track::new(&tle, tle.epoch_unix_s + 30.0 * 86_400.0, 8).is_err());
    }

    #[test]
    fn the_map_files_hold_lines_on_the_globe() {
        for (data, at_least) in [(COASTLINE, 50_000), (BORDERS, 10_000)] {
            let points: Vec<(f64, f64)> = map_lines(data).flatten().collect();
            assert!(points.len() > at_least, "{}", points.len());
            assert!(points
                .iter()
                .all(|(lat, lon)| lat.abs() <= 90.0 && lon.abs() <= 180.0));
            // Nothing was left over.
            let bytes: usize = map_lines(data).map(|l| 2 + 4 * l.len()).sum();
            assert_eq!(bytes, data.len());
        }
    }

    #[test]
    fn the_map_is_painted_on_the_pixels_the_track_gives() {
        // A pass over western Europe.
        let tle = Tle::parse(TLE).expect("tle");
        let model = tle.propagator().expect("model");
        let start = (0..20_000)
            .map(|i| tle.epoch_unix_s + f64::from(i) * 10.0)
            .find(|&t| {
                let p = model.subpoint(t).expect("subpoint");
                (40.0..45.0).contains(&p.lat_deg) && (0.0..15.0).contains(&p.lon_deg)
            })
            .expect("a pass");
        let track = Track::new(&tle, start, 800).expect("track");
        let swath = Swath::new(track.altitude_km());
        let mut picture = vec![0; 3 * 800 * swath.corrected_width()];
        let painted = draw_map(&mut picture, swath, &track);
        assert!(painted > 3_000, "{painted}");
        assert!(picture.chunks_exact(3).any(|p| p == COAST_RGB));
        assert!(picture.chunks_exact(3).any(|p| p == BORDER_RGB));
    }
}
