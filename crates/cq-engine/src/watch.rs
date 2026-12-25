//! Autonomous `watch` state machine with `SatPass` preemption,
//! 30-second UI pre-warning hook, and structured JSONL event logging.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::Path;

use cq_decoders::{DecoderRegistry, DecoderSpec};
use cq_protocol::{ItuRegion, LeasePriority};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::sgp4::PassWindow;
use crate::{ArbiterError, DeviceArbiter, HardwareLease};

/// Default warning lead time before a scheduled satellite pass AOS.
pub const DEFAULT_SAT_PRE_WARN_SECS: f64 = 30.0;

/// Errors produced by [`WatchMachine`] and event logging.
#[derive(Debug, Error)]
pub enum WatchError {
    #[error("arbiter error: {0}")]
    Arbiter(#[from] ArbiterError),
    #[error("unknown decoder id configured for watch: {0}")]
    UnknownDecoder(String),
    #[error("event log I/O error: {0}")]
    EventLogIo(#[from] std::io::Error),
    #[error("event serialization error: {0}")]
    Serialize(#[from] serde_json::Error),
}

/// Configuration for the autonomous `watch` state machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchConfig {
    pub device_id: String,
    pub region: ItuRegion,
    pub idle_center_freq_hz: u64,
    pub idle_sample_rate_hz: u32,
    pub sat_sample_rate_hz: u32,
    pub sat_pre_warn_secs: f64,
    pub decoder_ids: Vec<String>,
}

impl WatchConfig {
    pub fn new(device_id: impl Into<String>, region: ItuRegion, idle_center_freq_hz: u64) -> Self {
        Self {
            device_id: device_id.into(),
            region,
            idle_center_freq_hz,
            idle_sample_rate_hz: 2_048_000,
            sat_sample_rate_hz: 2_048_000,
            sat_pre_warn_secs: DEFAULT_SAT_PRE_WARN_SECS,
            decoder_ids: vec!["aprs".to_string()],
        }
    }

    /// Resolve configured decoder IDs against the canonical [`DecoderRegistry`].
    pub fn resolve_decoders(&self) -> Result<Vec<&'static DecoderSpec>, WatchError> {
        let registry = DecoderRegistry;
        self.decoder_ids
            .iter()
            .map(|id| {
                registry
                    .get(id)
                    .ok_or_else(|| WatchError::UnknownDecoder(id.clone()))
            })
            .collect()
    }
}

/// Current lifecycle state of the autonomous `watch` daemon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WatchState {
    Idle,
    Scanning {
        lease_id: u64,
        center_freq_hz: u64,
    },
    SatPreWarn {
        lease_id: Option<u64>,
        pass: PassWindow,
        seconds_until_aos: f64,
    },
    SatPassActive {
        lease_id: u64,
        pass: PassWindow,
        preempted_owner: Option<String>,
    },
}

/// Event kinds emitted to UI hooks and the structured JSONL event log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WatchEventKind {
    Started {
        device_id: String,
        center_freq_hz: u64,
        decoders: Vec<String>,
    },
    SatPreWarn {
        norad_id: u32,
        name: String,
        seconds_until_aos: f64,
        downlink_freq_hz: f64,
    },
    SatPassPreempted {
        norad_id: u32,
        name: String,
        downlink_freq_hz: f64,
        preempted_owner: Option<String>,
    },
    SatPassCompleted {
        norad_id: u32,
        name: String,
        restored_center_freq_hz: u64,
    },
    Stopped {
        device_id: String,
    },
}

/// Structured, serializable watch event record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchEvent {
    pub timestamp_unix_s: f64,
    pub device_id: String,
    pub event: WatchEventKind,
}

/// Sink trait for persisting structured watch events (JSONL, SQLite, in-memory, etc.).
pub trait EventLogSink: Send {
    fn record(&mut self, event: &WatchEvent) -> Result<(), WatchError>;
}

/// In-memory event log useful for tests and IPC snapshot queries.
#[derive(Debug, Default)]
pub struct MemoryEventLog {
    events: Vec<WatchEvent>,
}

impl MemoryEventLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn events(&self) -> &[WatchEvent] {
        &self.events
    }
}

impl EventLogSink for MemoryEventLog {
    fn record(&mut self, event: &WatchEvent) -> Result<(), WatchError> {
        self.events.push(event.clone());
        Ok(())
    }
}

/// Append-only JSON Lines (`*.jsonl`) event log writer.
pub struct JsonlEventLog {
    writer: BufWriter<File>,
}

