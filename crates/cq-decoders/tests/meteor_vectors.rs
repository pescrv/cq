//! Meteor-M2 LRPT: a recorded pass checked against `SatDump`, then impairments on synthetic signals.
//!
//! Where the recording comes from: `fixtures/meteor/README.md`. The synthetic signals use CQ's own
//! modulator, with the coding that the recording confirms.

use std::f64::consts::TAU;

use cq_decoders::meteor_lrpt::{
    conv_encode_bytes, encode_cadu, nrzm_encode_bytes, oqpsk_modulate_symbols,
    rs_encode_interleaved, CaduFrame, MeteorLrptDecoder, MsuMrDemux, OqpskDemodConfig,
    OqpskDemodulator, RsFrameStats, SymbolRate, CADU_LEN, RRC_ALPHA, VCDU_LEN,
};
use cq_decoders::{DecodedEvent, DecoderRegistry, StreamingDecoder};

const RECORDING: &[u8] = include_bytes!("fixtures/meteor/n2-4_72k_192ksps.cs8");
const SATDUMP: &[u8] = include_bytes!("fixtures/meteor/n2-4_72k_satdump.cadu");

fn decoder() -> MeteorLrptDecoder {
    MeteorLrptDecoder::new(DecoderRegistry.get("meteor-lrpt").expect("spec").clone())
}

/// Frames that passed Reed-Solomon.
fn decode(decoder: &mut MeteorLrptDecoder, iq: &[f32], rate: u32) -> Vec<CaduFrame> {
    let mut demod = OqpskDemodulator::new(OqpskDemodConfig {
        sample_rate_hz: rate,
        ..OqpskDemodConfig::default()
    });
    let mut frames = Vec::new();
    // Uneven blocks, as a live source delivers them.
    for block in iq.chunks(2 * 10_007) {
        let soft = demod.push_iq(block);
        frames.extend(decoder.process_serial(&soft, demod.symbol_rate(), false).0);
    }
    let soft = demod.flush();
    frames.extend(decoder.process_serial(&soft, demod.symbol_rate(), true).0);
    frames.retain(|f| f.rs_stats.is_valid());
    frames
}

/// The same through the interface that applications use, which reports once per second.
fn events(decoder: &mut MeteorLrptDecoder, iq: &[f32], rate: u32) -> Vec<DecodedEvent> {
    let mut events: Vec<_> = iq
        .chunks(2 * 10_007)
        .flat_map(|block| decoder.push_audio_or_iq(block, rate))
        .collect();
    events.extend(decoder.flush_events());
    events
}

fn counters(frames: &[CaduFrame]) -> Vec<u64> {
    frames.iter().map(|f| f.counter.into()).collect()
}

fn recording() -> Vec<f32> {
    RECORDING
        .iter()
        .map(|&b| f32::from(b as i8) / 128.0)
        .collect()
}

/// Frames as the decoder reports them when nothing had to be corrected.
fn satdump_frames() -> Vec<CaduFrame> {
    let clean = RsFrameStats {
        block_errors: [Some(0); 4],
        ..RsFrameStats::default()
    };
    satdump_vcdus()
        .iter()
        .map(|v| CaduFrame::from_vcdu(v, clean))
        .collect()
}

fn satdump_vcdus() -> Vec<[u8; VCDU_LEN]> {
    SATDUMP
        .chunks_exact(CADU_LEN)
        .map(|c| c[4..4 + VCDU_LEN].try_into().expect("VCDU"))
        .collect()
}

/// White Gaussian noise (xorshift64* and Box-Muller).
struct Noise(u64);

