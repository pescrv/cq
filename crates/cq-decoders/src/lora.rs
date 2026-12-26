//! Clean-room `LoRa` CSS (Chirp Spread Spectrum) streaming decoder.
//!
//! Verified against deterministic synthetic RF fixtures (`DecoderStatus::Experimental`):
//! - Configurable spreading factor (`SF7..=SF12`), bandwidth (`125`/`250`/`500` kHz), and
//!   sync word (default private `0x12`, public `LoRaWAN` `0x34`, or auto-accept).
//! - FFT-accelerated (`crate::fft::FftPlan`) reference upchirp/downchirp dechirping.
//! - Preamble detection, sync-word verification, and 2.25-symbol SFD downchirp lock with
//!   joint integer CFO + sample-timing recovery.
//! - Gray encoding/decoding, diagonal interleaving/de-interleaving, Hamming(4/5..4/8) FEC,
//!   deterministic whitening, 5-bit explicit header checksum, and CRC-16-CCITT verification.
//!
//! Note: Uses standard unreflected CRC-16-CCITT (`0x1021`, init `0x0000`) appended as 2 bytes
//! and a clean-room deterministic LFSR whitening stream; real `SX127x`/`LoRaWAN` OTA capture parity
//! (including `SX127x` last-2-byte CRC XOR convention and fractional CFO/drift tracking) is pending.

use std::f64::consts::PI;

use crate::fft::{FftPlan, C32};
use crate::{DecodedEvent, DecoderSpec, StreamingDecoder};

/// `LoRa` CSS modulation configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoraConfig {
    pub spreading_factor: u8,
    pub bandwidth_hz: u32,
    /// Expected 8-bit sync word (`0x12` private, `0x34` `LoRaWAN`). `None` accepts any valid header.
    pub sync_word: Option<u8>,
    /// Minimum consecutive matching preamble upchirps required before SFD search.
    pub min_preamble_symbols: usize,
    /// Minimum dechirp peak-to-mean-noise SNR (dB) required for preamble detection.
    pub min_snr_db: u8,
    /// Force Low Data Rate Optimization (defaults to auto for symbol duration >= 16 ms).
    pub low_data_rate_opt: Option<bool>,
}

impl Default for LoraConfig {
    fn default() -> Self {
        Self {
            spreading_factor: 7,
            bandwidth_hz: 125_000,
            sync_word: Some(0x12),
            min_preamble_symbols: 4,
            min_snr_db: 8,
            low_data_rate_opt: None,
        }
    }
}

impl LoraConfig {
    /// Number of chips/bins per symbol (`2^SF`).
    pub const fn symbol_bins(self) -> usize {
        let sf = if self.spreading_factor > 12 {
            12
        } else {
            self.spreading_factor
        };
        1usize << sf
    }

    /// Returns whether Low Data Rate Optimization (`ppm = sf - 2`) is active for payload symbols.
    pub fn ldro_enabled(self) -> bool {
        if let Some(force) = self.low_data_rate_opt {
            return force;
        }
        let sym_ms = (1000.0 * self.symbol_bins() as f64) / f64::from(self.bandwidth_hz.max(1));
        sym_ms >= 16.0
    }
}

/// Decoded `LoRa` CSS PHY packet.
#[derive(Debug, Clone, PartialEq)]
pub struct LoraPacket {
    pub sf: u8,
    pub bandwidth_hz: u32,
    pub sync_word: u8,
    /// Coding rate code `1..=4` corresponding to `4/5..=4/8`.
    pub cr: u8,
    pub has_crc: bool,
    pub crc_valid: Option<bool>,
    pub payload: Vec<u8>,
    pub cfo_bins: i32,
    pub snr_db: f32,
    pub corrected_errors: u32,
}

impl LoraPacket {
    pub const fn coding_rate_str(&self) -> &'static str {
        match self.cr {
            1 => "4/5",
            2 => "4/6",
            3 => "4/7",
            _ => "4/8",
        }
    }
}

// ---------------------------------------------------------------------------
// Reference chirps & FFT dechirping
// ---------------------------------------------------------------------------

/// Generates one baseband complex `LoRa` reference chirp (`(I, Q)`) at `fs == BW`.
///
/// Set `up = true` for an upchirp (`-BW/2 -> +BW/2`) or `false` for a downchirp.
pub fn generate_chirp(sf: u8, up: bool) -> Vec<(f32, f32)> {
    let n = 1usize << u32::from(sf.clamp(7, 12));
    let nf = n as f64;
    let sign = if up { 1.0 } else { -1.0 };
    let mut out = Vec::with_capacity(n);
    for k in 0..n {
        let kf = k as f64;
        // Phase = sign * π * (k^2 / N - k)
        let phase = sign * PI * (kf * kf / nf - kf);
        let (s, c) = phase.sin_cos();
        out.push((c as f32, s as f32));
    }
    out
}

