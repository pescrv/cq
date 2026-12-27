//! Finds signals in the captured window, for the history `serve` keeps.
//!
//! One Blackman-Harris FFT is taken every 10 ms and [`AVERAGES`] of them are averaged into a
//! frame of about 160 ms. The noise floor is the 25th percentile of the usable bins, corrected
//! to the mean noise power. A signal starts in a frame whose peak bin is [`ON_DB`] above the
//! floor and lasts while it stays [`OFF_DB`] above it. It is reported after two frames, or
//! after one that reaches [`STRONG_DB`]. Silences shorter than [`HANG_MS`] do not end it.
//!
//! Never reported: anything within [`DC_GUARD_HZ`] of the centre (the DC spike of a dongle)
//! and outside the usable passband. A narrow carrier of constant level is one record however
//! long it lasts, marked `steady`: it is as likely a spur of the receiver as a transmitter.
//! Only 1 ms in 10 is looked at when the bins are 1 kHz wide, so bursts shorter than 10 ms
//! can be missed.

use cq_dsp::{SpectrumConfig, SpectrumEngine, WindowType};
use cq_engine::USABLE_PASSBAND_RATIO;
use num_complex::Complex32;

/// FFTs averaged into one frame.
pub const AVERAGES: usize = 16;
pub const ON_DB: f64 = 10.0;
pub const OFF_DB: f64 = 6.0;
pub const STRONG_DB: f64 = 15.0;
/// Half-width of the blind spot at the centre frequency.
pub const DC_GUARD_HZ: f64 = cq_engine::DC_BLIND_HZ as f64;
pub const HANG_MS: u64 = 2_000;
/// Parts of one signal closer than this are joined.
const MERGE_HZ: f64 = 8_000.0;
/// A carrier no wider than this...
const STEADY_WIDTH_HZ: f64 = 12_000.0;
/// ...whose peak stays within this many dB...
const STEADY_SPREAD_DB: f64 = 4.0;
/// ...for this long is marked steady.
const STEADY_AFTER_MS: u64 = 60_000;
/// 25th percentile of the mean of 16 exponentially distributed powers, relative to their mean.
const FLOOR_QUANTILE: f64 = 0.82;
/// Signals followed at once, and steady carriers remembered.
const MAX_TRACKS: usize = 64;
const MAX_STEADY: usize = 32;
/// Equivalent noise bandwidth of the window, in bins.
const ENBW: f64 = 2.0;

/// The state of one signal, sent again every time it changes.
#[derive(Debug, Clone, PartialEq)]
pub struct Detection {
    /// Unique within one [`Detector`].
    pub id: u64,
    pub start_ms: u64,
    pub end_ms: u64,
    pub freq_hz: u64,
    pub bandwidth_hz: u32,
    /// Strongest bin above the noise floor.
    pub snr_db: f64,
    /// Strongest power in the channel.
    pub power_dbfs: f64,
    pub ongoing: bool,
    pub steady: bool,
    /// Watching ended (retune, stop) while it was on the air, so it may have lasted longer.
    pub cut: bool,
}

#[derive(Debug, Clone)]
struct Track {
    out: Detection,
    lo_hz: f64,
    hi_hz: f64,
    frames: u32,
    reported: bool,
    /// Range of the peak level, leaving out the first frame.
    min_db: f64,
    max_db: f64,
}

struct Segment {
    lo_hz: f64,
    hi_hz: f64,
    centroid_hz: f64,
    peak_over_floor_db: f64,
    power_dbfs: f64,
}

/// Follows the signals of one centre frequency and sample rate.
pub struct Detector {
    center_hz: u64,
    rate_hz: u32,
    engine: SpectrumEngine,
    /// Samples between the starts of two FFTs.
    stride: usize,
    /// Position in the current stride.
    position: usize,
    window: Vec<Complex32>,
    power: Vec<f64>,
    averaged: usize,
    frame_start_ms: u64,
    tracks: Vec<Track>,
    steady: Vec<Track>,
    next_id: u64,
}

