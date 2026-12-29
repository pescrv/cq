//! Shared LDPC(174, 91), CRC-14, belief-propagation decoder, and 77-bit message packing/unpacking
//! used by both `ft8` and `ft4` clean-room UTC-windowed decoders.

pub const LDPC_N: usize = 174;
pub const LDPC_K: usize = 91;
pub const LDPC_M: usize = 83;
pub const LDPC_K_BYTES: usize = 12;
pub const CRC14_POLY: u16 = 0x2757;

/// Standard LDPC(174, 91) parity check rows (1-indexed column indices; 0 pads 6-weight rows).
pub const LDPC_NM: [[u8; 7]; LDPC_M] = [
    [4, 31, 59, 91, 92, 96, 153],
    [5, 32, 60, 93, 115, 146, 0],
    [6, 24, 61, 94, 122, 151, 0],
    [7, 33, 62, 95, 96, 143, 0],
    [8, 25, 63, 83, 93, 96, 148],
    [6, 32, 64, 97, 126, 138, 0],
    [5, 34, 65, 78, 98, 107, 154],
    [9, 35, 66, 99, 139, 146, 0],
    [10, 36, 67, 100, 107, 126, 0],
    [11, 37, 67, 87, 101, 139, 158],
    [12, 38, 68, 102, 105, 155, 0],
    [13, 39, 69, 103, 149, 162, 0],
    [8, 40, 70, 82, 104, 114, 145],
    [14, 41, 71, 88, 102, 123, 156],
    [15, 42, 59, 106, 123, 159, 0],
    [1, 33, 72, 106, 107, 157, 0],
    [16, 43, 73, 108, 141, 160, 0],
    [17, 37, 74, 81, 109, 131, 154],
    [11, 44, 75, 110, 121, 166, 0],
    [45, 55, 64, 111, 130, 161, 173],
    [8, 46, 71, 112, 119, 166, 0],
    [18, 36, 76, 89, 113, 114, 143],
    [19, 38, 77, 104, 116, 163, 0],
    [20, 47, 70, 92, 138, 165, 0],
    [2, 48, 74, 113, 128, 160, 0],
    [21, 45, 78, 83, 117, 121, 151],
    [22, 47, 58, 118, 127, 164, 0],
    [16, 39, 62, 112, 134, 158, 0],
    [23, 43, 79, 120, 131, 145, 0],
    [19, 35, 59, 73, 110, 125, 161],
    [20, 36, 63, 94, 136, 161, 0],
    [14, 31, 79, 98, 132, 164, 0],
    [3, 44, 80, 124, 127, 169, 0],
    [19, 46, 81, 117, 135, 167, 0],
    [7, 49, 58, 90, 100, 105, 168],
    [12, 50, 61, 118, 119, 144, 0],
    [13, 51, 64, 114, 118, 157, 0],
    [24, 52, 76, 129, 148, 149, 0],
    [25, 53, 69, 90, 101, 130, 156],
    [20, 46, 65, 80, 120, 140, 170],
    [21, 54, 77, 100, 140, 171, 0],
    [35, 82, 133, 142, 171, 174, 0],
    [14, 30, 83, 113, 125, 170, 0],
    [4, 29, 68, 120, 134, 173, 0],
    [1, 4, 52, 57, 86, 136, 152],
    [26, 51, 56, 91, 122, 137, 168],
    [52, 84, 110, 115, 145, 168, 0],
    [7, 50, 81, 99, 132, 173, 0],
    [23, 55, 67, 95, 172, 174, 0],
    [26, 41, 77, 109, 141, 148, 0],
    [2, 27, 41, 61, 62, 115, 133],
    [27, 40, 56, 124, 125, 126, 0],
    [18, 49, 55, 124, 141, 167, 0],
    [6, 33, 85, 108, 116, 156, 0],
    [28, 48, 70, 85, 105, 129, 158],
    [9, 54, 63, 131, 147, 155, 0],
    [22, 53, 68, 109, 121, 174, 0],
    [3, 13, 48, 78, 95, 123, 0],
    [31, 69, 133, 150, 155, 169, 0],
    [12, 43, 66, 89, 97, 135, 159],
    [5, 39, 75, 102, 136, 167, 0],
    [2, 54, 86, 101, 135, 164, 0],
    [15, 56, 87, 108, 119, 171, 0],
    [10, 44, 82, 91, 111, 144, 149],
    [23, 34, 71, 94, 127, 153, 0],
    [11, 49, 88, 92, 142, 157, 0],
    [29, 34, 87, 97, 147, 162, 0],
    [30, 50, 60, 86, 137, 142, 162],
    [10, 53, 66, 84, 112, 128, 165],
    [22, 57, 85, 93, 140, 159, 0],
    [28, 32, 72, 103, 132, 166, 0],
    [28, 29, 84, 88, 117, 143, 150],
    [1, 26, 45, 80, 128, 147, 0],
    [17, 27, 89, 103, 116, 153, 0],
    [51, 57, 98, 163, 165, 172, 0],
    [21, 37, 73, 138, 152, 169, 0],
    [16, 47, 76, 130, 137, 154, 0],
    [3, 24, 30, 72, 104, 139, 0],
    [9, 40, 90, 106, 134, 151, 0],
    [15, 58, 60, 74, 111, 150, 163],
    [18, 42, 79, 144, 146, 152, 0],
    [25, 38, 65, 99, 122, 160, 0],
    [17, 42, 75, 129, 170, 172, 0],
];

