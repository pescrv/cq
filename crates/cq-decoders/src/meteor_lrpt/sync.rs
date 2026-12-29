//! From serial soft bits to CADU bits: deinterleaving (80k mode), frame sync and Viterbi.
//!
//! Frame sync correlates the *encoded* sync marker on the soft bits, before the Viterbi decoder,
//! and every frame is then decoded on its own. A cycle slip or a fade costs the frames it hits and
//! nothing else.

use super::{conv_encode_bits, CADU_LEN, SYNC_WORD_ASM};

/// Bits in a CADU.
const FRAME_BITS: usize = CADU_LEN * 8;
/// Soft bits in an encoded CADU.
pub(super) const FRAME_SOFT: usize = FRAME_BITS * 2;
/// Soft bits after a frame that settle the last decisions of the Viterbi decoder.
const TAIL_SOFT: usize = 96;
/// Marker bits whose encoding does not depend on the bits before them.
const MARKER_PAIRS: usize = 32 - 6;
/// Correlation at which a marker is taken without looking for a better one. That of noise has a
/// standard deviation of 0.14; at `Eb/N0` = 3 dB that of a marker is 0.8 on average.
const CERTAIN: f32 = 0.75;

/// How the soft bits of a frame map to the code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Variant {
    /// Bits are NRZ-M encoded, as on Meteor-M N2-2 and later.
    pub differential: bool,
    /// G2 is sent before G1.
    pub swapped: bool,
    /// Signs of G1 and G2: 1 or -1.
    signs: [i32; 2],
}

/// Marker found in the stream.
#[derive(Debug, Clone, Copy)]
struct Match {
    position: usize,
    score: f32,
    variant: Variant,
}

/// A decoded frame, not yet checked.
pub(super) struct Candidate {
    /// Decoded bits, with the marker restored.
    pub cadu: [u8; CADU_LEN],
    /// Correlation of the encoded marker, at most 1.
    pub score: f32,
    /// Wrong bits among the 25 of the marker that do not depend on the data before it.
    pub marker_errors: u32,
}

/// Signs of the encoded marker for the positions of G1 and G2 (`+1` or `-1`).
#[derive(Clone, Copy)]
struct MarkerSigns([[i8; MARKER_PAIRS]; 2]);

impl MarkerSigns {
    fn new(differential: bool) -> Self {
        let mut last = 0u8;
        let bits = (0..32).rev().map(|shift| {
            let bit = (SYNC_WORD_ASM >> shift) as u8 & 1;
            last = if differential { last ^ bit } else { bit };
            last
        });
        let mut signs = [[0i8; MARKER_PAIRS]; 2];
        for (k, (g1, g2)) in conv_encode_bits(bits).skip(6).enumerate() {
            signs[0][k] = if g1 != 0 { 1 } else { -1 };
            signs[1][k] = if g2 != 0 { 1 } else { -1 };
        }
        Self(signs)
    }
}

/// Finds and decodes frames in a stream of soft bits.
pub(super) struct Framer {
    markers: [(bool, MarkerSigns); 2],
    soft: Vec<i8>,
    scanned: usize,
    best: Option<Match>,
    /// The last frame was good, so the next one starts at the front of `soft`.
    locked: Option<Variant>,
}

impl Framer {
    pub fn new() -> Self {
        Self {
            markers: [true, false].map(|d| (d, MarkerSigns::new(d))),
            soft: Vec::new(),
            scanned: 0,
            best: None,
            locked: None,
        }
    }

    pub fn push(&mut self, soft: &[i8]) {
        self.soft.extend_from_slice(soft);
    }

    /// Normalized correlation of the marker at `position`: ±1 for a clean one.
    fn correlate(&self, position: usize) -> Match {
        let window = &self.soft[position + 12..position + 12 + 2 * MARKER_PAIRS];
        let energy: i32 = window
            .iter()
            .map(|&s| {
                let v = i32::from(s);
                v * v
            })
            .sum();
        let norm = (energy as f32 * window.len() as f32).sqrt().max(1.0);
        let mut best_abs_sum = -1i32;
        let mut best_variant = Variant {
            differential: true,
            swapped: false,
            signs: [1; 2],
        };
        for &(differential, MarkerSigns([g1, g2])) in &self.markers {
            let mut s0_norm = 0i32;
            let mut s1_norm = 0i32;
            let mut s0_swap = 0i32;
            let mut s1_swap = 0i32;
            for (k, pair) in window.chunks_exact(2).enumerate() {
                let a = i32::from(pair[0]);
                let b = i32::from(pair[1]);
                let m1 = i32::from(g1[k]);
                let m2 = i32::from(g2[k]);
                s0_norm += a * m1;
                s1_norm += b * m2;
                s0_swap += b * m1;
                s1_swap += a * m2;
            }
            let sum_norm = s0_norm.abs() + s1_norm.abs();
            if sum_norm > best_abs_sum {
                best_abs_sum = sum_norm;
                best_variant = Variant {
                    differential,
                    swapped: false,
                    signs: [
                        if s0_norm < 0 { -1 } else { 1 },
                        if s1_norm < 0 { -1 } else { 1 },
                    ],
                };
            }
            let sum_swap = s0_swap.abs() + s1_swap.abs();
            if sum_swap > best_abs_sum {
                best_abs_sum = sum_swap;
                best_variant = Variant {
                    differential,
                    swapped: true,
                    signs: [
                        if s0_swap < 0 { -1 } else { 1 },
                        if s1_swap < 0 { -1 } else { 1 },
                    ],
                };
            }
        }
        Match {
            position,
            score: best_abs_sum.max(0) as f32 / norm,
            variant: best_variant,
        }
    }