/// Dechirps `iq_symbol` against a reference downchirp (or upchirp when `dechirp_with_up = true`)
/// using [`FftPlan`] and returns `(peak_bin, normalized_mag, snr_db)`.
fn dechirp_fft(
    iq_symbol: &[(f32, f32)],
    ref_conj_chirp: &[(f32, f32)],
    fft: &mut FftPlan,
    buf: &mut [C32],
) -> (usize, f32, f32) {
    let n = fft.len();
    for i in 0..n {
        if i < iq_symbol.len() && i < ref_conj_chirp.len() {
            let (si, sq) = iq_symbol[i];
            let (ri, rq) = ref_conj_chirp[i];
            buf[i] = C32::new(si * ri - sq * rq, si * rq + sq * ri);
        } else {
            buf[i] = C32::default();
        }
    }
    fft.fft_in_place(buf);

    let mut best_bin = 0usize;
    let mut best_pow = 0.0f32;
    let mut total_pow = 0.0f32;
    for (k, &v) in buf.iter().enumerate() {
        let p = v.mag_sq();
        total_pow += p;
        if p > best_pow {
            best_pow = p;
            best_bin = k;
        }
    }
    if !total_pow.is_finite() || !best_pow.is_finite() || best_pow <= 1e-12 {
        return (0, 0.0, 0.0);
    }
    let noise_pow = ((total_pow - best_pow).max(1e-12)) / ((n.saturating_sub(1)).max(1) as f32);
    let snr_db = 10.0 * (best_pow / noise_pow).log10();
    let mag = best_pow.sqrt() / n as f32;
    (best_bin, mag, snr_db.clamp(0.0, 60.0))
}

/// Estimates the dominant dechirped `LoRa` symbol bin by multiplying against a downchirp
/// and searching the peak FFT bin magnitude.
pub fn dechirp_peak_bin(iq_symbol: &[(f32, f32)], sf: u8) -> (usize, f32) {
    let sf = sf.clamp(7, 12);
    let n = 1usize << u32::from(sf);
    let down = generate_chirp(sf, false);
    let mut fft = FftPlan::new(n);
    let mut buf = vec![C32::default(); n];
    let (bin, mag, _) = dechirp_fft(iq_symbol, &down, &mut fft, &mut buf);
    (bin, mag)
}

// ---------------------------------------------------------------------------
// Gray coding, diagonal interleaving, Hamming FEC, whitening, CRC
// ---------------------------------------------------------------------------

/// Gray-encodes a symbol bin (`b ^ (b >> 1)`). On RX this demaps a symbol to its interleaved word.
#[inline]
pub const fn gray_encode(x: u16) -> u16 {
    x ^ (x >> 1)
}

/// Inverse Gray transform (`b -> symbol` on TX).
#[inline]
pub const fn gray_decode(mut g: u16) -> u16 {
    let mut mask = g >> 1;
    while mask != 0 {
        g ^= mask;
        mask >>= 1;
    }
    g
}

/// Diagonal interleaving of `ppm` codewords (each `rdd` bits wide) into `rdd` symbols (`ppm` bits).
pub fn diagonal_interleave(codewords: &[u8], ppm: usize, rdd: usize) -> Vec<u16> {
    if ppm == 0 || rdd == 0 || ppm > 16 || codewords.len() < ppm {
        return Vec::new();
    }
    let mut symbols = vec![0u16; rdd];
    for (r, sym) in symbols.iter_mut().enumerate() {
        if r >= 8 {
            break;
        }
        let mut s = 0u16;
        for c in 0..ppm {
            let cw = codewords[(c + r) % ppm];
            let bit = (cw >> r) & 1;
            s |= u16::from(bit) << (ppm - 1 - c);
        }
        *sym = s;
    }
    symbols
}

/// Inverse diagonal interleaving of `rdd` symbols (each `ppm` bits wide) into `ppm` codewords.
pub fn diagonal_deinterleave(symbols: &[u16], ppm: usize, rdd: usize) -> Vec<u8> {
    if ppm == 0 || rdd == 0 || ppm > 16 {
        return Vec::new();
    }
    let mut codewords = vec![0u8; ppm];
    for (r, &sym) in symbols.iter().take(rdd.min(8)).enumerate() {
        for c in 0..ppm {
            let bit = ((sym >> (ppm - 1 - c)) & 1) as u8;
            codewords[(c + r) % ppm] |= bit << r;
        }
    }
    codewords
}

/// Encodes a 4-bit nibble using extended Hamming(4/`rdd`) for `cr ∈ 1..=4` (`rdd = cr + 4`).
pub const fn hamming_encode(nibble: u8, cr: u8) -> u8 {
    let d0 = nibble & 1;
    let d1 = (nibble >> 1) & 1;
    let d2 = (nibble >> 2) & 1;
    let d3 = (nibble >> 3) & 1;
    let p0 = d0 ^ d1 ^ d3;
    let p1 = d0 ^ d2 ^ d3;
    let p2 = d1 ^ d2 ^ d3;
    let p3 = d0 ^ d1 ^ d2;
    let base = d0 | (d1 << 1) | (d2 << 2) | (d3 << 3);
    match cr {
        1 => base | ((d0 ^ d1 ^ d2 ^ d3) << 4),
        2 => base | (p0 << 4) | (p1 << 5),
        3 => base | (p0 << 4) | (p1 << 5) | (p2 << 6),
        _ => base | (p0 << 4) | (p1 << 5) | (p2 << 6) | (p3 << 7),
    }
}

