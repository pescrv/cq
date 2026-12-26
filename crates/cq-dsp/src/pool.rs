//! 64-byte-aligned `IqBlock` and zero-allocation lock-free SPSC pool pipeline.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use num_complex::Complex32;
use rtrb::{Consumer, Producer, RingBuffer};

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

    /// Create an empty pre-allocated block ready for pool reuse.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            samples: Vec::with_capacity(capacity),
            center_freq_hz: 0,
            sample_rate_hz: 0,
            timestamp_ns: 0,
            sequence: 0,
            discontinuity: false,
        }
    }

    /// Reset metadata and clear sample length without freeing backing storage.
    pub fn clear(&mut self) {
        self.samples.clear();
        self.center_freq_hz = 0;
        self.sample_rate_hz = 0;
        self.timestamp_ns = 0;
        self.sequence = 0;
        self.discontinuity = false;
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

/// Shared atomic counters for a pooled lock-free IQ pipeline.
#[derive(Debug, Default)]
struct PoolStats {
    dropped: AtomicU64,
    sent: AtomicU64,
    reclaimed: AtomicU64,
}

/// Producer endpoint of a zero-alloc pooled SPSC `IqBlock` pipeline.
///
/// Acquires pre-allocated blocks from the return ring, stamps sequence and
/// discontinuity metadata, and forwards them to the consumer ring without
/// touching the heap allocator.
pub struct IqPoolProducer {
    data_tx: Producer<IqBlock>,
    free_rx: Consumer<IqBlock>,
    stashed: Option<IqBlock>,
    stats: Arc<PoolStats>,
    next_seq: u64,
    pending_discontinuity: bool,
}

impl IqPoolProducer {
    /// Acquire a cleared, pre-allocated `IqBlock` without allocating.
    ///
    /// Returns `None` if all pool blocks are currently in flight; increments
    /// the drop counter and marks the next delivered block as discontinuous.
    pub fn try_acquire(&mut self) -> Option<IqBlock> {
        if let Some(mut blk) = self.stashed.take() {
            blk.clear();
            return Some(blk);
        }
        if let Ok(mut blk) = self.free_rx.pop() {
            blk.clear();
            Some(blk)
        } else {
            self.record_drop();
            None
        }
    }

    /// Record a producer-side drop (e.g., when no free block is available).
    pub fn record_drop(&mut self) {
        self.stats.dropped.fetch_add(1, Ordering::Relaxed);
        self.pending_discontinuity = true;
    }

    /// Copy `samples` into an acquired block (truncating to block capacity if needed)
    /// and push it into the consumer ring. Returns `false` if dropped.
    pub fn push_slice(
        &mut self,
        samples: &[Complex32],
        center_freq_hz: u64,
        sample_rate_hz: u32,
        timestamp_ns: u64,
    ) -> bool {
        let Some(mut block) = self.try_acquire() else {
            return false;
        };
        let copy_len = samples.len().min(block.samples.capacity());
        block.samples.extend_from_slice(&samples[..copy_len]);
        block.center_freq_hz = center_freq_hz;
        block.sample_rate_hz = sample_rate_hz;
        block.timestamp_ns = timestamp_ns;
        self.try_push(block)
    }

    /// Push a previously acquired `IqBlock` to the consumer without blocking.
    ///
    /// On ring-full, the block is retained locally so zero memory is leaked or
    /// reallocated, the drop counter is incremented, and the next delivered
    /// block has `discontinuity = true`.
    pub fn try_push(&mut self, mut block: IqBlock) -> bool {
        block.sequence = self.next_seq;
        let had_disc = self.pending_discontinuity || block.discontinuity;
        block.discontinuity = had_disc;

        match self.data_tx.push(block) {
            Ok(()) => {
                self.next_seq = self.next_seq.wrapping_add(1);
                self.pending_discontinuity = false;
                self.stats.sent.fetch_add(1, Ordering::Relaxed);
                true
            }
            Err(rtrb::PushError::Full(mut returned)) => {
                returned.clear();
                self.stashed = Some(returned);
                self.record_drop();
                false
            }
        }
    }

    pub fn dropped_blocks(&self) -> u64 {
        self.stats.dropped.load(Ordering::Relaxed)
    }

    pub fn sent_blocks(&self) -> u64 {
        self.stats.sent.load(Ordering::Relaxed)
    }

    pub fn reclaimed_blocks(&self) -> u64 {
        self.stats.reclaimed.load(Ordering::Relaxed)
    }

    pub fn available_free(&self) -> usize {
        self.free_rx.slots() + usize::from(self.stashed.is_some())
    }
}

/// Consumer endpoint of a zero-alloc pooled SPSC `IqBlock` pipeline.
pub struct IqPoolConsumer {
    data_rx: Consumer<IqBlock>,
    free_tx: Producer<IqBlock>,
    stats: Arc<PoolStats>,
}

impl IqPoolConsumer {
    /// Pop the next ready `IqBlock` without blocking.
    pub fn try_pop(&mut self) -> Option<IqBlock> {
        self.data_rx.pop().ok()
    }

    /// Clear and recycle a consumed `IqBlock` back to the producer's free ring.
    pub fn release(&mut self, mut block: IqBlock) {
        block.clear();
        if self.free_tx.push(block).is_ok() {
            self.stats.reclaimed.fetch_add(1, Ordering::Relaxed);
        } else {
            // Only reachable if caller injected a foreign block beyond pool capacity.
            self.stats.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn dropped_blocks(&self) -> u64 {
        self.stats.dropped.load(Ordering::Relaxed)
    }

    pub fn sent_blocks(&self) -> u64 {
        self.stats.sent.load(Ordering::Relaxed)
    }

    pub fn reclaimed_blocks(&self) -> u64 {
        self.stats.reclaimed.load(Ordering::Relaxed)
    }

    pub fn ready_blocks(&self) -> usize {
        self.data_rx.slots()
    }
}

/// Create a bounded, zero-allocation SPSC `IqBlock` pool pipeline.
///
/// Pre-allocates `pool_size` blocks, each with `block_capacity` complex samples.
/// After construction, producer/consumer calls perform zero heap allocations.
pub fn iq_pool(pool_size: usize, block_capacity: usize) -> (IqPoolProducer, IqPoolConsumer) {
    assert!(pool_size > 0, "pool_size must be at least 1");
    let (data_tx, data_rx) = RingBuffer::new(pool_size);
    let (mut free_tx, free_rx) = RingBuffer::new(pool_size);
    for _ in 0..pool_size {
        let block = IqBlock::with_capacity(block_capacity);
        let _ = free_tx.push(block);
    }
    let stats = Arc::new(PoolStats::default());
    (
        IqPoolProducer {
            data_tx,
            free_rx,
            stashed: None,
            stats: Arc::clone(&stats),
            next_seq: 0,
            pending_discontinuity: false,
        },
        IqPoolConsumer {
            data_rx,
            free_tx,
            stats,
        },
    )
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
    fn pool_recycles_blocks_and_flags_discontinuity() {
        let (mut tx, mut rx) = iq_pool(2, 64);
        let data = [Complex32::new(0.5, -0.25); 16];

        assert!(tx.push_slice(&data, 145_775_000, 2_048_000, 100));
        assert!(tx.push_slice(&data, 145_775_000, 2_048_000, 200));
        // Pool exhausted -> dropped + discontinuity armed.
        assert!(!tx.push_slice(&data, 145_775_000, 2_048_000, 300));
        assert_eq!(tx.dropped_blocks(), 1);
        assert_eq!(rx.dropped_blocks(), 1);

        let b0 = rx.try_pop().expect("block 0");
        assert_eq!(b0.sequence, 0);
        assert!(!b0.discontinuity);
        assert_eq!(b0.samples.len(), 16);
        let ptr0 = b0.samples.as_ptr();
        rx.release(b0);

        // Next block must carry discontinuity = true and reuse the exact buffer.
        assert!(tx.push_slice(&data, 145_775_000, 2_048_000, 400));
        let b1 = rx.try_pop().expect("block 1");
        let b2 = rx.try_pop().expect("block 2");
        assert_eq!(b1.sequence, 1);
        assert!(!b1.discontinuity);
        assert_eq!(b2.sequence, 2);
        assert!(b2.discontinuity);
        assert_eq!(b2.samples.as_ptr(), ptr0);
        rx.release(b1);
        rx.release(b2);
        assert_eq!(tx.reclaimed_blocks(), 3);
    }

    #[test]
    fn pool_handles_zero_length_and_oversized_slice_push() {
        let (mut tx, mut rx) = iq_pool(2, 8);
        assert!(tx.push_slice(&[], 145_775_000, 2_048_000, 10));
        let empty = rx.try_pop().expect("empty block");
        assert_eq!(empty.samples.len(), 0);
        assert_eq!(empty.sequence, 0);
        rx.release(empty);

        let oversized = [Complex32::new(1.0, -1.0); 32];
        assert!(tx.push_slice(&oversized, 145_775_000, 2_048_000, 20));
        let trunc = rx.try_pop().expect("truncated block");
        assert_eq!(trunc.samples.len(), 8);
        assert_eq!(trunc.sequence, 1);
        rx.release(trunc);

        // Zero-capacity blocks handle push_slice safely without panicking.
        let (mut ztx, mut zrx) = iq_pool(1, 0);
        assert!(ztx.push_slice(&oversized, 145_775_000, 2_048_000, 30));
        let zblk = zrx.try_pop().expect("zero-cap block");
        assert_eq!(zblk.samples.len(), 0);
        zrx.release(zblk);
    }
}
