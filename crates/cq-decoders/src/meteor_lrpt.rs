//! Meteor-M2 LRPT decoder: OQPSK IQ to CCSDS frames and MSU-MR packets.
//!
//! Signal format of Meteor-M N2-3 and N2-4, checked against a recorded pass:
//! - OQPSK, RRC roll-off 0.5, 72 kbaud; or 80 kbaud with a convolutional interleaver.
//! - CADU → NRZ-M → rate-1/2 K=7 convolutional code (G1 = `0o171` first, G2 = `0o133`, no inversion).
//! - CADU: marker `0x1ACFFC1D` + 1020 bytes, randomized with the CCSDS PN sequence, RS(255, 223)
//!   interleaved by 4. The symbols use the *conventional* basis, not the CCSDS dual basis.
//! - VCDU: 6-byte header, 2-byte insert zone, 2-byte `M_PDU` header, 882 bytes of space packets.
//!   The imager is on VCID 5: APIDs `64..=69` are images, 70 is telemetry.
//!
//! Streams without NRZ-M or with dual-basis symbols are recognized too. Image decompression is not
//! implemented: the decoder stops at packets.
//!
//! See `tests/fixtures/meteor/README.md` for what is verified on a real signal and what is not.

mod oqpsk;
mod sync;

use std::sync::OnceLock;

use cq_protocol::SimgFrame;
use serde::{Deserialize, Serialize};

use crate::{DecodedEvent, DecoderSpec, StreamingDecoder};

pub use oqpsk::{
    oqpsk_modulate_symbols, rrc_taps, OqpskDemodConfig, OqpskDemodulator, SymbolRate, RRC_ALPHA,
};
use sync::{Deinterleaver, Framer};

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
/// VCDU insert zone length in bytes, between the primary header and the `M_PDU`.
pub const VCDU_INSERT_LEN: usize = 2;
/// `M_PDU` packet zone length in bytes (`892 - 10 = 882`).
pub const MPDU_DATA_LEN: usize = VCDU_LEN - VCDU_HEADER_LEN - VCDU_INSERT_LEN - MPDU_HEADER_LEN;
const MPDU_START: usize = VCDU_HEADER_LEN + VCDU_INSERT_LEN;
/// Virtual channel of the MSU-MR imager.
pub const MSU_MR_VCID: u8 = 5;

/// CCSDS K=7 rate-1/2 generator polynomial `G1` (LSB = newest input bit; bit-reversal of `0o171`).
pub const CONV_G1: u8 = 0x4F;
/// CCSDS K=7 rate-1/2 generator polynomial `G2` (LSB = newest input bit; bit-reversal of `0o133`).
pub const CONV_G2: u8 = 0x6D;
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

// -------------------------------------------------------------------------
// 1. Channel coding
// -------------------------------------------------------------------------

/// Parity output `(g1_bit, g2_bit)` for a 7-bit shift register state.
fn conv_parity(sr: u8) -> (u8, u8) {
    let g1 = ((sr & CONV_G1).count_ones() & 1) as u8;
    let g2 = ((sr & CONV_G2).count_ones() & 1) as u8;
    (g1, g2)
}

/// Encodes bits with the K=7 code from the all-zero state.
fn conv_encode_bits(bits: impl Iterator<Item = u8>) -> impl Iterator<Item = (u8, u8)> {
    bits.scan(0u8, |sr, bit| {
        *sr = ((*sr << 1) | bit) & 0x7F;
        Some(conv_parity(*sr))
    })
}

/// Encodes MSB-first bytes with CCSDS rate-1/2 K=7 convolutional code (`G1=0x4F, G2=0x6D`).
///
/// Emits soft bipolar symbol pairs `(c1, c2)` where bit `0 -> -127` and bit `1 -> +127`.
pub fn conv_encode_bytes(data: &[u8], c2_inverted: bool, tail_bits: usize) -> Vec<(i8, i8)> {
    let level = |bit: u8| if bit == 1 { 127 } else { -127 };
    let bits = data
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |k| (byte >> k) & 1))
        .chain(std::iter::repeat_n(0, tail_bits));
    conv_encode_bits(bits)
        .map(|(g1, g2)| (level(g1), level(g2 ^ u8::from(c2_inverted))))
        .collect()
}

/// NRZ-M encodes MSB-first bytes: a 1 toggles the output, a 0 keeps it.
pub fn nrzm_encode_bytes(data: &[u8]) -> Vec<u8> {
    let mut last = 0u8;
    data.iter()
        .map(|byte| {
            (0..8).rev().fold(0u8, |out, k| {
                last ^= (byte >> k) & 1;
                (out << 1) | last
            })
        })
        .collect()
}

