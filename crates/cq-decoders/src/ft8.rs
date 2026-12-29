//! Clean-room FT8 UTC-windowed decoder (8-GFSK, 6.25 Hz tone spacing, 15 s slots).
//!
//! Written from the published protocol description (Franke, Somerville and Taylor, "The FT4 and
//! FT8 Communication Protocols", QEX, July/August 2020), not from WSJT-X source.
//!
//! Pipeline:
//! - Resamples audio to 12 kHz if needed.
//! - Searches a power spectrogram (3.125 Hz x 40 ms grid) for the three 7x7 Costas arrays.
//! - Moves each candidate to complex baseband at 200 Hz and refines its time and frequency.
//! - Computes bit log-likelihood ratios from 1, 2 and 3 symbols added coherently. Longer groups
//!   gain on steady signals, shorter ones survive fading.
//! - Decodes LDPC(174, 91) with belief propagation, then ordered statistics, and checks CRC-14.
//! - Subtracts decoded signals, following their fading, and searches again (3 passes).
//!
//! Reported SNR uses the WSJT-X convention: mean signal power over noise power in 2500 Hz.

use std::collections::BTreeSet;
use std::f64::consts::TAU;

use crate::fft::{FftPlan, C32};
use crate::ft8_common::{
    bp_decode_soft, resample_linear, unpack_std_message, verify_and_extract_a77, LDPC_K,
    LDPC_K_BYTES, LDPC_N,
};
use crate::ldpc_osd::OsdDecoder;
use crate::{DecodedEvent, DecoderSpec, UtcWindowedDecoder};

pub const AUDIO_SR_HZ: u32 = 12_000;
pub const WIN_SAMPLES: usize = 1920; // 160 ms symbol @ 12 kHz
pub const FFT_SIZE: usize = 3840; // 3.125 Hz/bin (tones every 2 bins)
pub const HOP: usize = 480; // 40 ms quarter-symbol hop
pub const SLOT_SAMPLES: usize = 180_000; // 15 s @ 12 kHz
const MIN_BIN: usize = 64; // 200 Hz
const MAX_BIN: usize = 960; // 3000 Hz
const BIN_SPAN: usize = MAX_BIN - MIN_BIN;
const BIN_HZ: f64 = 3.125;
const TONE_HZ: f64 = 6.25;

pub const COSTAS_PATTERN: [u8; 7] = [3, 1, 4, 0, 6, 5, 2];
pub const GRAY_MAP: [u8; 8] = [0, 1, 3, 2, 5, 6, 4, 7];

const NUM_SYMBOLS: usize = 79;
const COSTAS_STARTS: [usize; 3] = [0, 36, 72];
/// Shortest audio searched: one full transmission.
const MIN_BLOCKS: usize = 316;
/// Transmissions may start this many 40 ms blocks before the audio does, or run past its end.
const EDGE_BLOCKS: isize = 50;

/// 12 kHz to 200 Hz.
const DECIMATION: usize = 60;
const BASEBAND_SR_HZ: f64 = 200.0;
const BASEBAND_SYMBOL: usize = WIN_SAMPLES / DECIMATION;

const BP_ITERATIONS: usize = 12;
/// Fewest of the 21 Costas symbols whose strongest tone must be the right one.
const MIN_SYNC_HITS: usize = 7;
/// Least share of the power that must be in a codeword's tones (1/8 for noise).
const MIN_TONE_SHARE: f32 = 0.33;
const NOISE_QUANTILE: f32 = 0.3;

/// Decoded FT8 message metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct Ft8Decode {
    /// Mean signal power over noise power in 2500 Hz.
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
    /// Start in 40 ms blocks; negative when the first symbols precede the audio.
    t_blk: isize,
    score: f32,
}

/// Spectrogram power, `BIN_SPAN` bins per block.
struct Spectrogram {
    power: Vec<f32>,
    num_blocks: usize,
}

impl Spectrogram {
    fn row(&self, blk: usize) -> &[f32] {
        &self.power[blk * BIN_SPAN..(blk + 1) * BIN_SPAN]
    }
}

