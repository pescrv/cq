//! Clean-room APRS / AX.25 Bell 202 (1200 bps AFSK) streaming decoder.
//!
//! Correlates 1200 Hz (mark) and 2200 Hz (space) tones at 24 kHz (20 samples/bit, resampling
//! internally if another sample rate is supplied), performs DPLL clock recovery, NRZI decoding,
//! HDLC flag/bit-unstuffing, CRC-16/CCITT-AX.25 FCS (`0x8408` reflected, init `0xFFFF`,
//! inverted output), and callsign/digipeater/APRS uncompressed position parsing.

use std::f64::consts::TAU;

use crate::{DecodedEvent, DecoderSpec, StreamingDecoder};

pub const DEMOD_SR_HZ: u32 = 24_000;
const SPS: usize = 20;

/// Computes the AX.25 / HDLC CRC-16/CCITT FCS (reflected poly `0x8408`, init `0xFFFF`, xorout `0xFFFF`).
pub fn crc16_ccitt_ax25(data: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
    for &byte in data {
        let mut b = byte;
        for _ in 0..8 {
            let xor_bit = (crc ^ u16::from(b)) & 1;
            crc >>= 1;
            if xor_bit != 0 {
                crc ^= 0x8408;
            }
            b >>= 1;
        }
    }
    !crc
}

/// Decodes a 7-byte AX.25 callsign + SSID address field.
pub fn decode_ax25_callsign(bytes: &[u8]) -> String {
    if bytes.len() < 7 {
        return String::new();
    }
    let mut call = String::with_capacity(9);
    for &b in &bytes[..6] {
        let ch = ((b >> 1) & 0x7F) as char;
        if ch != ' ' {
            call.push(ch);
        }
    }
    let ssid = (bytes[6] >> 1) & 0x0F;
    if ssid > 0 {
        call.push('-');
        call.push_str(&ssid.to_string());
    }
    call
}

/// Extracts uncompressed APRS latitude/longitude and symbol name if present.
pub fn parse_aprs_position(info: &str) -> Option<(f64, f64, &'static str)> {
    let bytes = info.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let pos_start = match bytes[0] {
        b'!' | b'=' => 1,
        b'/' | b'@' if bytes.len() >= 27 => 8,
        _ => return None,
    };
    if pos_start + 19 > bytes.len() {
        return None;
    }
    let lat_str = std::str::from_utf8(&bytes[pos_start..pos_start + 8]).ok()?;
    let lon_str = std::str::from_utf8(&bytes[pos_start + 9..pos_start + 18]).ok()?;
    let sym_code = bytes[pos_start + 18] as char;

    let ns = lat_str.as_bytes()[7];
    let ew = lon_str.as_bytes()[8];
    if (ns != b'N' && ns != b'S')
        || (ew != b'E' && ew != b'W')
        || lat_str.as_bytes()[4] != b'.'
        || lon_str.as_bytes()[5] != b'.'
        || !lat_str.as_bytes()[0..4].iter().all(u8::is_ascii_digit)
        || !lat_str.as_bytes()[5..7].iter().all(u8::is_ascii_digit)
        || !lon_str.as_bytes()[0..5].iter().all(u8::is_ascii_digit)
        || !lon_str.as_bytes()[6..8].iter().all(u8::is_ascii_digit)
    {
        return None;
    }

    let lat_deg: f64 = lat_str[0..2].parse().ok()?;
    let lat_min: f64 = lat_str[2..7].parse().ok()?;
    let lon_deg: f64 = lon_str[0..3].parse().ok()?;
    let lon_min: f64 = lon_str[3..8].parse().ok()?;

    if !lat_deg.is_finite()
        || !lat_min.is_finite()
        || !lon_deg.is_finite()
        || !lon_min.is_finite()
        || !(0.0..=90.0).contains(&lat_deg)
        || !(0.0..60.0).contains(&lat_min)
        || !(0.0..=180.0).contains(&lon_deg)
        || !(0.0..60.0).contains(&lon_min)
    {
        return None;
    }

    let mut lat = lat_deg + lat_min / 60.0;
    if ns == b'S' {
        lat = -lat;
    }
    let mut lon = lon_deg + lon_min / 60.0;
    if ew == b'W' {
        lon = -lon;
    }
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return None;
    }

    let symbol = match sym_code {
        '-' => "Home/QTH",
        '_' => "WX Station",
        '#' => "Digipeater",
        '&' => "iGate",
        '\'' => "Aircraft",
        'Y' => "Sailboat",
        _ => "Car",
    };
    Some((lat, lon, symbol))
}

/// Decoded APRS / AX.25 UI packet.
#[derive(Debug, Clone, PartialEq)]
pub struct AprsPacket {
    pub source: String,
    pub dest: String,
    pub path: String,
    pub info: String,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub symbol: Option<&'static str>,
}