// -------------------------------------------------------------------------
// 2. CCSDS PN De-randomizer (x^8 + x^7 + x^5 + x^3 + 1)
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
// 3. Reed-Solomon RS(255, 223) Dual-Basis & Interleaved (I = 4)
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
// 4. CCSDS CADU / VCDU / M_PDU Framing & MSU-MR Packet Extraction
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
        let mpdu_header_ptr =
            ((u16::from(vcdu[MPDU_START]) & 0x07) << 8) | u16::from(vcdu[MPDU_START + 1]);
        let mut mpdu_data = [0u8; MPDU_DATA_LEN];
        mpdu_data.copy_from_slice(&vcdu[MPDU_START + MPDU_HEADER_LEN..]);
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

    /// Serializes a VCDU frame into its 892-byte wire representation, with an all-zero insert zone.
    pub fn to_vcdu(&self) -> [u8; VCDU_LEN] {
        let mut vcdu = [0u8; VCDU_LEN];
        vcdu[0] = ((self.vcdu_version & 0x03) << 6) | ((self.scid >> 2) & 0x3F);
        vcdu[1] = ((self.scid & 0x03) << 6) | (self.vcid & 0x3F);
        vcdu[2] = ((self.counter >> 16) & 0xFF) as u8;
        vcdu[3] = ((self.counter >> 8) & 0xFF) as u8;
        vcdu[4] = (self.counter & 0xFF) as u8;
        vcdu[5] = self.signaling;
        vcdu[MPDU_START] = ((self.mpdu_header_ptr >> 8) & 0x07) as u8;
        vcdu[MPDU_START + 1] = (self.mpdu_header_ptr & 0xFF) as u8;
        vcdu[MPDU_START + MPDU_HEADER_LEN..].copy_from_slice(&self.mpdu_data);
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
        if !frame.rs_stats.is_valid() || frame.vcid != MSU_MR_VCID {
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
// 5. Progressive SIMG Tile Hook & Bow-Tie Geometric Rectification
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
// 6. End-to-End Streaming Meteor-M2 LRPT Decoder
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
    symbol_rate: Option<SymbolRate>,
    /// Reed-Solomon symbol basis of the last good frame, tried first on the next.
    dual_basis: bool,
    demod: Option<OqpskDemodulator>,
    deinterleaver: Option<Deinterleaver>,
    framer: Framer,
    demux: MsuMrDemux,
    simg: SimgTileAssembler,
    stats: MeteorLrptStats,
    elapsed_sec: f64,
}

impl MeteorLrptDecoder {
    /// Decoder that detects the symbol rate.
    pub fn new(spec: DecoderSpec) -> Self {
        Self::with_symbol_rate(spec, None)
    }

    pub fn with_symbol_rate(spec: DecoderSpec, symbol_rate: Option<SymbolRate>) -> Self {
        Self {
            spec,
            symbol_rate,
            dual_basis: false,
            demod: None,
            deinterleaver: None,
            framer: Framer::new(),
            demux: MsuMrDemux::new(),
            simg: SimgTileAssembler::new(MSU_MR_WIDTH, MSU_MR_STRIP_ROWS, 1),
            stats: MeteorLrptStats::default(),
            elapsed_sec: 0.0,
        }
    }

    pub fn stats(&self) -> MeteorLrptStats {
        self.stats
    }

    /// Symbol rate of the signal being tracked.
    pub fn symbol_rate(&self) -> Option<SymbolRate> {
        self.demod.as_ref().and_then(OqpskDemodulator::symbol_rate)
    }

    /// Decodes soft `(I, Q)` symbol pairs that need no deinterleaving.
    ///
    /// Frames Reed-Solomon could not repair are returned too, when their marker was unmistakable.
    pub fn process_soft_symbols(
        &mut self,
        soft_pairs: &[(i8, i8)],
    ) -> (Vec<CaduFrame>, Vec<MsuMrPacket>) {
        let serial: Vec<i8> = soft_pairs.iter().flat_map(|&(i, q)| [i, q]).collect();
        self.framer.push(&serial);
        self.drain_cadus(false)
    }

    /// Decodes the last frame, whose end the decoder was still waiting to confirm.
    pub fn flush_soft_symbols(&mut self) -> (Vec<CaduFrame>, Vec<MsuMrPacket>) {
        self.drain_cadus(true)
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

    fn drain_cadus(&mut self, end_of_stream: bool) -> (Vec<CaduFrame>, Vec<MsuMrPacket>) {
        /// Marker correlation that noise practically never reaches.
        const UNMISTAKABLE: f32 = 0.85;
        /// Of 25 marker bits after the Viterbi decoder. Reed-Solomon alone does not reject
        /// everything that is not a frame: silence and bare carriers decode to patterns, such as
        /// the PN sequence itself, that are codewords.
        const MAX_MARKER_ERRORS: u32 = 3;
        let Self {
            framer,
            demux,
            stats,
            dual_basis,
            ..
        } = self;
        let mut cadus = Vec::new();
        let mut packets = Vec::new();
        framer.drain(end_of_stream, |candidate| {
            if candidate.marker_errors > MAX_MARKER_ERRORS {
                return false;
            }
            let mut decoded = None;
            for basis in [*dual_basis, !*dual_basis] {
                let frame = decode_cadu(&candidate.cadu, basis);
                if frame.as_ref().is_some_and(|f| f.rs_stats.is_valid()) {
                    *dual_basis = basis;
                    decoded = frame;
                    break;
                }
                decoded = decoded.or(frame);
            }
            let Some(frame) = decoded else {
                return false;
            };
            let valid = frame.rs_stats.is_valid();
            if valid {
                stats.cadus_valid += 1;
                stats.rs_errors_corrected += u64::from(frame.rs_stats.total_errors_corrected);
                let found = demux.push_cadu(&frame);
                stats.packets_extracted += found.len() as u64;
                packets.extend(found);
            } else if candidate.score >= UNMISTAKABLE {
                stats.cadus_uncorrectable += 1;
            } else {
                return false;
            }
            cadus.push(frame);
            valid
        });
        (cadus, packets)
    }

    /// Decodes soft bits from [`OqpskDemodulator`], deinterleaving them at 80 kbaud.
    pub fn process_serial(
        &mut self,
        soft: &[f32],
        rate: Option<SymbolRate>,
        end_of_stream: bool,
    ) -> (Vec<CaduFrame>, Vec<MsuMrPacket>) {
        // Leaves room for noise 2.5 times the signal before clipping.
        let soft = OqpskDemodulator::quantize_soft_bits(soft, 50.0);
        if rate == Some(SymbolRate::Rate80k) {
            let mut ordered = Vec::new();
            self.deinterleaver
                .get_or_insert_with(Deinterleaver::new)
                .push(&soft, &mut ordered);
            self.framer.push(&ordered);
        } else {
            self.deinterleaver = None;
            self.framer.push(&soft);
        }
        self.drain_cadus(end_of_stream)
    }

    fn events(&mut self, soft: &[f32], end_of_stream: bool) -> Vec<DecodedEvent> {
        let rate = self.symbol_rate();
        let (cadus, packets) = self.process_serial(soft, rate, end_of_stream);
        // A frame Reed-Solomon could not repair is noise with a sync word; `stats` counts it.
        cadus
            .iter()
            .filter(|f| f.rs_stats.is_valid())
            .map(|frame| DecodedEvent {
                decoder_id: self.spec.id.to_string(),
                timestamp_utc: format!("{:.3}s", self.elapsed_sec),
                freq_hz: self.spec.default_freq_r1_hz,
                snr_db_x10: None,
                payload: serde_json::json!({
                    "kind": "cadu",
                    "scid": frame.scid,
                    "vcid": frame.vcid,
                    "counter": frame.counter,
                    "rs_valid": true,
                    "rs_errors_corrected": frame.rs_stats.total_errors_corrected,
                    "rs_uncorrectable_blocks": 0,
                    "packets_in_chunk": packets.len(),
                    "symbol_rate": rate.map(SymbolRate::baud),
                }),
            })
            .collect()
    }
}

impl StreamingDecoder for MeteorLrptDecoder {
    fn spec(&self) -> &DecoderSpec {
        &self.spec
    }

    fn push_audio_or_iq(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<DecodedEvent> {
        if samples.len() < 2 || sample_rate_hz == 0 {
            return Vec::new();
        }
        if self
            .demod
            .as_ref()
            .is_none_or(|d| d.config().sample_rate_hz != sample_rate_hz)
        {
            self.demod = Some(OqpskDemodulator::new(OqpskDemodConfig {
                sample_rate_hz,
                symbol_rate: self.symbol_rate,
                ..OqpskDemodConfig::default()
            }));
        }
        let soft = self
            .demod
            .as_mut()
            .map_or_else(Vec::new, |d| d.push_iq(samples));
        let events = self.events(&soft, false);
        self.elapsed_sec += (samples.len() / 2) as f64 / f64::from(sample_rate_hz);
        events
    }

    fn flush_events(&mut self) -> Vec<DecodedEvent> {
        let soft = self
            .demod
            .as_mut()
            .map_or_else(Vec::new, OqpskDemodulator::flush);
        self.events(&soft, true)
    }

    fn reset(&mut self) {
        *self = Self::with_symbol_rate(self.spec.clone(), self.symbol_rate);
    }
}
