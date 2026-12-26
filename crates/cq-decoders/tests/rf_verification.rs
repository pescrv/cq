//! Deterministic synthetic RF oracle regression tests for `cq-decoders`.
//!
//! NOTE: These tests verify clean-room decoders against synthesized golden RF/IQ fixtures
//! matching the baseline in `SDRStudio/tests/rf_verification/rf_decoder_verify.cpp` (0.0 dB
//! regression target). They do **not** claim physical parity against WA8LMF TNC Test CD,
//! WSJT-X `jt9`, `readsb`, or `SatDump` captures (those external captures are pending).

use std::f64::consts::PI;

use cq_decoders::acars::{self, AcarsDecoder};
use cq_decoders::adsb::{self, AdsbDecoder};
use cq_decoders::ais::{self, AisDecoder};
use cq_decoders::aprs::{self, AprsDecoder};
use cq_decoders::cw::CwDecoder;
use cq_decoders::dmr::{self, DmrDataType, DmrDecoder, DmrSyncKind};
use cq_decoders::ft4::{self, Ft4Decoder};
use cq_decoders::ft8::{self, Ft8Decoder};
use cq_decoders::ft8_common::{attach_crc14, encode_ldpc_174_91, pack_std_message_77, LDPC_N};
use cq_decoders::lora::{self, LoraConfig, LoraDecoder};
use cq_decoders::meteor_lrpt::{
    self, CaduFrame, MeteorLrptDecoder, MsuMrDemux, MsuMrPacket, OqpskDemodConfig,
    OqpskDemodulator, RsError, RsFrameStats, SimgTileAssembler, SymbolRate,
};
use cq_decoders::noaa_apt::{self, NoaaAptDecoder};
use cq_decoders::pocsag::{self, PocsagDecoder, PocsagMsgType};
use cq_decoders::vor::{self, VorDecoder};
use cq_decoders::{DecoderRegistry, DecoderStatus, StreamingDecoder, UtcWindowedDecoder};
use cq_protocol::SimgFrame;

/// Deterministic xorshift64* PRNG + Box-Muller Gaussian sampler (zero external test deps).
struct Rng {
    state: u64,
    spare: Option<f64>,
}

impl Rng {
    const fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_add(0x9E37_79B9_7F4A_7C15),
            spare: None,
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn next_f64(&mut self) -> f64 {
        let v = (self.next_u64() >> 11) as f64 / ((1u64 << 53) as f64);
        v.max(1e-12)
    }

    fn normal(&mut self, sigma: f64) -> f64 {
        if let Some(s) = self.spare.take() {
            return s * sigma;
        }
        let u1 = self.next_f64();
        let u2 = self.next_f64();
        let r = (-2.0 * u1.ln()).sqrt();
        let theta = 2.0 * PI * u2;
        self.spare = Some(r * theta.sin());
        r * theta.cos() * sigma
    }
}

// -------------------------------------------------------------------------
// 1. ADS-B 1090ES (DF17 callsign/CPR/velocity + bit-flip fix + DF11/DF4/DF5)
// -------------------------------------------------------------------------

fn cpr_encode_pair(lat: f64, lon: f64, odd: bool) -> (u32, u32) {
    let d_lat = if odd { 360.0 / 59.0 } else { 360.0 / 60.0 };
    let yz = (131_072.0 * adsb::cpr_mod(lat, d_lat) / d_lat + 0.5).floor();
    let rlat = d_lat * (yz / 131_072.0 + (lat / d_lat).floor());
    let nl = adsb::cpr_nl(rlat);
    let ni = if odd { nl - 1 } else { nl }.max(1);
    let d_lon = 360.0 / f64::from(ni);
    let xz = (131_072.0 * adsb::cpr_mod(lon, d_lon) / d_lon + 0.5).floor();
    ((yz as u32) & 0x1_FFFF, (xz as u32) & 0x1_FFFF)
}

fn build_adsb_df17(icao: u32, me: [u8; 7]) -> [u8; 14] {
    let mut msg = [0u8; 14];
    msg[0] = (17 << 3) | 5;
    msg[1] = ((icao >> 16) & 0xFF) as u8;
    msg[2] = ((icao >> 8) & 0xFF) as u8;
    msg[3] = (icao & 0xFF) as u8;
    msg[4..11].copy_from_slice(&me);
    let crc = adsb::compute_mode_s_crc24(&msg[..11]);
    msg[11] = ((crc >> 16) & 0xFF) as u8;
    msg[12] = ((crc >> 8) & 0xFF) as u8;
    msg[13] = (crc & 0xFF) as u8;
    msg
}

fn make_adsb_callsign_frame(icao: u32, call8: &str) -> [u8; 14] {
    let map_char = |c: u8| -> u8 {
        match c {
            b'A'..=b'Z' => c - b'A' + 1,
            b'0'..=b'9' => c - b'0' + 48,
            _ => 32,
        }
    };
    let bytes = call8.as_bytes();
    let mut c = [32u8; 8];
    for (i, slot) in c.iter_mut().enumerate() {
        if i < bytes.len() {
            *slot = map_char(bytes[i]);
        }
    }
    let me = [
        4 << 3,
        (c[0] << 2) | (c[1] >> 4),
        ((c[1] & 0x0F) << 4) | (c[2] >> 2),
        ((c[2] & 0x03) << 6) | c[3],
        (c[4] << 2) | (c[5] >> 4),
        ((c[5] & 0x0F) << 4) | (c[6] >> 2),
        ((c[6] & 0x03) << 6) | c[7],
    ];
    build_adsb_df17(icao, me)
}

fn make_adsb_pos_frame(icao: u32, lat: f64, lon: f64, alt_ft: i32, odd: bool) -> [u8; 14] {
    let n = ((alt_ft + 1000) / 25) as u16;
    let ac12 = ((n & 0x0FF0) << 1) | 0x0010 | (n & 0x000F);
    let (cpr_lat, cpr_lon) = cpr_encode_pair(lat, lon, odd);
    let me = [
        11 << 3,
        ((ac12 >> 4) & 0xFF) as u8,
        (((ac12 & 0x0F) << 4) as u8)
            | if odd { 0x04 } else { 0x00 }
            | ((cpr_lat >> 15) & 0x03) as u8,
        ((cpr_lat >> 7) & 0xFF) as u8,
        (((cpr_lat & 0x7F) << 1) | ((cpr_lon >> 16) & 0x01)) as u8,
        ((cpr_lon >> 8) & 0xFF) as u8,
        (cpr_lon & 0xFF) as u8,
    ];
    build_adsb_df17(icao, me)
}

fn make_adsb_vel_frame(icao: u32, ew_vel_kt: i32, ns_vel_kt: i32, vr_fpm: i32) -> [u8; 14] {
    let ew_sign = u8::from(ew_vel_kt < 0);
    let ew_mag = (ew_vel_kt.abs() + 1) as u16;
    let ns_sign = u8::from(ns_vel_kt < 0);
    let ns_mag = (ns_vel_kt.abs() + 1) as u16;
    let vr_sign = u8::from(vr_fpm < 0);
    let vr_mag = (vr_fpm.abs() / 64 + 1) as u16;
    let me = [
        (19 << 3) | 1,
        (ew_sign << 2) | ((ew_mag >> 8) & 0x03) as u8,
        (ew_mag & 0xFF) as u8,
        (ns_sign << 7) | ((ns_mag >> 3) & 0x7F) as u8,
        (((ns_mag & 0x07) << 5) | u16::from(vr_sign << 3) | ((vr_mag >> 6) & 0x07)) as u8,
        ((vr_mag & 0x3F) << 2) as u8,
        0,
    ];
    build_adsb_df17(icao, me)
}

fn append_mode_s_iq(iq: &mut Vec<f32>, msg: &[u8], cfo_hz: f64, rng: &mut Rng, noise_sigma: f64) {
    let sr = 2_048_000.0_f64;
    let sample_period_us = 1e6 / sr;
    let start_us = 16.17;
    let total_bits = msg.len() * 8;
    let out_samples = if msg.len() == 14 { 400 } else { 260 };
    let mut phase = 0.0_f64;

    let trap = |rel: f64, a: f64, b: f64| -> f32 {
        if rel <= a - 0.04 || rel >= b + 0.04 {
            0.0
        } else if rel < a + 0.04 {
            ((rel - (a - 0.04)) / 0.08) as f32
        } else if rel > b - 0.04 {
            (((b + 0.04) - rel) / 0.08) as f32
        } else {
            1.0
        }
    };

    for n in 0..out_samples {
        let rel = f64::from(n) * sample_period_us - start_us;
        let mut v = 0.0f32;
        if (-0.1..=8.1).contains(&rel) {
            v = v
                .max(trap(rel, 0.0, 0.5))
                .max(trap(rel, 1.0, 1.5))
                .max(trap(rel, 3.5, 4.0))
                .max(trap(rel, 4.5, 5.0));
        } else if rel > 8.0 && rel <= (8.0 + total_bits as f64 + 0.1) {
            let k = (rel - 8.0).floor().clamp(0.0, (total_bits - 1) as f64) as usize;
            let lo = k.saturating_sub(1);
            let hi = (k + 1).min(total_bits - 1);
            for kk in lo..=hi {
                let bit = (msg[kk >> 3] >> (7 - (kk & 7))) & 1;
                let p0 = 8.0 + kk as f64 + if bit != 0 { 0.0 } else { 0.5 };
                v = v.max(trap(rel, p0, p0 + 0.5));
            }
        }
        let amp = 0.75 * v;
        phase += 2.0 * PI * cfo_hz / sr;
        iq.push(amp * phase.cos() as f32 + rng.normal(noise_sigma) as f32);
        iq.push(amp * phase.sin() as f32 + rng.normal(noise_sigma) as f32);
    }
}

fn make_short_mode_s_frames(icao: u32) -> ([u8; 7], [u8; 7], [u8; 7]) {
    // DF11 all-call reply with II=5
    let mut f_df11 = [0u8; 7];
    f_df11[0] = (11 << 3) | 5;
    f_df11[1] = ((icao >> 16) & 0xFF) as u8;
    f_df11[2] = ((icao >> 8) & 0xFF) as u8;
    f_df11[3] = (icao & 0xFF) as u8;
    let crc11 = adsb::compute_mode_s_crc24(&f_df11[..4]) ^ 5;
    f_df11[4] = ((crc11 >> 16) & 0xFF) as u8;
    f_df11[5] = ((crc11 >> 8) & 0xFF) as u8;
    f_df11[6] = (crc11 & 0xFF) as u8;

    // DF4 altitude reply (AC13 for 36000 ft, Q=1, M=0)
    let n_alt = ((36_000 + 1000) / 25) as u16;
    let ac13 = ((n_alt & 0x0FE0) << 2) | ((n_alt & 0x0010) << 1) | 0x0010 | (n_alt & 0x000F);
    let mut f_df4 = [0u8; 7];
    f_df4[0] = 4 << 3;
    f_df4[2] = ((ac13 >> 8) & 0x1F) as u8;
    f_df4[3] = (ac13 & 0xFF) as u8;
    let crc4 = adsb::compute_mode_s_crc24(&f_df4[..4]) ^ icao;
    f_df4[4] = ((crc4 >> 16) & 0xFF) as u8;
    f_df4[5] = ((crc4 >> 8) & 0xFF) as u8;
    f_df4[6] = (crc4 & 0xFF) as u8;

    // DF5 identity reply (squawk 7500)
    let a = 7u16;
    let b = 5u16;
    let c = 0u16;
    let d = 0u16;
    let id13 = ((a & 4) << 5)
        | ((a & 2) << 8)
        | ((a & 1) << 11)
        | ((b & 4) << 3)
        | ((b & 2) << 2)
        | ((b & 1) << 1)
        | ((c & 4) << 10)
        | ((c & 2) << 9)
        | ((c & 1) << 8)
        | ((d & 4) << 2)
        | ((d & 2) << 1)
        | (d & 1);
    let mut f_df5 = [0u8; 7];
    f_df5[0] = 5 << 3;
    f_df5[2] = ((id13 >> 8) & 0x1F) as u8;
    f_df5[3] = (id13 & 0xFF) as u8;
    let crc5 = adsb::compute_mode_s_crc24(&f_df5[..4]) ^ icao;
    f_df5[4] = ((crc5 >> 16) & 0xFF) as u8;
    f_df5[5] = ((crc5 >> 8) & 0xFF) as u8;
    f_df5[6] = (crc5 & 0xFF) as u8;
    (f_df11, f_df4, f_df5)
}