/// Streaming APRS / AX.25 1200 AFSK decoder.
pub struct AprsDecoder {
    spec: DecoderSpec,
    phase_mark: f64,
    phase_space: f64,
    ring_mi: [f32; SPS],
    ring_mq: [f32; SPS],
    ring_si: [f32; SPS],
    ring_sq: [f32; SPS],
    ring_pos: usize,

    prev_level: bool,
    last_sampled_level: bool,
    pll_phase: f64,

    flag_shift: u8,
    in_frame: bool,
    ones_count: u8,
    cur_byte: u8,
    cur_bit_pos: u8,
    frame_bytes: Vec<u8>,
    packet_count: u64,
    elapsed_sec: f64,
    resample_phase: f64,
}

impl AprsDecoder {
    pub fn new(spec: DecoderSpec) -> Self {
        Self {
            spec,
            phase_mark: 0.0,
            phase_space: 0.0,
            ring_mi: [0.0; SPS],
            ring_mq: [0.0; SPS],
            ring_si: [0.0; SPS],
            ring_sq: [0.0; SPS],
            ring_pos: 0,
            prev_level: false,
            last_sampled_level: false,
            pll_phase: 0.0,
            flag_shift: 0,
            in_frame: false,
            ones_count: 0,
            cur_byte: 0,
            cur_bit_pos: 0,
            frame_bytes: Vec::with_capacity(512),
            packet_count: 0,
            elapsed_sec: 0.0,
            resample_phase: 0.0,
        }
    }

    pub fn total_packets(&self) -> u64 {
        self.packet_count
    }

