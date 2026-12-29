//! Clean-room ADS-B 1090ES / Mode-S streaming decoder.
//!
//! Supports interleaved complex IQ (`[I0, Q0, I1, Q1, ...]`) at `>= 1.8 MSPS`, resampled
//! internally via magnitude envelope interpolation to `8.0 MSPS` (4 samples per 0.5 us chip).
//! Validates CRC-24 (`0xFFF409`) with single-bit syndrome correction on strong DF17/DF18 frames,
//! and parses DF17/DF18 (identification, airborne position + global CPR, velocity),
//! DF11 (all-call reply), DF4 (altitude reply), and DF5 (identity/squawk reply).

use std::collections::BTreeMap;
use std::f64::consts::PI;

use crate::{DecodedEvent, DecoderSpec, StreamingDecoder};

/// Mode-S CRC-24 generator polynomial (ICAO Annex 10 Vol IV).
pub const MODE_S_CRC_POLY: u32 = 0x00FF_F409;

/// Computes the 24-bit Mode-S CRC over `msg`.
pub fn compute_mode_s_crc24(msg: &[u8]) -> u32 {
    let mut crc = 0u32;
    for &byte in msg {
        crc ^= u32::from(byte) << 16;
        for _ in 0..8 {
            if (crc & 0x0080_0000) != 0 {
                crc = ((crc << 1) ^ MODE_S_CRC_POLY) & 0x00FF_FFFF;
            } else {
                crc = (crc << 1) & 0x00FF_FFFF;
            }
        }
    }
    crc & 0x00FF_FFFF
}

/// Finds a single-bit error position (`8..112`) for a non-zero 112-bit DF17/18 CRC-24 syndrome.
pub fn find_single_bit_fix_112(syndrome: u32) -> Option<usize> {
    if syndrome == 0 || syndrome > 0x00FF_FFFF {
        return None;
    }
    for bit in 8..112 {
        let mut msg = [0u8; 14];
        msg[bit >> 3] = 1u8 << (7 - (bit & 7));
        let rx = (u32::from(msg[11]) << 16) | (u32::from(msg[12]) << 8) | u32::from(msg[13]);
        let syn = (compute_mode_s_crc24(&msg[..11]) ^ rx) & 0x00FF_FFFF;
        if syn == syndrome {
            return Some(bit);
        }
    }
    None
}

/// Number of longitude zones `NL(lat)` for Compact Position Reporting (CPR).
pub fn cpr_nl(lat_deg: f64) -> i32 {
    if !lat_deg.is_finite() {
        return 1;
    }
    let alat = lat_deg.abs();
    if alat >= 87.0 {
        return 1;
    }
    if alat < 10.470_471_30 {
        return 59;
    }
    let nz = 15.0_f64;
    let a = 1.0 - (PI / (2.0 * nz)).cos();
    let cos_lat = (alat * PI / 180.0).cos();
    let arg = 1.0 - a / (cos_lat * cos_lat);
    if arg >= 1.0 {
        return 59;
    }
    if arg <= -1.0 {
        return 1;
    }
    ((2.0 * PI) / arg.acos()).floor() as i32
}

/// Mathematical positive modulo helper for CPR.
pub fn cpr_mod(a: f64, b: f64) -> f64 {
    if !a.is_finite() || !b.is_finite() || b <= 0.0 {
        return 0.0;
    }
    let res = a % b;
    let r = if res < 0.0 { res + b } else { res };
    if r >= b {
        0.0
    } else {
        r
    }
}

/// Decodes a 12-bit Gillham/AC12 altitude field (Q-bit = 25 ft mode).
pub fn decode_ac12_altitude_ft(ac12: u16) -> Option<i32> {
    if ac12 == 0 || (ac12 & 0x0010) == 0 {
        return None;
    }
    let n = ((ac12 & 0x0FE0) >> 1) | (ac12 & 0x000F);
    let alt = i32::from(n) * 25 - 1000;
    (alt >= -1000).then_some(alt)
}

