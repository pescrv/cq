//! Where one receiver has to be tuned to look at a range wider than its window.
//!
//! This is arithmetic only: who drives the receiver, and when, is the caller's business.

use crate::USABLE_PASSBAND_RATIO;

/// Half-width of the blind spot at the centre frequency (the DC spike of a dongle).
pub const DC_BLIND_HZ: u64 = 6_000;
/// How far from the start of a range the first centre is put, so that its blind spot is
/// outside the range.
const DC_CLEARANCE_HZ: u64 = 10_000;
/// Most windows of one sweep: about 128 MHz at 2.4 MS/s.
pub const MAX_WINDOWS: usize = 128;

/// Usable half-width of the window at `sample_rate_hz`.
#[must_use]
pub fn usable_half_hz(sample_rate_hz: u32) -> u64 {
    (f64::from(sample_rate_hz) * USABLE_PASSBAND_RATIO) as u64
}

/// Centres that together receive every frequency of `start_hz..=end_hz` outside a blind spot.
///
/// Neighbouring windows overlap by about half, so that each covers the other's blind spot.
pub fn sweep_centers(start_hz: u64, end_hz: u64, sample_rate_hz: u32) -> Result<Vec<u64>, String> {
    if end_hz <= start_hz {
        return Err("the end of the range must be above its start".to_string());
    }
    let half = usable_half_hz(sample_rate_hz);
    let step = half
        .checked_sub(DC_CLEARANCE_HZ)
        .filter(|s| *s > 0)
        .ok_or("the sample rate is too low to sweep")?;
    let first = start_hz
        .checked_sub(DC_CLEARANCE_HZ)
        .ok_or("the range starts too low")?;
    let beyond_first = end_hz.saturating_sub(first.saturating_add(half));
    let windows = beyond_first.div_ceil(step) + 1;
    if windows > MAX_WINDOWS as u64 {
        return Err(format!(
            "the range needs {windows} windows, at most {MAX_WINDOWS} \
             (about {} MHz at this sample rate)",
            (MAX_WINDOWS as u64 * step) / 1_000_000
        ));
    }
    Ok((0..windows).map(|k| first + k * step).collect())
}

/// The centre for watching `start_hz..=end_hz` in one window, with the blind spot outside
/// the range when the range is narrow enough to allow it.
pub fn window_center(start_hz: u64, end_hz: u64, sample_rate_hz: u32) -> Result<u64, String> {
    if end_hz <= start_hz {
        return Err("the end of the range must be above its start".to_string());
    }
    let half = usable_half_hz(sample_rate_hz);
    let width = end_hz - start_hz;
    if width > 2 * half {
        return Err(format!(
            "one window at {sample_rate_hz} S/s covers {} Hz; sweep a wider range",
            2 * half
        ));
    }
    match start_hz.checked_sub(DC_CLEARANCE_HZ) {
        Some(center) if center + half >= end_hz => Ok(center),
        _ => Ok(start_hz + width / 2),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether some window receives `freq` outside its blind spot.
    fn received(centers: &[u64], rate: u32, freq: u64) -> bool {
        centers.iter().any(|&c| {
            let off = c.abs_diff(freq);
            off > DC_BLIND_HZ && off <= usable_half_hz(rate)
        })
    }

    #[test]
    fn every_frequency_of_the_range_is_received_outside_a_blind_spot() {
        for (start, end) in [
            (144_000_000, 146_000_000),
            (144_000_000, 144_100_000),
            (430_000_000, 440_000_000),
            (87_500_000, 108_000_000),
            (100_000_000, 101_100_000),
        ] {
            for rate in [1_024_000, 2_400_000] {
                let centers = sweep_centers(start, end, rate).expect("plan");
                let mut freq = start;
                while freq <= end {
                    assert!(received(&centers, rate, freq), "{freq} in {start}..{end}");
                    freq += 500;
                }
                assert!(received(&centers, rate, end), "{end}");
            }
        }
        assert_eq!(
            sweep_centers(144_000_000, 146_000_000, 2_400_000).expect("plan"),
            [143_990_000, 144_988_000, 145_986_000]
        );
        assert!(sweep_centers(2, 1, 2_400_000).is_err());
        assert!(sweep_centers(100_000_000, 400_000_000, 2_400_000).is_err());
    }

    #[test]
    fn a_window_keeps_its_blind_spot_out_of_a_narrow_range() {
        let rate = 2_400_000;
        assert_eq!(
            window_center(144_000_000, 144_900_000, rate),
            Ok(143_990_000)
        );
        assert_eq!(
            window_center(144_000_000, 146_000_000, rate),
            Ok(145_000_000)
        );
        assert!(window_center(144_000_000, 146_100_000, rate).is_err());
    }
}