/// Standard LDPC(174, 91) column-to-row map (1-indexed row indices).
pub const LDPC_MN: [[u8; 3]; LDPC_N] = [
    [16, 45, 73],
    [25, 51, 62],
    [33, 58, 78],
    [1, 44, 45],
    [2, 7, 61],
    [3, 6, 54],
    [4, 35, 48],
    [5, 13, 21],
    [8, 56, 79],
    [9, 64, 69],
    [10, 19, 66],
    [11, 36, 60],
    [12, 37, 58],
    [14, 32, 43],
    [15, 63, 80],
    [17, 28, 77],
    [18, 74, 83],
    [22, 53, 81],
    [23, 30, 34],
    [24, 31, 40],
    [26, 41, 76],
    [27, 57, 70],
    [29, 49, 65],
    [3, 38, 78],
    [5, 39, 82],
    [46, 50, 73],
    [51, 52, 74],
    [55, 71, 72],
    [44, 67, 72],
    [43, 68, 78],
    [1, 32, 59],
    [2, 6, 71],
    [4, 16, 54],
    [7, 65, 67],
    [8, 30, 42],
    [9, 22, 31],
    [10, 18, 76],
    [11, 23, 82],
    [12, 28, 61],
    [13, 52, 79],
    [14, 50, 51],
    [15, 81, 83],
    [17, 29, 60],
    [19, 33, 64],
    [20, 26, 73],
    [21, 34, 40],
    [24, 27, 77],
    [25, 55, 58],
    [35, 53, 66],
    [36, 48, 68],
    [37, 46, 75],
    [38, 45, 47],
    [39, 57, 69],
    [41, 56, 62],
    [20, 49, 53],
    [46, 52, 63],
    [45, 70, 75],
    [27, 35, 80],
    [1, 15, 30],
    [2, 68, 80],
    [3, 36, 51],
    [4, 28, 51],
    [5, 31, 56],
    [6, 20, 37],
    [7, 40, 82],
    [8, 60, 69],
    [9, 10, 49],
    [11, 44, 57],
    [12, 39, 59],
    [13, 24, 55],
    [14, 21, 65],
    [16, 71, 78],
    [17, 30, 76],
    [18, 25, 80],
    [19, 61, 83],
    [22, 38, 77],
    [23, 41, 50],
    [7, 26, 58],
    [29, 32, 81],
    [33, 40, 73],
    [18, 34, 48],
    [13, 42, 64],
    [5, 26, 43],
    [47, 69, 72],
    [54, 55, 70],
    [45, 62, 68],
    [10, 63, 67],
    [14, 66, 72],
    [22, 60, 74],
    [35, 39, 79],
    [1, 46, 64],
    [1, 24, 66],
    [2, 5, 70],
    [3, 31, 65],
    [4, 49, 58],
    [1, 4, 5],
    [6, 60, 67],
    [7, 32, 75],
    [8, 48, 82],
    [9, 35, 41],
    [10, 39, 62],
    [11, 14, 61],
    [12, 71, 74],
    [13, 23, 78],
    [11, 35, 55],
    [15, 16, 79],
    [7, 9, 16],
    [17, 54, 63],
    [18, 50, 57],
    [19, 30, 47],
    [20, 64, 80],
    [21, 28, 69],
    [22, 25, 43],
    [13, 22, 37],
    [2, 47, 51],
    [23, 54, 74],
    [26, 34, 72],
    [27, 36, 37],
    [21, 36, 63],
    [29, 40, 44],
    [19, 26, 57],
    [3, 46, 82],
    [14, 15, 58],
    [33, 52, 53],
    [30, 43, 52],
    [6, 9, 52],
    [27, 33, 65],
    [25, 69, 73],
    [38, 55, 83],
    [20, 39, 77],
    [18, 29, 56],
    [32, 48, 71],
    [42, 51, 59],
    [28, 44, 79],
    [34, 60, 62],
    [31, 45, 61],
    [46, 68, 77],
    [6, 24, 76],
    [8, 10, 78],
    [40, 41, 70],
    [17, 50, 53],
    [42, 66, 68],
    [4, 22, 72],
    [36, 64, 81],
    [13, 29, 47],
    [2, 8, 81],
    [56, 67, 73],
    [5, 38, 50],
    [12, 38, 64],
    [59, 72, 80],
    [3, 26, 79],
    [45, 76, 81],
    [1, 65, 74],
    [7, 18, 77],
    [11, 56, 59],
    [14, 39, 54],
    [16, 37, 66],
    [10, 28, 55],
    [15, 60, 70],
    [17, 25, 82],
    [20, 30, 31],
    [12, 67, 68],
    [23, 75, 80],
    [27, 32, 62],
    [24, 69, 75],
    [19, 21, 71],
    [34, 53, 61],
    [35, 46, 47],
    [33, 59, 76],
    [40, 43, 83],
    [41, 42, 63],
    [49, 75, 83],
    [20, 44, 48],
    [42, 49, 57],
];

