//! Focused hardening and end-to-end integration tests for `cq-engine`:
//! - `SigMF` v1.0.0 pre-trigger `InstantReplayBuffer` wraparound, boundaries, and metadata
//! - `WatchMachine` `SatPass` preemption, exact 30 s UI warning hook, and clean resume
//! - `TxPipeline` 500 ms dead-man's switch, TOT boundary, and `TxSafetyInterlock` ITU-R1 ES limits
//! - SGP4 Doppler continuity, TLE parsing & disk cache round-trip
//! - `AudioRecorder` / `WavWriter` and `MultiVfoChannelizer` edge cases

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use cq_dsp::IqBlock;
use cq_engine::{
    generate_doppler_schedule, predict_passes, within_usable_passband, ArbiterError, AudioFormat,
    AudioRecorder, ChannelizerError, DeviceArbiter, DopplerSchedule, InstantReplayBuffer,
    InstantReplayConfig, JsonlEventLog, MemoryEventLog, MultiVfoChannelizer, ObserverLocation,
    OrbitError, PassWindow, RecorderError, ReplayError, Tle, TleDiskCache, TxPipeline,
    TxPipelineError, TxPipelineState, VfoChannelConfig, VfoSlice, WatchConfig, WatchError,
    WatchEvent, WatchEventKind, WatchMachine, WatchState, WavWriter, DEFAULT_SAT_PRE_WARN_SECS,
    MAX_REPLAY_DURATION_SECS, MIN_REPLAY_DURATION_SECS,
};
use cq_hw::{HwError, SdrBackend, SigMfDataType, SigMfMeta, SigMfSource};
use cq_protocol::{DeviceInfo, DeviceRole, ItuRegion, LeasePriority};
use num_complex::Complex32;

static TEMP_SEQ: AtomicUsize = AtomicUsize::new(0);

struct TempPaths {
    paths: Vec<PathBuf>,
}

impl TempPaths {
    fn new() -> Self {
        Self { paths: Vec::new() }
    }

    fn alloc(&mut self, prefix: &str, ext: &str) -> PathBuf {
        let id = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let name = if ext.is_empty() {
            format!("cq-engine-e2e-{prefix}-{}-{id}", std::process::id())
        } else {
            format!("cq-engine-e2e-{prefix}-{}-{id}.{ext}", std::process::id())
        };
        let path = std::env::temp_dir().join(name);
        let _ = fs::remove_file(&path);
        self.paths.push(path.clone());
        path
    }

    fn track(&mut self, path: PathBuf) {
        self.paths.push(path);
    }
}

impl Drop for TempPaths {
    fn drop(&mut self) {
        for p in &self.paths {
            if p.is_dir() {
                let _ = fs::remove_dir_all(p);
            } else {
                let _ = fs::remove_file(p);
            }
        }
    }
}

fn sim_rx_device(id: &str) -> DeviceInfo {
    DeviceInfo {
        id: id.to_string(),
        label: "Sim RX".to_string(),
        driver: "sim".to_string(),
        min_freq_hz: 100_000,
        max_freq_hz: 1_800_000_000,
        max_sample_rate_hz: 2_400_000,
        role: DeviceRole::Sentinel,
        can_tx: false,
    }
}

fn sim_tx_device(id: &str) -> DeviceInfo {
    DeviceInfo {
        id: id.to_string(),
        label: "Sim TX".to_string(),
        driver: "sim".to_string(),
        min_freq_hz: 100_000,
        max_freq_hz: 6_000_000_000,
        max_sample_rate_hz: 20_000_000,
        role: DeviceRole::Shared,
        can_tx: true,
    }
}

fn tle_checksum(prefix: &str) -> u8 {
    let sum: u32 = prefix
        .bytes()
        .map(|b| match b {
            b'0'..=b'9' => u32::from(b - b'0'),
            b'-' => 1,
            _ => 0,
        })
        .sum();
    (sum % 10) as u8
}

fn with_checksum(line: &str) -> String {
    let prefix = &line[..68];
    format!("{prefix}{}", tle_checksum(prefix))
}

fn sample_iss_tle() -> Tle {
    let l1 = with_checksum("1 25544U 98067A   24001.50000000  .00016717  00000+0  30000-3 0  9992");
    let l2 = with_checksum("2 25544  51.6416 247.4627 0006703 130.5360 325.0288 15.49815350432100");
    Tle::parse(&format!("ISS (ZARYA)\n{l1}\n{l2}")).expect("parse ISS TLE")
}

// ---------------------------------------------------------------------------
// SigMF v1.0.0 InstantReplayBuffer tests
// ---------------------------------------------------------------------------

