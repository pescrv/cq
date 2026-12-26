//! Explicit CI zero-allocation gate verifying 0 heap allocations in the `cq-dsp` hot path.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use cq_dsp::{
    classify_signal, identify_with_spectrum, iq_pool, AmDemod, AmMode, AmModulator, ClockDriftLoop,
    CwDemod, CwModulator, FarrowResamplerC32, FarrowResamplerF32, FmModulator, HalfBandCascade,
    HalfBandOrder, Nco, NfmConfig, NfmDemod, Sideband, SpectrumConfig, SpectrumEngine, SsbDemod,
    SsbModulator, WfmDemod, WienerDnr, WienerDnrConfig, WindowType,
};
use num_complex::Complex32;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
}

struct CountingAlloc;

#[allow(unsafe_code)]
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        COUNTING.with(|c| {
            if c.get() {
                ALLOC_COUNT.with(|n| n.set(n.get() + 1));
            }
        });
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        COUNTING.with(|c| {
            if c.get() {
                ALLOC_COUNT.with(|n| n.set(n.get() + 1));
            }
        });
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn count_allocs<F: FnOnce()>(f: F) -> usize {
    ALLOC_COUNT.with(|n| n.set(0));
    COUNTING.with(|c| c.set(true));
    f();
    COUNTING.with(|c| c.set(false));
    ALLOC_COUNT.with(Cell::get)
}

#[test]
fn hot_path_dsp_performs_zero_heap_allocations() {
    const BLOCK: usize = 512;
    const DECIM: usize = 16; // 4 stages
    const DECIM_OUT: usize = BLOCK / DECIM;

    // Pre-allocate all pipeline objects outside the hot path.
    let (mut tx, mut rx) = iq_pool(8, BLOCK);
    let source: Vec<Complex32> = (0..BLOCK)
        .map(|i| {
            let p = 0.05 * (i as f32);
            Complex32::new(p.cos() * 0.5, p.sin() * 0.5)
        })
        .collect();

    let mut nco = Nco::new(-12_500.0, 2_048_000.0);
    let mut spectrum = SpectrumEngine::new(SpectrumConfig {
        fft_size: BLOCK,
        window: WindowType::Hann,
        avg_alpha: 0.7,
        offset_db: 0.0,
    });
    let mut waterfall_row = vec![0.0_f32; BLOCK];
    let mut cascade = HalfBandCascade::new(4, HalfBandOrder::Standard23, BLOCK);
    let mut decimated = vec![Complex32::new(0.0, 0.0); DECIM_OUT];

    let mut nfm = NfmDemod::new(NfmConfig::standard(48_000.0));
    let mut wfm = WfmDemod::broadcast_eu(240_000.0);
    let mut am = AmDemod::new(48_000.0, 4_000.0, AmMode::Synchronous);
    let mut ssb = SsbDemod::new(12_000.0, Sideband::Usb, 3_000.0);
    let mut cw = CwDemod::new(12_000.0, 700.0, 400.0);
    let mut resampler = FarrowResamplerF32::new(48_000.0, 48_000.0);
    let mut drift_loop = ClockDriftLoop::for_audio_48k(48_000.0);
    let mut dnr = WienerDnr::new(WienerDnrConfig::default());
    let mut cw_tx = CwModulator::standard(12_000.0, 20.0);
    let mut fm_tx = FmModulator::nfm(48_000.0);
    let mut am_tx = AmModulator::standard(48_000.0);
    let mut ssb_tx = SsbModulator::new(Sideband::Usb);
    let mut tx_iq = vec![Complex32::new(0.0, 0.0); BLOCK];

    let mut audio_a = vec![0.0_f32; BLOCK];
    let mut audio_b = vec![0.0_f32; BLOCK];
    let mut audio_c = vec![0.0_f32; BLOCK];

    // Warm up one cycle outside measurement to confirm allocator counter itself works.
    assert!(
        count_allocs(|| {
            let v = vec![0_u8; 32];
            std::hint::black_box(&v);
        }) > 0
    );

    // Hot path: 200 full iterations must perform strictly 0 heap allocations.
    let allocs = count_allocs(|| {
        for iter in 0..200_u64 {
            assert!(tx.push_slice(&source, 145_775_000, 2_048_000, iter * 1000));
            let mut blk = rx.try_pop().expect("pooled block");

            nco.mix_in_place(&mut blk.samples);
            let _ = spectrum.process_waterfall_row(&blk.samples, &mut waterfall_row);
            let _ = spectrum.noise_floor_dbfs();
            let _ = cascade.process(&blk.samples, &mut decimated);

            let _ = nfm.process(&blk.samples, &mut audio_a);
            let _ = wfm.process(&blk.samples, &mut audio_b);
            let _ = am.process(&blk.samples, &mut audio_b);
            let _ = ssb.process(&blk.samples, &mut audio_b);
            let _ = cw.process(&blk.samples, &mut audio_b);

            let _ = resampler.process_with_loop(&audio_a, &mut audio_b, &mut drift_loop, 0.25);
            let _ = dnr.process(&audio_b, &mut audio_c);
            let _ = classify_signal(&blk.samples, &waterfall_row, 48_000.0);
            let _ = cw_tx.process_key(iter.is_multiple_of(2), &mut tx_iq);
            let _ = fm_tx.process(&audio_c, &mut tx_iq);
            let _ = am_tx.process(&audio_c, &mut tx_iq);
            let _ = ssb_tx.process(&audio_c, &mut tx_iq);

            rx.release(blk);
        }
    });

    assert_eq!(
        allocs, 0,
        "expected 0 heap allocations in hot path, got {allocs}"
    );
    assert_eq!(tx.dropped_blocks(), 0);
}