#[test]
fn adsb_1090es_golden_oracle_with_cfo_and_short_frames() {
    let mut rng = Rng::new(42);
    let icao = 0x34_51C8u32;
    let target_lat = 40.4168;
    let target_lon = -3.7038;

    let f_call = make_adsb_callsign_frame(icao, "IBE3412 ");
    let f_even = make_adsb_pos_frame(icao, target_lat, target_lon, 36_000, false);
    let f_odd = make_adsb_pos_frame(icao, target_lat, target_lon, 36_000, true);
    let f_vel = make_adsb_vel_frame(icao, -402, -214, 1024);
    let (f_df11, f_df4, f_df5) = make_short_mode_s_frames(icao);

    let mut iq = Vec::new();
    for _ in 0..3 {
        append_mode_s_iq(&mut iq, &f_call, 38_000.0, &mut rng, 0.03);
        append_mode_s_iq(&mut iq, &f_even, 38_000.0, &mut rng, 0.03);
        append_mode_s_iq(&mut iq, &f_odd, 38_000.0, &mut rng, 0.03);
        append_mode_s_iq(&mut iq, &f_vel, 38_000.0, &mut rng, 0.03);
    }
    append_mode_s_iq(&mut iq, &f_df11, 38_000.0, &mut rng, 0.02);
    append_mode_s_iq(&mut iq, &f_df4, 38_000.0, &mut rng, 0.02);
    append_mode_s_iq(&mut iq, &f_df5, 38_000.0, &mut rng, 0.02);

    // Also inject a single-bit flipped DF17 callsign frame to verify syndrome recovery.
    let mut f_call_1bit = f_call;
    f_call_1bit[6] ^= 0x04;
    append_mode_s_iq(&mut iq, &f_call_1bit, 38_000.0, &mut rng, 0.005);

    let spec = DecoderRegistry.get("adsb").expect("adsb").clone();
    let mut dec = AdsbDecoder::new(spec);
    let frames = dec.process_interleaved_iq(&iq, 2_048_000, 1.0);

    let got_call = frames
        .iter()
        .any(|f| f.icao == "3451C8" && f.callsign.as_deref() == Some("IBE3412"));
    let got_pos = frames.iter().any(|f| {
        f.icao == "3451C8"
            && f.altitude_ft == Some(36_000)
            && f.lat.is_some_and(|la| (la - target_lat).abs() < 0.01)
            && f.lon.is_some_and(|lo| (lo - target_lon).abs() < 0.01)
    });
    let got_vel = frames.iter().any(|f| {
        f.icao == "3451C8"
            && f.speed_kt.is_some_and(|s| (s - 455.0).abs() <= 2.0)
            && f.vertical_fpm == Some(1024)
    });
    let got_df11 = frames
        .iter()
        .any(|f| f.icao == "3451C8" && f.df == 11 && f.interrogator_id == Some(5));
    let got_df4 = frames
        .iter()
        .any(|f| f.icao == "3451C8" && f.df == 4 && f.altitude_ft == Some(36_000));
    let got_df5 = frames
        .iter()
        .any(|f| f.icao == "3451C8" && f.df == 5 && f.squawk.as_deref() == Some("7500"));

    assert!(got_call, "missing DF17 callsign");
    assert!(got_pos, "missing DF17 CPR global position");
    assert!(got_vel, "missing DF17 velocity");
    assert!(got_df11, "missing DF11 all-call reply");
    assert!(got_df4, "missing DF4 altitude reply");
    assert!(got_df5, "missing DF5 squawk reply");

    // Verify syndrome table directly fixes a bit in a DF17 frame.
    let mut corrupted = f_call;
    corrupted[5] ^= 0x20;
    let rx = (u32::from(corrupted[11]) << 16)
        | (u32::from(corrupted[12]) << 8)
        | u32::from(corrupted[13]);
    let syn = adsb::compute_mode_s_crc24(&corrupted[..11]) ^ rx;
    assert_eq!(adsb::find_single_bit_fix_112(syn), Some(5 * 8 + 2));

    // Also verify StreamingDecoder trait round-trip.
    dec.reset();
    let events = dec.push_audio_or_iq(&iq, 2_048_000);
    assert!(events.len() >= 12);
}

// -------------------------------------------------------------------------
// 2. APRS / AX.25 1200 AFSK
// -------------------------------------------------------------------------

fn encode_ax25_call(out: &mut Vec<u8>, call: &str, ssid: u8, last: bool) {
    let bytes = call.as_bytes();
    for i in 0..6 {
        let ch = if i < bytes.len() { bytes[i] } else { b' ' };
        out.push(ch << 1);
    }
    out.push(0x60 | ((ssid & 0x0F) << 1) | u8::from(last));
}

#[test]
fn aprs_1200_afsk_golden_oracle() {
    let mut frame = Vec::new();
    encode_ax25_call(&mut frame, "APRS", 0, false);
    encode_ax25_call(&mut frame, "EA4URE", 9, false);
    encode_ax25_call(&mut frame, "WIDE1", 1, true);
    frame.push(0x03);
    frame.push(0xF0);
    frame.extend_from_slice(b"!4025.00N/00342.20W>CQ RF");
    let fcs = aprs::crc16_ccitt_ax25(&frame);
    frame.push((fcs & 0xFF) as u8);
    frame.push((fcs >> 8) as u8);

    let mut bits = Vec::new();
    let push_flag = |b: &mut Vec<u8>| {
        for k in 0..8 {
            b.push((0x7E >> k) & 1);
        }
    };
    for _ in 0..20 {
        push_flag(&mut bits);
    }
    let mut ones = 0u8;
    for &byte in &frame {
        for k in 0..8 {
            let bit = (byte >> k) & 1;
            bits.push(bit);
            if bit != 0 {
                ones += 1;
                if ones == 5 {
                    bits.push(0);
                    ones = 0;
                }
            } else {
                ones = 0;
            }
        }
    }
    for _ in 0..4 {
        push_flag(&mut bits);
    }

    let mut rng = Rng::new(101);
    let mut audio = Vec::with_capacity(bits.len() * 20);
    let mut level = false;
    let mut phase = 0.0_f64;
    for bit in bits {
        if bit == 0 {
            level = !level;
        }
        let freq = if level { 1200.0 } else { 2200.0 };
        for _ in 0..20 {
            phase += 2.0 * PI * freq / 24_000.0;
            if phase > 2.0 * PI {
                phase -= 2.0 * PI;
            }
            audio.push(0.65 * phase.sin() as f32 + rng.normal(0.08) as f32);
        }
    }

    let spec = DecoderRegistry.get("aprs").expect("aprs").clone();
    let mut dec = AprsDecoder::new(spec);
    let pkts = dec.process_audio(&audio, 24_000);
    assert_eq!(pkts.len(), 1);
    let p = &pkts[0];
    assert_eq!(p.source, "EA4URE-9");
    assert_eq!(p.dest, "APRS");
    assert_eq!(p.path, "WIDE1-1");
    assert!((p.lat.expect("lat") - 40.4167).abs() < 0.01);
    assert!((p.lon.expect("lon") - (-3.7033)).abs() < 0.01);

    // Verify StreamingDecoder trait works at non-native 48 kHz input rate.
    let mut audio_48k = Vec::with_capacity(audio.len() * 2);
    for w in audio.windows(2) {
        audio_48k.push(w[0]);
        audio_48k.push(0.5 * (w[0] + w[1]));
    }
    dec.reset();
    let events = dec.push_audio_or_iq(&audio_48k, 48_000);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].payload["source"], "EA4URE-9");
}

// -------------------------------------------------------------------------
// 3. AIS 9600 GMSK (Types 1 & 5)
// -------------------------------------------------------------------------

fn put_bits_msb(buf: &mut [u8], bit_offset: usize, bit_len: usize, val: u64) {
    for i in 0..bit_len {
        let bit = ((val >> (bit_len - 1 - i)) & 1) as u8;
        let pos = bit_offset + i;
        if bit != 0 {
            buf[pos >> 3] |= 1u8 << (7 - (pos & 7));
        }
    }
}

fn build_hdlc_ais_bits(payload: &[u8]) -> Vec<u8> {
    let mut hdlc = payload.to_vec();
    let fcs = ais::crc16_ccitt_ais(&hdlc);
    hdlc.push((fcs & 0xFF) as u8);
    hdlc.push((fcs >> 8) as u8);

    let mut bits = Vec::new();
    let push_flag = |b: &mut Vec<u8>| {
        for k in 0..8 {
            b.push((0x7E >> k) & 1);
        }
    };
    for _ in 0..6 {
        push_flag(&mut bits);
    }
    let mut ones = 0u8;
    for byte in hdlc {
        for k in 0..8 {
            let bit = (byte >> k) & 1;
            bits.push(bit);
            if bit != 0 {
                ones += 1;
                if ones == 5 {
                    bits.push(0);
                    ones = 0;
                }
            } else {
                ones = 0;
            }
        }
    }
    for _ in 0..4 {
        push_flag(&mut bits);
    }
    bits
}

fn append_ais_gmsk_disc(disc: &mut Vec<f32>, bits: &[u8], rng: &mut Rng) {
    const GAUSS: [f32; 5] = [0.1, 0.2, 0.4, 0.2, 0.1];
    let mut rect = Vec::with_capacity(bits.len() * 5);
    let mut level = true;
    for &bit in bits {
        if bit == 0 {
            level = !level;
        }
        for _ in 0..5 {
            rect.push(if level { 0.6f32 } else { -0.6f32 });
        }
    }
    for i in 0..rect.len() {
        let mut y = 0.0f32;
        for (k, &tap) in GAUSS.iter().enumerate() {
            let idx = i.saturating_sub(k);
            y += rect[idx] * tap;
        }
        disc.push(y + rng.normal(0.04) as f32);
    }
}

#[test]
fn ais_gmsk_9600_golden_oracle_types_1_and_5() {
    let mut t1 = vec![0u8; 21];
    put_bits_msb(&mut t1, 0, 6, 1);
    put_bits_msb(&mut t1, 8, 30, 224_109_820);
    put_bits_msb(&mut t1, 50, 10, 142);
    let lon_enc = (-5.442_f64 * 600_000.0).round() as i32;
    let lat_enc = (36.135_f64 * 600_000.0).round() as i32;
    put_bits_msb(&mut t1, 61, 28, (lon_enc as u64) & 0x0FFF_FFFF);
    put_bits_msb(&mut t1, 89, 27, (lat_enc as u64) & 0x07FF_FFFF);
    put_bits_msb(&mut t1, 116, 12, 1185);

    let mut t5 = vec![0u8; 53];
    put_bits_msb(&mut t5, 0, 6, 5);
    put_bits_msb(&mut t5, 8, 30, 224_109_820);
    let ship = b"IBERIA EXPRESS";
    for i in 0..20 {
        let c = if i < ship.len() { ship[i] } else { b' ' };
        let code = if c >= 64 { c - 64 } else { c };
        put_bits_msb(&mut t5, 112 + i * 6, 6, u64::from(code));
    }
    put_bits_msb(&mut t5, 232, 8, 70);

    let mut rng = Rng::new(202);
    let mut disc = Vec::new();
    append_ais_gmsk_disc(&mut disc, &build_hdlc_ais_bits(&t1), &mut rng);
    append_ais_gmsk_disc(&mut disc, &build_hdlc_ais_bits(&t5), &mut rng);

    let spec = DecoderRegistry.get("ais").expect("ais").clone();
    let mut dec = AisDecoder::new(spec);
    let msgs = dec.process_discriminator(&disc, 48_000);

    let r1 = msgs
        .iter()
        .find(|m| m.mmsi == "224109820" && m.msg_type == 1)
        .expect("AIS Type 1");
    assert!((r1.lat.expect("lat") - 36.135).abs() < 0.01);
    assert!((r1.lon.expect("lon") - (-5.442)).abs() < 0.01);
    assert!((r1.sog_kt.expect("sog") - 14.2).abs() < 0.2);

    let r5 = msgs
        .iter()
        .find(|m| m.mmsi == "224109820" && m.msg_type == 5)
        .expect("AIS Type 5");
    assert_eq!(r5.name.as_deref(), Some("IBERIA EXPRESS"));
    assert_eq!(r5.vessel_type, Some("Cargo"));
}

// -------------------------------------------------------------------------
// 4. ACARS AM-MSK 2400
// -------------------------------------------------------------------------

#[test]
fn acars_am_msk_golden_oracle() {
    let mut body = Vec::new();
    let mut push7 = |c: u8| body.push(acars::make_odd_parity(c));
    push7(b'2');
    for &c in b".EC-MYB" {
        push7(c);
    }
    push7(0x15); // NAK
    push7(b'H');
    push7(b'1');
    push7(b'1');
    push7(0x02); // STX
    for &c in b"IB3412 POS 4025N 00342W" {
        push7(c);
    }
    push7(0x03); // ETX

    let crc = acars::crc16_arinc618(&body);
    let mut wire = vec![0x16u8, 0x16, 0x01];
    wire.extend_from_slice(&body);
    wire.push((crc & 0xFF) as u8);
    wire.push((crc >> 8) as u8);
    wire.push(0x7F);

    let mut bits = vec![1u8; 32];
    for b in wire {
        for k in 0..8 {
            bits.push((b >> k) & 1);
        }
    }
    bits.extend(std::iter::repeat_n(1u8, 16));

    let mut rng = Rng::new(404);
    let mut audio = Vec::with_capacity(bits.len() * 10);
    let mut phase = 0.0_f64;
    for bit in bits {
        let f_hz = if bit != 0 { 2400.0 } else { 1200.0 };
        for _ in 0..10 {
            phase += 2.0 * PI * f_hz / 24_000.0;
            if phase > 2.0 * PI {
                phase -= 2.0 * PI;
            }
            audio.push(0.6 * phase.sin() as f32 + rng.normal(0.05) as f32);
        }
    }

    let spec = DecoderRegistry.get("acars").expect("acars").clone();
    let mut dec = AcarsDecoder::new(spec);
    let frames = dec.process_audio(&audio, 24_000);
    assert!(!frames.is_empty(), "expected ACARS frame");
    let f = &frames[0];
    assert_eq!(f.reg, "EC-MYB");
    assert_eq!(f.label, "H1");
    assert_eq!(f.flight, "IB3412");
    assert!(f.text.contains("4025N 00342W"));
}

// -------------------------------------------------------------------------
// 5. CW Skimmer (3 concurrent stations + adjacent QRM/QRN stress)
// -------------------------------------------------------------------------

fn morse_for_char(ch: char) -> Option<&'static str> {
    match ch.to_ascii_uppercase() {
        'A' => Some(".-"),
        'B' => Some("-..."),
        'C' => Some("-.-."),
        'D' => Some("-.."),
        'E' => Some("."),
        'F' => Some("..-."),
        'G' => Some("--."),
        'H' => Some("...."),
        'I' => Some(".."),
        'J' => Some(".---"),
        'K' => Some("-.-"),
        'L' => Some(".-.."),
        'M' => Some("--"),
        'N' => Some("-."),
        'O' => Some("---"),
        'P' => Some(".--."),
        'Q' => Some("--.-"),
        'R' => Some(".-."),
        'S' => Some("..."),
        'T' => Some("-"),
        'U' => Some("..-"),
        'V' => Some("...-"),
        'W' => Some(".--"),
        'X' => Some("-..-"),
        'Y' => Some("-.--"),
        'Z' => Some("--.."),
        '0' => Some("-----"),
        '1' => Some(".----"),
        '2' => Some("..---"),
        '3' => Some("...--"),
        '4' => Some("....-"),
        '5' => Some("....."),
        '6' => Some("-...."),
        '7' => Some("--..."),
        '8' => Some("---.."),
        '9' => Some("----."),
        _ => None,
    }
}

