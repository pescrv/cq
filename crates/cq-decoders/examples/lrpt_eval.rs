//! Decodes a raw IQ file with the Meteor LRPT decoder and compares the frames with a reference.
//!
//! `lrpt_eval <file> <cu8|cs8|cs16|cf32> <sample rate> <signal offset Hz> [reference.cadu]`

use std::collections::HashSet;

use cq_decoders::meteor_lrpt::{MeteorLrptDecoder, OqpskDemodConfig, OqpskDemodulator};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [file, format, rate, offset, reference @ ..] = args.as_slice() else {
        eprintln!(
            "usage: lrpt_eval <file> <cu8|cs8|cs16|cf32> <rate> <offset Hz> [reference.cadu]"
        );
        std::process::exit(2);
    };
    let raw = std::fs::read(file).expect("read input");
    let values: Vec<f32> = match format.as_str() {
        "cu8" => raw
            .iter()
            .map(|&b| (f32::from(b) - 127.5) / 128.0)
            .collect(),
        "cs8" => raw.iter().map(|&b| f32::from(b as i8) / 128.0).collect(),
        "cs16" => raw
            .chunks_exact(2)
            .map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0)
            .collect(),
        "cf32" => raw
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect(),
        other => panic!("unknown format {other}"),
    };
    let rate: u32 = rate.parse().expect("sample rate");
    let step = std::f64::consts::TAU * offset.parse::<f64>().expect("offset") / f64::from(rate);
    let iq: Vec<f32> = values
        .chunks_exact(2)
        .enumerate()
        .flat_map(|(n, p)| {
            let (s, c) = (step * n as f64).sin_cos();
            let (s, c) = (s as f32, c as f32);
            [p[0] * c + p[1] * s, p[1] * c - p[0] * s]
        })
        .collect();

    let spec = cq_decoders::DecoderRegistry
        .get("meteor-lrpt")
        .expect("spec");
    let mut decoder = MeteorLrptDecoder::new(spec.clone());
    let mut demod = OqpskDemodulator::new(OqpskDemodConfig {
        sample_rate_hz: rate,
        ..OqpskDemodConfig::default()
    });
    let mut frames = Vec::new();
    for block in iq.chunks(rate as usize / 10 * 2) {
        let soft = demod.push_iq(block);
        frames.extend(decoder.process_serial(&soft, demod.symbol_rate(), false).0);
    }
    println!(
        "rate {:?}, offset {:.1?} Hz, lock {:.3}",
        demod.symbol_rate(),
        demod.carrier_offset_hz(),
        demod.lock_metric()
    );
    let soft = demod.flush();
    frames.extend(decoder.process_serial(&soft, demod.symbol_rate(), true).0);
    frames.retain(|f| f.rs_stats.is_valid());
    let counters: Vec<u32> = frames.iter().map(|f| f.counter).collect();
    println!("counters {:?}..{:?}", counters.first(), counters.last());
    println!("{} good frames, {:?}", frames.len(), decoder.stats());
    if let [reference] = reference {
        let reference = std::fs::read(reference).expect("read reference");
        // Not compared: the parity, which SatDump leaves uncorrected, and the five spare bits
        // before the first header pointer, which `CaduFrame` does not keep.
        let comparable = |vcdu: &[u8]| {
            let mut vcdu = vcdu.to_vec();
            vcdu[8] &= 7;
            vcdu
        };
        let known: HashSet<Vec<u8>> = reference
            .chunks_exact(1024)
            .map(|c| comparable(&c[4..896]))
            .collect();
        let ours: HashSet<Vec<u8>> = frames.iter().map(|f| comparable(&f.to_vcdu())).collect();
        let common = ours.iter().filter(|f| known.contains(*f)).count();
        println!(
            "{common} of {} reference frames, {} unknown",
            known.len(),
            ours.len() - common
        );
    }
}
