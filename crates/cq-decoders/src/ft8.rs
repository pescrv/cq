//! Clean-room FT8 UTC-windowed decoder (8-GFSK, 6.25 Hz tone spacing, 15 s slots).
//!
//! Pipeline:
//! - Resamples audio to 12 kHz if needed.
//! - Computes 3840-pt Hann-windowed spectrogram (2x freq oversampling = 3.125 Hz/bin, 40 ms hop).
//! - Correlates 3x7 Costas arrays (`[3, 1, 4, 0, 6, 5, 2]`) with non-max suppression.
//! - Extracts Gray-mapped LLRs, runs LDPC(174, 91) belief propagation (45 iters) + CRC-14 check.
//! - Applies 3-pass successive interference cancellation (SIC) to resolve co-channel collisions.

use std::collections::BTreeSet;
use std::f64::consts::TAU;

use crate::fft::{FftPlan, C32};
use crate::ft8_common::{
    bp_decode, normalize_llrs, resample_linear, unpack_std_message, verify_and_extract_a77, LDPC_K,
    LDPC_K_BYTES, LDPC_N,
};
use crate::{DecodedEvent, DecoderSpec, UtcWindowedDecoder};

pub const AUDIO_SR_HZ: u32 = 12_000;
pub const WIN_SAMPLES: usize = 1920; // 160 ms symbol @ 12 kHz
pub const FFT_SIZE: usize = 3840; // 3.125 Hz/bin (tones every 2 bins)
pub const HOP: usize = 480; // 40 ms quarter-symbol hop
pub const SLOT_SAMPLES: usize = 180_000; // 15 s @ 12 kHz
const MIN_BIN: usize = 64; // 200 Hz
const MAX_BIN: usize = 960; // 3000 Hz

pub const COSTAS_PATTERN: [u8; 7] = [3, 1, 4, 0, 6, 5, 2];
pub const GRAY_MAP: [u8; 8] = [0, 1, 3, 2, 5, 6, 4, 7];

/// Decoded FT8 message metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct Ft8Decode {
    pub snr_db: f32,
    pub dt_sec: f32,
    pub audio_hz: f32,
    pub callsign: String,
    pub grid: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy)]
struct Candidate {
    f_bin: usize,
    t_blk: usize,
    score: f32,
}

/// UTC-windowed FT8 decoder.
pub struct Ft8Decoder {
    spec: DecoderSpec,
    fft_plan: FftPlan,
    hann_win: Vec<f32>,
    fft_buf: Vec<C32>,
}

impl Ft8Decoder {
    pub fn new(spec: DecoderSpec) -> Self {
        let hann_win: Vec<f32> = (0..WIN_SAMPLES)
            .map(|i| (0.5 * (1.0 - (TAU * i as f64 / (WIN_SAMPLES - 1) as f64).cos())) as f32)
            .collect();
        Self {
            spec,
            fft_plan: FftPlan::new(FFT_SIZE),
            hann_win,
            fft_buf: vec![C32::default(); FFT_SIZE],
        }
    }

    /// Decodes a single 15 s FT8 audio slot at `sample_rate_hz`.
    pub fn decode_slot(&mut self, audio: &[f32], sample_rate_hz: u32) -> Vec<Ft8Decode> {
        if sample_rate_hz < 6_000 || audio.is_empty() {
            return Vec::new();
        }
        let mut work_audio = resample_linear(audio, sample_rate_hz, AUDIO_SR_HZ);
        if work_audio.len() < WIN_SAMPLES {
            return Vec::new();
        }
        for s in &mut work_audio {
            if !s.is_finite() {
                *s = 0.0;
            }
        }
        let num_blocks = (work_audio.len() - WIN_SAMPLES) / HOP + 1;
        if num_blocks < 316 {
            return Vec::new();
        }

        let bin_span = MAX_BIN - MIN_BIN;
        let mut wf_db = vec![0.0f32; num_blocks * bin_span];
        let mut dedup = BTreeSet::new();
        let mut results = Vec::new();

        for pass in 0..3 {
            self.compute_spectrogram(&work_audio, num_blocks, bin_span, &mut wf_db);
            let min_score = if pass == 0 { 0.65 } else { 0.40 };
            let max_cands = if pass == 0 { 256 } else { 384 };
            let cands = find_ft8_candidates(&wf_db, num_blocks, bin_span, min_score, max_cands);

            let mut new_in_pass = 0usize;
            for c in cands {
                let Some((dec, plain)) = try_decode_ft8_candidate(&wf_db, num_blocks, bin_span, c)
                else {
                    continue;
                };
                if !dedup.insert(dec.message.clone()) {
                    continue;
                }
                results.push(dec);
                new_in_pass += 1;

                let tx_syms = reencode_ft8_symbols(&plain);
                subtract_decoded_signal(
                    &mut work_audio,
                    (MIN_BIN + c.f_bin) as f64 * 3.125,
                    (c.t_blk * HOP) as isize,
                    &tx_syms,
                );
            }

            if new_in_pass == 0 {
                break;
            }
        }

        results
    }

