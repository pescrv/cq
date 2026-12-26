//! Clean-room POCSAG (ITU-R M.584) streaming pager decoder for 512, 1200, and 2400 bps.
//!
//! Features:
//! - Concurrent baud-rate tracking (512 / 1200 / 2400 bps) or single pinned baud rate.
//! - Sync codeword detection (`0x7CD2_15D8`, Hamming distance `<= 4`) in both normal and
//!   inverted FSK polarity.
//! - Real BCH(31, 21) generator (`0x769`) syndrome check with 1-bit and 2-bit error correction
//!   plus even overall parity validation.
//! - Address/function extraction, numeric (func 0) and 7-bit ASCII alphanumeric (func 3) decoding.

use crate::{DecodedEvent, DecoderSpec, StreamingDecoder};

/// ITU-R M.584 frame sync codeword.
pub const SYNC_CODEWORD: u32 = 0x7CD2_15D8;
/// ITU-R M.584 idle codeword.
pub const IDLE_CODEWORD: u32 = 0x7A89_C197;
/// BCH(31, 21) generator polynomial (`x^10 + x^9 + x^8 + x^6 + x^5 + x^3 + 1`).
pub const BCH_GEN_POLY: u32 = 0x769;
const BATCH_CODEWORDS: usize = 16;
const MAX_SYNC_DIST: u32 = 4;
/// Codewords of a batch that must be valid with at most one corrected bit before any of it is
/// believed. Noise passes the sync test every few seconds and about a quarter of random words
/// survive 2-bit correction, but hardly ever with fewer (1.6 %).
const MIN_CLEAN_CODEWORDS: usize = BATCH_CODEWORDS / 2;

const NUMERIC_CHARSET: [char; 16] = [
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '*', 'U', ' ', '-', ']', '[',
];

/// Computes the 10-bit BCH(31, 21) parity remainder over the 21 info bits in `cw >> 11`.
pub fn bch_syndrome(cw: u32) -> u32 {
    let mut rem = (cw >> 1) & 0x7FFF_FFFF;
    for bit in (10..31).rev() {
        if (rem & (1u32 << bit)) != 0 {
            rem ^= BCH_GEN_POLY << (bit - 10);
        }
    }
    rem & 0x3FF
}

/// Encodes a 21-bit payload (shifted into bits `31..11` or passed in low 21 bits) into a full
/// 32-bit POCSAG codeword with BCH(31, 21) check bits and even parity LSB.
pub fn encode_codeword(data21: u32) -> u32 {
    let upper = (data21 & 0x001F_FFFF) << 11;
    let check = bch_syndrome(upper);
    let mut cw = upper | (check << 1);
    if (cw.count_ones() & 1) != 0 {
        cw |= 1;
    }
    cw
}

/// Validates and corrects up to 2 bit errors in a POCSAG 32-bit codeword using BCH(31, 21)
/// and the overall even parity bit.
pub fn correct_codeword(cw: u32) -> Option<u32> {
    let syn = bch_syndrome(cw);
    let parity_ok = (cw.count_ones() & 1) == 0;
    if syn == 0 && parity_ok {
        return Some(cw);
    }

    // Try 1-bit correction across all 32 bits (including overall parity LSB).
    for bit in 0..32 {
        let cand = cw ^ (1u32 << bit);
        if bch_syndrome(cand) == 0 && (cand.count_ones() & 1) == 0 {
            return Some(cand);
        }
    }

    // Try 2-bit correction across bits 1..32 (information + BCH check bits) when even parity holds.
    if parity_ok {
        for i in 1..32 {
            let ci = cw ^ (1u32 << i);
            let si = bch_syndrome(ci);
            for j in (i + 1)..32 {
                let cand = ci ^ (1u32 << j);
                if (si ^ bch_syndrome(1u32 << j)) == 0 && (cand.count_ones() & 1) == 0 {
                    return Some(cand);
                }
            }
        }
    }

    None
}

