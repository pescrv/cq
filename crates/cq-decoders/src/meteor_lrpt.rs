//! Clean-room Meteor-M2 (M2-3 / M2-4) LRPT decoder pipeline.
//!
//! Follows `docs/rfcs/0001-meteor-m2-lrpt.md` and public CCSDS 131.0-B / 132.0-B
//! specifications with zero external C/Python dependencies:
//! - **OQPSK 72k / 80k baseband front-end**: RRC matched filter (α = 0.6), Costas
//!   carrier phase/frequency loop, Gardner symbol timing recovery, and half-symbol
//!   Q-branch re-alignment.
//! - **Phase-ambiguity resolution & ASM correlation**: Soft-decision correlation
//!   against the 32-bit CCSDS Attached Sync Marker (`0x1ACF_FC1D`) across the 8
//!   dihedral symmetries (4 QPSK rotations × I/Q swap, which also covers G2 inversion).
//! - **Rate-1/2 K=7 soft-decision Viterbi decoder**: Standard CCSDS polynomials
//!   `G1 = 0x4F` (`0o171` reversed), `G2 = 0x6D` (`0o133` reversed).
//! - **CCSDS PN de-randomizer**: LFSR `x^8 + x^7 + x^5 + x^3 + 1` initialized to `0xFF`.
//! - **Interleaved RS(255, 223) Reed-Solomon decoder**: `I = 4`, `GF(2^8)` field
//!   polynomial `0x187` (`x^8 + x^7 + x^2 + x + 1`), `fcr = 112`, `prim = 11`,
//!   Berlekamp dual-basis representation (`u_i = (α^117)^i`), with exact corrected
//!   symbol counts and uncorrectable-block reporting.
//! - **CCSDS CADU / VCDU / `M_PDU` demultiplexer**: Extracts MSU-MR Space Packets
//!   (APIDs `64..=69` imagery channels, APID `70` telemetry/timestamps) and emits
//!   progressive `SIMG`-compatible strips (`cq_protocol::SimgFrame`) with an
//!   across-track bow-tie geometric rectification helper.
//!
//! Verification status: `DecoderStatus::Experimental` (verified against deterministic
//! synthetic end-to-end loopback tests; real over-the-air pass parity vs `SatDump`
//! under blocker `B-03` is pending).

use std::f64::consts::PI;
use std::sync::OnceLock;

use cq_protocol::SimgFrame;
use serde::{Deserialize, Serialize};

use crate::{DecodedEvent, DecoderSpec, StreamingDecoder};

/// CCSDS 32-bit Attached Sync Marker (`0x1ACFFC1D`).
pub const SYNC_WORD_ASM: u32 = 0x1ACF_FC1D;
/// Attached Sync Marker bytes in wire order.
pub const SYNC_WORD_ASM_BYTES: [u8; 4] = [0x1A, 0xCF, 0xFC, 0x1D];
/// Fixed CADU length in bytes (4-byte ASM + 1020-byte RS-protected payload).
pub const CADU_LEN: usize = 1024;
/// RS-protected CADU payload length (`4 * 255 = 1020` bytes).
pub const CADU_PAYLOAD_LEN: usize = 1020;
/// Reed-Solomon interleave depth (`I = 4`).
pub const RS_INTERLEAVE: usize = 4;
/// Reed-Solomon codeword length `N`.
pub const RS_N: usize = 255;
/// Reed-Solomon message length `K`.
pub const RS_K: usize = 223;
/// Reed-Solomon parity bytes per block (`N - K = 32`).
pub const RS_PARITY: usize = RS_N - RS_K;
/// Maximum correctable symbol errors per RS block (`(N - K) / 2 = 16`).
pub const RS_T: usize = RS_PARITY / 2;
/// Uncoded VCDU length after RS decoding (`4 * 223 = 892` bytes).
pub const VCDU_LEN: usize = RS_INTERLEAVE * RS_K;
/// VCDU primary header length in bytes.
pub const VCDU_HEADER_LEN: usize = 6;
/// `M_PDU` header length in bytes (first header pointer).
pub const MPDU_HEADER_LEN: usize = 2;
/// `M_PDU` packet zone length in bytes (`892 - 8 = 884`).
pub const MPDU_DATA_LEN: usize = VCDU_LEN - VCDU_HEADER_LEN - MPDU_HEADER_LEN;

/// CCSDS K=7 rate-1/2 generator polynomial `G1` (LSB = newest input bit; bit-reversal of `0o171`).
pub const CONV_G1: u8 = 0x4F;
/// CCSDS K=7 rate-1/2 generator polynomial `G2` (LSB = newest input bit; bit-reversal of `0o133`).
pub const CONV_G2: u8 = 0x6D;
/// Convolutional code constraint length.
pub const CONV_K: usize = 7;
/// Number of Viterbi trellis states (`2^(K-1) = 64`).
pub const VITERBI_STATES: usize = 64;
/// Viterbi traceback depth (exceeds `5 * K = 35`).
pub const VITERBI_TRACEBACK: usize = 64;

/// CCSDS `GF(2^8)` primitive polynomial `x^8 + x^7 + x^2 + x + 1` (`0x187`).
pub const GF_POLY: u16 = 0x187;
/// CCSDS RS(255, 223) first consecutive root exponent.
pub const RS_FCR: usize = 112;
/// CCSDS RS(255, 223) root step exponent (`prim = 11`).
pub const RS_PRIM: usize = 11;

/// Default MSU-MR LRPT swath width in pixels (196 MCUs × 8 px).
pub const MSU_MR_WIDTH: u32 = 1568;
/// Nominal MCU strip height in scanlines.
pub const MSU_MR_STRIP_ROWS: u32 = 8;

/// Supported Meteor-M2 LRPT symbol rates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SymbolRate {
    /// Nominal 72 kbaud mode (Meteor-M N2-3 / N2-4 standard).
    #[default]
    Rate72k,
    /// Wide / legacy 80 kbaud mode.
    Rate80k,
}

impl SymbolRate {
    pub const fn baud(self) -> f64 {
        match self {
            Self::Rate72k => 72_000.0,
            Self::Rate80k => 80_000.0,
        }
    }
}

/// Dihedral symmetry of the QPSK/OQPSK soft-symbol constellation.
///
/// The 8 variants cover all 4 carrier phase rotations (0°, 90°, 180°, 270°)
/// crossed with I/Q branch swap (which also covers `G2` polarity inversion).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PhaseAmbiguity {
    #[default]
    Deg0,
    Deg90,
    Deg180,
    Deg270,
    SwapDeg0,
    SwapDeg90,
    SwapDeg180,
    SwapDeg270,
}

impl PhaseAmbiguity {
    pub const ALL: [Self; 8] = [
        Self::Deg0,
        Self::Deg90,
        Self::Deg180,
        Self::Deg270,
        Self::SwapDeg0,
        Self::SwapDeg90,
        Self::SwapDeg180,
        Self::SwapDeg270,
    ];

    /// Applies the ambiguity transform to a soft `(I, Q)` symbol pair.
    #[inline]
    pub fn apply_i8(self, i: i8, q: i8) -> (i8, i8) {
        let neg = |v: i8| v.saturating_neg();
        match self {
            Self::Deg0 => (i, q),
            Self::Deg90 => (neg(q), i),
            Self::Deg180 => (neg(i), neg(q)),
            Self::Deg270 => (q, neg(i)),
            Self::SwapDeg0 => (q, i),
            Self::SwapDeg90 => (neg(i), q),
            Self::SwapDeg180 => (neg(q), neg(i)),
            Self::SwapDeg270 => (i, neg(q)),
        }
    }

    /// Applies the ambiguity transform to a normalized float `(I, Q)` symbol pair.
    #[inline]
    pub fn apply_f32(self, i: f32, q: f32) -> (f32, f32) {
        match self {
            Self::Deg0 => (i, q),
            Self::Deg90 => (-q, i),
            Self::Deg180 => (-i, -q),
            Self::Deg270 => (q, -i),
            Self::SwapDeg0 => (q, i),
            Self::SwapDeg90 => (-i, q),
            Self::SwapDeg180 => (-q, -i),
            Self::SwapDeg270 => (i, -q),
        }
    }
}

// -------------------------------------------------------------------------
// 1. OQPSK 72k / 80k Baseband Front-End (RRC + Costas + Gardner)
// -------------------------------------------------------------------------

/// Configuration for the clean-room OQPSK baseband demodulator.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OqpskDemodConfig {
    pub sample_rate_hz: u32,
    pub symbol_rate: SymbolRate,
    pub rrc_alpha: f32,
    pub rrc_span_symbols: usize,
    pub costas_bw: f32,
    pub gardner_gain: f32,
}