#[test]
fn replay_duration_and_memory_cap_boundaries() {
    assert_eq!(
        InstantReplayBuffer::new(InstantReplayConfig::new(
            MIN_REPLAY_DURATION_SECS - 1,
            100,
            145_775_000,
            SigMfDataType::Cf32Le,
        ))
        .err(),
        Some(ReplayError::InvalidDurationSecs(14))
    );
    assert_eq!(
        InstantReplayBuffer::new(InstantReplayConfig::new(
            MAX_REPLAY_DURATION_SECS + 1,
            100,
            145_775_000,
            SigMfDataType::Cf32Le,
        ))
        .err(),
        Some(ReplayError::InvalidDurationSecs(61))
    );
    assert_eq!(
        InstantReplayBuffer::new(InstantReplayConfig::new(
            MIN_REPLAY_DURATION_SECS,
            0,
            145_775_000,
            SigMfDataType::Cf32Le,
        ))
        .err(),
        Some(ReplayError::InvalidSampleRate(0))
    );

    // Exact minimum and maximum durations succeed.
    let min_buf = InstantReplayBuffer::new(InstantReplayConfig::new(
        MIN_REPLAY_DURATION_SECS,
        100,
        145_775_000,
        SigMfDataType::Cf32Le,
    ))
    .expect("min duration");
    assert_eq!(min_buf.capacity_samples(), 1500);
    assert_eq!(min_buf.capacity_bytes(), 1500 * 8);

    let max_buf = InstantReplayBuffer::new(InstantReplayConfig::new(
        MAX_REPLAY_DURATION_SECS,
        10,
        145_775_000,
        SigMfDataType::Cu8,
    ))
    .expect("max duration");
    assert_eq!(max_buf.capacity_samples(), 600);
    assert_eq!(max_buf.capacity_bytes(), 600 * 2);

    // Exact memory cap boundary: required == max succeeds; required - 1 fails.
    let mut exact = InstantReplayConfig::new(15, 100, 145_775_000, SigMfDataType::Ci16Le);
    exact.max_bytes = 15 * 100 * 4;
    assert!(InstantReplayBuffer::new(exact.clone()).is_ok());
    exact.max_bytes -= 1;
    assert_eq!(
        InstantReplayBuffer::new(exact).err(),
        Some(ReplayError::MemoryCapExceeded {
            required_bytes: 6000,
            max_bytes: 5999,
        })
    );

    // Empty dump and clear() reset state cleanly.
    let mut temps = TempPaths::new();
    let stem = temps.alloc("empty-replay", "");
    let mut buf = InstantReplayBuffer::new(InstantReplayConfig::new(
        15,
        100,
        145_775_000,
        SigMfDataType::Cf32Le,
    ))
    .expect("buf");
    assert_eq!(
        buf.dump_last(&stem, 5.0, Some("empty")),
        Err(ReplayError::EmptyBuffer)
    );
    buf.push_samples(&[Complex32::new(0.25, -0.25); 50]);
    assert_eq!(buf.buffered_samples(), 50);
    assert!((buf.buffered_duration_secs() - 0.5).abs() < 1.0e-9);
    buf.clear();
    assert_eq!(buf.buffered_samples(), 0);
    assert!((buf.buffered_duration_secs() - 0.0).abs() < 1.0e-9);
    assert_eq!(
        buf.dump_last(&stem, 1.0, None),
        Err(ReplayError::EmptyBuffer)
    );
}

#[test]
fn replay_wraparound_multi_chunk_and_sigmf_metadata_all_datatypes() {
    let mut temps = TempPaths::new();
    let sr = 100_u32;
    let duration_secs = 15_u32;
    let cap = (sr * duration_secs) as usize; // 1500 samples (> 1024 chunk size)

    for (datatype, tol) in [
        (SigMfDataType::Cf32Le, 1.0e-6_f32),
        (SigMfDataType::Cu8, 0.01_f32),
        (SigMfDataType::Ci16Le, 1.0e-4_f32),
    ] {
        let mut buf = InstantReplayBuffer::new(InstantReplayConfig::new(
            duration_secs,
            sr,
            145_700_000,
            datatype,
        ))
        .expect("replay buffer");

        // Push 3750 samples (2.5x capacity) in blocks; update LO frequency on last block.
        let total = 3750_usize;
        let expected: Vec<Complex32> = (0..total)
            .map(|i| {
                let re = ((i as f32 * 0.013).sin() * 0.85).clamp(-0.95, 0.95);
                let im = ((i as f32 * 0.021).cos() * 0.85).clamp(-0.95, 0.95);
                Complex32::new(re, im)
            })
            .collect();

        let mut offset = 0usize;
        let mut seq = 0u64;
        while offset < total {
            let end = (offset + 600).min(total);
            let freq = if end == total {
                145_775_000
            } else {
                145_700_000
            };
            let block = IqBlock::new(expected[offset..end].to_vec(), freq, sr, 0, seq, false);
            buf.push_block(&block);
            offset = end;
            seq += 1;
        }

        assert_eq!(buf.buffered_samples(), cap);
        assert_eq!(buf.total_samples_pushed(), total as u64);
        assert!((buf.buffered_duration_secs() - 15.0).abs() < 1.0e-9);

        // Dump 12.0 s (1200 samples > 1024 internal chunk size, spanning ring wraparound seam).
        let stem = temps.alloc(&format!("wrap-{}", datatype.as_str()), "");
        let summary = buf
            .dump_last(&stem, 12.0, Some("wrap-trigger"))
            .expect("dump wrapped window");
        temps.track(PathBuf::from(&summary.meta_path));
        temps.track(PathBuf::from(&summary.data_path));

        assert_eq!(summary.samples_written, 1200);
        assert_eq!(summary.duration_ms, 12_000);
        assert_eq!(summary.center_freq_hz, 145_775_000);
        assert_eq!(summary.sample_rate_hz, sr);
        assert_eq!(summary.datatype, datatype);

        // Verify .sigmf-data exact byte length.
        let data_len = fs::metadata(&summary.data_path)
            .expect("data metadata")
            .len();
        assert_eq!(data_len, 1200 * datatype.bytes_per_sample() as u64);

        // Verify .sigmf-meta JSON schema and fields.
        let meta_json = fs::read_to_string(&summary.meta_path).expect("read meta");
        let meta = SigMfMeta::from_json_str(&meta_json).expect("valid SigMF v1.0.0 meta");
        assert_eq!(meta.global.version, "1.0.0");
        assert_eq!(meta.global.datatype, datatype.as_str());
        assert_eq!(meta.global.sample_rate, Some(f64::from(sr)));
        assert_eq!(meta.global.num_channels, Some(1));
        assert_eq!(meta.global.author.as_deref(), Some("cq-engine"));
        assert!(meta
            .global
            .description
            .as_deref()
            .is_some_and(|d| d.contains("15s window")));
        assert_eq!(meta.captures.len(), 1);
        assert_eq!(meta.captures[0].sample_start, 0);
        assert_eq!(meta.captures[0].frequency, Some(145_775_000.0));
        assert_eq!(meta.annotations.len(), 1);
        let ann = &meta.annotations[0];
        assert_eq!(ann.sample_start, 0);
        assert_eq!(ann.sample_count, Some(1200));
        assert_eq!(ann.freq_lower_edge, Some(145_775_000.0 - 50.0));
        assert_eq!(ann.freq_upper_edge, Some(145_775_000.0 + 50.0));
        assert_eq!(ann.label.as_deref(), Some("wrap-trigger"));
        assert_eq!(
            ann.comment.as_deref(),
            Some("pre-trigger instant replay capture")
        );

        // Reopen and verify decoded IQ matches the exact trailing 1200 samples.
        let mut src = SigMfSource::open(&stem).expect("reopen SigMF");
        let block = src.read_block(1200).expect("read back");
        assert_eq!(block.samples.len(), 1200);
        let tail = &expected[total - 1200..];
        for (idx, (got, exp)) in block.samples.iter().zip(tail.iter()).enumerate() {
            assert!(
                (got.re - exp.re).abs() <= tol && (got.im - exp.im).abs() <= tol,
                "{datatype:?} mismatch at {idx}: got {got:?}, expected {exp:?}"
            );
        }
    }
}

