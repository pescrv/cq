//! Control-plane engine orchestration, including honest `DeviceArbiter` lease management,
//! the live audio chain, SGP4 pass prediction & sub-Hz Doppler scheduling,
//! `SigMF` v1.0.0 pre-trigger Instant Replay, autonomous `watch`, WAV/Opus recording,
//! and supervised `TxPipeline`.

pub mod audio_chain;
pub mod bandplan;
pub mod live;
pub mod recorder;
pub mod replay;
pub mod sgp4;
pub mod sweep;
pub mod tx;
pub mod watch;

use std::collections::HashMap;

use cq_protocol::{DeviceInfo, LeasePriority};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use audio_chain::{
    AudioChain, ChannelReading, ChannelSettings, ChannelizerError, LiveMode, LIVE_AUDIO_RATE_HZ,
};
pub use bandplan::{
    BandAllocation, BandLookup, BandSegment, Bandplan, BandplanError, BandplanMeta, RepeaterEntry,
    RepeaterMatch, UtilityService, DEFAULT_REPEATER_TOLERANCE_HZ,
};

pub use live::{
    AudioChunk, AudioSubscription, ChannelStatus, DiskStatus, IqChunk, IqSubscription, LiveError,
    LiveFrame, LiveHandle, LivePipeline, LiveSource, LiveStats, LiveStatus, RecordingInfo,
    Recovery, SourceClock, SourceOpener, SourceReopener, SpectrumSettings, AUDIO_CHUNK_SAMPLES,
};
pub use recorder::{
    AudioFormat, AudioRecorder, OpusEncoder, OpusEncoderStub, RecorderError, WavWriter,
};
pub use replay::{
    InstantReplayBuffer, InstantReplayConfig, ReplayDumpSummary, ReplayError,
    DEFAULT_MAX_REPLAY_BYTES, MAX_REPLAY_DURATION_SECS, MIN_REPLAY_DURATION_SECS,
};
pub use sgp4::{
    generate_doppler_schedule, predict_passes, CachedTle, DopplerSchedule, DopplerScheduleEntry,
    ObserverLocation, OrbitError, PassWindow, Propagator, SatLookAngles, SubPoint, Tle,
    TleDiskCache,
};
pub use sweep::{sweep_centers, usable_half_hz, window_center, DC_BLIND_HZ, MAX_WINDOWS};
pub use tx::{TxPipeline, TxPipelineError, TxPipelineState};
pub use watch::{
    EventLogSink, JsonlEventLog, MemoryEventLog, UiWarnHook, WatchConfig, WatchError, WatchEvent,
    WatchEventKind, WatchMachine, WatchState, DEFAULT_MAX_MEMORY_EVENTS, DEFAULT_SAT_PRE_WARN_SECS,
};

/// Usable fraction of the LO sample rate on each side of center (`±0.42 * Fs`).
pub const USABLE_PASSBAND_RATIO: f64 = 0.42;

/// Check whether `freq_hz ± bandwidth_hz/2` lies strictly inside `±0.42 * sample_rate_hz` of `center_freq_hz`.
pub fn within_usable_passband(
    center_freq_hz: u64,
    sample_rate_hz: u32,
    freq_hz: u64,
    bandwidth_hz: u32,
) -> bool {
    if sample_rate_hz == 0 {
        return false;
    }
    let offset = freq_hz.abs_diff(center_freq_hz) as f64;
    let half_bw = f64::from(bandwidth_hz) * 0.5;
    let usable_half = f64::from(sample_rate_hz) * USABLE_PASSBAND_RATIO;
    offset + half_bw <= usable_half
}

/// Maximum number of shared `VfoSlice`s allowed per active device lease.
pub const MAX_SLICES_PER_DEVICE: usize = 128;

