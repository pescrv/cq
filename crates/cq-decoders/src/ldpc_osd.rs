//! Ordered-statistics decoding (OSD) of the FT8 LDPC(174, 91) code.
//!
//! Belief propagation loses 1-2 dB on a code this short. OSD (Fossorier & Lin, 1995) recovers
//! most of it: take the 91 most reliable independent bits as the message, re-encode, and also try
//! every one- and two-bit change of them, keeping the codeword closest to the received soft bits.

use crate::ft8_common::{encode_ldpc_174_91, LDPC_K, LDPC_K_BYTES, LDPC_N};

/// 174 code bits, bit `n` stored at `word[n / 64] >> (n % 64)`.
type Row = [u64; 3];

const ROW_BYTES: usize = LDPC_N.div_ceil(8);

fn bit(row: &Row, n: usize) -> bool {
    (row[n / 64] >> (n % 64)) & 1 != 0
}

fn xor(a: &Row, b: &Row) -> Row {
    [a[0] ^ b[0], a[1] ^ b[1], a[2] ^ b[2]]
}

/// Order-2 OSD decoder with a precomputed generator matrix.
pub struct OsdDecoder {
    generator: Vec<Row>,
}

impl Default for OsdDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl OsdDecoder {
    pub fn new() -> Self {
        let generator = (0..LDPC_K)
            .map(|k| {
                let mut a91 = [0u8; LDPC_K_BYTES];
                a91[k >> 3] = 0x80 >> (k & 7);
                let mut row = [0u64; 3];
                for (n, &b) in encode_ldpc_174_91(&a91).iter().enumerate() {
                    row[n / 64] |= u64::from(b) << (n % 64);
                }
                row
            })
            .collect();
        Self { generator }
    }

    /// Returns the best codeword found for `llr` (positive favours bit `1`).
    ///
    /// The result always satisfies the parity checks; only the CRC and the caller's own
    /// plausibility checks can tell a real message from noise.
    pub fn decode(&self, llr: &[f32; LDPC_N]) -> [u8; LDPC_N] {
        let mut order: Vec<usize> = (0..LDPC_N).collect();
        order.sort_unstable_by(|&a, &b| llr[b].abs().total_cmp(&llr[a].abs()));

        // Reduce the generator so the most reliable independent bits form an identity matrix.
        let mut rows = self.generator.clone();
        let mut basis_cols = Vec::with_capacity(LDPC_K);
        for &col in &order {
            let rank = basis_cols.len();
            let Some(pivot) = (rank..LDPC_K).find(|&r| bit(&rows[r], col)) else {
                continue;
            };
            rows.swap(rank, pivot);
            let pivot_row = rows[rank];
            for (r, row) in rows.iter_mut().enumerate() {
                if r != rank && bit(row, col) {
                    *row = xor(row, &pivot_row);
                }
            }
            basis_cols.push(col);
            if basis_cols.len() == LDPC_K {
                break;
            }
        }
        let mut hard = [0u64; 3];
        for (n, &v) in llr.iter().enumerate() {
            hard[n / 64] |= u64::from(v > 0.0) << (n % 64);
        }
        // `diff` is codeword XOR hard decisions; its weighted size is the distance to minimise.
        let mut diff = hard;
        for (row, &col) in rows.iter().zip(&basis_cols) {
            if llr[col] > 0.0 {
                diff = xor(&diff, row);
            }
        }

        let cost = CostTable::new(llr);
        let mut best = diff;
        let mut best_cost = cost.of(&diff);
        let mut consider = |d: Row| {
            let c = cost.of(&d);
            if c < best_cost {
                best_cost = c;
                best = d;
            }
        };
        for i in 0..LDPC_K {
            let one = xor(&diff, &rows[i]);
            consider(one);
            for row in &rows[i + 1..] {
                consider(xor(&one, row));
            }
        }

        let codeword = xor(&best, &hard);
        std::array::from_fn(|n| u8::from(bit(&codeword, n)))
    }
}

/// Sum of `|llr|` over the set bits of a row, one table lookup per byte.
struct CostTable(Vec<[f32; 256]>);

impl CostTable {
    fn new(llr: &[f32; LDPC_N]) -> Self {
        let mut table = vec![[0.0f32; 256]; ROW_BYTES];
        for (byte, sums) in table.iter_mut().enumerate() {
            for v in 1..256usize {
                let low = v.trailing_zeros() as usize;
                let weight = llr.get(byte * 8 + low).map_or(0.0, |x| x.abs());
                sums[v] = sums[v & (v - 1)] + weight;
            }
        }
        Self(table)
    }

    fn of(&self, row: &Row) -> f32 {
        let bytes = row.iter().flat_map(|w| w.to_le_bytes());
        self.0
            .iter()
            .zip(bytes)
            .map(|(sums, b)| sums[usize::from(b)])
            .sum()
    }
}