/// POCSAG message function type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PocsagMsgType {
    Numeric,
    Alphanumeric,
}

impl PocsagMsgType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Numeric => "numeric",
            Self::Alphanumeric => "alpha",
        }
    }
}

/// Decoded POCSAG pager message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PocsagMessage {
    pub baud: u32,
    pub address: u32,
    pub function: u8,
    pub msg_type: PocsagMsgType,
    pub text: String,
    pub corrected_errors: u32,
}

#[derive(Debug, Clone)]
struct PolarityDecoder {
    baud: u32,
    sync_sr: u32,
    synced: bool,
    batch_offset: usize,
    batch: [u32; BATCH_CODEWORDS],
    addr: u32,
    /// An address codeword was received: message codewords belong to someone.
    has_addr: bool,
    func: u8,
    msg_type: PocsagMsgType,
    msg: String,
    curr_char: u8,
    curr_offset: u8,
    corrected_errors: u32,
}

impl PolarityDecoder {
    fn new(baud: u32) -> Self {
        Self {
            baud,
            sync_sr: 0,
            synced: false,
            batch_offset: 0,
            batch: [0; BATCH_CODEWORDS],
            addr: 0,
            has_addr: false,
            func: 0,
            msg_type: PocsagMsgType::Alphanumeric,
            msg: String::new(),
            curr_char: 0,
            curr_offset: 0,
            corrected_errors: 0,
        }
    }

    fn reset(&mut self) {
        self.sync_sr = 0;
        self.synced = false;
        self.batch_offset = 0;
        self.batch = [0; BATCH_CODEWORDS];
        self.addr = 0;
        self.has_addr = false;
        self.func = 0;
        self.msg_type = PocsagMsgType::Alphanumeric;
        self.msg.clear();
        self.curr_char = 0;
        self.curr_offset = 0;
        self.corrected_errors = 0;
    }

    fn push_bit(&mut self, bit: u8, out: &mut Vec<PocsagMessage>) {
        let s = u32::from(bit & 1);
        if !self.synced {
            self.sync_sr = (self.sync_sr << 1) | s;
            if (self.sync_sr ^ SYNC_CODEWORD).count_ones() <= MAX_SYNC_DIST {
                self.synced = true;
                self.batch_offset = 0;
                self.batch = [0; BATCH_CODEWORDS];
            }
            return;
        }

        self.batch[self.batch_offset >> 5] |= s << (31 - (self.batch_offset & 31));
        self.batch_offset += 1;
        if self.batch_offset >= BATCH_CODEWORDS * 32 {
            self.decode_batch(out);
            self.batch_offset = 0;
            self.synced = false;
            self.batch = [0; BATCH_CODEWORDS];
        }
    }

    fn flush_message(&mut self, out: &mut Vec<PocsagMessage>) {
        if !self.msg.is_empty() {
            let text = self.msg.trim_end_matches([' ', '\0']).to_string();
            if !text.is_empty() {
                out.push(PocsagMessage {
                    baud: self.baud,
                    address: self.addr,
                    function: self.func,
                    msg_type: self.msg_type,
                    text,
                    corrected_errors: self.corrected_errors,
                });
            }
            self.msg.clear();
            self.curr_char = 0;
            self.curr_offset = 0;
            self.corrected_errors = 0;
        }
    }