/// Row weights of `LDPC_NM`.
pub const LDPC_NUM_ROWS: [usize; LDPC_M] = [
    7, 6, 6, 6, 7, 6, 7, 6, 6, 7, 6, 6, 7, 7, 6, 6, 6, 7, 6, 7, 6, 7, 6, 6, 6, 7, 6, 6, 6, 7, 6, 6,
    6, 6, 7, 6, 6, 6, 7, 7, 6, 6, 6, 6, 7, 7, 6, 6, 6, 6, 7, 6, 6, 6, 7, 6, 6, 6, 6, 7, 6, 6, 6, 7,
    6, 6, 6, 7, 7, 6, 6, 7, 6, 6, 6, 6, 6, 6, 6, 7, 6, 6, 6,
];

/// Computes the 14-bit CRC over the first `num_bits` MSB-first bits of `msg`.
pub fn compute_crc14(msg: &[u8], num_bits: usize) -> u16 {
    const TOP_BIT: u16 = 1 << 13;
    let mut rem = 0u16;
    let mut byte_idx = 0usize;
    for b in 0..num_bits {
        if b.trailing_zeros() >= 3 && byte_idx < msg.len() {
            rem ^= u16::from(msg[byte_idx]) << 6;
            byte_idx += 1;
        }
        if (rem & TOP_BIT) != 0 {
            rem = (rem << 1) ^ CRC14_POLY;
        } else {
            rem <<= 1;
        }
    }
    rem & 0x3FFF
}