/// Decodes a 13-bit Mode-S AC13 altitude field (DF4, Q-bit = 25 ft mode).
pub fn decode_ac13_altitude_ft(ac13: u16) -> Option<i32> {
    if ac13 == 0 {
        return None;
    }
    let m_bit = (ac13 & 0x0040) != 0;
    if m_bit {
        return None;
    }
    let q_bit = (ac13 & 0x0010) != 0;
    if !q_bit {
        return None;
    }
    let n = ((ac13 & 0x1F80) >> 2) | ((ac13 & 0x0020) >> 1) | (ac13 & 0x000F);
    let alt = i32::from(n) * 25 - 1000;
    (alt >= -1000).then_some(alt)
}

/// Decodes a 13-bit Mode-S ID13 field (DF5) into a 4-digit octal squawk string.
pub fn decode_id13_squawk(id13: u16) -> String {
    let a = ((id13 & 0x0080) >> 5) | ((id13 & 0x0200) >> 8) | ((id13 & 0x0800) >> 11);
    let b = ((id13 & 0x0020) >> 3) | ((id13 & 0x0008) >> 2) | ((id13 & 0x0002) >> 1);
    let c = ((id13 & 0x1000) >> 10) | ((id13 & 0x0400) >> 9) | ((id13 & 0x0100) >> 8);
    let d = ((id13 & 0x0010) >> 2) | ((id13 & 0x0004) >> 1) | (id13 & 0x0001);
    format!("{a}{b}{c}{d}")
}

/// Decodes an 8-character Mode-S aircraft identification callsign from the 7-byte ME payload.
pub fn decode_callsign(me: &[u8; 7]) -> String {
    const CHARSET: &[u8; 64] = b"#ABCDEFGHIJKLMNOPQRSTUVWXYZ##### ###############0123456789######";
    let idx = [
        (me[1] >> 2) & 0x3F,
        ((me[1] & 0x03) << 4) | ((me[2] >> 4) & 0x0F),
        ((me[2] & 0x0F) << 2) | ((me[3] >> 6) & 0x03),
        me[3] & 0x3F,
        (me[4] >> 2) & 0x3F,
        ((me[4] & 0x03) << 4) | ((me[5] >> 4) & 0x0F),
        ((me[5] & 0x0F) << 2) | ((me[6] >> 6) & 0x03),
        me[6] & 0x3F,
    ];
    let mut out = String::with_capacity(8);
    for c in idx {
        let ch = CHARSET[usize::from(c & 0x3F)] as char;
        if ch != '#' {
            out.push(ch);
        }
    }
    out.trim_end().to_string()
}

#[derive(Debug, Default, Clone)]
struct CprPair {
    even_lat: u32,
    even_lon: u32,
    odd_lat: u32,
    odd_lon: u32,
    even_ts: f64,
    odd_ts: f64,
    has_even: bool,
    has_odd: bool,
}

impl CprPair {
    fn decode_global(&self, prefer_odd: bool) -> Option<(f64, f64)> {
        if !self.has_even || !self.has_odd {
            return None;
        }
        let dt = (self.even_ts - self.odd_ts).abs();
        if !dt.is_finite() || dt > 10.0 {
            return None;
        }
        let scale = 131_072.0_f64;
        let lat_e = f64::from(self.even_lat) / scale;
        let lon_e = f64::from(self.even_lon) / scale;
        let lat_o = f64::from(self.odd_lat) / scale;
        let lon_o = f64::from(self.odd_lon) / scale;

        let d_lat_e = 360.0 / 60.0;
        let d_lat_o = 360.0 / 59.0;

        let j = (59.0 * lat_e - 60.0 * lat_o + 0.5).floor();
        let mut rlat_e = d_lat_e * (cpr_mod(j, 60.0) + lat_e);
        let mut rlat_o = d_lat_o * (cpr_mod(j, 59.0) + lat_o);
        if rlat_e >= 270.0 {
            rlat_e -= 360.0;
        }
        if rlat_o >= 270.0 {
            rlat_o -= 360.0;
        }

        if cpr_nl(rlat_e) != cpr_nl(rlat_o) {
            return None;
        }

        let rlat = if prefer_odd { rlat_o } else { rlat_e };
        let nl = cpr_nl(rlat);
        let ni = (if prefer_odd { nl - 1 } else { nl }).max(1);
        let d_lon = 360.0 / f64::from(ni);

        let m = (lon_e * f64::from(nl - 1) - lon_o * f64::from(nl) + 0.5).floor();
        let mut rlon = d_lon * (cpr_mod(m, f64::from(ni)) + if prefer_odd { lon_o } else { lon_e });
        if rlon > 180.0 {
            rlon -= 360.0;
        }

        if (-90.0..=90.0).contains(&rlat) && (-180.0..=180.0).contains(&rlon) {
            Some((rlat, rlon))
        } else {
            None
        }
    }
}

