//! Clean-room FT4 UTC-windowed decoder (4-GFSK, 20.833 Hz tone spacing, 7.5 s slots).
//!
//! Frame layout: 103 active symbols (4 Costas A + 29 data + 4 Costas B + 29 data + 4 Costas C
//! + 29 data + 4 Costas D) plus optional leading/trailing ramp symbols (`105` total).
//!
//! Uses the shared LDPC(174, 91) + CRC-14 core and applies the standard 77-bit FT4 XOR
//! whitening vector prior to CRC-14 verification and message unpacking.

use std::collections::BTreeSet;
use std::f64::consts::TAU;

use crate::fft::{FftPlan, C32};
use crate::ft8_common::{
    bp_decode, normalize_llrs, resample_linear, unpack_std_message, verify_and_extract_a77, LDPC_K,
    LDPC_K_BYTES, LDPC_N,
};
use crate::{DecodedEvent, DecoderSpec, UtcWindowedDecoder};

pub const AUDIO_SR_HZ: u32 = 12_000;
pub const WIN_SAMPLES: usize = 576; // 48 ms symbol @ 12 kHz
pub const FFT_SIZE: usize = 1152; // 10.4167 Hz/bin (tones every 2 bins)
pub const HOP: usize = 144; // 12 ms quarter-symbol hop
pub const SLOT_SAMPLES: usize = 90_000; // 7.5 s @ 12 kHz
pub const TONE_SPACING_HZ: f64 = 12_000.0 / 576.0;
const MIN_BIN: usize = 20; // ~208 Hz
const MAX_BIN: usize = 288; // ~3000 Hz

pub const COSTAS_A: [u8; 4] = [0, 1, 3, 2];
pub const COSTAS_B: [u8; 4] = [1, 0, 2, 3];
pub const COSTAS_C: [u8; 4] = [2, 3, 1, 0];
pub const COSTAS_D: [u8; 4] = [3, 2, 0, 1];
pub const GRAY_MAP: [u8; 4] = [0, 1, 3, 2];

/// Standard 77-bit FT4 XOR scrambling/whitening vector (MSB-first, padded with 3 trailing 0 bits).
pub const FT4_XOR_VECTOR: [u8; 10] = [0x4A, 0x5E, 0x89, 0xB4, 0xB0, 0x8A, 0x79, 0x55, 0xBE, 0x28];

/// XOR-scrambles or descrambles a 77-bit FT4 payload in place.
pub fn xor_ft4_payload(a77: &mut [u8; 10]) {
    for (b, &mask) in a77.iter_mut().zip(FT4_XOR_VECTOR.iter()) {
        *b ^= mask;
    }
    a77[9] &= 0xF8;
}

/// Maps 103 FT4 active symbols (`4 + 29 + 4 + 29 + 4 + 29 + 4`) given a 174-bit codeword.
pub fn encode_symbols_from_codeword(codeword: &[u8; LDPC_N]) -> [u8; 103] {
    let mut syms = [0u8; 103];
    let mut data_idx = 0usize;
    for (s, slot) in syms.iter_mut().enumerate() {
        *slot = if s < 4 {
            COSTAS_A[s]
        } else if (33..37).contains(&s) {
            COSTAS_B[s - 33]
        } else if (66..70).contains(&s) {
            COSTAS_C[s - 66]
        } else if s >= 99 {
            COSTAS_D[s - 99]
        } else {
            let v = (codeword[data_idx * 2] << 1) | codeword[data_idx * 2 + 1];
            data_idx += 1;
            GRAY_MAP[usize::from(v)]
        };
    }
    syms
}

/// Decoded FT4 message metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct Ft4Decode {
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

/// UTC-windowed FT4 decoder.
pub struct Ft4Decoder {
    spec: DecoderSpec,
    fft_plan: FftPlan,
    hann_win: Vec<f32>,
    fft_buf: Vec<C32>,
}

impl Ft4Decoder {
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

    /// Decodes a single 7.5 s FT4 audio slot at `sample_rate_hz`.
    pub fn decode_slot(&mut self, audio: &[f32], sample_rate_hz: u32) -> Vec<Ft4Decode> {
        if sample_rate_hz < 6_000 || audio.is_empty() {
            return Vec::new();
        }
        let mut resampled = resample_linear(audio, sample_rate_hz, AUDIO_SR_HZ);
        if resampled.len() < WIN_SAMPLES {
            return Vec::new();
        }
        for s in &mut resampled {
            if !s.is_finite() {
                *s = 0.0;
            }
        }
        let num_blocks = (resampled.len() - WIN_SAMPLES) / HOP + 1;
        if num_blocks < 103 * 4 {
            return Vec::new();
        }

        let bin_span = MAX_BIN - MIN_BIN;
        let mut wf_db = vec![0.0f32; num_blocks * bin_span];
        // Two real blocks share one complex transform and are separated by symmetry.
        let to_db = |c: C32| {
            let pwr = 0.25 * c.mag_sq();
            let db = if pwr.is_finite() {
                10.0 * (pwr + 1e-12).log10()
            } else {
                20.0 * (0.5 * c.mag()).max(1e-6).log10()
            };
            if db.is_finite() {
                db
            } else {
                -120.0
            }
        };
        for (pair, rows) in wf_db.chunks_mut(2 * bin_span).enumerate() {
            let first = pair * 2 * HOP;
            let second_exists = rows.len() > bin_span;
            for i in 0..WIN_SAMPLES {
                let w = self.hann_win[i];
                let im = if second_exists {
                    resampled[first + HOP + i] * w
                } else {
                    0.0
                };
                self.fft_buf[i] = C32::new(resampled[first + i] * w, im);
            }
            for slot in &mut self.fft_buf[WIN_SAMPLES..FFT_SIZE] {
                *slot = C32::default();
            }
            self.fft_plan.fft_in_place(&mut self.fft_buf);

            let (row_a, row_b) = rows.split_at_mut(bin_span);
            for b in 0..bin_span {
                let p = self.fft_buf[MIN_BIN + b];
                let q = self.fft_buf[FFT_SIZE - MIN_BIN - b];
                row_a[b] = to_db(C32::new(p.re + q.re, p.im - q.im));
                if let Some(slot) = row_b.get_mut(b) {
                    *slot = to_db(C32::new(p.im + q.im, q.re - p.re));
                }
            }
        }

        let cands = find_ft4_candidates(&wf_db, num_blocks, bin_span);
        let mut dedup = BTreeSet::new();
        let mut results = Vec::new();

        for c in cands {
            if let Some(dec) = try_decode_ft4_candidate(&wf_db, num_blocks, bin_span, c) {
                if dedup.insert(dec.message.clone()) {
                    results.push(dec);
                }
            }
        }

        results
    }
}