/// Decodes a `rdd`-bit Hamming codeword for `cr ∈ 1..=4`.
/// Returns `(nibble, corrected_errors)` or `None` if an uncorrectable parity error is detected.
pub fn hamming_decode(word: u8, cr: u8) -> Option<(u8, u32)> {
    let rdd = u32::from(cr.clamp(1, 4) + 4);
    let mask = if rdd >= 8 { 0xFFu8 } else { (1u8 << rdd) - 1 };
    let rx = word & mask;
    let d = rx & 0x0F;

    match cr {
        1 => {
            // CR 4/5: single even parity bit (error detection).
            if (rx.count_ones() & 1) == 0 {
                Some((d, 0))
            } else {
                None
            }
        }
        2 => {
            // CR 4/6: 2 parity bits (detects single-bit error).
            if rx == hamming_encode(d, 2) {
                Some((d, 0))
            } else {
                None
            }
        }
        _ => {
            // CR 4/7 (d_min=3) and CR 4/8 (d_min=4): correct 1 bit, reject >=2 bit errors.
            let mut best: Option<(u8, u32)> = None;
            let mut ties = 0u32;
            for cand in 0u8..16 {
                let cw = hamming_encode(cand, cr);
                let dist = (rx ^ cw).count_ones();
                if dist <= 1 {
                    match best {
                        None => {
                            best = Some((cand, dist));
                            ties = 1;
                        }
                        Some((_, bd)) if dist < bd => {
                            best = Some((cand, dist));
                            ties = 1;
                        }
                        Some((_, bd)) if dist == bd => {
                            ties += 1;
                        }
                        _ => {}
                    }
                }
            }
            if ties == 1 {
                best
            } else {
                None
            }
        }
    }
}

/// Computes the 5-bit explicit `LoRa` header checksum over the first 3 nibbles (`12` bits).
pub const fn header_checksum5(payload_len: u8, cr_has_crc: u8) -> u8 {
    let h = [
        (payload_len >> 7) & 1,
        (payload_len >> 6) & 1,
        (payload_len >> 5) & 1,
        (payload_len >> 4) & 1,
        (payload_len >> 3) & 1,
        (payload_len >> 2) & 1,
        (payload_len >> 1) & 1,
        payload_len & 1,
        (cr_has_crc >> 3) & 1,
        (cr_has_crc >> 2) & 1,
        (cr_has_crc >> 1) & 1,
        cr_has_crc & 1,
    ];
    let c4 = h[0] ^ h[1] ^ h[2] ^ h[3];
    let c3 = h[0] ^ h[4] ^ h[5] ^ h[6] ^ h[7];
    let c2 = h[1] ^ h[4] ^ h[5] ^ h[8] ^ h[9];
    let c1 = h[2] ^ h[4] ^ h[6] ^ h[8] ^ h[10];
    let c0 = h[3] ^ h[5] ^ h[6] ^ h[7] ^ h[9] ^ h[10] ^ h[11];
    (c4 << 4) | (c3 << 3) | (c2 << 2) | (c1 << 1) | c0
}

/// Unreflected CRC-16-CCITT (polynomial `0x1021`, initial value `0x0000`).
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
    crc
}

/// Deterministic LFSR whitening sequence (`x^8 + x^6 + x^5 + x^4 + 1`, seed `0xFF`).
pub fn whiten_in_place(data: &mut [u8]) {
    let mut lfsr = 0xFFu8;
    for b in data.iter_mut() {
        *b ^= lfsr;
        let bit = ((lfsr >> 7) ^ (lfsr >> 5) ^ (lfsr >> 4) ^ (lfsr >> 3)) & 1;
        lfsr = (lfsr << 1) | bit;
    }
}