impl Noise {
    fn bits(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn pair(&mut self, sigma: f64) -> [f32; 2] {
        let mut uniform = || ((self.bits() >> 11) as f64 + 0.5) / (1u64 << 53) as f64;
        let (r, a) = (sigma * (-2.0 * uniform().ln()).sqrt(), TAU * uniform());
        [(r * a.cos()) as f32, (r * a.sin()) as f32]
    }
}

fn frame(counter: u32) -> CaduFrame {
    let mut noise = Noise(u64::from(counter) + 1);
    CaduFrame {
        vcdu_version: 1,
        scid: 0,
        vcid: 5,
        counter,
        signaling: 0,
        mpdu_header_ptr: 0x7FF,
        mpdu_data: std::array::from_fn(|_| noise.bits() as u8),
        rs_stats: RsFrameStats::default(),
    }
}

/// Soft bits of consecutive frames, coded as Meteor-M N2-3 and N2-4 do.
fn coded(frames: std::ops::Range<u32>) -> Vec<(i8, i8)> {
    let cadus: Vec<u8> = frames.flat_map(|c| encode_cadu(&frame(c), false)).collect();
    conv_encode_bytes(&nrzm_encode_bytes(&cadus), false, 64)
}

/// Unit-amplitude OQPSK at four samples per symbol.
fn modulate(pairs: &[(i8, i8)]) -> Vec<f32> {
    let symbols: Vec<(f32, f32)> = pairs
        .iter()
        .map(|&(i, q)| (f32::from(i.signum()), f32::from(q.signum())))
        .collect();
    oqpsk_modulate_symbols(&symbols, 4, RRC_ALPHA)
}

struct Channel {
    eb_n0_db: f64,
    offset_hz: f64,
    drift_hz_per_s: f64,
    clock_ppm: f64,
}

/// Adds clock error, carrier offset and drift, and noise to a signal at 288 kS/s.
fn impair(iq: &[f32], ch: &Channel) -> Vec<f32> {
    let len = iq.len() / 2;
    let power = iq.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / len as f64;
    // One data bit per symbol, four samples per symbol.
    let sigma = (power * 4.0 / 10f64.powf(ch.eb_n0_db / 10.0) / 2.0).sqrt();
    let mut noise = Noise(0x4D65_7465_6F72);
    let mut out = Vec::with_capacity(iq.len());
    for k in 0..len {
        let time = 1.0 + k as f64 * (1.0 + ch.clock_ppm * 1e-6);
        let (base, frac) = (time as usize, time.fract());
        if base + 2 >= len {
            break;
        }
        let sec = k as f64 / 288_000.0;
        let phase = 1.0 + TAU * (ch.offset_hz * sec + 0.5 * ch.drift_hz_per_s * sec * sec);
        let (sin, cos) = phase.sin_cos();
        let [i, q] = [0, 1].map(|rail| {
            cubic(
                std::array::from_fn(|n| f64::from(iq[(base + n - 1) * 2 + rail])),
                frac,
            )
        });
        let added = noise.pair(sigma);
        out.push((i * cos - q * sin) as f32 + added[0]);
        out.push((i * sin + q * cos) as f32 + added[1]);
    }
    out
}

/// Catmull-Rom interpolation between the middle two points.
fn cubic([a, b, c, d]: [f64; 4], frac: f64) -> f64 {
    let outer = 3.0 * (b - c) + d - a;
    let inner = 2.0 * a - 5.0 * b + 4.0 * c - d + frac * outer;
    b + 0.5 * frac * (c - a + frac * inner)
}

#[test]
fn recorded_pass_gives_the_frames_satdump_decoded() {
    let mut dec = decoder();
    let events = events(&mut dec, &recording(), 192_000);
    let expected = satdump_frames();
    assert_eq!(expected.len(), 7);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].payload["frames"], 7);
    assert_eq!(dec.symbol_rate(), Some(SymbolRate::Rate72k));
    assert_eq!(dec.stats().rs_errors_corrected, 0);

    // The contents too, not only the counters.
    let mut demod = OqpskDemodulator::new(OqpskDemodConfig {
        sample_rate_hz: 192_000,
        ..OqpskDemodConfig::default()
    });
    let mut soft = demod.push_iq(&recording());
    soft.extend(demod.flush());
    let (frames, packets) = decoder().process_serial(&soft, demod.symbol_rate(), true);
    assert_eq!(frames, expected);

    // Two consecutive imager frames: whole packets of image channels, in sequence.
    assert_eq!(packets.len() as u64, dec.stats().packets_extracted);
    assert!(packets.len() > 20);
    assert!(packets.iter().all(|p| p.is_imagery() || p.is_telemetry()));
    assert!(packets
        .windows(2)
        .all(|p| p[1].seq_count == (p[0].seq_count + 1) % 16_384));
}

#[test]
fn recorded_pass_survives_added_noise() {
    // The recording has 15/128 rms per rail. As much noise over 192 kHz makes Eb/N0 = 4 dB.
    let mut noise = Noise(3);
    let iq: Vec<f32> = recording()
        .chunks_exact(2)
        .flat_map(|p| {
            let [i, q] = noise.pair(15.0 / 128.0);
            [p[0] + i, p[1] + q]
        })
        .collect();
    let events = decode(&mut decoder(), &iq, 192_000);
    let known: Vec<u64> = satdump_frames().iter().map(|f| f.counter.into()).collect();
    let found = counters(&events);
    assert!(found.iter().all(|c| known.contains(c)), "{found:?}");
    assert!(found.len() >= 6, "{found:?}");
}

#[test]
fn reed_solomon_parity_matches_the_satellite() {
    for cadu in SATDUMP.chunks_exact(CADU_LEN) {
        let vcdu: [u8; VCDU_LEN] = cadu[4..4 + VCDU_LEN].try_into().expect("VCDU");
        assert_eq!(rs_encode_interleaved(&vcdu, false)[..], cadu[4..]);
    }
}