impl Detector {
    /// `first_id` keeps identifiers unique across the detectors of one history.
    pub fn new(center_hz: u64, rate_hz: u32, first_id: u64) -> Self {
        let fft_size = (rate_hz as usize / 1_000)
            .next_power_of_two()
            .clamp(512, 4_096);
        Self {
            center_hz,
            rate_hz,
            engine: SpectrumEngine::new(SpectrumConfig {
                fft_size,
                window: WindowType::BlackmanHarris,
                avg_alpha: 0.0,
                offset_db: 0.0,
            }),
            stride: (rate_hz as usize / 100).max(fft_size),
            position: 0,
            window: Vec::with_capacity(fft_size),
            power: vec![0.0; fft_size],
            averaged: 0,
            frame_start_ms: 0,
            tracks: Vec::new(),
            steady: Vec::new(),
            next_id: first_id,
        }
    }

    pub fn next_id(&self) -> u64 {
        self.next_id
    }

    /// Feed samples whose first one was received at `at_ms`.
    pub fn push(&mut self, samples: &[Complex32], at_ms: u64) -> Vec<Detection> {
        let fft_size = self.engine.fft_size();
        let rate = u64::from(self.rate_hz.max(1));
        let ms = move |n: usize| (n as u64 * 1_000) / rate;
        let mut changes = Vec::new();
        let mut i = 0;
        while i < samples.len() {
            if self.position < fft_size {
                let take = (fft_size - self.position).min(samples.len() - i);
                self.window.extend_from_slice(&samples[i..i + take]);
                self.position += take;
                i += take;
                if self.position == fft_size {
                    let now_ms = at_ms + ms(i);
                    if self.averaged == 0 {
                        self.frame_start_ms = now_ms.saturating_sub(ms(fft_size));
                    }
                    for (sum, db) in self
                        .power
                        .iter_mut()
                        .zip(self.engine.process_block(&self.window))
                    {
                        *sum += 10f64.powf(f64::from(*db) / 10.0);
                    }
                    self.window.clear();
                    self.averaged += 1;
                    if self.averaged == AVERAGES {
                        self.frame(now_ms, &mut changes);
                    }
                }
            } else {
                let skip = (self.stride - self.position).min(samples.len() - i);
                self.position += skip;
                i += skip;
            }
            if self.position >= self.stride {
                self.position = 0;
            }
        }
        changes
    }

    /// The receiver is about to change: end everything that is on the air.
    pub fn finish(&mut self) -> Vec<Detection> {
        let ended = self
            .tracks
            .drain(..)
            .filter(|t| t.reported)
            .map(|mut t| {
                t.out.ongoing = false;
                t.out.cut = true;
                t.out
            })
            .collect();
        self.averaged = 0;
        self.position = 0;
        self.window.clear();
        self.power.fill(0.0);
        ended
    }

    fn segments(&self) -> Vec<Segment> {
        let n = self.power.len();
        let bin_hz = f64::from(self.rate_hz) / n as f64;
        let offset = |k: usize| (k as f64 - (n / 2) as f64) * bin_hz;
        let edge = f64::from(self.rate_hz) * USABLE_PASSBAND_RATIO;
        let usable: Vec<usize> = (0..n)
            .filter(|&k| offset(k).abs() > DC_GUARD_HZ && offset(k).abs() <= edge)
            .collect();
        if usable.len() < 16 {
            return Vec::new();
        }
        let mut sorted: Vec<f64> = usable.iter().map(|&k| self.power[k]).collect();
        let quarter = sorted.len() / 4;
        let (_, value, _) = sorted.select_nth_unstable_by(quarter, f64::total_cmp);
        // An all-zero input has no floor and no signals.
        let floor = (*value / AVERAGES as f64 / FLOOR_QUANTILE).max(1e-20);
        let off = floor * 10f64.powf(OFF_DB / 10.0);

        // Runs of bins above the lower threshold. The blind spot does not split a signal.
        let merge = (MERGE_HZ / bin_hz).ceil() as usize;
        let mut runs: Vec<Vec<usize>> = Vec::new();
        let mut last: Option<usize> = None;
        for (at, &k) in usable.iter().enumerate() {
            if self.power[k] / AVERAGES as f64 <= off {
                continue;
            }
            match (last, runs.last_mut()) {
                (Some(before), Some(run)) if at - before <= merge + 1 => run.push(k),
                _ => runs.push(vec![k]),
            }
            last = Some(at);
        }
        runs.iter()
            .map(|run| {
                let (mut peak, mut sum, mut moment) = (0.0f64, 0.0, 0.0);
                for &k in run {
                    let p = self.power[k] / AVERAGES as f64;
                    peak = peak.max(p);
                    sum += p;
                    moment += p * offset(k);
                }
                Segment {
                    lo_hz: offset(run[0]) - bin_hz / 2.0,
                    hi_hz: offset(run[run.len() - 1]) + bin_hz / 2.0,
                    centroid_hz: moment / sum,
                    peak_over_floor_db: 10.0 * (peak / floor).log10(),
                    power_dbfs: 10.0 * (sum / ENBW).log10(),
                }
            })
            .collect()
    }