#[test]
fn replay_dump_clamping_non_positive_and_no_annotation() {
    let mut temps = TempPaths::new();
    let mut buf = InstantReplayBuffer::new(InstantReplayConfig::new(
        15,
        100,
        435_000_000,
        SigMfDataType::Cf32Le,
    ))
    .expect("buf");
    let input: Vec<Complex32> = (0..250).map(|i| Complex32::new(i as f32, 0.0)).collect();
    buf.push_samples(&input);

    // Oversized request clamps to buffered sample count (250).
    for (tag, secs) in [
        ("over", 99.0),
        ("zero", 0.0),
        ("neg", -3.0),
        ("nan", f64::NAN),
        ("inf", f64::INFINITY),
    ] {
        let stem = temps.alloc(tag, "");
        let summary = buf.dump_last(&stem, secs, None).expect("dump");
        temps.track(PathBuf::from(&summary.meta_path));
        temps.track(PathBuf::from(&summary.data_path));
        assert_eq!(summary.samples_written, 250, "case {tag}");
        assert_eq!(summary.duration_ms, 2500, "case {tag}");

        let meta_json = fs::read_to_string(&summary.meta_path).expect("read meta");
        let meta = SigMfMeta::from_json_str(&meta_json).expect("meta");
        assert!(meta.annotations.is_empty(), "case {tag}");
    }
}

// ---------------------------------------------------------------------------
// WatchMachine preemption, 30 s UI warning hook, and clean resume tests
// ---------------------------------------------------------------------------

fn sample_pass(name: &str, norad_id: u32, aos: f64, los: f64, downlink_freq_hz: f64) -> PassWindow {
    PassWindow {
        name: name.to_string(),
        norad_id,
        aos_unix_s: aos,
        tca_unix_s: 0.5 * (aos + los),
        los_unix_s: los,
        max_elevation_deg: 60.0,
        aos_azimuth_deg: 185.0,
        los_azimuth_deg: 355.0,
        downlink_freq_hz,
    }
}

#[test]
fn watch_prewarn_exact_boundary_and_deduplication() {
    let mut arb = DeviceArbiter::new();
    arb.register_device(sim_rx_device("sdr:0"));

    let hook_calls: Arc<Mutex<Vec<(u32, f64)>>> = Arc::new(Mutex::new(Vec::new()));
    let hook_ref = Arc::clone(&hook_calls);

    let cfg = WatchConfig::new("sdr:0", ItuRegion::ItuR1Es, 145_700_000);
    assert!((cfg.sat_pre_warn_secs - DEFAULT_SAT_PRE_WARN_SECS).abs() < 1.0e-9);
    let mut watch = WatchMachine::new(cfg)
        .expect("watch")
        .with_ui_warn_hook(Box::new(move |pass, dt| {
            hook_ref.lock().expect("lock").push((pass.norad_id, dt));
        }))
        .with_event_log(Box::new(MemoryEventLog::new()));

    // Supply passes out of order; WatchMachine must sort them by AOS.
    watch.set_scheduled_passes(vec![
        sample_pass("ISS", 25544, 2_000.0, 2_600.0, 145_800_000.0),
        sample_pass("METEOR-M2 4", 59051, 1_000.0, 1_500.0, 137_900_000.0),
    ]);

    watch.start(&mut arb, 900.0).expect("start");
    assert!(matches!(watch.state(), WatchState::Scanning { .. }));

    // Just outside 30 s window: no warning.
    assert_eq!(
        watch.tick(&mut arb, 969.999).expect("tick before"),
        [] as [WatchEvent; 0]
    );
    assert!(matches!(watch.state(), WatchState::Scanning { .. }));
    assert!(hook_calls.lock().expect("lock").is_empty());

    // Exact 30 s boundary: triggers warning hook once.
    let warn_evs = watch.tick(&mut arb, 970.0).expect("tick exact 30s");
    assert_eq!(warn_evs.len(), 1);
    assert!(matches!(
        warn_evs[0].event,
        WatchEventKind::SatPreWarn {
            norad_id: 59051,
            ..
        }
    ));
    let calls = hook_calls.lock().expect("lock");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, 59051);
    assert!((calls[0].1 - 30.0).abs() < 1.0e-9);
    drop(calls);

    // Later inside pre-warn window: updates countdown without duplicate hook/event.
    assert_eq!(
        watch.tick(&mut arb, 985.0).expect("tick dedup"),
        [] as [WatchEvent; 0]
    );
    match watch.state() {
        WatchState::SatPreWarn {
            seconds_until_aos, ..
        } => assert!((*seconds_until_aos - 15.0).abs() < 1.0e-9),
        other => panic!("expected SatPreWarn, got {other:?}"),
    }
    assert_eq!(hook_calls.lock().expect("lock").len(), 1);

    // AOS preempts IdleScan lease.
    let aos_evs = watch.tick(&mut arb, 1_000.0).expect("tick aos");
    assert_eq!(aos_evs.len(), 1);
    assert_eq!(
        arb.active_lease("sdr:0").expect("lease").priority,
        LeasePriority::SatPass
    );
    assert_eq!(
        arb.active_lease("sdr:0").expect("lease").center_freq_hz,
        137_900_000
    );

    // Just before LOS: remains active.
    assert_eq!(
        watch.tick(&mut arb, 1_499.999).expect("tick mid"),
        [] as [WatchEvent; 0]
    );
    assert!(matches!(watch.state(), WatchState::SatPassActive { .. }));

    // Exact LOS: restores IdleScan lease and frequency.
    let los_evs = watch.tick(&mut arb, 1_500.0).expect("tick los");
    assert_eq!(los_evs.len(), 1);
    assert!(matches!(
        los_evs[0].event,
        WatchEventKind::SatPassCompleted {
            norad_id: 59051,
            restored_center_freq_hz: 145_700_000,
            ..
        }
    ));
    let restored = arb.active_lease("sdr:0").expect("restored lease");
    assert_eq!(restored.priority, LeasePriority::IdleScan);
    assert_eq!(restored.center_freq_hz, 145_700_000);

    // Second pass gets its own 30 s warning.
    let warn2 = watch.tick(&mut arb, 1_975.0).expect("tick warn2");
    assert_eq!(warn2.len(), 1);
    assert!(matches!(
        warn2[0].event,
        WatchEventKind::SatPreWarn {
            norad_id: 25544,
            ..
        }
    ));
    assert_eq!(hook_calls.lock().expect("lock").len(), 2);
}