fn add_cw_station(audio: &mut [f32], freq_hz: f64, wpm: f64, text: &str, start_sec: f64) {
    let mut dits = Vec::new();
    for ch in text.chars() {
        if ch == ' ' {
            dits.extend(std::iter::repeat_n(0u8, 4));
            continue;
        }
        let Some(pat) = morse_for_char(ch) else {
            continue;
        };
        let bytes = pat.as_bytes();
        for (k, &sym) in bytes.iter().enumerate() {
            if sym == b'.' {
                dits.push(1);
            } else {
                dits.extend(std::iter::repeat_n(1u8, 3));
            }
            if k + 1 < bytes.len() {
                dits.push(0);
            }
        }
        dits.extend(std::iter::repeat_n(0u8, 3));
    }

    let sr = 12_000.0_f64;
    let sam_per_dit = ((1.2 / wpm) * sr).round() as usize;
    let edge_sam = (0.005 * sr) as usize;
    let mut cursor = (start_sec * sr) as usize;
    let mut env = 0.0f32;
    let mut phase = 0.0_f64;
    let step = 1.0 / edge_sam.max(1) as f32;

    for d in dits {
        let target = if d != 0 { 1.0f32 } else { 0.0f32 };
        for _ in 0..sam_per_dit {
            if cursor >= audio.len() {
                return;
            }
            if env < target {
                env = (env + step).min(1.0);
            } else if env > target {
                env = (env - step).max(0.0);
            }
            phase += 2.0 * PI * freq_hz / sr;
            audio[cursor] += 0.45 * (0.5 * (1.0 - (PI as f32 * env).cos())) * phase.sin() as f32;
            cursor += 1;
        }
    }
}

#[test]
fn cw_skimmer_multichannel_and_qrm_stress() {
    let mut audio = vec![0.0f32; 18 * 12_000];
    add_cw_station(&mut audio, 656.0, 20.0, "CQ CQ DE EA4URE K", 0.3);
    add_cw_station(&mut audio, 1148.0, 25.0, "TEST DE W1AW 599", 0.4);
    add_cw_station(&mut audio, 1758.0, 16.0, "CQ DX DE G3XYZ", 0.5);

    let mut rng = Rng::new(606);
    for x in &mut audio {
        *x += rng.normal(0.03) as f32;
    }

    let spec = DecoderRegistry.get("cw").expect("cw").clone();
    let mut dec = CwDecoder::new(spec.clone());
    let mut decs = dec.process_audio(&audio, 12_000);
    decs.extend(dec.flush());

    let has_ea = decs
        .iter()
        .any(|d| d.text.contains("EA4URE") && (d.wpm - 20).abs() <= 3);
    let has_w1aw = decs
        .iter()
        .any(|d| d.text.contains("W1AW") && (d.wpm - 25).abs() <= 3);
    let has_g3xyz = decs
        .iter()
        .any(|d| d.text.contains("G3XYZ") && (d.wpm - 16).abs() <= 3);
    assert!(has_ea && has_w1aw && has_g3xyz, "decoded: {decs:?}");

    // +12 dB adjacent-channel QRM (250 Hz away) + impulsive QRN stress test
    let mut qrm_audio = vec![0.0f32; 18 * 12_000];
    add_cw_station(&mut qrm_audio, 656.0, 20.0, "CQ CQ DE EA4URE K", 0.3);
    add_cw_station(&mut qrm_audio, 906.0, 22.0, "VVV VVV DE QRM999 TEST", 0.1);
    let mut rng_qrm = Rng::new(919);
    for (i, x) in qrm_audio.iter_mut().enumerate() {
        let t = i as f64 / 12_000.0;
        *x += 1.80 * (2.0 * PI * 906.0 * t).sin() as f32 + rng_qrm.normal(0.04) as f32;
        if i % 3700 == 123 {
            *x += if i % 7400 == 123 { 0.8 } else { -0.8 };
        }
    }
    let mut dec_qrm = CwDecoder::new(spec);
    let mut qrm_decs = dec_qrm.process_audio(&qrm_audio, 12_000);
    qrm_decs.extend(dec_qrm.flush());
    assert!(
        qrm_decs.iter().any(|d| d.text.contains("EA4URE")),
        "QRM stress failed: {qrm_decs:?}"
    );
}

// -------------------------------------------------------------------------
// 6. POCSAG (512 / 1200 / 2400 bps + BCH(31,21) 1-bit & 2-bit correction)
// -------------------------------------------------------------------------

fn encode_pocsag_alpha_words(text: &str) -> Vec<u32> {
    let mut bits = Vec::new();
    for b in text.bytes() {
        let ch = b & 0x7F;
        for i in 0..7 {
            bits.push((ch >> i) & 1);
        }
    }
    let mut words = Vec::new();
    for chunk in bits.chunks(20) {
        let mut data20 = 0u32;
        for (i, &bit) in chunk.iter().enumerate() {
            data20 |= u32::from(bit) << (19 - i);
        }
        words.push(pocsag::encode_codeword((1u32 << 20) | data20));
    }
    words
}

fn encode_pocsag_numeric_words(digits: &str) -> Vec<u32> {
    let nibs: Vec<u32> = digits
        .chars()
        .map(|c| match c {
            '0'..='9' => c as u32 - '0' as u32,
            '*' => 10,
            'U' => 11,
            '-' => 13,
            ']' => 14,
            '[' => 15,
            _ => 12,
        })
        .collect();
    let mut words = Vec::new();
    for chunk in nibs.chunks(5) {
        let mut data20 = 0u32;
        for (i, &nib) in chunk.iter().enumerate() {
            data20 |= nib << (16 - i * 4);
        }
        // Pad unused nibbles with space (0xC)
        for i in chunk.len()..5 {
            data20 |= 0xCu32 << (16 - i * 4);
        }
        words.push(pocsag::encode_codeword((1u32 << 20) | data20));
    }
    words
}

fn synth_pocsag_batch(baud: u32, sample_rate_hz: u32, batch: &[u32; 16], invert: bool) -> Vec<f32> {
    let mut bits = Vec::new();
    // Preamble: alternating 1010...
    for _ in 0..288 {
        bits.push(1u8);
        bits.push(0u8);
    }
    for k in (0..32).rev() {
        bits.push(((pocsag::SYNC_CODEWORD >> k) & 1) as u8);
    }
    for &cw in batch {
        for k in (0..32).rev() {
            bits.push(((cw >> k) & 1) as u8);
        }
    }
    let sps = (sample_rate_hz / baud) as usize;
    let mut disc = Vec::with_capacity(bits.len() * sps);
    for b in bits {
        let mut v = if b != 0 { 0.8f32 } else { -0.8f32 };
        if invert {
            v = -v;
        }
        disc.extend(std::iter::repeat_n(v, sps));
    }
    disc
}

#[test]
fn pocsag_bch31_21_and_512_1200_2400_golden_oracle() {
    // 1. Direct BCH(31, 21) verification: clean, 1-bit, 2-bit, and uncorrectable 3-bit errors.
    let valid_cw = pocsag::encode_codeword((123_456u32 << 2) | 3);
    assert_eq!(pocsag::bch_syndrome(valid_cw), 0);
    assert_eq!(pocsag::correct_codeword(valid_cw), Some(valid_cw));
    // Flip 1 bit (info bit) and parity bit independently
    assert_eq!(
        pocsag::correct_codeword(valid_cw ^ (1 << 17)),
        Some(valid_cw)
    );
    assert_eq!(pocsag::correct_codeword(valid_cw ^ 1), Some(valid_cw));
    // Flip 2 bits (even parity preserved)
    assert_eq!(
        pocsag::correct_codeword(valid_cw ^ (1 << 5) ^ (1 << 22)),
        Some(valid_cw)
    );
    // Flip 3 bits (uncorrectable)
    assert_eq!(
        pocsag::correct_codeword(valid_cw ^ (1 << 4) ^ (1 << 12) ^ (1 << 25)),
        None
    );

    // 2. Full waveform decode at 512, 1200 (with 1-bit error + inverted polarity), and 2400 bps.
    let spec = DecoderRegistry.get("pocsag").expect("pocsag").clone();
    let sample_rate = 24_000;

    let addr_alpha = 0x12345u32;
    let alpha_words = encode_pocsag_alpha_words("CQ TEST PAGER");
    let mut batch_alpha = [pocsag::IDLE_CODEWORD; 16];
    batch_alpha[0] = pocsag::encode_codeword((addr_alpha << 2) | 3);
    for (i, &w) in alpha_words.iter().enumerate() {
        batch_alpha[1 + i] = w;
    }
    // Inject a 1-bit error in one message codeword to exercise BCH correction in streaming path.
    batch_alpha[2] ^= 1 << 19;

    let addr_num = 0x05432u32;
    let num_words = encode_pocsag_numeric_words("123456-789");
    let mut batch_num = [pocsag::IDLE_CODEWORD; 16];
    batch_num[2] = pocsag::encode_codeword(addr_num << 2);
    for (i, &w) in num_words.iter().enumerate() {
        batch_num[3 + i] = w;
    }

    for &(baud, invert) in &[(512u32, false), (1200, true), (2400, false)] {
        let mut dec = PocsagDecoder::with_baud(spec.clone(), baud);
        let sig_alpha = synth_pocsag_batch(baud, sample_rate, &batch_alpha, invert);
        let msgs_alpha = dec.process_discriminator(&sig_alpha, sample_rate);
        assert!(
            msgs_alpha.iter().any(|m| {
                m.baud == baud
                    && m.address == (addr_alpha << 3)
                    && m.msg_type == PocsagMsgType::Alphanumeric
                    && m.text == "CQ TEST PAGER"
                    && m.corrected_errors >= 1
            }),
            "POCSAG alpha failed @ {baud} bps (invert={invert}): {msgs_alpha:?}"
        );

        let sig_num = synth_pocsag_batch(baud, sample_rate, &batch_num, invert);
        let msgs_num = dec.process_discriminator(&sig_num, sample_rate);
        assert!(
            msgs_num.iter().any(|m| {
                m.baud == baud
                    && m.address == ((addr_num << 3) | 1)
                    && m.msg_type == PocsagMsgType::Numeric
                    && m.text == "123456-789"
            }),
            "POCSAG numeric failed @ {baud} bps (invert={invert}): {msgs_num:?}"
        );
    }

    // 3. Auto-baud mode detects 1200 bps directly via StreamingDecoder.
    let mut auto = PocsagDecoder::new(spec);
    let sig_1200 = synth_pocsag_batch(1200, sample_rate, &batch_alpha, false);
    let events = auto.push_audio_or_iq(&sig_1200, sample_rate);
    assert!(
        events
            .iter()
            .any(|e| e.payload["baud"] == 1200 && e.payload["text"] == "CQ TEST PAGER"),
        "auto-baud events: {events:?}"
    );
}

// -------------------------------------------------------------------------
// 7. FT8 (AWGN sweep, co-channel collision, Watterson Rayleigh fading)
// -------------------------------------------------------------------------

fn encode_ft8_symbols(call_to: &str, call_de: &str, grid4: &str) -> [u8; 79] {
    let a77 = pack_std_message_77(call_to, call_de, grid4);
    let a91 = attach_crc14(&a77);
    let cw = encode_ldpc_174_91(&a91);
    let mut syms = [0u8; 79];
    let mut data_idx = 0usize;
    for (s, slot) in syms.iter_mut().enumerate() {
        *slot = if s < 7 {
            ft8::COSTAS_PATTERN[s]
        } else if (36..43).contains(&s) {
            ft8::COSTAS_PATTERN[s - 36]
        } else if s >= 72 {
            ft8::COSTAS_PATTERN[s - 72]
        } else {
            let v = (cw[data_idx * 3] << 2) | (cw[data_idx * 3 + 1] << 1) | cw[data_idx * 3 + 2];
            data_idx += 1;
            ft8::GRAY_MAP[usize::from(v)]
        };
    }
    syms
}

fn synth_ft8_audio(out: &mut [f32], syms: &[u8; 79], base_freq_hz: f64, dt_sec: f64, amp: f32) {
    let start_sample = (dt_sec * f64::from(ft8::AUDIO_SR_HZ)) as usize;
    let mut phase = 0.0_f64;
    for (s, &tone) in syms.iter().enumerate() {
        let f_hz = base_freq_hz + f64::from(tone) * 6.25;
        let d_phi = 2.0 * PI * f_hz / f64::from(ft8::AUDIO_SR_HZ);
        for i in 0..ft8::WIN_SAMPLES {
            let idx = start_sample + s * ft8::WIN_SAMPLES + i;
            if idx >= out.len() {
                break;
            }
            phase += d_phi;
            if phase > 2.0 * PI {
                phase -= 2.0 * PI;
            }
            out[idx] += amp * phase.sin() as f32;
        }
    }
}