    fn decode_batch(&mut self, out: &mut Vec<PocsagMessage>) {
        let clean = self
            .batch
            .iter()
            .filter(|&&raw| correct_codeword(raw).is_some_and(|cw| (raw ^ cw).count_ones() <= 1))
            .count();
        if clean < MIN_CLEAN_CODEWORDS {
            self.flush_message(out);
            self.has_addr = false;
            return;
        }
        let mut corrupt_streak = 0u8;
        for slot in 0..BATCH_CODEWORDS {
            let raw_cw = self.batch[slot];
            let Some(cw) = correct_codeword(raw_cw) else {
                corrupt_streak += 1;
                if corrupt_streak >= 2 {
                    self.flush_message(out);
                }
                continue;
            };
            corrupt_streak = 0;
            let bit_errs = (raw_cw ^ cw).count_ones();

            if cw == IDLE_CODEWORD {
                self.flush_message(out);
                self.has_addr = false;
                continue;
            }

            let is_message = (cw & 0x8000_0000) != 0;
            if is_message {
                // Text with no address cannot be attributed; it is almost always another
                // baud rate being read as this one.
                if !self.has_addr {
                    continue;
                }
                self.corrected_errors += bit_errs;
                let data = (cw >> 11) & 0x000F_FFFF;
                match self.msg_type {
                    PocsagMsgType::Numeric => {
                        for shift in [16u32, 12, 8, 4, 0] {
                            let nibble = ((data >> shift) & 0x0F) as usize;
                            self.msg.push(NUMERIC_CHARSET[nibble]);
                        }
                    }
                    PocsagMsgType::Alphanumeric => {
                        for i in (0..20).rev() {
                            let b = ((data >> i) & 1) as u8;
                            self.curr_char |= b << self.curr_offset;
                            self.curr_offset += 1;
                            if self.curr_offset >= 7 {
                                if self.curr_char != 0 && self.curr_char != 0x04 {
                                    self.msg.push(self.curr_char as char);
                                }
                                self.curr_char = 0;
                                self.curr_offset = 0;
                            }
                        }
                    }
                }
            } else {
                self.flush_message(out);
                let func = ((cw >> 11) & 0x03) as u8;
                self.func = func;
                self.msg_type = if func == 0 {
                    PocsagMsgType::Numeric
                } else {
                    PocsagMsgType::Alphanumeric
                };
                self.has_addr = true;
                self.addr = (((cw >> 13) & 0x0003_FFFF) << 3) | ((slot as u32) >> 1);
                self.corrected_errors = bit_errs;
            }
        }
    }
}

#[derive(Debug, Clone)]
struct BaudTracker {
    baud: u32,
    pll_phase: f64,
    prev_level: bool,
    dc_mean: f32,
    normal: PolarityDecoder,
    inverted: PolarityDecoder,
}

impl BaudTracker {
    fn new(baud: u32) -> Self {
        Self {
            baud,
            pll_phase: 0.0,
            prev_level: false,
            dc_mean: 0.0,
            normal: PolarityDecoder::new(baud),
            inverted: PolarityDecoder::new(baud),
        }
    }

    fn reset(&mut self) {
        self.pll_phase = 0.0;
        self.prev_level = false;
        self.dc_mean = 0.0;
        self.normal.reset();
        self.inverted.reset();
    }

    fn push_sample(&mut self, sample: f32, sample_rate_hz: u32, out: &mut Vec<PocsagMessage>) {
        if self.baud == 0 {
            return;
        }
        let sps = f64::from(sample_rate_hz) / f64::from(self.baud);
        if sps < 1.0 {
            return;
        }
        let sample = if sample.is_finite() { sample } else { 0.0 };
        self.dc_mean = self.dc_mean * 0.998 + sample * 0.002;
        let level = (sample - self.dc_mean) >= 0.0;
        if level != self.prev_level {
            self.prev_level = level;
            let err = sps * 0.5 - self.pll_phase;
            self.pll_phase += err * 0.35;
        }
        self.pll_phase += 1.0;
        if self.pll_phase >= sps {
            self.pll_phase -= sps;
            let bit = u8::from(level);
            self.normal.push_bit(bit, out);
            self.inverted.push_bit(bit ^ 1, out);
        }
    }

    fn flush(&mut self, out: &mut Vec<PocsagMessage>) {
        self.normal.flush_message(out);
        self.inverted.flush_message(out);
    }
}

/// Streaming POCSAG pager decoder supporting 512, 1200, and 2400 bps.
pub struct PocsagDecoder {
    spec: DecoderSpec,
    trackers: Vec<BaudTracker>,
    message_count: u64,
    elapsed_sec: f64,
}

