//! Clean-room multi-channel CW Skimmer streaming decoder.
//!
//! Uses a 256-point Hann-windowed FFT at 12 kHz (hop 64 = 5.33 ms, 46.875 Hz/bin) with median
//! noise-floor tracking, up to 8 concurrent tone trackers, adaptive dot/dash duration clustering,
//! ITU Morse table lookup, callsign extraction, and burst false-positive suppression.

use std::f64::consts::TAU;

use crate::fft::{FftPlan, C32};
use crate::{DecodedEvent, DecoderSpec, StreamingDecoder};

pub const AUDIO_SR_HZ: u32 = 12_000;
const FFT_SIZE: usize = 256;
const HOP: usize = 64;
const MIN_BIN: usize = 6; // ~281 Hz
const MAX_BIN: usize = 60; // ~2812 Hz
const MAX_CHANNELS: usize = 8;

/// Decodes a single ITU Morse symbol string (dots `.` and dashes `-`).
pub fn lookup_morse(pattern: &str) -> Option<char> {
    match pattern {
        ".-" => Some('A'),
        "-..." => Some('B'),
        "-.-." => Some('C'),
        "-.." => Some('D'),
        "." => Some('E'),
        "..-." => Some('F'),
        "--." => Some('G'),
        "...." => Some('H'),
        ".." => Some('I'),
        ".---" => Some('J'),
        "-.-" => Some('K'),
        ".-.." => Some('L'),
        "--" => Some('M'),
        "-." => Some('N'),
        "---" => Some('O'),
        ".--." => Some('P'),
        "--.-" => Some('Q'),
        ".-." => Some('R'),
        "..." => Some('S'),
        "-" => Some('T'),
        "..-" => Some('U'),
        "...-" => Some('V'),
        ".--" => Some('W'),
        "-..-" => Some('X'),
        "-.--" => Some('Y'),
        "--.." => Some('Z'),
        "-----" => Some('0'),
        ".----" => Some('1'),
        "..---" => Some('2'),
        "...--" => Some('3'),
        "....-" => Some('4'),
        "....." => Some('5'),
        "-...." => Some('6'),
        "--..." => Some('7'),
        "---.." => Some('8'),
        "----." => Some('9'),
        "-..-." => Some('/'),
        "..--.." => Some('?'),
        "-...-" => Some('='),
        ".-.-." => Some('+'),
        "-....-" => Some('-'),
        _ => None,
    }
}

/// Extracts the first plausible amateur callsign token from decoded CW text.
pub fn extract_callsign(text: &str) -> Option<String> {
    for tok in text.split(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '/')) {
        if !(3..=8).contains(&tok.len()) {
            continue;
        }
        if matches!(tok, "599" | "5NN" | "TEST" | "CQ") {
            continue;
        }
        let has_alpha = tok.bytes().any(|b| b.is_ascii_uppercase());
        let has_digit = tok.bytes().any(|b| b.is_ascii_digit());
        if has_alpha && has_digit {
            return Some(tok.to_string());
        }
    }
    None
}

/// Emitted CW decode segment.
#[derive(Debug, Clone, PartialEq)]
pub struct CwDecode {
    pub audio_hz: f32,
    pub wpm: i32,
    pub snr_db: f32,
    pub callsign: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone)]
struct ChannelTracker {
    active: bool,
    bin: usize,
    peak_mag: f32,
    env_floor: f32,
    snr_db: f32,
    key_down: bool,
    state_frames: usize,
    dot_ms: f64,
    recent_on_ms: Vec<i32>,
    morse_buf: String,
    decoded_text: String,
    last_activity_frame: u64,
}

impl Default for ChannelTracker {
    fn default() -> Self {
        Self {
            active: false,
            bin: 0,
            peak_mag: 0.0,
            env_floor: 1e-4,
            snr_db: 12.0,
            key_down: false,
            state_frames: 0,
            dot_ms: 60.0,
            recent_on_ms: Vec::new(),
            morse_buf: String::new(),
            decoded_text: String::new(),
            last_activity_frame: 0,
        }
    }
}