#[test]
fn watch_preempts_ui_respects_tx_priority_and_stops_cleanly() {
    let mut arb = DeviceArbiter::new();
    arb.register_device(sim_tx_device("sdr:tx"));

    let mut watch = WatchMachine::new(WatchConfig::new("sdr:tx", ItuRegion::ItuR1Es, 145_700_000))
        .expect("watch");
    watch.set_scheduled_passes(vec![PassWindow {
        name: "NOAA 19".to_string(),
        norad_id: 33591,
        aos_unix_s: 500.0,
        tca_unix_s: 700.0,
        los_unix_s: 900.0,
        max_elevation_deg: 40.0,
        aos_azimuth_deg: 190.0,
        los_azimuth_deg: 10.0,
        downlink_freq_hz: 137_100_000.0,
    }]);

    // External UI acquires lease; direct SatPass entry must preempt it and record owner.
    arb.acquire_lease(
        "sdr:tx",
        "studio-ui",
        LeasePriority::Ui,
        144_800_000,
        2_048_000,
    )
    .expect("ui lease");
    let evs = watch.tick(&mut arb, 500.0).expect("preempt ui");
    assert_eq!(evs.len(), 1);
    assert!(matches!(
        evs[0].event,
        WatchEventKind::SatPassPreempted {
            norad_id: 33591,
            preempted_owner: Some(ref owner),
            ..
        } if owner == "studio-ui"
    ));

    // Active TX lease outranks SatPass: watch must fail cleanly without stealing it.
    let (tx_lease, _) = arb
        .acquire_lease(
            "sdr:tx",
            "tx-pipeline",
            LeasePriority::Tx,
            145_775_000,
            2_000_000,
        )
        .expect("tx preempts sat");
    watch.stop(&mut arb, 510.0).expect("stop");
    let denied = watch.tick(&mut arb, 520.0);
    assert!(matches!(
        denied,
        Err(WatchError::Arbiter(ArbiterError::LeaseDenied {
            held_priority: LeasePriority::Tx,
            ..
        }))
    ));
    assert_eq!(watch.state(), &WatchState::Idle);
    assert_eq!(
        arb.active_lease("sdr:tx").expect("tx still held").lease_id,
        tx_lease.lease_id
    );

    // Once TX finishes, watch acquires the active pass cleanly and stop() releases it.
    assert!(arb.release_lease("sdr:tx", tx_lease.lease_id));
    let resumed = watch.tick(&mut arb, 530.0).expect("acquire after tx");
    assert_eq!(resumed.len(), 1);
    assert_eq!(
        arb.active_lease("sdr:tx").expect("sat lease").priority,
        LeasePriority::SatPass
    );
    watch.stop(&mut arb, 540.0).expect("stop during pass");
    assert!(arb.active_lease("sdr:tx").is_none());
    assert_eq!(watch.state(), &WatchState::Idle);
}

#[test]
fn watch_back_to_back_passes_and_jsonl_append() {
    let mut temps = TempPaths::new();
    let log_path = temps.alloc("watch-append", "jsonl");

    let mut arb = DeviceArbiter::new();
    arb.register_device(sim_rx_device("sdr:0"));

    // First session writes 2 lines (Started + Stopped).
    {
        let mut w1 = WatchMachine::new(WatchConfig::new("sdr:0", ItuRegion::ItuR1Es, 145_700_000))
            .expect("w1")
            .with_event_log(Box::new(JsonlEventLog::open(&log_path).expect("open log")));
        w1.start(&mut arb, 10.0).expect("start1");
        w1.stop(&mut arb, 20.0).expect("stop1");
    }

    // Second session appends back-to-back pass transition events without overwriting.
    let hook_count = Arc::new(Mutex::new(0usize));
    let hook_ref = Arc::clone(&hook_count);
    {
        let mut w2 = WatchMachine::new(WatchConfig::new("sdr:0", ItuRegion::ItuR1Es, 145_700_000))
            .expect("w2")
            .with_ui_warn_hook(Box::new(move |_p, _dt| {
                *hook_ref.lock().expect("lock") += 1;
            }))
            .with_event_log(Box::new(
                JsonlEventLog::open(&log_path).expect("reopen log"),
            ));
        w2.set_scheduled_passes(vec![
            PassWindow {
                name: "SAT-A".to_string(),
                norad_id: 10001,
                aos_unix_s: 100.0,
                tca_unix_s: 150.0,
                los_unix_s: 200.0,
                max_elevation_deg: 55.0,
                aos_azimuth_deg: 180.0,
                los_azimuth_deg: 0.0,
                downlink_freq_hz: 137_100_000.0,
            },
            PassWindow {
                name: "SAT-A".to_string(),
                norad_id: 10001,
                aos_unix_s: 200.0,
                tca_unix_s: 250.0,
                los_unix_s: 300.0,
                max_elevation_deg: 65.0,
                aos_azimuth_deg: 190.0,
                los_azimuth_deg: 10.0,
                downlink_freq_hz: 137_900_000.0,
            },
        ]);
        w2.start(&mut arb, 50.0).expect("start2");
        w2.tick(&mut arb, 100.0).expect("pass1 aos");
        let handoff = w2.tick(&mut arb, 200.0).expect("back-to-back handoff");
        assert_eq!(handoff.len(), 2);
        assert!(matches!(
            handoff[0].event,
            WatchEventKind::SatPassCompleted {
                norad_id: 10001,
                ..
            }
        ));
        assert!(matches!(
            handoff[1].event,
            WatchEventKind::SatPassPreempted {
                norad_id: 10001,
                downlink_freq_hz,
                ..
            } if (downlink_freq_hz - 137_900_000.0).abs() < 1.0
        ));
        assert_eq!(
            arb.active_lease("sdr:0").expect("lease").center_freq_hz,
            137_900_000
        );
        let done = w2.tick(&mut arb, 300.0).expect("pass2 los");
        assert_eq!(done.len(), 1);
        assert!(matches!(
            done[0].event,
            WatchEventKind::SatPassCompleted {
                norad_id: 10001,
                ..
            }
        ));
        w2.stop(&mut arb, 310.0).expect("stop2");
    }

    // 2 (session 1) + 1 (start2) + 1 (pass1 aos) + 2 (handoff) + 1 (pass2 los) + 1 (stop2) = 8.
    let parsed: Vec<WatchEvent> = fs::read_to_string(&log_path)
        .expect("read jsonl")
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid WatchEvent"))
        .collect();
    assert_eq!(parsed.len(), 8);
}