#[test]
fn ft8_ldpc_awgn_collision_and_watterson_fading() {
    let syms_ea = encode_ft8_symbols("CQ", "EA4URE", "IN80");
    let mut clean = vec![0.0f32; ft8::SLOT_SAMPLES];
    synth_ft8_audio(&mut clean, &syms_ea, 1237.5, 0.40, 1.0);

    let sig_rms = 1.0 / 2.0_f64.sqrt();
    let bw_scale = ((f64::from(ft8::AUDIO_SR_HZ) * 0.5) / 2500.0).sqrt();

    let spec = DecoderRegistry.get("ft8").expect("ft8").clone();
    let mut decoder = Ft8Decoder::new(spec);

    let snrs = [5.0, 0.0, -6.0, -10.0, -14.0, -16.0, -18.0];
    let mut min_passing = 99.0_f64;
    let mut pass_minus_10 = false;
    for (idx, &snr_db) in snrs.iter().enumerate() {
        let sigma = sig_rms * 10.0_f64.powf(-snr_db / 20.0) * bw_scale;
        let mut rng = Rng::new(300 + idx as u64);
        let noisy: Vec<f32> = clean
            .iter()
            .map(|&s| s + rng.normal(sigma) as f32)
            .collect();
        let decs = decoder.decode_slot(&noisy, ft8::AUDIO_SR_HZ);
        let hit = decs.iter().any(|d| d.message == "CQ EA4URE IN80");
        if hit {
            min_passing = min_passing.min(snr_db);
        }
        if (snr_db - (-10.0)).abs() < 0.1 && hit {
            pass_minus_10 = true;
        }
    }
    assert!(
        pass_minus_10,
        "FT8 failed at -10 dB (min_passing={min_passing} dB)"
    );
    eprintln!("FT8 synthetic AWGN min_decoded_SNR_2500Hz = {min_passing:.1} dB");

    // Overlapping 2-station co-channel collision on exact same 1500.0 Hz tone
    let syms_w1 = encode_ft8_symbols("CQ", "W1AW", "FN31");
    let mut collision = vec![0.0f32; ft8::SLOT_SAMPLES];
    synth_ft8_audio(&mut collision, &syms_ea, 1500.0, 0.40, 1.0);
    synth_ft8_audio(&mut collision, &syms_w1, 1500.0, 0.48, 0.18);
    let mut rng_col = Rng::new(777);
    for x in &mut collision {
        *x += rng_col.normal(0.15) as f32;
    }
    let col_events = decoder.decode_window(&collision, ft8::AUDIO_SR_HZ, "2026-12-25T19:00:00Z");
    assert!(
        col_events
            .iter()
            .any(|e| e.payload["message"] == "CQ EA4URE IN80"),
        "collision missing EA4URE: {col_events:?}"
    );
    assert!(
        col_events
            .iter()
            .any(|e| e.payload["message"] == "CQ W1AW FN31"),
        "collision missing W1AW: {col_events:?}"
    );

    // Watterson 2-path HF Rayleigh fading + 1.0 Hz Doppler spread @ -8 dB AWGN
    let start_sample = (0.40 * f64::from(ft8::AUDIO_SR_HZ)) as usize;
    let mut analytic = vec![(0.0_f64, 0.0_f64); ft8::SLOT_SAMPLES];
    let mut phase = 0.0_f64;
    for (s, &tone) in syms_ea.iter().enumerate() {
        let f_hz = 1237.5 + f64::from(tone) * 6.25;
        let d_phi = 2.0 * PI * f_hz / f64::from(ft8::AUDIO_SR_HZ);
        for i in 0..ft8::WIN_SAMPLES {
            let idx = start_sample + s * ft8::WIN_SAMPLES + i;
            if idx >= ft8::SLOT_SAMPLES {
                break;
            }
            phase += d_phi;
            if phase > 2.0 * PI {
                phase -= 2.0 * PI;
            }
            analytic[idx] = (phase.sin(), -phase.cos());
        }
    }
    let alpha = (-2.0 * PI * 1.0 / f64::from(ft8::AUDIO_SR_HZ)).exp();
    let innov_scale = ((1.0 - alpha * alpha) * 0.25).sqrt();
    let mut rng_fade = Rng::new(909);
    let mut c1 = (0.7_f64, 0.0_f64);
    let mut c2 = (0.0_f64, 0.7_f64);
    let path_delay = 24usize;
    let sigma_fade = sig_rms * 10.0_f64.powf(8.0 / 20.0) * bw_scale;
    let mut faded = vec![0.0f32; ft8::SLOT_SAMPLES];
    for i in 0..ft8::SLOT_SAMPLES {
        c1.0 = alpha * c1.0 + innov_scale * rng_fade.normal(1.0);
        c1.1 = alpha * c1.1 + innov_scale * rng_fade.normal(1.0);
        c2.0 = alpha * c2.0 + innov_scale * rng_fade.normal(1.0);
        c2.1 = alpha * c2.1 + innov_scale * rng_fade.normal(1.0);
        let z1 = analytic[i];
        let z2 = if i >= path_delay {
            analytic[i - path_delay]
        } else {
            (0.0, 0.0)
        };
        let re = (c1.0 * z1.0 - c1.1 * z1.1) + (c2.0 * z2.0 - c2.1 * z2.1);
        faded[i] = re as f32 + rng_fade.normal(sigma_fade) as f32;
    }
    let fade_decs = decoder.decode_slot(&faded, ft8::AUDIO_SR_HZ);
    assert!(
        fade_decs.iter().any(|d| d.message == "CQ EA4URE IN80"),
        "Watterson fading failed: {fade_decs:?}"
    );
}

/// Channel symbols of `CQ K1ABC FN42` as printed by WSJT-X `ft8code`, so these tests do not depend
/// on our own encoder.
const FT8CODE_K1ABC: &str =
    "3140652000000001005476704606021533433140652736011047517007334745455133543140652";

/// `FT8CODE_K1ABC` in noise, at an SNR in the WSJT-X 2500 Hz convention. `fade_hz` adds a sinusoidal
/// amplitude fade that reaches zero, keeping the mean power.
fn ft8_reference_slot(snr_db: f64, freq_hz: f64, fade_hz: f64, seed: u64) -> Vec<f32> {
    let syms: Vec<u8> = FT8CODE_K1ABC.bytes().map(|b| b - b'0').collect();
    let mut audio = vec![0.0f32; ft8::SLOT_SAMPLES];
    synth_ft8_audio(
        &mut audio,
        &syms.try_into().expect("79 symbols"),
        freq_hz,
        0.63,
        1.0,
    );
    let sigma = (0.5 * 6_000.0 / 2_500.0 * 10f64.powf(-snr_db / 10.0)).sqrt();
    let mut rng = Rng::new(seed);
    for (i, x) in audio.iter_mut().enumerate() {
        let t = i as f64 / f64::from(ft8::AUDIO_SR_HZ);
        let fade = if fade_hz > 0.0 {
            2f64.sqrt() * (PI * fade_hz * t).sin()
        } else {
            1.0
        };
        *x = (f64::from(*x) * fade + rng.normal(sigma)) as f32 * 0.05;
    }
    audio
}

fn ft8_decoder() -> Ft8Decoder {
    Ft8Decoder::new(DecoderRegistry.get("ft8").expect("ft8").clone())
}

#[test]
fn ft8_reports_snr_in_2500_hz() {
    let mut decoder = ft8_decoder();
    for (i, snr) in [10.0, 0.0, -10.0, -15.0, -18.0].into_iter().enumerate() {
        let audio = ft8_reference_slot(snr, 1_234.4, 0.0, 50 + i as u64);
        let found = decoder.decode_slot(&audio, ft8::AUDIO_SR_HZ);
        assert_eq!(found.len(), 1, "{snr} dB: {found:?}");
        let d = &found[0];
        assert_eq!(d.message, "CQ K1ABC FN42");
        assert!(
            (f64::from(d.snr_db) - snr).abs() <= 2.0,
            "reported {} for {snr} dB",
            d.snr_db
        );
        assert!((d.audio_hz - 1_234.4).abs() <= 2.0, "{} Hz", d.audio_hz);
        assert!((d.dt_sec - 0.13).abs() <= 0.1, "dt {}", d.dt_sec);
    }
}

#[test]
fn ft8_decodes_weak_and_fading_signals() {
    let mut decoder = ft8_decoder();
    // The previous decoder found under half of the steady signals at -18 dB and none at -20 dB.
    for (snr, fade_hz, needed) in [(-18.0, 0.0, 8), (-20.0, 0.0, 4), (-16.0, 0.3, 6)] {
        let hits = (0..8u64)
            .filter(|&seed| {
                let freq = 700.0 + 211.3 * seed as f64;
                let audio = ft8_reference_slot(snr, freq, fade_hz, 70 + seed);
                decoder
                    .decode_slot(&audio, ft8::AUDIO_SR_HZ)
                    .iter()
                    .any(|d| d.message == "CQ K1ABC FN42")
            })
            .count();
        assert!(
            hits >= needed,
            "{snr} dB, fade {fade_hz} Hz: {hits}/8 decoded"
        );
    }
}

#[test]
fn ft8_decodes_at_the_edges_of_the_audio_band() {
    let mut decoder = ft8_decoder();
    for freq in [198.0, 2_950.0] {
        let audio = ft8_reference_slot(-5.0, freq, 0.0, 90);
        let found = decoder.decode_slot(&audio, ft8::AUDIO_SR_HZ);
        assert_eq!(found.len(), 1, "{freq} Hz: {found:?}");
        assert!((f64::from(found[0].snr_db) + 5.0).abs() <= 2.0);
    }
}

#[test]
fn ft8_decodes_nothing_from_noise() {
    let mut decoder = ft8_decoder();
    for seed in 0..8 {
        let noise = ft8_reference_slot(-60.0, 1_500.0, 0.0, 500 + seed);
        let found = decoder.decode_slot(&noise, ft8::AUDIO_SR_HZ);
        assert!(found.is_empty(), "seed {seed}: {found:?}");
    }
}

// -------------------------------------------------------------------------
// 8. FT4 (4-GFSK Costas A/B/C/D + 77-bit XOR whitening + LDPC(174,91))
// -------------------------------------------------------------------------

#[test]
fn ft4_ldpc_costas_golden_oracle() {
    let mut a77 = pack_std_message_77("CQ", "EA4URE", "IN80");
    ft4::xor_ft4_payload(&mut a77);
    let a91 = attach_crc14(&a77);
    let cw: [u8; LDPC_N] = encode_ldpc_174_91(&a91);
    let syms = ft4::encode_symbols_from_codeword(&cw);

    let mut clean = vec![0.0f32; ft4::SLOT_SAMPLES];
    let start_sample = (0.50 * f64::from(ft4::AUDIO_SR_HZ)) as usize;
    let base_freq_hz = 1250.0;
    let mut phase = 0.0_f64;
    for (s, &tone) in syms.iter().enumerate() {
        let f_hz = base_freq_hz + f64::from(tone) * ft4::TONE_SPACING_HZ;
        let d_phi = 2.0 * PI * f_hz / f64::from(ft4::AUDIO_SR_HZ);
        for i in 0..ft4::WIN_SAMPLES {
            let idx = start_sample + s * ft4::WIN_SAMPLES + i;
            if idx >= clean.len() {
                break;
            }
            phase += d_phi;
            if phase > 2.0 * PI {
                phase -= 2.0 * PI;
            }
            clean[idx] += phase.sin() as f32;
        }
    }

    let sig_rms = 1.0 / 2.0_f64.sqrt();
    let bw_scale = ((f64::from(ft4::AUDIO_SR_HZ) * 0.5) / 2500.0).sqrt();
    let spec = DecoderRegistry.get("ft4").expect("ft4").clone();
    let mut decoder = Ft4Decoder::new(spec);

    let mut pass_minus_10 = false;
    let mut min_passing = 99.0_f64;
    for (idx, &snr_db) in [5.0, 0.0, -6.0, -10.0, -14.0].iter().enumerate() {
        let sigma = sig_rms * 10.0_f64.powf(-snr_db / 20.0) * bw_scale;
        let mut rng = Rng::new(500 + idx as u64);
        let noisy: Vec<f32> = clean
            .iter()
            .map(|&s| s + rng.normal(sigma) as f32)
            .collect();
        let events = decoder.decode_window(&noisy, ft4::AUDIO_SR_HZ, "2026-12-25T19:00:00Z");
        let hit = events
            .iter()
            .any(|e| e.payload["message"] == "CQ EA4URE IN80");
        if hit {
            min_passing = min_passing.min(snr_db);
        }
        if (snr_db - (-10.0)).abs() < 0.1 && hit {
            pass_minus_10 = true;
        }
    }
    eprintln!("FT4 synthetic AWGN min_decoded_SNR_2500Hz = {min_passing:.1} dB");
    assert!(
        pass_minus_10,
        "FT4 failed at -10 dB (min_passing={min_passing} dB)"
    );
}

// -------------------------------------------------------------------------
// 9. NOAA APT (2400 Hz AM subcarrier envelope + Sync A & Sync B)
// -------------------------------------------------------------------------

#[test]
fn noaa_apt_sync_a_and_b_scanline_assembly() {
    let fs = 48_000.0_f64;
    let lines = 4usize;
    let total_samples = (fs * 0.5 * lines as f64 + fs * 0.1) as usize;
    let mut iq = Vec::with_capacity(total_samples * 2);
    let mut fm_phase = 0.0_f64;
    let mut sub_phase = 0.0_f64;

    for i in 0..total_samples {
        let pix_pos = (i as f64 / fs) * noaa_apt::PIXEL_RATE_HZ;
        let col = (pix_pos as usize) % noaa_apt::LINE_WIDTH;
        let env = if col < 39 {
            if noaa_apt::SYNC_A_TEMPLATE[col] > 0.0 {
                0.95
            } else {
                0.05
            }
        } else if (noaa_apt::CHANNEL_B_OFFSET..noaa_apt::CHANNEL_B_OFFSET + 39).contains(&col) {
            if noaa_apt::SYNC_B_TEMPLATE[col - noaa_apt::CHANNEL_B_OFFSET] > 0.0 {
                0.95
            } else {
                0.05
            }
        } else {
            0.1 + 0.8 * (col as f32 / noaa_apt::LINE_WIDTH as f32)
        };
        sub_phase += 2.0 * PI * noaa_apt::SUBCARRIER_HZ / fs;
        if sub_phase > 2.0 * PI {
            sub_phase -= 2.0 * PI;
        }
        let audio = env * sub_phase.sin() as f32;
        let inst_freq = 17_000.0 * f64::from(audio);
        fm_phase += 2.0 * PI * inst_freq / fs;
        if fm_phase > 2.0 * PI {
            fm_phase -= 2.0 * PI;
        }
        if fm_phase < -2.0 * PI {
            fm_phase += 2.0 * PI;
        }
        iq.push(fm_phase.cos() as f32);
        iq.push(fm_phase.sin() as f32);
    }

    let spec = DecoderRegistry.get("noaa-apt").expect("noaa-apt").clone();
    let mut dec = NoaaAptDecoder::new(spec);
    let out = dec.process_interleaved_iq(&iq, 48_000);
    assert!(out.len() >= 3, "decoded lines: {}", out.len());
    let synced_lines = out.iter().filter(|l| l.synced).count();
    let max_sync_a = out.iter().map(|l| l.sync_a_score).fold(-1.0f32, f32::max);
    let max_sync_b = out.iter().map(|l| l.sync_b_score).fold(-1.0f32, f32::max);
    assert!(synced_lines >= 2, "synced lines: {synced_lines}");
    assert!(max_sync_a >= 0.5, "max_sync_a={max_sync_a}");
    assert!(max_sync_b >= 0.5, "max_sync_b={max_sync_b}");
    assert!(out.iter().all(|l| l.pixels.len() == noaa_apt::LINE_WIDTH));

    // Verify StreamingDecoder trait output shape
    dec.reset();
    let events = dec.push_audio_or_iq(&iq, 48_000);
    assert!(events.len() >= 3);
    assert_eq!(events[0].payload["width"], noaa_apt::LINE_WIDTH);
}

