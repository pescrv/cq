//! Clean-room AIS (ITU-R M.1371, 9600 bps GMSK) streaming decoder.
//!
//! Takes complex baseband at 48 kHz (5 samples/bit) and demodulates it coherently (see
//! `iq.rs`). Audio that another receiver already FM-demodulated goes through a simpler
//! discriminator slicer with DC tracking and DPLL clock recovery. Both end in NRZI decoding,
//! HDLC flag/bit-unstuffing, CRC-16/CCITT validation and message parsing for Types 1/2/3
//! (Position Report) and Type 5 (Static & Voyage Data).

mod hdlc;
mod iq;

use crate::{DecodedEvent, DecoderSpec, StreamingDecoder};
use hdlc::Deframer;

pub const DEMOD_SR_HZ: u32 = 48_000;
const SPS: usize = 5;

/// Computes the HDLC CRC-16/CCITT FCS for AIS (reflected poly `0x8408`, init `0xFFFF`, xorout `0xFFFF`).
pub fn crc16_ccitt_ais(data: &[u8]) -> u16 {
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

/// Reads an MSB-first unsigned bitfield from `payload`.
pub fn get_bits_unsigned(payload: &[u8], bit_offset: usize, bit_len: usize) -> u32 {
    if bit_len == 0 {
        return 0;
    }
    let total_bits = payload.len().saturating_mul(8);
    let mut val = 0u32;
    for i in 0..bit_len.min(32) {
        let Some(pos) = bit_offset.checked_add(i) else {
            break;
        };
        let bit = if pos < total_bits {
            (payload[pos >> 3] >> (7 - (pos & 7))) & 1
        } else {
            0
        };
        val = (val << 1) | u32::from(bit);
    }
    val
}

/// Reads an MSB-first two's-complement signed bitfield from `payload`.
pub fn get_bits_signed(payload: &[u8], bit_offset: usize, bit_len: usize) -> i32 {
    if bit_len == 0 {
        return 0;
    }
    let bits = bit_len.min(32);
    let u = get_bits_unsigned(payload, bit_offset, bits);
    if bits == 32 {
        return u as i32;
    }
    let sign_mask = 1u32 << (bits - 1);
    if (u & sign_mask) != 0 {
        (u | !((1u32 << bits) - 1)) as i32
    } else {
        u as i32
    }
}

/// Decodes a 6-bit AIS ASCII string (ITU-R M.1371 Table 44).
pub fn decode_six_bit_string(payload: &[u8], bit_offset: usize, char_count: usize) -> String {
    let total_bits = payload.len().saturating_mul(8);
    let max_chars = total_bits.saturating_sub(bit_offset).div_ceil(6);
    let count = char_count.min(max_chars);
    let mut out = String::with_capacity(count);
    for i in 0..count {
        let Some(pos) = bit_offset.checked_add(i.saturating_mul(6)) else {
            break;
        };
        let code = get_bits_unsigned(payload, pos, 6) as u8;
        let ch = if code < 32 { code + 64 } else { code } as char;
        if ch != '@' {
            out.push(ch);
        }
    }
    out.trim_end().to_string()
}

fn map_vessel_type(code: u32) -> &'static str {
    match code {
        70..=79 => "Cargo",
        80..=89 => "Tanker",
        60..=69 => "Passenger",
        30 => "Fishing",
        51 | 52 | 55 => "SAR",
        _ => "Other",
    }
}

/// Decoded AIS message.
#[derive(Debug, Clone, PartialEq)]
pub struct AisMessage {
    pub mmsi: String,
    pub msg_type: u32,
    pub channel: &'static str,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub sog_kt: Option<f64>,
    pub cog_deg: Option<f64>,
    pub name: Option<String>,
    pub vessel_type: Option<&'static str>,
}

/// Streaming AIS 9600 GMSK decoder.
pub struct AisDecoder {
    spec: DecoderSpec,
    fir_hist: [f32; 5],
    fir_pos: usize,
    dc_mean: f32,
    prev_level: bool,
    last_sampled_level: bool,
    pll_phase: f64,
    deframer: Deframer,
    iq: iq::IqReceiver,
    audio_input: bool,
    packet_count: u64,
    tuned_freq_hz: u64,
    elapsed_sec: f64,
    resample_phase: f64,
}