    fn frame(&mut self, now_ms: u64, changes: &mut Vec<Detection>) {
        let start_ms = self.frame_start_ms;
        let segments = self.segments();
        self.power.fill(0.0);
        self.averaged = 0;

        let mut seen = vec![false; self.tracks.len()];
        // Matched against where each signal was before this frame: one that splits in a fade
        // is still one signal.
        let before: Vec<(f64, f64)> = self.tracks.iter().map(|t| (t.lo_hz, t.hi_hz)).collect();
        for segment in segments {
            let overlaps = |(lo, hi): (f64, f64)| {
                segment.lo_hz <= hi + MERGE_HZ / 2.0 && segment.hi_hz >= lo - MERGE_HZ / 2.0
            };
            let close = |t: &Track| overlaps((t.lo_hz, t.hi_hz));
            let known = before
                .iter()
                .position(|&range| overlaps(range))
                .or_else(|| self.tracks.iter().position(close));
            if let Some(i) = known {
                let track = &mut self.tracks[i];
                if seen[i] {
                    track.lo_hz = track.lo_hz.min(segment.lo_hz);
                    track.hi_hz = track.hi_hz.max(segment.hi_hz);
                } else {
                    seen[i] = true;
                    track.frames += 1;
                    track.lo_hz = segment.lo_hz;
                    track.hi_hz = segment.hi_hz;
                    let level = segment.peak_over_floor_db;
                    track.min_db = track.min_db.min(level);
                    track.max_db = track.max_db.max(level);
                }
                update(&mut track.out, &segment, self.center_hz, now_ms);
                continue;
            }
            if segment.peak_over_floor_db < ON_DB || self.tracks.len() >= MAX_TRACKS {
                continue;
            }
            // A steady carrier that faded and came back is still the same record.
            let track = if let Some(i) = self.steady.iter().position(close) {
                let mut track = self.steady.swap_remove(i);
                track.lo_hz = segment.lo_hz;
                track.hi_hz = segment.hi_hz;
                update(&mut track.out, &segment, self.center_hz, now_ms);
                track.out.ongoing = true;
                track
            } else {
                let mut out = Detection {
                    id: self.next_id,
                    start_ms,
                    end_ms: now_ms,
                    freq_hz: 0,
                    bandwidth_hz: 0,
                    snr_db: f64::MIN,
                    power_dbfs: f64::MIN,
                    ongoing: true,
                    steady: false,
                    cut: false,
                };
                self.next_id += 1;
                update(&mut out, &segment, self.center_hz, now_ms);
                Track {
                    out,
                    lo_hz: segment.lo_hz,
                    hi_hz: segment.hi_hz,
                    frames: 1,
                    reported: false,
                    min_db: f64::MAX,
                    max_db: f64::MIN,
                }
            };
            self.tracks.push(track);
            seen.push(true);
        }

        let mut i = 0;
        self.tracks.retain_mut(|track| {
            let present = seen[i];
            i += 1;
            if present {
                track.reported |= track.frames >= 2 || track.out.snr_db >= STRONG_DB;
                track.out.steady = track.out.end_ms - track.out.start_ms >= STEADY_AFTER_MS
                    && f64::from(track.out.bandwidth_hz) <= STEADY_WIDTH_HZ
                    && track.max_db - track.min_db <= STEADY_SPREAD_DB;
                if track.reported {
                    changes.push(track.out.clone());
                }
                return true;
            }
            if now_ms.saturating_sub(track.out.end_ms) < HANG_MS {
                return true;
            }
            if track.reported {
                track.out.ongoing = false;
                changes.push(track.out.clone());
                if track.out.steady {
                    if self.steady.len() >= MAX_STEADY {
                        self.steady.remove(0);
                    }
                    self.steady.push(track.clone());
                }
            }
            false
        });
    }
}