impl JsonlEventLog {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, WatchError> {
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self {
            writer: BufWriter::new(file),
        })
    }

    pub fn flush(&mut self) -> Result<(), WatchError> {
        self.writer.flush()?;
        Ok(())
    }
}

impl EventLogSink for JsonlEventLog {
    fn record(&mut self, event: &WatchEvent) -> Result<(), WatchError> {
        serde_json::to_writer(&mut self.writer, event)?;
        self.writer.write_all(b"\n")?;
        self.writer.flush()?;
        Ok(())
    }
}

/// Callback invoked when a scheduled satellite pass enters the 30-second pre-warning window.
pub type UiWarnHook = Box<dyn FnMut(&PassWindow, f64) + Send>;

/// Autonomous `watch` state machine coordinating `DeviceArbiter` leases,
/// satellite pass preemption, 30 s UI warnings, and structured event logging.
pub struct WatchMachine {
    config: WatchConfig,
    state: WatchState,
    active_lease: Option<HardwareLease>,
    scheduled_passes: Vec<PassWindow>,
    warned_passes: Vec<(u32, u64)>,
    ui_warn_hook: Option<UiWarnHook>,
    event_log: Option<Box<dyn EventLogSink>>,
}

impl WatchMachine {
    pub fn new(config: WatchConfig) -> Result<Self, WatchError> {
        // Validate decoder specs up front against cq-decoders.
        let _ = config.resolve_decoders()?;
        Ok(Self {
            config,
            state: WatchState::Idle,
            active_lease: None,
            scheduled_passes: Vec::new(),
            warned_passes: Vec::new(),
            ui_warn_hook: None,
            event_log: None,
        })
    }

    #[must_use]
    pub fn with_ui_warn_hook(mut self, hook: UiWarnHook) -> Self {
        self.ui_warn_hook = Some(hook);
        self
    }

    #[must_use]
    pub fn with_event_log(mut self, log: Box<dyn EventLogSink>) -> Self {
        self.event_log = Some(log);
        self
    }

    pub fn state(&self) -> &WatchState {
        &self.state
    }

    pub fn config(&self) -> &WatchConfig {
        &self.config
    }

    pub fn set_scheduled_passes(&mut self, mut passes: Vec<PassWindow>) {
        passes.sort_by(|a, b| a.aos_unix_s.total_cmp(&b.aos_unix_s));
        self.scheduled_passes = passes;
    }

    /// Enter autonomous scanning by acquiring an `IdleScan` lease on `arbiter`.
    pub fn start(
        &mut self,
        arbiter: &mut DeviceArbiter,
        now_unix_s: f64,
    ) -> Result<WatchEvent, WatchError> {
        let (lease, _) = arbiter.acquire_lease(
            &self.config.device_id,
            "watch-idle",
            LeasePriority::IdleScan,
            self.config.idle_center_freq_hz,
            self.config.idle_sample_rate_hz,
        )?;
        self.state = WatchState::Scanning {
            lease_id: lease.lease_id,
            center_freq_hz: lease.center_freq_hz,
        };
        self.active_lease = Some(lease);
        let event = WatchEvent {
            timestamp_unix_s: now_unix_s,
            device_id: self.config.device_id.clone(),
            event: WatchEventKind::Started {
                device_id: self.config.device_id.clone(),
                center_freq_hz: self.config.idle_center_freq_hz,
                decoders: self.config.decoder_ids.clone(),
            },
        };
        self.emit(&event)?;
        Ok(event)
    }