#[test]
fn hot_path_dsp_non_finite_and_single_sample_zero_alloc() {
    const N: usize = 64;

    let bad_iq = [
        Complex32::new(f32::NAN, 0.0),
        Complex32::new(f32::INFINITY, f32::NEG_INFINITY),
        Complex32::new(f32::MAX, -f32::MAX),
        Complex32::new(f32::from_bits(1), -f32::MIN_POSITIVE),
    ];
    let bad_audio = [f32::NAN, f32::INFINITY, f32::MAX, f32::from_bits(1)];

    let mut nco = Nco::new(f32::MAX, 48_000.0);
    let mut spectrum = SpectrumEngine::new(SpectrumConfig {
        fft_size: N,
        window: WindowType::Hann,
        avg_alpha: 0.7,
        offset_db: 0.0,
    });
    let mut cascade = HalfBandCascade::new(2, HalfBandOrder::Fast15, N);
    let mut nfm = NfmDemod::new(NfmConfig::standard(48_000.0));
    let mut wfm = WfmDemod::broadcast_eu(240_000.0);
    let mut am_env = AmDemod::new(48_000.0, 4_000.0, AmMode::Envelope);
    let mut am_sam = AmDemod::new(48_000.0, 4_000.0, AmMode::Synchronous);
    let mut ssb = SsbDemod::new(12_000.0, Sideband::Usb, 3_000.0);
    let mut cw = CwDemod::new(12_000.0, 700.0, 400.0);
    let mut rs_f = FarrowResamplerF32::new(48_000.0, 48_000.0);
    let mut rs_c = FarrowResamplerC32::new(48_000.0, 48_000.0);
    let mut drift_loop = ClockDriftLoop::for_audio_48k(48_000.0);
    let mut dnr = WienerDnr::new(WienerDnrConfig {
        fft_size: 128,
        ..WienerDnrConfig::default()
    });
    let mut cw_tx = CwModulator::standard(12_000.0, 20.0);
    let mut fm_tx = FmModulator::nfm(48_000.0);
    let mut am_tx = AmModulator::standard(48_000.0);
    let mut ssb_tx = SsbModulator::new(Sideband::Lsb);

    let mut iq_work = [Complex32::new(0.0, 0.0); 4];
    let mut iq_out = [Complex32::new(0.0, 0.0); 4];
    let mut aud_out = [0.0_f32; 4];
    let mut dnr_out = [0.0_f32; 4];

    let allocs = count_allocs(|| {
        for _ in 0..32 {
            iq_work.copy_from_slice(&bad_iq);
            nco.mix_in_place(&mut iq_work);
            let _ = identify_with_spectrum(&iq_work, 48_000.0, &mut spectrum);
            let _ = cascade.process(&iq_work[..1], &mut iq_out[..1]);
            let _ = nfm.process(&iq_work, &mut aud_out);
            let _ = wfm.process(&iq_work, &mut aud_out);
            let _ = am_env.process(&iq_work, &mut aud_out);
            let _ = am_sam.process(&iq_work, &mut aud_out);
            let _ = ssb.process(&iq_work, &mut aud_out);
            let _ = cw.process(&iq_work, &mut aud_out);
            let _ = rs_f.process_with_loop(&bad_audio, &mut aud_out, &mut drift_loop, f64::NAN);
            let _ = rs_c.process(&iq_work, &mut iq_out);
            let _ = dnr.process(&bad_audio, &mut dnr_out);
            let _ = cw_tx.process_key(true, &mut iq_out[..1]);
            let _ = fm_tx.process(&bad_audio, &mut iq_out);
            let _ = am_tx.process(&bad_audio, &mut iq_out);
            let _ = ssb_tx.process(&bad_audio, &mut iq_out);
        }
    });

    assert_eq!(
        allocs, 0,
        "expected 0 heap allocations on non-finite/1-sample path, got {allocs}"
    );
}
