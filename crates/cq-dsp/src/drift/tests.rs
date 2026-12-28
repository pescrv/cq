//! Detection and false-alarm rates on synthetic carriers in white Gaussian noise.
//!
//! `cargo test -p cq-dsp weak_signal_study -- --ignored --nocapture` prints the full table.

#![allow(
    clippy::many_single_char_names,
    clippy::large_stack_arrays,
    clippy::cast_lossless
)]

use std::f64::consts::TAU;

use super::*;

const FS: f64 = 4096.0;
const SECONDS: f64 = 120.0;
const SPAN_HZ: f64 = 400.0;

struct Rng(u64);

impl Rng {
    fn uniform(&mut self) -> f64 {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Complex Gaussian noise of unit power.
    fn noise(&mut self) -> Complex32 {
        let r = (-(1.0 - self.uniform()).ln()).sqrt();
        let (s, c) = (TAU * self.uniform()).sin_cos();
        Complex32::new((r * c) as f32, (r * s) as f32)
    }
}

#[derive(Clone, Copy)]
struct Carrier {
    cn0_db_hz: f64,
    offset_hz: f64,
    drift_hz_per_s: f64,
}

/// Unit noise power per sample, so `N0 = 1 / FS`.
fn capture(rng: &mut Rng, carrier: Option<Carrier>) -> Vec<Complex32> {
    let mut samples: Vec<Complex32> = (0..(FS * SECONDS) as usize).map(|_| rng.noise()).collect();
    if let Some(c) = carrier {
        let amp = (10f64.powf(c.cn0_db_hz / 10.0) / FS).sqrt();
        let start = TAU * rng.uniform();
        for (i, s) in samples.iter_mut().enumerate() {
            let t = i as f64 / FS;
            let phase = start + TAU * (c.offset_hz * t + 0.5 * c.drift_hz_per_s * t * t);
            *s += Complex32::new((amp * phase.cos()) as f32, (amp * phase.sin()) as f32);
        }
    }
    samples
}

fn search(samples: &[Complex32], max_drift: f64, pfa: f64) -> DriftReport {
    let mut search = DriftSearch::new(DriftSearchConfig {
        sample_rate_hz: FS,
        bin_hz: Some(1.0),
        span_center_hz: 300.0,
        span_hz: SPAN_HZ,
        max_drift_hz_per_s: max_drift,
        false_alarm_probability: pfa,
    })
    .unwrap();
    for chunk in samples.chunks(1000) {
        search.push(chunk).unwrap();
    }
    search.finish().unwrap()
}

/// A carrier at a random place between bins and drift steps.
fn random_carrier(rng: &mut Rng, cn0_db_hz: f64, drift: f64) -> Carrier {
    Carrier {
        cn0_db_hz,
        offset_hz: 280.0 + 40.0 * rng.uniform(),
        drift_hz_per_s: drift * (0.9 + 0.1 * rng.uniform()),
    }
}

/// Found, and where it was put.
fn detected(report: &DriftReport, c: Carrier) -> bool {
    let mid = |offset: f64, drift: f64| offset + drift * SECONDS / 2.0;
    report.found
        && (mid(report.offset_hz, report.drift_hz_per_s) - mid(c.offset_hz, c.drift_hz_per_s)).abs()
            < 3.0
}

#[test]
fn noise_tail_matches_closed_forms() {
    for (n, x) in [
        (1usize, 0.3f64),
        (1, 20.0),
        (2, 1.0),
        (2, 9.0),
        (5, 3.0),
        (5, 30.0),
    ] {
        let mut term = 1.0;
        let mut sum = 1.0;
        for i in 1..n {
            term *= x / i as f64;
            sum += term;
        }
        let exact = (-x + sum.ln()).exp();
        assert!(
            (ln_noise_tail(n, x).exp() / exact - 1.0).abs() < 1e-9,
            "{n} {x}"
        );
    }
    let x = tail_quantile(120, 1e-6);
    assert!((ln_noise_tail(120, x).exp() / 1e-6 - 1.0).abs() < 1e-6);
    assert!((detection_probability(120, 0.0, x) / 1e-6 - 1.0).abs() < 1e-6);
}

#[test]
fn finds_a_drifting_carrier_that_plain_averaging_misses() {
    let mut rng = Rng(1);
    let carrier = Carrier {
        cn0_db_hz: 1.0,
        offset_hz: 291.3,
        drift_hz_per_s: -0.43,
    };
    let samples = capture(&mut rng, Some(carrier));
    let found = search(&samples, 1.0, 1e-3);
    assert!(detected(&found, carrier), "{found:?}");
    assert!((found.drift_hz_per_s + 0.43).abs() < 0.015, "{found:?}");
    assert!((found.offset_hz - 291.3).abs() < 1.0, "{found:?}");
    // Scalloping and drift steps cost up to about a decibel, noise adds some scatter.
    let level = found.cn0_db_hz.unwrap();
    assert!((-1.0..=2.5).contains(&level), "{found:?}");
    assert!(found.false_alarm_probability < 1e-6, "{found:?}");

    let plain = search(&samples, 0.0, 1e-3);
    assert!(!plain.found, "{plain:?}");
}

#[test]
fn reports_nothing_in_noise_and_how_weak_it_could_have_seen() {
    let mut rng = Rng(2);
    let trials = 40;
    let alarms = (0..trials)
        .filter(|_| search(&capture(&mut rng, None), 1.0, 0.1).found)
        .count();
    // The stated probability is 0.1 per search and pessimistic.
    assert!(alarms <= 6, "{alarms} false alarms in {trials}");

    let quiet = search(&capture(&mut rng, None), 1.0, 1e-3);
    assert!(
        !quiet.found && quiet.false_alarm_probability > 0.001,
        "{quiet:?}"
    );

    let limit = quiet.limit_cn0_db_hz;
    let hits = (0..20)
        .filter(|_| {
            let carrier = random_carrier(&mut rng, limit, 0.5);
            detected(
                &search(&capture(&mut rng, Some(carrier)), 1.0, 1e-3),
                carrier,
            )
        })
        .count();
    assert!(hits >= 17, "{hits}/20 found at the stated limit {limit}");
}

#[test]
fn a_dc_spike_and_a_sloping_floor_are_not_signals() {
    let mut rng = Rng(3);
    let mut samples = capture(&mut rng, None);
    // A first difference tilts the noise floor, then a large constant offset.
    let mut previous = Complex32::default();
    for s in &mut samples {
        let now = *s;
        *s = now - previous * 0.7 + Complex32::new(3.0, -2.0);
        previous = now;
    }
    for center in [0.0, 1500.0] {
        let mut search = DriftSearch::new(DriftSearchConfig {
            sample_rate_hz: FS,
            bin_hz: Some(1.0),
            span_center_hz: center,
            span_hz: SPAN_HZ,
            max_drift_hz_per_s: 0.5,
            false_alarm_probability: 1e-3,
        })
        .unwrap();
        search.push(&samples).unwrap();
        let report = search.finish().unwrap();
        assert!(!report.found, "{center}: {report:?}");
    }
}

#[test]
fn a_strong_signal_outside_the_span_does_not_leak_into_it() {
    let mut rng = Rng(5);
    for offset_hz in [1000.0, 1000.37, -700.5] {
        let carrier = Carrier {
            cn0_db_hz: 70.0,
            offset_hz,
            drift_hz_per_s: 0.0,
        };
        let report = search(&capture(&mut rng, Some(carrier)), 0.5, 1e-3);
        assert!(!report.found, "{offset_hz}: {report:?}");
    }
}

#[test]
fn refuses_what_it_cannot_search() {
    let base = DriftSearchConfig {
        sample_rate_hz: FS,
        bin_hz: Some(1.0),
        span_center_hz: 0.0,
        span_hz: 400.0,
        max_drift_hz_per_s: 1.0,
        false_alarm_probability: 1e-3,
    };
    let outside = DriftSearchConfig {
        span_center_hz: 2000.0,
        ..base
    };
    assert!(DriftSearch::new(outside).is_err());
    let smeared = DriftSearchConfig {
        bin_hz: Some(0.5),
        ..base
    };
    assert!(DriftSearch::new(smeared).is_err());
    let mut short = DriftSearch::new(base).unwrap();
    short.push(&[Complex32::new(0.1, 0.1); 8192]).unwrap();
    assert!(short.finish().is_err(), "two frames are not enough");
    let long = DriftSearch::new(base).unwrap();
    assert!(long.check_duration(600.0).is_ok());
    assert!(long.check_duration(3.0).is_err());
    assert!(long.check_duration(1.0e6).is_err());
    let mut silent = DriftSearch::new(base).unwrap();
    assert!(silent.push(&[Complex32::default(); 8192]).is_err());
}

#[test]
#[ignore = "study, about a quarter of an hour"]
fn weak_signal_study() {
    const TRIALS: usize = 200;
    let mut rng = Rng(4);

    println!("false alarms in {} noise-only searches:", 5 * TRIALS);
    let noise: Vec<_> = (0..5 * TRIALS).map(|_| capture(&mut rng, None)).collect();
    for drift in [0.0, 1.0] {
        let pfas: Vec<f64> = noise
            .iter()
            .map(|s| search(s, drift, 0.5).false_alarm_probability)
            .collect();
        for stated in [0.3, 0.1, 0.03, 0.01] {
            let got = pfas.iter().filter(|&&p| p <= stated).count() as f64 / pfas.len() as f64;
            println!("  max drift {drift}: stated {stated:<5} measured {got:.3}");
        }
    }

    let (one, plain) = (search(&noise[0], 1.0, 1e-3), search(&noise[0], 0.0, 1e-3));
    let n = one.frames;
    let ideal =
        |cells: u64, snr: f64| detection_probability(n, snr, tail_quantile(n, 1e-3 / cells as f64));
    println!(
        "pfa 1e-3, {n} frames of 1 Hz, cells: drift {} plain {}, stated limit {:.2} dB-Hz",
        one.cells, plain.cells, one.limit_cn0_db_hz
    );
    for drift in [0.0, 0.02, 0.1, 0.5] {
        println!("drift {drift} Hz/s: C/N0, found with drift search, plain, ideal theory");
        for cn0 in [
            -8.0, -7.0, -6.0, -5.0, -4.0, -3.0, -2.0, -1.0, 1.0, 3.0, 6.0,
        ] {
            let (mut a, mut b, mut level) = (0, 0, 0.0);
            for _ in 0..TRIALS {
                let c = random_carrier(&mut rng, cn0, drift);
                let samples = capture(&mut rng, Some(c));
                let r = search(&samples, 1.0, 1e-3);
                if detected(&r, c) {
                    a += 1;
                    level += r.cn0_db_hz.unwrap();
                }
                b += usize::from(detected(&search(&samples, 0.0, 1e-3), c));
            }
            println!(
                "  {cn0:>5} {:>6.2} {:>6.2} {:>6.2}   level {:.2}",
                a as f64 / TRIALS as f64,
                b as f64 / TRIALS as f64,
                ideal(one.cells, 10f64.powf(cn0 / 10.0)),
                level / f64::from(a.max(1))
            );
        }
    }
}