impl PocsagDecoder {
    /// Creates an auto-baud POCSAG decoder monitoring 512, 1200, and 2400 bps concurrently.
    pub fn new(spec: DecoderSpec) -> Self {
        Self {
            spec,
            trackers: vec![
                BaudTracker::new(512),
                BaudTracker::new(1200),
                BaudTracker::new(2400),
            ],
            message_count: 0,
            elapsed_sec: 0.0,
        }
    }

    /// Creates a POCSAG decoder locked to a single baud rate (`512`, `1200`, or `2400`).
    pub fn with_baud(spec: DecoderSpec, baud: u32) -> Self {
        Self {
            spec,
            trackers: vec![BaudTracker::new(baud)],
            message_count: 0,
            elapsed_sec: 0.0,
        }
    }

    pub fn total_messages(&self) -> u64 {
        self.message_count
    }

    /// Processes FM discriminator samples at `sample_rate_hz` and returns decoded messages.
    pub fn process_discriminator(
        &mut self,
        samples: &[f32],
        sample_rate_hz: u32,
    ) -> Vec<PocsagMessage> {
        if samples.is_empty() || sample_rate_hz == 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        for &x in samples {
            for tracker in &mut self.trackers {
                tracker.push_sample(x, sample_rate_hz, &mut out);
            }
        }
        self.message_count += out.len() as u64;
        out
    }

    /// Flushes any in-progress messages at the end of a capture.
    pub fn flush(&mut self) -> Vec<PocsagMessage> {
        let mut out = Vec::new();
        for tracker in &mut self.trackers {
            tracker.flush(&mut out);
        }
        self.message_count += out.len() as u64;
        out
    }
}

impl PocsagDecoder {
    fn event(&self, m: &PocsagMessage, ts: f64) -> DecodedEvent {
        DecodedEvent {
            decoder_id: self.spec.id.to_string(),
            timestamp_utc: format!("{ts:.3}s"),
            freq_hz: self.spec.default_freq_r1_hz,
            snr_db_x10: None,
            payload: serde_json::json!({
                "baud": m.baud,
                "address": m.address,
                "function": m.function,
                "msg_type": m.msg_type.as_str(),
                "text": m.text,
                "corrected_errors": m.corrected_errors,
            }),
        }
    }
}

impl StreamingDecoder for PocsagDecoder {
    fn spec(&self) -> &DecoderSpec {
        &self.spec
    }

    fn push_audio_or_iq(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<DecodedEvent> {
        let ts = self.elapsed_sec;
        if sample_rate_hz > 0 {
            self.elapsed_sec += samples.len() as f64 / f64::from(sample_rate_hz);
        }
        self.process_discriminator(samples, sample_rate_hz)
            .into_iter()
            .map(|m| self.event(&m, ts))
            .collect()
    }

    fn flush_events(&mut self) -> Vec<DecodedEvent> {
        let ts = self.elapsed_sec;
        self.flush()
            .into_iter()
            .map(|m| self.event(&m, ts))
            .collect()
    }

    fn reset(&mut self) {
        for t in &mut self.trackers {
            t.reset();
        }
        self.message_count = 0;
        self.elapsed_sec = 0.0;
    }
}

#[cfg(test)]
mod noise_tests {
    use super::*;
    use crate::DecoderRegistry;

    #[test]
    fn five_minutes_of_random_slicer_input_give_no_pages() {
        let spec = DecoderRegistry.get("pocsag").expect("pocsag").clone();
        let mut decoder = PocsagDecoder::new(spec);
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut messages = 0;
        for _ in 0..300 {
            // One second at 24 kHz, white noise straight into the slicer.
            let noise: Vec<f32> = (0..24_000)
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    (state >> 40) as f32 / (1u32 << 23) as f32 - 1.0
                })
                .collect();
            messages += decoder.process_discriminator(&noise, 24_000).len();
        }
        messages += decoder.flush().len();
        assert_eq!(messages, 0);
    }
}