    /// Advance the state machine to `now_unix_s`, emitting any pre-warn, preemption, or restore events.
    pub fn tick(
        &mut self,
        arbiter: &mut DeviceArbiter,
        now_unix_s: f64,
    ) -> Result<Vec<WatchEvent>, WatchError> {
        let mut emitted = Vec::new();

        // Check if an active satellite pass has finished (LOS reached).
        if let WatchState::SatPassActive { lease_id, pass, .. } = self.state.clone() {
            if now_unix_s >= pass.los_unix_s {
                arbiter.release_lease(&self.config.device_id, lease_id);
                let (idle_lease, _) = arbiter.acquire_lease(
                    &self.config.device_id,
                    "watch-idle",
                    LeasePriority::IdleScan,
                    self.config.idle_center_freq_hz,
                    self.config.idle_sample_rate_hz,
                )?;
                self.state = WatchState::Scanning {
                    lease_id: idle_lease.lease_id,
                    center_freq_hz: idle_lease.center_freq_hz,
                };
                self.active_lease = Some(idle_lease);

                let ev = WatchEvent {
                    timestamp_unix_s: now_unix_s,
                    device_id: self.config.device_id.clone(),
                    event: WatchEventKind::SatPassCompleted {
                        norad_id: pass.norad_id,
                        name: pass.name,
                        restored_center_freq_hz: self.config.idle_center_freq_hz,
                    },
                };
                self.emit(&ev)?;
                emitted.push(ev);
            } else {
                return Ok(emitted);
            }
        }

        // Look for an active pass (AOS <= now < LOS).
        if let Some(pass) = self
            .scheduled_passes
            .iter()
            .find(|p| now_unix_s >= p.aos_unix_s && now_unix_s < p.los_unix_s)
            .cloned()
        {
            let freq_hz = pass.downlink_freq_hz.round() as u64;
            let (sat_lease, preempted) = arbiter.acquire_lease(
                &self.config.device_id,
                format!("sat-{}", pass.norad_id),
                LeasePriority::SatPass,
                freq_hz,
                self.config.sat_sample_rate_hz,
            )?;
            let preempted_owner = preempted.map(|l| l.owner);
            self.state = WatchState::SatPassActive {
                lease_id: sat_lease.lease_id,
                pass: pass.clone(),
                preempted_owner: preempted_owner.clone(),
            };
            self.active_lease = Some(sat_lease);

            let ev = WatchEvent {
                timestamp_unix_s: now_unix_s,
                device_id: self.config.device_id.clone(),
                event: WatchEventKind::SatPassPreempted {
                    norad_id: pass.norad_id,
                    name: pass.name,
                    downlink_freq_hz: pass.downlink_freq_hz,
                    preempted_owner,
                },
            };
            self.emit(&ev)?;
            emitted.push(ev);
            return Ok(emitted);
        }

        // Look for an upcoming pass inside the pre-warning window (default 30 s).
        if let Some(ev) = self.check_pass_pre_warn(now_unix_s)? {
            emitted.push(ev);
        }

        Ok(emitted)
    }

    fn check_pass_pre_warn(&mut self, now_unix_s: f64) -> Result<Option<WatchEvent>, WatchError> {
        let Some(pass) = self
            .scheduled_passes
            .iter()
            .find(|p| {
                let dt = p.aos_unix_s - now_unix_s;
                dt > 0.0 && dt <= self.config.sat_pre_warn_secs
            })
            .cloned()
        else {
            return Ok(None);
        };

        let key = (pass.norad_id, pass.aos_unix_s.round() as u64);
        let seconds_until_aos = pass.aos_unix_s - now_unix_s;
        let current_lease_id = self.active_lease.as_ref().map(|l| l.lease_id);
        self.state = WatchState::SatPreWarn {
            lease_id: current_lease_id,
            pass: pass.clone(),
            seconds_until_aos,
        };

        if self.warned_passes.contains(&key) {
            return Ok(None);
        }
        self.warned_passes.push(key);
        if let Some(hook) = self.ui_warn_hook.as_mut() {
            hook(&pass, seconds_until_aos);
        }
        let ev = WatchEvent {
            timestamp_unix_s: now_unix_s,
            device_id: self.config.device_id.clone(),
            event: WatchEventKind::SatPreWarn {
                norad_id: pass.norad_id,
                name: pass.name,
                seconds_until_aos,
                downlink_freq_hz: pass.downlink_freq_hz,
            },
        };
        self.emit(&ev)?;
        Ok(Some(ev))
    }

    /// Release any held lease and transition cleanly to `Idle`.
    pub fn stop(
        &mut self,
        arbiter: &mut DeviceArbiter,
        now_unix_s: f64,
    ) -> Result<WatchEvent, WatchError> {
        if let Some(lease) = self.active_lease.take() {
            arbiter.release_lease(&self.config.device_id, lease.lease_id);
        }
        self.state = WatchState::Idle;
        let ev = WatchEvent {
            timestamp_unix_s: now_unix_s,
            device_id: self.config.device_id.clone(),
            event: WatchEventKind::Stopped {
                device_id: self.config.device_id.clone(),
            },
        };
        self.emit(&ev)?;
        Ok(ev)
    }