impl ChannelTracker {
    fn update_dot_estimate(&mut self) {
        if self.recent_on_ms.len() < 4 {
            return;
        }
        let mut sorted = self.recent_on_ms.clone();
        sorted.sort_unstable();
        let take_n = (sorted.len() / 4).max(1);
        let sum: f64 = sorted[..take_n].iter().map(|&v| f64::from(v)).sum();
        let cand = (sum / take_n as f64).clamp(24.0, 150.0);
        self.dot_ms = self.dot_ms * 0.6 + cand * 0.4;
    }

    fn commit_symbol(&mut self) {
        if self.key_down && self.state_frames >= 2 {
            let dur_ms = (self.state_frames * HOP) as f64 / f64::from(AUDIO_SR_HZ) * 1000.0;
            self.morse_buf.push(if dur_ms >= self.dot_ms * 1.95 {
                '-'
            } else {
                '.'
            });
            self.key_down = false;
            self.state_frames = 0;
        }
    }

    fn commit_char(&mut self) {
        if self.morse_buf.is_empty() {
            return;
        }
        if let Some(ch) = lookup_morse(&self.morse_buf) {
            self.decoded_text.push(ch);
        }
        self.morse_buf.clear();
    }

    fn take_decode(&mut self) -> Option<CwDecode> {
        let trimmed = self.decoded_text.trim().to_string();
        self.decoded_text.clear();
        if trimmed.len() < 2 {
            return None;
        }

        let wpm = (1200.0 / self.dot_ms.max(20.0)).round().clamp(8.0, 50.0) as i32;
        let callsign = extract_callsign(&trimmed);

        if callsign.is_none() {
            let non_space = trimmed.bytes().filter(|&b| b != b' ').count();
            let tokens: Vec<&str> = trimmed.split_whitespace().collect();
            let single_char_tokens = tokens.iter().filter(|t| t.len() == 1).count();
            if non_space < 3 || self.recent_on_ms.len() < 4 {
                return None;
            }
            if !tokens.is_empty() && single_char_tokens == tokens.len() && non_space <= 4 {
                return None;
            }
            if wpm >= 42 && non_space < 5 {
                return None;
            }
            let only_pulse_noise = trimmed
                .bytes()
                .all(|b| matches!(b, b' ' | b'E' | b'I' | b'T'));
            if only_pulse_noise && non_space < 6 {
                return None;
            }
        }

        Some(CwDecode {
            audio_hz: (self.bin as f32 * (AUDIO_SR_HZ as f32 / FFT_SIZE as f32)).round(),
            wpm,
            snr_db: self.snr_db.clamp(3.0, 45.0).round(),
            callsign,
            text: trimmed,
        })
    }
}

/// Multi-channel streaming CW Skimmer decoder.
pub struct CwDecoder {
    spec: DecoderSpec,
    ring: [f32; FFT_SIZE],
    ring_write: usize,
    hop_accum: usize,
    frame_counter: u64,
    noise_floor_smooth: f32,
    hann_win: [f32; FFT_SIZE],
    fft_plan: FftPlan,
    fft_buf: Vec<C32>,
    channels: Vec<ChannelTracker>,
    decode_count: u64,
    elapsed_sec: f64,
    resample_phase: f64,
}

impl CwDecoder {
    pub fn new(spec: DecoderSpec) -> Self {
        let mut hann_win = [0.0f32; FFT_SIZE];
        for (i, slot) in hann_win.iter_mut().enumerate() {
            *slot = (0.5 * (1.0 - (TAU * i as f64 / (FFT_SIZE - 1) as f64).cos())) as f32;
        }
        Self {
            spec,
            ring: [0.0; FFT_SIZE],
            ring_write: 0,
            hop_accum: 0,
            frame_counter: 0,
            noise_floor_smooth: 1e-3,
            hann_win,
            fft_plan: FftPlan::new(FFT_SIZE),
            fft_buf: vec![C32::default(); FFT_SIZE],
            channels: vec![ChannelTracker::default(); MAX_CHANNELS],
            decode_count: 0,
            elapsed_sec: 0.0,
            resample_phase: 0.0,
        }
    }

    pub fn total_decodes(&self) -> u64 {
        self.decode_count
    }