    /// Demodulates real audio samples at `sample_rate_hz` and returns valid AX.25/APRS frames.
    pub fn process_audio(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<AprsPacket> {
        if samples.is_empty() || sample_rate_hz == 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        if sample_rate_hz == DEMOD_SR_HZ {
            for &x in samples {
                self.push_sample_24k(x, &mut out);
            }
        } else {
            let step = f64::from(sample_rate_hz) / f64::from(DEMOD_SR_HZ);
            let len = samples.len();
            while self.resample_phase < len.saturating_sub(1) as f64 {
                let i0 = self.resample_phase as usize;
                let frac = self.resample_phase - i0 as f64;
                let s = (1.0 - frac) * f64::from(samples[i0]) + frac * f64::from(samples[i0 + 1]);
                self.push_sample_24k(if s.is_finite() { s as f32 } else { 0.0 }, &mut out);
                self.resample_phase += step;
            }
            self.resample_phase -= len as f64;
            if self.resample_phase < 0.0 {
                self.resample_phase = 0.0;
            }
        }
        out
    }

    fn push_sample_24k(&mut self, x: f32, out: &mut Vec<AprsPacket>) {
        let x = if x.is_finite() { x } else { 0.0 };
        let d_phi_mark = TAU * 1200.0 / f64::from(DEMOD_SR_HZ);
        let d_phi_space = TAU * 2200.0 / f64::from(DEMOD_SR_HZ);

        let (ms, mc) = (self.phase_mark as f32).sin_cos();
        let (ss, sc) = (self.phase_space as f32).sin_cos();
        let mi = x * mc;
        let mq = x * ms;
        let si = x * sc;
        let sq = x * ss;

        self.phase_mark += d_phi_mark;
        if self.phase_mark > TAU {
            self.phase_mark -= TAU;
        }
        self.phase_space += d_phi_space;
        if self.phase_space > TAU {
            self.phase_space -= TAU;
        }

        let slot = self.ring_pos % SPS;
        self.ring_mi[slot] = mi;
        self.ring_mq[slot] = mq;
        self.ring_si[slot] = si;
        self.ring_sq[slot] = sq;
        self.ring_pos += 1;

        let mut mark_i = 0.0f64;
        let mut mark_q = 0.0f64;
        let mut space_i = 0.0f64;
        let mut space_q = 0.0f64;
        for k in 0..SPS {
            mark_i += f64::from(self.ring_mi[k]);
            mark_q += f64::from(self.ring_mq[k]);
            space_i += f64::from(self.ring_si[k]);
            space_q += f64::from(self.ring_sq[k]);
        }

        let mark_energy = mark_i.mul_add(mark_i, mark_q * mark_q);
        let space_energy = space_i.mul_add(space_i, space_q * space_q);
        let level = mark_energy >= space_energy;

        if level != self.prev_level {
            self.prev_level = level;
            let err = (SPS as f64) * 0.5 - self.pll_phase;
            self.pll_phase += err * 0.45;
        }
        self.pll_phase += 1.0;
        if self.pll_phase >= SPS as f64 {
            self.pll_phase -= SPS as f64;
            let nrzi_bit = u8::from(level == self.last_sampled_level);
            self.last_sampled_level = level;
            self.push_hdlc_bit(nrzi_bit, out);
        }
    }

    fn push_hdlc_bit(&mut self, bit: u8, out: &mut Vec<AprsPacket>) {
        self.flag_shift = (self.flag_shift << 1) | (bit & 1);
        if self.flag_shift == 0x7E {
            if self.in_frame && self.cur_bit_pos == 7 && self.frame_bytes.len() >= 18 {
                if let Some(pkt) = self.verify_and_parse_frame() {
                    self.packet_count += 1;
                    out.push(pkt);
                }
            }
            self.in_frame = true;
            self.ones_count = 0;
            self.cur_byte = 0;
            self.cur_bit_pos = 0;
            self.frame_bytes.clear();
            return;
        }
        if !self.in_frame {
            return;
        }

        if bit == 1 {
            self.ones_count += 1;
            if self.ones_count >= 7 {
                self.in_frame = false;
                self.frame_bytes.clear();
                return;
            }
        } else {
            if self.ones_count == 5 {
                self.ones_count = 0;
                return;
            }
            self.ones_count = 0;
        }

        self.cur_byte = (self.cur_byte >> 1) | if bit != 0 { 0x80 } else { 0 };
        self.cur_bit_pos += 1;
        if self.cur_bit_pos == 8 {
            if self.frame_bytes.len() >= 512 {
                self.in_frame = false;
                self.frame_bytes.clear();
            } else {
                self.frame_bytes.push(self.cur_byte);
            }
            self.cur_byte = 0;
            self.cur_bit_pos = 0;
        }
    }

    fn verify_and_parse_frame(&self) -> Option<AprsPacket> {
        let len = self.frame_bytes.len();
        if len < 18 {
            return None;
        }
        let rx_fcs =
            u16::from(self.frame_bytes[len - 2]) | (u16::from(self.frame_bytes[len - 1]) << 8);
        if crc16_ccitt_ax25(&self.frame_bytes[..len - 2]) != rx_fcs {
            return None;
        }

        let dest = decode_ax25_callsign(&self.frame_bytes[0..7]);
        let source = decode_ax25_callsign(&self.frame_bytes[7..14]);
        let mut offset = 14usize;
        let mut path = String::new();
        let mut more_addrs = (self.frame_bytes[13] & 0x01) == 0;
        while more_addrs && offset + 7 <= len - 2 {
            if !path.is_empty() {
                path.push(',');
            }
            path.push_str(&decode_ax25_callsign(&self.frame_bytes[offset..offset + 7]));
            more_addrs = (self.frame_bytes[offset + 6] & 0x01) == 0;
            offset += 7;
        }
        if more_addrs || offset + 2 > len - 2 {
            return None;
        }
        offset += 2; // control + PID
        let info = String::from_utf8_lossy(&self.frame_bytes[offset..len - 2]).into_owned();
        let (lat, lon, symbol) = match parse_aprs_position(&info) {
            Some((la, lo, sym)) => (Some(la), Some(lo), Some(sym)),
            None => (None, None, None),
        };

        Some(AprsPacket {
            source,
            dest,
            path,
            info,
            lat,
            lon,
            symbol,
        })
    }
}

impl StreamingDecoder for AprsDecoder {
    fn spec(&self) -> &DecoderSpec {
        &self.spec
    }

    fn push_audio_or_iq(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<DecodedEvent> {
        let ts = self.elapsed_sec;
        if sample_rate_hz > 0 {
            self.elapsed_sec += samples.len() as f64 / f64::from(sample_rate_hz);
        }
        self.process_audio(samples, sample_rate_hz)
            .into_iter()
            .map(|p| DecodedEvent {
                decoder_id: self.spec.id.to_string(),
                timestamp_utc: format!("{ts:.3}s"),
                freq_hz: self.spec.default_freq_r1_hz,
                snr_db_x10: None,
                payload: serde_json::json!({
                    "source": p.source,
                    "dest": p.dest,
                    "path": p.path,
                    "info": p.info,
                    "lat": p.lat,
                    "lon": p.lon,
                    "symbol": p.symbol,
                }),
            })
            .collect()
    }

    fn reset(&mut self) {
        self.phase_mark = 0.0;
        self.phase_space = 0.0;
        self.ring_mi = [0.0; SPS];
        self.ring_mq = [0.0; SPS];
        self.ring_si = [0.0; SPS];
        self.ring_sq = [0.0; SPS];
        self.ring_pos = 0;
        self.prev_level = false;
        self.last_sampled_level = false;
        self.pll_phase = 0.0;
        self.flag_shift = 0;
        self.in_frame = false;
        self.ones_count = 0;
        self.cur_byte = 0;
        self.cur_bit_pos = 0;
        self.frame_bytes.clear();
        self.packet_count = 0;
        self.elapsed_sec = 0.0;
        self.resample_phase = 0.0;
    }
}