#[test]
fn encoded_markers_match_the_published_constants() {
    let pack = |bytes: &[u8]| {
        conv_encode_bytes(bytes, false, 0)
            .iter()
            .flat_map(|&(a, b)| [a, b])
            .fold(0u64, |acc, s| acc << 1 | u64::from(s > 0))
    };
    let asm = [0x1A, 0xCF, 0xFC, 0x1D];
    // The first 12 soft bits depend on the preceding data. The constants are those of SatDump and
    // meteor_decode, which count a positive soft bit as 0.
    let mask = (1u64 << 52) - 1;
    assert_eq!(pack(&asm) & mask, !0xFCA2_B63D_B00D_9794 & mask);
    assert_eq!(
        pack(&nrzm_encode_bytes(&asm)) & mask,
        !0xFC4E_F4FD_0CC2_DF89 & mask
    );
}

#[test]
fn demux_follows_the_vcdu_layout_of_the_satellite() {
    // The first header pointer must lead to a packet of a known APID in every imager frame.
    let mut demux = MsuMrDemux::new();
    for vcdu in satdump_vcdus() {
        let frame = CaduFrame::from_vcdu(&vcdu, RsFrameStats::default());
        let packets = demux.push_cadu(&frame);
        if frame.vcid == 63 {
            assert_eq!(packets, []);
        } else {
            let start = usize::from(frame.mpdu_header_ptr);
            assert_eq!(frame.mpdu_data[start], 0x08, "packet with secondary header");
            assert!((64..=70).contains(&frame.mpdu_data[start + 1]));
            assert_ne!(packets, []);
        }
    }
}

/// Frame 0 starts with the very first sample, while the loops are still settling, and may be lost.
fn assert_all_frames(channels: &[Channel]) {
    let clean = modulate(&coded(0..14));
    let expected: Vec<u64> = (1..14).collect();
    for ch in channels {
        let events = decode(&mut decoder(), &impair(&clean, ch), 288_000);
        assert_eq!(
            counters(&events)
                .into_iter()
                .filter(|&c| c > 0)
                .collect::<Vec<_>>(),
            expected,
            "Eb/N0 {} dB, {} Hz, {} Hz/s, {} ppm",
            ch.eb_n0_db,
            ch.offset_hz,
            ch.drift_hz_per_s,
            ch.clock_ppm
        );
    }
}

#[test]
fn every_frame_decodes_with_carrier_offset_and_drift() {
    assert_all_frames(
        &[
            (0.0, 0.0),
            (-13_000.0, 0.0),
            (-3_400.0, 60.0),
            (777.0, -60.0),
            (13_000.0, 0.0),
        ]
        .map(|(offset_hz, drift_hz_per_s)| Channel {
            eb_n0_db: 5.0,
            offset_hz,
            drift_hz_per_s,
            clock_ppm: 0.0,
        }),
    );
}

#[test]
fn every_frame_decodes_with_clock_error() {
    assert_all_frames(&[-150.0, -40.0, 40.0, 150.0].map(|clock_ppm| Channel {
        eb_n0_db: 5.0,
        offset_hz: 1_000.0,
        drift_hz_per_s: 0.0,
        clock_ppm,
    }));
}

#[test]
fn weak_signal_threshold() {
    let clean = modulate(&coded(0..30));
    let found = |eb_n0_db| {
        let ch = Channel {
            eb_n0_db,
            offset_hz: 1_234.0,
            drift_hz_per_s: 0.0,
            clock_ppm: 20.0,
        };
        let found = counters(&decode(&mut decoder(), &impair(&clean, &ch), 288_000));
        assert!(found.windows(2).all(|c| c[0] < c[1]), "{found:?}");
        assert!(found.iter().all(|&c| c < 30), "{found:?}");
        found.len()
    };
    let (at_3, at_0) = (found(3.0), found(0.0));
    assert!(at_3 >= 27, "{at_3} of 30 at 3 dB");
    // Beyond what the code can correct, nothing may be made up.
    assert_eq!(at_0, 0);
}

#[test]
fn white_noise_gives_no_frames() {
    let mut noise = Noise(11);
    let noise: Vec<f32> = (0..20 * 288_000).flat_map(|_| noise.pair(0.3)).collect();
    let mut dec = decoder();
    assert_eq!(events(&mut dec, &noise, 288_000), []);
    assert_eq!(dec.take_image(), []);

    // Also when the loops are left running by a signal that has gone.
    let mut iq = modulate(&coded(0..4));
    iq.extend(&noise);
    let mut dec = decoder();
    assert_eq!(counters(&decode(&mut dec, &iq, 288_000)), [0, 1, 2, 3]);
    assert_eq!(dec.stats().cadus_valid, 4);
}