    fn emit(&mut self, event: &WatchEvent) -> Result<(), WatchError> {
        if let Some(log) = self.event_log.as_mut() {
            log.record(event)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use cq_protocol::{DeviceInfo, DeviceRole};

    use super::*;

    fn test_device() -> DeviceInfo {
        DeviceInfo {
            id: "rtlsdr:0".to_string(),
            label: "RTL-SDR Blog V4".to_string(),
            driver: "sim".to_string(),
            min_freq_hz: 500_000,
            max_freq_hz: 1_766_000_000,
            max_sample_rate_hz: 2_400_000,
            role: DeviceRole::Sentinel,
            can_tx: false,
        }
    }

    #[test]
    fn emits_30s_warn_preempts_for_satpass_and_restores_scan() {
        let mut arb = DeviceArbiter::new();
        arb.register_device(test_device());

        let warned: Arc<Mutex<Vec<(u32, f64)>>> = Arc::new(Mutex::new(Vec::new()));
        let warned_clone = Arc::clone(&warned);

        let log_path =
            std::env::temp_dir().join(format!("cq-engine-watch-test-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&log_path);
        let jsonl = JsonlEventLog::open(&log_path).expect("open jsonl");

        let cfg = WatchConfig::new("rtlsdr:0", ItuRegion::ItuR1Es, 145_700_000);
        let mut machine = WatchMachine::new(cfg)
            .expect("watch machine")
            .with_ui_warn_hook(Box::new(move |pass, dt| {
                warned_clone.lock().expect("lock").push((pass.norad_id, dt));
            }))
            .with_event_log(Box::new(jsonl));

        machine.set_scheduled_passes(vec![PassWindow {
            name: "METEOR-M2 4".to_string(),
            norad_id: 59051,
            aos_unix_s: 1000.0,
            tca_unix_s: 1300.0,
            los_unix_s: 1600.0,
            max_elevation_deg: 62.0,
            aos_azimuth_deg: 180.0,
            los_azimuth_deg: 350.0,
            downlink_freq_hz: 137_900_000.0,
        }]);

        machine.start(&mut arb, 900.0).expect("start");
        assert!(matches!(machine.state(), WatchState::Scanning { .. }));

        // At 975 s (25 s before AOS): triggers 30 s UI warning hook.
        let warn_events = machine.tick(&mut arb, 975.0).expect("tick warn");
        assert_eq!(warn_events.len(), 1);
        assert!(matches!(
            warn_events[0].event,
            WatchEventKind::SatPreWarn {
                norad_id: 59051,
                ..
            }
        ));
        assert_eq!(warned.lock().expect("lock").len(), 1);

        // Second tick inside pre-warn window must not spam duplicate warning.
        let dup_events = machine.tick(&mut arb, 985.0).expect("tick dup");
        assert_eq!(dup_events, [] as [WatchEvent; 0]);

        // At 1000 s (AOS): preempts IdleScan lease with SatPass lease.
        let aos_events = machine.tick(&mut arb, 1000.0).expect("tick aos");
        assert_eq!(aos_events.len(), 1);
        assert!(matches!(
            aos_events[0].event,
            WatchEventKind::SatPassPreempted {
                norad_id: 59051,
                ..
            }
        ));
        assert_eq!(
            arb.active_lease("rtlsdr:0").expect("lease").priority,
            LeasePriority::SatPass
        );

        // At 1600 s (LOS): restores IdleScan lease.
        let los_events = machine.tick(&mut arb, 1600.0).expect("tick los");
        assert_eq!(los_events.len(), 1);
        assert!(matches!(
            los_events[0].event,
            WatchEventKind::SatPassCompleted {
                norad_id: 59051,
                ..
            }
        ));
        assert_eq!(
            arb.active_lease("rtlsdr:0").expect("lease").priority,
            LeasePriority::IdleScan
        );

        machine.stop(&mut arb, 1610.0).expect("stop");
        assert!(arb.active_lease("rtlsdr:0").is_none());

        let lines = std::fs::read_to_string(&log_path).expect("read jsonl");
        assert_eq!(lines.lines().count(), 5);
        let _ = std::fs::remove_file(&log_path);
    }

    #[test]
    fn rejects_unknown_decoder_id() {
        let mut cfg = WatchConfig::new("rtlsdr:0", ItuRegion::ItuR1Es, 145_700_000);
        cfg.decoder_ids = vec!["nonexistent".to_string()];
        assert!(matches!(
            WatchMachine::new(cfg),
            Err(WatchError::UnknownDecoder(_))
        ));
    }
}