/// Structured result emitted for each valid Mode-S / ADS-B frame.
#[derive(Debug, Clone, PartialEq)]
pub struct AdsbFrame {
    pub icao: String,
    pub df: u8,
    pub type_code: Option<u8>,
    pub rssi_db: f32,
    pub callsign: Option<String>,
    pub altitude_ft: Option<i32>,
    pub squawk: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub speed_kt: Option<f64>,
    pub heading_deg: Option<f64>,
    pub vertical_fpm: Option<i32>,
    pub capability: Option<u8>,
    pub interrogator_id: Option<u8>,
    pub raw_hex: String,
}

/// Streaming ADS-B 1090ES / Mode-S decoder.
pub struct AdsbDecoder {
    spec: DecoderSpec,
    resample_phase: f64,
    elapsed_sec: f64,
    mag_buf: Vec<f32>,
    /// Scratch kept between calls: input magnitudes, 3-sample sums of `mag_buf` (one chip,
    /// which is all the preamble and bit tests read) and preamble candidate flags.
    magnitudes: Vec<f32>,
    sums: Vec<f32>,
    candidates: Vec<u8>,
    cpr_state: BTreeMap<u32, CprPair>,
    decoded_frames: u64,
}

impl AdsbDecoder {
    pub fn new(spec: DecoderSpec) -> Self {
        Self {
            spec,
            resample_phase: 0.0,
            elapsed_sec: 0.0,
            mag_buf: Vec::new(),
            magnitudes: Vec::new(),
            sums: Vec::new(),
            candidates: Vec::new(),
            cpr_state: BTreeMap::new(),
            decoded_frames: 0,
        }
    }

    pub fn total_decoded_frames(&self) -> u64 {
        self.decoded_frames
    }

    pub fn tracked_count(&self) -> usize {
        self.cpr_state.len()
    }

    /// Processes interleaved complex IQ samples and returns decoded Mode-S frames.
    pub fn process_interleaved_iq(
        &mut self,
        iq: &[f32],
        sample_rate_hz: u32,
        timestamp_sec: f64,
    ) -> Vec<AdsbFrame> {
        // 120 us @ 8 MSPS = 960 samples (long frame); 64 us @ 8 MSPS = 512 samples (short frame)
        const LONG_FRAME_SAMPLES: usize = 960;

        let count = iq.len() / 2;
        if count < 2 || sample_rate_hz < 1_800_000 {
            return Vec::new();
        }

        let sr = f64::from(sample_rate_hz);
        let step = sr / 8_000_000.0;
        self.push_magnitudes(iq, step);

        if self.mag_buf.len() < LONG_FRAME_SAMPLES + 64 {
            return Vec::new();
        }

        let limit = self.mag_buf.len() - LONG_FRAME_SAMPLES;
        let mut sums = std::mem::take(&mut self.sums);
        let mut candidates = std::mem::take(&mut self.candidates);
        chip_sums(&self.mag_buf, &mut sums);
        preamble_candidates(&sums, limit, &mut candidates);

        let mut frames = Vec::new();
        let mut i = 0usize;
        while i < limit {
            // Most positions fail the preamble shape, so step over them eight at a time.
            if let Some(block) = candidates.get(i..i + 8) {
                if block == [0; 8] {
                    i += 8;
                    continue;
                }
            }
            if candidates[i] != 0 {
                if let Some((frame, advance)) = self.try_decode_at(&sums[i..], timestamp_sec) {
                    frames.push(frame);
                    i += advance;
                    continue;
                }
            }
            i += 1;
        }
        self.sums = sums;
        self.candidates = candidates;

        if i > 0 {
            let erase_len = i.min(self.mag_buf.len().saturating_sub(LONG_FRAME_SAMPLES));
            if erase_len > 0 {
                self.mag_buf.drain(0..erase_len);
            }
        }
        frames
    }

