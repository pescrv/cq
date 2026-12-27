//! Pictures made from the channels once a pass is over.

use super::MSU_MR_WIDTH;

/// Angle from nadir of the first and last pixel of a line (55.1°), fitted to the coastlines of
/// one pass of Meteor-M N2-4.
pub const MSU_MR_HALF_SCAN_RAD: f64 = 0.962;
/// Height of Meteor-M, for when no orbital elements say better.
pub const METEOR_ALTITUDE_KM: f64 = 822.0;
/// Mean radius of the Earth.
const EARTH_RADIUS_KM: f64 = 6_371.0;
const WIDTH: usize = MSU_MR_WIDTH as usize;

/// Where the pixels of a line fall on a round Earth.
///
/// The pixels are equally spaced in scan angle, so towards the edges each one covers ever more
/// ground. The corrected line is equally spaced in ground distance, with the spacing of the
/// pixel below the satellite.
#[derive(Debug, Clone, Copy)]
pub struct Swath {
    altitude_km: f64,
}

impl Swath {
    pub fn new(altitude_km: f64) -> Self {
        Self { altitude_km }
    }

    /// Scan angle between neighbouring pixels of a line.
    fn step_rad() -> f64 {
        2.0 * MSU_MR_HALF_SCAN_RAD / (WIDTH - 1) as f64
    }

    fn spacing_km(self) -> f64 {
        self.altitude_km * Self::step_rad()
    }

    /// Orbit radius in Earth radii.
    fn radius(self) -> f64 {
        1.0 + self.altitude_km / EARTH_RADIUS_KM
    }

    /// Angle at the Earth's centre between nadir and what is seen at `scan_rad`.
    fn ground_angle(self, scan_rad: f64) -> f64 {
        (self.radius() * scan_rad.sin()).clamp(-1.0, 1.0).asin() - scan_rad
    }

    /// Pixels in a corrected line; odd, with nadir in the middle.
    pub fn corrected_width(self) -> usize {
        let half_km = self.ground_angle(MSU_MR_HALF_SCAN_RAD) * EARTH_RADIUS_KM;
        2 * (half_km / self.spacing_km()) as usize + 1
    }

    /// Column of the received line that shows what is at `scan_rad` from nadir.
    pub fn raw_column(scan_rad: f64) -> f64 {
        (WIDTH - 1) as f64 / 2.0 + scan_rad / Self::step_rad()
    }

    /// Column of the corrected line that shows what is at `scan_rad` from nadir.
    pub fn corrected_column(self, scan_rad: f64) -> f64 {
        (self.corrected_width() / 2) as f64
            + self.ground_angle(scan_rad) * EARTH_RADIUS_KM / self.spacing_km()
    }

    /// Scan angle shown in a column of the corrected line.
    fn scan_angle(self, column: usize) -> f64 {
        let offset = column as f64 - (self.corrected_width() / 2) as f64;
        let ground = offset * self.spacing_km() / EARTH_RADIUS_KM;
        ground.sin().atan2(self.radius() - ground.cos())
    }

    /// Corrects a picture of full width with `channels` bytes per pixel. The result has
    /// [`Self::corrected_width`] pixels per row and as many rows.
    pub fn correct(self, pixels: &[u8], channels: usize) -> Vec<u8> {
        let width = self.corrected_width();
        let sources: Vec<(usize, f64)> = (0..width)
            .map(|x| {
                let at = Self::raw_column(self.scan_angle(x)).clamp(0.0, (WIDTH - 1) as f64);
                let left = (at as usize).min(WIDTH - 2);
                (left, at - left as f64)
            })
            .collect();
        let mut out = Vec::with_capacity(pixels.len() / WIDTH * width);
        for row in pixels.chunks_exact(WIDTH * channels) {
            for &(left, share) in &sources {
                for channel in 0..channels {
                    let a = f64::from(row[left * channels + channel]);
                    let b = f64::from(row[(left + 1) * channels + channel]);
                    out.push((a + share * (b - a)).round() as u8);
                }
            }
        }
        out
    }
}

/// Share of the received pixels, at each end, that the automatic contrast lets saturate.
const CLIP: f64 = 0.005;
/// Narrowest input range that is stretched to full scale, so that a flat scene stays flat.
const MIN_SPAN: usize = 32;