/// Encodes a `LoRa` payload into interleaved complex baseband IQ `[I0, Q0, ...]` at `fs == BW`.
pub fn encode_lora_iq(
    payload: &[u8],
    config: LoraConfig,
    cr: u8,
    has_crc: bool,
    preamble_symbols: usize,
) -> Vec<f32> {
    let sf = config.spreading_factor.clamp(7, 12);
    let cr = cr.clamp(1, 4);
    let n = 1usize << u32::from(sf);
    let sw = config.sync_word.unwrap_or(0x12);
    let ldro = config.ldro_enabled();
    let up = generate_chirp(sf, true);
    let down = generate_chirp(sf, false);

    let mut symbols: Vec<usize> = Vec::new();
    // Preamble: N unmodulated upchirps.
    symbols.extend(std::iter::repeat_n(0usize, preamble_symbols));
    // Sync word: 2 upchirps encoding high/low nibble * 8.
    symbols.push((usize::from(sw >> 4) * 8) % n);
    symbols.push((usize::from(sw & 0x0F) * 8) % n);

    // Build payload + optional CRC-16 bytes, then whiten.
    let mut body = payload.to_vec();
    if has_crc {
        let crc = crc16_ccitt(payload);
        body.extend_from_slice(&crc.to_be_bytes());
    }
    whiten_in_place(&mut body);

    let mut pay_nibbles = Vec::with_capacity(body.len() * 2);
    for &b in &body {
        pay_nibbles.push((b >> 4) & 0x0F);
        pay_nibbles.push(b & 0x0F);
    }

    // Explicit header (5 nibbles, CR=4/8, reduced rate ppm = sf - 2).
    let pl = payload.len().min(255) as u8;
    let cr_crc = ((cr & 0x07) << 1) | u8::from(has_crc);
    let hdr_crc = header_checksum5(pl, cr_crc);
    let hdr_nibbles = [
        (pl >> 4) & 0x0F,
        pl & 0x0F,
        cr_crc,
        (hdr_crc >> 4) & 0x0F,
        hdr_crc & 0x0F,
    ];

    let ppm_hdr = usize::from(sf - 2);
    let mut first_block_cws = Vec::with_capacity(ppm_hdr);
    for &nib in &hdr_nibbles {
        first_block_cws.push(hamming_encode(nib, 4));
    }
    let mut nib_cursor = 0usize;
    while first_block_cws.len() < ppm_hdr {
        let nib = pay_nibbles.get(nib_cursor).copied().unwrap_or(0);
        nib_cursor += 1;
        first_block_cws.push(hamming_encode(nib, 4));
    }
    for s in diagonal_interleave(&first_block_cws, ppm_hdr, 8) {
        symbols.push((usize::from(gray_decode(s)) << 2) % n);
    }

    // Remaining payload blocks.
    let ppm_pay = if ldro {
        usize::from(sf - 2)
    } else {
        usize::from(sf)
    };
    let rdd_pay = usize::from(cr + 4);
    let shift = if ldro { 2 } else { 0 };
    while nib_cursor < pay_nibbles.len() {
        let mut cws = vec![0u8; ppm_pay];
        for slot in &mut cws {
            let nib = pay_nibbles.get(nib_cursor).copied().unwrap_or(0);
            nib_cursor += 1;
            *slot = hamming_encode(nib, cr);
        }
        for s in diagonal_interleave(&cws, ppm_pay, rdd_pay) {
            symbols.push((usize::from(gray_decode(s)) << shift) % n);
        }
    }

    // Synthesize IQ samples: preamble + sync word, then 2.25 downchirp SFD, then data symbols.
    let data_start = preamble_symbols + 2;
    let sfd_len = 2 * n + n / 4;
    let mut iq = Vec::with_capacity((symbols.len() * n + sfd_len) * 2);

    for &sym in &symbols[..data_start] {
        for i in 0..n {
            let (re, im) = up[(i + sym) % n];
            iq.push(re);
            iq.push(im);
        }
    }
    for i in 0..sfd_len {
        let (re, im) = down[i % n];
        iq.push(re);
        iq.push(im);
    }
    for &sym in &symbols[data_start..] {
        for i in 0..n {
            let (re, im) = up[(i + sym) % n];
            iq.push(re);
            iq.push(im);
        }
    }
    iq
}

// ---------------------------------------------------------------------------
// Streaming decoder
// ---------------------------------------------------------------------------

#[inline]
fn signed_mod(val: i32, n: i32) -> i32 {
    let r = val.rem_euclid(n);
    if r >= n / 2 {
        r - n
    } else {
        r
    }
}

/// Clean-room `LoRa` CSS streaming decoder with preamble/SFD sync, Gray/deinterleave,
/// Hamming(4/5..4/8) FEC, whitening, header checksum, and CRC-16 verification.
pub struct LoraDecoder {
    spec: DecoderSpec,
    config: LoraConfig,
    up_chirp: Vec<(f32, f32)>,
    down_chirp: Vec<(f32, f32)>,
    fft: FftPlan,
    fft_buf: Vec<C32>,
    iq_buf: Vec<(f32, f32)>,
    cursor: usize,
    resample_phase: f64,
    packet_count: u64,
    elapsed_sec: f64,
}

enum DecodeMiss {
    NoMatch,
    NeedMore,
}

impl LoraDecoder {
    pub fn new(spec: DecoderSpec) -> Self {
        Self::with_config(spec, LoraConfig::default())
    }

    pub fn with_config(spec: DecoderSpec, config: LoraConfig) -> Self {
        let sf = config.spreading_factor.clamp(7, 12);
        let cfg = LoraConfig {
            spreading_factor: sf,
            ..config
        };
        let n = cfg.symbol_bins();
        Self {
            spec,
            config: cfg,
            up_chirp: generate_chirp(sf, true),
            down_chirp: generate_chirp(sf, false),
            fft: FftPlan::new(n),
            fft_buf: vec![C32::default(); n],
            iq_buf: Vec::new(),
            cursor: 0,
            resample_phase: 0.0,
            packet_count: 0,
            elapsed_sec: 0.0,
        }
    }

    pub fn config(&self) -> LoraConfig {
        self.config
    }

    pub fn total_packets(&self) -> u64 {
        self.packet_count
    }

    fn dechirp_up_at(&mut self, offset: usize) -> (usize, f32, f32) {
        let n = self.config.symbol_bins();
        dechirp_fft(
            &self.iq_buf[offset..offset + n],
            &self.down_chirp,
            &mut self.fft,
            &mut self.fft_buf,
        )
    }

    fn dechirp_down_at(&mut self, offset: usize) -> (usize, f32, f32) {
        let n = self.config.symbol_bins();
        dechirp_fft(
            &self.iq_buf[offset..offset + n],
            &self.up_chirp,
            &mut self.fft,
            &mut self.fft_buf,
        )
    }

    fn demap_symbol(&mut self, offset: usize, cfo_bins: i32, reduce_shift: u32) -> (u16, f32) {
        let n = self.config.symbol_bins() as i32;
        let (bin, _, snr) = self.dechirp_up_at(offset);
        let mut raw = (bin as i32 - cfo_bins).rem_euclid(n);
        if reduce_shift > 0 {
            let step = 1i32 << reduce_shift;
            raw = ((raw + step / 2) / step) * step;
            raw = raw.rem_euclid(n);
            raw >>= reduce_shift;
        }
        (gray_encode(raw as u16), snr)
    }

