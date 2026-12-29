use super::*;

const FS: u32 = 2_048_000;

fn tone(freq_hz: f64, fs: u32, n: usize) -> Vec<Complex32> {
    let mut osc = Rotator::new(freq_hz, f64::from(fs));
    (0..n).map(|_| osc.next()).collect()
}

fn power_db(x: &[Complex32]) -> f64 {
    let p = x.iter().map(|s| f64::from(s.norm_sqr())).sum::<f64>() / x.len() as f64;
    10.0 * p.max(1.0e-20).log10()
}

#[test]
fn channelizer_keeps_the_channel_and_rejects_everything_else() {
    const SAMPLES: u32 = 60_000;
    for (rate, bw) in [
        (48_000, 18_000.0),
        (24_000, 14_000.0),
        (12_000, 3_000.0),
        (62_400, 46_000.0),
    ] {
        for offset in [0.0, -612_345.0] {
            let level = |delta: f64| {
                let mut ch = Channelizer::new(FS, offset, bw, rate);
                let mut out = Vec::new();
                ch.process(&tone(offset + delta, FS, SAMPLES as usize), &mut out);
                assert!(
                    (out.len() as f64 - f64::from(SAMPLES) * f64::from(rate) / f64::from(FS)).abs()
                        < 200.0
                );
                power_db(&out[out.len() / 2..])
            };
            for inside in [0.0, 0.45 * bw, -0.45 * bw] {
                assert!(
                    level(inside).abs() < 0.2,
                    "{rate} {offset} {inside}: {}",
                    level(inside)
                );
            }
            // Including tones that would fold onto the channel at the output rate.
            let out = f64::from(rate);
            for outside in [out, -out, 2.0 * out + 100.0, 0.85 * bw, 301_000.0] {
                assert!(
                    level(outside) < -60.0,
                    "{rate} {offset} {outside}: {}",
                    level(outside)
                );
            }
        }
    }
}

#[test]
fn exact_phases_match_interpolation_and_ignore_block_sizes() {
    // 5/3, 125/64 and a downward 3/5: a few phases each.
    for (rate, out_rate) in [
        (2_400_000_u32, 4_000_000_u32),
        (2_048_000, 4_000_000),
        (4_000_000, 2_400_000),
    ] {
        let iq = tone(300_000.0, rate, 30_000);
        let run = |exact: bool, block: usize| {
            let mut ch = Channelizer::new(rate, 0.0, 1_800_000.0, out_rate);
            if exact {
                ch = ch.exact_phases();
            }
            let mut out = Vec::new();
            for chunk in iq.chunks(block) {
                ch.process(chunk, &mut out);
            }
            out
        };
        let whole = run(true, iq.len());
        for block in [1, 7, 4_096] {
            assert_eq!(whole, run(true, block), "{rate}->{out_rate} block {block}");
        }
        let interpolated = run(false, iq.len());
        assert!(whole.len().abs_diff(interpolated.len()) <= 1);
        let error: Vec<_> = whole
            .iter()
            .zip(&interpolated)
            .map(|(a, b)| a - b)
            .collect();
        let relative = power_db(&error) - power_db(&interpolated);
        assert!(relative < -60.0, "{rate}->{out_rate}: {relative:.1} dB");
    }
}

#[test]
fn exact_phases_leave_other_ratios_alone() {
    let iq = tone(300_000.0, 2_400_001, 30_000);
    let ch = || Channelizer::new(2_400_001, 0.0, 1_800_000.0, 4_000_000);
    let (mut plain, mut exact) = (Vec::new(), Vec::new());
    ch().process(&iq, &mut plain);
    ch().exact_phases().process(&iq, &mut exact);
    assert_eq!(plain, exact);
}