/// APT line content at a fractional pixel position: both sync pulses over a brightness ramp.
fn apt_envelope(pix_pos: f64) -> f64 {
    let col = (pix_pos as usize) % noaa_apt::LINE_WIDTH;
    let sync = |t: f32| if t > 0.0 { 0.95 } else { 0.05 };
    if let Some(&t) = noaa_apt::SYNC_A_TEMPLATE.get(col) {
        sync(t)
    } else if let Some(&t) = col
        .checked_sub(noaa_apt::CHANNEL_B_OFFSET)
        .and_then(|c| noaa_apt::SYNC_B_TEMPLATE.get(c))
    {
        sync(t)
    } else {
        0.1 + 0.8 * col as f64 / noaa_apt::LINE_WIDTH as f64
    }
}

/// FM-modulated APT at 48 kHz starting at `first_pixel` of a line, in noise of `cnr_db` over the
/// whole 48 kHz.
fn synth_apt_iq(seconds: f64, first_pixel: f64, cnr_db: f64, seed: u64) -> Vec<f32> {
    let fs = 48_000.0;
    let sigma = (0.5 * 10f64.powf(-cnr_db / 10.0)).sqrt();
    let mut rng = Rng::new(seed);
    let mut phase = 0.0f64;
    (0..(seconds * fs) as usize)
        .flat_map(|i| {
            let t = i as f64 / fs;
            let env = apt_envelope(first_pixel + t * noaa_apt::PIXEL_RATE_HZ);
            let audio = env * (2.0 * PI * noaa_apt::SUBCARRIER_HZ * t).sin();
            phase = (phase + 2.0 * PI * 17_000.0 * audio / fs) % (2.0 * PI);
            [
                (phase.cos() + rng.normal(sigma)) as f32,
                (phase.sin() + rng.normal(sigma)) as f32,
            ]
        })
        .collect()
}

fn apt_decoder() -> NoaaAptDecoder {
    NoaaAptDecoder::new(DecoderRegistry.get("noaa-apt").expect("noaa-apt").clone())
}

/// One-pole low-pass (`feedback` near 1 gives strongly coloured noise).
fn coloured_noise(samples: usize, feedback: f64, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let mut y = 0.0;
    (0..samples)
        .map(|_| {
            y = feedback * y + rng.normal(0.3);
            y as f32
        })
        .collect()
}

#[test]
fn noaa_apt_emits_nothing_from_noise() {
    let mut events = 0;
    for seed in 0..2u64 {
        for feedback in [0.0, 0.6, 0.95] {
            // 60 s of IQ: white, then with the noise power concentrated near the carrier.
            let i = coloured_noise(48_000 * 60, feedback, 10 + seed);
            let q = coloured_noise(48_000 * 60, feedback, 900 + seed);
            let iq: Vec<f32> = i.iter().zip(&q).flat_map(|(&i, &q)| [i, q]).collect();
            let mut dec = apt_decoder();
            for block in iq.chunks(9_600) {
                events += dec.push_audio_or_iq(block, 48_000).len();
            }
            // The same noise as subcarrier audio, which skips the discriminator.
            dec.reset();
            events += dec.push_am_audio(&i, 48_000).len();
        }
    }
    assert_eq!(events, 0, "scanlines decoded from noise");
}

#[test]
fn noaa_apt_locks_mid_line_and_releases_after_the_signal() {
    // The recording starts 1000 pixels into a line, far from the next sync pulse.
    let mut iq = synth_apt_iq(20.0, 1000.0, 12.0, 42);
    let noise = coloured_noise(2 * 48_000 * 40, 0.0, 43);
    iq.extend(noise);
    let mut dec = apt_decoder();
    let mut lines = Vec::new();
    // An odd block size exercises resampling across block boundaries.
    for block in iq.chunks(2 * 1_013) {
        lines.extend(dec.process_interleaved_iq(block, 48_000));
    }
    let synced: Vec<_> = lines.iter().filter(|l| l.synced).collect();
    // 20 s hold 39 whole lines after the partial first one.
    assert!(
        (38..=39).contains(&synced.len()),
        "synced lines: {}",
        synced.len()
    );
    assert!(lines.len() <= synced.len() + 9, "lines: {}", lines.len());
    // Geometry: every synced line has the brightness ramp in the right columns.
    for l in synced {
        let mean = |r: std::ops::Range<usize>| -> f64 {
            let n = r.len() as f64;
            l.pixels[r].iter().map(|&p| f64::from(p)).sum::<f64>() / n
        };
        let (left, right) = (mean(100..300), mean(1800..2000));
        assert!(right > left + 80.0, "ramp {left:.0} -> {right:.0}");
    }
}

// -------------------------------------------------------------------------
// 10. Meteor-M2 LRPT (OQPSK + Viterbi K=7 + PN + RS(255,223) + CADU + SIMG)
// -------------------------------------------------------------------------

#[test]
fn meteor_lrpt_pn_and_dual_basis_ccsds_vectors() {
    let expected_prefix: [u8; 16] = [
        0xFF, 0x48, 0x0E, 0xC0, 0x9A, 0x0D, 0x70, 0xBC, 0x8E, 0x2C, 0x93, 0xAD, 0xA7, 0xB7, 0x46,
        0xCE,
    ];
    let pn = meteor_lrpt::ccsds_pn_sequence();
    assert_eq!(&pn[..16], &expected_prefix);

    for sym in 0u8..=255 {
        let dual = meteor_lrpt::conv_to_dual_basis(sym);
        assert_eq!(meteor_lrpt::dual_to_conv_basis(dual), sym);
    }
}

#[test]
fn meteor_lrpt_rs255_223_correction_and_interleaving() {
    let mut msg = [0u8; meteor_lrpt::RS_K];
    for (i, slot) in msg.iter_mut().enumerate() {
        *slot = ((i * 37 + 13) & 0xFF) as u8;
    }

    for dual_basis in [true, false] {
        let clean = meteor_lrpt::rs_encode_block(&msg, dual_basis);

        // 0 errors
        let mut blk = clean;
        assert_eq!(meteor_lrpt::rs_decode_block(&mut blk, dual_basis), Ok(0));
        assert_eq!(blk, clean);

        // Exactly t = 16 symbol errors (spanning message and parity bytes)
        let mut blk16 = clean;
        for k in 0..meteor_lrpt::RS_T {
            let pos = (k * 15) % meteor_lrpt::RS_N;
            blk16[pos] ^= (k as u8).wrapping_mul(19).wrapping_add(1);
        }
        assert_eq!(
            meteor_lrpt::rs_decode_block(&mut blk16, dual_basis),
            Ok(meteor_lrpt::RS_T)
        );
        assert_eq!(blk16, clean);

        // 17 symbol errors -> uncorrectable
        let mut blk17 = clean;
        for k in 0..=meteor_lrpt::RS_T {
            let pos = k * 14;
            blk17[pos] ^= 0xA5;
        }
        assert_eq!(
            meteor_lrpt::rs_decode_block(&mut blk17, dual_basis),
            Err(RsError::Uncorrectable)
        );
    }

    // Interleaved I=4 payload with 16 errors in each block (64 total)
    let mut vcdu = [0u8; meteor_lrpt::VCDU_LEN];
    for (i, b) in vcdu.iter_mut().enumerate() {
        *b = ((i * 29 + 7) & 0xFF) as u8;
    }
    let clean_payload = meteor_lrpt::rs_encode_interleaved(&vcdu, true);
    let mut noisy_payload = clean_payload;
    for interleave in 0..meteor_lrpt::RS_INTERLEAVE {
        for k in 0..meteor_lrpt::RS_T {
            let idx = (k * 15) * meteor_lrpt::RS_INTERLEAVE + interleave;
            noisy_payload[idx] ^= 0x5A ^ (interleave as u8);
        }
    }
    let (decoded_vcdu, stats) = meteor_lrpt::rs_decode_interleaved(&mut noisy_payload, true);
    assert!(stats.is_valid());
    assert_eq!(stats.total_errors_corrected, 64);
    assert_eq!(stats.block_errors, [Some(16); 4]);
    assert_eq!(decoded_vcdu, vcdu);
}

#[test]
fn meteor_lrpt_end_to_end_awgn_loopback_and_ambiguity_resolution() {
    // Build 2 MSU-MR packets (imagery APID 64 spanning across VCDU boundary + APID 70 telemetry)
    let pkt1 = MsuMrPacket {
        apid: 64,
        seq_flags: 0b11,
        seq_count: 101,
        payload: (0..950).map(|i| ((i * 7 + 3) & 0xFF) as u8).collect(),
    };
    let pkt2 = MsuMrPacket {
        apid: 70,
        seq_flags: 0b11,
        seq_count: 102,
        payload: vec![0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0x02, 0x03, 0x04],
    };
    let mut stream = pkt1.encode();
    stream.extend_from_slice(&pkt2.encode());

    let mut mpdu0 = [0xAAu8; meteor_lrpt::MPDU_DATA_LEN];
    mpdu0.copy_from_slice(&stream[..meteor_lrpt::MPDU_DATA_LEN]);
    let mut mpdu1 = [0x00u8; meteor_lrpt::MPDU_DATA_LEN];
    let rem = stream.len() - meteor_lrpt::MPDU_DATA_LEN;
    mpdu1[..rem].copy_from_slice(&stream[meteor_lrpt::MPDU_DATA_LEN..]);
    // Pad remainder with a CCSDS idle Space Packet (APID = 2047)
    let idle_len = meteor_lrpt::MPDU_DATA_LEN - rem - 6;
    let idle_pkt = MsuMrPacket {
        apid: 2047,
        seq_flags: 0b11,
        seq_count: 0,
        payload: vec![0xAA; idle_len],
    }
    .encode();
    mpdu1[rem..rem + idle_pkt.len()].copy_from_slice(&idle_pkt);

    let frames_tx = [
        CaduFrame {
            vcdu_version: 1,
            scid: 0x1A,
            vcid: 5,
            counter: 42,
            signaling: 0,
            mpdu_header_ptr: 0,
            mpdu_data: mpdu0,
            rs_stats: RsFrameStats::default(),
        },
        CaduFrame {
            vcdu_version: 1,
            scid: 0x1A,
            vcid: 5,
            counter: 43,
            signaling: 0,
            mpdu_header_ptr: 0x7FF,
            mpdu_data: mpdu1,
            rs_stats: RsFrameStats::default(),
        },
    ];

    let mut tx_wire = Vec::with_capacity(meteor_lrpt::CADU_LEN * frames_tx.len());
    for f in &frames_tx {
        tx_wire.extend_from_slice(&meteor_lrpt::encode_cadu(f, true));
    }

    let spec = DecoderRegistry
        .get("meteor-lrpt")
        .expect("meteor-lrpt")
        .clone();
    assert_eq!(spec.status, DecoderStatus::Experimental);

    // Encode with CCSDS K=7 + add AWGN, then every rotation and I/Q swap a receiver can introduce.
    // Swapping and rotating together also covers an inverted G2.
    let mut rng = Rng::new(2026);
    for variant in 0..8 {
        let mut noisy = |s: i8| {
            (f64::from(s) + rng.normal(32.0))
                .round()
                .clamp(-127.0, 127.0) as i8
        };
        let rx_syms: Vec<(i8, i8)> = meteor_lrpt::conv_encode_bytes(&tx_wire, false, 128)
            .into_iter()
            .map(|(a, b)| {
                let (mut i, mut q) = (noisy(a), noisy(b));
                if variant & 4 != 0 {
                    (i, q) = (q, i);
                }
                for _ in 0..variant & 3 {
                    (i, q) = (-q, i);
                }
                (i, q)
            })
            .collect();

        let mut dec = MeteorLrptDecoder::new(spec.clone());
        let (mut cadus, mut packets) = dec.process_soft_symbols(&rx_syms);
        let (tail_cadus, tail_pkts) = dec.flush_soft_symbols();
        cadus.extend(tail_cadus);
        packets.extend(tail_pkts);

        assert_eq!(cadus.len(), 2, "variant {variant}: expected both CADUs");
        assert!(
            cadus.iter().all(|c| c.rs_stats.is_valid()),
            "expected zero RS failures: {cadus:?}"
        );
        assert_eq!(cadus[0].counter, 42);
        assert_eq!(cadus[1].counter, 43);
        assert_eq!(cadus[0].scid, 0x1A);
        assert_eq!(cadus[0].vcid, 5);
        assert_eq!(packets, [pkt1.clone(), pkt2.clone()]);
        assert!(packets[0].is_imagery());
        assert!(packets[1].is_telemetry());
    }
}

