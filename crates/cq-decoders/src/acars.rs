//! Clean-room ACARS (ARINC 618, 2400 bps AM-MSK) streaming decoder.
//!
//! Downconverts real audio around 1800 Hz to baseband `+/-600 Hz` at 24 kHz (10 samples/bit,
//! resampling internally if another sample rate is provided), performs conjugate-product FM
//! discrimination, boxcar integration, DPLL clock recovery, direct and differential (ARINC 618
//! MSK) sync detection (`SYN SYN SOH` = `0x16 0x16 0x01`), odd-parity checks, ARINC 618 CRC-16
//! validation (reflected poly `0x8408`, init `0x0000`), and mode/registration/label/flight/text parsing.

use std::f64::consts::TAU;

use crate::{DecodedEvent, DecoderSpec, StreamingDecoder};

pub const AUDIO_SR_HZ: u32 = 24_000;
const SPS: usize = 10;

/// Computes the ARINC 618 16-bit BCS / CRC-16 (reflected poly `0x8408`, init `0x0000`).
pub fn crc16_arinc618(data: &[u8]) -> u16 {
    let mut crc = 0x0000u16;
    for &byte in data {
        let mut b = byte;
        for _ in 0..8 {
            let x = (crc ^ u16::from(b)) & 1;
            crc >>= 1;
            if x != 0 {
                crc ^= 0x8408;
            }
            b >>= 1;
        }
    }
    crc
}

/// Returns `true` if `byte` has odd parity.
pub const fn has_odd_parity(byte: u8) -> bool {
    (byte.count_ones() & 1) == 1
}

/// Applies odd parity (MSB) to a 7-bit ASCII value.
pub const fn make_odd_parity(seven_bit: u8) -> u8 {
    let v = seven_bit & 0x7F;
    if (v.count_ones() & 1) == 0 {
        v | 0x80
    } else {
        v
    }
}

fn trim_acars_field(raw: &str) -> String {
    raw.trim_start_matches([' ', '.'])
        .trim_end_matches([' ', '\r', '\n'])
        .to_string()
}

/// The flight identifier of a downlink, empty for anything else.
///
/// ARINC 618: aircraft number their blocks `0`-`9` (ground stations use letters), and the text of
/// a downlink starts with a 4-character message sequence number and then the 6-character flight
/// identifier (airline code and flight number). Uplinks carry neither.
fn downlink_flight_id(block_id: &str, text_start: u8, text: &str) -> String {
    let downlink = block_id.bytes().all(|b| b.is_ascii_digit()) && text_start == 0x02;
    text.get(4..10)
        .filter(|_| downlink)
        .map(str::trim)
        .filter(|id| {
            id.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        })
        .unwrap_or_default()
        .to_string()
}

/// Decoded ACARS frame.
#[derive(Debug, Clone, PartialEq)]
pub struct AcarsFrame {
    pub mode: String,
    pub reg: String,
    pub ack: String,
    pub label: String,
    pub block_id: String,
    /// Empty unless the frame is a downlink that names its flight.
    pub flight: String,
    pub text: String,
    pub snr_db: f32,
}

#[derive(Debug, Default)]
struct ByteSyncState {
    sync_shift: u32,
    in_frame: bool,
    bit_pos: u8,
    cur_byte: u8,
    raw_bytes: Vec<u8>,
    seen_etx: bool,
    trailing_crc_bytes: u8,
}

impl ByteSyncState {
    fn reset(&mut self) {
        self.sync_shift = 0;
        self.in_frame = false;
        self.bit_pos = 0;
        self.cur_byte = 0;
        self.raw_bytes.clear();
        self.seen_etx = false;
        self.trailing_crc_bytes = 0;
    }

    fn match_syn_syn_soh(shift24: u32) -> bool {
        let b0 = (shift24 & 0xFF) as u8;
        let b1 = ((shift24 >> 8) & 0xFF) as u8;
        let b2 = ((shift24 >> 16) & 0xFF) as u8;
        b0 == 0x16 && b1 == 0x16 && b2 == 0x01
    }

    fn push_bit(&mut self, bit: u8, sig_power_avg: f32) -> Option<AcarsFrame> {
        if !self.in_frame {
            self.sync_shift = (self.sync_shift >> 1) | (u32::from(bit & 1) << 23);
            if Self::match_syn_syn_soh(self.sync_shift) {
                self.in_frame = true;
                self.bit_pos = 0;
                self.cur_byte = 0;
                self.raw_bytes.clear();
                self.seen_etx = false;
                self.trailing_crc_bytes = 0;
                self.sync_shift = 0;
            }
            return None;
        }

        self.cur_byte = (self.cur_byte >> 1) | if (bit & 1) != 0 { 0x80 } else { 0 };
        self.bit_pos += 1;
        if self.bit_pos < 8 {
            return None;
        }

        self.bit_pos = 0;
        let b = self.cur_byte;
        self.cur_byte = 0;

        if self.seen_etx {
            self.raw_bytes.push(b);
            self.trailing_crc_bytes += 1;
            if self.trailing_crc_bytes == 2 {
                self.in_frame = false;
                return verify_and_parse(&self.raw_bytes, sig_power_avg);
            }
            None
        } else {
            if !has_odd_parity(b) && self.raw_bytes.len() < 12 {
                self.in_frame = false;
                return None;
            }
            self.raw_bytes.push(b);
            let seven = b & 0x7F;
            if seven == 0x03 || seven == 0x17 {
                self.seen_etx = true;
                self.trailing_crc_bytes = 0;
            } else if self.raw_bytes.len() > 260 {
                self.in_frame = false;
            }
            None
        }
    }
}