    /// Appends the envelope of `iq`, interpolated to 8 MSPS, to `mag_buf`.
    fn push_magnitudes(&mut self, iq: &[f32], step: f64) {
        // One magnitude per input sample: the 8 MSPS grid visits each of them several times.
        // Samples are within full scale, so `sqrt` needs none of `hypot`'s overflow care.
        self.magnitudes.clear();
        self.magnitudes.extend(iq.chunks_exact(2).map(|s| {
            let m = (s[0] * s[0] + s[1] * s[1]).sqrt();
            if m.is_finite() {
                m
            } else {
                0.0
            }
        }));
        let count = self.magnitudes.len();
        let end = (count - 1) as f64;
        // 4 MSPS, the rate CQ's front end delivers: every other output is a midpoint.
        #[allow(clippy::float_cmp)] // Both values are exact in binary.
        if step == 0.5 && self.resample_phase == 0.0 {
            self.mag_buf.reserve(2 * count);
            self.mag_buf.extend(
                self.magnitudes
                    .windows(2)
                    .flat_map(|m| [m[0], m[0] + 0.5 * (m[1] - m[0])]),
            );
            self.resample_phase = end;
        }
        while self.resample_phase < end {
            let i0 = self.resample_phase as usize;
            let frac = (self.resample_phase - i0 as f64) as f32;
            let (m0, m1) = (self.magnitudes[i0], self.magnitudes[i0 + 1]);
            let mag = m0 + frac * (m1 - m0);
            self.mag_buf.push(if mag.is_finite() { mag } else { 0.0 });
            self.resample_phase += step;
        }
        self.resample_phase -= count as f64;
        if self.resample_phase < 0.0 {
            self.resample_phase = 0.0;
        }
    }