/// A candidate at its refined time and frequency.
struct Demodulated {
    /// Complex amplitude of each tone in each symbol; zero for symbols outside the audio.
    tones: Vec<[C32; 8]>,
    freq_hz: f64,
    start_sample: isize,
}

impl Demodulated {
    /// Improves the time and frequency estimates once every transmitted tone is known.
    ///
    /// A window that starts `late` seconds after the symbol turns tone `k` by `k * 6.25 * late`
    /// cycles, and a frequency error turns each symbol further than the one before. Both show in
    /// the phase between neighbouring symbols, far more finely than in their power.
    fn align_to(&mut self, syms: &[u8; NUM_SYMBOLS]) {
        const LATE_STEP: f64 = 0.000_25;
        const FREQ_STEP: f64 = 0.05;
        // Phase products summed by tone difference (-7..=7).
        let mut by_step = [(0.0f64, 0.0f64); 15];
        for (rows, pair) in self.tones.windows(2).zip(syms.windows(2)) {
            let a = rows[0][usize::from(pair[0])];
            let b = rows[1][usize::from(pair[1])];
            let sum = &mut by_step[usize::from(7 + pair[1] - pair[0])];
            sum.0 += f64::from(a.re * b.re + a.im * b.im);
            sum.1 += f64::from(a.re * b.im - a.im * b.re);
        }
        let symbol_sec = WIN_SAMPLES as f64 / f64::from(AUDIO_SR_HZ);
        let mut best = (0.0f64, 0.0f64, 0.0f64);
        for late in (-28..=28).map(|i| f64::from(i) * LATE_STEP) {
            for freq in (-16..=16).map(|i| f64::from(i) * FREQ_STEP) {
                let score: f64 = by_step
                    .iter()
                    .zip(-7i32..)
                    .map(|(&(re, im), step)| {
                        let turn = TAU * (freq * symbol_sec + f64::from(step) * TONE_HZ * late);
                        re * turn.cos() + im * turn.sin()
                    })
                    .sum();
                if score > best.0 {
                    best = (score, late, freq);
                }
            }
        }
        self.start_sample -= (best.1 * f64::from(AUDIO_SR_HZ)).round() as isize;
        self.freq_hz += best.2;
    }
}

/// UTC-windowed FT8 decoder.
pub struct Ft8Decoder {
    spec: DecoderSpec,
    fft_plan: FftPlan,
    hann_win: Vec<f32>,
    fft_buf: Vec<C32>,
    /// Slot-length and matching 200 Hz plans, kept for the last window length seen.
    slot_plans: Option<(FftPlan, FftPlan)>,
    bb_buf: Vec<C32>,
    osd: OsdDecoder,
    gfsk_pulse: Vec<f64>,
}

impl Ft8Decoder {
    pub fn new(spec: DecoderSpec) -> Self {
        let hann_win: Vec<f32> = (0..WIN_SAMPLES)
            .map(|i| (0.5 * (1.0 - (TAU * i as f64 / WIN_SAMPLES as f64).cos())) as f32)
            .collect();
        Self {
            spec,
            fft_plan: FftPlan::new(FFT_SIZE),
            hann_win,
            fft_buf: vec![C32::default(); FFT_SIZE],
            slot_plans: None,
            bb_buf: Vec::new(),
            osd: OsdDecoder::new(),
            gfsk_pulse: gfsk_pulse(),
        }
    }

    /// Decodes FT8 audio of at least one transmission (12.8 s) at `sample_rate_hz`.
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
        // Only ratios matter below; unit RMS keeps single precision comfortable.
        let energy: f64 = work_audio.iter().map(|&s| f64::from(s).powi(2)).sum();
        let rms = (energy / work_audio.len() as f64).sqrt();
        if !rms.is_finite() || rms <= 0.0 {
            return Vec::new();
        }
        for s in &mut work_audio {
            *s = (f64::from(*s) / rms) as f32;
        }
        let num_blocks = (work_audio.len() - WIN_SAMPLES) / HOP + 1;
        if num_blocks < MIN_BLOCKS {
            return Vec::new();
        }