fn verify_and_parse(bytes: &[u8], sig_power_avg: f32) -> Option<AcarsFrame> {
    if bytes.len() < 15 {
        return None;
    }
    let body_len = bytes.len() - 2;
    let rx_crc = u16::from(bytes[body_len]) | (u16::from(bytes[body_len + 1]) << 8);
    if rx_crc != crc16_arinc618(&bytes[..body_len]) {
        return None;
    }

    let ascii: Vec<u8> = bytes[..body_len].iter().map(|&b| b & 0x7F).collect();
    let mode = (ascii[0] as char).to_string();
    let reg_raw = String::from_utf8_lossy(&ascii[1..8]);
    let reg = trim_acars_field(&reg_raw);
    let ack = if ascii[8] == 0x15 {
        "NAK".to_string()
    } else {
        (ascii[8] as char).to_string()
    };
    let label = String::from_utf8_lossy(&ascii[9..11]).into_owned();
    let block_id = (ascii[11] as char).to_string();

    let mut text_start = 12usize;
    if text_start < body_len && ascii[text_start] == 0x02 {
        text_start += 1;
    }
    let text_end = body_len - 1;
    let text = if text_end > text_start {
        String::from_utf8_lossy(&ascii[text_start..text_end]).into_owned()
    } else {
        String::new()
    };

    let flight = downlink_flight_id(&block_id, ascii[12], &text);

    let pwr = if sig_power_avg.is_finite() {
        sig_power_avg
    } else {
        0.0
    };
    let snr = 10.0 * (pwr.max(1e-6) / 1e-4).log10();
    Some(AcarsFrame {
        mode,
        reg,
        ack,
        label,
        block_id,
        flight,
        text,
        snr_db: snr.clamp(2.0, 35.0).round(),
    })
}

/// Streaming ACARS AM-MSK 2400 bps decoder.
pub struct AcarsDecoder {
    spec: DecoderSpec,
    mix_phase: f64,
    dc_est: f32,
    sig_power_avg: f32,
    lpf_i: [f32; 11],
    lpf_q: [f32; 11],
    lpf_pos: usize,
    prev_i: f32,
    prev_q: f32,
    ring_dphi: [f64; SPS],
    ring_pos: usize,
    prev_level: bool,
    /// Data bit recovered so far from the tone sequence (polarity unknown).
    diff_bit: bool,
    pll_phase: f64,
    rx_direct: ByteSyncState,
    rx_inverted: ByteSyncState,
    rx_diff: ByteSyncState,
    rx_diff_inv: ByteSyncState,
    frame_count: u64,
    elapsed_sec: f64,
    resample_phase: f64,
}

impl AcarsDecoder {
    pub fn new(spec: DecoderSpec) -> Self {
        Self {
            spec,
            mix_phase: 0.0,
            dc_est: 0.0,
            sig_power_avg: 0.01,
            lpf_i: [0.0; 11],
            lpf_q: [0.0; 11],
            lpf_pos: 0,
            prev_i: 0.0,
            prev_q: 0.0,
            ring_dphi: [0.0; SPS],
            ring_pos: 0,
            prev_level: false,
            diff_bit: false,
            pll_phase: 0.0,
            rx_direct: ByteSyncState::default(),
            rx_inverted: ByteSyncState::default(),
            rx_diff: ByteSyncState::default(),
            rx_diff_inv: ByteSyncState::default(),
            frame_count: 0,
            elapsed_sec: 0.0,
            resample_phase: 0.0,
        }
    }

    pub fn total_frames(&self) -> u64 {
        self.frame_count
    }

