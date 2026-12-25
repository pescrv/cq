//! Clean-room VHF Omnidirectional Range (VOR) bearing decoder scaffold.
//!
//! Provides honest **scaffolded** primitives (`DecoderStatus::Scaffolded`):
//! - ICAO Annex 10 signal constants (30 Hz reference/variable, 9960 Hz FM subcarrier,
//!   ±480 Hz deviation, 1020 Hz Morse station ID).
//! - Clean-room 30 Hz phase-difference bearing estimator (`estimate_bearing_deg`).
//! - Full 1020 Hz Morse ID correlation and real-world HIL parity are pending.

use std::f64::consts::TAU;

use crate::{DecodedEvent, DecoderSpec, StreamingDecoder};

/// 30 Hz reference / variable tone frequency.
pub const TONE_30HZ: f64 = 30.0;
/// 9960 Hz FM subcarrier frequency.
pub const SUBCARRIER_9960HZ: f64 = 9_960.0;
/// Nominal FM subcarrier peak deviation (±480 Hz).
pub const SUBCARRIER_DEV_HZ: f64 = 480.0;
/// Station Morse identifier tone frequency (1020 Hz).
pub const ID_TONE_HZ: f64 = 1_020.0;

/// Computes the 30 Hz complex DFT phase (radians) of a real signal buffer.
fn tone_phase_30hz(signal: &[f32], sample_rate_hz: f64) -> f64 {
    let mut re = 0.0f64;
    let mut im = 0.0f64;
    let step = TAU * TONE_30HZ / sample_rate_hz;
    for (i, &x) in signal.iter().enumerate() {
        let (s, c) = (step * i as f64).sin_cos();
        re += f64::from(x) * c;
        im -= f64::from(x) * s;
    }
    im.atan2(re)
}

/// Estimates magnetic bearing in degrees `[0.0, 360.0)` from equal-length
/// 30 Hz reference and 30 Hz variable signals.
pub fn estimate_bearing_deg(
    ref_30hz: &[f32],
    var_30hz: &[f32],
    sample_rate_hz: u32,
) -> Option<f32> {
    let n = ref_30hz.len().min(var_30hz.len());
    if n < 32 || sample_rate_hz == 0 {
        return None;
    }
    let sr = f64::from(sample_rate_hz);
    let phi_ref = tone_phase_30hz(&ref_30hz[..n], sr);
    let phi_var = tone_phase_30hz(&var_30hz[..n], sr);
    let mut diff_deg = (phi_ref - phi_var).to_degrees() % 360.0;
    if diff_deg < 0.0 {
        diff_deg += 360.0;
    }
    Some(diff_deg as f32)
}

/// Scaffolded VOR streaming decoder (bearing estimator primitive only).
pub struct VorDecoder {
    spec: DecoderSpec,
    elapsed_sec: f64,
}

impl VorDecoder {
    pub fn new(spec: DecoderSpec) -> Self {
        Self {
            spec,
            elapsed_sec: 0.0,
        }
    }
}

impl StreamingDecoder for VorDecoder {
    fn spec(&self) -> &DecoderSpec {
        &self.spec
    }

    fn push_audio_or_iq(&mut self, samples: &[f32], sample_rate_hz: u32) -> Vec<DecodedEvent> {
        if samples.is_empty() || sample_rate_hz == 0 {
            return Vec::new();
        }
        self.elapsed_sec += samples.len() as f64 / f64::from(sample_rate_hz);
        // Scaffolded: 9960 Hz FM subcarrier separation & 1020 Hz Morse ID decode pending.
        Vec::new()
    }

    fn reset(&mut self) {
        self.elapsed_sec = 0.0;
    }
}