// ---------------------------------------------------------------------------
// TxPipeline & TxSafetyInterlock ITU-R1 ES boundary tests
// ---------------------------------------------------------------------------

#[test]
fn tx_interlock_itu_r1_es_exact_band_boundaries() {
    let mut tx = TxPipeline::new(ItuRegion::ItuR1Es);

    // Legal band edges (inclusive).
    for legal_hz in [
        7_000_000_u64,
        7_074_000,
        7_200_000,
        144_000_000,
        145_775_000,
        146_000_000,
        430_000_000,
        438_800_000,
        440_000_000,
    ] {
        assert!(
            tx.arm(legal_hz).is_ok(),
            "expected ItuR1Es to allow {legal_hz} Hz"
        );
        assert_eq!(tx.state(), TxPipelineState::Armed { freq_hz: legal_hz });
    }

    // Keep last valid armed frequency when rejecting an out-of-band arm() attempt.
    tx.arm(145_775_000).expect("arm legal");

    for forbidden_hz in [
        0_u64,
        1_809_999,
        5_000_000,
        6_999_999,
        7_200_001,
        7_250_000,
        108_000_000,
        143_999_999,
        146_000_001,
        146_500_000,
        146_520_000,
        429_999_999,
        440_000_001,
        2_450_000_000,
    ] {
        assert_eq!(
            tx.arm(forbidden_hz),
            Err(TxPipelineError::Safety(HwError::TxOutOfBand {
                region: ItuRegion::ItuR1Es,
                freq_hz: forbidden_hz,
            })),
            "expected ItuR1Es to reject {forbidden_hz} Hz"
        );
        assert_eq!(
            tx.state(),
            TxPipelineState::Armed {
                freq_hz: 145_775_000
            }
        );
    }
}

#[test]
fn tx_pipeline_deadman_500ms_exact_boundary_and_recovery() {
    let mut arb = DeviceArbiter::new();
    arb.register_device(sim_tx_device("tx:0"));

    let mut tx = TxPipeline::new(ItuRegion::ItuR1Es);
    assert_eq!(tx.interlock().region(), ItuRegion::ItuR1Es);
    assert_eq!(tx.interlock().deadman_timeout_ms(), 500);

    // Invalid state transitions while Disarmed / Armed.
    assert_eq!(tx.heartbeat(0), Err(TxPipelineError::NotTransmitting));
    assert_eq!(tx.check_limits(0), Err(TxPipelineError::NotTransmitting));
    assert_eq!(tx.start_tx(0, None), Err(TxPipelineError::NotArmed));

    tx.arm(144_000_000).expect("arm 2m low edge");
    assert_eq!(tx.heartbeat(0), Err(TxPipelineError::NotTransmitting));
    assert_eq!(tx.check_limits(0), Err(TxPipelineError::NotTransmitting));

    // Exact 500 ms idle passes; 501 ms idle aborts.
    tx.start_tx(10_000, Some((&mut arb, "tx:0", 2_000_000)))
        .expect("start tx");
    assert!(tx.check_limits(10_500).is_ok());
    assert!(tx.heartbeat(10_500).is_ok());
    assert_eq!(
        tx.heartbeat(11_001),
        Err(TxPipelineError::Safety(HwError::DeadmanExpired {
            idle_ms: 501,
            timeout_ms: 500,
        }))
    );
    assert_eq!(tx.state(), TxPipelineState::Aborted);
    assert!(tx
        .abort_reason()
        .is_some_and(|r| r.contains("dead-man's switch")));

    // Post-abort transitions remain locked until stopped/re-armed.
    assert_eq!(tx.heartbeat(11_100), Err(TxPipelineError::NotTransmitting));
    assert_eq!(
        tx.check_limits(11_100),
        Err(TxPipelineError::NotTransmitting)
    );
    assert_eq!(tx.start_tx(11_100, None), Err(TxPipelineError::NotArmed));

    // Stop releases the arbiter TX lease even from Aborted state.
    tx.stop(Some(&mut arb));
    assert_eq!(tx.state(), TxPipelineState::Disarmed);
    assert!(arb.active_lease("tx:0").is_none());

    // Re-arm clears abort_reason and allows a clean TX cycle.
    tx.arm(7_200_000).expect("re-arm 40m high edge");
    assert!(tx.abort_reason().is_none());
    tx.start_tx(20_000, None).expect("restart tx");
    assert!(tx.heartbeat(20_250).is_ok());
    tx.stop(None);
    assert_eq!(tx.state(), TxPipelineState::Disarmed);
}