        // Hann sidelobes stay below the noise even next to strong signals, so this one measures
        // the noise floor. The search uses a plain window: it is matched to the symbol.
        let noise_map = self.spectrogram(&work_audio, num_blocks, true);
        let mut dedup = BTreeSet::new();
        let mut results = Vec::new();

        for _pass in 0..3 {
            let wf = self.spectrogram(&work_audio, num_blocks, false);
            let cands = find_ft8_candidates(&wf, 1.4, 300);
            let spectrum = self.slot_spectrum(&work_audio);

            let mut new_in_pass = 0usize;
            for c in cands {
                let Some(mut demod) = self.demodulate(&spectrum, work_audio.len(), c) else {
                    continue;
                };
                let Some(codeword) = self.decode_candidate(&demod) else {
                    continue;
                };
                let Some(msg) = message_of(&codeword).and_then(|a77| unpack_std_message(&a77))
                else {
                    continue;
                };
                if !dedup.insert(msg.full.clone()) {
                    continue;
                }
                let syms = reencode_ft8_symbols(&codeword);
                demod.align_to(&syms);
                results.push(Ft8Decode {
                    snr_db: snr_2500_db(&demod, &syms, noise_power(&noise_map, &demod)),
                    dt_sec: ((demod.start_sample as f64 / f64::from(AUDIO_SR_HZ) - 0.5) * 10.0)
                        .round() as f32
                        / 10.0,
                    audio_hz: demod.freq_hz.round() as f32,
                    callsign: msg.de,
                    grid: msg.grid,
                    message: msg.full,
                });
                new_in_pass += 1;
                subtract_decoded_signal(&mut work_audio, &self.gfsk_pulse, &demod, &syms);
            }

            if new_in_pass == 0 {
                break;
            }
        }