/// Errors returned by `DeviceArbiter`.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ArbiterError {
    #[error("unknown device: {0}")]
    UnknownDevice(String),
    #[error("invalid sample rate: {0} Hz")]
    InvalidSampleRate(u32),
    #[error("device {device_id} is busy under higher/equal priority lease ({held_by} @ {held_priority:?})")]
    LeaseDenied {
        device_id: String,
        held_by: String,
        held_priority: LeasePriority,
    },
    #[error("no active lease on device {0} to attach a VfoSlice")]
    NoActiveLease(String),
    #[error("requested VFO {freq_hz} Hz (bw {bandwidth_hz} Hz) lies outside usable passband of LO {center_freq_hz} Hz @ {sample_rate_hz} Hz")]
    OutsideUsablePassband {
        freq_hz: u64,
        bandwidth_hz: u32,
        center_freq_hz: u64,
        sample_rate_hz: u32,
    },
    #[error("device {0} is receive-only (can_tx = false)")]
    DeviceRxOnly(String),
    #[error("device {device_id} reached maximum shared VfoSlice limit ({max_slices})")]
    SliceLimitExceeded {
        device_id: String,
        max_slices: usize,
    },
}

/// Exclusive ownership grant over a single hardware local oscillator (LO).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareLease {
    pub lease_id: u64,
    pub device_id: String,
    pub owner: String,
    pub priority: LeasePriority,
    pub center_freq_hz: u64,
    pub sample_rate_hz: u32,
}

/// Shared zero-retune slice attached inside an active `HardwareLease` passband.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VfoSlice {
    pub slice_id: u64,
    pub device_id: String,
    pub owner: String,
    pub freq_hz: u64,
    pub bandwidth_hz: u32,
}

/// Honest two-level arbiter enforcing exclusive LO leases and shared `VfoSlice` attachment.
#[derive(Debug, Default)]
pub struct DeviceArbiter {
    devices: HashMap<String, DeviceInfo>,
    leases: HashMap<String, HardwareLease>,
    slices: HashMap<String, Vec<VfoSlice>>,
    next_id: u64,
}