impl AisDecoder {
    pub fn new(spec: DecoderSpec) -> Self {
        let tuned_freq_hz = spec.default_freq_r1_hz;
        Self {
            spec,
            fir_hist: [0.0; 5],
            fir_pos: 0,
            dc_mean: 0.0,
            prev_level: false,
            last_sampled_level: false,
            pll_phase: 0.0,
            deframer: Deframer::default(),
            iq: iq::IqReceiver::new(),
            audio_input: false,
            packet_count: 0,
            tuned_freq_hz,
            elapsed_sec: 0.0,
            resample_phase: 0.0,
        }
    }

    pub fn set_tuned_freq_hz(&mut self, freq_hz: u64) {
        self.tuned_freq_hz = freq_hz;
    }

    pub fn total_packets(&self) -> u64 {
        self.packet_count
    }

    /// Processes FM discriminator samples at `sample_rate_hz` and returns decoded AIS messages.
    pub fn process_discriminator(
        &mut self,
        samples: &[f32],
        sample_rate_hz: u32,
    ) -> Vec<AisMessage> {
        if samples.is_empty() || sample_rate_hz == 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        if sample_rate_hz == DEMOD_SR_HZ {
            for &x in samples {
                self.push_sample_48k(x, &mut out);
            }
        } else {
            let step = f64::from(sample_rate_hz) / f64::from(DEMOD_SR_HZ);
            let len = samples.len();
            while self.resample_phase < len.saturating_sub(1) as f64 {
                let i0 = self.resample_phase as usize;
                let frac = self.resample_phase - i0 as f64;
                let s = (1.0 - frac) * f64::from(samples[i0]) + frac * f64::from(samples[i0 + 1]);
                self.push_sample_48k(if s.is_finite() { s as f32 } else { 0.0 }, &mut out);
                self.resample_phase += step;
            }
            self.resample_phase -= len as f64;
            if self.resample_phase < 0.0 {
                self.resample_phase = 0.0;
            }
        }
        out
    }