    fn decode(&self, position: usize, score: f32, v: Variant) -> Candidate {
        let end = self.soft.len().min(position + FRAME_SOFT + TAIL_SOFT);
        let bits = viterbi(self.soft[position..end].chunks_exact(2).map(|pair| {
            let (a, b) = if v.swapped {
                (pair[1], pair[0])
            } else {
                (pair[0], pair[1])
            };
            (i32::from(a) * v.signs[0], i32::from(b) * v.signs[1])
        }));
        let mut cadu = [0u8; CADU_LEN];
        let mut last = 0;
        for (k, &bit) in bits[..FRAME_BITS].iter().enumerate() {
            let value = if v.differential { bit ^ last } else { bit };
            last = bit;
            cadu[k / 8] |= value << (7 - k % 8);
        }
        let marker = u32::from_be_bytes([cadu[0], cadu[1], cadu[2], cadu[3]]);
        let marker_errors = ((marker ^ SYNC_WORD_ASM) << 7).count_ones();
        cadu[..4].copy_from_slice(&SYNC_WORD_ASM.to_be_bytes());
        Candidate {
            cadu,
            score,
            marker_errors,
        }
    }

    fn advance(&mut self, by: usize) {
        self.soft.drain(..by.min(self.soft.len()));
        self.scanned = 0;
        self.best = None;
    }

    /// Decodes every frame available. `check` tells whether a candidate is a good frame;
    /// `end_of_stream` accepts frames without the soft bits that normally follow them.
    pub fn drain(&mut self, end_of_stream: bool, mut check: impl FnMut(&Candidate) -> bool) {
        let tail = if end_of_stream { 0 } else { TAIL_SOFT };
        loop {
            if let Some(variant) = self.locked {
                if self.soft.len() < FRAME_SOFT + tail {
                    return;
                }
                // The signs may have changed with a cycle slip in the previous frame.
                let here = self.correlate(0);
                let certain = here.score >= CERTAIN;
                let variant = if certain { here.variant } else { variant };
                if check(&self.decode(0, here.score, variant)) {
                    self.advance(FRAME_SOFT);
                    self.locked = Some(variant);
                } else {
                    self.locked = None;
                    self.scanned = 1;
                }
                continue;
            }

            let mut certain = None;
            while self.scanned < FRAME_SOFT && self.scanned + FRAME_SOFT + tail <= self.soft.len() {
                let found = self.correlate(self.scanned);
                self.scanned += 1;
                if self.best.is_none_or(|b| found.score > b.score) {
                    self.best = Some(found);
                }
                if found.score >= CERTAIN {
                    certain = Some(found);
                    break;
                }
            }
            // Exactly one marker starts within any frame length; take the best match.
            let complete = self.scanned == FRAME_SOFT;
            if certain.is_none() && !complete && !end_of_stream {
                return;
            }
            if let Some(m) = certain.or_else(|| self.best.take()) {
                if check(&self.decode(m.position, m.score, m.variant)) {
                    self.advance(m.position + FRAME_SOFT);
                    self.locked = Some(m.variant);
                    continue;
                }
            }
            if certain.is_some() {
                self.best = None;
            } else if complete {
                self.advance(FRAME_SOFT);
            } else {
                return;
            }
        }
    }
}

/// Maximum-likelihood decoding of a block with the K=7 rate-1/2 code, from an unknown state.
///
/// Input is one `(G1, G2)` pair per bit, positive for 1.
pub(super) fn viterbi(pairs: impl Iterator<Item = (i32, i32)>) -> Vec<u8> {
    const STATES: usize = 64;
    // Outputs for state `s` (six previous bits, newest lowest) followed by a 0. Both generators
    // contain the newest and the oldest bit, so flipping either complements both outputs.
    let outputs: [(i32, i32); STATES / 2] = std::array::from_fn(|s| {
        let (g1, g2) = super::conv_parity((s << 1) as u8);
        (i32::from(g1) * 2 - 1, i32::from(g2) * 2 - 1)
    });
    let mut metrics = [0i32; STATES];
    // Bit `n` is set when the best way into state `n` came from the state with the oldest bit set.
    let mut decisions: Vec<u64> = Vec::with_capacity(pairs.size_hint().0);
    for (r1, r2) in pairs {
        let mut next = [0i32; STATES];
        let mut decision = 0u64;
        for (s, &(o1, o2)) in outputs.iter().enumerate() {
            let branch = r1 * o1 + r2 * o2;
            let (low, high) = (metrics[s], metrics[s + STATES / 2]);
            for (bit, branch) in [(0, branch), (1, -branch)] {
                let (from_low, from_high) = (low + branch, high - branch);
                let n = s * 2 + bit;
                next[n] = from_low.max(from_high);
                decision |= u64::from(from_high > from_low) << n;
            }
        }
        // Metrics grow by at most 256 per step: no overflow within any frame-sized block.
        metrics = next;
        decisions.push(decision);
    }
    let mut state = (0..STATES).max_by_key(|&s| metrics[s]).unwrap_or(0);
    let mut bits = vec![0u8; decisions.len()];
    for (bit, decision) in bits.iter_mut().zip(&decisions).rev() {
        *bit = (state & 1) as u8;
        state = (state >> 1) | (((decision >> state) & 1) as usize * (STATES / 2));
    }
    bits
}