impl Default for OqpskDemodConfig {
    fn default() -> Self {
        Self {
            sample_rate_hz: 288_000, // 4 sps for 72 kbaud
            symbol_rate: SymbolRate::Rate72k,
            rrc_alpha: 0.6,
            rrc_span_symbols: 8,
            costas_bw: 0.015,
            gardner_gain: 0.01,
        }
    }
}

/// Generates unit-energy Root-Raised-Cosine (RRC) filter taps.
pub fn rrc_taps(sps: f64, alpha: f64, span_symbols: usize) -> Vec<f32> {
    if !sps.is_finite()
        || sps <= 0.0
        || !alpha.is_finite()
        || !(0.0..=1.0).contains(&alpha)
        || span_symbols == 0
    {
        return vec![1.0];
    }
    let half_f = (sps * span_symbols as f64 * 0.5).round();
    if !half_f.is_finite() || half_f < 0.0 || half_f > 4096.0 {
        return vec![1.0];
    }
    let half = half_f as usize;
    let len = half * 2 + 1;
    let mut taps = Vec::with_capacity(len);
    let four_alpha = 4.0 * alpha;

    for n in 0..len {
        let t = (n as f64 - half as f64) / sps;
        let v = if t.abs() < 1e-8 {
            1.0 - alpha + (four_alpha / PI)
        } else if alpha > 0.0 && (t.abs() - 1.0 / four_alpha).abs() < 1e-6 {
            (alpha / 2.0_f64.sqrt())
                * ((1.0 + 2.0 / PI) * (PI / four_alpha).sin()
                    + (1.0 - 2.0 / PI) * (PI / four_alpha).cos())
        } else {
            let num =
                (PI * t * (1.0 - alpha)).sin() + four_alpha * t * (PI * t * (1.0 + alpha)).cos();
            let den = PI * t * (1.0 - (four_alpha * t).powi(2));
            num / den
        };
        taps.push(v as f32);
    }

    let energy: f32 = taps.iter().map(|t| t * t).sum::<f32>().sqrt();
    if !energy.is_finite() || taps.iter().any(|t| !t.is_finite()) {
        return vec![1.0];
    }
    if energy > 1e-9 {
        for t in &mut taps {
            *t /= energy;
        }
    }
    taps
}

/// Modulates bipolar soft symbol pairs `(-1..+1)` into RRC-shaped OQPSK complex baseband IQ.
///
/// The Q branch is offset by half a symbol (`sps / 2` samples) relative to the I branch.
pub fn oqpsk_modulate_symbols(symbols: &[(f32, f32)], sps: usize, alpha: f32) -> Vec<f32> {
    if symbols.is_empty() || sps < 2 {
        return Vec::new();
    }
    let half_sps = sps / 2;
    let n_samples = symbols.len() * sps + half_sps;
    let mut raw_i = vec![0.0f32; n_samples];
    let mut raw_q = vec![0.0f32; n_samples];
    for (k, &(si, sq)) in symbols.iter().enumerate() {
        raw_i[k * sps] = si * sps as f32;
        raw_q[k * sps + half_sps] = sq * sps as f32;
    }
    let taps = rrc_taps(sps as f64, f64::from(alpha), 8);
    let half_t = taps.len() / 2;
    let mut iq = Vec::with_capacity(n_samples * 2);
    for n in 0..n_samples {
        let mut acc_i = 0.0f32;
        let mut acc_q = 0.0f32;
        for (k, &h) in taps.iter().enumerate() {
            let src = n as isize + k as isize - half_t as isize;
            if src >= 0 && (src as usize) < n_samples {
                let idx = src as usize;
                acc_i += raw_i[idx] * h;
                acc_q += raw_q[idx] * h;
            }
        }
        iq.push(acc_i);
        iq.push(acc_q);
    }
    iq
}

/// Clean-room OQPSK baseband demodulator with RRC matched filter, Costas loop, and Gardner TED.
pub struct OqpskDemodulator {
    config: OqpskDemodConfig,
    taps: Vec<f32>,
    delay_i: Vec<f32>,
    delay_q: Vec<f32>,
    delay_pos: usize,
    carrier_phase: f64,
    carrier_freq: f64,
    costas_prop: f64,
    costas_integ: f64,
    mu: f64,
    prev_sym_i: f32,
    prev_sym_q: f32,
    mid_i: f32,
    mid_q: f32,
    sample_acc: f64,
    half_symbol_toggle: bool,
    filtered_buf: Vec<(f32, f32)>,
    pending_i: Option<f32>,
    lock_metric: f32,
}

impl OqpskDemodulator {
    pub fn new(config: OqpskDemodConfig) -> Self {
        let config = OqpskDemodConfig {
            rrc_alpha: if config.rrc_alpha.is_finite() {
                config.rrc_alpha.clamp(0.0, 1.0)
            } else {
                0.6
            },
            costas_bw: if config.costas_bw.is_finite() && config.costas_bw >= 0.0 {
                config.costas_bw
            } else {
                0.0
            },
            gardner_gain: if config.gardner_gain.is_finite() && config.gardner_gain >= 0.0 {
                config.gardner_gain
            } else {
                0.0
            },
            ..config
        };
        let sps = (f64::from(config.sample_rate_hz) / config.symbol_rate.baud()).max(2.0);
        let taps = rrc_taps(sps, f64::from(config.rrc_alpha), config.rrc_span_symbols);
        let n_taps = taps.len();
        let bw = f64::from(config.costas_bw);
        let damp = std::f64::consts::FRAC_1_SQRT_2;
        let denom = 1.0 + 2.0 * damp * bw + bw * bw;
        let costas_prop = (4.0 * damp * bw) / denom;
        let costas_integ = (4.0 * bw * bw) / denom;

        Self {
            config,
            taps,
            delay_i: vec![0.0; n_taps],
            delay_q: vec![0.0; n_taps],
            delay_pos: 0,
            carrier_phase: 0.0,
            carrier_freq: 0.0,
            costas_prop,
            costas_integ,
            mu: 0.0,
            prev_sym_i: 0.0,
            prev_sym_q: 0.0,
            mid_i: 0.0,
            mid_q: 0.0,
            sample_acc: 0.0,
            half_symbol_toggle: false,
            filtered_buf: Vec::new(),
            pending_i: None,
            lock_metric: 0.0,
        }
    }

    /// Returns the smoothed carrier lock metric in `[0.0, 1.0]`.
    pub fn lock_metric(&self) -> f32 {
        self.lock_metric
    }

    /// Resets filter state and carrier/timing tracking loops.
    pub fn reset(&mut self) {
        self.delay_i.fill(0.0);
        self.delay_q.fill(0.0);
        self.delay_pos = 0;
        self.carrier_phase = 0.0;
        self.carrier_freq = 0.0;
        self.mu = 0.0;
        self.prev_sym_i = 0.0;
        self.prev_sym_q = 0.0;
        self.mid_i = 0.0;
        self.mid_q = 0.0;
        self.sample_acc = 0.0;
        self.half_symbol_toggle = false;
        self.filtered_buf.clear();
        self.pending_i = None;
        self.lock_metric = 0.0;
    }

    fn filter_iq_into_buf(&mut self, iq: &[f32], count: usize) {
        let n_taps = self.taps.len();
        self.filtered_buf.clear();
        self.filtered_buf.reserve(count);

        for n in 0..count {
            let re = if iq[n * 2].is_finite() {
                iq[n * 2]
            } else {
                0.0
            };
            let im = if iq[n * 2 + 1].is_finite() {
                iq[n * 2 + 1]
            } else {
                0.0
            };

            // Carrier derotation via Costas NCO
            let (s, c) = self.carrier_phase.sin_cos();
            let derot_i = re.mul_add(c as f32, im * s as f32);
            let derot_q = im.mul_add(c as f32, -re * s as f32);

            // RRC matched FIR filter (guard against finite-input overflow like f32::MAX)
            if derot_i.is_finite() && derot_q.is_finite() {
                self.delay_i[self.delay_pos] = derot_i;
                self.delay_q[self.delay_pos] = derot_q;
            } else {
                self.delay_i[self.delay_pos] = 0.0;
                self.delay_q[self.delay_pos] = 0.0;
            }
            let mut acc_i = 0.0f64;
            let mut acc_q = 0.0f64;
            let mut idx = self.delay_pos;
            for &h in &self.taps {
                let hf = f64::from(h);
                acc_i += f64::from(self.delay_i[idx]) * hf;
                acc_q += f64::from(self.delay_q[idx]) * hf;
                idx = if idx == 0 { n_taps - 1 } else { idx - 1 };
            }
            self.delay_pos = (self.delay_pos + 1) % n_taps;
            let out_i = acc_i as f32;
            let out_q = acc_q as f32;
            if out_i.is_finite() && out_q.is_finite() {
                self.filtered_buf.push((out_i, out_q));
            } else {
                self.filtered_buf.push((0.0, 0.0));
            }
        }
    }