        results
    }

    /// Power spectrogram on the 3.125 Hz x 40 ms grid.
    fn spectrogram(&mut self, audio: &[f32], num_blocks: usize, hann: bool) -> Spectrogram {
        let mut power = vec![0.0f32; num_blocks * BIN_SPAN];
        // Two real blocks share one complex transform and are separated by symmetry.
        for (pair, rows) in power.chunks_mut(2 * BIN_SPAN).enumerate() {
            self.fft_buf.fill(C32::default());
            let first = pair * 2 * HOP;
            let second_exists = rows.len() > BIN_SPAN;
            for i in 0..WIN_SAMPLES {
                let w = if hann { self.hann_win[i] } else { 1.0 };
                let im = if second_exists {
                    audio[first + HOP + i]
                } else {
                    0.0
                };
                self.fft_buf[i] = C32::new(audio[first + i] * w, im * w);
            }
            self.fft_plan.fft_in_place(&mut self.fft_buf);
            let (row_a, row_b) = rows.split_at_mut(BIN_SPAN);
            for b in 0..BIN_SPAN {
                let p = self.fft_buf[MIN_BIN + b];
                let q = self.fft_buf[FFT_SIZE - MIN_BIN - b];
                row_a[b] = 0.25 * C32::new(p.re + q.re, p.im - q.im).mag_sq();
                if let Some(slot) = row_b.get_mut(b) {
                    *slot = 0.25 * C32::new(p.im + q.im, q.re - p.re).mag_sq();
                }
            }
        }
        Spectrogram { power, num_blocks }
    }

    /// Spectrum of the whole window, zero-padded to a length the FFT supports.
    fn slot_spectrum(&mut self, audio: &[f32]) -> Vec<C32> {
        let len = smooth_len(audio.len());
        if self.slot_plans.as_ref().map(|(p, _)| p.len()) != Some(len) {
            self.slot_plans = Some((FftPlan::new(len), FftPlan::new(len / DECIMATION)));
        }
        let mut buf = vec![C32::default(); len];
        for (slot, &x) in buf.iter_mut().zip(audio) {
            slot.re = x;
        }
        if let Some((plan, _)) = &mut self.slot_plans {
            plan.fft_in_place(&mut buf);
        }
        buf
    }

    /// Complex baseband at 200 Hz with `base_hz` (the lowest tone) at zero frequency.
    /// Result is written into `self.bb_buf`.
    fn baseband(&mut self, spectrum: &[C32], base_hz: f64) -> f64 {
        let bin_hz = f64::from(AUDIO_SR_HZ) / spectrum.len() as f64;
        let centre = (base_hz / bin_hz).round() as isize;
        let out_len = spectrum.len() / DECIMATION;
        self.bb_buf.clear();
        self.bb_buf.resize(out_len, C32::default());
        let edge = 1.5 * TONE_HZ;
        let (low, high) = (-edge, 7.0 * TONE_HZ + edge);
        let first = (low / bin_hz).ceil() as isize;
        let last = (high / bin_hz).floor() as isize;
        for k in first..=last {
            let Some(&x) = usize::try_from(centre + k)
                .ok()
                .and_then(|i| spectrum.get(i))
            else {
                continue;
            };
            let f = k as f64 * bin_hz;
            let margin = ((f - low).min(high - f) / (0.5 * TONE_HZ)).clamp(0.0, 1.0);
            let gain = (0.5 - 0.5 * (margin * TAU * 0.5).cos()) as f32;
            // Conjugating here and below turns the forward transform into an inverse one.
            self.bb_buf[k.rem_euclid(out_len as isize) as usize] =
                C32::new(x.re * gain, -x.im * gain);
        }
        if let Some((_, plan)) = &mut self.slot_plans {
            plan.fft_in_place(&mut self.bb_buf);
        }
        let scale = 1.0 / spectrum.len() as f32;
        for v in &mut self.bb_buf {
            *v = C32::new(v.re * scale, -v.im * scale);
        }
        centre as f64 * bin_hz
    }

    fn demodulate(
        &mut self,
        spectrum: &[C32],
        audio_len: usize,
        c: Candidate,
    ) -> Option<Demodulated> {
        let coarse_hz = (MIN_BIN + c.f_bin) as f64 * BIN_HZ;
        let centre_hz = self.baseband(spectrum, coarse_hz);
        let iq = &self.bb_buf[..audio_len / DECIMATION];

        let mut start = c.t_blk * (HOP / DECIMATION) as isize;
        let mut offset_hz = coarse_hz - centre_hz;
        let refine_time = |start: isize, offset_hz: f64, reach: isize| {
            let refs = tone_references(offset_hz);
            (start - reach..=start + reach)
                .max_by(|&a, &b| sync_power(iq, a, &refs).total_cmp(&sync_power(iq, b, &refs)))
                .unwrap_or(start)
        };
        start = refine_time(start, offset_hz, 6);
        offset_hz = (-5..=5)
            .map(|i| offset_hz + f64::from(i) * 0.5)
            .map(|f| (f, sync_power(iq, start, &tone_references(f))))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(offset_hz, |best| best.0);
        start = refine_time(start, offset_hz, 3);

        let refs = tone_references(offset_hz);
        let tones: Vec<[C32; 8]> = (0..NUM_SYMBOLS)
            .map(|s| {
                symbol_at(iq, start, s).map_or([C32::default(); 8], |sym| {
                    std::array::from_fn(|t| correlate(sym, &refs[t]))
                })
            })
            .collect();
        let sync_hits = costas_symbols()
            .filter(|&(s, tone)| {
                let p = tones[s].map(C32::mag_sq);
                p[tone] > 0.0 && p.iter().all(|&x| x <= p[tone])
            })
            .count();
        (sync_hits >= MIN_SYNC_HITS).then_some(Demodulated {
            tones,
            freq_hz: centre_hz + offset_hz,
            start_sample: start * DECIMATION as isize,
        })
    }

    fn decode_candidate(&self, demod: &Demodulated) -> Option<[u8; LDPC_N]> {
        let (amplitude_sq, noise) = costas_levels(&demod.tones)?;
        let mut plain = [0u8; LDPC_N];
        let mut soft = Vec::with_capacity(6);
        for group in 1..=3usize {
            let llr = bit_llrs(&demod.tones, group, amplitude_sq, noise);
            let mut belief = [0.0f32; LDPC_N];
            if bp_decode_soft(&llr, BP_ITERATIONS, &mut plain, &mut belief) == 0
                && message_of(&plain).is_some()
            {
                return Some(plain);
            }
            soft.push(llr);
            soft.push(belief);
        }
        soft.iter()
            .map(|llr| self.osd.decode(llr))
            .find(|cw| message_of(cw).is_some() && is_plausible(demod, cw))
    }
}

