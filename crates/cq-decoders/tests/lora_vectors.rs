//! `LoRa` checked against references that CQ's encoder had no part in; see
//! `fixtures/lora/README.md` for where they come from.

use std::f64::consts::TAU;

use cq_decoders::lora::{
    encode_lora_symbols, modulate_symbols, payload_crc16, whiten_in_place, LoraConfig, LoraDecoder,
    LoraPacket,
};
use cq_decoders::DecoderRegistry;

struct Vector {
    sf: u8,
    cr: u8,
    has_crc: bool,
    payload: Vec<u8>,
    symbols: Vec<u16>,
}

fn gr_lora_sdr_vectors() -> Vec<Vector> {
    include_str!("fixtures/lora/gr_lora_sdr_symbols.txt")
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|line| {
            let f: Vec<&str> = line.split(' ').collect();
            Vector {
                sf: f[0].parse().unwrap(),
                cr: f[1].parse().unwrap(),
                has_crc: f[2] == "1",
                payload: (0..f[3].len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&f[3][i..i + 2], 16).unwrap())
                    .collect(),
                symbols: f[4].split(',').map(|s| s.parse().unwrap()).collect(),
            }
        })
        .collect()
}

fn config(sf: u8, sync_word: Option<u8>) -> LoraConfig {
    LoraConfig {
        spreading_factor: sf,
        sync_word,
        ..LoraConfig::default()
    }
}

fn decode(iq: &[f32], rate_hz: u32, config: LoraConfig) -> Vec<LoraPacket> {
    let spec = DecoderRegistry.get("lora").expect("lora").clone();
    let mut decoder = LoraDecoder::with_config(spec, config);
    // Uneven blocks, as a live source would deliver them.
    iq.chunks(2 * 7_919)
        .flat_map(|block| decoder.process_iq(block, rate_hz))
        .collect()
}