    /// Demodulates interleaved complex IQ `[I0, Q0, ...]` into aligned soft OQPSK symbol pairs.
    pub fn push_iq(&mut self, iq: &[f32]) -> Vec<(f32, f32)> {
        let count = iq.len() / 2;
        if count == 0 || self.config.sample_rate_hz == 0 {
            return Vec::new();
        }
        let sps = f64::from(self.config.sample_rate_hz) / self.config.symbol_rate.baud();
        if !sps.is_finite() || sps < 1.0 {
            return Vec::new();
        }
        let half_sps = sps * 0.5;
        self.filter_iq_into_buf(iq, count);

        // Half-symbol strobing with Gardner TED + OQPSK I/Q re-alignment
        let mut symbols = Vec::new();
        let buf_len = self.filtered_buf.len();
        if buf_len < 2 {
            return symbols;
        }

        while self.sample_acc + 1.0 < buf_len as f64 {
            let base = self.sample_acc.floor() as usize;
            let frac = (self.sample_acc - base as f64) as f32;
            let (i0, q0) = self.filtered_buf[base];
            let (i1, q1) = self.filtered_buf[base + 1];
            let si = i0 + frac * (i1 - i0);
            let sq = q0 + frac * (q1 - q0);

            if self.half_symbol_toggle {
                // Q strobe (half symbol after I)
                let sym_i = self.pending_i.take().unwrap_or(self.prev_sym_i);
                let sym_q = sq;
                if !sym_i.is_finite() || !sym_q.is_finite() {
                    self.half_symbol_toggle = !self.half_symbol_toggle;
                    self.sample_acc += half_sps + self.mu;
                    continue;
                }
                symbols.push((sym_i, sym_q));

                // Gardner timing error detector (non-data-aided)
                let ted =
                    (sym_i - self.prev_sym_i) * self.mid_i + (sym_q - self.prev_sym_q) * self.mid_q;
                let next_mu = f64::from(ted) * f64::from(self.config.gardner_gain);
                if next_mu.is_finite() {
                    self.mu = next_mu.clamp(-half_sps * 0.25, half_sps * 0.25);
                }

                // 4th-order / decision-directed Costas phase error detector
                let err_i = if sym_i >= 0.0 { 1.0f32 } else { -1.0 };
                let err_q = if sym_q >= 0.0 { 1.0f32 } else { -1.0 };
                let phase_err_raw = f64::from(sym_q * err_i - sym_i * err_q);
                if phase_err_raw.is_finite() {
                    let phase_err = phase_err_raw.clamp(-1.0, 1.0);
                    let next_freq =
                        (self.carrier_freq + self.costas_integ * phase_err).clamp(-0.2, 0.2);
                    let next_phase = self.carrier_phase + next_freq + self.costas_prop * phase_err;
                    if next_freq.is_finite() && next_phase.is_finite() {
                        self.carrier_freq = next_freq;
                        self.carrier_phase = next_phase;
                    }
                }

                // Smooth lock detector
                let mag = sym_i.hypot(sym_q).max(1e-6);
                let alignment = ((sym_i.abs() + sym_q.abs()) / (mag * std::f32::consts::SQRT_2))
                    .clamp(0.0, 1.0);
                if alignment.is_finite() {
                    self.lock_metric = 0.95 * self.lock_metric + 0.05 * alignment;
                }

                self.prev_sym_i = sym_i;
                self.prev_sym_q = sym_q;
                self.mid_i = si;
                self.mid_q = sq;
            } else {
                // I strobe
                if si.is_finite() && sq.is_finite() {
                    self.pending_i = Some(si);
                    self.mid_i = si;
                    self.mid_q = sq;
                }
            }

            self.half_symbol_toggle = !self.half_symbol_toggle;
            self.sample_acc += half_sps + self.mu;
        }
        self.sample_acc -= buf_len as f64;
        if !self.sample_acc.is_finite() || self.sample_acc < 0.0 {
            self.sample_acc = 0.0;
        }

        symbols
    }

    /// Converts float soft symbols into clipped `i8` LLRs scaled by `gain`.
    pub fn quantize_soft_symbols(symbols: &[(f32, f32)], gain: f32) -> Vec<(i8, i8)> {
        let gain_finite = gain.is_finite();
        symbols
            .iter()
            .map(|&(si, sq)| {
                let qi = if si.is_finite() && gain_finite {
                    (si * gain).round().clamp(-127.0, 127.0) as i8
                } else {
                    0
                };
                let qq = if sq.is_finite() && gain_finite {
                    (sq * gain).round().clamp(-127.0, 127.0) as i8
                } else {
                    0
                };
                (qi, qq)
            })
            .collect()
    }
}

// -------------------------------------------------------------------------
// 2. Soft-Decision ASM Correlation & Ambiguity Resolution
// -------------------------------------------------------------------------

/// Correlates a 32-symbol soft bit slice against the CCSDS ASM (`0x1ACFFC1D`).
///
/// Soft bit convention: negative = bit `0`, positive = bit `1`.
/// Returns an unnormalized correlation score in `[-32 * 127, +32 * 127]`.
pub fn correlate_asm_soft(soft_bits: &[i8], offset: usize) -> i32 {
    if soft_bits.len().saturating_sub(offset) < 32 {
        return 0;
    }
    let mut score = 0i32;
    for k in 0..32usize {
        let asm_bit = (SYNC_WORD_ASM >> (31 - k)) & 1;
        let expected = if asm_bit != 0 { 1i32 } else { -1i32 };
        score += i32::from(soft_bits[offset + k]) * expected;
    }
    score
}

/// Counts Hamming distance between a 32-bit candidate word and `SYNC_WORD_ASM`.
#[inline]
pub fn asm_hamming_distance(word: u32) -> u32 {
    (word ^ SYNC_WORD_ASM).count_ones()
}

/// Finds the best post-Viterbi ASM match in an unpacked bit stream (`0`/`1`).
///
/// Returns `(bit_offset, hamming_distance)` for the lowest-distance alignment.
pub fn find_asm_in_bits(bits: &[u8]) -> Option<(usize, u32)> {
    if bits.len() < 32 {
        return None;
    }
    let mut window = 0u32;
    for &b in &bits[..31] {
        window = (window << 1) | u32::from(b & 1);
    }
    let mut best_off = 0usize;
    let mut best_dist = u32::MAX;
    for (idx, &b) in bits[31..].iter().enumerate() {
        window = (window << 1) | u32::from(b & 1);
        let dist = asm_hamming_distance(window);
        if dist < best_dist {
            best_dist = dist;
            best_off = idx;
            if dist == 0 {
                break;
            }
        }
    }
    Some((best_off, best_dist))
}

/// Result of automatic QPSK/OQPSK phase-ambiguity resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AmbiguityMatch {
    pub ambiguity: PhaseAmbiguity,
    pub inverted: bool,
    pub bit_offset: usize,
    pub hamming_distance: u32,
}

/// Resolves QPSK/OQPSK phase rotation, I/Q swap, and bit inversion by testing
/// all 8 dihedral symmetries through the K=7 Viterbi decoder and correlating
/// the decoded bitstream against `SYNC_WORD_ASM` (and its bitwise complement).
pub fn resolve_phase_ambiguity(
    soft_pairs: &[(i8, i8)],
    max_hamming: u32,
) -> Option<AmbiguityMatch> {
    let mut viterbi = ViterbiDecoder::new();
    let mut best: Option<AmbiguityMatch> = None;

    for amb in PhaseAmbiguity::ALL {
        viterbi.reset();
        let rotated: Vec<(i8, i8)> = soft_pairs
            .iter()
            .map(|&(i, q)| amb.apply_i8(i, q))
            .collect();
        let bits = viterbi.decode_soft_bits(&rotated);
        if bits.len() < 32 {
            continue;
        }
        let mut window = 0u32;
        for &b in &bits[..31] {
            window = (window << 1) | u32::from(b & 1);
        }
        for (idx, &b) in bits[31..].iter().enumerate() {
            window = (window << 1) | u32::from(b & 1);
            let d_norm = (window ^ SYNC_WORD_ASM).count_ones();
            let d_inv = (window ^ !SYNC_WORD_ASM).count_ones();
            let (dist, inverted) = if d_norm <= d_inv {
                (d_norm, false)
            } else {
                (d_inv, true)
            };
            if dist <= max_hamming && best.is_none_or(|b_match| dist < b_match.hamming_distance) {
                best = Some(AmbiguityMatch {
                    ambiguity: amb,
                    inverted,
                    bit_offset: idx,
                    hamming_distance: dist,
                });
                if dist == 0 {
                    return best;
                }
            }
        }
    }
    best
}