/// Marker the 80k mode inserts before every [`INTERLEAVED_RUN`] soft bits.
const INTERLEAVER_MARKER: u8 = 0x27;
/// Soft bits between markers.
const INTERLEAVED_RUN: usize = 72;
const MARKER_PERIOD: usize = INTERLEAVED_RUN + 8;
/// Branches of the convolutional interleaver.
const BRANCHES: usize = 36;
/// Delay difference between neighbouring branches, in soft bits of the stream.
const BRANCH_DELAY: usize = 2048 * BRANCHES;
const INTERLEAVER_SPAN: usize = BRANCH_DELAY * (BRANCHES - 1);
/// Markers examined together: 32 ms.
const MARKER_GROUP: usize = 64;

const fn marker_sign(bit: usize) -> i8 {
    if INTERLEAVER_MARKER >> (7 - bit) & 1 == 1 {
        1
    } else {
        -1
    }
}

/// Marker sync and deinterleaver of the 80k mode. Its output lags the input by 18 s.
pub(super) struct Deinterleaver {
    input: Vec<i8>,
    synced: bool,
    ring: Vec<i8>,
    /// Interleaved soft bits consumed.
    count: usize,
}

impl Deinterleaver {
    pub fn new() -> Self {
        Self {
            input: Vec::new(),
            synced: false,
            ring: vec![0; INTERLEAVER_SPAN + BRANCHES],
            count: 0,
        }
    }

    /// Marker correlation at `offset`: score and the signs of the even and odd soft bits.
    fn correlate(&self, offset: usize) -> (f32, [i8; 2]) {
        let mut sums = [0i32; 2];
        let mut level = 0;
        for start in (0..MARKER_GROUP).map(|m| offset + m * MARKER_PERIOD) {
            for (k, &s) in self.input[start..start + 8].iter().enumerate() {
                sums[k % 2] += i32::from(s) * i32::from(marker_sign(k));
                level += i32::from(s).abs();
            }
        }
        let score = (sums[0].abs() + sums[1].abs()) as f32 / level.max(1) as f32;
        (score, sums.map(|s| if s < 0 { -1 } else { 1 }))
    }

    pub fn push(&mut self, soft: &[i8], out: &mut Vec<i8>) {
        /// Noise gives 0.07 on average and practically never this much.
        const PRESENT: f32 = 0.35;
        const GROUP: usize = MARKER_GROUP * MARKER_PERIOD;
        // Kept in front so that a slip can be followed both ways.
        const FRONT: usize = MARKER_PERIOD / 2;
        self.input.extend_from_slice(soft);
        while self.input.len() >= FRONT + GROUP + MARKER_PERIOD {
            let (mut score, mut signs) = self.correlate(FRONT);
            let mut offset = FRONT;
            if !self.synced || score < PRESENT {
                for candidate in 0..MARKER_PERIOD {
                    let found = self.correlate(candidate);
                    if found.0 > score {
                        (score, signs) = found;
                        offset = candidate;
                    }
                }
                if score >= PRESENT {
                    self.synced = true;
                } else {
                    offset = FRONT;
                }
            }
            // Until the first marker there is nothing to deinterleave. Later, a fade is passed
            // through so that the branches stay aligned.
            if self.synced {
                for m in 0..MARKER_GROUP {
                    let start = offset + m * MARKER_PERIOD + 8;
                    for k in 0..INTERLEAVED_RUN {
                        self.deinterleave(self.input[start + k] * signs[k % 2], out);
                    }
                }
            }
            self.input.drain(..offset + GROUP - FRONT);
        }
    }

    fn deinterleave(&mut self, soft: i8, out: &mut Vec<i8>) {
        let len = self.ring.len();
        let delay = self.count % BRANCHES * BRANCH_DELAY;
        if let Some(position) = self.count.checked_sub(delay) {
            self.ring[position % len] = soft;
        }
        if let Some(ready) = self.count.checked_sub(INTERLEAVER_SPAN) {
            out.push(std::mem::take(&mut self.ring[ready % len]));
        }
        self.count += 1;
    }
}