    fn detect_preamble_and_sfd(
        &mut self,
        start_idx: usize,
    ) -> Result<(usize, i32, u8, f32), DecodeMiss> {
        let n = self.config.symbol_bins();
        let ni = n as i32;
        let min_snr = f32::from(self.config.min_snr_db);

        // 1. Detect preamble streak starting at `start_idx`.
        let mut pos = start_idx;
        let (p_bin0, _, p_snr0) = self.dechirp_up_at(pos);
        if p_snr0 < min_snr {
            return Err(DecodeMiss::NoMatch);
        }
        let mut streak = 1usize;
        let mut ref_bin = p_bin0;
        let mut snr_sum = p_snr0;
        pos += n;

        while pos + n <= self.iq_buf.len() {
            let (b, _, s) = self.dechirp_up_at(pos);
            let diff = signed_mod(b as i32 - ref_bin as i32, ni).abs();
            if s >= min_snr && diff <= 1 {
                streak += 1;
                ref_bin = b;
                snr_sum += s;
                pos += n;
            } else {
                break;
            }
        }

        if streak < self.config.min_preamble_symbols {
            return Err(DecodeMiss::NoMatch);
        }

        // 2. Skip the 2 sync-word upchirps and find the SFD downchirps.
        let max_sfd_search = (pos + 5 * n).min(self.iq_buf.len().saturating_sub(n));
        let mut sfd_pos = pos + 2 * n;
        let mut found_sfd = false;
        let mut down_bin = 0usize;
        let mut scan = pos;
        while scan <= max_sfd_search {
            let (db, _, ds) = self.dechirp_down_at(scan);
            let (_, _, us) = self.dechirp_up_at(scan);
            if ds >= min_snr && ds > us + 2.0 {
                sfd_pos = scan;
                down_bin = db;
                found_sfd = true;
                break;
            }
            scan += n;
        }
        if !found_sfd {
            return if pos + 6 * n > self.iq_buf.len() {
                Err(DecodeMiss::NeedMore)
            } else {
                Err(DecodeMiss::NoMatch)
            };
        }

        // 3. Joint integer CFO + sample timing recovery using preamble upchirp & SFD downchirp.
        let up_s = signed_mod(ref_bin as i32, ni);
        let dn_s = signed_mod(down_bin as i32, ni);
        let cfo_bins = (up_s + dn_s) / 2;
        let tau_samples = (dn_s - up_s) / 2;

        // Refine exact SFD start and step back if we landed on the second downchirp.
        let mut sfd_start = (sfd_pos as isize + tau_samples as isize).max(0) as usize;
        if sfd_start >= n && sfd_start + n <= self.iq_buf.len() {
            let (_, _, prev_down_snr) = self.dechirp_down_at(sfd_start - n);
            let (_, _, prev_up_snr) = self.dechirp_up_at(sfd_start - n);
            if prev_down_snr >= min_snr && prev_down_snr > prev_up_snr + 2.0 {
                sfd_start -= n;
            }
        }
        if sfd_start < 2 * n {
            return Err(DecodeMiss::NoMatch);
        }
        if sfd_start > self.iq_buf.len() {
            return Err(DecodeMiss::NeedMore);
        }

        // Verify sync word right before SFD.
        let (sw0_bin, _, sw0_snr) = self.dechirp_up_at(sfd_start - 2 * n);
        let (sw1_bin, _, sw1_snr) = self.dechirp_up_at(sfd_start - n);
        if sw0_snr < min_snr * 0.5 || sw1_snr < min_snr * 0.5 {
            return Err(DecodeMiss::NoMatch);
        }
        let sw_hi = (((sw0_bin as i32 - cfo_bins).rem_euclid(ni) + 4) / 8) & 0x0F;
        let sw_lo = (((sw1_bin as i32 - cfo_bins).rem_euclid(ni) + 4) / 8) & 0x0F;
        let sync_word = ((sw_hi << 4) | sw_lo) as u8;
        if let Some(expected_sw) = self.config.sync_word {
            if sync_word != expected_sw {
                return Err(DecodeMiss::NoMatch);
            }
        }

        Ok((sfd_start, cfo_bins, sync_word, snr_sum / streak as f32))
    }