// -------------------------------------------------------------------------
// 3. Rate-1/2 K=7 Convolutional Encoder & Soft-Decision Viterbi Decoder
// -------------------------------------------------------------------------

/// Precomputed parity output `(g1_bit, g2_bit)` for each 7-bit shift register state.
fn conv_parity(sr: u8) -> (u8, u8) {
    let g1 = ((sr & CONV_G1).count_ones() & 1) as u8;
    let g2 = ((sr & CONV_G2).count_ones() & 1) as u8;
    (g1, g2)
}

/// Encodes MSB-first bytes with CCSDS rate-1/2 K=7 convolutional code (`G1=0x4F, G2=0x6D`).
///
/// Emits soft bipolar symbol pairs `(c1, c2)` where bit `0 -> -127` and bit `1 -> +127`.
pub fn conv_encode_bytes(data: &[u8], c2_inverted: bool, tail_bits: usize) -> Vec<(i8, i8)> {
    let total_bits = data.len() * 8 + tail_bits;
    let mut out = Vec::with_capacity(total_bits);
    let mut state = 0u8;

    for i in 0..total_bits {
        let bit = if i < data.len() * 8 {
            (data[i >> 3] >> (7 - (i & 7))) & 1
        } else {
            0
        };
        let sr = ((state << 1) | bit) & 0x7F;
        let (g1, mut g2) = conv_parity(sr);
        if c2_inverted {
            g2 ^= 1;
        }
        let s1 = if g1 != 0 { 127i8 } else { -127i8 };
        let s2 = if g2 != 0 { 127i8 } else { -127i8 };
        out.push((s1, s2));
        state = sr & 0x3F;
    }
    out
}

/// Streaming soft-decision rate-1/2 K=7 Viterbi decoder.
pub struct ViterbiDecoder {
    metrics: [i32; VITERBI_STATES],
    next_metrics: [i32; VITERBI_STATES],
    /// Output table indexed by `[prev_state * 2 + input_bit] -> (c1_sign, c2_sign)` in `{-1, +1}`.
    branch_signs: [(i32, i32); VITERBI_STATES * 2],
    /// Circular survivor table: `survivors[step % VITERBI_TRACEBACK][next_state] = prev_state`.
    survivors: Vec<[u8; VITERBI_STATES]>,
    head: usize,
    steps: usize,
}

impl Default for ViterbiDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl ViterbiDecoder {
    pub fn new() -> Self {
        let mut branch_signs = [(0i32, 0i32); VITERBI_STATES * 2];
        for prev in 0..VITERBI_STATES {
            for bit in 0..2usize {
                let sr = (((prev << 1) | bit) & 0x7F) as u8;
                let (g1, g2) = conv_parity(sr);
                let s1 = if g1 != 0 { 1 } else { -1 };
                let s2 = if g2 != 0 { 1 } else { -1 };
                branch_signs[prev * 2 + bit] = (s1, s2);
            }
        }
        let mut metrics = [i32::MIN / 4; VITERBI_STATES];
        metrics[0] = 0;

        Self {
            metrics,
            next_metrics: [i32::MIN / 4; VITERBI_STATES],
            branch_signs,
            survivors: vec![[0u8; VITERBI_STATES]; VITERBI_TRACEBACK],
            head: 0,
            steps: 0,
        }
    }

    pub fn reset(&mut self) {
        self.metrics.fill(i32::MIN / 4);
        self.metrics[0] = 0;
        self.head = 0;
        self.steps = 0;
    }

    /// Decodes a sequence of soft `(c1, c2)` symbol pairs (negative = `0`, positive = `1`)
    /// into unpacked hard bits (`0` or `1`).
    pub fn decode_soft_bits(&mut self, soft_pairs: &[(i8, i8)]) -> Vec<u8> {
        let mut out = Vec::with_capacity(soft_pairs.len());
        for &(c1, c2) in soft_pairs {
            let r1 = i32::from(c1);
            let r2 = i32::from(c2);
            self.next_metrics.fill(i32::MIN / 4);
            let slot = self.head % VITERBI_TRACEBACK;
            let surv = &mut self.survivors[slot];

            for prev in 0..VITERBI_STATES {
                let pm = self.metrics[prev];
                for bit in 0..2usize {
                    let next = ((prev << 1) | bit) & (VITERBI_STATES - 1);
                    let (s1, s2) = self.branch_signs[prev * 2 + bit];
                    let cand = pm + r1 * s1 + r2 * s2;
                    if cand > self.next_metrics[next] {
                        self.next_metrics[next] = cand;
                        surv[next] = prev as u8;
                    }
                }
            }

            // Normalize to avoid metric overflow
            let max_m = self.next_metrics.iter().copied().max().unwrap_or(0);
            for (dst, &src) in self.metrics.iter_mut().zip(self.next_metrics.iter()) {
                *dst = src - max_m;
            }

            self.head += 1;
            self.steps += 1;

            if self.steps >= VITERBI_TRACEBACK {
                let mut best_state = 0usize;
                let mut best_metric = self.metrics[0];
                for (st, &m) in self.metrics.iter().enumerate().skip(1) {
                    if m > best_metric {
                        best_metric = m;
                        best_state = st;
                    }
                }
                let mut st = best_state;
                let mut decoded_bit = (st & 1) as u8;
                for back in 0..VITERBI_TRACEBACK {
                    let idx = (self.head - 1 - back) % VITERBI_TRACEBACK;
                    decoded_bit = (st & 1) as u8;
                    st = usize::from(self.survivors[idx][st]);
                }
                out.push(decoded_bit);
            }
        }
        out
    }

    /// Flushes remaining buffered decisions from the traceback window.
    pub fn flush(&mut self) -> Vec<u8> {
        let count = self.steps.min(VITERBI_TRACEBACK - 1);
        if count == 0 {
            return Vec::new();
        }
        let mut best_state = 0usize;
        let mut best_metric = self.metrics[0];
        for (st, &m) in self.metrics.iter().enumerate().skip(1) {
            if m > best_metric {
                best_metric = m;
                best_state = st;
            }
        }
        let mut bits = vec![0u8; count];
        let mut st = best_state;
        for back in 0..count {
            bits[count - 1 - back] = (st & 1) as u8;
            let idx = (self.head - 1 - back) % VITERBI_TRACEBACK;
            st = usize::from(self.survivors[idx][st]);
        }
        self.reset();
        bits
    }
}

/// Packs unpacked bits (`0`/`1`) MSB-first into bytes.
pub fn pack_bits_msb(bits: &[u8]) -> Vec<u8> {
    let n_bytes = bits.len() / 8;
    let mut out = Vec::with_capacity(n_bytes);
    for chunk in bits.chunks_exact(8) {
        let mut b = 0u8;
        for &bit in chunk {
            b = (b << 1) | (bit & 1);
        }
        out.push(b);
    }
    out
}

// -------------------------------------------------------------------------
// 4. CCSDS PN De-randomizer (x^8 + x^7 + x^5 + x^3 + 1)
// -------------------------------------------------------------------------

/// Generates the 1020-byte CCSDS pseudo-randomizer sequence (`0xFF, 0x48, 0x0E, 0xC0, ...`).
pub fn ccsds_pn_sequence() -> &'static [u8; CADU_PAYLOAD_LEN] {
    static SEQ: OnceLock<[u8; CADU_PAYLOAD_LEN]> = OnceLock::new();
    SEQ.get_or_init(|| {
        let mut out = [0u8; CADU_PAYLOAD_LEN];
        let mut reg = 0xFFu8;
        for slot in &mut out {
            let mut byte = 0u8;
            for _ in 0..8 {
                let bit = reg & 1;
                byte = (byte << 1) | bit;
                let fb = (reg ^ (reg >> 3) ^ (reg >> 5) ^ (reg >> 7)) & 1;
                reg = (reg >> 1) | (fb << 7);
            }
            *slot = byte;
        }
        out
    })
}

/// XORs a 1020-byte CADU payload in-place with the CCSDS PN sequence (symmetric randomize/derandomize).
pub fn ccsds_derandomize_inplace(payload: &mut [u8; CADU_PAYLOAD_LEN]) {
    let seq = ccsds_pn_sequence();
    for (p, &s) in payload.iter_mut().zip(seq.iter()) {
        *p ^= s;
    }
}

// -------------------------------------------------------------------------
// 5. Reed-Solomon RS(255, 223) Dual-Basis & Interleaved (I = 4)
// -------------------------------------------------------------------------