#[test]
fn meteor_lrpt_oqpsk_demod_and_simg_hook() {
    // The demodulator returns the symbols that were sent, up to the OQPSK sign ambiguity.
    let mut rng = Rng::new(72);
    let mod_syms: Vec<(f32, f32)> = (0..12_000)
        .map(|_| {
            let bits = rng.next_u64();
            let level = |b: u64| if b & 1 == 1 { 1.0 } else { -1.0 };
            (level(bits >> 20), level(bits >> 40))
        })
        .collect();
    let mut demod = OqpskDemodulator::new(OqpskDemodConfig::default());
    let mut soft = demod.push_iq(&meteor_lrpt::oqpsk_modulate_symbols(&mod_syms, 4, 0.5));
    soft.extend(demod.flush());
    assert_eq!(demod.symbol_rate(), Some(SymbolRate::Rate72k));
    assert!(demod.lock_metric() > 0.3, "{}", demod.lock_metric());
    let sent: Vec<f32> = mod_syms.iter().flat_map(|&(i, q)| [i, q]).collect();
    // Skip the loops' first milliseconds, then find the alignment.
    let best = (0..40)
        .map(|shift| {
            let mut agree = [0i32; 2];
            for n in 2_000..20_000 {
                agree[n % 2] += (soft[n + shift] * sent[n]).signum() as i32;
            }
            agree[0].abs() + agree[1].abs()
        })
        .max();
    assert_eq!(best, Some(18_000), "every bit must match");

    // Progressive SIMG byte output hook & bow-tie geometric rectification
    let width = 32u32;
    let raw_row: Vec<u8> = (0..width as usize).map(|x| (x * 8) as u8).collect();
    let rectified = meteor_lrpt::rectify_swath_row(&raw_row, 1, width as usize, 0.95);
    assert_eq!(rectified.len(), width as usize);

    let mut asm = SimgTileAssembler::new(width, 2, 1);
    assert!(asm.push_row(&rectified, 1_000).is_none());
    let strip = asm.push_row(&rectified, 1_020).expect("strip of 2 rows");
    let wire = SimgTileAssembler::encode_simg_bytes(&strip).expect("SIMG encode");
    let decoded_simg = SimgFrame::decode(&wire).expect("SIMG decode");
    assert_eq!(decoded_simg.width, width);
    assert_eq!(decoded_simg.row_index, 0);
    assert_eq!(decoded_simg.row_count, 2);
    assert_eq!(decoded_simg.flags, 0);

    assert!(asm.push_row(&rectified, 1_040).is_none());
    let final_tile = asm.finalize(1_060).expect("final partial tile");
    assert_eq!(
        final_tile.flags & SimgFrame::FLAG_FINAL_TILE,
        SimgFrame::FLAG_FINAL_TILE
    );
    assert_eq!(final_tile.row_index, 2);
    assert_eq!(final_tile.row_count, 1);
}

// -------------------------------------------------------------------------
// 11. DMR Tier II (ETSI TS 102 361-1)
// -------------------------------------------------------------------------

#[test]
fn dmr_tier2_burst_cach_slot_bptc_crc_rs_and_noise_rejection() {
    let spec = DecoderRegistry.get("dmr").expect("dmr").clone();
    assert_eq!(spec.status, DecoderStatus::Experimental);
    let mut rng = Rng::new(0xD001_0001);

    // 1. BS Data CSBK burst with CACH, Color Code 7, CRC-CCITT-16 mask 0xA5A5, + noise.
    let mut csbk_payload = [
        0x87u8, 0x00, 0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0, 0, 0,
    ];
    let csbk_crc = dmr::crc16_ccitt(&csbk_payload[..10]) ^ 0xA5A5;
    csbk_payload[10..12].copy_from_slice(&csbk_crc.to_be_bytes());

    let csbk_dibits = dmr::build_data_burst_dibits(
        DmrSyncKind::BsData,
        7,
        DmrDataType::Csbk,
        &csbk_payload,
        Some((1, 0, 0b01)),
    );
    let mut disc = Vec::new();
    for &d in &csbk_dibits {
        let lvl = dmr::dibit_to_symbol(d);
        for _ in 0..5 {
            disc.push(lvl + rng.normal(0.06) as f32);
        }
    }

    // 2. MS Data Voice LC Header burst with Color Code 3 and RS(12,9) mask 0x969696.
    let lc_data9 = [0x00u8, 0x00, 0x00, 0x00, 0x23, 0xF0, 0x20, 0x71, 0x23];
    let mut lc_payload = dmr::rs12_9_encode(&lc_data9);
    lc_payload[9] ^= 0x96;
    lc_payload[10] ^= 0x96;
    lc_payload[11] ^= 0x96;
    let lc_dibits = dmr::build_data_burst_dibits(
        DmrSyncKind::MsData,
        3,
        DmrDataType::VoiceLcHeader,
        &lc_payload,
        None,
    );
    // Add gap between bursts.
    for _ in 0..40 {
        disc.push(rng.normal(0.2) as f32);
    }
    for &d in &lc_dibits {
        let lvl = dmr::dibit_to_symbol(d);
        for _ in 0..5 {
            disc.push(lvl + rng.normal(0.04) as f32);
        }
    }

    // 3. Corrupted CSBK (bad CRC) must be flagged crc_valid == false and emit no parsed csbk.
    let mut bad_csbk = csbk_payload;
    bad_csbk[3] ^= 0xFF;
    let bad_dibits = dmr::build_data_burst_dibits(
        DmrSyncKind::BsData,
        5,
        DmrDataType::Csbk,
        &bad_csbk,
        Some((0, 1, 0b00)),
    );
    for _ in 0..40 {
        disc.push(rng.normal(0.2) as f32);
    }
    for &d in &bad_dibits {
        let lvl = dmr::dibit_to_symbol(d);
        disc.extend(std::iter::repeat_n(lvl, 5));
    }

    let mut dec = DmrDecoder::new(spec.clone());
    let events = dec.push_audio_or_iq(&disc, 24_000);
    assert_eq!(events.len(), 3, "expected 3 DMR burst events");

    assert_eq!(events[0].payload["sync_kind"], "bs_data");
    assert_eq!(events[0].payload["color_code"], 7);
    assert_eq!(events[0].payload["data_type"], "csbk");
    assert_eq!(events[0].payload["crc_valid"], true);
    assert_eq!(events[0].payload["cach"]["at"], 1);
    assert_eq!(events[0].payload["cach"]["tc"], 0);
    assert_eq!(events[0].payload["cach"]["lcss"], 1);
    assert_eq!(events[0].payload["csbk"]["opcode"], 7);
    assert_eq!(events[0].payload["csbk"]["lb"], true);
    assert!(events[0].snr_db_x10.unwrap_or(0) > 100);

    assert_eq!(events[1].payload["sync_kind"], "ms_data");
    assert_eq!(events[1].payload["color_code"], 3);
    assert_eq!(events[1].payload["data_type"], "voice_lc_header");
    assert_eq!(events[1].payload["crc_valid"], true);
    assert_eq!(events[1].payload["link_control"]["dst_id"], 0x0000_23F0);
    assert_eq!(events[1].payload["link_control"]["src_id"], 0x0020_7123);

    assert_eq!(events[2].payload["data_type"], "csbk");
    assert_eq!(events[2].payload["crc_valid"], false);
    assert!(events[2].payload.get("csbk").is_none());

    // 4. Pure Gaussian noise produces zero false-positive bursts.
    let mut noise_dec = DmrDecoder::new(spec);
    let noise: Vec<f32> = (0..24_000 * 2).map(|_| rng.normal(0.6) as f32).collect();
    assert_eq!(noise_dec.push_audio_or_iq(&noise, 24_000), []);
}

// -------------------------------------------------------------------------
// 12. LoRa CSS (SF7..SF12, Gray, Deinterleave, Hamming, Whitening, CRC-16)
// -------------------------------------------------------------------------

#[test]
fn lora_css_sf7_to_sf12_cfo_noise_and_corruption_rejection() {
    let spec = DecoderRegistry.get("lora").expect("lora").clone();
    assert_eq!(spec.status, DecoderStatus::Experimental);
    let mut rng = Rng::new(0x10CA_BEEF);

    // Reference dechirp bin check (SF7).
    let up = lora::generate_chirp(7, true);
    let sym_shift = 42usize;
    let shifted: Vec<(f32, f32)> = (0..up.len())
        .map(|i| up[(i + sym_shift) % up.len()])
        .collect();
    let (bin, mag) = lora::dechirp_peak_bin(&shifted, 7);
    assert_eq!(bin, sym_shift);
    assert!(mag > 0.9);

    // Full packet round-trips across SF7, SF8, SF10, SF12 with timing offset, CFO, and AWGN.
    for &(sf, cfo_bins, sigma, sync_word, cr) in &[
        (7u8, 0i32, 0.25f64, 0x12u8, 4u8),
        (7u8, 3i32, 0.20f64, 0x34u8, 3u8),
        (8u8, -2i32, 0.25f64, 0x12u8, 4u8),
        (10u8, 0i32, 0.30f64, 0x12u8, 2u8),
        (12u8, 0i32, 0.30f64, 0x12u8, 1u8),
    ] {
        let cfg = LoraConfig {
            spreading_factor: sf,
            bandwidth_hz: 125_000,
            sync_word: Some(sync_word),
            ..LoraConfig::default()
        };
        let n = cfg.symbol_bins();
        let payload = b"CQ-CSS-TEST-123";
        let mut iq = vec![0.0f32; (n / 2 + 13) * 2]; // arbitrary non-aligned lead-in
        let mut pkt_iq = lora::encode_lora_iq(payload, cfg, cr, true, 8);
        if cfo_bins != 0 {
            let phase_step = 2.0 * PI * f64::from(cfo_bins) / n as f64;
            for (k, pair) in pkt_iq.chunks_exact_mut(2).enumerate() {
                let (s, c) = (phase_step * k as f64).sin_cos();
                let re = f64::from(pair[0]);
                let im = f64::from(pair[1]);
                pair[0] = (re * c - im * s) as f32;
                pair[1] = (re * s + im * c) as f32;
            }
        }
        iq.extend(pkt_iq);
        // Trailing silence so final block isn't clipped.
        iq.extend(std::iter::repeat_n(0.0f32, n * 4));
        for s in &mut iq {
            *s += rng.normal(sigma) as f32;
        }

        let mut dec = LoraDecoder::with_config(spec.clone(), cfg);
        let events = dec.push_audio_or_iq(&iq, 125_000);
        assert_eq!(
            events.len(),
            1,
            "expected 1 packet for SF{sf} cfo={cfo_bins}"
        );
        assert_eq!(events[0].payload["payload_ascii"], "CQ-CSS-TEST-123");
        assert_eq!(events[0].payload["crc_valid"], true);
        assert_eq!(events[0].payload["sync_word"], format!("0x{sync_word:02X}"));
        assert_eq!(events[0].payload["cfo_bins"], cfo_bins);
    }

    // Wrong sync word must be rejected.
    let cfg_tx = LoraConfig {
        spreading_factor: 7,
        bandwidth_hz: 125_000,
        sync_word: Some(0x34),
        ..LoraConfig::default()
    };
    let cfg_rx = LoraConfig {
        sync_word: Some(0x12),
        ..cfg_tx
    };
    let iq_wrong_sw = lora::encode_lora_iq(b"WRONG-SW", cfg_tx, 4, true, 8);
    let mut dec_sw = LoraDecoder::with_config(spec.clone(), cfg_rx);
    assert_eq!(dec_sw.push_audio_or_iq(&iq_wrong_sw, 125_000), []);

    // Pure complex Gaussian noise produces zero false-positive packets.
    let cfg_noise = LoraConfig {
        spreading_factor: 7,
        bandwidth_hz: 125_000,
        sync_word: None,
        ..LoraConfig::default()
    };
    let mut dec_noise = LoraDecoder::with_config(spec, cfg_noise);
    let noise: Vec<f32> = (0..128 * 200 * 2).map(|_| rng.normal(0.5) as f32).collect();
    assert_eq!(dec_noise.push_audio_or_iq(&noise, 125_000), []);
}

// -------------------------------------------------------------------------
// 13. VOR (ICAO Annex 10: 30 Hz AM, 9960 Hz FM ±480 Hz, 1020 Hz Morse ID)
// -------------------------------------------------------------------------

#[test]
fn vor_composite_bearing_awgn_morse_id_and_noise_rejection() {
    let spec = DecoderRegistry.get("vor").expect("vor").clone();
    assert_eq!(spec.status, DecoderStatus::Experimental);
    let mut rng = Rng::new(0x0000_00F0_AA55);

    // Pre-separated 30 Hz reference/variable phase estimator check.
    let fs_sep = 3_600u32;
    let n_sep = 3_600usize;
    for target_deg in [0.0f64, 90.0, 180.0, 275.0] {
        let ref_sig: Vec<f32> = (0..n_sep)
            .map(|i| (2.0 * PI * 30.0 * i as f64 / f64::from(fs_sep)).cos() as f32)
            .collect();
        let var_sig: Vec<f32> = (0..n_sep)
            .map(|i| {
                (2.0 * PI * 30.0 * i as f64 / f64::from(fs_sep) - target_deg.to_radians()).cos()
                    as f32
            })
            .collect();
        let est = vor::estimate_bearing_deg(&ref_sig, &var_sig, fs_sep).expect("bearing");
        let err = ((f64::from(est) - target_deg + 540.0) % 360.0 - 180.0).abs();
        assert!(err < 1.0, "expected {target_deg}°, got {est}°");
    }

    // Full composite VOR baseband across angles and AWGN.
    let fs = 48_000u32;
    for target_deg in [0.0f64, 67.5, 180.0, 245.3, 355.0] {
        let mut sig = vor::synthesize_vor_composite(target_deg, None, 1.0, fs);
        for s in &mut sig {
            *s += rng.normal(0.05) as f32;
        }
        let mut dec = VorDecoder::new(spec.clone());
        let events = dec.push_audio_or_iq(&sig, fs);
        assert_eq!(events.len(), 1, "expected 1 VOR reading for {target_deg}°");
        let got = events[0].payload["bearing_deg"].as_f64().expect("bearing");
        let err = ((got - target_deg + 540.0) % 360.0 - 180.0).abs();
        assert!(err < 1.5, "target {target_deg}°, got {got}° (err {err}°)");
        assert!(events[0].snr_db_x10.unwrap_or(0) > 60);
    }

    // 4-second composite with 1020 Hz Morse station ID "SFO".
    // The silence before it shows that the identifier was not cut.
    let mut sig_id = vor::synthesize_vor_composite(142.0, None, 1.0, fs);
    sig_id.extend(vor::synthesize_vor_composite(142.0, Some("SFO"), 4.0, fs));
    let mut dec_id = VorDecoder::new(spec.clone());
    let ev_id = dec_id.push_audio_or_iq(&sig_id, fs);
    assert_eq!(ev_id.len(), 5);
    assert_eq!(ev_id[4].payload["station_id"], "SFO");
    // Bearing windows are shorter than the identifier: no letters from half of it.
    for event in &ev_id[..4] {
        assert!(event.payload["station_id"].is_null(), "{event:?}");
    }

    // Reject pure noise and unmodulated 30 Hz tone (missing 9960 Hz FM subcarrier).
    let noise: Vec<f32> = (0..fs * 2).map(|_| rng.normal(0.5) as f32).collect();
    let mut dec_noise = VorDecoder::new(spec.clone());
    assert_eq!(dec_noise.push_audio_or_iq(&noise, fs), []);

    let only_30hz: Vec<f32> = (0..fs)
        .map(|i| 1.0 + 0.3 * (2.0 * PI * 30.0 * f64::from(i) / f64::from(fs)).cos() as f32)
        .collect();
    let mut dec_tone = VorDecoder::new(spec);
    assert_eq!(dec_tone.push_audio_or_iq(&only_30hz, fs), []);
}