    fn push_sample_48k(&mut self, x: f32, out: &mut Vec<AisMessage>) {
        const TAPS: [f32; 5] = [0.1, 0.2, 0.4, 0.2, 0.1];
        let x = if x.is_finite() { x } else { 0.0 };
        self.fir_hist[self.fir_pos] = x;
        let mut y = 0.0f64;
        for (k, &tap) in TAPS.iter().enumerate() {
            y += f64::from(self.fir_hist[(self.fir_pos + 5 - k) % 5]) * f64::from(tap);
        }
        self.fir_pos = (self.fir_pos + 1) % 5;

        let next_dc = f64::from(self.dc_mean) * 0.995 + y * 0.005;
        if next_dc.is_finite() {
            self.dc_mean = next_dc as f32;
        }
        let level = (y - f64::from(self.dc_mean)) >= 0.0;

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
            if let Some(frame) = self.deframer.push(nrzi_bit) {
                let msg = (frame.len() >= 14).then(|| frame.to_vec());
                if let Some(msg) = msg.and_then(|f| self.parse(&f)) {
                    self.packet_count += 1;
                    out.push(msg);
                }
            }
        }
    }

    /// Processes interleaved I/Q of one channel, centred within a few kHz of the carrier.
    pub fn process_iq(&mut self, iq: &[f32], sample_rate_hz: u32) -> Vec<AisMessage> {
        let frames = self.iq.push(iq, sample_rate_hz);
        let out: Vec<AisMessage> = frames.iter().filter_map(|f| self.parse(f)).collect();
        self.packet_count += out.len() as u64;
        out
    }

    /// `ais_bytes` is a frame that passed its checksum, without the checksum.
    fn parse(&self, ais_bytes: &[u8]) -> Option<AisMessage> {
        // HDLC sends each byte least significant bit first and `push_hdlc_bit` already undid
        // that, so the ITU-R M.1371 fields read most significant bit first from here.
        let total_bits = ais_bytes.len() * 8;
        if total_bits < 40 {
            return None;
        }

        let msg_type = get_bits_unsigned(ais_bytes, 0, 6);
        let mmsi = get_bits_unsigned(ais_bytes, 8, 30);
        let channel = if self.tuned_freq_hz.abs_diff(162_025_000) < 12_000 {
            "B (162.025)"
        } else {
            "A (161.975)"
        };

        let mut msg = AisMessage {
            mmsi: mmsi.to_string(),
            msg_type,
            channel,
            lat: None,
            lon: None,
            sog_kt: None,
            cog_deg: None,
            name: None,
            vessel_type: None,
        };

        if matches!(msg_type, 1..=3) && total_bits >= 168 {
            let sog_raw = get_bits_unsigned(ais_bytes, 50, 10);
            let lon_raw = get_bits_signed(ais_bytes, 61, 28);
            let lat_raw = get_bits_signed(ais_bytes, 89, 27);
            let cog_raw = get_bits_unsigned(ais_bytes, 116, 12);

            // 1023 and 3600 mean "not available".
            msg.sog_kt = (sog_raw < 1023).then(|| f64::from(sog_raw) / 10.0);
            msg.cog_deg = (cog_raw < 3600).then(|| f64::from(cog_raw) / 10.0);
            let lat = f64::from(lat_raw) / 600_000.0;
            let lon = f64::from(lon_raw) / 600_000.0;
            if (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) {
                msg.lat = Some(lat);
                msg.lon = Some(lon);
            }
            Some(msg)
        } else if msg_type == 5 && total_bits >= 300 {
            msg.name = Some(decode_six_bit_string(ais_bytes, 112, 20));
            let ship_type = get_bits_unsigned(ais_bytes, 232, 8);
            msg.vessel_type = Some(map_vessel_type(ship_type));
            Some(msg)
        } else {
            Some(msg)
        }
    }
}

impl StreamingDecoder for AisDecoder {
    fn spec(&self) -> &DecoderSpec {
        &self.spec
    }

    fn push_audio_or_iq(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<DecodedEvent> {
        let ts = self.elapsed_sec;
        // I/Q samples are interleaved pairs.
        let per_sample = if self.audio_input { 1 } else { 2 };
        if sample_rate_hz > 0 {
            self.elapsed_sec += (samples.len() / per_sample) as f64 / f64::from(sample_rate_hz);
        }
        let messages = if self.audio_input {
            self.process_discriminator(samples, sample_rate_hz)
        } else {
            self.process_iq(samples, sample_rate_hz)
        };
        messages
            .into_iter()
            .map(|m| DecodedEvent {
                decoder_id: self.spec.id.to_string(),
                timestamp_utc: format!("{ts:.3}s"),
                freq_hz: self.tuned_freq_hz,
                snr_db_x10: None,
                payload: serde_json::json!({
                    "mmsi": m.mmsi,
                    "msg_type": m.msg_type,
                    "channel": m.channel,
                    "lat": m.lat,
                    "lon": m.lon,
                    "sog_kt": m.sog_kt,
                    "cog_deg": m.cog_deg,
                    "name": m.name,
                    "vessel_type": m.vessel_type,
                }),
            })
            .collect()
    }

    fn set_channel_freq_hz(&mut self, freq_hz: u64) {
        self.set_tuned_freq_hz(freq_hz);
    }

    fn set_audio_input(&mut self) {
        self.audio_input = true;
    }

    fn reset(&mut self) {
        self.fir_hist = [0.0; 5];
        self.fir_pos = 0;
        self.dc_mean = 0.0;
        self.prev_level = false;
        self.last_sampled_level = false;
        self.pll_phase = 0.0;
        self.deframer = Deframer::default();
        self.iq = iq::IqReceiver::new();
        self.packet_count = 0;
        self.elapsed_sec = 0.0;
        self.resample_phase = 0.0;
    }
}