/// Errors returned by the Reed-Solomon decoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RsError {
    /// More than `t = 16` symbol errors or inconsistent Chien roots.
    Uncorrectable,
}

/// Error-correction report for one 1020-byte interleaved CADU payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RsFrameStats {
    pub total_errors_corrected: u32,
    pub block_errors: [Option<usize>; RS_INTERLEAVE],
    pub uncorrectable_blocks: u8,
}

impl RsFrameStats {
    pub const fn is_valid(&self) -> bool {
        self.uncorrectable_blocks == 0
    }
}

struct RsTables {
    exp: [u8; 512],
    log: [u8; 256],
    /// Generator polynomial `g(x) = Π_{j=0}^{31} (x - α^{11*(112+j)})`, `gen[0]` = constant term, `gen[32]` = 1.
    gen: [u8; RS_PARITY + 1],
    /// Conventional polynomial basis -> CCSDS Berlekamp dual basis.
    to_dual: [u8; 256],
    /// CCSDS Berlekamp dual basis -> conventional polynomial basis.
    from_dual: [u8; 256],
}

fn rs_tables() -> &'static RsTables {
    static TABLES: OnceLock<RsTables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let mut exp = [0u8; 512];
        let mut log = [0u8; 256];
        let mut x = 1u16;
        for i in 0..255usize {
            exp[i] = x as u8;
            exp[i + 255] = x as u8;
            log[x as usize] = i as u8;
            x <<= 1;
            if x & 0x100 != 0 {
                x ^= GF_POLY;
            }
        }
        exp[510] = exp[0];
        exp[511] = exp[1];

        let gf_mul = |a: u8, b: u8| -> u8 {
            if a == 0 || b == 0 {
                0
            } else {
                exp[usize::from(log[usize::from(a)]) + usize::from(log[usize::from(b)])]
            }
        };

        // Build generator polynomial in conventional basis using root step RS_PRIM=11, fcr=112.
        let mut gen = [0u8; RS_PARITY + 1];
        gen[0] = 1;
        for j in 0..RS_PARITY {
            let root_exp = (RS_PRIM * (RS_FCR + j)) % 255;
            let root = exp[root_exp];
            for k in (1..=j + 1).rev() {
                gen[k] = gen[k - 1] ^ gf_mul(gen[k], root);
            }
            gen[0] = gf_mul(gen[0], root);
        }

        // CCSDS 131.0-B-3 Annex F Berlekamp dual-basis mapping:
        // Basis u_i = (α^117)^i, trace orthogonal dual basis mapped MSB-first.
        let tal_conv_to_dual: [u8; 8] = [0x7B, 0xAF, 0x99, 0xFA, 0x86, 0xEC, 0xEF, 0x8D];
        let mut to_dual = [0u8; 256];
        let mut from_dual = [0u8; 256];
        for (sym, dst) in to_dual.iter_mut().enumerate() {
            let mut dual = 0u8;
            for (bit, &mask) in tal_conv_to_dual.iter().enumerate() {
                if (sym >> bit) & 1 != 0 {
                    dual ^= mask;
                }
            }
            *dst = dual;
            from_dual[usize::from(dual)] = sym as u8;
        }

        RsTables {
            exp,
            log,
            gen,
            to_dual,
            from_dual,
        }
    })
}

#[inline]
fn gf_mul(t: &RsTables, a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 {
        0
    } else {
        t.exp[usize::from(t.log[usize::from(a)]) + usize::from(t.log[usize::from(b)])]
    }
}

#[inline]
fn gf_inv(t: &RsTables, a: u8) -> u8 {
    debug_assert_ne!(a, 0);
    t.exp[255 - usize::from(t.log[usize::from(a)])]
}

/// Converts a symbol from conventional polynomial basis to CCSDS dual basis.
#[inline]
pub fn conv_to_dual_basis(sym: u8) -> u8 {
    rs_tables().to_dual[usize::from(sym)]
}

/// Converts a symbol from CCSDS dual basis to conventional polynomial basis.
#[inline]
pub fn dual_to_conv_basis(sym: u8) -> u8 {
    rs_tables().from_dual[usize::from(sym)]
}

/// Encodes a 223-byte message into a 255-byte CCSDS `RS(255, 223)` codeword.
///
/// When `dual_basis` is `true`, both message and parity symbols on the wire use
/// the CCSDS 131.0-B Berlekamp dual-basis representation.
pub fn rs_encode_block(msg: &[u8; RS_K], dual_basis: bool) -> [u8; RS_N] {
    let t = rs_tables();
    let mut parity = [0u8; RS_PARITY];
    let mut cw = [0u8; RS_N];
    cw[..RS_K].copy_from_slice(msg);

    for &wire_byte in msg {
        let sym = if dual_basis {
            t.from_dual[usize::from(wire_byte)]
        } else {
            wire_byte
        };
        let fb = sym ^ parity[RS_PARITY - 1];
        for j in (1..RS_PARITY).rev() {
            parity[j] = parity[j - 1] ^ gf_mul(t, fb, t.gen[j]);
        }
        parity[0] = gf_mul(t, fb, t.gen[0]);
    }

    for j in 0..RS_PARITY {
        let p = parity[RS_PARITY - 1 - j];
        cw[RS_K + j] = if dual_basis {
            t.to_dual[usize::from(p)]
        } else {
            p
        };
    }
    cw
}

fn rs_compute_syndromes(tables: &RsTables, conv: &[u8; RS_N]) -> ([u8; RS_PARITY], bool) {
    let mut syn = [0u8; RS_PARITY];
    let mut any_nonzero = false;
    for (j, slot) in syn.iter_mut().enumerate() {
        let root_exp = (RS_PRIM * (RS_FCR + j)) % 255;
        let root = tables.exp[root_exp];
        let mut acc = 0u8;
        for &coeff in conv {
            acc = gf_mul(tables, acc, root) ^ coeff;
        }
        *slot = acc;
        if acc != 0 {
            any_nonzero = true;
        }
    }
    (syn, any_nonzero)
}

fn rs_berlekamp_massey(
    tables: &RsTables,
    syn: &[u8; RS_PARITY],
) -> Result<([u8; RS_PARITY + 1], usize), RsError> {
    let mut locator = [0u8; RS_PARITY + 1];
    let mut prev_loc = [0u8; RS_PARITY + 1];
    locator[0] = 1;
    prev_loc[0] = 1;
    let mut err_count = 0usize;
    let mut shift = 1usize;
    let mut prev_disc = 1u8;

    for n in 0..RS_PARITY {
        let mut disc = syn[n];
        for i in 1..=err_count {
            disc ^= gf_mul(tables, locator[i], syn[n - i]);
        }
        if disc == 0 {
            shift += 1;
        } else {
            let tmp = locator;
            let coef = gf_mul(tables, disc, gf_inv(tables, prev_disc));
            for i in shift..=RS_PARITY {
                locator[i] ^= gf_mul(tables, coef, prev_loc[i - shift]);
            }
            if 2 * err_count <= n {
                err_count = n + 1 - err_count;
                prev_loc = tmp;
                prev_disc = disc;
                shift = 1;
            } else {
                shift += 1;
            }
        }
    }

    if err_count == 0 || err_count > RS_T {
        return Err(RsError::Uncorrectable);
    }
    Ok((locator, err_count))
}

fn rs_chien_forney_correct(
    tables: &RsTables,
    conv: &mut [u8; RS_N],
    syn: &[u8; RS_PARITY],
    locator: &[u8; RS_PARITY + 1],
    err_count: usize,
) -> Result<(), RsError> {
    let mut omega = [0u8; RS_PARITY];
    for i in 0..RS_PARITY {
        let mut acc = 0u8;
        for j in 0..=err_count.min(i) {
            acc ^= gf_mul(tables, syn[i - j], locator[j]);
        }
        omega[i] = acc;
    }

    let mut err_positions = Vec::with_capacity(err_count);
    let mut err_mags = Vec::with_capacity(err_count);

    for k in 0..RS_N {
        let x_exp = (RS_PRIM * k) % 255;
        let z_exp = (255 - x_exp) % 255;
        let root_inv = tables.exp[z_exp];

        let mut lambda_val = 0u8;
        let mut z_pow = 1u8;
        for &ci in locator.iter().take(err_count + 1) {
            lambda_val ^= gf_mul(tables, ci, z_pow);
            z_pow = gf_mul(tables, z_pow, root_inv);
        }

        if lambda_val == 0 {
            let mut omega_val = 0u8;
            let mut zp = 1u8;
            for &oi in &omega {
                omega_val ^= gf_mul(tables, oi, zp);
                zp = gf_mul(tables, zp, root_inv);
            }
            let mut deriv = 0u8;
            let mut z_even = 1u8;
            let z2 = gf_mul(tables, root_inv, root_inv);
            let mut idx = 1usize;
            while idx <= err_count {
                deriv ^= gf_mul(tables, locator[idx], z_even);
                z_even = gf_mul(tables, z_even, z2);
                idx += 2;
            }
            if deriv == 0 {
                return Err(RsError::Uncorrectable);
            }
            let factor_exp = (z_exp * (RS_FCR - 1)) % 255;
            let mag = gf_mul(
                tables,
                tables.exp[factor_exp],
                gf_mul(tables, omega_val, gf_inv(tables, deriv)),
            );
            err_positions.push(RS_N - 1 - k);
            err_mags.push(mag);
        }
    }

    if err_positions.len() != err_count {
        return Err(RsError::Uncorrectable);
    }

    for (&pos, &mag) in err_positions.iter().zip(err_mags.iter()) {
        conv[pos] ^= mag;
    }

    let (_, still_nonzero) = rs_compute_syndromes(tables, conv);
    if still_nonzero {
        return Err(RsError::Uncorrectable);
    }
    Ok(())
}