// -------------------------------------------------------------------------
// 14. Experimental Decoder Oracle & Edge-Case Verification (W8-1)
//
// `dmr`, `lora`, `vor`, and `meteor-lrpt` remain `DecoderStatus::Experimental`
// (verified against deterministic synthetic RF fixtures only; real-world OTA
// parity and HIL testing under `B-03` remain pending).
// -------------------------------------------------------------------------

fn make_dmr_crc_payload(head: [u8; 10], dt: DmrDataType) -> [u8; 12] {
    let mut p = [0u8; 12];
    p[..10].copy_from_slice(&head);
    let mask = dmr::crc_mask_for_type(dt).expect("crc mask");
    let crc = dmr::crc16_ccitt(&p[..10]) ^ mask;
    p[10..12].copy_from_slice(&crc.to_be_bytes());
    p
}

fn expand_dmr_dibits(dibits: &[u8], sps: usize) -> Vec<f32> {
    dibits
        .iter()
        .flat_map(|&d| std::iter::repeat_n(dmr::dibit_to_symbol(d), sps))
        .collect()
}

#[test]
fn dmr_repeated_bursts_awgn_determinism() {
    let spec = DecoderRegistry.get("dmr").expect("dmr").clone();
    assert_eq!(spec.status, DecoderStatus::Experimental);
    let sr = 24_000u32;
    let sps = 5usize;
    let mut rng = Rng::new(0xD801_2026);

    let csbk1 = make_dmr_crc_payload([0x87, 0, 1, 2, 3, 4, 5, 6, 7, 8], DmrDataType::Csbk);
    let csbk2 = make_dmr_crc_payload([0x82, 4, 9, 8, 7, 6, 5, 4, 3, 2], DmrDataType::Csbk);
    let mbc = make_dmr_crc_payload(
        [1, 0, 0xDE, 0xAD, 0xBE, 0xEF, 1, 2, 3, 4],
        DmrDataType::MbcHeader,
    );
    let mut term_lc = dmr::rs12_9_encode(&[0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06]);
    term_lc[9] ^= 0x99;
    term_lc[10] ^= 0x99;
    term_lc[11] ^= 0x99;

    let mut disc = Vec::new();
    let specs = [
        (
            DmrSyncKind::BsData,
            7,
            DmrDataType::Csbk,
            csbk1,
            Some((1, 0, 1)),
        ),
        (
            DmrSyncKind::BsData,
            12,
            DmrDataType::Csbk,
            csbk2,
            Some((0, 1, 2)),
        ),
        (
            DmrSyncKind::BsData,
            5,
            DmrDataType::MbcHeader,
            mbc,
            Some((1, 1, 0)),
        ),
        (
            DmrSyncKind::MsData,
            3,
            DmrDataType::TerminatorLc,
            term_lc,
            None,
        ),
    ];
    for (idx, (sync, cc, dt, pay, cach)) in specs.iter().enumerate() {
        if idx >= 2 {
            disc.extend((0..35).map(|_| rng.normal(0.10) as f32));
        }
        let dibits = dmr::build_data_burst_dibits(*sync, *cc, *dt, pay, *cach);
        disc.extend(
            expand_dmr_dibits(&dibits, sps)
                .into_iter()
                .map(|x| x + rng.normal(0.08) as f32),
        );
    }

    let mut d1 = DmrDecoder::new(spec.clone());
    let mut d2 = DmrDecoder::new(spec.clone());
    let ev1 = d1.push_audio_or_iq(&disc, sr);
    let ev2 = d2.push_audio_or_iq(&disc, sr);
    assert_eq!(ev1, ev2);
    assert_eq!(ev1.len(), 4, "expected 4 DMR bursts under moderate AWGN");
    d1.reset();
    assert_eq!(d1.total_bursts(), 0);
    assert_eq!(d1.push_audio_or_iq(&disc, sr), ev1);

    let mut d_chunk = DmrDecoder::new(spec);
    let ev_chunk: Vec<_> = disc
        .chunks(137)
        .flat_map(|c| d_chunk.push_audio_or_iq(c, sr))
        .collect();
    assert_eq!(ev_chunk.len(), ev1.len());
    for (a, b) in ev_chunk.iter().zip(ev1.iter()) {
        assert_eq!(a.payload, b.payload);
        assert_eq!(a.snr_db_x10, b.snr_db_x10);
    }

    let expected = [
        ("bs_data", 7, "csbk"),
        ("bs_data", 12, "csbk"),
        ("bs_data", 5, "mbc_header"),
        ("ms_data", 3, "terminator_lc"),
    ];
    for (ev, &(sync, cc, dt)) in ev1.iter().zip(&expected) {
        assert_eq!(ev.payload["sync_kind"], sync);
        assert_eq!(ev.payload["color_code"], cc);
        assert_eq!(ev.payload["data_type"], dt);
        assert_eq!(ev.payload["crc_valid"], true);
        let snr_x10 = ev.snr_db_x10.expect("finite snr");
        assert!((0..=450).contains(&snr_x10), "out-of-range SNR {snr_x10}");
    }
    assert_eq!(ev1[0].payload["cach"]["at"], 1);
    assert_eq!(ev1[1].payload["cach"]["tc"], 1);
    assert_eq!(ev1[1].payload["cach"]["lcss"], 2);
    assert_eq!(ev1[3].payload["link_control"]["dst_id"], 0x0001_0203);
    assert_eq!(ev1[3].payload["link_control"]["src_id"], 0x0004_0506);
}

#[test]
fn dmr_rejection_and_edge_safety() {
    let spec = DecoderRegistry.get("dmr").expect("dmr").clone();
    assert_eq!(spec.status, DecoderStatus::Experimental);
    let sr = 24_000u32;
    let sps = 5usize;

    let csbk = make_dmr_crc_payload(
        [0x87, 0x00, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80],
        DmrDataType::Csbk,
    );
    let mut bad_sync = dmr::build_data_burst_dibits(
        DmrSyncKind::BsData,
        7,
        DmrDataType::Csbk,
        &csbk,
        Some((1, 0, 0b01)),
    );
    bad_sync[66] ^= 0b11;
    bad_sync[69] ^= 0b01;
    let mut d_rej = DmrDecoder::new(spec.clone());
    assert_eq!(
        d_rej.process_discriminator(&expand_dmr_dibits(&bad_sync, sps), sr),
        []
    );

    let mut bad_data_hdr = make_dmr_crc_payload([0x02; 10], DmrDataType::DataHeader);
    bad_data_hdr[4] ^= 0x55;
    let bad_hdr_dibits = dmr::build_data_burst_dibits(
        DmrSyncKind::MsData,
        2,
        DmrDataType::DataHeader,
        &bad_data_hdr,
        None,
    );
    let bursts_hdr = d_rej.process_discriminator(&expand_dmr_dibits(&bad_hdr_dibits, sps), sr);
    assert_eq!(bursts_hdr.len(), 1);
    assert_eq!(bursts_hdr[0].crc_valid, Some(false));

    let valid_dibits =
        dmr::build_data_burst_dibits(DmrSyncKind::MsData, 3, DmrDataType::Csbk, &csbk, None);
    let valid_sig = expand_dmr_dibits(&valid_dibits, sps);

    // Truncated / empty / low-SR / non-finite safety + recovery of subsequent valid burst.
    let mut d_edge = DmrDecoder::new(spec);
    assert_eq!(d_edge.process_discriminator(&[], sr), []);
    assert_eq!(d_edge.process_discriminator(&[0.75; 10], 8_000), []);
    assert_eq!(d_edge.process_discriminator(&valid_sig[..85 * sps], sr), []);
    d_edge.reset();
    for bad in [
        vec![f32::NAN; 500],
        vec![f32::INFINITY; 500],
        vec![f32::NEG_INFINITY; 500],
        vec![f32::MAX; 500],
    ] {
        assert_eq!(d_edge.process_discriminator(&bad, sr), []);
    }
    let recovered = d_edge.process_discriminator(&valid_sig, sr);
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].crc_valid, Some(true));
    assert!(recovered[0].snr_db.is_finite() && (0.0..=45.0).contains(&recovered[0].snr_db));
}

#[test]
fn lora_multiframe_awgn_rejection_and_edge_safety() {
    let spec = DecoderRegistry.get("lora").expect("lora").clone();
    assert_eq!(spec.status, DecoderStatus::Experimental);
    let cfg = LoraConfig {
        spreading_factor: 7,
        bandwidth_hz: 125_000,
        sync_word: Some(0x12),
        ..LoraConfig::default()
    };
    let n = cfg.symbol_bins();
    let mut rng = Rng::new(0x10FA_8801);

    let add_cfo = |iq: &mut [f32], cfo_bins: i32| {
        let step = 2.0 * PI * f64::from(cfo_bins) / n as f64;
        for (k, pair) in iq.chunks_exact_mut(2).enumerate() {
            let (s, c) = (step * k as f64).sin_cos();
            let re = f64::from(pair[0]);
            let im = f64::from(pair[1]);
            pair[0] = (re * c - im * s) as f32;
            pair[1] = (re * s + im * c) as f32;
        }
    };

    // Build 3 consecutive frames separated by non-aligned gaps (exceeds 32 * n compaction).
    let messages: [&[u8]; 3] = [b"FRAME-ONE-001", b"FRAME-TWO-002", b"FRAME-THREE-3"];
    let mut iq = vec![0.0f32; (n / 3 + 7) * 2];
    for (idx, &msg) in messages.iter().enumerate() {
        let mut pkt_iq = lora::encode_lora_iq(msg, cfg, 4, true, 8);
        add_cfo(&mut pkt_iq, 2);
        iq.extend(pkt_iq);
        let gap_pairs = if idx == 1 { n * 18 } else { n * 3 + 19 };
        iq.extend(std::iter::repeat_n(0.0f32, gap_pairs * 2));
    }
    for s in &mut iq {
        *s += rng.normal(0.20) as f32;
    }

    // Determinism across fresh decoders, reset/replay, and chunked delivery.
    let mut d1 = LoraDecoder::with_config(spec.clone(), cfg);
    let mut d2 = LoraDecoder::with_config(spec.clone(), cfg);
    let ev1 = d1.push_audio_or_iq(&iq, cfg.bandwidth_hz);
    let ev2 = d2.push_audio_or_iq(&iq, cfg.bandwidth_hz);
    assert_eq!(ev1, ev2);
    assert_eq!(ev1.len(), 3, "expected 3 LoRa packets under moderate AWGN");

    d1.reset();
    assert_eq!(d1.total_packets(), 0);
    assert_eq!(d1.push_audio_or_iq(&iq, cfg.bandwidth_hz), ev1);

    let mut d_chunk = LoraDecoder::with_config(spec.clone(), cfg);
    let ev_chunk: Vec<_> = iq
        .chunks(1024)
        .flat_map(|c| d_chunk.push_audio_or_iq(c, cfg.bandwidth_hz))
        .collect();
    assert_eq!(ev_chunk.len(), ev1.len());
    for (a, b) in ev_chunk.iter().zip(ev1.iter()) {
        assert_eq!(a.payload, b.payload);
        assert_eq!(a.snr_db_x10, b.snr_db_x10);
    }

    for (ev, &msg) in ev1.iter().zip(&messages) {
        assert_eq!(
            ev.payload["payload_ascii"],
            std::str::from_utf8(msg).expect("ascii")
        );
        assert_eq!(ev.payload["crc_valid"], true);
        assert_eq!(ev.payload["cfo_bins"], 2);
        let snr_x10 = ev.snr_db_x10.expect("finite snr");
        assert!((0..=600).contains(&snr_x10), "out-of-range SNR {snr_x10}");
    }

    // Wrong sync word followed by a valid packet: reject first, recover second.
    let cfg_wrong_sw = LoraConfig {
        sync_word: Some(0x34),
        ..cfg
    };
    let mut mixed = lora::encode_lora_iq(b"WRONG-SYNC", cfg_wrong_sw, 4, true, 8);
    mixed.extend(std::iter::repeat_n(0.0f32, n * 4 * 2));
    mixed.extend(lora::encode_lora_iq(b"AFTER-WRONG", cfg, 4, true, 8));
    mixed.extend(std::iter::repeat_n(0.0f32, n * 4 * 2));
    let mut d_rec = LoraDecoder::with_config(spec.clone(), cfg);
    let rec_pkts = d_rec.process_iq(&mixed, cfg.bandwidth_hz);
    assert_eq!(rec_pkts.len(), 1);
    assert_eq!(rec_pkts[0].payload, b"AFTER-WRONG");

    // Empty, odd-length, zero-SR, truncated, and non-finite inputs + recovery after NaN/Inf.
    let mut d_edge = LoraDecoder::with_config(spec, cfg);
    assert_eq!(d_edge.process_iq(&[], cfg.bandwidth_hz), []);
    assert_eq!(d_edge.process_iq(&[0.5], cfg.bandwidth_hz), []);
    assert_eq!(d_edge.process_iq(&[0.5, -0.5], 0), []);
    let valid_iq = lora::encode_lora_iq(b"RECOVER-OK", cfg, 4, true, 8);
    assert_eq!(
        d_edge.process_iq(&valid_iq[..(8 + 2 + 3) * n * 2], cfg.bandwidth_hz),
        []
    );
    d_edge.reset();
    for bad in [
        vec![f32::NAN; n * 4 * 2],
        vec![f32::INFINITY; n * 4 * 2],
        vec![f32::NEG_INFINITY; n * 4 * 2],
        vec![f32::MAX; n * 4 * 2],
    ] {
        assert_eq!(d_edge.process_iq(&bad, cfg.bandwidth_hz), []);
    }
    let mut tail = valid_iq;
    tail.extend(std::iter::repeat_n(0.0f32, n * 6 * 2));
    let pkts_after = d_edge.process_iq(&tail, cfg.bandwidth_hz);
    assert_eq!(pkts_after.len(), 1);
    assert_eq!(pkts_after[0].payload, b"RECOVER-OK");
    assert!(pkts_after[0].snr_db.is_finite() && (0.0..=60.0).contains(&pkts_after[0].snr_db));
}

