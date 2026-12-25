//! Clean-room `LoRa` CSS (Chirp Spread Spectrum) decoder scaffold.
//!
//! Provides honest **scaffolded** primitives (`DecoderStatus::Scaffolded`):
//! - Configurable spreading factor (`SF7..=SF12`) and bandwidth (`125`/`250`/`500` kHz).
//! - Complex reference upchirp/downchirp synthesis and dechirp bin estimator.
//! - Does **not** yet implement Gray demapping, diagonal de-interleaving, Hamming FEC,
//!   whitening, or CRC-16 payload extraction.

use std::f64::consts::PI;

use crate::{DecodedEvent, DecoderSpec, StreamingDecoder};

/// `LoRa` CSS modulation configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoraConfig {
    pub spreading_factor: u8,
    pub bandwidth_hz: u32,
}

impl Default for LoraConfig {
    fn default() -> Self {
        Self {
            spreading_factor: 7,
            bandwidth_hz: 125_000,
        }
    }
}

impl LoraConfig {
    /// Number of chips/bins per symbol (`2^SF`).
    pub const fn symbol_bins(self) -> usize {
        1usize << self.spreading_factor
    }
}

/// Generates one baseband complex `LoRa` reference chirp (`[I0, Q0, ...]`) at `fs == BW`.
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

/// Estimates the dominant dechirped `LoRa` symbol bin by multiplying against a downchirp
/// and searching the peak DFT bin magnitude.
pub fn dechirp_peak_bin(iq_symbol: &[(f32, f32)], sf: u8) -> (usize, f32) {
    let down = generate_chirp(sf, false);
    let n = iq_symbol.len().min(down.len());
    if n == 0 {
        return (0, 0.0);
    }
    let mut mixed = Vec::with_capacity(n);
    for i in 0..n {
        let (si, sq) = iq_symbol[i];
        let (di, dq) = down[i];
        mixed.push((si * di - sq * dq, si * dq + sq * di));
    }

    let mut best_bin = 0usize;
    let mut best_mag = 0.0f32;
    let scale = -2.0 * PI / n as f64;
    for k in 0..n {
        let mut re = 0.0f64;
        let mut im = 0.0f64;
        for (i, &(mr, mi)) in mixed.iter().enumerate() {
            let (s, c) = (scale * (k * i) as f64).sin_cos();
            re += f64::from(mr) * c - f64::from(mi) * s;
            im += f64::from(mr) * s + f64::from(mi) * c;
        }
        let mag = (re * re + im * im).sqrt() as f32 / n as f32;
        if mag > best_mag {
            best_mag = mag;
            best_bin = k;
        }
    }
    (best_bin, best_mag)
}

/// Scaffolded `LoRa` CSS streaming decoder (dechirp symbol primitive only).
pub struct LoraDecoder {
    spec: DecoderSpec,
    config: LoraConfig,
    elapsed_sec: f64,
}

impl LoraDecoder {
    pub fn new(spec: DecoderSpec) -> Self {
        Self::with_config(spec, LoraConfig::default())
    }

    pub fn with_config(spec: DecoderSpec, config: LoraConfig) -> Self {
        Self {
            spec,
            config,
            elapsed_sec: 0.0,
        }
    }

    pub fn config(&self) -> LoraConfig {
        self.config
    }
}

impl StreamingDecoder for LoraDecoder {
    fn spec(&self) -> &DecoderSpec {
        &self.spec
    }

    fn push_audio_or_iq(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<DecodedEvent> {
        let count = samples.len() / 2;
        if count == 0 || sample_rate_hz == 0 {
            return Vec::new();
        }
        self.elapsed_sec += count as f64 / f64::from(sample_rate_hz);
        // Scaffolded: packet decoding (preamble sync + Gray/Hamming/CRC) is not yet implemented.
        Vec::new()
    }

    fn reset(&mut self) {
        self.elapsed_sec = 0.0;
    }
}
