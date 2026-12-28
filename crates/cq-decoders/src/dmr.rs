//! Clean-room DMR Tier II (ETSI TS 102 361-1) streaming decoder.
//!
//! Verified against deterministic synthetic RF fixtures (`DecoderStatus::Experimental`):
//! - 4800 baud 4FSK symbol slicing (`+3/+1/-1/-3` -> Gray dibits `01/00/10/11`).
//! - Canonical 48-bit BS/MS voice and data sync word correlator (Hamming distance `<= 2`).
//! - BS outbound CACH TACT extraction with Hamming(7,4,3) single-bit error correction.
//! - Slot Type Golay(20,8) FEC decoding (color code `0..=15` and data type).
//! - BPTC(196,96) de-interleaving and iterative row/column Hamming(15,11) / (13,9) FEC.
//! - CRC-CCITT-16 validation for CSBK (`0xA5A5`), MBC Header (`0xAAAA`), and Data Header
//!   (`0xCCCC`), plus Reed-Solomon(12,9) over `GF(2^8)` validation for Voice LC Header
//!   (`0x969696`) and Terminator with LC (`0x999999`).
//!
//! Does **not** decode AMBE+2 voice. Off-air parity rests on one hotspot capture\n//! (`docs/qa/REAL_RECORDINGS.md`).

use crate::{DecodedEvent, DecoderSpec, StreamingDecoder};

/// DMR symbol rate (4800 symbols/sec, 9600 bps raw).
pub const SYMBOL_RATE_HZ: f64 = 4_800.0;
/// Length of a DMR sync pattern in bits (24 dibits = 48 bits).
pub const SYNC_BITS: usize = 48;
/// Length of a standard DMR burst in dibits (264 bits = 132 dibits).
pub const BURST_DIBITS: usize = 132;
/// Length of a BS outbound CACH field in dibits (24 bits = 12 dibits).
pub const CACH_DIBITS: usize = 12;

const SYNC_MASK: u64 = 0xFFFF_FFFF_FFFF;
const DEFAULT_MAX_SYNC_DIST: u32 = 2;
/// Dibits of a burst received up to the end of its sync field: payload, slot type, sync.
const LEFT_DIBITS: usize = 49 + 5 + 24;
/// Dibits that follow the sync field: slot type, payload.
const RIGHT_DIBITS: usize = 5 + 49;
/// Without a sync word for this long (2 s), the polarity of the last transmission is forgotten.
const POLARITY_HOLD_DIBITS: usize = 9_600;

/// ETSI TS 102 361-1 Table 9.2 sync patterns (48-bit MSB-first).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DmrSyncKind {
    BsData,
    BsVoice,
    MsData,
    MsVoice,
}

impl DmrSyncKind {
    pub const ALL: [(Self, u64); 4] = [
        (Self::BsData, 0xDFF5_7D75_DF5D),
        (Self::BsVoice, 0x755F_D7DF_75F7),
        (Self::MsData, 0xD5D7_F77F_D757),
        (Self::MsVoice, 0x7F7D_5DD5_7DFD),
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BsData => "bs_data",
            Self::BsVoice => "bs_voice",
            Self::MsData => "ms_data",
            Self::MsVoice => "ms_voice",
        }
    }

    pub const fn is_data(self) -> bool {
        matches!(self, Self::BsData | Self::MsData)
    }

    /// The pattern an FM-inverted receiver reads instead: data and voice sync of one source are
    /// symbol-wise complements (ETSI TS 102 361-1 §9.1.1).
    #[must_use]
    pub const fn complement(self) -> Self {
        match self {
            Self::BsData => Self::BsVoice,
            Self::BsVoice => Self::BsData,
            Self::MsData => Self::MsVoice,
            Self::MsVoice => Self::MsData,
        }
    }

    #[must_use]
    pub const fn pattern(self) -> u64 {
        Self::ALL[self as usize].1
    }

    pub const fn is_bs(self) -> bool {
        matches!(self, Self::BsData | Self::BsVoice)
    }
}

/// ETSI TS 102 361-1 Table 9.3 Slot Type data types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DmrDataType {
    PiHeader,
    VoiceLcHeader,
    TerminatorLc,
    Csbk,
    MbcHeader,
    MbcContinuation,
    DataHeader,
    Rate12Data,
    Rate34Data,
    Idle,
    Rate1Data,
    Usbd,
    Unknown(u8),
}

impl DmrDataType {
    pub const fn from_code(code: u8) -> Self {
        match code & 0x0F {
            0x0 => Self::PiHeader,
            0x1 => Self::VoiceLcHeader,
            0x2 => Self::TerminatorLc,
            0x3 => Self::Csbk,
            0x4 => Self::MbcHeader,
            0x5 => Self::MbcContinuation,
            0x6 => Self::DataHeader,
            0x7 => Self::Rate12Data,
            0x8 => Self::Rate34Data,
            0x9 => Self::Idle,
            0xA => Self::Rate1Data,
            0xB => Self::Usbd,
            other => Self::Unknown(other),
        }
    }

    pub const fn code(self) -> u8 {
        match self {
            Self::PiHeader => 0x0,
            Self::VoiceLcHeader => 0x1,
            Self::TerminatorLc => 0x2,
            Self::Csbk => 0x3,
            Self::MbcHeader => 0x4,
            Self::MbcContinuation => 0x5,
            Self::DataHeader => 0x6,
            Self::Rate12Data => 0x7,
            Self::Rate34Data => 0x8,
            Self::Idle => 0x9,
            Self::Rate1Data => 0xA,
            Self::Usbd => 0xB,
            Self::Unknown(c) => c & 0x0F,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PiHeader => "pi_header",
            Self::VoiceLcHeader => "voice_lc_header",
            Self::TerminatorLc => "terminator_lc",
            Self::Csbk => "csbk",
            Self::MbcHeader => "mbc_header",
            Self::MbcContinuation => "mbc_continuation",
            Self::DataHeader => "data_header",
            Self::Rate12Data => "rate_1_2_data",
            Self::Rate34Data => "rate_3_4_data",
            Self::Idle => "idle",
            Self::Rate1Data => "rate_1_data",
            Self::Usbd => "usbd",
            Self::Unknown(_) => "unknown",
        }
    }
}

/// Decoded BS outbound CACH TACT fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CachTact {
    /// Access Type (0 = idle, 1 = busy).
    pub at: u8,
    /// TDMA Channel (0 = slot 1, 1 = slot 2).
    pub tc: u8,
    /// Link Control Start/Stop indicator (2 bits).
    pub lcss: u8,
    pub corrected_errors: u32,
}

/// Decoded DMR Slot Type (from Golay(20,8)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotType {
    pub color_code: u8,
    pub data_type: DmrDataType,
    pub corrected_errors: u32,
}

/// Decoded Control Signalling Block (CSBK).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DmrCsbk {
    pub lb: bool,
    pub pf: bool,
    pub opcode: u8,
    pub fid: u8,
    pub data: [u8; 8],
}

/// Decoded Voice Full Link Control (LC Header / Terminator with LC).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DmrLinkControl {
    pub pf: bool,
    pub flco: u8,
    pub fid: u8,
    pub service_options: u8,
    pub dst_id: u32,
    pub src_id: u32,
}