/// Stretches the received pixels of a channel over the whole grey scale.
///
/// Black marks what was not received: it does not count, and stays black.
fn contrast_table(channel: &[u8]) -> [u8; 256] {
    let mut histogram = [0u64; 256];
    for &pixel in channel {
        histogram[usize::from(pixel)] += 1;
    }
    histogram[0] = 0;
    let total: u64 = histogram.iter().sum();
    let clipped = (total as f64 * CLIP) as u64;
    let percentile = |values: Vec<usize>| {
        let mut seen = 0;
        values
            .into_iter()
            .find(|&v| {
                seen += histogram[v];
                seen > clipped
            })
            .unwrap_or(0)
    };
    let low = percentile((0..256).collect());
    let high = percentile((0..256).rev().collect()).max(low + MIN_SPAN);
    std::array::from_fn(|v| {
        if v == 0 {
            0
        } else {
            (v.saturating_sub(low) * 254 / (high - low) + 1).min(255) as u8
        }
    })
}

/// The "221" false colour picture, as RGB: channel 2 as red and green, channel 1 as blue, each
/// with its own automatic contrast. A pixel missing in either channel is black.
pub fn composite_221(channel1: &[u8], channel2: &[u8]) -> Vec<u8> {
    let (blue, yellow) = (contrast_table(channel1), contrast_table(channel2));
    channel1
        .iter()
        .zip(channel2)
        .flat_map(|(&one, &two)| {
            if one == 0 || two == 0 {
                [0; 3]
            } else {
                let two = yellow[usize::from(two)];
                [two, two, blue[usize::from(one)]]
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrected_columns_are_equally_spaced_on_the_ground() {
        let swath = Swath::new(822.0);
        // 2 x 822 km x 0.962 / 1567 is a kilometre; the swath of MSU-MR is about 2800 km.
        let width = swath.corrected_width();
        assert!((2700..2950).contains(&width), "{width}");
        // A mark every 100 received columns is found where the geometry says.
        let mut row = vec![10u8; WIDTH];
        for column in [0, 300, 783, 1200, 1567] {
            row[column] = 250;
            let out = swath.correct(&row, 1);
            assert_eq!(out.len(), width);
            let scan = (column as f64 - 783.5) * Swath::step_rad();
            let at = swath.corrected_column(scan).round() as usize;
            let near = &out[at.saturating_sub(4)..(at + 5).min(width)];
            assert!(near.iter().any(|&v| v > 100), "column {column} -> {at}");
            row[column] = 10;
        }
        // Nadir keeps its scale; the edge is stretched more than twice.
        let columns = |from: f64, to: f64| {
            let angle = |c: f64| (c - 783.5) * Swath::step_rad();
            swath.corrected_column(angle(to)) - swath.corrected_column(angle(from))
        };
        assert!((columns(778.5, 788.5) - 10.0).abs() < 0.1);
        assert!(columns(1557.0, 1567.0) > 25.0);
    }

    #[test]
    fn channel_2_is_red_and_green_and_channel_1_blue_each_at_full_contrast() {
        // Two ramps over different ranges, then a pixel missing in one channel.
        let mut one: Vec<u8> = (0..1000).map(|i| 40 + (i / 10) as u8).collect();
        let mut two: Vec<u8> = (0..1000).map(|i| 200 - (i / 10) as u8).collect();
        one.push(0);
        two.push(90);
        let rgb = composite_221(&one, &two);
        assert_eq!(rgb.len(), 3 * 1001);
        assert_eq!(rgb[..3], [255, 255, 1]);
        assert_eq!(rgb[3 * 999..3 * 1000], [1, 1, 255]);
        assert_eq!(rgb[3 * 1000..], [0, 0, 0]);
    }

    #[test]
    fn a_flat_scene_is_not_turned_into_noise() {
        let one: Vec<u8> = (0..1000).map(|i| 100 + (i % 2) as u8).collect();
        let rgb = composite_221(&one, &one);
        assert!(rgb.iter().all(|&v| v < 10), "{:?}", &rgb[..6]);
    }
}
