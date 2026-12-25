# Lock-Free IQ Ring Buffer & Zero-Alloc Pool

> Engineering note for `cq-dsp` ([`pool.rs`](../../crates/cq-dsp/src/pool.rs) and [`zero_alloc.rs`](../../crates/cq-dsp/tests/zero_alloc.rs)), fulfilling [`docs/OSS_STRATEGY.md`](../OSS_STRATEGY.md) §9.

## 1. Design Constraints

In CQ, SDR sample capture runs on dedicated OS threads decoupled from the Tokio control plane, UI, and MCP servers. Inside the sample hot path, three operations are forbidden:

1. **Heap allocation / reallocation** (`malloc` / `realloc` can contend on global allocator locks and introduce unbounded latency spikes).
2. **Mutexes or blocking channels** (a slow consumer must never stall USB bulk transfers).
3. **Silent sample drops** (downstream demodulators, decoders, and SigMF writers must know when continuity broke).

## 2. 64-Byte-Aligned `IqBlock`

Each unit transferred between threads is a cache-line-aligned `IqBlock` (`#[repr(C, align(64))]`):

```rust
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
```

- Aligning the struct to 64 bytes prevents false sharing when producer and consumer threads touch adjacent queue slots on separate CPU cores.
- `IqBlock::with_capacity(capacity)` pre-allocates the backing `Vec<Complex32>` buffer before streaming starts.
- `IqBlock::clear()` resets `samples.len()` to `0` and zeroes metadata fields (`center_freq_hz`, `sample_rate_hz`, `timestamp_ns`, `sequence`, `discontinuity`) **without freeing backing storage**.

## 3. Dual-Ring `rtrb` SPSC Pool

`cq_dsp::pool` provides two bounded lock-free primitives built on `rtrb::RingBuffer`:

- **`iq_ring(capacity)`** (`IqRingProducer` / `IqRingConsumer`): single bounded SPSC ring for caller-owned blocks, with shared `AtomicU64` drop accounting.
- **`iq_pool(pool_size, block_capacity)`** (`IqPoolProducer` / `IqPoolConsumer`): zero-allocation recycled pipeline using **two** SPSC rings of capacity `pool_size`:

```text
                data_tx -> [  data RingBuffer  ] -> data_rx
Producer Thread                                             Consumer Thread
                free_rx <- [  free RingBuffer  ] <- free_tx
```

1. **Initialization (off hot path):** `iq_pool` pre-allocates `pool_size` blocks (each with `block_capacity` `Complex32` samples) and pushes all of them into the return (`free`) ring.
2. **Producer hot path:** `try_acquire()` pops a recycled block (or reuses `self.stashed`), clears metadata, copies up to `block.samples.capacity()` samples via `push_slice()`, stamps `sequence` and `discontinuity`, and calls `try_push()` into `data_tx`.
3. **Consumer hot path:** `try_pop()` pulls the next ready block from `data_rx`, runs DSP strictly into pre-allocated scratch buffers, and calls `release(block)`, which clears and pushes the block back onto `free_tx`.
4. **Shared telemetry (`PoolStats`):** `sent`, `dropped`, and `reclaimed` are `AtomicU64` counters updated with `Ordering::Relaxed` (never contended locks).

Note: in `push_slice`, if the caller passes more samples than `block.samples.capacity()`, the slice is truncated to `copy_len = samples.len().min(block.samples.capacity())` rather than growing the `Vec`.

## 4. Backpressure Behavior

The pipeline is **strictly non-blocking** and favors deterministic USB ingestion over stalling the producer:

| Condition | Producer Action | Memory Effect | Consumer Signal |
| :--- | :--- | :--- | :--- |
| Free ring empty (`try_acquire` fails) | Calls `record_drop()`, returns `None` (`push_slice` returns `false`) | Zero allocation | `dropped += 1`; `pending_discontinuity = true` |
| Data ring full (`data_tx.push` returns `PushError::Full(blk)`) | Clears `blk` and stores it in `self.stashed: Option<IqBlock>`; calls `record_drop()`; returns `false` | Zero leak, zero reallocation | `dropped += 1`; `pending_discontinuity = true` |
| Consumer calls `release(foreign_blk)` when `free_tx` is full | Increments `stats.dropped` | Only reachable if a caller injects a block beyond `pool_size` | `dropped += 1` |

When the next block is successfully pushed after a drop, `try_push` retains `block.discontinuity = true` and only clears `pending_discontinuity` once `data_tx.push` succeeds. Callers can therefore detect both **gaps** (`sequence` monotonicity) and **explicit drop boundaries** (`discontinuity == true`).

## 5. Discontinuity Tracking

Each block carries:
- **`sequence: u64`**: monotonically incremented (wrapping) on every *successfully pushed* block.
- **`discontinuity: bool`**: set to `true` if either the block itself was flagged by the caller or `pending_discontinuity` was armed by a preceding pool exhaustion / ring-full event.

Unit test `pool_recycles_blocks_and_flags_discontinuity` in [`crates/cq-dsp/src/pool.rs`](../../crates/cq-dsp/src/pool.rs) verifies:
- With `pool_size = 2`, the 3rd `push_slice` fails and increments `dropped_blocks()` to `1` on both producer and consumer.
- Releasing block `0` and pushing block `2` delivers `discontinuity == true` **and** asserts `b2.samples.as_ptr() == ptr0` (exact buffer reuse).

## 6. Zero-Allocation CI Gate

[`crates/cq-dsp/tests/zero_alloc.rs`](../../crates/cq-dsp/tests/zero_alloc.rs) enforces zero heap allocations across the entire hot path via a custom `#[global_allocator]` (`CountingAlloc`) backed by thread-local `COUNTING` and `ALLOC_COUNT` cells:

- **`hot_path_dsp_performs_zero_heap_allocations`**:
  1. Pre-allocates `iq_pool(8, 512)`, `Nco`, `SpectrumEngine`, `HalfBandCascade` (4 stages, `Standard23`), `NfmDemod`, `WfmDemod`, `AmDemod` (`Synchronous`), `SsbDemod`, `CwDemod`, `FarrowResamplerF32`, `ClockDriftLoop`, `WienerDnr`, and all output buffers outside the measured region.
  2. Runs a self-check allocating a 32-byte `Vec<u8>` to confirm `CountingAlloc` reports `> 0`.
  3. Executes **200 full iterations** of `push_slice -> try_pop -> NCO -> waterfall FFT -> noise floor -> half-band decimation -> all 5 demodulators -> Farrow resampler with drift loop -> Wiener DNR -> release`.
  4. Asserts `allocs == 0` and `tx.dropped_blocks() == 0`.

This gate runs in Tier 1 via `./benchmarks/run_benchmarks.sh --tier 1` (`cargo test -p cq-dsp --test zero_alloc`).

## 7. Known Scope & Pending HIL Verification

- Zero-allocation behavior and discontinuity flagging are **verified in CI / unit tests**.
- Physical 60-minute USB soak testing (`2.048` / `2.4 MSPS` on RTL-SDR Blog V4, asserting `0 dropped blocks` and bounded RSS) is tracked as **`B-03`** in [`docs/USER_BLOCKERS.md`](../USER_BLOCKERS.md).