/// Decoded DMR burst.
#[derive(Debug, Clone, PartialEq)]
pub struct DmrBurst {
    pub sync_kind: DmrSyncKind,
    pub sync_hamming_dist: u32,
    pub cach: Option<CachTact>,
    pub slot_type: Option<SlotType>,
    pub bptc_errors: Option<u32>,
    pub payload_bytes: Option<[u8; 12]>,
    pub crc_valid: Option<bool>,
    pub csbk: Option<DmrCsbk>,
    pub link_control: Option<DmrLinkControl>,
    pub snr_db: f32,
    /// Whether the FM deviation is inverted with respect to Table 10.3, once a checksum has
    /// shown which way round the transmission is. `None` until then.
    pub inverted: Option<bool>,
}

/// Slices a normalized 4FSK discriminator sample into a 2-bit Gray-coded dibit.
#[inline]
pub fn slice_dibit(sample: f32) -> u8 {
    if sample >= 0.5 {
        0b01 // +3 deviation
    } else if sample >= 0.0 {
        0b00 // +1 deviation
    } else if sample >= -0.5 {
        0b10 // -1 deviation
    } else {
        0b11 // -3 deviation
    }
}

/// Maps a 2-bit Gray-coded dibit back to its nominal normalized 4FSK symbol level.
#[inline]
pub const fn dibit_to_symbol(dibit: u8) -> f32 {
    match dibit & 0x03 {
        0b01 => 0.75,
        0b00 => 0.25,
        0b10 => -0.25,
        _ => -0.75,
    }
}

/// Matches a 48-bit word against ETSI DMR Tier II sync patterns within `max_dist`.
pub fn match_sync(word48: u64, max_dist: u32) -> Option<(DmrSyncKind, u32)> {
    let masked = word48 & SYNC_MASK;
    let mut best: Option<(DmrSyncKind, u32)> = None;
    for &(kind, pat) in &DmrSyncKind::ALL {
        let dist = (masked ^ pat).count_ones();
        if dist <= max_dist && best.is_none_or(|(_, d)| dist < d) {
            best = Some((kind, dist));
        }
    }
    best
}

// ---------------------------------------------------------------------------
// CACH TACT Hamming(7, 4, 3) (ETSI TS 102 361-1 §7.1.3 & §B.3.3)
// ---------------------------------------------------------------------------

/// Bit indices of the 7 TACT bits inside the 24-bit BS outbound CACH (MSB = 0).
const TACT_POSITIONS: [usize; 7] = [0, 4, 8, 12, 14, 18, 22];

/// Encodes CACH TACT fields (`at`, `tc`, `lcss`) into a 7-bit Hamming(7,4,3) word (bits `6..=0`).
pub const fn cach_tact_encode(at: u8, tc: u8, lcss: u8) -> u8 {
    let d0 = at & 1;
    let d1 = tc & 1;
    let d2 = (lcss >> 1) & 1;
    let d3 = lcss & 1;
    let p0 = d0 ^ d1 ^ d2;
    let p1 = d1 ^ d2 ^ d3;
    let p2 = d0 ^ d2 ^ d3;
    (d0 << 6) | (d1 << 5) | (d2 << 4) | (d3 << 3) | (p0 << 2) | (p1 << 1) | p2
}

/// Decodes a 7-bit Hamming(7,4,3) CACH TACT word, correcting any 1-bit error.
pub fn cach_tact_decode(tact7: u8) -> Option<CachTact> {
    let rx = tact7 & 0x7F;
    let mut best: Option<(u8, u32)> = None;
    for d in 0u8..16 {
        let cw = cach_tact_encode(d >> 3, (d >> 2) & 1, d & 0x03);
        let dist = (rx ^ cw).count_ones();
        if dist <= 1 && best.is_none_or(|(_, bd)| dist < bd) {
            best = Some((d, dist));
        }
    }
    let (d, corrected_errors) = best?;
    Some(CachTact {
        at: (d >> 3) & 1,
        tc: (d >> 2) & 1,
        lcss: d & 0x03,
        corrected_errors,
    })
}

/// Extracts the 7 interleaved TACT bits from a 24-bit CACH word (MSB-first).
pub fn cach_extract_tact(cach24: u32) -> u8 {
    let mut out = 0u8;
    for (i, &pos) in TACT_POSITIONS.iter().enumerate() {
        let bit = ((cach24 >> (23 - pos)) & 1) as u8;
        out |= bit << (6 - i);
    }
    out
}

/// Inserts a 7-bit TACT word into a 24-bit CACH word (MSB-first).
pub fn cach_insert_tact(cach24: u32, tact7: u8) -> u32 {
    let mut out = cach24 & 0x00FF_FFFF;
    for (i, &pos) in TACT_POSITIONS.iter().enumerate() {
        let shift = 23 - pos;
        let bit = u32::from((tact7 >> (6 - i)) & 1);
        out = (out & !(1u32 << shift)) | (bit << shift);
    }
    out
}

// ---------------------------------------------------------------------------
// Slot Type Golay(20, 8, 8) (shortened extended Golay(24, 12, 8))
// ---------------------------------------------------------------------------

/// Binary Golay(23, 12, 7) generator polynomial `x^11 + x^10 + x^6 + x^5 + x^4 + x^2 + 1`.
const GOLAY23_POLY: u32 = 0xC75;

/// Encodes an 8-bit Slot Type (`(color_code << 4) | data_type`) into a 20-bit Golay(20,8,8) word.
///
/// Format: `[8 info bits (19..=12) | 11 Golay(23,12) check bits (11..=1) | 1 even parity bit (0)]`.
pub const fn golay20_8_encode(data8: u8) -> u32 {
    let mut rem = (data8 as u32) << 11;
    let mut bit = 18i32;
    while bit >= 11 {
        if (rem & (1u32 << (bit as u32))) != 0 {
            rem ^= GOLAY23_POLY << ((bit - 11) as u32);
        }
        bit -= 1;
    }
    let cw23 = ((data8 as u32) << 11) | (rem & 0x7FF);
    let parity = cw23.count_ones() & 1;
    (cw23 << 1) | parity
}

/// Decodes a 20-bit Golay(20,8,8) codeword, correcting up to 3 bit errors.
pub fn golay20_8_decode(code20: u32) -> Option<(u8, u32)> {
    let rx = code20 & 0x000F_FFFF;
    let mut best: Option<(u8, u32)> = None;
    for data in 0u8..=255 {
        let cw = golay20_8_encode(data);
        let dist = (rx ^ cw).count_ones();
        if dist <= 3 && best.is_none_or(|(_, bd)| dist < bd) {
            best = Some((data, dist));
            if dist == 0 {
                break;
            }
        }
    }
    best
}

/// Encodes a DMR Slot Type (color code `0..=15` and data type) to 20 bits.
pub const fn encode_slot_type(color_code: u8, data_type: DmrDataType) -> u32 {
    let byte = ((color_code & 0x0F) << 4) | (data_type.code() & 0x0F);
    golay20_8_encode(byte)
}

/// Decodes a 20-bit Slot Type word into [`SlotType`].
pub fn decode_slot_type(code20: u32) -> Option<SlotType> {
    let (byte, corrected_errors) = golay20_8_decode(code20)?;
    Some(SlotType {
        color_code: (byte >> 4) & 0x0F,
        data_type: DmrDataType::from_code(byte & 0x0F),
        corrected_errors,
    })
}

// ---------------------------------------------------------------------------
// BPTC(196, 96) FEC (ETSI TS 102 361-1 §B.1.1)
// ---------------------------------------------------------------------------