#[test]
fn vor_multiwindow_awgn_deviation_and_edge_safety() {
    let spec = DecoderRegistry.get("vor").expect("vor").clone();
    assert_eq!(spec.status, DecoderStatus::Experimental);
    let fs = 48_000u32;
    let mut rng = Rng::new(0xF0A1_2026);
    let bearings = [15.0f64, 120.5, 248.0, 359.4];

    let mut multi = Vec::with_capacity(fs as usize * bearings.len());
    for &deg in &bearings {
        let mut w = vor::synthesize_vor_composite(deg, None, 1.0, fs);
        for s in &mut w {
            *s += rng.normal(0.08) as f32;
        }
        multi.extend(w);
    }

    // Determinism across fresh decoders, reset/replay, and arbitrary chunking.
    let mut d1 = VorDecoder::new(spec.clone());
    let mut d2 = VorDecoder::new(spec.clone());
    let ev1 = d1.push_audio_or_iq(&multi, fs);
    let ev2 = d2.push_audio_or_iq(&multi, fs);
    assert_eq!(ev1, ev2);
    assert_eq!(ev1.len(), bearings.len());

    d1.reset();
    assert_eq!(d1.total_readings(), 0);
    assert_eq!(d1.push_audio_or_iq(&multi, fs), ev1);

    let mut d_chunk = VorDecoder::new(spec.clone());
    let mut ev_chunk = Vec::new();
    for chunk in multi.chunks(7_777) {
        ev_chunk.extend(d_chunk.push_audio_or_iq(chunk, fs));
    }
    assert_eq!(ev_chunk.len(), ev1.len());
    for (a, b) in ev_chunk.iter().zip(ev1.iter()) {
        assert_eq!(a.payload, b.payload);
        assert_eq!(a.snr_db_x10, b.snr_db_x10);
    }

    for (ev, &target_deg) in ev1.iter().zip(&bearings) {
        let got = ev.payload["bearing_deg"].as_f64().expect("bearing");
        assert!((0.0..360.0).contains(&got), "out-of-range bearing {got}");
        let err = ((got - target_deg + 540.0) % 360.0 - 180.0).abs();
        assert!(err < 2.0, "target {target_deg}°, got {got}° (err {err}°)");
        let q = ev.payload["carrier_quality"].as_f64().expect("quality");
        assert!((0.0..=1.0).contains(&q));
        let dev = ev.payload["fm_deviation_hz"].as_f64().expect("dev");
        assert!((240.0..=720.0).contains(&dev));
        let snr_x10 = ev.snr_db_x10.expect("finite snr");
        assert!((-100..=600).contains(&snr_x10));
    }

    // Off-deviation FM subcarriers (±120 Hz and ±850 Hz) must be rejected.
    for dev_hz in [120.0f64, 850.0] {
        let beta = dev_hz / vor::TONE_30HZ;
        let bad_dev: Vec<f32> = (0..fs)
            .map(|i| {
                let t = f64::from(i) / f64::from(fs);
                let am = 0.30 * (2.0 * PI * vor::TONE_30HZ * t).cos();
                let sc = 0.30
                    * (2.0 * PI * vor::SUBCARRIER_9960HZ * t
                        + beta * (2.0 * PI * vor::TONE_30HZ * t).sin())
                    .cos();
                (1.0 + am + sc) as f32
            })
            .collect();
        assert!(
            vor::analyze_vor_composite(&bad_dev, fs).is_none(),
            "expected rejection for ±{dev_hz} Hz deviation"
        );
    }

    // Alternating ±f32::MAX, empty, truncated, NaN/Inf window followed by a valid window.
    let alt_max: Vec<f32> = (0..fs)
        .map(|i| if i % 2 == 0 { f32::MAX } else { -f32::MAX })
        .collect();
    assert!(vor::analyze_vor_composite(&alt_max, fs).is_none());

    let mut d_edge = VorDecoder::new(spec);
    assert_eq!(d_edge.process_baseband(&[], fs), []);
    assert!(d_edge.flush().is_none());
    let valid_win = vor::synthesize_vor_composite(90.0, None, 1.0, fs);
    assert_eq!(d_edge.process_baseband(&valid_win, 16_000), []);
    assert_eq!(d_edge.process_baseband(&valid_win[..4_000], fs), []);
    assert!(d_edge.flush().is_none());
    let mut poison_then_valid = vec![f32::NAN; fs as usize];
    poison_then_valid.extend(vec![f32::INFINITY; fs as usize]);
    poison_then_valid.extend(alt_max);
    poison_then_valid.extend(&valid_win);
    let recovered = d_edge.process_baseband(&poison_then_valid, fs);
    assert_eq!(recovered.len(), 1);
    let err = ((f64::from(recovered[0].bearing_deg) - 90.0 + 540.0) % 360.0 - 180.0).abs();
    assert!(err < 1.0, "recovery bearing err {err}°");
    assert!(recovered[0].fm_deviation_hz.is_finite());
}

#[test]
fn meteor_lrpt_cadu_and_demux_rejection() {
    let spec = DecoderRegistry
        .get("meteor-lrpt")
        .expect("meteor-lrpt")
        .clone();
    assert_eq!(spec.status, DecoderStatus::Experimental);

    // 1. CADU rejection on corrupted ASM and uncorrectable RS(255,223).
    let base_frame = CaduFrame {
        vcdu_version: 1,
        scid: 0x1A,
        vcid: 5,
        counter: 10,
        signaling: 0,
        mpdu_header_ptr: 0,
        mpdu_data: [0x55u8; meteor_lrpt::MPDU_DATA_LEN],
        rs_stats: RsFrameStats::default(),
    };
    let clean_cadu = meteor_lrpt::encode_cadu(&base_frame, true);
    let mut bad_asm = clean_cadu;
    bad_asm[0] ^= 0x01;
    assert!(meteor_lrpt::decode_cadu(&bad_asm, true).is_none());
    bad_asm[1] ^= 0xFF;
    assert!(meteor_lrpt::decode_cadu(&bad_asm, true).is_none());

    // Inject 18 symbol errors into interleave lane 0 (> t = 16).
    let mut bad_rs = clean_cadu;
    for k in 0..18 {
        bad_rs[4 + (k * 12) * meteor_lrpt::RS_INTERLEAVE] ^= 0xA5;
    }
    let decoded_bad = meteor_lrpt::decode_cadu(&bad_rs, true).expect("ASM intact");
    assert!(!decoded_bad.rs_stats.is_valid());
    assert!(decoded_bad.rs_stats.uncorrectable_blocks >= 1);

    // 2. MsuMrDemux rejects uncorrectable RS frames, VCID 63, invalid FHP, and counter skips.
    let mut demux = MsuMrDemux::new();
    assert_eq!(demux.push_cadu(&decoded_bad), []);

    let mut idle_vcid = base_frame.clone();
    idle_vcid.vcid = 63;
    assert_eq!(demux.push_cadu(&idle_vcid), []);

    let mut idle_fhp = base_frame.clone();
    idle_fhp.mpdu_header_ptr = 0x7FE;
    assert_eq!(demux.push_cadu(&idle_fhp), []);

    let mut invalid_fhp = base_frame;
    invalid_fhp.mpdu_header_ptr = meteor_lrpt::MPDU_DATA_LEN as u16;
    assert_eq!(demux.push_cadu(&invalid_fhp), []);

    // Start a partial packet in counter 100, skip counter to 102, ensure no garbled output.
    let split_pkt = MsuMrPacket {
        apid: 64,
        seq_flags: 0b11,
        seq_count: 7,
        payload: vec![0x33u8; 950],
    }
    .encode();
    let mut mpdu_a = [0u8; meteor_lrpt::MPDU_DATA_LEN];
    mpdu_a.copy_from_slice(&split_pkt[..meteor_lrpt::MPDU_DATA_LEN]);
    let mut mpdu_b = [0u8; meteor_lrpt::MPDU_DATA_LEN];
    let rem = split_pkt.len() - meteor_lrpt::MPDU_DATA_LEN;
    mpdu_b[..rem].copy_from_slice(&split_pkt[meteor_lrpt::MPDU_DATA_LEN..]);
    let f_a = CaduFrame {
        vcdu_version: 1,
        scid: 0x1A,
        vcid: 5,
        counter: 100,
        signaling: 0,
        mpdu_header_ptr: 0,
        mpdu_data: mpdu_a,
        rs_stats: RsFrameStats::default(),
    };
    let f_skip = CaduFrame {
        counter: 102,
        mpdu_header_ptr: 0x7FF,
        mpdu_data: mpdu_b,
        ..f_a.clone()
    };
    assert_eq!(demux.push_cadu(&f_a), []);
    assert_eq!(demux.push_cadu(&f_skip), []);
}

#[test]
fn meteor_lrpt_non_finite_and_edge_safety() {
    let spec = DecoderRegistry
        .get("meteor-lrpt")
        .expect("meteor-lrpt")
        .clone();
    assert_eq!(spec.status, DecoderStatus::Experimental);

    // 1. Pipeline rejection on empty, truncated, corrupted ASM, and uncorrectable RS payload.
    let mut d_pipe = MeteorLrptDecoder::new(spec.clone());
    assert_eq!(d_pipe.process_soft_symbols(&[]), (vec![], vec![]));
    assert_eq!(d_pipe.flush_soft_symbols(), (vec![], vec![]));
    let bad_asm_syms = meteor_lrpt::conv_encode_bytes(&vec![0x00u8; 1200], false, 64);
    assert_eq!(d_pipe.process_soft_symbols(&bad_asm_syms), (vec![], vec![]));

    let base_frame = CaduFrame {
        vcdu_version: 1,
        scid: 0x1A,
        vcid: 5,
        counter: 10,
        signaling: 0,
        mpdu_header_ptr: 0,
        mpdu_data: [0x55u8; meteor_lrpt::MPDU_DATA_LEN],
        rs_stats: RsFrameStats::default(),
    };
    let mut bad_rs = meteor_lrpt::encode_cadu(&base_frame, true);
    for k in 0..18 {
        bad_rs[4 + (k * 12) * meteor_lrpt::RS_INTERLEAVE] ^= 0xA5;
    }
    let bad_rs_syms = meteor_lrpt::conv_encode_bytes(&bad_rs, false, 128);
    let mut d_uncorr = MeteorLrptDecoder::new(spec.clone());
    let (mut c_out, mut p_out) = d_uncorr.process_soft_symbols(&bad_rs_syms);
    let (c_tail, p_tail) = d_uncorr.flush_soft_symbols();
    c_out.extend(c_tail);
    p_out.extend(p_tail);
    assert_eq!(c_out.len(), 1);
    assert!(!c_out[0].rs_stats.is_valid());
    assert_eq!(p_out, []);
    assert_eq!(d_uncorr.stats().cadus_uncorrectable, 1);

    let mut d_uncorr2 = MeteorLrptDecoder::new(spec.clone());
    let (c_out2, p_out2) = d_uncorr2.process_soft_symbols(&bad_rs_syms);
    assert_eq!(c_out2.len(), 1);
    assert_eq!(c_out2[0].rs_stats, c_out[0].rs_stats);
    assert_eq!(p_out2, []);

    // 2. Non-finite safety in OqpskDemodulator + quantize_soft_symbols + recovery.
    assert_eq!(
        OqpskDemodulator::quantize_soft_bits(
            &[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5, 9.0],
            96.0
        ),
        vec![0, 0, 0, 48, 127]
    );

    let mut demod = OqpskDemodulator::new(OqpskDemodConfig::default());
    assert_eq!(demod.push_iq(&[]).len(), 0);
    assert_eq!(demod.push_iq(&[1.0]).len(), 0);
    let mut iq = [
        f32::NAN,
        0.0,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MAX,
        -f32::MAX,
    ]
    .repeat(8_000);
    let mut rng = Rng::new(9);
    let mod_syms: Vec<(f32, f32)> = (0..12_000)
        .map(|_| {
            let bits = rng.next_u64();
            let level = |b: u64| if b & 1 == 1 { 1.0 } else { -1.0 };
            (level(bits >> 20), level(bits >> 40))
        })
        .collect();
    let clean_iq = meteor_lrpt::oqpsk_modulate_symbols(&mod_syms, 4, 0.5);
    iq.extend(&clean_iq);
    let mut soft = demod.push_iq(&iq);
    soft.extend(demod.flush());
    assert!(soft.len() >= 16_000, "poisoned: only {} bits", soft.len());
    assert!(soft.iter().all(|s| s.is_finite()));
    assert!((0.0..=1.0).contains(&demod.lock_metric()));

    // StreamingDecoder edge safety (empty, zero SR, non-finite IQ).
    let mut d_stream = MeteorLrptDecoder::new(spec);
    assert_eq!(d_stream.push_audio_or_iq(&[], 288_000), []);
    assert_eq!(d_stream.push_audio_or_iq(&clean_iq, 0), []);
    assert_eq!(d_stream.push_audio_or_iq(&vec![f32::NAN; 512], 288_000), []);
    assert_eq!(
        d_stream.push_audio_or_iq(&vec![f32::INFINITY; 512], 288_000),
        []
    );
}