fn find_ft4_candidates(wf_db: &[f32], num_blocks: usize, bin_span: usize) -> Vec<Candidate> {
    let sync_groups: [(usize, [u8; 4]); 4] = [
        (0, COSTAS_A),
        (33, COSTAS_B),
        (66, COSTAS_C),
        (99, COSTAS_D),
    ];

    let max_t = num_blocks.saturating_sub(102 * 4 + 1);
    let row_len = bin_span - 6;
    let mut sync_buf = vec![0.0f32; row_len];
    let mut total_buf = vec![0.0f32; row_len];
    let mut raw_cands = Vec::new();
    for t in 0..=max_t {
        sync_buf.fill(0.0);
        total_buf.fill(0.0);
        for &(base_sym, pattern) in &sync_groups {
            for (k, &expected) in pattern.iter().enumerate() {
                let blk = t + (base_sym + k) * 4;
                let row = &wf_db[blk * bin_span..(blk + 1) * bin_span];
                let exp_off = usize::from(expected) * 2;
                let r0 = &row[..row_len];
                let r2 = &row[2..2 + row_len];
                let r4 = &row[4..4 + row_len];
                let r6 = &row[6..6 + row_len];
                let re = &row[exp_off..exp_off + row_len];
                for f in 0..row_len {
                    sync_buf[f] += re[f];
                    total_buf[f] += r0[f] + r2[f] + r4[f] + r6[f];
                }
            }
        }
        // sync / 16 - (total - sync) / 48 == (4 * sync - total) / 48
        for f in 0..row_len {
            let score = (4.0 * sync_buf[f] - total_buf[f]) * (1.0 / 48.0);
            if score > 0.65 {
                raw_cands.push(Candidate {
                    f_bin: f,
                    t_blk: t,
                    score,
                });
            }
        }
    }

    raw_cands.sort_unstable_by(|a, b| b.score.total_cmp(&a.score));

    let mut cands: Vec<Candidate> = Vec::with_capacity(256);
    for rc in raw_cands {
        let suppressed = cands
            .iter()
            .any(|kept| rc.f_bin.abs_diff(kept.f_bin) <= 3 && rc.t_blk.abs_diff(kept.t_blk) <= 3);
        if !suppressed {
            cands.push(rc);
            if cands.len() >= 256 {
                break;
            }
        }
    }
    cands
}

fn try_decode_ft4_candidate(
    wf_db: &[f32],
    num_blocks: usize,
    bin_span: usize,
    c: Candidate,
) -> Option<Ft4Decode> {
    let mut log174 = [0.0f32; LDPC_N];
    for k in 0..87usize {
        let group_offset = if k < 29 {
            4
        } else if k < 58 {
            8
        } else {
            12
        };
        let sym_idx = k + group_offset;
        let blk = c.t_blk + sym_idx * 4;
        if blk >= num_blocks {
            continue;
        }
        let row = &wf_db[blk * bin_span + c.f_bin..];
        let mut s2 = [0.0f32; 4];
        for (j, slot) in s2.iter_mut().enumerate() {
            *slot = row[usize::from(GRAY_MAP[j]) * 2];
        }
        let bit_base = k * 2;
        log174[bit_base] = s2[2].max(s2[3]) - s2[0].max(s2[1]);
        log174[bit_base + 1] = s2[1].max(s2[3]) - s2[0].max(s2[2]);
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
    let mut a77 = verify_and_extract_a77(&a91)?;
    xor_ft4_payload(&mut a77);
    let msg = unpack_std_message(&a77)?;

    let bin_hz = f64::from(AUDIO_SR_HZ) / FFT_SIZE as f64;
    Some(Ft4Decode {
        audio_hz: ((MIN_BIN + c.f_bin) as f64 * bin_hz).round() as f32,
        dt_sec: (((c.t_blk as f32) * 0.012 - 0.5) * 100.0).round() / 100.0,
        snr_db: (c.score - 6.0).clamp(-24.0, 30.0).round(),
        callsign: msg.de,
        grid: msg.grid,
        message: msg.full,
    })
}

impl UtcWindowedDecoder for Ft4Decoder {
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