/// Counts unsatisfied parity checks in the 174-bit LDPC codeword.
pub fn ldpc_check(codeword: &[u8; LDPC_N]) -> usize {
    let mut errors = 0usize;
    for m in 0..LDPC_M {
        let mut x = 0u8;
        for i in 0..LDPC_NUM_ROWS[m] {
            x ^= codeword[usize::from(LDPC_NM[m][i]) - 1];
        }
        if x != 0 {
            errors += 1;
        }
    }
    errors
}

/// Sum-product belief propagation decoder for LDPC(174, 91).
///
/// Positive LLR favours bit `1`; negative LLR favours bit `0`.
/// Returns the minimum number of parity-check failures encountered (`0` means valid codeword).
pub fn bp_decode(llr: &[f32; LDPC_N], max_iters: usize, plain: &mut [u8; LDPC_N]) -> usize {
    bp_decode_soft(llr, max_iters, plain, &mut [0.0; LDPC_N])
}

/// Fast `tanh(x)` using Padé `[7/6]`, accurate to `< 3e-4` everywhere without a libm call.
#[inline]
fn fast_tanh(x: f32) -> f32 {
    if x >= 4.5 {
        return 1.0;
    }
    if x <= -4.5 {
        return -1.0;
    }
    let x2 = x * x;
    let a = x * (135_135.0 + x2 * (17_325.0 + x2 * (378.0 + x2)));
    let b = 135_135.0 + x2 * (62_370.0 + x2 * (3_150.0 + x2 * 28.0));
    a / b
}

/// Fast `atanh(y) = 0.5 * ln((1 + y) / (1 - y))` for `|y| < 1`, accurate to `~1e-5`.
#[inline]
fn fast_atanh(y: f32) -> f32 {
    let r = (1.0 + y) / (1.0 - y);
    let bits = r.to_bits();
    let exp = ((bits >> 23) as i32) - 127;
    let m = f32::from_bits((bits & 0x007F_FFFF) | 0x3F80_0000);
    let t = (m - 1.0) / (m + 1.0);
    let t2 = t * t;
    let ln_m = 2.0 * t * (1.0 + t2 * (1.0 / 3.0 + t2 * (1.0 / 5.0 + t2 * (1.0 / 7.0))));
    0.5 * (exp as f32 * std::f32::consts::LN_2 + ln_m)
}