/// Rejects codewords that OSD built from noise and that passed the 14-bit CRC by chance.
///
/// On `ft8sim` files down to -22 dB, steady and fading, real messages had a share of 0.334 or
/// more; chance codewords from the same files and from pure noise had 0.319 or less.
fn is_plausible(demod: &Demodulated, codeword: &[u8; LDPC_N]) -> bool {
    let mut on = 0.0f32;
    let mut all = 0.0f32;
    for (row, &tone) in demod.tones.iter().zip(&reencode_ft8_symbols(codeword)) {
        let p = row.map(C32::mag_sq);
        on += p[usize::from(tone)];
        all += p.iter().sum::<f32>();
    }
    on >= MIN_TONE_SHARE * all
}

/// `(symbol index, expected tone)` of the 21 synchronisation symbols.
fn costas_symbols() -> impl Iterator<Item = (usize, usize)> {
    COSTAS_STARTS.iter().flat_map(|&base| {
        COSTAS_PATTERN
            .iter()
            .enumerate()
            .map(move |(k, &tone)| (base + k, usize::from(tone)))
    })
}

fn find_ft8_candidates(wf: &Spectrogram, min_score: f32, max_cands: usize) -> Vec<Candidate> {
    let last_start = wf.num_blocks as isize - (78 * 4 + 1) + EDGE_BLOCKS;
    let costas: Vec<(usize, usize)> = costas_symbols().collect();
    let mut on = vec![0.0f32; BIN_SPAN - 14];
    let mut all = vec![0.0f32; BIN_SPAN - 14];
    let mut raw_cands = Vec::new();
    for t in -EDGE_BLOCKS..=last_start {
        on.fill(0.0);
        all.fill(0.0);
        for &(sym, tone) in &costas {
            let Some(blk) = usize::try_from(t + 4 * sym as isize)
                .ok()
                .filter(|&b| b < wf.num_blocks)
            else {
                continue;
            };
            let row = wf.row(blk);
            let row_len = on.len();
            let on_slice = &row[2 * tone..2 * tone + row_len];
            let r0 = &row[..row_len];
            let r2 = &row[2..2 + row_len];
            let r4 = &row[4..4 + row_len];
            let r6 = &row[6..6 + row_len];
            let r8 = &row[8..8 + row_len];
            let r10 = &row[10..10 + row_len];
            let r12 = &row[12..12 + row_len];
            let r14 = &row[14..14 + row_len];
            for f in 0..row_len {
                on[f] += on_slice[f];
                all[f] += r0[f] + r2[f] + r4[f] + r6[f] + r8[f] + r10[f] + r12[f] + r14[f];
            }
        }
        for (f_bin, (&s, &a)) in on.iter().zip(&all).enumerate() {
            // Mean power in the expected tone over mean power in the other seven.
            let score = 7.0 * s / (a - s).max(1e-9);
            if score > min_score {
                raw_cands.push(Candidate {
                    f_bin,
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
            .any(|kept| rc.f_bin.abs_diff(kept.f_bin) <= 1 && rc.t_blk.abs_diff(kept.t_blk) <= 2);
        if !suppressed {
            cands.push(rc);
            if cands.len() >= max_cands {
                break;
            }
        }
    }
    cands
}

/// Smallest multiple of 960 samples that is `>= len` and has no prime factor above 5.
fn smooth_len(len: usize) -> usize {
    let is_smooth = |mut n: usize| {
        for p in [2, 3, 5] {
            while n % p == 0 {
                n /= p;
            }
        }
        n == 1
    };
    let mut units = len.div_ceil(960).max(1);
    while !is_smooth(units) {
        units += 1;
    }
    units * 960
}

/// One symbol of each tone at 200 Hz, shifted by `offset_hz` and conjugated for correlation.
fn tone_references(offset_hz: f64) -> [[C32; BASEBAND_SYMBOL]; 8] {
    std::array::from_fn(|tone| {
        let step = TAU * (offset_hz + tone as f64 * TONE_HZ) / BASEBAND_SR_HZ;
        std::array::from_fn(|i| {
            let (s, c) = (step * i as f64).sin_cos();
            C32::new(c as f32, -s as f32)
        })
    })
}

fn symbol_at(iq: &[C32], start: isize, symbol: usize) -> Option<&[C32]> {
    let at = usize::try_from(start + (symbol * BASEBAND_SYMBOL) as isize).ok()?;
    iq.get(at..at + BASEBAND_SYMBOL)
}

fn correlate(symbol: &[C32], reference: &[C32; BASEBAND_SYMBOL]) -> C32 {
    let mut re = 0.0f32;
    let mut im = 0.0f32;
    for (x, r) in symbol.iter().zip(reference) {
        re += x.re * r.re - x.im * r.im;
        im += x.re * r.im + x.im * r.re;
    }
    C32::new(re, im)
}

fn sync_power(iq: &[C32], start: isize, refs: &[[C32; BASEBAND_SYMBOL]; 8]) -> f32 {
    costas_symbols()
        .filter_map(|(s, tone)| {
            symbol_at(iq, start, s).map(|sym| correlate(sym, &refs[tone]).mag_sq())
        })
        .sum()
}

/// Signal and per-tone noise power measured on the synchronisation symbols.
fn costas_levels(tones: &[[C32; 8]]) -> Option<(f32, f32)> {
    let mut on = 0.0f32;
    let mut off = 0.0f32;
    let mut count = 0.0f32;
    for (s, tone) in costas_symbols() {
        let p = tones[s].map(C32::mag_sq);
        let sum: f32 = p.iter().sum();
        if sum > 0.0 {
            on += p[tone];
            off += sum - p[tone];
            count += 1.0;
        }
    }
    if count == 0.0 {
        return None;
    }
    let on = on / count;
    // The floor stands in for modulation sidelobes when there is no noise at all.
    let noise = (off / (7.0 * count)).max(on * 1e-3);
    (noise > 0.0 && noise.is_finite()).then_some(((on - noise).max(0.5 * noise), noise))
}

/// Bit log-likelihood ratios (positive favours `1`) from groups of `group` symbols whose phase is
/// continuous but unknown: `p(r | tones) ~ I0(2 A |sum r| / noise)`.
fn bit_llrs(tones: &[[C32; 8]], group: usize, amplitude_sq: f32, noise: f32) -> [f32; LDPC_N] {
    let mut llr = [0.0f32; LDPC_N];
    let gain = 2.0 * amplitude_sq.sqrt() / noise;
    let mut metrics = Vec::with_capacity(512);
    for half in 0..2usize {
        let first_symbol = 7 + half * 36;
        let mut k = 0;
        while k < 29 {
            let len = group.min(29 - k);
            let bits = 3 * len;
            metrics.clear();
            for word in 0..1usize << bits {
                let mut sum = C32::default();
                for i in 0..len {
                    let v = (word >> (3 * (len - 1 - i))) & 7;
                    let c = tones[first_symbol + k + i][usize::from(GRAY_MAP[v])];
                    sum = C32::new(sum.re + c.re, sum.im + c.im);
                }
                metrics.push(ln_bessel_i0(gain * sum.mag()));
            }
            let peak = metrics.iter().copied().fold(0.0f32, f32::max);
            let mut ones = [1e-9f32; 9];
            let mut zeros = [1e-9f32; 9];
            for (word, &m) in metrics.iter().enumerate() {
                let p = (m - peak).exp();
                for b in 0..bits {
                    if (word >> (bits - 1 - b)) & 1 != 0 {
                        ones[b] += p;
                    } else {
                        zeros[b] += p;
                    }
                }
            }
            for b in 0..bits {
                llr[(half * 29 + k) * 3 + b] = (ones[b] / zeros[b]).ln();
            }
            k += len;
        }
    }
    llr
}

/// `ln(I0(x))` for `x >= 0` (Abramowitz & Stegun 9.8.1 and 9.8.2).
fn ln_bessel_i0(x: f32) -> f32 {
    if x < 3.75 {
        let t = (x / 3.75).powi(2);
        let poly = 1.0
            + t * (3.515_623
                + t * (3.089_942_4
                    + t * (1.206_749_2 + t * (0.265_973_2 + t * (0.036_076_8 + t * 0.004_581_3)))));
        poly.ln()
    } else {
        let t = 3.75 / x;
        let poly = 0.398_942_3 + t * (0.013_285_92 + t * (0.002_253_19 - t * 0.001_575_65));
        x + (poly / x.sqrt()).ln()
    }
}

/// The 77-bit payload of a codeword whose CRC is right.
fn message_of(codeword: &[u8; LDPC_N]) -> Option<[u8; 10]> {
    let mut a91 = [0u8; LDPC_K_BYTES];
    for (i, &bit) in codeword[..LDPC_K].iter().enumerate() {
        if bit != 0 {
            a91[i >> 3] |= 0x80u8 >> (i & 7);
        }
    }
    verify_and_extract_a77(&a91)
}

/// Mean Hann-window noise power per spectrogram bin around a signal, during that signal.
///
/// A low quantile ignores other signals. Noise power is exponentially distributed, which gives
/// the ratio between quantile and mean.
fn noise_power(noise_map: &Spectrogram, demod: &Demodulated) -> f32 {
    let f_bin = ((demod.freq_hz / BIN_HZ).round() as usize).saturating_sub(MIN_BIN);
    let bins = f_bin.saturating_sub(64)..(f_bin + 15 + 64).min(BIN_SPAN);
    let first_blk = demod.start_sample.div_euclid(HOP as isize);
    let mut powers: Vec<f32> = (0..NUM_SYMBOLS as isize)
        .filter_map(|s| usize::try_from(first_blk + 4 * s).ok())
        .filter(|&blk| blk < noise_map.num_blocks)
        .flat_map(|blk| &noise_map.row(blk)[bins.clone()])
        .copied()
        // Padding with digital silence is not noise.
        .filter(|&p| p > 1e-9)
        .collect();
    if powers.is_empty() {
        return 0.0;
    }
    let rank = (powers.len() as f32 * NOISE_QUANTILE) as usize;
    let (_, &mut q, _) = powers.select_nth_unstable_by(rank, f32::total_cmp);
    -q / (1.0 - NOISE_QUANTILE).ln()
}

fn snr_2500_db(demod: &Demodulated, syms: &[u8; NUM_SYMBOLS], hann_noise: f32) -> f32 {
    // White noise of variance v gives v * sum(hann^2) = v * 3/8 * WIN_SAMPLES per Hann bin.
    let variance = hann_noise / (0.375 * WIN_SAMPLES as f32);
    let noise_2500 = variance * 2500.0 / (AUDIO_SR_HZ as f32 / 2.0);
    // The same noise adds variance / DECIMATION to every baseband sample.
    let tone_noise = variance / DECIMATION as f32 * BASEBAND_SYMBOL as f32;
    let mut sum = 0.0f32;
    let mut count = 0.0f32;
    for (row, &tone) in demod.tones.iter().zip(syms) {
        let p = row[usize::from(tone)].mag_sq();
        if p > 0.0 {
            sum += p - tone_noise;
            count += 1.0;
        }
    }
    // A sine of amplitude A is A/2 at baseband, so its tone power is (A/2 * symbol)^2.
    let signal = 2.0 * (sum / count.max(1.0)) / (BASEBAND_SYMBOL as f32).powi(2);
    let db = 10.0 * (signal.max(1e-12) / noise_2500.max(1e-12)).log10();
    db.clamp(-24.0, 30.0).round()
}

fn reencode_ft8_symbols(plain: &[u8; LDPC_N]) -> [u8; NUM_SYMBOLS] {
    let mut tx_syms = [0u8; NUM_SYMBOLS];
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

/// Frequency pulse of the 8-GFSK modulation (BT = 2), three symbols long, in tone steps.
fn gfsk_pulse() -> Vec<f64> {
    // Gaussian-smoothed rectangle, integrated numerically to avoid an `erf` dependency.
    let sigma = 2.0f64.ln().sqrt() / (TAU * 2.0);
    let len = 3 * WIN_SAMPLES;
    let step = 1.0 / WIN_SAMPLES as f64;
    let time = |i: usize| (i as f64 + 0.5) * step - 1.5;
    let density = |t: f64| (-0.5 * (t / sigma).powi(2)).exp() / (sigma * TAU.sqrt());
    let mut cdf = Vec::with_capacity(len);
    let mut acc = 0.0;
    for i in 0..len {
        acc += density(time(i)) * step;
        cdf.push(acc);
    }
    let at = |i: isize| -> f64 {
        if i < 0 {
            0.0
        } else {
            cdf.get(i as usize).copied().unwrap_or(1.0)
        }
    };
    let half = (WIN_SAMPLES / 2) as isize;
    (0..len as isize)
        .map(|i| at(i + half) - at(i - half))
        .collect()
}

/// Removes a decoded signal from `audio`, following its slow amplitude and phase changes.
fn subtract_decoded_signal(
    audio: &mut [f32],
    pulse: &[f64],
    demod: &Demodulated,
    syms: &[u8; NUM_SYMBOLS],
) {
    /// Half width of each of the two moving averages applied to the signal's envelope.
    const SMOOTH: usize = 1200;
    let len = NUM_SYMBOLS * WIN_SAMPLES;
    let mut tone_track = vec![0.0f64; len];
    for (s, &tone) in syms.iter().enumerate() {
        for (i, &p) in pulse.iter().enumerate() {
            if let Some(slot) = (s * WIN_SAMPLES + i)
                .checked_sub(WIN_SAMPLES)
                .and_then(|n| tone_track.get_mut(n))
            {
                *slot += f64::from(tone) * p;
            }
        }
    }
    let mut phase = 0.0f64;
    let reference: Vec<(f64, f64)> = tone_track
        .iter()
        .map(|&t| {
            let v = phase.sin_cos();
            phase = (phase + TAU * (demod.freq_hz + t * TONE_HZ) / f64::from(AUDIO_SR_HZ)) % TAU;
            v
        })
        .collect();

    let index = |i: usize| {
        usize::try_from(demod.start_sample + i as isize)
            .ok()
            .filter(|&n| n < audio.len())
    };
    let first = (0..len).find(|&i| index(i).is_some());
    let last = (0..len).rfind(|&i| index(i).is_some());
    let (Some(first), Some(last)) = (first, last) else {
        return;
    };
    let base = (demod.start_sample + first as isize) as usize;
    let reference = &reference[first..=last];
    let segment = &mut audio[base..base + reference.len()];
    let mix = |part: fn(&(f64, f64)) -> f64| -> Vec<f64> {
        let mixed: Vec<f64> = segment
            .iter()
            .zip(reference)
            .map(|(&x, r)| 2.0 * f64::from(x) * part(r))
            .collect();
        moving_average(&moving_average(&mixed, SMOOTH), SMOOTH)
    };
    let sine = mix(|r| r.0);
    let cosine = mix(|r| r.1);
    for (i, x) in segment.iter_mut().enumerate() {
        *x -= (sine[i] * reference[i].0 + cosine[i] * reference[i].1) as f32;
    }
}

/// Centred moving average of `2 * half + 1` samples, shortened at the ends.
fn moving_average(x: &[f64], half: usize) -> Vec<f64> {
    let mut prefix = Vec::with_capacity(x.len() + 1);
    let mut acc = 0.0;
    prefix.push(acc);
    for v in x {
        acc += v;
        prefix.push(acc);
    }
    (0..x.len())
        .map(|i| {
            let lo = i.saturating_sub(half);
            let hi = (i + half + 1).min(x.len());
            (prefix[hi] - prefix[lo]) / (hi - lo) as f64
        })
        .collect()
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