/// Decodes and repairs a 255-byte CCSDS `RS(255, 223)` codeword in-place.
///
/// Returns the exact number of corrected symbol errors (`0..=16`) or
/// `Err(RsError::Uncorrectable)`.
pub fn rs_decode_block(block: &mut [u8; RS_N], dual_basis: bool) -> Result<usize, RsError> {
    let tables = rs_tables();
    let mut conv = [0u8; RS_N];
    for (dst, &src) in conv.iter_mut().zip(block.iter()) {
        *dst = if dual_basis {
            tables.from_dual[usize::from(src)]
        } else {
            src
        };
    }

    let (syn, any_nonzero) = rs_compute_syndromes(tables, &conv);
    if !any_nonzero {
        return Ok(0);
    }

    let (locator, err_count) = rs_berlekamp_massey(tables, &syn)?;
    rs_chien_forney_correct(tables, &mut conv, &syn, &locator, err_count)?;

    for (dst, &src) in block.iter_mut().zip(conv.iter()) {
        *dst = if dual_basis {
            tables.to_dual[usize::from(src)]
        } else {
            src
        };
    }
    Ok(err_count)
}

/// Encodes an 892-byte VCDU into a 1020-byte interleaved (`I = 4`) RS(255, 223) payload.
pub fn rs_encode_interleaved(vcdu: &[u8; VCDU_LEN], dual_basis: bool) -> [u8; CADU_PAYLOAD_LEN] {
    let mut payload = [0u8; CADU_PAYLOAD_LEN];
    for interleave in 0..RS_INTERLEAVE {
        let mut msg = [0u8; RS_K];
        for (i, dst) in msg.iter_mut().enumerate() {
            *dst = vcdu[i * RS_INTERLEAVE + interleave];
        }
        let cw = rs_encode_block(&msg, dual_basis);
        for (i, &sym) in cw.iter().enumerate() {
            payload[i * RS_INTERLEAVE + interleave] = sym;
        }
    }
    payload
}

/// Decodes a 1020-byte interleaved (`I = 4`) RS(255, 223) payload into an 892-byte VCDU.
pub fn rs_decode_interleaved(
    payload: &mut [u8; CADU_PAYLOAD_LEN],
    dual_basis: bool,
) -> ([u8; VCDU_LEN], RsFrameStats) {
    let mut vcdu = [0u8; VCDU_LEN];
    let mut stats = RsFrameStats::default();

    for interleave in 0..RS_INTERLEAVE {
        let mut block = [0u8; RS_N];
        for (i, dst) in block.iter_mut().enumerate() {
            *dst = payload[i * RS_INTERLEAVE + interleave];
        }
        match rs_decode_block(&mut block, dual_basis) {
            Ok(errs) => {
                stats.block_errors[interleave] = Some(errs);
                stats.total_errors_corrected += errs as u32;
            }
            Err(RsError::Uncorrectable) => {
                stats.block_errors[interleave] = None;
                stats.uncorrectable_blocks += 1;
            }
        }
        for (i, &sym) in block.iter().enumerate() {
            payload[i * RS_INTERLEAVE + interleave] = sym;
        }
        for i in 0..RS_K {
            vcdu[i * RS_INTERLEAVE + interleave] = block[i];
        }
    }

    (vcdu, stats)
}

// -------------------------------------------------------------------------
// 6. CCSDS CADU / VCDU / M_PDU Framing & MSU-MR Packet Extraction
// -------------------------------------------------------------------------

/// Parsed CCSDS Version-2 VCDU / `M_PDU` frame recovered from a 1024-byte CADU.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaduFrame {
    pub vcdu_version: u8,
    pub scid: u8,
    pub vcid: u8,
    pub counter: u32,
    pub signaling: u8,
    pub mpdu_header_ptr: u16,
    pub mpdu_data: [u8; MPDU_DATA_LEN],
    pub rs_stats: RsFrameStats,
}

impl CaduFrame {
    /// Parses a VCDU byte array (`892` bytes) and attaches its RS statistics.
    pub fn from_vcdu(vcdu: &[u8; VCDU_LEN], rs_stats: RsFrameStats) -> Self {
        let vcdu_version = (vcdu[0] >> 6) & 0x03;
        let scid = ((vcdu[0] & 0x3F) << 2) | ((vcdu[1] >> 6) & 0x03);
        let vcid = vcdu[1] & 0x3F;
        let counter = (u32::from(vcdu[2]) << 16) | (u32::from(vcdu[3]) << 8) | u32::from(vcdu[4]);
        let signaling = vcdu[5];
        let mpdu_header_ptr = ((u16::from(vcdu[6]) & 0x07) << 8) | u16::from(vcdu[7]);
        let mut mpdu_data = [0u8; MPDU_DATA_LEN];
        mpdu_data.copy_from_slice(&vcdu[8..VCDU_LEN]);
        Self {
            vcdu_version,
            scid,
            vcid,
            counter,
            signaling,
            mpdu_header_ptr,
            mpdu_data,
            rs_stats,
        }
    }

    /// Serializes a VCDU frame into its 892-byte wire representation (useful for testing/loopback).
    pub fn to_vcdu(&self) -> [u8; VCDU_LEN] {
        let mut vcdu = [0u8; VCDU_LEN];
        vcdu[0] = ((self.vcdu_version & 0x03) << 6) | ((self.scid >> 2) & 0x3F);
        vcdu[1] = ((self.scid & 0x03) << 6) | (self.vcid & 0x3F);
        vcdu[2] = ((self.counter >> 16) & 0xFF) as u8;
        vcdu[3] = ((self.counter >> 8) & 0xFF) as u8;
        vcdu[4] = (self.counter & 0xFF) as u8;
        vcdu[5] = self.signaling;
        vcdu[6] = ((self.mpdu_header_ptr >> 8) & 0x07) as u8;
        vcdu[7] = (self.mpdu_header_ptr & 0xFF) as u8;
        vcdu[8..VCDU_LEN].copy_from_slice(&self.mpdu_data);
        vcdu
    }
}

/// Builds a complete 1024-byte wire CADU (ASM + PN-randomized interleaved RS(255,223) VCDU).
pub fn encode_cadu(frame: &CaduFrame, dual_basis: bool) -> [u8; CADU_LEN] {
    let vcdu = frame.to_vcdu();
    let mut payload = rs_encode_interleaved(&vcdu, dual_basis);
    ccsds_derandomize_inplace(&mut payload);
    let mut cadu = [0u8; CADU_LEN];
    cadu[..4].copy_from_slice(&SYNC_WORD_ASM_BYTES);
    cadu[4..].copy_from_slice(&payload);
    cadu
}

/// Decodes a 1024-byte CADU (strips ASM, PN de-randomizes, RS(255,223) decodes, parses VCDU).
pub fn decode_cadu(cadu: &[u8; CADU_LEN], dual_basis: bool) -> Option<CaduFrame> {
    if cadu[..4] != SYNC_WORD_ASM_BYTES {
        return None;
    }
    let mut payload = [0u8; CADU_PAYLOAD_LEN];
    payload.copy_from_slice(&cadu[4..]);
    ccsds_derandomize_inplace(&mut payload);
    let (vcdu, rs_stats) = rs_decode_interleaved(&mut payload, dual_basis);
    Some(CaduFrame::from_vcdu(&vcdu, rs_stats))
}

/// Parsed MSU-MR Space Packet extracted from VCDU `M_PDU` zones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MsuMrPacket {
    pub apid: u16,
    pub seq_flags: u8,
    pub seq_count: u16,
    pub payload: Vec<u8>,
}