#[test]
fn tx_pipeline_tot_exact_180s_boundary() {
    let mut tx = TxPipeline::new(ItuRegion::ItuR1Es);
    tx.arm(7_000_000).expect("arm 40m low edge");
    tx.start_tx(0, None).expect("start");
    for t in (400..=179_600).step_by(400) {
        tx.heartbeat(t).expect("hb within 500ms");
    }
    assert!(tx.check_limits(179_999).is_ok());
    assert_eq!(
        tx.check_limits(180_000),
        Err(TxPipelineError::Safety(HwError::TxTimeoutExceeded {
            elapsed_secs: 180,
            max_secs: 180,
        }))
    );
    assert_eq!(tx.state(), TxPipelineState::Aborted);
    assert!(tx.abort_reason().is_some_and(|r| r.contains("time-out")));
}

// ---------------------------------------------------------------------------
// SGP4 Doppler continuity, TLE parsing, and cache round-trip tests
// ---------------------------------------------------------------------------

#[test]
fn sgp4_tle_parsing_and_invalid_window_errors() {
    let l1 = with_checksum("1 25544U 98067A   24001.50000000  .00016717  00000+0  30000-3 0  9992");
    let l2 = with_checksum("2 25544  51.6416 247.4627 0006703 130.5360 325.0288 15.49815350432100");

    // 2-line TLE defaults name to UNKNOWN.
    let two_line = Tle::parse(&format!("{l1}\n{l2}")).expect("2-line TLE");
    assert_eq!(two_line.name, "UNKNOWN");
    assert_eq!(two_line.norad_id, 25544);

    // Line-count, length, prefix, and checksum failures.
    assert!(matches!(
        Tle::parse(&l1),
        Err(OrbitError::ParseField {
            field: "tle_lines",
            ..
        })
    ));
    assert!(matches!(
        Tle::parse("1 short\n2 short"),
        Err(OrbitError::InvalidLineLength { line: 1 })
    ));
    let wrong_prefix = format!("2{}", &l1[1..]);
    assert!(matches!(
        Tle::parse(&format!("{wrong_prefix}\n{l2}")),
        Err(OrbitError::InvalidLinePrefix { line: 1 })
    ));
    let non_digit_cs = format!("{}X", &l1[..68]);
    assert!(matches!(
        Tle::parse(&format!("{non_digit_cs}\n{l2}")),
        Err(OrbitError::BadChecksum {
            line: 1,
            actual: 255,
            ..
        })
    ));
    let bad_cs_l1 = format!("{}{}", &l1[..68], (tle_checksum(&l1[..68]) + 3) % 10);
    assert!(matches!(
        Tle::parse(&format!("{bad_cs_l1}\n{l2}")),
        Err(OrbitError::BadChecksum { line: 1, .. })
    ));

    // Invalid time windows.
    let madrid = ObserverLocation {
        lat_deg: 40.4168,
        lon_deg: -3.7038,
        alt_m: 667.0,
    };
    let t0 = two_line.epoch_unix_s;
    assert_eq!(
        predict_passes(&two_line, madrid, t0, t0, 10.0, 5.0, 145_800_000.0).err(),
        Some(OrbitError::InvalidWindow)
    );
    assert_eq!(
        predict_passes(&two_line, madrid, t0, t0 + 100.0, 0.0, 5.0, 145_800_000.0).err(),
        Some(OrbitError::InvalidWindow)
    );
    assert_eq!(
        generate_doppler_schedule(&two_line, madrid, 145_800_000.0, t0 + 10.0, t0, 1.0).err(),
        Some(OrbitError::InvalidWindow)
    );
    assert_eq!(
        generate_doppler_schedule(&two_line, madrid, 145_800_000.0, t0, t0 + 10.0, f64::NAN).err(),
        Some(OrbitError::InvalidWindow)
    );
}

#[test]
fn sgp4_doppler_continuity_sub_hz_and_interpolation_accuracy() {
    let tle = sample_iss_tle();
    let madrid = ObserverLocation {
        lat_deg: 40.4168,
        lon_deg: -3.7038,
        alt_m: 667.0,
    };
    let passes = predict_passes(
        &tle,
        madrid,
        tle.epoch_unix_s,
        tle.epoch_unix_s + 24.0 * 3600.0,
        20.0,
        10.0,
        145_800_000.0,
    )
    .expect("predict passes");
    let pass = passes
        .iter()
        .max_by(|a, b| a.max_elevation_deg.total_cmp(&b.max_elevation_deg))
        .expect("highest pass");

    let sched = generate_doppler_schedule(
        &tle,
        madrid,
        145_800_000.0,
        pass.aos_unix_s,
        pass.los_unix_s,
        1.0,
    )
    .expect("schedule");
    assert!(sched.entries.len() > 30);

    // Verify smooth step-to-step Doppler continuity (no jumps or NaNs).
    for pair in sched.entries.windows(2) {
        let df = (pair[1].freq_hz - pair[0].freq_hz).abs();
        assert!(pair[0].freq_hz.is_finite() && pair[1].freq_hz.is_finite());
        assert!(df < 200.0, "unexpected Doppler jump: {df} Hz/s");
        assert!(
            pair[1].freq_hz <= pair[0].freq_hz + 1.0e-6,
            "expected monotonic non-increasing Doppler across pass"
        );
    }

    // Approaching at AOS (+shift, -range_rate), receding at LOS (-shift, +range_rate).
    let first = sched.entries[0];
    let last = sched.entries[sched.entries.len() - 1];
    assert!(first.shift_hz > 0.0 && first.range_rate_km_s < 0.0);
    assert!(last.shift_hz < 0.0 && last.range_rate_km_s > 0.0);

    // Empty schedule returns None.
    let empty = DopplerSchedule {
        norad_id: tle.norad_id,
        nominal_freq_hz: 145_800_000.0,
        entries: Vec::new(),
    };
    assert_eq!(empty.interpolate_freq_hz(pass.tca_unix_s), None);

    // Clamping outside bounds and exact equality on node timestamps.
    assert_eq!(
        sched.interpolate_freq_hz(pass.aos_unix_s - 60.0),
        Some(first.freq_hz)
    );
    assert_eq!(
        sched.interpolate_freq_hz(pass.los_unix_s + 60.0),
        Some(last.freq_hz)
    );
    let node = sched.entries[10];
    assert!((sched.interpolate_freq_hz(node.unix_s).expect("node") - node.freq_hz).abs() < 1.0e-9);

    // Mid-step linear interpolation agrees closely with direct propagation (< 0.5 Hz).
    let mid_t = node.unix_s + 0.5;
    let interp_hz = sched.interpolate_freq_hz(mid_t).expect("interp");
    let direct_hz = tle
        .propagate(madrid, mid_t)
        .expect("propagate")
        .doppler_freq_hz(145_800_000.0);
    assert!(
        (interp_hz - direct_hz).abs() < 0.5,
        "interp {interp_hz} vs direct {direct_hz}"
    );
}