    fn compute_spectrogram(
        &mut self,
        audio: &[f32],
        num_blocks: usize,
        bin_span: usize,
        wf_db: &mut [f32],
    ) {
        for blk in 0..num_blocks {
            let start = blk * HOP;
            for i in 0..WIN_SAMPLES {
                self.fft_buf[i] = C32::new(audio[start + i] * self.hann_win[i], 0.0);
            }
            for slot in &mut self.fft_buf[WIN_SAMPLES..FFT_SIZE] {
                *slot = C32::default();
            }
            self.fft_plan.fft_in_place(&mut self.fft_buf);

            let row = &mut wf_db[blk * bin_span..(blk + 1) * bin_span];
            for (b, slot) in row.iter_mut().enumerate() {
                let c = self.fft_buf[MIN_BIN + b];
                let pwr = c.mag_sq();
                let db = if pwr.is_finite() {
                    10.0 * (pwr + 1e-12).log10()
                } else {
                    20.0 * c.mag().max(1e-6).log10()
                };
                *slot = if db.is_finite() { db } else { -120.0 };
            }
        }
    }
}

fn find_ft8_candidates(
    wf_db: &[f32],
    num_blocks: usize,
    bin_span: usize,
    min_score: f32,
    max_cands: usize,
) -> Vec<Candidate> {
    let max_t = num_blocks.saturating_sub(78 * 4 + 1);
    let mut raw_cands = Vec::new();
    for t in 0..=max_t {
        for f in 0..=(bin_span - 15) {
            let mut sync_sum = 0.0f32;
            let mut bg_sum = 0.0f32;
            for m in 0..3usize {
                let base_sym = m * 36;
                for (k, &expected) in COSTAS_PATTERN.iter().enumerate() {
                    let blk = t + (base_sym + k) * 4;
                    let row = &wf_db[blk * bin_span + f..];
                    let exp_u = usize::from(expected);
                    sync_sum += row[exp_u * 2];
                    for tone in 0..8usize {
                        if tone != exp_u {
                            bg_sum += row[tone * 2];
                        }
                    }
                }
            }
            let score = sync_sum / 21.0 - bg_sum / 147.0;
            if score > min_score {
                raw_cands.push(Candidate {
                    f_bin: f,
                    t_blk: t,
                    score,
                });
            }
        }
    }

    raw_cands.sort_unstable_by(|a, b| b.score.total_cmp(&a.score));

    let mut cands: Vec<Candidate> = Vec::with_capacity(max_cands);
    for rc in raw_cands {
        let suppressed = cands
            .iter()
            .any(|kept| rc.f_bin.abs_diff(kept.f_bin) <= 3 && rc.t_blk.abs_diff(kept.t_blk) <= 3);
        if !suppressed {
            cands.push(rc);
            if cands.len() >= max_cands {
                break;
            }
        }
    }
    cands
}

fn try_decode_ft8_candidate(
    wf_db: &[f32],
    num_blocks: usize,
    bin_span: usize,
    c: Candidate,
) -> Option<(Ft8Decode, [u8; LDPC_N])> {
    let mut log174 = [0.0f32; LDPC_N];
    for k in 0..58usize {
        let sym_idx = k + if k < 29 { 7 } else { 14 };
        let blk = c.t_blk + sym_idx * 4;
        if blk >= num_blocks {
            continue;
        }
        let row = &wf_db[blk * bin_span + c.f_bin..];
        let mut s2 = [0.0f32; 8];
        for (j, slot) in s2.iter_mut().enumerate() {
            *slot = row[usize::from(GRAY_MAP[j]) * 2];
        }
        let bit_base = k * 3;
        for b in 0..3usize {
            let mask = 1usize << (2 - b);
            let mut max_zero = f32::NEG_INFINITY;
            let mut max_one = f32::NEG_INFINITY;
            for (sym, &val) in s2.iter().enumerate() {
                if (sym & mask) != 0 {
                    max_one = max_one.max(val);
                } else {
                    max_zero = max_zero.max(val);
                }
            }
            log174[bit_base + b] = max_one - max_zero;
        }
    }

    normalize_llrs(&mut log174);
    let mut plain = [0u8; LDPC_N];
    if bp_decode(&log174, 45, &mut plain) != 0 {
        return None;
    }

    let mut a91 = [0u8; LDPC_K_BYTES];
    for (i, &bit) in plain[..LDPC_K].iter().enumerate() {
        if bit != 0 {
            a91[i >> 3] |= 0x80u8 >> (i & 7);
        }
    }
    let a77 = verify_and_extract_a77(&a91)?;
    let msg = unpack_std_message(&a77)?;

    Some((
        Ft8Decode {
            audio_hz: ((MIN_BIN + c.f_bin) as f32 * 3.125).round(),
            dt_sec: (((c.t_blk as f32) * 0.04 - 0.5) * 10.0).round() / 10.0,
            snr_db: (c.score - 6.0).clamp(-24.0, 30.0).round(),
            callsign: msg.de,
            grid: msg.grid,
            message: msg.full,
        },
        plain,
    ))
}