    /// Processes real audio samples at `sample_rate_hz` and returns completed CW segments.
    pub fn process_audio(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<CwDecode> {
        if samples.is_empty() || sample_rate_hz == 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        if sample_rate_hz == AUDIO_SR_HZ {
            for &x in samples {
                self.push_sample_12k(x, &mut out);
            }
        } else {
            let step = f64::from(sample_rate_hz) / f64::from(AUDIO_SR_HZ);
            let len = samples.len();
            while self.resample_phase < len.saturating_sub(1) as f64 {
                let i0 = self.resample_phase as usize;
                let frac = self.resample_phase - i0 as f64;
                let s = (1.0 - frac) * f64::from(samples[i0]) + frac * f64::from(samples[i0 + 1]);
                self.push_sample_12k(if s.is_finite() { s as f32 } else { 0.0 }, &mut out);
                self.resample_phase += step;
            }
            self.resample_phase -= len as f64;
            if self.resample_phase < 0.0 {
                self.resample_phase = 0.0;
            }
        }
        out
    }

    /// Flushes any pending characters/words buffered across active channel trackers.
    pub fn flush(&mut self) -> Vec<CwDecode> {
        let mut out = Vec::new();
        for ch in &mut self.channels {
            if !ch.active {
                continue;
            }
            ch.commit_symbol();
            ch.commit_char();
            if let Some(dec) = ch.take_decode() {
                self.decode_count += 1;
                out.push(dec);
            }
        }
        out
    }

    fn push_sample_12k(&mut self, sample: f32, out: &mut Vec<CwDecode>) {
        let sample = if sample.is_finite() { sample } else { 0.0 };
        self.ring[self.ring_write] = sample;
        self.ring_write = (self.ring_write + 1) % FFT_SIZE;
        self.hop_accum += 1;
        if self.hop_accum >= HOP {
            self.hop_accum = 0;
            self.process_frame(out);
        }
    }

    fn process_frame(&mut self, out: &mut Vec<CwDecode>) {
        self.frame_counter += 1;
        for i in 0..FFT_SIZE {
            let idx = (self.ring_write + i) % FFT_SIZE;
            self.fft_buf[i] = C32::new(self.ring[idx] * self.hann_win[i], 0.0);
        }
        self.fft_plan.fft_in_place(&mut self.fft_buf);

        let mut mag = [0.0f32; MAX_BIN + 2];
        let mut sorted = [0.0f32; MAX_BIN - MIN_BIN + 1];
        for b in MIN_BIN..=MAX_BIN {
            let m = self.fft_buf[b].mag();
            let m = if m.is_finite() { m } else { 0.0 };
            mag[b] = m;
            sorted[b - MIN_BIN] = m;
        }
        let mid = sorted.len() / 2;
        sorted.select_nth_unstable_by(mid, f32::total_cmp);
        let med_floor = sorted[mid].max(1e-5);
        if !med_floor.is_finite() {
            return;
        }
        let next_floor = self.noise_floor_smooth * 0.92 + med_floor * 0.08;
        if next_floor.is_finite() {
            self.noise_floor_smooth = next_floor;
        }

        self.assign_peaks(&mag);

        let frame_ms = (HOP as f64 / f64::from(AUDIO_SR_HZ)) * 1000.0;
        let floor = self.noise_floor_smooth;
        let frame_counter = self.frame_counter;
        for ch in &mut self.channels {
            if let Some(dec) = update_channel_tracker(ch, &mag, floor, frame_counter, frame_ms) {
                self.decode_count += 1;
                out.push(dec);
            }
        }
    }

    fn assign_peaks(&mut self, mag: &[f32; MAX_BIN + 2]) {
        for b in (MIN_BIN + 1)..MAX_BIN {
            if mag[b] > self.noise_floor_smooth * 6.0
                && mag[b] >= mag[b - 1]
                && mag[b] >= mag[b + 1]
            {
                let mut covered = false;
                for ch in &mut self.channels {
                    if ch.active && ch.bin.abs_diff(b) <= 2 {
                        covered = true;
                        if mag[b] > mag[ch.bin] {
                            ch.bin = b;
                        }
                        break;
                    }
                }
                if !covered {
                    if let Some(slot) = self.channels.iter_mut().find(|c| !c.active) {
                        *slot = ChannelTracker {
                            active: true,
                            bin: b,
                            env_floor: self.noise_floor_smooth,
                            last_activity_frame: self.frame_counter,
                            ..ChannelTracker::default()
                        };
                    }
                }
            }
        }
    }
}

fn update_channel_tracker(
    ch: &mut ChannelTracker,
    mag: &[f32; MAX_BIN + 2],
    noise_floor: f32,
    frame_counter: u64,
    frame_ms: f64,
) -> Option<CwDecode> {
    if !ch.active {
        return None;
    }
    let b = ch.bin;
    let sig = mag[b - 1].max(mag[b]).max(mag[b + 1]);
    ch.peak_mag = sig.max(ch.peak_mag * 0.996);
    if sig < noise_floor * 1.8 {
        ch.env_floor = ch.env_floor * 0.95 + sig * 0.05;
    }
    let thresh = (noise_floor * 3.0).max(0.35 * ch.peak_mag + 0.65 * noise_floor);
    let now_on = sig > thresh;

    if now_on {
        ch.last_activity_frame = frame_counter;
        let ratio = (sig / noise_floor.max(1e-6)).max(1.0);
        let inst_snr = 20.0 * ratio.log10();
        ch.snr_db = ch.snr_db * 0.85 + inst_snr * 0.15;
    }

    let mut emitted = None;
    if now_on == ch.key_down {
        ch.state_frames += 1;
        let cur_dur_ms = ch.state_frames as f64 * frame_ms;
        if !ch.key_down && ch.state_frames >= 3 {
            if !ch.morse_buf.is_empty() && cur_dur_ms >= ch.dot_ms * 2.1 {
                ch.commit_char();
            }
            if !ch.decoded_text.is_empty()
                && !ch.decoded_text.ends_with(' ')
                && cur_dur_ms >= ch.dot_ms * 5.2
            {
                ch.decoded_text.push(' ');
            }
            if !ch.decoded_text.is_empty() && cur_dur_ms >= 950.0 {
                emitted = ch.take_decode();
            }
        }
    } else {
        let dur_ms = ch.state_frames as f64 * frame_ms;
        if ch.key_down {
            if dur_ms >= 16.0 {
                ch.recent_on_ms.push(dur_ms.round() as i32);
                if ch.recent_on_ms.len() > 32 {
                    ch.recent_on_ms.remove(0);
                }
                ch.update_dot_estimate();
                ch.morse_buf
                    .push(if dur_ms >= ch.dot_ms * 1.95 { '-' } else { '.' });
            }
        } else {
            if !ch.morse_buf.is_empty() && dur_ms >= ch.dot_ms * 2.1 {
                ch.commit_char();
            }
            if !ch.decoded_text.is_empty()
                && !ch.decoded_text.ends_with(' ')
                && dur_ms >= ch.dot_ms * 5.2
            {
                ch.decoded_text.push(' ');
            }
        }
        ch.key_down = now_on;
        ch.state_frames = 1;
    }

    if frame_counter.saturating_sub(ch.last_activity_frame) > 380 {
        if emitted.is_none() {
            emitted = ch.take_decode();
        }
        ch.active = false;
    }
    emitted
}

impl CwDecoder {
    fn event(&self, d: &CwDecode, ts: f64) -> DecodedEvent {
        DecodedEvent {
            decoder_id: self.spec.id.to_string(),
            timestamp_utc: format!("{ts:.3}s"),
            freq_hz: self.spec.default_freq_r1_hz,
            snr_db_x10: Some((d.snr_db * 10.0).round() as i32),
            payload: serde_json::json!({
                "audio_hz": d.audio_hz,
                "wpm": d.wpm,
                "callsign": d.callsign,
                "text": d.text,
            }),
        }
    }
}

impl StreamingDecoder for CwDecoder {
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
            .map(|d| self.event(&d, ts))
            .collect()
    }

    fn flush_events(&mut self) -> Vec<DecodedEvent> {
        let ts = self.elapsed_sec;
        self.flush()
            .into_iter()
            .map(|d| self.event(&d, ts))
            .collect()
    }

    fn reset(&mut self) {
        self.ring = [0.0; FFT_SIZE];
        self.ring_write = 0;
        self.hop_accum = 0;
        self.frame_counter = 0;
        self.noise_floor_smooth = 1e-3;
        self.channels.fill(ChannelTracker::default());
        self.decode_count = 0;
        self.elapsed_sec = 0.0;
        self.resample_phase = 0.0;
    }
}