#[test]
fn silence_and_bare_carriers_give_no_frames() {
    // Structured bits can be Reed-Solomon codewords: all-equal ones derandomize to the PN sequence,
    // which is one.
    let mut dec = decoder();
    for level in [
        [0.0, 0.0],
        [1.0, 1.0],
        [-1.0, 1.0],
        [1.0, -1.0],
        [-1.0, -1.0],
    ] {
        let (frames, _) = dec.process_serial(&level.repeat(40_000), None, false);
        let shown: Vec<_> = frames.iter().map(|f| (f.counter, f.rs_stats)).collect();
        assert!(shown.is_empty(), "{level:?}: {shown:?}");
    }

    let mut iq = modulate(&coded(0..4));
    let signal = iq.len();
    iq.resize(signal + 2 * 288_000, 0.0);
    assert_eq!(
        counters(&decode(&mut decoder(), &iq, 288_000)),
        [0, 1, 2, 3]
    );
    for offset_hz in [-9_000.0, -36.0, 0.0, 1_500.0, 18_000.0, 36_000.0] {
        for (k, v) in iq[signal..].chunks_exact_mut(2).enumerate() {
            let (sin, cos) = (TAU * offset_hz * k as f64 / 288_000.0).sin_cos();
            (v[0], v[1]) = (cos as f32, sin as f32);
        }
        let found = counters(&decode(&mut decoder(), &iq, 288_000));
        assert_eq!(found, [0, 1, 2, 3], "{offset_hz} Hz");
    }
}

#[test]
fn signal_is_found_again_after_a_gap_at_another_frequency() {
    let clean = modulate(&coded(0..8));
    let mut noise = Noise(12);
    let part = |offset_hz| {
        impair(
            &clean,
            &Channel {
                eb_n0_db: 6.0,
                offset_hz,
                drift_hz_per_s: 0.0,
                clock_ppm: 0.0,
            },
        )
    };
    let mut iq = part(2_500.0);
    iq.extend((0..288_000).flat_map(|_| noise.pair(1.0)));
    iq.extend(part(-4_000.0));
    let found = counters(&decode(&mut decoder(), &iq, 288_000));
    assert_eq!(found[..8], [0, 1, 2, 3, 4, 5, 6, 7]);
    // Restarting takes two blocks that agree: two frames at most.
    assert_eq!(found.last(), Some(&7));
    assert!(found.len() >= 14, "{found:?}");
}

/// The transmit side of the 80k mode: 36 branches delayed by multiples of 2048 x 36 soft bits, and
/// marker 0x27 before every 72. The stream is running already when the signal starts.
fn interleave(soft: &[i8]) -> Vec<i8> {
    const DELAY: usize = 2048 * 36;
    let mut earlier = Noise(5);
    let mut out = Vec::new();
    for q in 0..soft.len() + 35 * DELAY {
        if q % 72 == 0 {
            out.extend([-1, -1, 1, -1, -1, 1, 1, 1]);
        }
        let source = q.checked_sub(q % 36 * DELAY).and_then(|p| soft.get(p));
        out.push(
            source
                .copied()
                .unwrap_or_else(|| if earlier.bits() >> 63 == 1 { 1 } else { -1 }),
        );
    }
    out
}

#[test]
fn interleaved_80k_mode() {
    let soft: Vec<i8> = coded(0..6).iter().flat_map(|&(a, b)| [a, b]).collect();
    let mut sent = interleave(&soft);
    // The last branch ends with the last marker group.
    let mut filler = Noise(6);
    sent.extend((0..80 * 80).map(|_| if filler.bits() >> 63 == 1 { 1 } else { -1 }));
    let pairs: Vec<(i8, i8)> = sent.chunks_exact(2).map(|p| (p[0], p[1])).collect();
    let mut noise = Noise(7);
    let iq: Vec<f32> = modulate(&pairs)
        .chunks_exact(2)
        .flat_map(|p| {
            let [i, q] = noise.pair(0.7);
            [p[0] + i, p[1] + q]
        })
        .collect();
    let mut dec = decoder();
    // Four samples per symbol at 80 kbaud.
    let events = events(&mut dec, &iq, 320_000);
    assert_eq!(dec.symbol_rate(), Some(SymbolRate::Rate80k));
    let reported = events.iter().filter_map(|e| e.payload["frames"].as_u64());
    assert_eq!(reported.sum::<u64>(), 6);
    assert_eq!(
        counters(&decode(&mut decoder(), &iq, 320_000)),
        [0, 1, 2, 3, 4, 5]
    );
}