#[test]
fn sgp4_tle_disk_cache_exact_ttl_and_propagation_roundtrip() {
    let mut temps = TempPaths::new();
    let dir = temps.alloc("tle-cache", "");
    let cache = TleDiskCache::new(&dir, 3_600);
    assert_eq!(cache.cache_dir(), dir.as_path());
    assert_eq!(
        cache.load(25544, 1_000_000).err(),
        Some(OrbitError::NotCached(25544))
    );

    let tle = sample_iss_tle();
    let path = cache.store(&tle, 1_000_000).expect("store");
    assert_eq!(path, cache.path_for(25544));

    // Exact TTL boundary: age == ttl is fresh, age == ttl + 1 is stale.
    let (loaded, stale_at_edge) = cache.load(25544, 1_003_600).expect("load edge");
    assert!(!stale_at_edge);
    assert_eq!(loaded.tle, tle);

    let (_, stale_past_edge) = cache.load(25544, 1_003_601).expect("load stale");
    assert!(stale_past_edge);

    // Propagation after cache round-trip is identical.
    let obs = ObserverLocation {
        lat_deg: 40.4168,
        lon_deg: -3.7038,
        alt_m: 667.0,
    };
    let t = tle.epoch_unix_s + 1_234.5;
    assert_eq!(tle.propagate(obs, t), loaded.tle.propagate(obs, t));
}

// ---------------------------------------------------------------------------
// AudioRecorder / WavWriter & MultiVfoChannelizer edge-case tests
// ---------------------------------------------------------------------------

#[test]
fn recorder_validation_zero_frames_clamping_stereo_and_drop_finalize() {
    let mut temps = TempPaths::new();

    // Validation errors.
    let bad = temps.alloc("bad", "wav");
    assert!(matches!(
        AudioRecorder::create_wav(&bad, 0, 1, AudioFormat::WavPcm16),
        Err(RecorderError::InvalidSampleRate(0))
    ));
    assert!(matches!(
        AudioRecorder::create_wav(&bad, 48_000, 0, AudioFormat::WavPcm16),
        Err(RecorderError::InvalidChannels(0))
    ));
    assert!(matches!(
        AudioRecorder::create_wav(&bad, 48_000, 3, AudioFormat::WavPcm16),
        Err(RecorderError::InvalidChannels(3))
    ));
    assert!(matches!(
        AudioRecorder::create_wav(&bad, 48_000, 1, AudioFormat::OggOpus),
        Err(RecorderError::CodecUnavailable(_))
    ));

    // Zero-sample WAV finalizes cleanly to a 44-byte RIFF header.
    let empty_wav = temps.alloc("zero-frames", "wav");
    let rec =
        AudioRecorder::create_wav(&empty_wav, 48_000, 1, AudioFormat::WavPcm16).expect("empty wav");
    assert_eq!(rec.finalize().expect("finalize empty"), 0);
    let bytes = fs::read(&empty_wav).expect("read empty");
    assert_eq!(bytes.len(), 44);
    assert_eq!(
        u32::from_le_bytes([bytes[40], bytes[41], bytes[42], bytes[43]]),
        0
    );

    // Stereo PCM16 clamping, multi-chunk write, and header verification.
    let stereo_wav = temps.alloc("stereo-clamp", "wav");
    let mut writer =
        WavWriter::create(&stereo_wav, 16_000, 2, AudioFormat::WavPcm16).expect("stereo writer");
    writer
        .write_samples(&[-2.5, 2.5])
        .expect("write clamped chunk 1");
    writer
        .write_samples(&[0.0, -0.5, 0.5, 1.0])
        .expect("write chunk 2");
    assert_eq!(writer.sample_rate_hz(), 16_000);
    assert_eq!(writer.channels(), 2);
    assert_eq!(writer.frames_written(), 3);
    assert_eq!(writer.data_bytes_written(), 12);
    // Drop without calling finalize(): Drop must still patch RIFF/data sizes cleanly.
    drop(writer);

    let sb = fs::read(&stereo_wav).expect("read stereo");
    assert_eq!(sb.len(), 44 + 12);
    assert_eq!(&sb[0..4], b"RIFF");
    assert_eq!(u32::from_le_bytes([sb[4], sb[5], sb[6], sb[7]]), 36 + 12);
    assert_eq!(u16::from_le_bytes([sb[22], sb[23]]), 2); // channels
    assert_eq!(
        u32::from_le_bytes([sb[28], sb[29], sb[30], sb[31]]),
        16_000 * 4
    ); // byte rate
    assert_eq!(u16::from_le_bytes([sb[32], sb[33]]), 4); // block align
    assert_eq!(u16::from_le_bytes([sb[34], sb[35]]), 16); // bits per sample
    assert_eq!(u32::from_le_bytes([sb[40], sb[41], sb[42], sb[43]]), 12);
    assert_eq!(i16::from_le_bytes([sb[44], sb[45]]), -32_767);
    assert_eq!(i16::from_le_bytes([sb[46], sb[47]]), 32_767);

    // WavF32 clamping check.
    let f32_wav = temps.alloc("f32-clamp", "wav");
    let mut f32_rec =
        AudioRecorder::create_wav(&f32_wav, 8_000, 1, AudioFormat::WavF32).expect("f32 writer");
    f32_rec.write_samples(&[-3.0, 3.0]).expect("write f32");
    assert_eq!(f32_rec.finalize().expect("finalize f32"), 2);
    let fb = fs::read(&f32_wav).expect("read f32");
    assert!((f32::from_le_bytes([fb[44], fb[45], fb[46], fb[47]]) + 1.0).abs() < 1.0e-6);
    assert!((f32::from_le_bytes([fb[48], fb[49], fb[50], fb[51]]) - 1.0).abs() < 1.0e-6);
}