/// [`bp_decode`] that also adds up the bit beliefs of every iteration in `belief_sum`.
///
/// When decoding fails, the sum is a better reliability estimate than `llr` alone because it
/// includes what the parity checks say, without the oscillation of any single iteration.
pub fn bp_decode_soft(
    llr: &[f32; LDPC_N],
    max_iters: usize,
    plain: &mut [u8; LDPC_N],
    belief_sum: &mut [f32; LDPC_N],
) -> usize {
    if llr.iter().any(|v| !v.is_finite()) {
        return LDPC_M;
    }
    let mut tov = [[0.0f32; 3]; LDPC_N];
    let mut toc = [[0.0f32; 7]; LDPC_M];
    let mut beliefs = [0.0f32; LDPC_N];
    let mut min_errors = LDPC_M;

    for _ in 0..max_iters {
        let mut plain_sum = 0u32;
        for n in 0..LDPC_N {
            let belief = llr[n] + tov[n][0] + tov[n][1] + tov[n][2];
            beliefs[n] = belief;
            belief_sum[n] += belief;
            let bit = u8::from(belief > 0.0);
            plain[n] = bit;
            plain_sum += u32::from(bit);
        }
        if plain_sum == 0 {
            break;
        }

        let errs = ldpc_check(plain);
        if errs < min_errors {
            min_errors = errs;
            if errs == 0 {
                break;
            }
        }

        for m in 0..LDPC_M {
            let w = LDPC_NUM_ROWS[m];
            let row = &LDPC_NM[m];
            for n_idx in 0..w {
                let n = usize::from(row[n_idx]) - 1;
                let mn = &LDPC_MN[n];
                let m_pos = if usize::from(mn[0]) - 1 == m {
                    0
                } else if usize::from(mn[1]) - 1 == m {
                    1
                } else {
                    2
                };
                let tnm = beliefs[n] - tov[n][m_pos];
                toc[m][n_idx] = fast_tanh(-tnm * 0.5);
            }
        }

        // Prefix/suffix products avoid recomputing the (w - 1)-factor product w times per check.
        for m in 0..LDPC_M {
            let w = LDPC_NUM_ROWS[m];
            let row = &LDPC_NM[m];
            let c = &toc[m];
            let mut prefix = [1.0f32; 7];
            for i in 1..w {
                prefix[i] = prefix[i - 1] * c[i - 1];
            }
            let mut suffix = 1.0f32;
            for i in (0..w).rev() {
                let tmn = (prefix[i] * suffix).clamp(-0.999_99, 0.999_99);
                let msg = -2.0 * fast_atanh(tmn);
                let n = usize::from(row[i]) - 1;
                let mn = &LDPC_MN[n];
                let m_pos = if usize::from(mn[0]) - 1 == m {
                    0
                } else if usize::from(mn[1]) - 1 == m {
                    1
                } else {
                    2
                };
                tov[n][m_pos] = msg;
                suffix *= c[i];
            }
        }
    }

    min_errors
}

/// Normalizes a 174-element LLR vector to variance `24.0` (matching WSJT-X / `ft8_lib` scale).
pub fn normalize_llrs(llr: &mut [f32; LDPC_N]) {
    let mut sum = 0.0f64;
    let mut sum2 = 0.0f64;
    for v in llr.iter_mut() {
        if !v.is_finite() {
            *v = 0.0;
        }
        let vf = f64::from(*v);
        sum += vf;
        sum2 += vf * vf;
    }
    let n = LDPC_N as f64;
    let var = ((sum2 - (sum * sum / n)) / n).max(0.0);
    if var.is_finite() && var > 1e-6 {
        let scale = (24.0 / var).sqrt();
        for v in llr.iter_mut() {
            let scaled = (f64::from(*v) * scale) as f32;
            *v = if scaled.is_finite() { scaled } else { 0.0 };
        }
    }
}

/// Packs a 28-bit standard callsign or token (`CQ`).
pub fn pack_call28(raw_call: &str) -> u32 {
    if raw_call == "CQ" {
        return 2;
    }
    let bytes = raw_call.as_bytes();
    let d_pos = bytes.iter().position(u8::is_ascii_digit);
    let mut p = [b' '; 6];
    if let Some(dp) = d_pos {
        for (i, &ch) in bytes[..dp].iter().enumerate() {
            if 2 + i >= dp && (2 + i - dp) < 6 {
                p[2 + i - dp] = ch;
            }
        }
        for (i, &ch) in bytes[dp..].iter().enumerate() {
            if 2 + i < 6 {
                p[2 + i] = ch;
            }
        }
    }
    let a_space = |ch: u8| -> u32 {
        match ch {
            b'0'..=b'9' => u32::from(ch - b'0') + 1,
            b'A'..=b'Z' => u32::from(ch - b'A') + 11,
            _ => 0,
        }
    };
    let a_alnum = |ch: u8| -> u32 {
        match ch {
            b'0'..=b'9' => u32::from(ch - b'0'),
            b'A'..=b'Z' => u32::from(ch - b'A') + 10,
            _ => 0,
        }
    };
    let a_let_sp = |ch: u8| -> u32 {
        match ch {
            b'A'..=b'Z' => u32::from(ch - b'A') + 1,
            _ => 0,
        }
    };
    let mut n = a_space(p[0]);
    n = n * 36 + a_alnum(p[1]);
    n = n * 10 + u32::from(p[2].saturating_sub(b'0'));
    n = n * 27 + a_let_sp(p[3]);
    n = n * 27 + a_let_sp(p[4]);
    n = n * 27 + a_let_sp(p[5]);
    n + 2_063_592 + 4_194_304
}

