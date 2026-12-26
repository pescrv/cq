//! Scores the FT8 decoder on WAV files made by an independent generator (WSJT-X `ft8sim`).
//!
//! ```text
//! ft8sim "CQ K1ABC FN42" 1500 0 0 0 100 -18
//! cargo run --release -p cq-decoders --example ft8_eval -- "CQ K1ABC FN42" 000000_*.wav
//! ```
//!
//! Prints how many files contained the expected message, the reported SNR of those hits, and how
//! many other (therefore false) messages came out. Pass `-` as the message for noise-only files.

use std::time::{Duration, Instant};

use cq_decoders::ft8::Ft8Decoder;
use cq_decoders::DecoderRegistry;

/// Reads 16-bit mono PCM from a canonical RIFF/WAVE file.
fn read_wav(path: &str) -> Result<(Vec<f32>, u32), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let u32_at = |i: usize| -> Option<u32> {
        let b = bytes.get(i..i + 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let bad = || format!("{path}: not a 16-bit mono PCM WAV file");
    if bytes.get(..4) != Some(b"RIFF") || bytes.get(20..24) != Some(&[1, 0, 1, 0]) {
        return Err(bad());
    }
    let rate = u32_at(24).ok_or_else(bad)?;
    let mut pos = 12;
    while let Some(size) = u32_at(pos + 4) {
        let start = pos + 8;
        if &bytes[pos..pos + 4] == b"data" {
            let end = (start + size as usize).min(bytes.len());
            let samples = bytes[start..end]
                .chunks_exact(2)
                .map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0)
                .collect();
            return Ok((samples, rate));
        }
        pos = start + size as usize + (size as usize & 1);
    }
    Err(bad())
}

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let expected = args.next().ok_or("usage: ft8_eval MESSAGE FILE...")?;
    let files: Vec<String> = args.collect();
    let spec = DecoderRegistry.get("ft8").ok_or("no ft8 spec")?.clone();
    let mut decoder = Ft8Decoder::new(spec);
    let mut snrs = Vec::new();
    let mut false_decodes = Vec::new();
    let mut slowest = Duration::ZERO;
    let mut total = Duration::ZERO;
    for file in &files {
        let (audio, rate) = read_wav(file)?;
        let t0 = Instant::now();
        let found = decoder.decode_slot(&audio, rate);
        let took = t0.elapsed();
        slowest = slowest.max(took);
        total += took;
        for d in found {
            if d.message == expected {
                snrs.push(d.snr_db);
            } else {
                false_decodes.push(d.message);
            }
        }
    }
    let n = snrs.len().max(1) as f32;
    let mean = snrs.iter().sum::<f32>() / n;
    let sd = (snrs.iter().map(|s| (s - mean).powi(2)).sum::<f32>() / n).sqrt();
    println!(
        "hits {}/{} snr {mean:.1} +/- {sd:.1} false {} mean {} ms max {} ms {}",
        snrs.len(),
        files.len(),
        false_decodes.len(),
        total.as_millis() / files.len().max(1) as u128,
        slowest.as_millis(),
        false_decodes.join(" | "),
    );
    Ok(())
}
