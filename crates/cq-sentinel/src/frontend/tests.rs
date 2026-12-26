//! Signal-level tests of the front end.
//!
//! DMR, `LoRa` and Meteor LRPT have no independent generator available, so those tests use CQ's own
//! encoders. They prove the path from wideband IQ to the decoder, not that the decoder handles
//! real transmissions. Decoding of independently generated signals is in `tests/decode_iq.rs`.

use super::*;
use cq_decoders::dmr::{self, DmrDataType, DmrSyncKind};
use cq_decoders::lora::{encode_lora_iq, LoraConfig};
use cq_decoders::DecoderRegistry;
use serde_json::Value;

const FS: u32 = 2_048_000;

/// Deterministic white noise with unit power.
struct Noise(u64);

impl Noise {
    fn uniform(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        ((self.0 >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    }

    fn next(&mut self) -> Complex32 {
        let (r, a) = ((-self.uniform().ln()).sqrt(), TAU * self.uniform());
        Complex32::new((r * a.cos()) as f32, (r * a.sin()) as f32)
    }
}

fn tone(freq_hz: f64, fs: u32, n: usize) -> Vec<Complex32> {
    let mut osc = Rotator::new(freq_hz, f64::from(fs));
    (0..n).map(|_| osc.next()).collect()
}

fn power_db(x: &[Complex32]) -> f64 {
    let p = x.iter().map(|s| f64::from(s.norm_sqr())).sum::<f64>() / x.len() as f64;
    10.0 * p.max(1.0e-20).log10()
}

fn spec(id: &str) -> DecoderSpec {
    DecoderRegistry.get(id).expect("decoder").clone()
}

/// Places a baseband signal at `offset_hz` in noise and feeds it in uneven blocks.
fn decode(id: &str, baseband: &[Complex32], fs: u32, offset_hz: f64, noise: f32) -> Vec<Value> {
    let center = 400_000_000u64;
    let mut osc = Rotator::new(offset_hz, f64::from(fs));
    let mut rng = Noise(7);
    let iq: Vec<Complex32> = baseband
        .iter()
        .map(|&s| s * osc.next() * 0.3 + rng.next() * noise)
        .collect();
    let target = (center as f64 + offset_hz) as u64;
    let mut session =
        DecodeSession::for_iq(&spec(id), fs, center, Some(target), TimeBase::Relative)
            .expect("session");
    let mut events = Vec::new();
    for block in iq.chunks(30_011) {
        events.extend(session.push_iq(block));
    }
    events.extend(session.finish());
    events.into_iter().map(|e| e.payload).collect()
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
fn channels_outside_the_captured_spectrum_are_refused() {
    for target in [98_900_000, 101_100_000, 90_000_000] {
        assert!(matches!(
            DecodeSession::for_iq(
                &spec("aprs"),
                FS,
                100_000_000,
                Some(target),
                TimeBase::Relative
            ),
            Err(FrontEndError::OutsidePassband { .. })
        ));
    }
}

#[test]
fn dmr_burst_reaches_the_decoder_from_wideband_iq() {
    let mut csbk = [
        0x87u8, 0, 0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0, 0, 0,
    ];
    let crc = dmr::crc16_ccitt(&csbk[..10]) ^ 0xA5A5;
    csbk[10..].copy_from_slice(&crc.to_be_bytes());
    let burst = dmr::build_data_burst_dibits(
        DmrSyncKind::BsData,
        7,
        DmrDataType::Csbk,
        &csbk,
        Some((1, 0, 1)),
    );
    // Idle dibits around it, then 4FSK with the RRC shaping of the standard.
    let mut symbols = [0u8, 1, 2, 3].map(dmr::dibit_to_symbol).repeat(30);
    symbols.extend(burst.iter().map(|&d| dmr::dibit_to_symbol(d)));
    symbols.extend([3u8, 0, 1, 2].map(dmr::dibit_to_symbol).repeat(30));
    let scale = symbols.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let fs = 240_000u32;
    let sps = 50usize;
    let taps = cq_decoders::meteor_lrpt::rrc_taps(sps as f64, 0.2, 8);
    let unit: f32 = taps.iter().sum();
    let mut phase = 0.0f64;
    let iq: Vec<Complex32> = (0..symbols.len() * sps)
        .map(|n| {
            let mut freq = 0.0f32;
            for (k, h) in taps.iter().enumerate() {
                let at = n + k;
                if at % sps == 0 {
                    freq += symbols.get(at / sps).copied().unwrap_or(0.0) * h;
                }
            }
            let hz = f64::from(freq / unit / scale) * 1_944.0 * sps as f64;
            phase += TAU * hz / f64::from(fs);
            Complex32::new(phase.cos() as f32, phase.sin() as f32)
        })
        .collect();
    let events = decode("dmr", &iq, fs, 60_000.0, 0.1);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["color_code"], 7);
    assert_eq!(events[0]["crc_valid"], true);
}

#[test]
fn lora_packet_reaches_the_decoder_from_wideband_iq() {
    let own = encode_lora_iq(b"front end", LoraConfig::default(), 1, true, 8);
    let chips: Vec<Complex32> = own
        .chunks_exact(2)
        .map(|p| Complex32::new(p[0], p[1]))
        .collect();
    // 125 kHz -> 1 MHz.
    let mut up = Resampler::new(125_000.0, 1_000_000.0, 60_000.0, 65_000.0);
    let mut iq = vec![ZERO; 40_000];
    up.process(&chips, &mut iq);
    iq.extend(vec![ZERO; 40_000]);
    let events = decode("lora", &iq, 1_000_000, 200_000.0, 0.2);
    assert_eq!(events.len(), 1, "{events:?}");
}

#[test]
fn utc_text_round_trips() {
    for (unix, text) in [
        (0.0, "1970-01-01T00:00:00.000Z"),
        (951_782_400.0, "2000-02-29T00:00:00.000Z"),
        (1_798_279_199.5, "2026-12-26T09:59:59.500Z"),
        (-1.0, "1969-12-31T23:59:59.000Z"),
    ] {
        assert_eq!(format_utc(unix), text);
        assert_eq!(parse_utc(text), Some(unix));
    }
    for bad in [
        "",
        "2026-13-01T00:00:00Z",
        "2026-01-01",
        "2026-01-01T25:00:00Z",
        "2026-01-01T00:00:00",
    ] {
        assert_eq!(parse_utc(bad), None, "{bad}");
    }
}

/// Frequency of a clean tone from its zero crossings.
fn audio_freq_hz(audio: &[f32]) -> f64 {
    let ups: Vec<usize> = (1..audio.len())
        .filter(|&i| audio[i - 1] < 0.0 && audio[i] >= 0.0)
        .collect();
    let span = (ups[ups.len() - 1] - ups[0]) as f64;
    (ups.len() - 1) as f64 * 48_000.0 / span
}

#[test]
fn receiver_gives_48_khz_audio_at_the_right_pitch_in_every_mode() {
    let fs = f64::from(FS);
    let n = FS as usize / 4;
    let t = |i: usize| i as f64 / fs;
    let fm = |dev: f64, f: f64| -> Vec<Complex32> {
        (0..n)
            .map(|i| {
                let ph = dev / f * (TAU * f * t(i)).sin();
                Complex32::new(ph.cos() as f32, ph.sin() as f32)
            })
            .collect()
    };
    let am: Vec<Complex32> = (0..n)
        .map(|i| Complex32::new(1.0 + 0.5 * (TAU * 1_000.0 * t(i)).sin() as f32, 0.0))
        .collect();
    let cases = [
        // 75 kHz deviation needs the 200 kHz broadcast channel, or the audio clips.
        ("wfm", fm(75_000.0, 1_000.0), 1_000.0),
        ("nfm", fm(3_000.0, 1_000.0), 1_000.0),
        ("am", am, 1_000.0),
        ("usb", tone(1_500.0, FS, n), 1_500.0),
        ("lsb", tone(-1_500.0, FS, n), 1_500.0),
        ("cw", tone(0.0, FS, n), 700.0),
    ];
    for (name, baseband, expected_hz) in cases {
        let mode = ReceiveMode::parse(name).expect("mode");
        let mut osc = Rotator::new(300_000.0, fs);
        let iq: Vec<Complex32> = baseband.iter().map(|&s| s * osc.next() * 0.3).collect();
        let mut rx = AudioReceiver::new(mode, FS, 100_000_000, 100_300_000).expect("receiver");
        let mut audio = Vec::new();
        for block in iq.chunks(65_536) {
            rx.process(block, &mut audio);
        }
        assert!(
            (audio.len() as i64 - 12_000).abs() < 1_000,
            "{name}: {} samples",
            audio.len()
        );
        let steady = &audio[audio.len() / 2..];
        let freq = audio_freq_hz(steady);
        assert!((freq - expected_hz).abs() < 5.0, "{name}: {freq} Hz");
        // Purity: remove the best-fit sinusoid and compare what is left.
        let (mut in_phase, mut quadrature, mut total) = (0.0f64, 0.0f64, 0.0f64);
        let len = (steady.len() / 480) * 480;
        for (i, &x) in steady[..len].iter().enumerate() {
            let a = TAU * expected_hz * i as f64 / 48_000.0;
            in_phase += f64::from(x) * a.cos();
            quadrature += f64::from(x) * a.sin();
            total += f64::from(x).powi(2);
        }
        let fitted = 2.0 * (in_phase * in_phase + quadrature * quadrature) / len as f64;
        assert!(
            fitted / total > 0.98,
            "{name}: only {:.3} of the power is the tone",
            fitted / total
        );
    }
}

/// Known gap: `OqpskDemodulator` applies one carrier phase to a whole block and does not track
/// timing, so not even CQ's own noiseless signal gives a frame that passes Reed-Solomon.
#[test]
#[ignore = "the Meteor LRPT demodulator does not recover frames from IQ yet"]
fn lrpt_frames_decode_from_ideal_iq() {
    use cq_decoders::meteor_lrpt as lrpt;
    let mut bytes = Vec::new();
    for counter in 0..4u32 {
        let frame = lrpt::CaduFrame {
            vcdu_version: 1,
            scid: 0,
            vcid: 5,
            counter,
            signaling: 0,
            mpdu_header_ptr: 0x7FF,
            mpdu_data: std::array::from_fn(|i| (i as u32 * 37 + counter) as u8),
            rs_stats: lrpt::RsFrameStats::default(),
        };
        bytes.extend(lrpt::encode_cadu(&frame, true));
    }
    let symbols: Vec<(f32, f32)> = lrpt::conv_encode_bytes(&bytes, false, 64)
        .into_iter()
        .map(|(i, q)| (f32::from(i.signum()), f32::from(q.signum())))
        .collect();
    let iq: Vec<Complex32> = lrpt::oqpsk_modulate_symbols(&symbols, 4, 0.6)
        .chunks_exact(2)
        .map(|p| Complex32::new(p[0], p[1]))
        .collect();
    let events = decode("meteor-lrpt", &iq, 288_000, 0.0, 0.0);
    assert!(events.len() >= 3, "{} frames", events.len());
}
