//! Zero-alloc real-time DSP primitives and lock-free IQ ring buffers for CQ.

use std::f32::consts::TAU;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use num_complex::Complex32;
use rtrb::{Consumer, Producer, RingBuffer};

/// Floor value returned for zero-energy buffers in dBFS.
pub const DBFS_FLOOR: f32 = -120.0;

/// Cache-line-aligned IQ sample block passed between OS DSP threads.
#[repr(C, align(64))]
#[derive(Debug, Clone)]
pub struct IqBlock {
    pub samples: Vec<Complex32>,
    pub center_freq_hz: u64,
    pub sample_rate_hz: u32,
    pub timestamp_ns: u64,
    pub sequence: u64,
    pub discontinuity: bool,
}

impl IqBlock {
    pub fn new(
        samples: Vec<Complex32>,
        center_freq_hz: u64,
        sample_rate_hz: u32,
        timestamp_ns: u64,
        sequence: u64,
        discontinuity: bool,
    ) -> Self {
        Self {
            samples,
            center_freq_hz,
            sample_rate_hz,
            timestamp_ns,
            sequence,
            discontinuity,
        }
    }
}

/// Producer side of a lock-free SPSC `IqBlock` ring buffer with drop accounting.
pub struct IqRingProducer {
    inner: Producer<IqBlock>,
    dropped: Arc<AtomicU64>,
    sent: u64,
}

impl IqRingProducer {
    /// Push a block without blocking. Returns `false` and increments the drop counter if full.
    pub fn try_push(&mut self, block: IqBlock) -> bool {
        if self.inner.push(block).is_ok() {
            self.sent += 1;
            true
        } else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            false
        }
    }

    pub fn dropped_blocks(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub fn sent_blocks(&self) -> u64 {
        self.sent
    }
}

/// Consumer side of a lock-free SPSC `IqBlock` ring buffer.
pub struct IqRingConsumer {
    inner: Consumer<IqBlock>,
    dropped: Arc<AtomicU64>,
}

impl IqRingConsumer {
    pub fn try_pop(&mut self) -> Option<IqBlock> {
        self.inner.pop().ok()
    }