/// Gaussian noise with standard deviation `sigma` per component.
fn gaussian(seed: u64, sigma: f64) -> impl FnMut() -> f32 {
    let mut state = seed | 1;
    let mut uniform = move || {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        ((state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 + 1.0) / ((1u64 << 53) as f64)
    };
    move || ((-2.0 * uniform().ln()).sqrt() * (TAU * uniform()).cos() * sigma) as f32
}

/// Transmits `symbols` with a crystal that is `ppm` fast, which moves both the carrier (868.1 MHz)
/// and the chip clock, and samples the result at `rate_hz` from an arbitrary instant.
fn transmit(symbols: &[u16], sf: u8, sync_word: u8, ppm: f64, rate_hz: f64) -> Vec<f32> {
    let chips = f64::from(1u32 << sf);
    let shift = |nibble: u8| f64::from(nibble) * 8.0;
    let mut lead_in = vec![(0.0, 1.0); 8];
    lead_in.extend([(shift(sync_word >> 4), 1.0), (shift(sync_word & 15), 1.0)]);
    lead_in.extend([(0.0, -1.0); 3]);
    let sfd_end = 12.25 * chips;
    let end = sfd_end + chips * symbols.len() as f64;
    let chips_per_sample = 125_000.0 * (1.0 + ppm * 1e-6) / rate_hz;
    let cfo = TAU * 868.1 * ppm / rate_hz;
    let lead = 1_234.56;
    let total = ((end + lead + 2.0 * chips) / chips_per_sample) as usize;
    (0..total)
        .flat_map(|k| {
            let at = k as f64 * chips_per_sample - lead;
            if at < 0.0 || at >= end {
                return [0.0, 0.0];
            }
            let (start, value, sign) = if at < sfd_end {
                let i = (at / chips) as usize;
                (i as f64 * chips, lead_in[i].0, lead_in[i].1)
            } else {
                let i = ((at - sfd_end) / chips) as usize;
                (sfd_end + i as f64 * chips, f64::from(symbols[i]), 1.0)
            };
            let into = at - start;
            let wrap = if into >= chips - value { 1.0 } else { 0.0 };
            let phase =
                sign * TAU * (into * into / (2.0 * chips) + (value / chips - 0.5 - wrap) * into);
            let (s, c) = (phase + cfo * k as f64).sin_cos();
            [c as f32, s as f32]
        })
        .collect()
}

#[test]
fn encoder_matches_gr_lora_sdr_symbols() {
    let vectors = gr_lora_sdr_vectors();
    assert_eq!(vectors.len(), 96);
    for v in &vectors {
        assert_eq!(
            encode_lora_symbols(&v.payload, config(v.sf, None), v.cr, v.has_crc),
            v.symbols,
            "SF{} CR{} crc={} len={}",
            v.sf,
            v.cr,
            v.has_crc,
            v.payload.len()
        );
    }
}

#[test]
fn decoder_reads_gr_lora_sdr_symbols() {
    for v in gr_lora_sdr_vectors() {
        let cfg = config(v.sf, Some(0x34));
        let packets = decode(&modulate_symbols(&v.symbols, cfg, 8), 125_000, cfg);
        assert_eq!(packets.len(), 1, "SF{} CR{}", v.sf, v.cr);
        let p = &packets[0];
        assert_eq!(p.payload, v.payload, "SF{} CR{}", v.sf, v.cr);
        assert_eq!((p.cr, p.has_crc), (v.cr, v.has_crc));
        assert_eq!(p.crc_valid, v.has_crc.then_some(true));
        assert_eq!(p.corrected_errors, 0);
    }
}

/// Carrier and clock offsets, fractional timing, resampling and noise together.
#[test]
fn decoder_follows_crystal_error_in_noise() {
    for v in gr_lora_sdr_vectors() {
        // 5 dB SNR in 125 kHz is well above threshold, so every packet must arrive.
        if !v.has_crc || v.payload.len() != 48 || v.sf > 10 {
            continue;
        }
        let ppm = [10.0, -20.0, 25.0, -7.5][usize::from(v.cr) - 1];
        let mut iq = transmit(&v.symbols, v.sf, 0x34, ppm, 250_000.0);
        let mut noise = gaussian(u64::from(v.sf) * 100 + u64::from(v.cr), 0.56);
        for x in &mut iq {
            *x += noise();
        }
        let packets = decode(&iq, 250_000, config(v.sf, Some(0x34)));
        assert_eq!(packets.len(), 1, "SF{} CR{} {ppm} ppm", v.sf, v.cr);
        assert_eq!(packets[0].payload, v.payload);
        let bin_hz = 125_000.0 / f64::from(1u32 << v.sf);
        let cfo = 868.1 * ppm / bin_hz;
        assert!((f64::from(packets[0].cfo_bins) - cfo).abs() <= 1.0);
    }
}

/// A packet that a real SX1276 put on the air.
#[test]
fn decodes_rn2483_over_the_air_capture() {
    let raw = include_bytes!("fixtures/lora/rn2483_sf7_cr48_1msps.cs8");
    let iq: Vec<f32> = raw
        .chunks_exact(2)
        .enumerate()
        .flat_map(|(k, p)| {
            // The signal sits 100 kHz above the capture centre.
            let (s, c) = (-TAU * 0.1 * k as f64).sin_cos();
            let (s, c) = (s as f32, c as f32);
            let [re, im] = [p[0], p[1]].map(|b| f32::from(i8::from_le_bytes([b])) / 128.0);
            [re * c - im * s, re * s + im * c]
        })
        .collect();
    let packets = decode(&iq, 1_000_000, config(7, Some(0x34)));
    assert_eq!(packets.len(), 1);
    let p = &packets[0];
    assert_eq!(p.payload, [0xDE, 0xAD, 0xBE, 0xEF]);
    assert_eq!((p.cr, p.crc_valid), (4, Some(true)));
    assert_eq!(p.corrected_errors, 0);

    // It is not addressed to a private network.
    assert_eq!(decode(&iq, 1_000_000, config(7, Some(0x12))), []);
}

#[test]
fn crc_and_whitening_details() {
    let mut seq = [0u8; 16];
    whiten_in_place(&mut seq);
    // First bytes of the sequence tabulated by gr-lora_sdr.
    assert_eq!(
        seq,
        [
            0xFF, 0xFE, 0xFC, 0xF8, 0xF0, 0xE1, 0xC2, 0x85, 0x0B, 0x17, 0x2F, 0x5E, 0xBC, 0x78,
            0xF1, 0xE3
        ]
    );
    // Below three bytes there is nothing left for the CRC proper.
    assert_eq!(payload_crc16(&[]), 0);
    assert_eq!(payload_crc16(&[0x5A]), 0x005A);
    assert_eq!(payload_crc16(&[0x12, 0x34]), 0x1234);
}

#[test]
fn white_noise_yields_no_packets() {
    for (sf, seconds) in [(7u8, 20), (8, 10), (9, 10), (10, 10), (11, 10), (12, 10)] {
        let mut noise = gaussian(0x10CA + u64::from(sf), 0.5);
        let iq: Vec<f32> = (0..seconds * 125_000 * 2).map(|_| noise()).collect();
        assert_eq!(decode(&iq, 125_000, config(sf, None)), [], "SF{sf}");
    }
}