impl MsuMrPacket {
    /// Returns `true` for MSU-MR imagery channel APIDs (`64..=69`).
    pub const fn is_imagery(&self) -> bool {
        self.apid >= 64 && self.apid <= 69
    }

    /// Returns `true` for APID `70` (telemetry & pass timestamps).
    pub const fn is_telemetry(&self) -> bool {
        self.apid == 70
    }

    /// Encodes this packet as a CCSDS Space Packet (6-byte primary header + payload).
    pub fn encode(&self) -> Vec<u8> {
        let len_field = self.payload.len().saturating_sub(1) as u16;
        let mut out = Vec::with_capacity(6 + self.payload.len());
        out.push(((self.apid >> 8) & 0x07) as u8);
        out.push((self.apid & 0xFF) as u8);
        out.push(((self.seq_flags & 0x03) << 6) | (((self.seq_count >> 8) & 0x3F) as u8));
        out.push((self.seq_count & 0xFF) as u8);
        out.push((len_field >> 8) as u8);
        out.push((len_field & 0xFF) as u8);
        out.extend_from_slice(&self.payload);
        out
    }
}

/// Reassembles CCSDS Space Packets (MSU-MR APIDs) across VCDU `M_PDU` boundaries.
#[derive(Debug, Default)]
pub struct MsuMrDemux {
    partial: Vec<u8>,
    last_counter: Option<u32>,
}

impl MsuMrDemux {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.partial.clear();
        self.last_counter = None;
    }

    /// Feeds a valid VCDU frame and returns all completed MSU-MR Space Packets.
    pub fn push_cadu(&mut self, frame: &CaduFrame) -> Vec<MsuMrPacket> {
        if !frame.rs_stats.is_valid() || frame.vcid == 63 {
            return Vec::new();
        }
        // Reset partial reassembly buffer if VCDU counter skips
        if let Some(prev) = self.last_counter {
            if frame.counter != (prev.wrapping_add(1) & 0x00FF_FFFF) {
                self.partial.clear();
            }
        }
        self.last_counter = Some(frame.counter);

        let fhp = usize::from(frame.mpdu_header_ptr);
        if fhp == 0x7FE {
            return Vec::new();
        }

        if fhp == 0x7FF {
            // Continuation only, no new packet starts here
            if !self.partial.is_empty() {
                self.partial.extend_from_slice(&frame.mpdu_data);
                if self.partial.len() > 6 + 65_536 {
                    self.partial.clear();
                }
            }
        } else if fhp < MPDU_DATA_LEN {
            if !self.partial.is_empty() {
                self.partial.extend_from_slice(&frame.mpdu_data[..fhp]);
                let completed = self.drain_complete_packets();
                self.partial.clear();
                self.partial.extend_from_slice(&frame.mpdu_data[fhp..]);
                let mut packets = completed;
                packets.extend(self.drain_complete_packets());
                return packets;
            }
            self.partial.extend_from_slice(&frame.mpdu_data[fhp..]);
        } else {
            return Vec::new();
        }

        self.drain_complete_packets()
    }

    fn drain_complete_packets(&mut self) -> Vec<MsuMrPacket> {
        let mut out = Vec::new();
        while self.partial.len() >= 6 {
            let apid = ((u16::from(self.partial[0]) & 0x07) << 8) | u16::from(self.partial[1]);
            let seq_flags = (self.partial[2] >> 6) & 0x03;
            let seq_count = ((u16::from(self.partial[2]) & 0x3F) << 8) | u16::from(self.partial[3]);
            let data_len = ((usize::from(self.partial[4]) << 8) | usize::from(self.partial[5])) + 1;
            let total_len = 6 + data_len;
            if self.partial.len() < total_len {
                break;
            }
            let payload = self.partial[6..total_len].to_vec();
            self.partial.drain(0..total_len);
            if apid != 2047 {
                out.push(MsuMrPacket {
                    apid,
                    seq_flags,
                    seq_count,
                    payload,
                });
            }
        }
        out
    }
}

// -------------------------------------------------------------------------
// 7. Progressive SIMG Tile Hook & Bow-Tie Geometric Rectification
// -------------------------------------------------------------------------

