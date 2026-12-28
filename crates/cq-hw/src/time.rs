//! UTC timestamps of IQ samples (`SigMF` `core:datetime`).

use std::time::{SystemTime, UNIX_EPOCH};

use cq_dsp::IqBlock;

use crate::SdrBackend;

/// Lag of the sample clock behind the wall clock that means samples were lost.
pub const MAX_CLOCK_LAG_S: f64 = 2.0;

/// The system clock as Unix time.
pub fn now_unix_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// Where the time of a block read from a source comes from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BlockTime {
    /// Received (or synthesized) now: the reader's clock applies.
    Now,
    /// Replayed: the recorded time of the first sample, if the recording says.
    Recorded(Option<f64>),
}

/// Dates a stream of samples by counting them from the arrival of the first block.
///
/// Arrival times jitter with USB and network buffering; the sample count does not.
#[derive(Debug, Clone, Default)]
pub struct SampleClock {
    anchor_unix_s: f64,
    samples: u64,
    rate_hz: u32,
}

impl SampleClock {
    /// Forget the anchor: the next block is not contiguous with the previous one.
    pub fn reset(&mut self) {
        self.rate_hz = 0;
    }

    /// UTC time of the first of `len` samples that have just arrived.
    ///
    /// With `max_lag_s`, the clock is anchored again once it trails `now_unix_s` by more than
    /// that, which only lost samples or a stalled source can cause.
    pub fn stamp(
        &mut self,
        len: usize,
        rate_hz: u32,
        now_unix_s: f64,
        max_lag_s: Option<f64>,
    ) -> f64 {
        let fs = f64::from(rate_hz.max(1));
        let duration = len as f64 / fs;
        let mut first = self.anchor_unix_s + self.samples as f64 / fs;
        let lagging = max_lag_s.is_some_and(|max| now_unix_s - (first + duration) > max);
        if self.rate_hz != rate_hz || lagging {
            self.anchor_unix_s = now_unix_s - duration;
            self.samples = 0;
            self.rate_hz = rate_hz;
            first = self.anchor_unix_s;
        }
        self.samples += len as u64;
        first
    }

    /// UTC time of the first sample of the `block` that `source` has just returned.
    pub fn date(
        &mut self,
        source: &(impl SdrBackend + ?Sized),
        block: &IqBlock,
        max_lag_s: Option<f64>,
    ) -> Option<f64> {
        if block.discontinuity {
            self.reset();
        }
        match source.block_time() {
            BlockTime::Recorded(recorded) => recorded,
            BlockTime::Now => Some(self.stamp(
                block.samples.len(),
                block.sample_rate_hz,
                now_unix_s(),
                max_lag_s,
            )),
        }
    }
}

/// Formats Unix time as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub fn format_utc(unix_s: f64) -> String {
    let millis = (unix_s * 1_000.0).round() as i64;
    let (days, ms) = (millis.div_euclid(86_400_000), millis.rem_euclid(86_400_000));
    // Civil-from-days (proleptic Gregorian, eras of 400 years starting on 1 March).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1_000 % 60,
        ms % 1_000
    )
}

/// Parses `YYYY-MM-DDTHH:MM:SS[.fff]Z` (the `core:datetime` form used by `SigMF`) to Unix time.
pub fn parse_utc(text: &str) -> Option<f64> {
    let (date, time) = text
        .trim()
        .strip_suffix(['Z', 'z'])?
        .split_once(['T', 't', ' '])?;
    let mut d = date.splitn(3, '-').map(|p| p.parse::<i64>().ok());
    let (year, month, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time.splitn(3, ':');
    let hour: i64 = t.next()?.parse().ok()?;
    let minute: i64 = t.next()?.parse().ok()?;
    let second: f64 = t.next()?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=9_999).contains(&year)
        || !(0..24).contains(&hour)
        || !(0..60).contains(&minute)
        || !(0.0..61.0).contains(&second)
    {
        return None;
    }
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some((days * 86_400 + hour * 3_600 + minute * 60) as f64 + second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_clock_ignores_jitter_and_reanchors_after_a_gap() {
        let mut clock = SampleClock::default();
        let lag = Some(MAX_CLOCK_LAG_S);
        assert!((clock.stamp(1000, 1000, 100.0, lag) - 99.0).abs() < 1e-9);
        // Late by half a second: buffering, so the samples are still contiguous.
        assert!((clock.stamp(1000, 1000, 101.5, lag) - 100.0).abs() < 1e-9);
        // Ten seconds late: samples were lost.
        assert!((clock.stamp(1000, 1000, 112.0, lag) - 111.0).abs() < 1e-9);
        clock.reset();
        assert!((clock.stamp(500, 1000, 200.0, lag) - 199.5).abs() < 1e-9);
        // Without a lag limit (unpaced simulator) only the sample count matters.
        assert!((clock.stamp(500, 1000, 900.0, None) - 200.0).abs() < 1e-9);
    }
}