    /// Decodes a frame whose preamble starts where `s`, the chip sums, starts.
    fn try_decode_at(&mut self, s: &[f32], timestamp_sec: f64) -> Option<(AdsbFrame, usize)> {
        let at = |k: usize| f64::from(s[k]);
        let (p0, p1, p2, p3) = (at(1), at(9), at(29), at(37));
        let (g0, g1, g2, g3) = (at(5), at(13), at(21), at(41));

        let high = (p0 + p1 + p2 + p3) / 12.0;
        let low = (g0 + g1 + g2 + g3) / 12.0;

        // The pulse-against-gap comparisons are already done by `preamble_candidates`.
        if !(high.is_finite() && low.is_finite() && high > 0.0002 && high > low * 1.85) {
            return None;
        }

        let mut msg = [0u8; 14];
        let mut sig_accum = 0.0f64;
        let mut slice_bits = |msg: &mut [u8; 14], bits: std::ops::Range<usize>| {
            for bit in bits {
                let off = 64 + bit * 8;
                let (s0, s1) = (s[off + 1], s[off + 5]);
                sig_accum += f64::from(s0.max(s1)) / 3.0;
                if s0 > s1 {
                    msg[bit >> 3] |= 1u8 << (7 - (bit & 7));
                }
            }
        };

        // Five bits name the format; most false preambles end here.
        slice_bits(&mut msg, 0..5);
        let df = msg[0] >> 3;
        if !matches!(df, 4 | 5 | 11 | 17 | 18) {
            return None;
        }
        slice_bits(&mut msg, 5..56);

        if df == 17 || df == 18 {
            slice_bits(&mut msg, 56..112);
            let mut expected =
                (u32::from(msg[11]) << 16) | (u32::from(msg[12]) << 8) | u32::from(msg[13]);
            let mut got_crc = compute_mode_s_crc24(&msg[..11]);
            let syndrome = (got_crc ^ expected) & 0x00FF_FFFF;
            if syndrome != 0 && high > low * 3.0 {
                if let Some(fix_bit) = find_single_bit_fix_112(syndrome) {
                    msg[fix_bit >> 3] ^= 1u8 << (7 - (fix_bit & 7));
                    expected =
                        (u32::from(msg[11]) << 16) | (u32::from(msg[12]) << 8) | u32::from(msg[13]);
                    got_crc = compute_mode_s_crc24(&msg[..11]);
                }
            }
            if got_crc == expected {
                let rssi_db = (20.0 * (sig_accum / 112.0).max(1e-6).log10()) as f32;
                let rssi_db = if rssi_db.is_finite() { rssi_db } else { 0.0 };
                return Some((
                    self.handle_extended_squitter(&msg, df, rssi_db, timestamp_sec),
                    960,
                ));
            }
            return None;
        }

        let short_msg: [u8; 7] = [msg[0], msg[1], msg[2], msg[3], msg[4], msg[5], msg[6]];
        let rssi_db = (20.0 * (sig_accum / 56.0).max(1e-6).log10()) as f32;
        let rssi_db = if rssi_db.is_finite() { rssi_db } else { 0.0 };
        let frame = Self::parse_short_frame(&short_msg, rssi_db)?;
        if df == 4 || df == 5 {
            let icao_val = u32::from_str_radix(&frame.icao, 16).ok()?;
            if !self.is_known_icao(icao_val) {
                return None;
            }
        }
        self.decoded_frames += 1;
        Some((frame, 512))
    }

    /// Parses a CRC-verified DF4/DF5 7-byte short frame directly (for unit/oracle testing or
    /// when a caller supplies an externally tracked frame).
    pub fn parse_short_frame(msg: &[u8; 7], rssi_db: f32) -> Option<AdsbFrame> {
        let df = (msg[0] >> 3) & 0x1F;
        if df != 4 && df != 5 && df != 11 {
            return None;
        }
        let field13 = (u16::from(msg[2] & 0x1F) << 8) | u16::from(msg[3]);
        let (icao_val, altitude_ft, squawk, iid) = match df {
            11 => {
                let rx_pi =
                    (u32::from(msg[4]) << 16) | (u32::from(msg[5]) << 8) | u32::from(msg[6]);
                let calc = compute_mode_s_crc24(&msg[..4]);
                let iid_val = (rx_pi ^ calc) & 0x00FF_FFFF;
                if iid_val >= 0x80 {
                    return None;
                }
                let icao = (u32::from(msg[1]) << 16) | (u32::from(msg[2]) << 8) | u32::from(msg[3]);
                (icao, None, None, Some(iid_val as u8))
            }
            4 => {
                let rx_ap =
                    (u32::from(msg[4]) << 16) | (u32::from(msg[5]) << 8) | u32::from(msg[6]);
                let icao = (rx_ap ^ compute_mode_s_crc24(&msg[..4])) & 0x00FF_FFFF;
                (icao, decode_ac13_altitude_ft(field13), None, None)
            }
            _ => {
                let rx_ap =
                    (u32::from(msg[4]) << 16) | (u32::from(msg[5]) << 8) | u32::from(msg[6]);
                let icao = (rx_ap ^ compute_mode_s_crc24(&msg[..4])) & 0x00FF_FFFF;
                (icao, None, Some(decode_id13_squawk(field13)), None)
            }
        };
        Some(AdsbFrame {
            icao: format!("{icao_val:06X}"),
            df,
            type_code: None,
            rssi_db: if rssi_db.is_finite() { rssi_db } else { 0.0 },
            callsign: None,
            altitude_ft,
            squawk,
            lat: None,
            lon: None,
            speed_kt: None,
            heading_deg: None,
            vertical_fpm: None,
            capability: Some(msg[0] & 0x07),
            interrogator_id: iid,
            raw_hex: bytes_to_hex(msg),
        })
    }