/// Hamming(15, 11, 3) parity bits for an 11-bit row (`data` in LSBs `0..=10`).
const fn hamming15_11_parity(data: &[u8; 11]) -> [u8; 4] {
    let p0 = data[0] ^ data[1] ^ data[2] ^ data[3] ^ data[5] ^ data[7] ^ data[8];
    let p1 = data[1] ^ data[2] ^ data[3] ^ data[4] ^ data[6] ^ data[8] ^ data[9];
    let p2 = data[2] ^ data[3] ^ data[4] ^ data[5] ^ data[7] ^ data[9] ^ data[10];
    let p3 = data[0] ^ data[1] ^ data[2] ^ data[4] ^ data[6] ^ data[7] ^ data[10];
    [p0 & 1, p1 & 1, p2 & 1, p3 & 1]
}

/// Checks and corrects up to 1 bit error in a Hamming(15, 11, 3) row.
/// Returns `true` if a bit was flipped.
fn hamming15_11_correct(row: &mut [u8; 15]) -> bool {
    let mut d = [0u8; 11];
    d.copy_from_slice(&row[..11]);
    let p = hamming15_11_parity(&d);
    let syn = ((p[0] ^ row[11]) << 3)
        | ((p[1] ^ row[12]) << 2)
        | ((p[2] ^ row[13]) << 1)
        | (p[3] ^ row[14]);
    if syn == 0 {
        return false;
    }
    // Check single-bit flip in info bits 0..11 or parity bits 11..15.
    for bit in 0..15 {
        let mut test = *row;
        test[bit] ^= 1;
        let mut td = [0u8; 11];
        td.copy_from_slice(&test[..11]);
        let tp = hamming15_11_parity(&td);
        if tp[0] == test[11] && tp[1] == test[12] && tp[2] == test[13] && tp[3] == test[14] {
            row[bit] ^= 1;
            return true;
        }
    }
    false
}

/// Hamming(13, 9, 3) parity bits for a 9-bit column (`data` in `0..=8`).
const fn hamming13_9_parity(data: &[u8; 9]) -> [u8; 4] {
    let p0 = data[0] ^ data[1] ^ data[3] ^ data[5] ^ data[6];
    let p1 = data[0] ^ data[1] ^ data[2] ^ data[4] ^ data[6] ^ data[7];
    let p2 = data[0] ^ data[1] ^ data[2] ^ data[3] ^ data[5] ^ data[7] ^ data[8];
    let p3 = data[0] ^ data[2] ^ data[4] ^ data[5] ^ data[8];
    [p0 & 1, p1 & 1, p2 & 1, p3 & 1]
}

/// Checks and corrects up to 1 bit error in a Hamming(13, 9, 3) column.
/// Returns `true` if a bit was flipped.
fn hamming13_9_correct(col: &mut [u8; 13]) -> bool {
    let mut d = [0u8; 9];
    d.copy_from_slice(&col[..9]);
    let p = hamming13_9_parity(&d);
    if p[0] == col[9] && p[1] == col[10] && p[2] == col[11] && p[3] == col[12] {
        return false;
    }
    for bit in 0..13 {
        let mut test = *col;
        test[bit] ^= 1;
        let mut td = [0u8; 9];
        td.copy_from_slice(&test[..9]);
        let tp = hamming13_9_parity(&td);
        if tp[0] == test[9] && tp[1] == test[10] && tp[2] == test[11] && tp[3] == test[12] {
            col[bit] ^= 1;
            return true;
        }
    }
    false
}

/// Encodes a 12-byte (96-bit) payload using DMR BPTC(196, 96) with ETSI §B.1.1 interleaving.
pub fn bptc_196_96_encode(payload12: &[u8; 12]) -> [u8; 196] {
    let mut matrix = [[0u8; 15]; 13];
    // Map 96 payload bits (MSB-first) into rows 0..9, cols 0..11, skipping 3 reserved slots (0..3).
    for bit_idx in 0..96 {
        let slot = bit_idx + 3;
        let row = slot / 11;
        let col = slot % 11;
        let b = (payload12[bit_idx / 8] >> (7 - (bit_idx % 8))) & 1;
        matrix[row][col] = b;
    }
    // Row Hamming(15, 11, 3) parity for rows 0..9.
    for row in &mut matrix[..9] {
        let mut d = [0u8; 11];
        d.copy_from_slice(&row[..11]);
        let p = hamming15_11_parity(&d);
        row[11..15].copy_from_slice(&p);
    }
    // Column Hamming(13, 9, 3) parity for cols 0..15.
    for c in 0..15 {
        let mut d = [0u8; 9];
        for r in 0..9 {
            d[r] = matrix[r][c];
        }
        let p = hamming13_9_parity(&d);
        for (i, &pb) in p.iter().enumerate() {
            matrix[9 + i][c] = pb;
        }
    }
    // Flatten: bit 0 is reserved dummy R(3) = 0; bits 1..196 are row-major matrix bits.
    let mut unint = [0u8; 196];
    for r in 0..13 {
        for c in 0..15 {
            unint[1 + r * 15 + c] = matrix[r][c];
        }
    }
    // Interleave via ETSI permutation: interleaved[(k * 181) % 196] = unint[k].
    let mut out = [0u8; 196];
    for (k, &bit) in unint.iter().enumerate() {
        out[(k * 181) % 196] = bit;
    }
    out
}