    fn try_decode_from(&mut self, start_idx: usize) -> Result<(LoraPacket, usize), DecodeMiss> {
        let sf = self.config.spreading_factor;
        let n = self.config.symbol_bins();
        let (sfd_start, cfo_bins, sync_word, avg_snr) = self.detect_preamble_and_sfd(start_idx)?;

        // 4. Decode 8 explicit header symbols (reduced rate, CR=4/8) after 2.25-symbol SFD.
        let hdr_start = sfd_start
            .checked_add(2 * n)
            .and_then(|v| v.checked_add(n / 4))
            .ok_or(DecodeMiss::NeedMore)?;
        if hdr_start.saturating_add(8 * n) > self.iq_buf.len() {
            return Err(DecodeMiss::NeedMore);
        }

        let mut hdr_syms = Vec::with_capacity(8);
        for i in 0..8 {
            let (sym, _) = self.demap_symbol(hdr_start + i * n, cfo_bins, 2);
            hdr_syms.push(sym);
        }

        let ppm_hdr = usize::from(sf - 2);
        let hdr_cws = diagonal_deinterleave(&hdr_syms, ppm_hdr, 8);
        let mut hdr_nibbles = Vec::with_capacity(ppm_hdr);
        let mut corrected_errors = 0u32;
        for &cw in &hdr_cws {
            let (nib, errs) = hamming_decode(cw, 4).ok_or(DecodeMiss::NoMatch)?;
            hdr_nibbles.push(nib);
            corrected_errors += errs;
        }

        let payload_len = ((hdr_nibbles[0] << 4) | hdr_nibbles[1]) as usize;
        let cr_crc = hdr_nibbles[2];
        let cr = (cr_crc >> 1) & 0x07;
        let has_crc = (cr_crc & 1) != 0;
        let rx_hdr_crc = ((hdr_nibbles[3] << 4) | hdr_nibbles[4]) & 0x1F;
        if !(1..=4).contains(&cr) || header_checksum5(payload_len as u8, cr_crc) != rx_hdr_crc {
            return Err(DecodeMiss::NoMatch);
        }

        // 5. Collect payload nibbles (starting with any leftover nibbles from header block).
        let total_bytes = payload_len + if has_crc { 2 } else { 0 };
        let total_nibbles = total_bytes * 2;
        let mut pay_nibbles = Vec::with_capacity(total_nibbles + 16);
        for &nib in &hdr_nibbles[5..] {
            pay_nibbles.push(nib);
        }

        let ldro = self.config.ldro_enabled();
        let ppm_pay = if ldro {
            usize::from(sf - 2)
        } else {
            usize::from(sf)
        };
        let rdd_pay = usize::from(cr + 4);
        let shift = if ldro { 2 } else { 0 };

        let mut sym_pos = hdr_start + 8 * n;
        while pay_nibbles.len() < total_nibbles {
            if sym_pos + rdd_pay * n > self.iq_buf.len() {
                return Err(DecodeMiss::NeedMore);
            }
            let mut block_syms = Vec::with_capacity(rdd_pay);
            for i in 0..rdd_pay {
                let (sym, _) = self.demap_symbol(sym_pos + i * n, cfo_bins, shift);
                block_syms.push(sym);
            }
            sym_pos += rdd_pay * n;
            let cws = diagonal_deinterleave(&block_syms, ppm_pay, rdd_pay);
            for &cw in &cws {
                let (nib, errs) = hamming_decode(cw, cr).ok_or(DecodeMiss::NoMatch)?;
                pay_nibbles.push(nib);
                corrected_errors += errs;
            }
        }

        // 6. Reassemble bytes, dewhiten, and verify CRC-16 if enabled.
        let mut body = Vec::with_capacity(total_bytes);
        for i in 0..total_bytes {
            body.push((pay_nibbles[i * 2] << 4) | pay_nibbles[i * 2 + 1]);
        }
        whiten_in_place(&mut body);

        let payload = body[..payload_len].to_vec();
        let crc_valid = if has_crc {
            let rx_crc = u16::from_be_bytes([body[payload_len], body[payload_len + 1]]);
            if rx_crc != crc16_ccitt(&payload) {
                return Err(DecodeMiss::NoMatch);
            }
            Some(true)
        } else {
            None
        };

        Ok((
            LoraPacket {
                sf,
                bandwidth_hz: self.config.bandwidth_hz,
                sync_word,
                cr,
                has_crc,
                crc_valid,
                payload,
                cfo_bins,
                snr_db: avg_snr,
                corrected_errors,
            },
            sym_pos,
        ))
    }

    /// Processes interleaved complex IQ samples `[I0, Q0, ...]` and returns decoded packets.
    pub fn process_iq(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<LoraPacket> {
        let count = samples.len() / 2;
        let bw = self.config.bandwidth_hz;
        if count == 0 || bw == 0 || sample_rate_hz < bw {
            return Vec::new();
        }
        if sample_rate_hz == bw {
            self.iq_buf.reserve(count);
            for pair in samples.chunks_exact(2) {
                self.iq_buf.push((pair[0], pair[1]));
            }
        } else {
            let step = f64::from(sample_rate_hz) / f64::from(bw);
            while self.resample_phase < count.saturating_sub(1) as f64 {
                let i0 = self.resample_phase as usize;
                let frac = (self.resample_phase - i0 as f64) as f32;
                let re = samples[i0 * 2] + frac * (samples[(i0 + 1) * 2] - samples[i0 * 2]);
                let im =
                    samples[i0 * 2 + 1] + frac * (samples[(i0 + 1) * 2 + 1] - samples[i0 * 2 + 1]);
                self.iq_buf.push((re, im));
                self.resample_phase += step;
            }
            self.resample_phase -= count as f64;
            if !self.resample_phase.is_finite() || self.resample_phase < 0.0 {
                self.resample_phase = 0.0;
            }
        }

        let n = self.config.symbol_bins();
        let min_frame = self
            .config
            .min_preamble_symbols
            .saturating_add(12)
            .saturating_mul(n);
        let mut out = Vec::new();

        // Advance cursor searching for preambles. Use quarter-symbol stride on miss so
        // arbitrary non-aligned packet arrivals still lock cleanly!
        let step = (n / 4).max(1);
        while self.cursor.saturating_add(min_frame) <= self.iq_buf.len() {
            match self.try_decode_from(self.cursor) {
                Ok((pkt, end_pos)) => {
                    self.packet_count += 1;
                    out.push(pkt);
                    self.cursor = end_pos;
                }
                Err(DecodeMiss::NeedMore) => break,
                Err(DecodeMiss::NoMatch) => {
                    self.cursor += step;
                }
            }
        }

        // Compact already-consumed buffer to bound memory usage.
        if self.cursor > 32 * n {
            self.iq_buf.drain(..self.cursor);
            self.cursor = 0;
        }
        out
    }
}

impl StreamingDecoder for LoraDecoder {
    fn spec(&self) -> &DecoderSpec {
        &self.spec
    }