impl DeviceArbiter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_device(&mut self, info: DeviceInfo) {
        self.devices.insert(info.id.clone(), info);
    }

    pub fn devices(&self) -> impl Iterator<Item = &DeviceInfo> {
        self.devices.values()
    }

    pub fn device_info(&self, device_id: &str) -> Option<&DeviceInfo> {
        self.devices.get(device_id)
    }

    pub fn active_lease(&self, device_id: &str) -> Option<&HardwareLease> {
        self.leases.get(device_id)
    }

    pub fn slices(&self, device_id: &str) -> &[VfoSlice] {
        self.slices.get(device_id).map_or(&[], Vec::as_slice)
    }

    /// Acquire an exclusive `HardwareLease`, preempting only strictly lower-priority holders.
    ///
    /// Returns `(new_lease, preempted_lease)`.
    pub fn acquire_lease(
        &mut self,
        device_id: &str,
        owner: impl Into<String>,
        priority: LeasePriority,
        center_freq_hz: u64,
        sample_rate_hz: u32,
    ) -> Result<(HardwareLease, Option<HardwareLease>), ArbiterError> {
        if !self.devices.contains_key(device_id) {
            return Err(ArbiterError::UnknownDevice(device_id.to_string()));
        }
        if sample_rate_hz == 0 {
            return Err(ArbiterError::InvalidSampleRate(sample_rate_hz));
        }

        let preempted = if let Some(current) = self.leases.get(device_id) {
            if priority <= current.priority {
                return Err(ArbiterError::LeaseDenied {
                    device_id: device_id.to_string(),
                    held_by: current.owner.clone(),
                    held_priority: current.priority,
                });
            }
            self.slices.remove(device_id);
            self.leases.remove(device_id)
        } else {
            None
        };

        let lease_id = self.alloc_id();
        let lease = HardwareLease {
            lease_id,
            device_id: device_id.to_string(),
            owner: owner.into(),
            priority,
            center_freq_hz,
            sample_rate_hz,
        };
        self.leases.insert(device_id.to_string(), lease.clone());
        Ok((lease, preempted))
    }

    /// Attach a shared `VfoSlice` when it fits strictly within `±0.42 * sample_rate_hz` of the LO.
    pub fn attach_vfo_slice(
        &mut self,
        device_id: &str,
        owner: impl Into<String>,
        freq_hz: u64,
        bandwidth_hz: u32,
    ) -> Result<VfoSlice, ArbiterError> {
        let lease = self
            .leases
            .get(device_id)
            .ok_or_else(|| ArbiterError::NoActiveLease(device_id.to_string()))?;

        if !within_usable_passband(
            lease.center_freq_hz,
            lease.sample_rate_hz,
            freq_hz,
            bandwidth_hz,
        ) {
            return Err(ArbiterError::OutsideUsablePassband {
                freq_hz,
                bandwidth_hz,
                center_freq_hz: lease.center_freq_hz,
                sample_rate_hz: lease.sample_rate_hz,
            });
        }

        if self
            .slices
            .get(device_id)
            .is_some_and(|s| s.len() >= MAX_SLICES_PER_DEVICE)
        {
            return Err(ArbiterError::SliceLimitExceeded {
                device_id: device_id.to_string(),
                max_slices: MAX_SLICES_PER_DEVICE,
            });
        }

        let slice = VfoSlice {
            slice_id: self.alloc_id(),
            device_id: device_id.to_string(),
            owner: owner.into(),
            freq_hz,
            bandwidth_hz,
        };
        self.slices
            .entry(device_id.to_string())
            .or_default()
            .push(slice.clone());
        Ok(slice)
    }

    /// Detach a single shared `VfoSlice` by ID, removing empty slice lists cleanly.
    pub fn detach_vfo_slice(&mut self, device_id: &str, slice_id: u64) -> bool {
        let Some(list) = self.slices.get_mut(device_id) else {
            return false;
        };
        let Some(idx) = list.iter().position(|s| s.slice_id == slice_id) else {
            return false;
        };
        list.remove(idx);
        if list.is_empty() {
            self.slices.remove(device_id);
        }
        true
    }

    /// Release an active lease by ID and detach any attached `VfoSlice`s.
    pub fn release_lease(&mut self, device_id: &str, lease_id: u64) -> bool {
        if self
            .leases
            .get(device_id)
            .is_some_and(|l| l.lease_id == lease_id)
        {
            self.leases.remove(device_id);
            self.slices.remove(device_id);
            true
        } else {
            false
        }
    }

    fn alloc_id(&mut self) -> u64 {
        self.next_id = self.next_id.saturating_add(1);
        self.next_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cq_protocol::DeviceRole;

    fn test_device() -> DeviceInfo {
        DeviceInfo {
            id: "rtlsdr:0".to_string(),
            label: "RTL-SDR Blog V4".to_string(),
            driver: "sim".to_string(),
            min_freq_hz: 500_000,
            max_freq_hz: 1_766_000_000,
            max_sample_rate_hz: 2_400_000,
            role: DeviceRole::Shared,
            can_tx: false,
        }
    }

    #[test]
    fn enforces_priority_preemption_and_denial() {
        let mut arb = DeviceArbiter::new();
        arb.register_device(test_device());

        let (ui, preempted) = arb
            .acquire_lease(
                "rtlsdr:0",
                "studio-ui",
                LeasePriority::Ui,
                145_700_000,
                2_048_000,
            )
            .expect("ui lease");
        assert!(preempted.is_none());

        // Lower-priority MCP must be denied.
        let denied = arb.acquire_lease(
            "rtlsdr:0",
            "mcp",
            LeasePriority::Mcp,
            144_800_000,
            2_048_000,
        );
        assert_eq!(
            denied,
            Err(ArbiterError::LeaseDenied {
                device_id: "rtlsdr:0".to_string(),
                held_by: "studio-ui".to_string(),
                held_priority: LeasePriority::Ui,
            })
        );

        // Higher-priority satellite pass preempts UI.
        let (sat, prev) = arb
            .acquire_lease(
                "rtlsdr:0",
                "meteor-m2",
                LeasePriority::SatPass,
                137_900_000,
                2_048_000,
            )
            .expect("sat preemption");
        assert_eq!(prev, Some(ui));
        assert!(arb.release_lease("rtlsdr:0", sat.lease_id));
        assert!(arb.active_lease("rtlsdr:0").is_none());
    }

    #[test]
    fn shared_vfo_slice_allows_in_passband_and_rejects_outside() {
        let mut arb = DeviceArbiter::new();
        arb.register_device(test_device());
        arb.acquire_lease(
            "rtlsdr:0",
            "watch-2m",
            LeasePriority::IdleScan,
            145_700_000,
            2_048_000,
        )
        .expect("lease");

        // R0..R7 fit easily inside ±0.42 * 2.048 MHz (±860 kHz) around 145.7 MHz.
        let s1 = arb
            .attach_vfo_slice("rtlsdr:0", "r7-ed5yaq", 145_775_000, 12_500)
            .expect("in passband");
        let s2 = arb
            .attach_vfo_slice("rtlsdr:0", "aprs", 144_850_000, 12_500)
            .expect("edge within ±860 kHz");
        assert_ne!(s1.slice_id, s2.slice_id);
        assert_eq!(arb.slices("rtlsdr:0").len(), 2);

        // 1090 MHz ADS-B is far outside the 2m LO passband.
        let outside = arb.attach_vfo_slice("rtlsdr:0", "adsb", 1_090_000_000, 2_000_000);
        assert!(matches!(
            outside,
            Err(ArbiterError::OutsideUsablePassband { .. })
        ));
    }

    fn second_device() -> DeviceInfo {
        DeviceInfo {
            id: "hackrf:0".to_string(),
            label: "HackRF One".to_string(),
            driver: "sim".to_string(),
            min_freq_hz: 1_000_000,
            max_freq_hz: 6_000_000_000,
            max_sample_rate_hz: 20_000_000,
            role: DeviceRole::Shared,
            can_tx: true,
        }
    }

    #[test]
    fn rejects_zero_sample_rate_without_disrupting_active_lease() {
        let mut arb = DeviceArbiter::new();
        arb.register_device(test_device());

        assert_eq!(
            arb.acquire_lease("missing:0", "ui", LeasePriority::Ui, 145_700_000, 2_048_000),
            Err(ArbiterError::UnknownDevice("missing:0".to_string()))
        );
        assert_eq!(
            arb.acquire_lease("rtlsdr:0", "ui", LeasePriority::Ui, 145_700_000, 0),
            Err(ArbiterError::InvalidSampleRate(0))
        );
        assert!(arb.active_lease("rtlsdr:0").is_none());

        let (active, _) = arb
            .acquire_lease("rtlsdr:0", "ui", LeasePriority::Ui, 145_700_000, 2_000_000)
            .expect("valid lease");
        let slice = arb
            .attach_vfo_slice("rtlsdr:0", "r7", 145_775_000, 12_500)
            .expect("slice");

        // Higher-priority zero-rate acquisition must fail before preempting or dropping slices.
        assert_eq!(
            arb.acquire_lease("rtlsdr:0", "sat", LeasePriority::SatPass, 137_900_000, 0),
            Err(ArbiterError::InvalidSampleRate(0))
        );
        assert_eq!(arb.active_lease("rtlsdr:0"), Some(&active));
        assert_eq!(arb.slices("rtlsdr:0"), std::slice::from_ref(&slice));
    }

    #[test]
    fn alloc_id_saturates_without_overflow_or_wraparound() {
        let mut arb = DeviceArbiter::new();
        assert_eq!(arb.alloc_id(), 1);
        assert_eq!(arb.alloc_id(), 2);

        arb.next_id = u64::MAX - 1;
        assert_eq!(arb.alloc_id(), u64::MAX);
        assert_eq!(arb.alloc_id(), u64::MAX);
    }

    #[test]
    fn handles_stale_double_and_cross_device_release() {
        let mut arb = DeviceArbiter::new();
        arb.register_device(test_device());
        arb.register_device(second_device());

        assert!(!arb.release_lease("missing:0", 1));
        assert!(!arb.release_lease("rtlsdr:0", 0));

        let (rtl_idle, _) = arb
            .acquire_lease(
                "rtlsdr:0",
                "idle",
                LeasePriority::IdleScan,
                145_700_000,
                2_000_000,
            )
            .expect("rtl idle");
        let (hackrf_ui, _) = arb
            .acquire_lease("hackrf:0", "ui", LeasePriority::Ui, 435_000_000, 2_000_000)
            .expect("hackrf ui");
        assert_ne!(rtl_idle.lease_id, hackrf_ui.lease_id);

        // Cross-device release must fail and leave the other device untouched.
        assert!(!arb.release_lease("hackrf:0", rtl_idle.lease_id));
        assert_eq!(arb.active_lease("hackrf:0"), Some(&hackrf_ui));

        // Preempt rtlsdr:0 and verify stale release cannot drop the new lease or its slices.
        let (rtl_sat, prev) = arb
            .acquire_lease(
                "rtlsdr:0",
                "sat",
                LeasePriority::SatPass,
                137_900_000,
                2_000_000,
            )
            .expect("rtl sat");
        assert_eq!(prev, Some(rtl_idle.clone()));
        let sat_slice = arb
            .attach_vfo_slice("rtlsdr:0", "apt", 137_912_500, 40_000)
            .expect("sat slice");

        assert!(!arb.release_lease("rtlsdr:0", rtl_idle.lease_id));
        assert_eq!(arb.active_lease("rtlsdr:0"), Some(&rtl_sat));
        assert_eq!(arb.slices("rtlsdr:0"), std::slice::from_ref(&sat_slice));

        // First valid release succeeds and clears slices; second release is a no-op.
        assert!(arb.release_lease("rtlsdr:0", rtl_sat.lease_id));
        assert!(arb.active_lease("rtlsdr:0").is_none());
        assert_eq!(arb.slices("rtlsdr:0"), []);
        assert!(!arb.release_lease("rtlsdr:0", rtl_sat.lease_id));
    }

    #[test]
    fn enforces_full_priority_preemption_chain_and_slice_eviction() {
        let mut arb = DeviceArbiter::new();
        arb.register_device(second_device());

        let chain = [
            ("idle", LeasePriority::IdleScan),
            ("mcp", LeasePriority::Mcp),
            ("ui", LeasePriority::Ui),
            ("sat", LeasePriority::SatPass),
            ("tx", LeasePriority::Tx),
        ];

        let mut prev_lease: Option<HardwareLease> = None;
        for (idx, &(owner, prio)) in chain.iter().enumerate() {
            let (lease, preempted) = arb
                .acquire_lease("hackrf:0", owner, prio, 145_700_000, 2_000_000)
                .expect("preempt strictly higher priority");
            assert_eq!(preempted, prev_lease);
            // Preemption must have evicted any slices from the prior holder.
            assert_eq!(arb.slices("hackrf:0"), []);

            // Equal and all strictly lower priorities must be denied without evicting slices.
            let slice = arb
                .attach_vfo_slice("hackrf:0", owner, 145_700_000, 12_500)
                .expect("attach slice");
            for &(_, lower_or_eq) in &chain[..=idx] {
                assert_eq!(
                    arb.acquire_lease("hackrf:0", "intruder", lower_or_eq, 435_000_000, 2_000_000),
                    Err(ArbiterError::LeaseDenied {
                        device_id: "hackrf:0".to_string(),
                        held_by: owner.to_string(),
                        held_priority: prio,
                    })
                );
            }
            assert_eq!(arb.active_lease("hackrf:0"), Some(&lease));
            assert_eq!(arb.slices("hackrf:0"), std::slice::from_ref(&slice));

            prev_lease = Some(lease);
        }

        let tx_lease = prev_lease.expect("tx lease");
        assert!(arb.release_lease("hackrf:0", tx_lease.lease_id));
        assert!(arb.active_lease("hackrf:0").is_none());
        assert_eq!(arb.slices("hackrf:0"), []);
    }

    #[test]
    fn vfo_slice_passband_boundary_and_extreme_values() {
        let mut arb = DeviceArbiter::new();
        arb.register_device(test_device());

        assert_eq!(
            arb.attach_vfo_slice("rtlsdr:0", "r7", 145_700_000, 12_500),
            Err(ArbiterError::NoActiveLease("rtlsdr:0".to_string()))
        );
        assert!(!within_usable_passband(145_700_000, 0, 145_700_000, 0));

        // At Fs = 2_000_000 Hz, usable half-passband is exactly ±840_000 Hz.
        let center = 145_700_000;
        let sr = 2_000_000;
        arb.acquire_lease("rtlsdr:0", "watch", LeasePriority::IdleScan, center, sr)
            .expect("lease");

        // Exact lower and upper edges with 20 kHz bandwidth (offset 830 kHz + half_bw 10 kHz == 840 kHz).
        assert!(arb
            .attach_vfo_slice("rtlsdr:0", "edge-hi", center + 830_000, 20_000)
            .is_ok());
        assert!(arb
            .attach_vfo_slice("rtlsdr:0", "edge-lo", center - 830_000, 20_000)
            .is_ok());
        // Zero-bandwidth center marker fits cleanly (bandwidth_hz is u32, so negative/NaN is unrepresentable).
        assert!(arb
            .attach_vfo_slice("rtlsdr:0", "dc-marker", center, 0)
            .is_ok());

        // 1 Hz past either edge must fail.
        assert!(matches!(
            arb.attach_vfo_slice("rtlsdr:0", "over-hi", center + 830_001, 20_000),
            Err(ArbiterError::OutsideUsablePassband { .. })
        ));
        assert!(matches!(
            arb.attach_vfo_slice("rtlsdr:0", "over-lo", center - 830_001, 20_000),
            Err(ArbiterError::OutsideUsablePassband { .. })
        ));

        // Extreme bandwidth and frequency values fail cleanly without overflow/panic.
        assert!(matches!(
            arb.attach_vfo_slice("rtlsdr:0", "huge-bw", center, u32::MAX),
            Err(ArbiterError::OutsideUsablePassband { .. })
        ));
        assert!(matches!(
            arb.attach_vfo_slice("rtlsdr:0", "max-freq", u64::MAX, 0),
            Err(ArbiterError::OutsideUsablePassband { .. })
        ));
        assert!(matches!(
            arb.attach_vfo_slice("rtlsdr:0", "zero-freq", 0, 0),
            Err(ArbiterError::OutsideUsablePassband { .. })
        ));
    }

    #[test]
    fn detach_vfo_slice_cleans_up_entries_and_enforces_slice_limit() {
        let mut arb = DeviceArbiter::new();
        arb.register_device(test_device());
        arb.register_device(second_device());
        arb.acquire_lease(
            "rtlsdr:0",
            "watch",
            LeasePriority::IdleScan,
            145_700_000,
            2_000_000,
        )
        .expect("rtl lease");
        arb.acquire_lease("hackrf:0", "ui", LeasePriority::Ui, 435_000_000, 2_000_000)
            .expect("hackrf lease");

        assert!(!arb.detach_vfo_slice("missing:0", 1));
        assert!(!arb.detach_vfo_slice("rtlsdr:0", 999));

        let mut ids = Vec::with_capacity(MAX_SLICES_PER_DEVICE);
        for i in 0..MAX_SLICES_PER_DEVICE {
            let s = arb
                .attach_vfo_slice(
                    "rtlsdr:0",
                    format!("vfo-{i}"),
                    145_700_000 + (i as u64) * 1_000,
                    12_500,
                )
                .expect("attach within limit");
            ids.push(s.slice_id);
        }
        assert_eq!(arb.slices("rtlsdr:0").len(), MAX_SLICES_PER_DEVICE);

        // One more slice exceeds the bounded limit.
        assert_eq!(
            arb.attach_vfo_slice("rtlsdr:0", "overflow", 145_700_000, 12_500),
            Err(ArbiterError::SliceLimitExceeded {
                device_id: "rtlsdr:0".to_string(),
                max_slices: MAX_SLICES_PER_DEVICE,
            })
        );

        // Cross-device detach and double detach are no-ops.
        let first_id = ids[0];
        assert!(!arb.detach_vfo_slice("hackrf:0", first_id));
        assert!(arb.detach_vfo_slice("rtlsdr:0", first_id));
        assert!(!arb.detach_vfo_slice("rtlsdr:0", first_id));
        assert_eq!(arb.slices("rtlsdr:0").len(), MAX_SLICES_PER_DEVICE - 1);

        // Re-attaching after detach succeeds again.
        let replacement = arb
            .attach_vfo_slice("rtlsdr:0", "replacement", 145_700_000, 12_500)
            .expect("attach after detach");
        assert!(arb.detach_vfo_slice("rtlsdr:0", replacement.slice_id));
        for id in &ids[1..] {
            assert!(arb.detach_vfo_slice("rtlsdr:0", *id));
        }
        assert_eq!(arb.slices("rtlsdr:0"), []);
        assert!(!arb.slices.contains_key("rtlsdr:0"));
    }
}