/// Decodes a 196-bit DMR BPTC(196, 96) block with iterative Hamming(15,11) & (13,9) FEC.
/// Returns `(payload12, total_corrected_bits)` or `None` if uncorrectable parity remains.
pub fn bptc_196_96_decode(bits196: &[u8; 196]) -> Option<([u8; 12], u32)> {
    let mut unint = [0u8; 196];
    for (k, slot) in unint.iter_mut().enumerate() {
        *slot = bits196[(k * 181) % 196] & 1;
    }
    let mut matrix = [[0u8; 15]; 13];
    for r in 0..13 {
        for c in 0..15 {
            matrix[r][c] = unint[1 + r * 15 + c];
        }
    }

    let mut corrected = 0u32;
    for _pass in 0..4 {
        let mut changed = false;
        for row in &mut matrix {
            if hamming15_11_correct(row) {
                corrected += 1;
                changed = true;
            }
        }
        for c in 0..15 {
            let mut col = [0u8; 13];
            for r in 0..13 {
                col[r] = matrix[r][c];
            }
            if hamming13_9_correct(&mut col) {
                for r in 0..13 {
                    matrix[r][c] = col[r];
                }
                corrected += 1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // Verify all row and column parity equations hold.
    for row in &matrix {
        let mut d = [0u8; 11];
        d.copy_from_slice(&row[..11]);
        let p = hamming15_11_parity(&d);
        if row[11..15] != p {
            return None;
        }
    }
    for c in 0..15 {
        let mut d = [0u8; 9];
        for r in 0..9 {
            d[r] = matrix[r][c];
        }
        let p = hamming13_9_parity(&d);
        for (i, &pb) in p.iter().enumerate() {
            if matrix[9 + i][c] != pb {
                return None;
            }
        }
    }

    let mut out = [0u8; 12];
    for bit_idx in 0..96 {
        let slot = bit_idx + 3;
        let row = slot / 11;
        let col = slot % 11;
        if matrix[row][col] != 0 {
            out[bit_idx / 8] |= 1 << (7 - (bit_idx % 8));
        }
    }
    Some((out, corrected))
}

// ---------------------------------------------------------------------------
// CRC-CCITT-16 (poly 0x1021, init 0x0000) & Reed-Solomon(12, 9) over GF(2^8)
// ---------------------------------------------------------------------------

/// CRC-CCITT as ETSI TS 102 361-1 §B.3.8 defines it: polynomial `0x1021`, initial remainder
/// `0x0000`, remainder inverted.
pub fn crc16_ccitt(data: &[u8]) -> u16 {
    let mut crc = 0x0000u16;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    !crc
}

/// Computes the expected CRC mask for DMR BPTC(196,96) data types carrying CRC-CCITT-16.
pub const fn crc_mask_for_type(dt: DmrDataType) -> Option<u16> {
    match dt {
        DmrDataType::Csbk => Some(0xA5A5),
        DmrDataType::MbcHeader => Some(0xAAAA),
        DmrDataType::DataHeader => Some(0xCCCC),
        _ => None,
    }
}

/// Verifies a 12-byte DMR payload's CRC-CCITT-16 with the ETSI mask for `dt`.
pub fn verify_bptc_crc16(payload12: &[u8; 12], dt: DmrDataType) -> Option<bool> {
    let mask = crc_mask_for_type(dt)?;
    let calc = crc16_ccitt(&payload12[..10]) ^ mask;
    let rx = u16::from_be_bytes([payload12[10], payload12[11]]);
    Some(calc == rx)
}

/// `GF(2^8)` multiplication with DMR RS(12,9) primitive polynomial `x^8 + x^4 + x^3 + x^2 + 1` (`0x11D`).
const fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    let mut i = 0;
    while i < 8 {
        if (b & 1) != 0 {
            p ^= a;
        }
        let carry = a & 0x80;
        a <<= 1;
        if carry != 0 {
            a ^= 0x1D;
        }
        b >>= 1;
        i += 1;
    }
    p
}

/// RS(12,9) generator polynomial `(x - α^1)(x - α^2)(x - α^3)` over `GF(2^8)` (`0x11D`).
/// Roots: `α = 2`, `α^2 = 4`, `α^3 = 8`.
const RS12_9_GEN: [u8; 4] = [
    1,
    2 ^ 4 ^ 8,                                  // 0x0E
    gf_mul(2, 4) ^ gf_mul(2, 8) ^ gf_mul(4, 8), // 0x38
    gf_mul(gf_mul(2, 4), 8),                    // 0x40
];

/// Encodes 9 link-control bytes with unmasked Reed-Solomon(12,9) parity (3 trailing bytes).
pub fn rs12_9_encode(data9: &[u8; 9]) -> [u8; 12] {
    let mut rem = [0u8; 3];
    for &b in data9 {
        let feedback = b ^ rem[0];
        rem[0] = rem[1] ^ gf_mul(feedback, RS12_9_GEN[1]);
        rem[1] = rem[2] ^ gf_mul(feedback, RS12_9_GEN[2]);
        rem[2] = gf_mul(feedback, RS12_9_GEN[3]);
    }
    let mut out = [0u8; 12];
    out[..9].copy_from_slice(data9);
    out[9..12].copy_from_slice(&rem);
    out
}

/// Verifies an unmasked 12-byte Reed-Solomon(12,9) block by evaluating syndromes at `α^1, α^2, α^3`.
pub fn rs12_9_check(block12: &[u8; 12]) -> bool {
    for root in [2u8, 4, 8] {
        let mut acc = 0u8;
        for &b in block12 {
            acc = gf_mul(acc, root) ^ b;
        }
        if acc != 0 {
            return false;
        }
    }
    true
}

/// Returns the 3-byte RS(12,9) mask for Voice LC Header / Terminator with LC.
pub const fn rs_mask_for_type(dt: DmrDataType) -> Option<[u8; 3]> {
    match dt {
        DmrDataType::VoiceLcHeader => Some([0x96, 0x96, 0x96]),
        DmrDataType::TerminatorLc => Some([0x99, 0x99, 0x99]),
        _ => None,
    }
}

/// Verifies a masked 12-byte Voice LC / Terminator LC block.
pub fn verify_lc_rs12_9(payload12: &[u8; 12], dt: DmrDataType) -> Option<bool> {
    let mask = rs_mask_for_type(dt)?;
    let mut unmasked = *payload12;
    unmasked[9] ^= mask[0];
    unmasked[10] ^= mask[1];
    unmasked[11] ^= mask[2];
    Some(rs12_9_check(&unmasked))
}

// ---------------------------------------------------------------------------
// High-level burst parsing & builder helpers
// ---------------------------------------------------------------------------

/// Parses a 12-byte CSBK payload (CRC is verified separately).
pub fn parse_csbk(payload12: &[u8; 12]) -> DmrCsbk {
    let mut data = [0u8; 8];
    data.copy_from_slice(&payload12[2..10]);
    DmrCsbk {
        lb: (payload12[0] & 0x80) != 0,
        pf: (payload12[0] & 0x40) != 0,
        opcode: payload12[0] & 0x3F,
        fid: payload12[1],
        data,
    }
}

/// Parses a 12-byte Voice LC Header / Terminator LC payload (RS parity checked separately).
pub fn parse_link_control(payload12: &[u8; 12]) -> DmrLinkControl {
    let dst_id =
        (u32::from(payload12[3]) << 16) | (u32::from(payload12[4]) << 8) | u32::from(payload12[5]);
    let src_id =
        (u32::from(payload12[6]) << 16) | (u32::from(payload12[7]) << 8) | u32::from(payload12[8]);
    DmrLinkControl {
        pf: (payload12[0] & 0x80) != 0,
        flco: payload12[0] & 0x3F,
        fid: payload12[1],
        service_options: payload12[2],
        dst_id,
        src_id,
    }
}

/// Synthesizes a complete DMR data burst as packed dibits (132 dibits, or 144 with CACH for BS).
pub fn build_data_burst_dibits(
    sync_kind: DmrSyncKind,
    color_code: u8,
    data_type: DmrDataType,
    payload12: &[u8; 12],
    cach_tact: Option<(u8, u8, u8)>,
) -> Vec<u8> {
    let bptc = bptc_196_96_encode(payload12);
    let slot20 = encode_slot_type(color_code, data_type);
    let sync48 = DmrSyncKind::ALL
        .iter()
        .find(|&&(k, _)| k == sync_kind)
        .map_or(DmrSyncKind::ALL[0].1, |&(_, p)| p);

    let mut bits = Vec::with_capacity(if cach_tact.is_some() { 288 } else { 264 });
    if let Some((at, tc, lcss)) = cach_tact {
        let cach = cach_insert_tact(0, cach_tact_encode(at, tc, lcss));
        for i in (0..24).rev() {
            bits.push(((cach >> i) & 1) as u8);
        }
    }
    bits.extend_from_slice(&bptc[..98]);
    for i in (10..20).rev() {
        bits.push(((slot20 >> i) & 1) as u8);
    }
    for i in (0..48).rev() {
        bits.push(((sync48 >> i) & 1) as u8);
    }
    for i in (0..10).rev() {
        bits.push(((slot20 >> i) & 1) as u8);
    }
    bits.extend_from_slice(&bptc[98..196]);

    bits.chunks_exact(2)
        .map(|pair| (pair[0] << 1) | pair[1])
        .collect()
}

/// Computes a bounded, finite 4FSK SNR estimate (dB) from accumulated signal/error powers.
fn finalize_4fsk_snr_db(sig_pow: f64, err_pow: f64) -> f32 {
    if !sig_pow.is_finite() || !err_pow.is_finite() || sig_pow <= 0.0 {
        return 0.0;
    }
    let snr = 10.0 * (sig_pow / err_pow.max(1e-6)).log10();
    if snr.is_finite() {
        snr.clamp(0.0, 45.0) as f32
    } else {
        0.0
    }
}

/// Estimates 4FSK SNR in dB from raw discriminator samples against nearest ideal levels.
fn estimate_4fsk_snr_db(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sig_pow = 0.0f64;
    let mut err_pow = 0.0f64;
    for &s in samples {
        if !s.is_finite() {
            return 0.0;
        }
        let ideal = f64::from(dibit_to_symbol(slice_dibit(s)));
        let err = f64::from(s) - ideal;
        sig_pow += ideal * ideal;
        err_pow += err * err;
    }
    finalize_4fsk_snr_db(sig_pow, err_pow)
}

// ---------------------------------------------------------------------------
// Streaming decoder
// ---------------------------------------------------------------------------

/// Offset and deviation of one burst, measured on its sync field, whose 24 symbols are known.
/// Maps discriminator samples to the nominal symbol levels of [`dibit_to_symbol`].
#[derive(Debug, Clone, Copy)]
struct Levels {
    centre: f32,
    /// Negative when the deviation is inverted.
    scale: f32,
}

impl Levels {
    const NOMINAL: Self = Self {
        centre: 0.0,
        scale: 1.0,
    };

    /// Fits the samples of a sync field to `kind`. Sync words only use the outer symbols.
    fn from_sync(samples: &[f32], kind: DmrSyncKind) -> Self {
        let (mut sum, mut count) = ([0.0f32; 2], [0.0f32; 2]);
        for (i, &x) in samples.iter().enumerate().take(24) {
            // Dibit `01` is +3, `11` is -3: the first bit of the pair is the sign.
            let negative = ((kind.pattern() >> (47 - 2 * i)) & 1) as usize;
            if x.is_finite() {
                sum[negative] += x;
                count[negative] += 1.0;
            }
        }
        let plus = sum[0] / count[0];
        let minus = sum[1] / count[1];
        let half = (plus - minus) / 2.0;
        // Too little deviation to measure (or no finite samples): assume nominal levels.
        if !half.is_finite() || half.abs() < 0.1 {
            return Self::NOMINAL;
        }
        Self {
            centre: (plus + minus) / 2.0,
            scale: 0.75 / half,
        }
    }

    fn apply(self, sample: f32) -> f32 {
        (sample - self.centre) * self.scale
    }
}

/// A burst whose sync field has arrived and whose second half is still to come.
struct PendingBurst {
    /// The sync word as received.
    matched: DmrSyncKind,
    sync_hamming_dist: u32,
    /// Discriminator samples at the symbol instants, ending `RIGHT_DIBITS` after the sync.
    samples: Vec<f32>,
    /// Index one past the sync field in `samples`.
    sync_end: usize,
}

impl PendingBurst {
    /// Reads the burst as `kind`, taking levels and polarity from how its sync field fits.
    fn read(&self, kind: DmrSyncKind) -> DmrBurst {
        let sync_start = self.sync_end - 24;
        let levels = Levels::from_sync(&self.samples[sync_start..self.sync_end], kind);
        let samples: Vec<f32> = self.samples.iter().map(|&x| levels.apply(x)).collect();
        let dibits: Vec<u8> = samples.iter().map(|&x| slice_dibit(x)).collect();

        let cach = (kind.is_bs() && sync_start >= CACH_DIBITS + 49 + 5).then(|| {
            let start = sync_start - 5 - 49 - CACH_DIBITS;
            let cach24 = dibits[start..start + CACH_DIBITS]
                .iter()
                .fold(0u32, |acc, &d| (acc << 2) | u32::from(d));
            cach_tact_decode(cach_extract_tact(cach24))
        });
        let mut burst = DmrBurst {
            sync_kind: kind,
            sync_hamming_dist: self.sync_hamming_dist,
            cach: cach.flatten(),
            slot_type: None,
            bptc_errors: None,
            payload_bytes: None,
            crc_valid: None,
            csbk: None,
            link_control: None,
            snr_db: estimate_4fsk_snr_db(&samples[sync_start..self.sync_end]),
            inverted: None,
        };
        if !kind.is_data() {
            return burst;
        }

        let slot_l = sync_start - 5;
        let pay_l = slot_l - 49;
        let slot20 = dibits[slot_l..sync_start]
            .iter()
            .chain(&dibits[self.sync_end..self.sync_end + 5])
            .fold(0u32, |acc, &d| (acc << 2) | u32::from(d));
        let mut bits196 = [0u8; 196];
        let payload = dibits[pay_l..slot_l]
            .iter()
            .chain(&dibits[self.sync_end + 5..self.sync_end + RIGHT_DIBITS]);
        for (pair, &d) in bits196.chunks_exact_mut(2).zip(payload) {
            pair[0] = (d >> 1) & 1;
            pair[1] = d & 1;
        }
        burst.snr_db = estimate_4fsk_snr_db(&samples[pay_l..self.sync_end + RIGHT_DIBITS]);
        burst.slot_type = decode_slot_type(slot20);
        if let Some((bytes, errs)) = bptc_196_96_decode(&bits196) {
            burst.bptc_errors = Some(errs);
            burst.payload_bytes = Some(bytes);
            if let Some(st) = burst.slot_type {
                burst.crc_valid = verify_bptc_crc16(&bytes, st.data_type)
                    .or_else(|| verify_lc_rs12_9(&bytes, st.data_type));
                let valid = burst.crc_valid == Some(true);
                burst.csbk =
                    (st.data_type == DmrDataType::Csbk && valid).then(|| parse_csbk(&bytes));
                burst.link_control = (matches!(
                    st.data_type,
                    DmrDataType::VoiceLcHeader | DmrDataType::TerminatorLc
                ) && valid)
                    .then(|| parse_link_control(&bytes));
            }
        }
        burst
    }

    /// Decides which way round the burst is and reads it. A passed checksum settles it and is
    /// remembered in `inverted`; otherwise `inverted` (normal if unknown) is believed, because a
    /// voice sync alone looks exactly like an inverted data sync.
    fn finish(&self, inverted: &mut Option<bool>) -> DmrBurst {
        let data_kind = if self.matched.is_data() {
            self.matched
        } else {
            self.matched.complement()
        };
        let data = self.read(data_kind);
        let mut burst = if data.crc_valid == Some(true) {
            *inverted = Some(data_kind != self.matched);
            data
        } else {
            let kind = if *inverted == Some(true) {
                self.matched.complement()
            } else {
                self.matched
            };
            if kind == data_kind {
                data
            } else {
                self.read(kind)
            }
        };
        burst.inverted = *inverted;
        burst
    }
}

/// Clean-room DMR Tier II streaming decoder (sync, CACH, Slot Type, BPTC, CRC-CCITT/RS).
///
/// Accepts either FM polarity: see [`DmrBurst::inverted`].
pub struct DmrDecoder {
    spec: DecoderSpec,
    max_sync_dist: u32,
    buffered_sr: u32,
    symbol_acc: f64,
    shift: u64,
    seen_bits: usize,
    /// Rolling history of symbol-instant samples, the current one last.
    sample_hist: Vec<f32>,
    pending: Option<PendingBurst>,
    cooldown_dibits: usize,
    inverted: Option<bool>,
    dibits_since_sync: usize,
    frame_count: u64,
    elapsed_sec: f64,
}

const HIST_CAP: usize = BURST_DIBITS + CACH_DIBITS;

impl DmrDecoder {
    pub fn new(spec: DecoderSpec) -> Self {
        Self::with_max_sync_dist(spec, DEFAULT_MAX_SYNC_DIST)
    }

    pub fn with_max_sync_dist(spec: DecoderSpec, max_sync_dist: u32) -> Self {
        Self {
            spec,
            max_sync_dist,
            buffered_sr: 0,
            symbol_acc: 0.0,
            shift: 0,
            seen_bits: 0,
            sample_hist: Vec::with_capacity(HIST_CAP),
            pending: None,
            cooldown_dibits: 0,
            inverted: None,
            dibits_since_sync: 0,
            frame_count: 0,
            elapsed_sec: 0.0,
        }
    }

    pub fn total_bursts(&self) -> u64 {
        self.frame_count
    }

    fn push_symbol(&mut self, sample: f32) -> Option<DmrBurst> {
        if self.sample_hist.len() == HIST_CAP {
            self.sample_hist.remove(0);
        }
        self.sample_hist.push(sample);
        self.dibits_since_sync += 1;
        if self.dibits_since_sync > POLARITY_HOLD_DIBITS {
            self.inverted = None;
        }

        if let Some(pending) = &mut self.pending {
            pending.samples.push(sample);
            if pending.samples.len() < pending.sync_end + RIGHT_DIBITS {
                return None;
            }
            let pending = self.pending.take()?;
            self.seen_bits = 0;
            self.shift = 0;
            self.cooldown_dibits = 0;
            return Some(pending.finish(&mut self.inverted));
        }

        self.cooldown_dibits = self.cooldown_dibits.saturating_sub(1);
        self.shift = ((self.shift << 2) | u64::from(slice_dibit(sample))) & SYNC_MASK;
        self.seen_bits = self.seen_bits.saturating_add(2);
        if self.cooldown_dibits > 0 || self.seen_bits < SYNC_BITS {
            return None;
        }
        let (matched, sync_hamming_dist) = match_sync(self.shift, self.max_sync_dist)?;
        self.dibits_since_sync = 0;
        self.seen_bits = 0;

        // Voice syncs wait for the whole burst too: they may be inverted data syncs.
        if self.sample_hist.len() >= LEFT_DIBITS {
            self.pending = Some(PendingBurst {
                matched,
                sync_hamming_dist,
                samples: self.sample_hist.clone(),
                sync_end: self.sample_hist.len(),
            });
            return None;
        }

        // The stream began inside this burst: only its sync field is complete.
        self.cooldown_dibits = 24;
        let sync_start = self.sample_hist.len().saturating_sub(24);
        Some(DmrBurst {
            sync_kind: matched,
            sync_hamming_dist,
            cach: None,
            slot_type: None,
            bptc_errors: None,
            payload_bytes: None,
            crc_valid: None,
            csbk: None,
            link_control: None,
            snr_db: estimate_4fsk_snr_db(&self.sample_hist[sync_start..]),
            inverted: self.inverted,
        })
    }

    /// Processes normalized 4FSK discriminator samples and returns decoded DMR bursts.
    pub fn process_discriminator(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<DmrBurst> {
        if samples.is_empty() || sample_rate_hz < 9_600 {
            return Vec::new();
        }
        if self.buffered_sr != sample_rate_hz {
            self.symbol_acc = 0.0;
            self.buffered_sr = sample_rate_hz;
        }
        let sps = f64::from(sample_rate_hz) / SYMBOL_RATE_HZ;
        let mut out = Vec::new();
        let mut idx = self.symbol_acc;

        while (idx as usize) < samples.len() {
            if let Some(burst) = self.push_symbol(samples[idx as usize]) {
                self.frame_count += 1;
                out.push(burst);
            }
            idx += sps;
        }
        let next_acc = idx - samples.len() as f64;
        self.symbol_acc = if next_acc.is_finite() {
            next_acc.max(0.0)
        } else {
            0.0
        };
        out
    }
}

impl StreamingDecoder for DmrDecoder {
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
            .map(|b| {
                let mut payload = serde_json::json!({
                    "sync_kind": b.sync_kind.as_str(),
                    "hamming_distance": b.sync_hamming_dist,
                });
                if let Some(inverted) = b.inverted {
                    payload["inverted"] = serde_json::json!(inverted);
                }
                if let Some(cach) = b.cach {
                    payload["cach"] = serde_json::json!({
                        "at": cach.at,
                        "tc": cach.tc,
                        "lcss": cach.lcss,
                        "corrected_errors": cach.corrected_errors,
                    });
                }
                if let Some(st) = b.slot_type {
                    payload["color_code"] = serde_json::json!(st.color_code);
                    payload["data_type"] = serde_json::json!(st.data_type.as_str());
                    payload["slot_type_errors"] = serde_json::json!(st.corrected_errors);
                }
                if let Some(errs) = b.bptc_errors {
                    payload["bptc_errors"] = serde_json::json!(errs);
                }
                if let Some(valid) = b.crc_valid {
                    payload["crc_valid"] = serde_json::json!(valid);
                }
                if let Some(bytes) = b.payload_bytes {
                    let hex = bytes.iter().fold(String::with_capacity(24), |mut s, x| {
                        use std::fmt::Write;
                        let _ = write!(s, "{x:02X}");
                        s
                    });
                    payload["payload_hex"] = serde_json::json!(hex);
                }
                if let Some(csbk) = b.csbk {
                    let data_hex = csbk
                        .data
                        .iter()
                        .fold(String::with_capacity(16), |mut s, x| {
                            use std::fmt::Write;
                            let _ = write!(s, "{x:02X}");
                            s
                        });
                    payload["csbk"] = serde_json::json!({
                        "lb": csbk.lb,
                        "pf": csbk.pf,
                        "opcode": csbk.opcode,
                        "fid": csbk.fid,
                        "data_hex": data_hex,
                    });
                }
                if let Some(lc) = b.link_control {
                    payload["link_control"] = serde_json::json!({
                        "pf": lc.pf,
                        "flco": lc.flco,
                        "fid": lc.fid,
                        "service_options": lc.service_options,
                        "dst_id": lc.dst_id,
                        "src_id": lc.src_id,
                    });
                }
                DecodedEvent {
                    decoder_id: self.spec.id.to_string(),
                    timestamp_utc: format!("{ts:.3}s"),
                    freq_hz: self.spec.default_freq_r1_hz,
                    snr_db_x10: Some((b.snr_db * 10.0).round() as i32),
                    payload,
                }
            })
            .collect()
    }

    fn reset(&mut self) {
        self.buffered_sr = 0;
        self.symbol_acc = 0.0;
        self.shift = 0;
        self.seen_bits = 0;
        self.sample_hist.clear();
        self.pending = None;
        self.cooldown_dibits = 0;
        self.inverted = None;
        self.dibits_since_sync = 0;
        self.frame_count = 0;
        self.elapsed_sec = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn golay20_8_has_distance_8_and_corrects_3_bits() {
        for a in 0u8..=255 {
            let cwa = golay20_8_encode(a);
            assert_eq!(golay20_8_decode(cwa), Some((a, 0)));
            // Flip 3 arbitrary bits deterministically.
            let bad = cwa ^ (1 << 0) ^ (1 << 7) ^ (1 << 18);
            assert_eq!(golay20_8_decode(bad), Some((a, 3)));
        }
        // Check minimum distance between codewords is >= 8.
        let cws: Vec<u32> = (0u8..=255).map(golay20_8_encode).collect();
        let mut min_d = u32::MAX;
        for i in 0..cws.len() {
            for j in (i + 1)..cws.len() {
                min_d = min_d.min((cws[i] ^ cws[j]).count_ones());
            }
        }
        assert!(min_d >= 8, "expected d_min >= 8, got {min_d}");
    }

    #[test]
    fn cach_tact_hamming_corrects_single_bit() {
        let tact = cach_tact_encode(1, 0, 0b10);
        let cach = cach_insert_tact(0x00AA_5512, tact);
        assert_eq!(cach_extract_tact(cach), tact);
        assert_eq!(
            cach_tact_decode(tact ^ (1 << 3)),
            Some(CachTact {
                at: 1,
                tc: 0,
                lcss: 0b10,
                corrected_errors: 1,
            })
        );
    }

    #[test]
    fn bptc_196_96_round_trip_and_multi_bit_correction() {
        let payload = [
            0x80, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA,
        ];
        let mut coded = bptc_196_96_encode(&payload);
        assert_eq!(bptc_196_96_decode(&coded), Some((payload, 0)));

        // Inject 3 dispersed bit errors across the interleaved block.
        coded[5] ^= 1;
        coded[71] ^= 1;
        coded[142] ^= 1;
        let (dec, errs) = bptc_196_96_decode(&coded).expect("bptc decode with 3 errors");
        assert_eq!(dec, payload);
        assert!(errs >= 3);
    }

    #[test]
    fn crc_ccitt_is_inverted_as_in_annex_b() {
        // Initial remainder 0, inverted remainder: the catalogued CRC-16/GSM check value.
        assert_eq!(crc16_ccitt(b"123456789"), 0xCE3C);
    }

    /// An MS voice transmission: LC header, one voice sync burst, terminator. Levels are
    /// `deviation` times nominal, shifted by `offset`.
    fn transmission(deviation: f32, offset: f32) -> Vec<f32> {
        let lc = |dt| {
            let mask = rs_mask_for_type(dt).expect("mask");
            let mut p = rs12_9_encode(&[0, 0, 0, 0, 0, 9, 0x12, 0xD6, 0x87]);
            for (byte, m) in p[9..].iter_mut().zip(mask) {
                *byte ^= m;
            }
            build_data_burst_dibits(DmrSyncKind::MsData, 1, dt, &p, None)
        };
        // A voice burst: 54 dibits of vocoder bits either side of the sync.
        let mut voice: Vec<u8> = (0..BURST_DIBITS).map(|i| (i % 4) as u8).collect();
        for (i, d) in voice[54..78].iter_mut().enumerate() {
            *d = ((DmrSyncKind::MsVoice.pattern() >> (46 - 2 * i)) & 3) as u8;
        }
        let mut out = vec![offset; 200];
        for burst in [
            lc(DmrDataType::VoiceLcHeader),
            voice,
            lc(DmrDataType::TerminatorLc),
        ] {
            for d in burst {
                let level = dibit_to_symbol(d) * deviation + offset;
                out.extend(std::iter::repeat_n(level, 10));
            }
            out.extend(std::iter::repeat_n(offset, 120));
        }
        out
    }

    #[test]
    fn either_polarity_and_any_deviation_give_the_talkgroup() {
        let spec = crate::DecoderRegistry.get("dmr").expect("dmr").clone();
        // Nominal, inverted, and the off-air hotspot's case: inverted and 3.2 times too wide.
        for (deviation, offset) in [(1.0, 0.0), (-1.0, 0.0), (-3.2, 0.3), (0.8, -0.1)] {
            let mut dec = DmrDecoder::new(spec.clone());
            let bursts = dec.process_discriminator(&transmission(deviation, offset), 48_000);
            let kinds: Vec<_> = bursts.iter().map(|b| b.sync_kind).collect();
            assert_eq!(
                kinds,
                [
                    DmrSyncKind::MsData,
                    DmrSyncKind::MsVoice,
                    DmrSyncKind::MsData
                ],
                "deviation {deviation}"
            );
            for burst in &bursts {
                assert_eq!(
                    burst.inverted,
                    Some(deviation < 0.0),
                    "deviation {deviation}"
                );
            }
            for burst in [&bursts[0], &bursts[2]] {
                assert_eq!(burst.slot_type.map(|s| s.color_code), Some(1));
                let lc = burst.link_control.as_ref().expect("link control");
                assert_eq!(
                    (lc.dst_id, lc.src_id),
                    (9, 1_234_567),
                    "deviation {deviation}"
                );
            }
        }
    }

    #[test]
    fn data_and_voice_syncs_are_complements() {
        for (kind, pattern) in DmrSyncKind::ALL {
            assert_eq!(kind.pattern(), pattern);
            // Complementing every symbol flips the sign bit of each dibit.
            assert_eq!(kind.complement().pattern(), pattern ^ 0xAAAA_AAAA_AAAA);
        }
    }

    #[test]
    fn rs12_9_and_crc_ccitt_masks_verify() {
        let data9 = [0x00, 0x00, 0x00, 0x00, 0x23, 0xF0, 0x20, 0x71, 0x23];
        let rs = rs12_9_encode(&data9);
        assert!(rs12_9_check(&rs));

        let mut lc = rs;
        lc[9] ^= 0x96;
        lc[10] ^= 0x96;
        lc[11] ^= 0x96;
        assert_eq!(
            verify_lc_rs12_9(&lc, DmrDataType::VoiceLcHeader),
            Some(true)
        );
        lc[4] ^= 0x01;
        assert_eq!(
            verify_lc_rs12_9(&lc, DmrDataType::VoiceLcHeader),
            Some(false)
        );

        let mut csbk = [0x81, 0x00, 1, 2, 3, 4, 5, 6, 7, 8, 0, 0];
        let crc = crc16_ccitt(&csbk[..10]) ^ 0xA5A5;
        csbk[10..12].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(verify_bptc_crc16(&csbk, DmrDataType::Csbk), Some(true));
    }

    fn simple_noise(seed: u64, len: usize, scale: f32) -> Vec<f32> {
        let mut s = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        (0..len)
            .map(|_| {
                s ^= s >> 12;
                s ^= s << 25;
                s ^= s >> 27;
                let u =
                    ((s.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32) / (1u32 << 24) as f32;
                (u * 2.0 - 1.0) * scale
            })
            .collect()
    }

    fn expand_dibits(dibits: &[u8], sps: usize) -> Vec<f32> {
        let mut out = Vec::with_capacity(dibits.len() * sps);
        for &d in dibits {
            let lvl = dibit_to_symbol(d);
            out.extend(std::iter::repeat_n(lvl, sps));
        }
        out
    }

    #[test]
    fn wrong_sync_and_corrupted_bursts_rejected() {
        let spec = crate::DecoderRegistry.get("dmr").expect("dmr").clone();

        // Near-miss sync (Hamming distance 3 > default max 2) must emit no burst.
        let mut csbk = [0x87, 0x00, 1, 2, 3, 4, 5, 6, 7, 8, 0, 0];
        let crc = crc16_ccitt(&csbk[..10]) ^ 0xA5A5;
        csbk[10..12].copy_from_slice(&crc.to_be_bytes());
        let mut near_miss = build_data_burst_dibits(
            DmrSyncKind::BsData,
            1,
            DmrDataType::Csbk,
            &csbk,
            Some((1, 0, 0)),
        );
        // Flip 3 bits inside the 48-bit sync word (dibits 66..90 after 12 CACH + 49 pay + 5 slot).
        near_miss[66] ^= 0b11; // 2 bits
        near_miss[70] ^= 0b01; // 1 bit
        let mut dec = DmrDecoder::new(spec.clone());
        assert_eq!(
            dec.process_discriminator(&expand_dibits(&near_miss, 5), 24_000),
            []
        );

        // Corrupted Golay(20,8) slot type (4 flipped bits) yields slot_type == None.
        let mut bad_slot =
            build_data_burst_dibits(DmrSyncKind::MsData, 4, DmrDataType::Csbk, &csbk, None);
        // Slot left sits at dibits 49..54 (MSB half of slot20).
        bad_slot[49] ^= 0b11;
        bad_slot[50] ^= 0b11;
        let mut dec_slot = DmrDecoder::new(spec.clone());
        let b_slot = dec_slot.process_discriminator(&expand_dibits(&bad_slot, 5), 24_000);
        assert_eq!(b_slot.len(), 1);
        assert!(b_slot[0].slot_type.is_none());
        assert!(b_slot[0].csbk.is_none());
        assert!(b_slot[0].link_control.is_none());

        // Uncorrectable BPTC block (corrupt an entire dense cluster) yields payload_bytes == None.
        let mut bad_bptc =
            build_data_burst_dibits(DmrSyncKind::MsData, 2, DmrDataType::DataHeader, &csbk, None);
        for d in &mut bad_bptc[0..16] {
            *d ^= 0b11;
        }
        let mut dec_bptc = DmrDecoder::new(spec.clone());
        let b_bptc = dec_bptc.process_discriminator(&expand_dibits(&bad_bptc, 5), 24_000);
        assert_eq!(b_bptc.len(), 1);
        assert!(b_bptc[0].payload_bytes.is_none());
        assert!(b_bptc[0].crc_valid.is_none());
        assert!(b_bptc[0].csbk.is_none());

        // Corrupted CRC / RS(12,9) across CSBK, MbcHeader, DataHeader, VoiceLcHeader, TerminatorLc.
        for &dt in &[
            DmrDataType::Csbk,
            DmrDataType::MbcHeader,
            DmrDataType::DataHeader,
        ] {
            let mut p = [
                0x81, 0x00, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x11, 0x22, 0, 0,
            ];
            let mask = crc_mask_for_type(dt).expect("crc mask");
            let c = crc16_ccitt(&p[..10]) ^ mask;
            p[10..12].copy_from_slice(&c.to_be_bytes());
            p[2] ^= 0x01; // corrupt payload byte
            let dibits = build_data_burst_dibits(DmrSyncKind::MsData, 1, dt, &p, None);
            let mut d = DmrDecoder::new(spec.clone());
            let bursts = d.process_discriminator(&expand_dibits(&dibits, 5), 24_000);
            assert_eq!(bursts.len(), 1);
            assert_eq!(bursts[0].crc_valid, Some(false));
            assert!(bursts[0].csbk.is_none());
        }
        for &dt in &[DmrDataType::VoiceLcHeader, DmrDataType::TerminatorLc] {
            let mask = rs_mask_for_type(dt).expect("rs mask");
            let mut p = rs12_9_encode(&[0, 0, 0, 0, 1, 2, 3, 4, 5]);
            p[9] ^= mask[0];
            p[10] ^= mask[1];
            p[11] ^= mask[2];
            p[5] ^= 0x80; // corrupt LC byte
            let dibits = build_data_burst_dibits(DmrSyncKind::MsData, 1, dt, &p, None);
            let mut d = DmrDecoder::new(spec.clone());
            let bursts = d.process_discriminator(&expand_dibits(&dibits, 5), 24_000);
            assert_eq!(bursts.len(), 1);
            assert_eq!(bursts[0].crc_valid, Some(false));
            assert!(bursts[0].link_control.is_none());
        }
    }

    #[test]
    fn noise_silence_non_finite_and_snr_stability() {
        let spec = crate::DecoderRegistry.get("dmr").expect("dmr").clone();

        // Non-finite samples must yield 0.0 dB (never NaN or bogus 45 dB).
        assert_eq!(
            estimate_4fsk_snr_db(&[0.75, f32::NAN, -0.25]).to_bits(),
            0.0f32.to_bits()
        );
        assert_eq!(
            estimate_4fsk_snr_db(&[0.75, f32::INFINITY, -0.75]).to_bits(),
            0.0f32.to_bits()
        );
        assert_eq!(
            estimate_4fsk_snr_db(&[f32::NEG_INFINITY]).to_bits(),
            0.0f32.to_bits()
        );

        let inputs = [
            vec![0.0f32; 24_000],
            vec![1.0f32; 24_000],
            vec![-1.0f32; 24_000],
            vec![f32::NAN; 4_800],
            vec![f32::INFINITY; 4_800],
            vec![f32::NEG_INFINITY; 4_800],
            simple_noise(0x1234_5678, 48_000, 1.5),
        ];
        for buf in &inputs {
            let mut dec = DmrDecoder::new(spec.clone());
            let bursts = dec.process_discriminator(buf, 24_000);
            assert!(
                bursts.is_empty(),
                "unexpected false-positive DMR burst on degenerate/noise input"
            );
        }

        // Valid burst with an injected NaN sample in payload must not produce NaN or bogus 45 dB SNR.
        let mut csbk = [0x87, 0x00, 1, 2, 3, 4, 5, 6, 7, 8, 0, 0];
        let crc = crc16_ccitt(&csbk[..10]) ^ 0xA5A5;
        csbk[10..12].copy_from_slice(&crc.to_be_bytes());
        let dibits =
            build_data_burst_dibits(DmrSyncKind::MsData, 1, DmrDataType::Csbk, &csbk, None);
        let mut disc = expand_dibits(&dibits, 5);
        disc[10] = f32::NAN;
        let mut dec = DmrDecoder::new(spec);
        let bursts = dec.process_discriminator(&disc, 24_000);
        assert_eq!(bursts.len(), 1);
        assert!(bursts[0].snr_db.is_finite());
        assert!((0.0..=45.0).contains(&bursts[0].snr_db));
        assert_eq!(bursts[0].snr_db.to_bits(), 0.0f32.to_bits());
    }

    #[test]
    fn deterministic_repeatability_fixed_seed() {
        let spec = crate::DecoderRegistry.get("dmr").expect("dmr").clone();
        let mut csbk = [0x83, 0x00, 0xDE, 0xAD, 0xBE, 0xEF, 1, 2, 3, 4, 0, 0];
        let crc = crc16_ccitt(&csbk[..10]) ^ 0xA5A5;
        csbk[10..12].copy_from_slice(&crc.to_be_bytes());
        let dibits = build_data_burst_dibits(
            DmrSyncKind::BsData,
            9,
            DmrDataType::Csbk,
            &csbk,
            Some((1, 1, 0b10)),
        );
        let mut disc = expand_dibits(&dibits, 5);
        let noise = simple_noise(0xDEAD_BEEF, disc.len(), 0.12);
        for (s, n) in disc.iter_mut().zip(noise) {
            *s += n;
        }

        let mut d1 = DmrDecoder::new(spec.clone());
        let mut d2 = DmrDecoder::new(spec);
        assert_eq!(
            d1.push_audio_or_iq(&disc, 24_000),
            d2.push_audio_or_iq(&disc, 24_000)
        );
    }
}