    fn push_audio_or_iq(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<DecodedEvent> {
        let ts = self.elapsed_sec;
        let count = samples.len() / 2;
        if sample_rate_hz > 0 {
            self.elapsed_sec += count as f64 / f64::from(sample_rate_hz);
        }
        self.process_iq(samples, sample_rate_hz)
            .into_iter()
            .map(|p| {
                let payload_hex = p.payload.iter().fold(
                    String::with_capacity(p.payload.len() * 2),
                    |mut s, b| {
                        use std::fmt::Write;
                        let _ = write!(s, "{b:02X}");
                        s
                    },
                );
                let payload_ascii = p
                    .payload
                    .iter()
                    .all(|&b| b.is_ascii_graphic() || b == b' ')
                    .then(|| String::from_utf8_lossy(&p.payload).into_owned());
                DecodedEvent {
                    decoder_id: self.spec.id.to_string(),
                    timestamp_utc: format!("{ts:.3}s"),
                    freq_hz: self.spec.default_freq_r1_hz,
                    snr_db_x10: Some((p.snr_db * 10.0).round() as i32),
                    payload: serde_json::json!({
                        "sf": p.sf,
                        "bandwidth_hz": p.bandwidth_hz,
                        "sync_word": format!("0x{:02X}", p.sync_word),
                        "coding_rate": p.coding_rate_str(),
                        "has_crc": p.has_crc,
                        "crc_valid": p.crc_valid,
                        "payload_len": p.payload.len(),
                        "payload_hex": payload_hex,
                        "payload_ascii": payload_ascii,
                        "cfo_bins": p.cfo_bins,
                        "corrected_errors": p.corrected_errors,
                    }),
                }
            })
            .collect()
    }

    fn reset(&mut self) {
        self.iq_buf.clear();
        self.cursor = 0;
        self.resample_phase = 0.0;
        self.packet_count = 0;
        self.elapsed_sec = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gray_and_diagonal_interleave_round_trip() {
        for x in 0u16..4096 {
            assert_eq!(gray_encode(gray_decode(x)), x);
            assert_eq!(gray_decode(gray_encode(x)), x);
        }
        for &(ppm, rdd) in &[(5usize, 8usize), (7, 5), (7, 8), (10, 7), (12, 8)] {
            let mask = if rdd >= 8 { 0xFFu8 } else { (1u8 << rdd) - 1 };
            let cws: Vec<u8> = (0..ppm).map(|i| ((i * 37 + 13) as u8) & mask).collect();
            let syms = diagonal_interleave(&cws, ppm, rdd);
            assert_eq!(diagonal_deinterleave(&syms, ppm, rdd), cws);
        }
    }

    #[test]
    fn hamming_all_coding_rates_round_trip_and_correct() {
        for cr in 1u8..=4 {
            for nib in 0u8..16 {
                let cw = hamming_encode(nib, cr);
                assert_eq!(hamming_decode(cw, cr), Some((nib, 0)));
                let bits = usize::from(cr + 4);
                for b in 0..bits {
                    let flipped = cw ^ (1u8 << b);
                    match cr {
                        1 | 2 => assert_eq!(hamming_decode(flipped, cr), None),
                        _ => assert_eq!(hamming_decode(flipped, cr), Some((nib, 1))),
                    }
                }
            }
        }
        // CR 4/8 rejects 2-bit errors (d_min == 4).
        let cw8 = hamming_encode(0x0A, 4);
        assert_eq!(hamming_decode(cw8 ^ 0b0010_0001, 4), None);
    }

    #[test]
    fn sf7_and_sf9_packet_round_trip_with_timing_offset() {
        for sf in [7u8, 9] {
            let cfg = LoraConfig {
                spreading_factor: sf,
                bandwidth_hz: 125_000,
                sync_word: Some(0x12),
                ..LoraConfig::default()
            };
            let msg = b"CQ-LORA!";
            let mut iq = vec![0.0f32; 74]; // non-symbol-aligned leading silence
            iq.extend(encode_lora_iq(msg, cfg, 4, true, 8));

            let spec = crate::DecoderRegistry.get("lora").expect("lora").clone();
            let mut dec = LoraDecoder::with_config(spec, cfg);
            let pkts = dec.process_iq(&iq, 125_000);
            assert_eq!(pkts.len(), 1, "expected 1 packet for SF{sf}");
            assert_eq!(pkts[0].payload, msg);
            assert_eq!(pkts[0].crc_valid, Some(true));
            assert_eq!(pkts[0].sync_word, 0x12);
            assert_eq!(pkts[0].cr, 4);
        }
    }

    fn simple_iq_noise(seed: u64, pairs: usize, scale: f32) -> Vec<f32> {
        let mut s = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        (0..pairs * 2)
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

    #[test]
    fn corrupted_header_crc_and_preamble_rejected() {
        let spec = crate::DecoderRegistry.get("lora").expect("lora").clone();
        let cfg = LoraConfig {
            spreading_factor: 7,
            bandwidth_hz: 125_000,
            sync_word: Some(0x12),
            ..LoraConfig::default()
        };
        let n = cfg.symbol_bins();
        let full = encode_lora_iq(b"VALID-PAYLOAD", cfg, 4, true, 8);

        // Truncated packet (preamble + sync + SFD + partial header only).
        let trunc_len = (8 + 2 + 4) * n * 2;
        let mut dec_trunc = LoraDecoder::with_config(spec.clone(), cfg);
        assert_eq!(dec_trunc.process_iq(&full[..trunc_len], 125_000), []);

        // Short preamble (< min_preamble_symbols = 4) rejected.
        let short_pre = encode_lora_iq(b"SHORT-PRE", cfg, 4, true, 2);
        let mut dec_short = LoraDecoder::with_config(spec.clone(), cfg);
        assert_eq!(dec_short.process_iq(&short_pre, 125_000), []);

        // Corrupted payload symbols (overwrite trailing payload with downchirps) fail CRC-16.
        let mut bad_crc = full.clone();
        let down = generate_chirp(7, false);
        let pay_start_pair = bad_crc.len() / 2 - 4 * n;
        for i in 0..4 * n {
            let (re, im) = down[i % n];
            bad_crc[(pay_start_pair + i) * 2] = re;
            bad_crc[(pay_start_pair + i) * 2 + 1] = im;
        }
        let mut dec_crc = LoraDecoder::with_config(spec.clone(), cfg);
        assert_eq!(dec_crc.process_iq(&bad_crc, 125_000), []);

        // Corrupted explicit header (overwrite first 4 header symbols after 2.25 SFD).
        let mut bad_hdr = full;
        let hdr_start_pair = (8 + 2 + 2) * n + n / 4;
        for i in 0..4 * n {
            let (re, im) = down[i % n];
            bad_hdr[(hdr_start_pair + i) * 2] = re;
            bad_hdr[(hdr_start_pair + i) * 2 + 1] = im;
        }
        let mut dec_hdr = LoraDecoder::with_config(spec.clone(), cfg);
        assert_eq!(dec_hdr.process_iq(&bad_hdr, 125_000), []);

        // Wrong sync word rejected even when header and CRC are valid.
        let cfg_tx = LoraConfig {
            sync_word: Some(0x34),
            ..cfg
        };
        let wrong_sw = encode_lora_iq(b"WRONG-SW", cfg_tx, 4, true, 8);
        let mut dec_sw = LoraDecoder::with_config(spec, cfg);
        assert_eq!(dec_sw.process_iq(&wrong_sw, 125_000), []);
    }

    #[test]
    fn noise_silence_non_finite_and_low_snr_stability() {
        let spec = crate::DecoderRegistry.get("lora").expect("lora").clone();
        let cfg = LoraConfig {
            spreading_factor: 7,
            bandwidth_hz: 125_000,
            sync_word: None,
            ..LoraConfig::default()
        };
        let n = cfg.symbol_bins();
        let down = generate_chirp(7, false);
        let mut fft = FftPlan::new(n);
        let mut buf = vec![C32::default(); n];

        // Digital silence, NaN, Inf, and overflow-magnitude IQ must report 0.0 dB SNR.
        for sym in [
            vec![(0.0f32, 0.0f32); n],
            vec![(f32::NAN, 0.0f32); n],
            vec![(f32::INFINITY, f32::NEG_INFINITY); n],
            vec![(1e20f32, 1e20f32); n],
        ] {
            let (bin, mag, snr) = dechirp_fft(&sym, &down, &mut fft, &mut buf);
            assert_eq!(bin, 0);
            assert_eq!(mag.to_bits(), 0.0f32.to_bits());
            assert_eq!(snr.to_bits(), 0.0f32.to_bits());
        }

        // Streaming stability across degenerate and heavy-noise buffers.
        for iq in [
            vec![0.0f32; n * 40 * 2],
            vec![f32::NAN; n * 40 * 2],
            vec![f32::INFINITY; n * 40 * 2],
            vec![1e20f32; n * 40 * 2],
            simple_iq_noise(0xABCD_0001, n * 100, 1.0),
        ] {
            let mut dec = LoraDecoder::with_config(spec.clone(), cfg);
            let pkts = dec.process_iq(&iq, 125_000);
            assert!(pkts.is_empty(), "unexpected LoRa false-positive packet");
        }
    }

    #[test]
    fn deterministic_repeatability_fixed_seed() {
        let spec = crate::DecoderRegistry.get("lora").expect("lora").clone();
        let cfg = LoraConfig {
            spreading_factor: 7,
            bandwidth_hz: 125_000,
            sync_word: Some(0x12),
            ..LoraConfig::default()
        };
        let mut iq = vec![0.0f32; 50];
        iq.extend(encode_lora_iq(b"REPEAT-OK", cfg, 4, true, 8));
        iq.extend(std::iter::repeat_n(0.0f32, 128 * 4 * 2));
        let noise = simple_iq_noise(0x5EED_CAFE, iq.len() / 2, 0.25);
        for (s, n) in iq.iter_mut().zip(noise) {
            *s += n;
        }

        let mut d1 = LoraDecoder::with_config(spec.clone(), cfg);
        let mut d2 = LoraDecoder::with_config(spec, cfg);
        assert_eq!(
            d1.push_audio_or_iq(&iq, 125_000),
            d2.push_audio_or_iq(&iq, 125_000)
        );
    }
}
