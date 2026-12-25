//! Control-plane engine orchestration, including honest `DeviceArbiter` lease management,
//! multi-VFO channelizer fan-out, SGP4 pass prediction & sub-Hz Doppler scheduling,
//! `SigMF` v1.0.0 pre-trigger Instant Replay, autonomous `watch`, WAV/Opus recording,
//! and supervised `TxPipeline`.

pub mod bandplan;
pub mod channelizer;
pub mod recorder;
pub mod replay;
pub mod sgp4;
pub mod tx;
pub mod watch;

use std::collections::HashMap;

use cq_protocol::{DeviceInfo, LeasePriority};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use bandplan::{
    BandAllocation, BandLookup, BandSegment, Bandplan, BandplanError, BandplanMeta, RepeaterEntry,
    RepeaterMatch, UtilityService, DEFAULT_REPEATER_TOLERANCE_HZ,
};

pub use channelizer::{
    within_usable_passband, ChannelizerError, MultiVfoChannelizer, VfoChannelConfig, VfoDemodKind,
    VfoOutput,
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
    ObserverLocation, OrbitError, PassWindow, SatLookAngles, Tle, TleDiskCache,
};
pub use tx::{TxPipeline, TxPipelineError, TxPipelineState};
pub use watch::{
    EventLogSink, JsonlEventLog, MemoryEventLog, UiWarnHook, WatchConfig, WatchError, WatchEvent,
    WatchEventKind, WatchMachine, WatchState, DEFAULT_SAT_PRE_WARN_SECS,
};

/// Usable fraction of the LO sample rate on each side of center (`±0.42 * Fs`).
pub const USABLE_PASSBAND_RATIO: f64 = 0.42;

/// Errors returned by `DeviceArbiter`.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ArbiterError {
    #[error("unknown device: {0}")]
    UnknownDevice(String),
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

        let offset = freq_hz.abs_diff(lease.center_freq_hz) as f64;
        let half_bw = f64::from(bandwidth_hz) / 2.0;
        let usable_half = f64::from(lease.sample_rate_hz) * USABLE_PASSBAND_RATIO;

        if offset + half_bw > usable_half {
            return Err(ArbiterError::OutsideUsablePassband {
                freq_hz,
                bandwidth_hz,
                center_freq_hz: lease.center_freq_hz,
                sample_rate_hz: lease.sample_rate_hz,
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
        self.next_id += 1;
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
}