    fn is_known_icao(&self, icao: u32) -> bool {
        self.cpr_state.contains_key(&icao)
    }

    fn handle_extended_squitter(
        &mut self,
        msg: &[u8; 14],
        df: u8,
        rssi_db: f32,
        now_sec: f64,
    ) -> AdsbFrame {
        const MAX_TRACKED_ICAOS: usize = 4096;
        let now_sec = if now_sec.is_finite() { now_sec } else { 0.0 };
        self.decoded_frames += 1;
        let icao = (u32::from(msg[1]) << 16) | (u32::from(msg[2]) << 8) | u32::from(msg[3]);
        let me: [u8; 7] = [msg[4], msg[5], msg[6], msg[7], msg[8], msg[9], msg[10]];
        let tc = (me[0] >> 3) & 0x1F;

        // Bound tracked aircraft table on long noisy captures.
        if self.cpr_state.len() >= MAX_TRACKED_ICAOS && !self.cpr_state.contains_key(&icao) {
            self.cpr_state.retain(|_, v| {
                let latest = v.even_ts.max(v.odd_ts);
                (now_sec - latest).abs() <= 120.0
            });
            if self.cpr_state.len() >= MAX_TRACKED_ICAOS {
                if let Some(evict_key) = self
                    .cpr_state
                    .iter()
                    .min_by(|a, b| {
                        let ta = a.1.even_ts.max(a.1.odd_ts);
                        let tb = b.1.even_ts.max(b.1.odd_ts);
                        ta.total_cmp(&tb)
                    })
                    .map(|(&k, _)| k)
                {
                    self.cpr_state.remove(&evict_key);
                }
            }
        }

        // Ensure ICAO is registered so subsequent DF4/DF5 replies can validate against it.
        let cpr = self.cpr_state.entry(icao).or_default();

        let mut frame = AdsbFrame {
            icao: format!("{icao:06X}"),
            df,
            type_code: Some(tc),
            rssi_db,
            callsign: None,
            altitude_ft: None,
            squawk: None,
            lat: None,
            lon: None,
            speed_kt: None,
            heading_deg: None,
            vertical_fpm: None,
            capability: Some(msg[0] & 0x07),
            interrogator_id: None,
            raw_hex: bytes_to_hex(msg),
        };

        if (1..=4).contains(&tc) {
            let call = decode_callsign(&me);
            if !call.is_empty() {
                frame.callsign = Some(call);
            }
        } else if (9..=18).contains(&tc) || (20..=22).contains(&tc) {
            let ac12 = (u16::from(me[1]) << 4) | u16::from((me[2] >> 4) & 0x0F);
            frame.altitude_ft = decode_ac12_altitude_ft(ac12);

            let odd = ((me[2] >> 2) & 0x01) != 0;
            let lat_raw = ((u32::from(me[2]) & 0x03) << 15)
                | (u32::from(me[3]) << 7)
                | (u32::from(me[4]) >> 1);
            let lon_raw =
                ((u32::from(me[4]) & 0x01) << 16) | (u32::from(me[5]) << 8) | u32::from(me[6]);

            if odd {
                cpr.odd_lat = lat_raw;
                cpr.odd_lon = lon_raw;
                cpr.odd_ts = now_sec;
                cpr.has_odd = true;
            } else {
                cpr.even_lat = lat_raw;
                cpr.even_lon = lon_raw;
                cpr.even_ts = now_sec;
                cpr.has_even = true;
            }

            if let Some((lat, lon)) = cpr.decode_global(odd) {
                frame.lat = Some(lat);
                frame.lon = Some(lon);
            }
        } else if tc == 19 {
            let sub = me[0] & 0x07;
            if sub == 1 || sub == 2 {
                let ew_sign = if ((me[1] >> 2) & 1) != 0 { -1.0 } else { 1.0 };
                let ew_vel = i32::from(((u16::from(me[1] & 0x03)) << 8) | u16::from(me[2])) - 1;
                let ns_sign = if ((me[3] >> 7) & 1) != 0 { -1.0 } else { 1.0 };
                let ns_vel = i32::from((u16::from(me[3] & 0x7F) << 3) | u16::from(me[4] >> 5)) - 1;
                if ew_vel >= 0 && ns_vel >= 0 {
                    let mult = if sub == 2 { 4.0 } else { 1.0 };
                    let vx = ew_sign * f64::from(ew_vel) * mult;
                    let vy = ns_sign * f64::from(ns_vel) * mult;
                    let spd = vx.hypot(vy).round();
                    let mut hdg = vx.atan2(vy).to_degrees();
                    if hdg < 0.0 {
                        hdg += 360.0;
                    }
                    frame.speed_kt = Some(spd);
                    frame.heading_deg = Some(hdg.round());
                }
                let vr_sign = if ((me[4] >> 3) & 1) != 0 { -1 } else { 1 };
                let vr_raw = i32::from((u16::from(me[4] & 0x07) << 6) | u16::from(me[5] >> 2)) - 1;
                if vr_raw >= 0 {
                    frame.vertical_fpm = Some(vr_sign * vr_raw * 64);
                }
            }
        }
        frame
    }
}