/// Encodes a 91-bit `a91` payload (77 message bits + 14-bit CRC already placed) into a 174-bit
/// LDPC(174, 91) codeword by solving `H2 * p^T = H1 * d^T` over GF(2).
pub fn encode_ldpc_174_91(a91: &[u8; LDPC_K_BYTES]) -> [u8; LDPC_N] {
    let mut rhs = [0u8; LDPC_M];
    let mut mat = [[0u8; LDPC_M]; LDPC_M];

    for m in 0..LDPC_M {
        let mut s = 0u8;
        for &raw_col in LDPC_NM[m].iter().take(LDPC_NUM_ROWS[m]) {
            let col = usize::from(raw_col) - 1;
            if col < LDPC_K {
                s ^= (a91[col >> 3] >> (7 - (col & 7))) & 1;
            } else {
                mat[m][col - LDPC_K] ^= 1;
            }
        }
        rhs[m] = s;
    }

    for col in 0..LDPC_M {
        let Some(piv) = (col..LDPC_M).find(|&r| mat[r][col] != 0) else {
            continue;
        };
        if piv != col {
            mat.swap(col, piv);
            rhs.swap(col, piv);
        }
        for r in 0..LDPC_M {
            if r != col && mat[r][col] != 0 {
                for c in col..LDPC_M {
                    mat[r][c] ^= mat[col][c];
                }
                rhs[r] ^= rhs[col];
            }
        }
    }

    let mut cw = [0u8; LDPC_N];
    for (i, slot) in cw[..LDPC_K].iter_mut().enumerate() {
        *slot = (a91[i >> 3] >> (7 - (i & 7))) & 1;
    }
    cw[LDPC_K..].copy_from_slice(&rhs);
    cw
}

/// Packs a standard type-1 message (`call_to call_de grid4`) into 77 bits (`a77[0..10]`).
pub fn pack_std_message_77(call_to: &str, call_de: &str, grid4: &str) -> [u8; 10] {
    let word_to = pack_call28(call_to) << 1;
    let word_de = pack_call28(call_de) << 1;
    let g = grid4.as_bytes();
    let igrid4 = if g.len() >= 4 {
        ((u16::from(g[0].saturating_sub(b'A')) * 18 + u16::from(g[1].saturating_sub(b'A'))) * 100)
            + u16::from(g[2].saturating_sub(b'0')) * 10
            + u16::from(g[3].saturating_sub(b'0'))
    } else {
        0
    };

    let mut a = [0u8; 10];
    a[0] = ((word_to >> 21) & 0xFF) as u8;
    a[1] = ((word_to >> 13) & 0xFF) as u8;
    a[2] = ((word_to >> 5) & 0xFF) as u8;
    a[3] = (((word_to & 0x1F) << 3) | ((word_de >> 26) & 0x07)) as u8;
    a[4] = ((word_de >> 18) & 0xFF) as u8;
    a[5] = ((word_de >> 10) & 0xFF) as u8;
    a[6] = ((word_de >> 2) & 0xFF) as u8;
    a[7] = (((word_de & 0x03) << 6) | u32::from((igrid4 >> 10) & 0x1F)) as u8;
    a[8] = ((igrid4 >> 2) & 0xFF) as u8;
    a[9] = (((igrid4 & 0x03) << 6) | (1 << 3)) as u8; // i3 = 1
    a
}