/// Applies across-track tangent / bow-tie projection rectification to a scanline.
///
/// Resamples a raw line of width `src_width` across satellite scan half-angle
/// `max_scan_rad` (Meteor-M2 MSU-MR swath half-angle is ~0.95 rad / ~54.5°).
pub fn rectify_swath_row(
    row: &[u8],
    channels: usize,
    dst_width: usize,
    max_scan_rad: f64,
) -> Vec<u8> {
    if row.is_empty()
        || channels == 0
        || dst_width == 0
        || !max_scan_rad.is_finite()
        || max_scan_rad <= 0.0
        || max_scan_rad >= std::f64::consts::FRAC_PI_2
    {
        return Vec::new();
    }
    let Some(out_len) = dst_width.checked_mul(channels) else {
        return Vec::new();
    };
    let src_width = row.len() / channels;
    if src_width < 2 {
        return row.to_vec();
    }
    let half_src = (src_width - 1) as f64 * 0.5;
    let half_dst = (dst_width - 1) as f64 * 0.5;
    let max_tan = max_scan_rad.tan().max(1e-6);

    let mut out = vec![0u8; out_len];
    for x in 0..dst_width {
        let norm_ground = if half_dst > 0.0 {
            (x as f64 - half_dst) / half_dst
        } else {
            0.0
        };
        let scan_angle = (norm_ground * max_tan).atan();
        let src_x =
            ((scan_angle / max_scan_rad) * half_src + half_src).clamp(0.0, (src_width - 1) as f64);
        let x0 = src_x.floor() as usize;
        let x1 = (x0 + 1).min(src_width - 1);
        let frac = (src_x - x0 as f64) as f32;
        for ch in 0..channels {
            let p0 = f32::from(row[x0 * channels + ch]);
            let p1 = f32::from(row[x1 * channels + ch]);
            out[x * channels + ch] = (p0 + frac * (p1 - p0)).round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

/// Progressive `SIMG` tile assembler for MSU-MR imagery strips.
///
/// Accumulates decoded channel rows and emits wire-compatible `cq_protocol::SimgFrame`
/// payloads (32-byte little-endian header matching `CQ Studio`).
#[derive(Debug)]
pub struct SimgTileAssembler {
    width: u32,
    strip_rows: u32,
    channels: u16,
    next_row_index: u32,
    seq: u32,
    pending_pixels: Vec<u8>,
    pending_rows: u32,
}

impl SimgTileAssembler {
    pub fn new(width: u32, strip_rows: u32, channels: u16) -> Self {
        Self {
            width,
            strip_rows: strip_rows.max(1),
            channels: channels.max(1),
            next_row_index: 0,
            seq: 0,
            pending_pixels: Vec::new(),
            pending_rows: 0,
        }
    }

    pub fn reset(&mut self) {
        self.next_row_index = 0;
        self.seq = 0;
        self.pending_pixels.clear();
        self.pending_rows = 0;
    }

    /// Pushes one scanline row and emits a `SimgFrame` whenever `strip_rows` accumulate.
    pub fn push_row(&mut self, row: &[u8], timestamp_ms: u64) -> Option<SimgFrame> {
        let expected = (self.width as usize).checked_mul(usize::from(self.channels))?;
        if row.len() != expected {
            return None;
        }
        self.pending_pixels.extend_from_slice(row);
        self.pending_rows += 1;
        if self.pending_rows >= self.strip_rows {
            Some(self.emit_pending(timestamp_ms, 0))
        } else {
            None
        }
    }

    /// Flushes any partial strip with `SimgFrame::FLAG_FINAL_TILE` set.
    pub fn finalize(&mut self, timestamp_ms: u64) -> Option<SimgFrame> {
        if self.pending_rows == 0 {
            return None;
        }
        Some(self.emit_pending(timestamp_ms, SimgFrame::FLAG_FINAL_TILE))
    }

    /// Encodes a `SimgFrame` into wire-compatible `SIMG` bytes.
    pub fn encode_simg_bytes(frame: &SimgFrame) -> Option<Vec<u8>> {
        frame.encode().ok()
    }

    fn emit_pending(&mut self, timestamp_ms: u64, flags: u16) -> SimgFrame {
        let frame = SimgFrame {
            width: self.width,
            row_index: self.next_row_index,
            row_count: self.pending_rows,
            channels: self.channels,
            flags,
            seq: self.seq,
            timestamp_ms,
            pixels: std::mem::take(&mut self.pending_pixels),
        };
        self.next_row_index += self.pending_rows;
        self.pending_rows = 0;
        self.seq += 1;
        frame
    }
}

// -------------------------------------------------------------------------
// 8. End-to-End Streaming Meteor-M2 LRPT Decoder
// -------------------------------------------------------------------------

/// Cumulative diagnostics reported by [`MeteorLrptDecoder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MeteorLrptStats {
    pub cadus_valid: u64,
    pub cadus_uncorrectable: u64,
    pub rs_errors_corrected: u64,
    pub packets_extracted: u64,
    pub simg_tiles_emitted: u64,
}

/// Complete Meteor-M2 LRPT streaming decoder wired into `DecoderRegistry`.
pub struct MeteorLrptDecoder {
    spec: DecoderSpec,
    symbol_rate: SymbolRate,
    dual_basis: bool,
    demod: Option<OqpskDemodulator>,
    viterbi: ViterbiDecoder,
    demux: MsuMrDemux,
    simg: SimgTileAssembler,
    locked_ambiguity: Option<(PhaseAmbiguity, bool)>,
    bit_buf: Vec<u8>,
    stats: MeteorLrptStats,
    elapsed_sec: f64,
}

impl MeteorLrptDecoder {
    pub fn new(spec: DecoderSpec) -> Self {
        Self::with_options(spec, SymbolRate::Rate72k, true)
    }

    pub fn with_options(spec: DecoderSpec, symbol_rate: SymbolRate, dual_basis: bool) -> Self {
        Self {
            spec,
            symbol_rate,
            dual_basis,
            demod: None,
            viterbi: ViterbiDecoder::new(),
            demux: MsuMrDemux::new(),
            simg: SimgTileAssembler::new(MSU_MR_WIDTH, MSU_MR_STRIP_ROWS, 1),
            locked_ambiguity: None,
            bit_buf: Vec::new(),
            stats: MeteorLrptStats::default(),
            elapsed_sec: 0.0,
        }
    }

    pub fn stats(&self) -> MeteorLrptStats {
        self.stats
    }

    pub fn symbol_rate(&self) -> SymbolRate {
        self.symbol_rate
    }

    /// Processes already-demodulated soft `(I, Q)` symbol pairs (`i8` LLRs) end-to-end
    /// through ambiguity resolution, K=7 Viterbi, ASM sync, PN de-randomization,
    /// interleaved RS(255, 223), CADU parsing, and MSU-MR packet extraction.
    pub fn process_soft_symbols(
        &mut self,
        soft_pairs: &[(i8, i8)],
    ) -> (Vec<CaduFrame>, Vec<MsuMrPacket>) {
        if soft_pairs.is_empty() {
            return (Vec::new(), Vec::new());
        }

        if self.locked_ambiguity.is_none() {
            if let Some(m) = resolve_phase_ambiguity(soft_pairs, 4) {
                self.locked_ambiguity = Some((m.ambiguity, m.inverted));
                self.viterbi.reset();
            } else {
                return (Vec::new(), Vec::new());
            }
        }

        let (amb, inv) = self
            .locked_ambiguity
            .unwrap_or((PhaseAmbiguity::Deg0, false));
        let transformed: Vec<(i8, i8)> = soft_pairs
            .iter()
            .map(|&(i, q)| amb.apply_i8(i, q))
            .collect();
        let mut bits = self.viterbi.decode_soft_bits(&transformed);
        if inv {
            for b in &mut bits {
                *b ^= 1;
            }
        }
        self.bit_buf.extend_from_slice(&bits);
        self.drain_cadus()
    }

    /// Flushes the Viterbi traceback buffer and drains any remaining complete CADUs.
    pub fn flush_soft_symbols(&mut self) -> (Vec<CaduFrame>, Vec<MsuMrPacket>) {
        let Some((_, inv)) = self.locked_ambiguity else {
            return (Vec::new(), Vec::new());
        };
        let mut bits = self.viterbi.flush();
        if inv {
            for b in &mut bits {
                *b ^= 1;
            }
        }
        self.bit_buf.extend_from_slice(&bits);
        self.drain_cadus()
    }

    /// Ingests an MSU-MR imagery row into the progressive `SIMG` tile hook.
    pub fn push_image_row(&mut self, row: &[u8], timestamp_ms: u64) -> Option<SimgFrame> {
        let tile = self.simg.push_row(row, timestamp_ms)?;
        self.stats.simg_tiles_emitted += 1;
        Some(tile)
    }

    /// Flushes the final partial `SIMG` strip with `FLAG_FINAL_TILE`.
    pub fn finalize_image(&mut self, timestamp_ms: u64) -> Option<SimgFrame> {
        let tile = self.simg.finalize(timestamp_ms)?;
        self.stats.simg_tiles_emitted += 1;
        Some(tile)
    }

    fn drain_cadus(&mut self) -> (Vec<CaduFrame>, Vec<MsuMrPacket>) {
        let cadu_bits = CADU_LEN * 8;
        let mut cadus = Vec::new();
        let mut packets = Vec::new();

        while self.bit_buf.len() >= cadu_bits {
            let Some((off, dist)) = find_asm_in_bits(&self.bit_buf) else {
                break;
            };
            if dist > 4 {
                // Keep last 31 bits so a split ASM is not missed
                let drop = self.bit_buf.len().saturating_sub(31);
                self.bit_buf.drain(0..drop);
                break;
            }
            if off > 0 {
                self.bit_buf.drain(0..off);
            }
            if self.bit_buf.len() < cadu_bits {
                break;
            }
            let packed = pack_bits_msb(&self.bit_buf[..cadu_bits]);
            self.bit_buf.drain(0..cadu_bits);

            let Ok(mut cadu_bytes) = <[u8; CADU_LEN]>::try_from(packed.as_slice()) else {
                continue;
            };
            // Normalize ASM bytes if recovered within Hamming tolerance
            cadu_bytes[..4].copy_from_slice(&SYNC_WORD_ASM_BYTES);

            if let Some(frame) = decode_cadu(&cadu_bytes, self.dual_basis) {
                self.stats.rs_errors_corrected += u64::from(frame.rs_stats.total_errors_corrected);
                if frame.rs_stats.is_valid() {
                    self.stats.cadus_valid += 1;
                    let pkts = self.demux.push_cadu(&frame);
                    self.stats.packets_extracted += pkts.len() as u64;
                    packets.extend(pkts);
                } else {
                    self.stats.cadus_uncorrectable += 1;
                }
                cadus.push(frame);
            }
        }

        (cadus, packets)
    }
}

impl StreamingDecoder for MeteorLrptDecoder {
    fn spec(&self) -> &DecoderSpec {
        &self.spec
    }

    fn push_audio_or_iq(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<DecodedEvent> {
        let count = samples.len() / 2;
        if count == 0 || sample_rate_hz < self.symbol_rate.baud() as u32 {
            return Vec::new();
        }
        let ts = self.elapsed_sec;
        self.elapsed_sec += count as f64 / f64::from(sample_rate_hz);

        let needs_init = self
            .demod
            .as_ref()
            .is_none_or(|d| d.config.sample_rate_hz != sample_rate_hz);
        if needs_init {
            self.demod = Some(OqpskDemodulator::new(OqpskDemodConfig {
                sample_rate_hz,
                symbol_rate: self.symbol_rate,
                ..OqpskDemodConfig::default()
            }));
        }

        let Some(demod) = self.demod.as_mut() else {
            return Vec::new();
        };
        let raw_syms = demod.push_iq(samples);
        let soft = OqpskDemodulator::quantize_soft_symbols(&raw_syms, 96.0);
        let (cadus, packets) = self.process_soft_symbols(&soft);

        let mut events = Vec::with_capacity(cadus.len());
        // A frame Reed-Solomon could not repair is noise with a sync word; `stats` counts it.
        for frame in cadus.into_iter().filter(|f| f.rs_stats.is_valid()) {
            events.push(DecodedEvent {
                decoder_id: self.spec.id.to_string(),
                timestamp_utc: format!("{ts:.3}s"),
                freq_hz: self.spec.default_freq_r1_hz,
                snr_db_x10: None,
                payload: serde_json::json!({
                    "kind": "cadu",
                    "scid": frame.scid,
                    "vcid": frame.vcid,
                    "counter": frame.counter,
                    "rs_valid": frame.rs_stats.is_valid(),
                    "rs_errors_corrected": frame.rs_stats.total_errors_corrected,
                    "rs_uncorrectable_blocks": frame.rs_stats.uncorrectable_blocks,
                    "packets_in_chunk": packets.len(),
                }),
            });
        }
        events
    }

    fn reset(&mut self) {
        if let Some(d) = self.demod.as_mut() {
            d.reset();
        }
        self.viterbi.reset();
        self.demux.reset();
        self.simg.reset();
        self.locked_ambiguity = None;
        self.bit_buf.clear();
        self.stats = MeteorLrptStats::default();
        self.elapsed_sec = 0.0;
    }
}