#[test]
fn channelizer_edge_cases_and_partial_eviction_on_retune() {
    assert_eq!(
        MultiVfoChannelizer::new(145_700_000, 0, 1024).err(),
        Some(ChannelizerError::InvalidSampleRate(0))
    );

    // Exact usable passband edge (±0.42 * 1_000_000 = ±420_000 Hz) with 10_000 Hz BW (±5_000 Hz).
    assert!(within_usable_passband(
        145_000_000,
        1_000_000,
        145_415_000,
        10_000
    ));
    assert!(!within_usable_passband(
        145_000_000,
        1_000_000,
        145_415_001,
        10_000
    ));

    let mut chan = MultiVfoChannelizer::new(145_500_000, 2_000_000, 1024).expect("chan");
    chan.add_channel(VfoChannelConfig::raw_iq(
        VfoSlice {
            slice_id: 1,
            device_id: "sdr:0".to_string(),
            owner: "keep".to_string(),
            freq_hz: 145_800_000,
            bandwidth_hz: 12_500,
        },
        50_000,
    ))
    .expect("add keep");
    chan.add_channel(VfoChannelConfig::raw_iq(
        VfoSlice {
            slice_id: 2,
            device_id: "sdr:0".to_string(),
            owner: "evict".to_string(),
            freq_hz: 144_900_000,
            bandwidth_hz: 12_500,
        },
        50_000,
    ))
    .expect("add evict");

    // Retune up to 146_200_000: 145_800_000 stays within ±840 kHz; 144_900_000 falls out.
    let evicted = chan.retune_lo(146_200_000);
    assert_eq!(evicted.len(), 1);
    assert_eq!(evicted[0].slice_id, 2);
    assert_eq!(chan.channel_count(), 1);
    assert_eq!(chan.center_freq_hz(), 146_200_000);

    // Removing unknown slice fails; removing remaining slice succeeds.
    assert_eq!(
        chan.remove_channel(99),
        Err(ChannelizerError::UnknownSlice(99))
    );
    chan.remove_channel(1).expect("remove keep");
    assert_eq!(chan.channel_count(), 0);
}

#[test]
fn watch_channelizer_tx_contention_and_rapid_retune_e2e() {
    let mut arb = DeviceArbiter::new();
    arb.register_device(sim_rx_device("rx:0"));
    arb.register_device(sim_tx_device("tx:0"));

    // Rapid LO retune across multiple cycles with shared slices and clean detach.
    let mut chan = MultiVfoChannelizer::new(145_700_000, 2_000_000, 512).expect("chan");
    arb.acquire_lease(
        "rx:0",
        "watch",
        LeasePriority::IdleScan,
        145_700_000,
        2_000_000,
    )
    .expect("rx lease");
    let s1 = chan
        .attach_via_arbiter(
            &mut arb,
            "rx:0",
            "vfo-a",
            145_750_000,
            12_500,
            cq_engine::VfoDemodKind::RawIq,
            64_000,
        )
        .expect("s1");
    assert!(arb.detach_vfo_slice("rx:0", s1.slice_id));
    chan.remove_channel(s1.slice_id).expect("remove s1");
    assert_eq!(arb.slices("rx:0"), []);

    for center in [145_700_000_u64, 137_900_000, 435_000_000, 145_700_000] {
        let _ = chan.retune_lo(center);
        assert_eq!(chan.center_freq_hz(), center);
    }

    // TxPipeline refuses RX-only hardware while keeping ItuR1Es enforced.
    let mut tx = TxPipeline::new(ItuRegion::ItuR1Es);
    tx.arm(145_775_000).expect("arm legal 2m");
    assert_eq!(
        tx.start_tx(1_000, Some((&mut arb, "rx:0", 2_000_000))),
        Err(TxPipelineError::Arbiter(ArbiterError::DeviceRxOnly(
            "rx:0".to_string()
        )))
    );

    // WatchMachine with bounded MemoryEventLog handles mid-pass TX preemption and recovery.
    let mut watch = WatchMachine::new(WatchConfig::new("tx:0", ItuRegion::ItuR1Es, 145_700_000))
        .expect("watch")
        .with_event_log(Box::new(MemoryEventLog::with_max_events(2)));
    watch.set_scheduled_passes(vec![sample_pass(
        "METEOR-M2 4",
        59051,
        1_000.0,
        1_600.0,
        137_900_000.0,
    )]);
    watch.start(&mut arb, 900.0).expect("watch start");
    watch.tick(&mut arb, 975.0).expect("prewarn");
    watch.tick(&mut arb, 1_000.0).expect("aos");

    tx.start_tx(2_000, Some((&mut arb, "tx:0", 2_000_000)))
        .expect("tx preempts sat");
    assert!(matches!(
        watch.tick(&mut arb, 1_050.0),
        Err(WatchError::Arbiter(ArbiterError::LeaseDenied {
            held_priority: LeasePriority::Tx,
            ..
        }))
    ));
    assert_eq!(watch.state(), &WatchState::Idle);
    assert_eq!(
        tx.arm(146_500_000),
        Err(TxPipelineError::AlreadyTransmitting)
    );
    tx.stop(Some(&mut arb));

    let resumed = watch.tick(&mut arb, 1_060.0).expect("watch resumes pass");
    assert_eq!(resumed.len(), 1);
    assert!(matches!(watch.state(), WatchState::SatPassActive { .. }));
    watch.stop(&mut arb, 1_070.0).expect("watch stop");
    assert!(arb.active_lease("tx:0").is_none());
}