/// Appends the 14-bit CRC over the 77-bit payload (zero-padded to 82 bits) into `a91`.
pub fn attach_crc14(a77: &[u8; 10]) -> [u8; LDPC_K_BYTES] {
    let mut a91 = [0u8; LDPC_K_BYTES];
    a91[..10].copy_from_slice(a77);
    a91[9] &= 0xF8;
    let crc = compute_crc14(&a91, 82);
    a91[9] |= ((crc >> 11) & 0x07) as u8;
    a91[10] = ((crc >> 3) & 0xFF) as u8;
    a91[11] = ((crc & 0x07) << 5) as u8;
    a91
}

/// Checks the 14-bit CRC embedded in `a91` and returns the clean 77-bit payload bytes on success.
pub fn verify_and_extract_a77(a91: &[u8; LDPC_K_BYTES]) -> Option<[u8; 10]> {
    let rx_crc =
        (u16::from(a91[9] & 0x07) << 11) | (u16::from(a91[10]) << 3) | (u16::from(a91[11]) >> 5);
    let mut check = *a91;
    check[9] &= 0xF8;
    check[10] = 0x00;
    if compute_crc14(&check, 82) != rx_crc {
        return None;
    }
    let mut a77 = [0u8; 10];
    a77.copy_from_slice(&check[..10]);
    Some(a77)
}

fn char_from_alphanum_space(n: u32) -> char {
    match n {
        1..=10 => (b'0' + (n - 1) as u8) as char,
        11..=36 => (b'A' + (n - 11) as u8) as char,
        _ => ' ',
    }
}

fn char_from_alphanum(n: u32) -> char {
    match n {
        0..=9 => (b'0' + n as u8) as char,
        10..=35 => (b'A' + (n - 10) as u8) as char,
        _ => ' ',
    }
}

fn char_from_letters_space(n: u32) -> char {
    match n {
        1..=26 => (b'A' + (n - 1) as u8) as char,
        _ => ' ',
    }
}

fn unpack_call28(mut n28: u32, ip: u8, i3: u8) -> Option<String> {
    const NTOKENS: u32 = 2_063_592;
    const MAX22: u32 = 4_194_304;
    if n28 < NTOKENS {
        return match n28 {
            0 => Some("DE".to_string()),
            1 => Some("QRZ".to_string()),
            2 => Some("CQ".to_string()),
            3..=1002 => Some(format!("CQ {:03}", n28 - 3)),
            1003..=532_443 => {
                let mut n = n28 - 1003;
                let mut chars = [' '; 4];
                for i in (0..4).rev() {
                    chars[i] = char_from_letters_space(n % 27);
                    n /= 27;
                }
                let tag: String = chars.iter().collect();
                Some(format!("CQ {}", tag.trim()))
            }
            _ => None,
        };
    }
    n28 -= NTOKENS;
    if n28 < MAX22 {
        return Some("<HASH>".to_string());
    }
    let mut n = n28 - MAX22;
    let mut c = [' '; 6];
    c[5] = char_from_letters_space(n % 27);
    n /= 27;
    c[4] = char_from_letters_space(n % 27);
    n /= 27;
    c[3] = char_from_letters_space(n % 27);
    n /= 27;
    c[2] = (b'0' + (n % 10) as u8) as char;
    n /= 10;
    c[1] = char_from_alphanum(n % 36);
    n /= 36;
    c[0] = char_from_alphanum_space(n % 37);

    let mut out: String = c.iter().collect();
    out = out.trim().to_string();
    if out.len() < 3 {
        return None;
    }
    if ip != 0 {
        if i3 == 1 {
            out.push_str("/R");
        } else if i3 == 2 {
            out.push_str("/P");
        }
    }
    Some(out)
}

/// Unpacked standard FT8/FT4 message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnpackedStdMessage {
    pub to: String,
    pub de: String,
    pub extra: String,
    pub grid: String,
    pub full: String,
}