impl StreamingDecoder for AdsbDecoder {
    fn spec(&self) -> &DecoderSpec {
        &self.spec
    }

    fn push_audio_or_iq(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<DecodedEvent> {
        let ts = self.elapsed_sec;
        if sample_rate_hz > 0 {
            self.elapsed_sec += (samples.len() / 2) as f64 / f64::from(sample_rate_hz);
        }
        self.process_interleaved_iq(samples, sample_rate_hz, ts)
            .into_iter()
            .map(|f| DecodedEvent {
                decoder_id: self.spec.id.to_string(),
                timestamp_utc: format!("{ts:.3}s"),
                freq_hz: self.spec.default_freq_r1_hz,
                // Only the level relative to full scale is known, which is not an SNR.
                snr_db_x10: None,
                payload: serde_json::json!({
                    "icao": f.icao,
                    "df": f.df,
                    "type_code": f.type_code,
                    "callsign": f.callsign,
                    "altitude_ft": f.altitude_ft,
                    "squawk": f.squawk,
                    "lat": f.lat,
                    "lon": f.lon,
                    "speed_kt": f.speed_kt,
                    "heading_deg": f.heading_deg,
                    "vertical_fpm": f.vertical_fpm,
                    "capability": f.capability,
                    "interrogator_id": f.interrogator_id,
                    "raw_hex": f.raw_hex,
                }),
            })
            .collect()
    }

    fn reset(&mut self) {
        self.resample_phase = 0.0;
        self.elapsed_sec = 0.0;
        self.mag_buf.clear();
        self.cpr_state.clear();
        self.decoded_frames = 0;
    }
}

/// `out[k]` = `mag[k] + mag[k + 1] + mag[k + 2]`: the energy of the chip starting at `k`.
fn chip_sums(mag: &[f32], out: &mut Vec<f32>) {
    out.clear();
    out.extend(mag.windows(3).map(|w| w[0] + w[1] + w[2]));
}

/// Flags the positions below `limit` where each of the four preamble pulses is stronger than
/// its neighbouring gap. No branches, so the compiler vectorizes it.
#[allow(clippy::needless_bitwise_bool)] // `&&` would branch and stop the vectorization.
fn preamble_candidates(sums: &[f32], limit: usize, out: &mut Vec<u8>) {
    let from = |k: usize| &sums[k..k + limit];
    let (p0, p1, p2, p3) = (from(1), from(9), from(29), from(37));
    let (g0, g1, g2, gap) = (from(5), from(13), from(21), from(33));
    out.clear();
    out.resize(limit, 0);
    for (k, flag) in out.iter_mut().enumerate() {
        *flag = u8::from((p0[k] > g0[k]) & (p1[k] > g1[k]))
            & u8::from((p2[k] > g2[k]) & (p3[k] > gap[k]));
    }
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(s, "{b:02X}");
    }
    s
}
