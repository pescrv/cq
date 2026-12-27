//! Impulse noise blanker for the wideband input, ahead of the channel filter.

use num_complex::Complex32;

/// Envelope ratio over the running RMS above which a sample is an impulse. Gaussian noise passes
/// it about once in ten million samples, a constant-envelope carrier never.
const THRESHOLD: f32 = 4.0;
/// Time constant of the running power.
const AVERAGE_S: f64 = 0.01;
/// Blanked after the last sample over the threshold.
const HANG_S: f64 = 10.0e-6;
/// Longer than this over the threshold is a new signal level, not an impulse.
const LONGEST_S: f64 = 0.5e-3;
/// The average starts as the plain mean of this much signal, which passes through unchanged.
const WARMUP_S: f64 = 1.0e-3;
/// Impulses are rare. Where more than this share of recent samples would be blanked, the signal
/// itself is spiky (carriers adding in step) and is left alone.
const MOST_BLANKED: f32 = 0.05;

/// Zeroes samples that stand far above the average envelope.
///
/// A pulse is only short and tall before the channel filter, so this runs on the full input
/// rate. A signal without impulses passes through unchanged.
#[derive(Debug, Clone)]
pub struct ImpulseBlanker {
    alpha: f32,
    hang: usize,
    longest: usize,
    warmup: u32,
    seen: u32,
    power: f32,
    /// Running share of samples that would be blanked.
    share: f32,
    over: usize,
    hang_left: usize,
}

impl ImpulseBlanker {
    pub fn new(sample_rate_hz: u32) -> Self {
        let rate = f64::from(sample_rate_hz.max(1));
        Self {
            alpha: (1.0 / (AVERAGE_S * rate)).min(1.0) as f32,
            hang: (HANG_S * rate).round() as usize,
            longest: ((LONGEST_S * rate) as usize).max(4),
            warmup: ((WARMUP_S * rate) as u32).max(16),
            seen: 0,
            power: 0.0,
            share: 0.0,
            over: 0,
            hang_left: 0,
        }
    }

    pub fn reset(&mut self) {
        self.seen = 0;
        self.power = 0.0;
        self.share = 0.0;
        self.over = 0;
        self.hang_left = 0;
    }

    /// Append `input` to `output` with impulses zeroed, and return how many samples were.
    pub fn process(&mut self, input: &[Complex32], output: &mut Vec<Complex32>) -> usize {
        let mut blanked = 0;
        output.extend(input.iter().map(|&sample| {
            let power = sample.norm_sqr();
            if !power.is_finite() {
                return sample;
            }
            if self.seen < self.warmup {
                self.seen += 1;
                self.power += (power - self.power) / self.seen as f32;
                return sample;
            }
            let limit = THRESHOLD * THRESHOLD * self.power;
            // Clipped, so an impulse barely raises the average it is judged against.
            self.power += self.alpha * (power.min(limit) - self.power);
            if power > limit {
                self.over += 1;
                if self.over > self.longest {
                    self.power = power;
                    self.hang_left = 0;
                    return sample;
                }
                // The hang, plus this sample.
                self.hang_left = self.hang + 1;
            } else {
                self.over = 0;
            }
            let impulse = self.hang_left > 0;
            self.hang_left = self.hang_left.saturating_sub(1);
            self.share += self.alpha * (f32::from(u8::from(impulse)) - self.share);
            if !impulse || self.share > MOST_BLANKED {
                return sample;
            }
            blanked += 1;
            Complex32::new(0.0, 0.0)
        }));
        blanked
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;

    fn carrier(n: usize, amplitude: f32) -> Vec<Complex32> {
        (0..n)
            .map(|i| Complex32::from_polar(amplitude, TAU * 0.01 * i as f32))
            .collect()
    }

    fn run(input: &[Complex32]) -> (Vec<Complex32>, usize) {
        let mut output = Vec::new();
        let blanked = ImpulseBlanker::new(240_000).process(input, &mut output);
        (output, blanked)
    }

    #[test]
    fn zeroes_pulses_and_nothing_else() {
        let clean = carrier(48_000, 0.2);
        assert_eq!(run(&clean), (clean.clone(), 0));

        let mut iq = clean.clone();
        for s in &mut iq[24_000..24_005] {
            *s = Complex32::new(3.0, 0.0);
        }
        let (output, blanked) = run(&iq);
        // Five pulse samples and 10 us of hang.
        assert_eq!(blanked, 7);
        assert!(output[24_000..24_007].iter().all(|s| s.norm() == 0.0));
        assert_eq!(output[..24_000], clean[..24_000]);
        assert_eq!(output[24_007..], clean[24_007..]);
    }

    #[test]
    fn leaves_gaussian_noise_alone() {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut uniform = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ((state >> 40) as f32 + 1.0) / 16_777_217.0
        };
        let noise: Vec<Complex32> = (0..1_000_000)
            .map(|_| Complex32::from_polar((-uniform().ln()).sqrt(), TAU * uniform()))
            .collect();
        let (_, blanked) = run(&noise);
        assert!(blanked < 20, "{blanked} blanked");
    }

    #[test]
    fn gives_up_on_a_signal_that_is_itself_spiky() {
        // One sample in ten stands far above the rest.
        let mut iq = carrier(48_000, 0.01);
        for s in iq.iter_mut().step_by(10) {
            *s *= 100.0;
        }
        let (output, _) = run(&iq);
        assert_eq!(output[24_000..], iq[24_000..]);
    }

    #[test]
    fn follows_a_signal_that_appears() {
        let mut iq = carrier(2_400, 0.01);
        iq.extend(carrier(2_400, 1.0));
        let (output, blanked) = run(&iq);
        assert!(blanked <= 120, "{blanked} blanked");
        assert_eq!(output[2_600..], iq[2_600..]);
    }
}