    /// Processes AM-demodulated audio samples at `sample_rate_hz` and returns decoded frames.
    pub fn process_audio(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<AcarsFrame> {
        if samples.is_empty() || sample_rate_hz == 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        if sample_rate_hz == AUDIO_SR_HZ {
            for &x in samples {
                self.push_sample_24k(x, &mut out);
            }
        } else {
            let step = f64::from(sample_rate_hz) / f64::from(AUDIO_SR_HZ);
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

    fn push_sample_24k(&mut self, raw: f32, out: &mut Vec<AcarsFrame>) {
        const LPF: [f32; 11] = [
            0.015, 0.036, 0.075, 0.122, 0.160, 0.184, 0.160, 0.122, 0.075, 0.036, 0.015,
        ];
        let raw = if raw.is_finite() { raw } else { 0.0 };
        let d_phi_mix = TAU * 1800.0 / f64::from(AUDIO_SR_HZ);

        self.dc_est = self.dc_est * 0.995 + raw * 0.005;
        let x = raw - self.dc_est;
        let next_pwr =
            (f64::from(self.sig_power_avg) * 0.999 + (f64::from(x) * f64::from(x)) * 0.001) as f32;
        if next_pwr.is_finite() {
            self.sig_power_avg = next_pwr;
        }

        let (s, c) = (self.mix_phase as f32).sin_cos();
        self.mix_phase += d_phi_mix;
        if self.mix_phase > TAU {
            self.mix_phase -= TAU;
        }

        self.lpf_i[self.lpf_pos] = x * c;
        self.lpf_q[self.lpf_pos] = -x * s;

        let mut zi = 0.0f32;
        let mut zq = 0.0f32;
        for (k, &tap) in LPF.iter().enumerate() {
            let idx = (self.lpf_pos + 11 - k) % 11;
            zi += self.lpf_i[idx] * tap;
            zq += self.lpf_q[idx] * tap;
        }
        self.lpf_pos = (self.lpf_pos + 1) % 11;

        let dphi = f64::from(zq).mul_add(
            f64::from(self.prev_i),
            -f64::from(zi) * f64::from(self.prev_q),
        );
        self.prev_i = zi;
        self.prev_q = zq;

        self.ring_dphi[self.ring_pos] = if dphi.is_finite() { dphi } else { 0.0 };
        self.ring_pos = (self.ring_pos + 1) % SPS;

        let sum_dphi: f64 = self.ring_dphi.iter().sum();
        let level = sum_dphi >= 0.0;
        if level == self.prev_level {
            self.pll_phase += 1.0;
            if self.pll_phase >= SPS as f64 {
                self.pll_phase -= SPS as f64;
                let bit = u8::from(level);
                // On the air the tone says how a bit relates to the one before it:
                // 2400 Hz = same, 1200 Hz = changed.
                self.diff_bit ^= !level;
                let diff_bit = u8::from(self.diff_bit);
                let pwr = self.sig_power_avg;
                for frame in [
                    self.rx_direct.push_bit(bit, pwr),
                    self.rx_inverted.push_bit(bit ^ 1, pwr),
                    self.rx_diff.push_bit(diff_bit, pwr),
                    self.rx_diff_inv.push_bit(diff_bit ^ 1, pwr),
                ]
                .into_iter()
                .flatten()
                {
                    self.frame_count += 1;
                    out.push(frame);
                }
            }
        } else {
            self.prev_level = level;
            self.pll_phase = (SPS as f64) * 0.5;
        }
    }
}

impl StreamingDecoder for AcarsDecoder {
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
            .map(|f| DecodedEvent {
                decoder_id: self.spec.id.to_string(),
                timestamp_utc: format!("{ts:.3}s"),
                freq_hz: self.spec.default_freq_r1_hz,
                snr_db_x10: Some((f.snr_db * 10.0).round() as i32),
                payload: serde_json::json!({
                    "mode": f.mode,
                    "reg": f.reg,
                    "ack": f.ack,
                    "label": f.label,
                    "block_id": f.block_id,
                    "flight": f.flight,
                    "text": f.text,
                }),
            })
            .collect()
    }

    fn reset(&mut self) {
        self.mix_phase = 0.0;
        self.dc_est = 0.0;
        self.sig_power_avg = 0.01;
        self.lpf_i = [0.0; 11];
        self.lpf_q = [0.0; 11];
        self.lpf_pos = 0;
        self.prev_i = 0.0;
        self.prev_q = 0.0;
        self.ring_dphi = [0.0; SPS];
        self.ring_pos = 0;
        self.prev_level = false;
        self.diff_bit = false;
        self.pll_phase = 0.0;
        self.rx_direct.reset();
        self.rx_inverted.reset();
        self.rx_diff.reset();
        self.rx_diff_inv.reset();
        self.frame_count = 0;
        self.elapsed_sec = 0.0;
        self.resample_phase = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame as received: the fields after `SOH`, with parity and block check.
    fn frame(body: &str) -> AcarsFrame {
        let mut bytes: Vec<u8> = body.bytes().map(make_odd_parity).collect();
        let crc = crc16_arinc618(&bytes);
        bytes.extend_from_slice(&crc.to_le_bytes());
        verify_and_parse(&bytes, 0.1).expect("frame")
    }

    #[test]
    fn flight_is_read_from_downlinks_only() {
        // Mode, registration, ack, label, block id, STX, sequence number, flight, text, ETX.
        let down = frame("2.PH-BXR\x155V4\x02S53AKL1681\x03");
        assert_eq!(
            (down.reg.as_str(), down.flight.as_str()),
            ("PH-BXR", "KL1681")
        );
        let down = frame("2.F-GTAE\x15H13\x02D65CAF7728#DFB\x03");
        assert_eq!(down.flight, "AF7728");

        // Uplink (letter block id), even with text of the same shape.
        assert_eq!(frame("2.LN-DYY5H1A\x02S53AKL1681\x03").flight, "");
        // No text, and text too short to hold both fields.
        assert_eq!(frame("2.LN-DYY\x15_d4\x03").flight, "");
        assert_eq!(frame("2.LN-DYY\x15Q04\x02S46ADY\x03").flight, "");
    }
}