fn update(out: &mut Detection, segment: &Segment, center_hz: u64, now_ms: u64) {
    out.end_ms = now_ms;
    // Frequency and width are those of the strongest moment.
    if segment.peak_over_floor_db > out.snr_db {
        out.snr_db = segment.peak_over_floor_db;
        out.freq_hz = (center_hz as f64 + segment.centroid_hz).round().max(0.0) as u64;
    }
    out.bandwidth_hz = out
        .bandwidth_hz
        .max((segment.hi_hz - segment.lo_hz).round() as u32);
    out.power_dbfs = out.power_dbfs.max(segment.power_dbfs);
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;
    use std::f64::consts::TAU;

    use super::*;

    const CENTER: u64 = 145_000_000;

    /// Deterministic white Gaussian noise of RMS `amp`, quantized like an 8-bit receiver.
    pub(crate) struct Noise(u64);

    impl Noise {
        pub(crate) fn new(seed: u64) -> Self {
            Self(seed | 1)
        }

        fn uniform(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }

        pub(crate) fn sample(&mut self, amp: f64) -> Complex32 {
            let r = amp * (-self.uniform().max(1e-300).ln()).sqrt();
            let (s, c) = (TAU * self.uniform()).sin_cos();
            Complex32::new((r * c) as f32, (r * s) as f32)
        }
    }

    fn quantize(v: Complex32) -> Complex32 {
        let q = |x: f32| (x * 127.5).round().clamp(-127.0, 127.0) / 127.5;
        Complex32::new(q(v.re), q(v.im))
    }

    /// Runs `seconds` of `signal(sample)` plus noise through a detector, keeping the last
    /// state of every record.
    fn run(
        rate: u32,
        seconds: f64,
        noise: f64,
        mut signal: impl FnMut(u64) -> Complex32,
    ) -> Vec<Detection> {
        let mut detector = Detector::new(CENTER, rate, 1);
        let mut rng = Noise::new(7);
        let mut records = BTreeMap::new();
        let block = (rate / 100) as usize;
        let mut iq = vec![Complex32::default(); block];
        for b in 0..(seconds * 100.0) as u64 {
            for (i, v) in iq.iter_mut().enumerate() {
                *v = quantize(signal(b * block as u64 + i as u64) + rng.sample(noise));
            }
            for d in detector.push(&iq, b * 10) {
                records.insert(d.id, d);
            }
        }
        for d in detector.finish() {
            records.insert(d.id, d);
        }
        records.into_values().collect()
    }

    fn tone(rate: u32, offset_hz: f64, amp: f64) -> impl FnMut(u64) -> Complex32 {
        move |n| {
            let phase = TAU * (offset_hz * n as f64 / f64::from(rate)).fract();
            Complex32::new((amp * phase.cos()) as f32, (amp * phase.sin()) as f32)
        }
    }

    #[test]
    fn noise_alone_and_the_dc_spike_are_not_signals() {
        // 2000 frames (320 s of signal time) at 204.8 kS/s, where every sample is analysed.
        let found = run(204_800, 320.0, 0.05, |_| Complex32::default());
        assert_eq!(found, Vec::new(), "noise");
        let found = run(2_048_000, 30.0, 0.02, |_| Complex32::new(0.3, -0.2));
        assert_eq!(found, Vec::new(), "DC spike");
        let found = run(2_048_000, 10.0, 0.0, |_| Complex32::default());
        assert_eq!(found, Vec::new(), "silence");
    }

    #[test]
    fn impulse_noise_is_not_a_signal() {
        let mut rng = Noise::new(99);
        // A 20 us broadband spike about every 30 ms.
        let found = run(240_000, 60.0, 0.02, move |n| {
            if n % 7_001 < 5 {
                rng.sample(0.5)
            } else {
                Complex32::default()
            }
        });
        assert_eq!(found, Vec::new());
    }

    #[test]
    fn a_burst_is_reported_with_its_frequency_start_and_duration() {
        let rate = 2_048_000;
        let mut carrier = tone(rate, 200_000.0, 0.05);
        let on = u64::from(rate)..u64::from(rate) * 5 / 2;
        let found = run(rate, 6.0, 0.02, |n| {
            if on.contains(&n) {
                carrier(n)
            } else {
                Complex32::default()
            }
        });
        assert_eq!(found.len(), 1, "{found:?}");
        let d = &found[0];
        assert!(d.freq_hz.abs_diff(CENTER + 200_000) <= 1_000, "{d:?}");
        assert!(d.start_ms.abs_diff(1_000) <= 200, "{d:?}");
        assert!((d.end_ms - d.start_ms).abs_diff(1_500) <= 320, "{d:?}");
        // 0.05 in amplitude is -26 dBFS.
        assert!((d.power_dbfs + 26.0).abs() < 1.5, "{d:?}");
        assert!(!d.ongoing && !d.steady && !d.cut, "{d:?}");
    }

    #[test]
    fn a_weak_signal_is_found_down_to_the_stated_threshold() {
        let rate = 204_800;
        // Noise 0.05 RMS over 512 bins; the window spreads a carrier over about 2 of them.
        // Peak bin over floor = SNR in the whole band + 10 log10(512 / 2).
        let amp = |peak_db: f64| 0.05 * 10f64.powf((peak_db - 24.1) / 20.0);
        let found = run(rate, 5.0, 0.05, tone(rate, 30_000.0, amp(16.0)));
        assert_eq!(found.len(), 1, "16 dB: {found:?}");
        let found = run(rate, 5.0, 0.05, tone(rate, 30_000.0, amp(4.0)));
        assert_eq!(found, Vec::new(), "4 dB");
    }

    #[test]
    fn a_fixed_spur_is_one_steady_record_however_long_it_lasts() {
        let rate = 204_800;
        // Strong, and only just over the threshold where its level wanders the most.
        let weak = 0.05 * 10f64.powf((12.0 - 24.1) / 20.0);
        for amp in [0.05, weak] {
            let found = run(rate, 200.0, 0.05, tone(rate, -43_000.0, amp));
            assert_eq!(found.len(), 1, "{amp}: {found:?}");
            assert!(found[0].steady && found[0].cut, "{amp}: {found:?}");
            assert!(found[0].end_ms - found[0].start_ms > 190_000);
        }
    }

    /// Longer than the unit tests, for the figures in the report. Run in release with
    /// `--ignored --nocapture`.
    #[test]
    #[ignore = "measurement"]
    fn measure_false_positives_and_cpu() {
        for (rate, seconds) in [(204_800, 3_600.0), (2_048_000, 600.0)] {
            for noise in [0.005, 0.05, 0.3] {
                let found = run(rate, seconds, noise, |_| Complex32::new(0.2, 0.1));
                println!(
                    "{rate} S/s, noise {noise}, {seconds} s: {} records",
                    found.len()
                );
            }
        }
        let mut rng = Noise::new(3);
        let iq: Vec<Complex32> = (0..20_480).map(|_| rng.sample(0.05)).collect();
        let mut detector = Detector::new(CENTER, 2_048_000, 1);
        let started = std::time::Instant::now();
        for block in 0..60_000 {
            detector.push(&iq, block * 10);
        }
        println!("600 s of 2.048 MS/s took {:?}", started.elapsed());
    }

    #[test]
    fn a_broadcast_fm_station_is_one_record_not_many() {
        let rate = 2_048_000;
        let mut phase = 0.0f64;
        let found = run(rate, 20.0, 0.02, move |n| {
            let t = n as f64 / f64::from(rate);
            // 75 kHz deviation by two audio tones.
            let audio = 0.6 * (TAU * 1_000.0 * t).sin() + 0.4 * (TAU * 3_700.0 * t).sin();
            phase += TAU * (300_000.0 + 75_000.0 * audio) / f64::from(rate);
            Complex32::new(0.3 * phase.cos() as f32, 0.3 * phase.sin() as f32)
        });
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].freq_hz.abs_diff(CENTER + 300_000) < 60_000,
            "{found:?}"
        );
        assert!(found[0].bandwidth_hz > 100_000 && !found[0].steady);
    }

    /// What the detector reports on a recording: `CQ_DETECT_IQ=file.cu8 CQ_DETECT_RATE=1024000`.
    #[test]
    #[ignore = "measurement"]
    fn measure_a_recording() {
        let Ok(path) = std::env::var("CQ_DETECT_IQ") else {
            return;
        };
        let rate: u32 = std::env::var("CQ_DETECT_RATE").unwrap().parse().unwrap();
        let bytes = std::fs::read(path).unwrap();
        let mut detector = Detector::new(CENTER, rate, 1);
        let mut records = BTreeMap::new();
        for (b, chunk) in bytes.chunks((rate / 100) as usize * 2).enumerate() {
            let iq: Vec<Complex32> = chunk
                .chunks_exact(2)
                .map(|c| {
                    let v = |x: u8| (f32::from(x) - 127.5) / 127.5;
                    Complex32::new(v(c[0]), v(c[1]))
                })
                .collect();
            for d in detector.push(&iq, b as u64 * 10) {
                records.insert(d.id, d);
            }
        }
        for d in detector.finish() {
            records.insert(d.id, d);
        }
        println!(
            "{} s, {} records",
            bytes.len() / 2 / rate as usize,
            records.len()
        );
        for d in records.values().take(40) {
            println!(
                "  t={:.1}s for {:.1}s at {:+} Hz, {} Hz wide, {:.1} dB{}",
                d.start_ms as f64 / 1000.0,
                (d.end_ms - d.start_ms) as f64 / 1000.0,
                d.freq_hz as i64 - CENTER as i64,
                d.bandwidth_hz,
                d.snr_db,
                if d.steady { " steady" } else { "" }
            );
        }
    }

    #[test]
    fn a_signal_that_splits_in_a_fade_is_still_one() {
        let rate = 204_800;
        let mut low = tone(rate, 20_000.0, 0.05);
        let mut high = tone(rate, 60_000.0, 0.05);
        // Three carriers close enough together to be one, and then without the middle one.
        let mut parts: Vec<Box<dyn FnMut(u64) -> Complex32>> = Vec::new();
        for offset in (20..=60).step_by(4) {
            parts.push(Box::new(tone(rate, f64::from(offset) * 1_000.0, 0.02)));
        }
        let found = run(rate, 6.0, 0.02, move |n| {
            if n < u64::from(rate) * 3 {
                parts.iter_mut().map(|p| p(n)).sum()
            } else {
                low(n) + high(n)
            }
        });
        assert_eq!(found.len(), 1, "{found:?}");
    }

    /// NFM (3 kHz peak deviation) of a mono PCM16 WAV, placed at `offset_hz`.
    fn fm_modulate(wav: &[u8], rate: u32, offset_hz: f64) -> (Vec<Complex32>, f64) {
        let audio_rate = u32::from_le_bytes(wav[24..28].try_into().unwrap());
        let data = wav.windows(4).position(|w| w == b"data").expect("data") + 8;
        let audio: Vec<f64> = wav[data..]
            .chunks_exact(2)
            .map(|c| f64::from(i16::from_le_bytes([c[0], c[1]])) / 32_768.0)
            .collect();
        let seconds = audio.len() as f64 / f64::from(audio_rate);
        let mut phase = 0.0f64;
        let iq = (0..(seconds * f64::from(rate)) as usize)
            .map(|n| {
                let a = audio[n * audio_rate as usize / rate as usize];
                phase += TAU * (offset_hz + 3_000.0 * a) / f64::from(rate);
                Complex32::new(0.1 * phase.cos() as f32, 0.1 * phase.sin() as f32)
            })
            .collect();
        (iq, seconds)
    }

    #[test]
    fn packets_from_independent_generators_are_found_once_on_their_channel() {
        for (name, wav) in [
            (
                "gen_packets APRS",
                &include_bytes!("../tests/fixtures/aprs_gen_packets.wav")[..],
            ),
            (
                "POCSAG",
                &include_bytes!("../tests/fixtures/pocsag.wav")[..],
            ),
        ] {
            let rate = 240_000;
            let (iq, seconds) = fm_modulate(wav, rate, -50_000.0);
            let found = run(rate, seconds + 4.0, 0.02, |n| {
                let at = n.checked_sub(u64::from(rate) * 2);
                at.and_then(|i| iq.get(i as usize))
                    .copied()
                    .unwrap_or_default()
            });
            assert_eq!(found.len(), 1, "{name}: {found:?}");
            let d = &found[0];
            assert!(
                d.freq_hz.abs_diff(CENTER - 50_000) <= 2_000,
                "{name}: {d:?}"
            );
            assert!(d.start_ms.abs_diff(2_000) <= 300, "{name}: {d:?}");
        }
    }

    #[test]
    fn nothing_near_the_centre_or_the_band_edges_is_reported() {
        let rate = 204_800;
        for offset in [3_000.0, -3_000.0, 95_000.0] {
            let found = run(rate, 3.0, 0.02, tone(rate, offset, 0.2));
            assert_eq!(found, Vec::new(), "{offset} Hz");
        }
    }
}