fn reencode_ft8_symbols(plain: &[u8; LDPC_N]) -> [u8; 79] {
    let mut tx_syms = [0u8; 79];
    let mut data_idx = 0usize;
    for (sym, slot) in tx_syms.iter_mut().enumerate() {
        *slot = if sym < 7 {
            COSTAS_PATTERN[sym]
        } else if (36..43).contains(&sym) {
            COSTAS_PATTERN[sym - 36]
        } else if sym >= 72 {
            COSTAS_PATTERN[sym - 72]
        } else {
            let v = (plain[data_idx * 3] << 2)
                | (plain[data_idx * 3 + 1] << 1)
                | plain[data_idx * 3 + 2];
            data_idx += 1;
            GRAY_MAP[usize::from(v)]
        };
    }
    tx_syms
}

fn subtract_decoded_signal(
    audio: &mut [f32],
    base_freq_hz: f64,
    start_sam: isize,
    syms: &[u8; 79],
) {
    const DF_GRID: [f64; 3] = [-1.5625, 0.0, 1.5625];
    const DT_GRID: [isize; 3] = [-160, 0, 160];

    let total_sam = audio.len() as isize;
    let mut best_energy = -1.0f64;
    let mut best_freq_off = 0.0f64;
    let mut best_sam_off = 0isize;
    let mut best_a = 0.0f64;
    let mut best_b = 0.0f64;

    for &df in &DF_GRID {
        for &dt in &DT_GRID {
            let s0 = start_sam + dt;
            let mut dot_i = 0.0f64;
            let mut dot_q = 0.0f64;
            let mut norm_sq = 0.0f64;
            let mut phase = 0.0f64;
            for (s, &tone) in syms.iter().enumerate() {
                let f_hz = base_freq_hz + df + f64::from(tone) * 6.25;
                let d_phi = TAU * f_hz / f64::from(AUDIO_SR_HZ);
                let sym_base = s0 + (s * WIN_SAMPLES) as isize;
                for i in 0..WIN_SAMPLES {
                    phase += d_phi;
                    if phase > TAU {
                        phase -= TAU;
                    }
                    let idx = sym_base + i as isize;
                    if idx < 0 || idx >= total_sam {
                        continue;
                    }
                    let (sn, c) = phase.sin_cos();
                    let x = f64::from(audio[idx as usize]);
                    dot_i += x * c;
                    dot_q += x * sn;
                    norm_sq += c * c + sn * sn;
                }
            }
            let half_norm = (norm_sq * 0.5).max(1.0);
            let energy = (dot_i * dot_i + dot_q * dot_q) / half_norm;
            if energy > best_energy {
                best_energy = energy;
                best_freq_off = df;
                best_sam_off = dt;
                best_a = dot_i / half_norm;
                best_b = dot_q / half_norm;
            }
        }
    }

    if !best_energy.is_finite() || best_energy <= 0.0 || !best_a.is_finite() || !best_b.is_finite()
    {
        return;
    }
    let s0 = start_sam + best_sam_off;
    let mut phase = 0.0f64;
    for (s, &tone) in syms.iter().enumerate() {
        let f_hz = base_freq_hz + best_freq_off + f64::from(tone) * 6.25;
        let d_phi = TAU * f_hz / f64::from(AUDIO_SR_HZ);
        let sym_base = s0 + (s * WIN_SAMPLES) as isize;
        for i in 0..WIN_SAMPLES {
            phase += d_phi;
            if phase > TAU {
                phase -= TAU;
            }
            let idx = sym_base + i as isize;
            if idx < 0 || idx >= total_sam {
                continue;
            }
            let (sn, c) = phase.sin_cos();
            audio[idx as usize] -= (best_a * c + best_b * sn) as f32;
        }
    }
}

impl UtcWindowedDecoder for Ft8Decoder {
    fn spec(&self) -> &DecoderSpec {
        &self.spec
    }

    fn decode_window(
        &mut self,
        samples: &[f32],
        sample_rate_hz: u32,
        slot_start_utc: &str,
    ) -> Vec<DecodedEvent> {
        self.decode_slot(samples, sample_rate_hz)
            .into_iter()
            .map(|d| DecodedEvent {
                decoder_id: self.spec.id.to_string(),
                timestamp_utc: slot_start_utc.to_string(),
                freq_hz: self.spec.default_freq_r1_hz,
                snr_db_x10: Some((d.snr_db * 10.0).round() as i32),
                payload: serde_json::json!({
                    "message": d.message,
                    "callsign": d.callsign,
                    "grid": d.grid,
                    "audio_hz": d.audio_hz,
                    "dt_sec": d.dt_sec,
                    "snr_db": d.snr_db,
                }),
            })
            .collect()
    }
}