    pub fn dropped_blocks(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// Create a bounded, lock-free SPSC IQ ring buffer.
pub fn iq_ring(capacity: usize) -> (IqRingProducer, IqRingConsumer) {
    let (tx, rx) = RingBuffer::new(capacity);
    let dropped = Arc::new(AtomicU64::new(0));
    (
        IqRingProducer {
            inner: tx,
            dropped: Arc::clone(&dropped),
            sent: 0,
        },
        IqRingConsumer { inner: rx, dropped },
    )
}

/// Compute average power in dBFS for a slice of complex IQ samples.
pub fn mean_power_dbfs(samples: &[Complex32]) -> f32 {
    if samples.is_empty() {
        return DBFS_FLOOR;
    }
    let sum_sq: f32 = samples.iter().map(Complex32::norm_sqr).sum();
    let mean = sum_sq / (samples.len() as f32);
    power_to_dbfs(mean)
}

/// Compute peak instantaneous power in dBFS for a slice of complex IQ samples.
pub fn peak_power_dbfs(samples: &[Complex32]) -> f32 {
    let max_sq = samples
        .iter()
        .map(Complex32::norm_sqr)
        .fold(0.0_f32, f32::max);
    power_to_dbfs(max_sq)
}

#[inline]
fn power_to_dbfs(power: f32) -> f32 {
    if power <= 1.0e-12 {
        DBFS_FLOOR
    } else {
        (10.0 * power.log10()).max(DBFS_FLOOR)
    }
}

/// Simple hysteresis squelch over signal power in dBFS.
#[derive(Debug, Clone)]
pub struct SimpleSquelch {
    threshold_dbfs: f32,
    hysteresis_db: f32,
    open: bool,
}

impl SimpleSquelch {
    pub fn new(threshold_dbfs: f32, hysteresis_db: f32) -> Self {
        Self {
            threshold_dbfs,
            hysteresis_db: hysteresis_db.max(0.0),
            open: false,
        }
    }

    pub fn update(&mut self, power_dbfs: f32) -> bool {
        if self.open {
            if power_dbfs < self.threshold_dbfs - self.hysteresis_db {
                self.open = false;
            }
        } else if power_dbfs >= self.threshold_dbfs {
            self.open = true;
        }
        self.open
    }

    pub fn is_open(&self) -> bool {
        self.open
    }
}

/// Numerically Controlled Oscillator (NCO) for zero-alloc complex frequency translation.
#[derive(Debug, Clone)]
pub struct Nco {
    phase: f32,
    phase_inc: f32,
}

impl Nco {
    pub fn new(shift_hz: f32, sample_rate_hz: f32) -> Self {
        let phase_inc = if sample_rate_hz > 0.0 {
            TAU * shift_hz / sample_rate_hz
        } else {
            0.0
        };
        Self {
            phase: 0.0,
            phase_inc,
        }
    }

    /// Multiply `samples` in place by `exp(j * phase)`.
    pub fn mix_in_place(&mut self, samples: &mut [Complex32]) {
        for s in samples {
            let (sin_p, cos_p) = self.phase.sin_cos();
            *s *= Complex32::new(cos_p, sin_p);
            self.phase += self.phase_inc;
            if self.phase >= TAU {
                self.phase -= TAU;
            } else if self.phase <= -TAU {
                self.phase += TAU;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iq_block_is_64_byte_aligned() {
        assert_eq!(std::mem::align_of::<IqBlock>(), 64);
    }

    #[test]
    fn ring_buffer_tracks_pushes_pops_and_drops() {
        let (mut tx, mut rx) = iq_ring(2);
        let mk = |seq| {
            IqBlock::new(
                vec![Complex32::new(1.0, 0.0)],
                145_775_000,
                2_048_000,
                0,
                seq,
                false,
            )
        };
        assert!(tx.try_push(mk(0)));
        assert!(tx.try_push(mk(1)));
        assert!(!tx.try_push(mk(2)));
        assert_eq!(tx.sent_blocks(), 2);
        assert_eq!(tx.dropped_blocks(), 1);
        assert_eq!(rx.dropped_blocks(), 1);
        assert_eq!(rx.try_pop().expect("seq 0").sequence, 0);
        assert_eq!(rx.try_pop().expect("seq 1").sequence, 1);
        assert!(rx.try_pop().is_none());
    }

    #[test]
    fn dbfs_and_squelch_behave_as_expected() {
        let unity = vec![Complex32::new(1.0, 0.0); 16];
        assert!((mean_power_dbfs(&unity) - 0.0).abs() < 1.0e-4);
        assert!((peak_power_dbfs(&unity) - 0.0).abs() < 1.0e-4);
        assert!((mean_power_dbfs(&[]) - DBFS_FLOOR).abs() < 1.0e-4);

        let mut sq = SimpleSquelch::new(-30.0, 3.0);
        assert!(!sq.update(-35.0));
        assert!(sq.update(-29.0));
        assert!(sq.update(-32.0)); // within hysteresis
        assert!(!sq.update(-33.5)); // below threshold - hysteresis
    }

    #[test]
    fn nco_shifts_dc_to_target_quarter_rate() {
        let mut samples = vec![Complex32::new(1.0, 0.0); 8];
        let mut nco = Nco::new(250.0, 1000.0);
        nco.mix_in_place(&mut samples);
        // After 1 sample at Fs/4, phase should be +pi/2 => (0, 1)
        assert!(samples[1].re.abs() < 1.0e-5);
        assert!((samples[1].im - 1.0).abs() < 1.0e-5);
        assert!((samples[2].re + 1.0).abs() < 1.0e-5);
        assert!(samples[2].im.abs() < 1.0e-5);
    }
}