/// Unpacks a type-1 or type-2 77-bit FT8/FT4 payload.
pub fn unpack_std_message(payload: &[u8; 10]) -> Option<UnpackedStdMessage> {
    const MAX_GRID4: u16 = 32_400;

    let i3 = (payload[9] >> 3) & 0x07;
    if i3 != 1 && i3 != 2 {
        return None;
    }

    let word_to = (u32::from(payload[0]) << 21)
        | (u32::from(payload[1]) << 13)
        | (u32::from(payload[2]) << 5)
        | (u32::from(payload[3]) >> 3);
    let word_de = (u32::from(payload[3] & 0x07) << 26)
        | (u32::from(payload[4]) << 18)
        | (u32::from(payload[5]) << 10)
        | (u32::from(payload[6]) << 2)
        | (u32::from(payload[7]) >> 6);
    let ir = (payload[7] >> 5) & 0x01;
    let igrid4 = (u16::from(payload[7] & 0x1F) << 10)
        | (u16::from(payload[8]) << 2)
        | (u16::from(payload[9]) >> 6);

    let to = unpack_call28(word_to >> 1, (word_to & 1) as u8, i3)?;
    let de = unpack_call28(word_de >> 1, (word_de & 1) as u8, i3)?;

    let (grid, extra) = if igrid4 < MAX_GRID4 {
        let mut n = igrid4;
        let g3 = (b'0' + (n % 10) as u8) as char;
        n /= 10;
        let g2 = (b'0' + (n % 10) as u8) as char;
        n /= 10;
        let g1 = (b'A' + (n % 18) as u8) as char;
        n /= 18;
        let g0 = (b'A' + (n % 18) as u8) as char;
        let g = format!("{g0}{g1}{g2}{g3}");
        let ex = if ir != 0 { format!("R {g}") } else { g.clone() };
        (g, ex)
    } else {
        let irpt = i32::from(igrid4) - i32::from(MAX_GRID4);
        let ex = match irpt {
            0 => return None,
            1 => String::new(),
            2 => "RRR".to_string(),
            3 => "RR73".to_string(),
            4 => "73".to_string(),
            _ => {
                let rpt = irpt - 35;
                format!("{}{rpt:+03}", if ir != 0 { "R" } else { "" })
            }
        };
        (String::new(), ex)
    };

    let full = if extra.is_empty() {
        format!("{to} {de}")
    } else {
        format!("{to} {de} {extra}")
    };

    Some(UnpackedStdMessage {
        to,
        de,
        extra,
        grid,
        full,
    })
}

/// Linearly resamples mono audio to `target_sr_hz`.
pub fn resample_linear(samples: &[f32], src_sr_hz: u32, target_sr_hz: u32) -> Vec<f32> {
    const MAX_RESAMPLED_SAMPLES: usize = 16_000_000;
    if src_sr_hz == 0 || target_sr_hz == 0 {
        return Vec::new();
    }
    if src_sr_hz == target_sr_hz || samples.len() < 2 {
        return samples.to_vec();
    }
    let step = f64::from(src_sr_hz) / f64::from(target_sr_hz);
    let est = (samples.len() - 1) as f64 / step;
    if !est.is_finite() || est < 0.0 || est > MAX_RESAMPLED_SAMPLES as f64 {
        return Vec::new();
    }
    let out_len = est.floor() as usize;
    let mut out = Vec::with_capacity(out_len);
    let mut pos = 0.0f64;
    let last = (samples.len() - 1) as f64;
    while pos < last {
        let i0 = pos as usize;
        let frac = pos - i0 as f64;
        let s = (1.0 - frac) * f64::from(samples[i0]) + frac * f64::from(samples[i0 + 1]);
        out.push(if s.is_finite() { s as f32 } else { 0.0 });
        pos += step;
    }
    out
}
