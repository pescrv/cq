//! The two ways `serve` watches with one receiver: a sweep over a wider range, and one
//! window held still. Receive only. The caller says when; nothing here is scheduled.

use std::time::{Duration, Instant};

use cq_engine::{sweep_centers, usable_half_hz, window_center, DC_BLIND_HZ};
use cq_protocol::{SweepStartParams, WindowWatchParams};
use serde_json::{json, Value};

use super::{ServeState, COMMAND_TIMEOUT};
use crate::history::{now_ms, SweepPlan};

pub const DEFAULT_RATE_HZ: u32 = 2_400_000;
const DEFAULT_DWELL_MS: u32 = 1_000;
/// Long enough for two 160 ms frames of the signal detector after the receiver settles.
const DWELL_RANGE_MS: std::ops::RangeInclusive<u32> = 500..=60_000;
const RATE_RANGE_HZ: std::ops::RangeInclusive<u32> = 250_000..=10_000_000;

/// Where the receiver was before a sweep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Tuning {
    center_hz: u64,
    sample_rate_hz: u32,
}

struct Active {
    start_hz: u64,
    end_hz: u64,
    dwell: Duration,
    plan: SweepPlan,
    next: usize,
    since: Instant,
    started_ms: u64,
    hops: u64,
    previous: Tuning,
}

#[derive(Default)]
pub(super) struct Watching {
    active: Option<Active>,
    /// A tuning still to be restored: the receiver was away when the sweep ended.
    restore: Option<Tuning>,
    /// Why the last sweep ended.
    ended: Option<String>,
}

impl ServeState {
    pub(crate) fn sweeping(&self) -> bool {
        self.watching.active.is_some()
    }

    /// Refused during a sweep: what would be decoded or recorded keeps changing.
    pub(super) fn reject_sweeping(&self, what: &str) -> Result<(), String> {
        if self.sweeping() {
            Err(format!(
                "{what} is refused during a sweep; stop it first (sweep.stop)"
            ))
        } else {
            Ok(())
        }
    }

    fn reject_busy(&self) -> Result<(), String> {
        let disk = self.live.disk_status();
        let mut busy = Vec::new();
        if !self.decoders.listening().is_empty() {
            busy.push("a decoder is running");
        }
        if disk.audio.is_some() {
            busy.push("audio is being recorded");
        }
        if disk.iq.is_some() {
            busy.push("IQ is being recorded");
        }
        if busy.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "the receiver is in use ({}); stop that first. Nothing was changed",
                busy.join(", ")
            ))
        }
    }

    fn tuning(&self) -> Tuning {
        Tuning {
            center_hz: self.center_freq_hz.round() as u64,
            sample_rate_hz: self.sample_rate_hz.round() as u32,
        }
    }

    /// Rate and centre, without ending a sweep.
    fn set_tuning(&mut self, to: Tuning) -> Result<(), String> {
        if self.tuning().sample_rate_hz != to.sample_rate_hz {
            self.live
                .set_sample_rate(to.sample_rate_hz, COMMAND_TIMEOUT)
                .map_err(|e| format!("source set_sample_rate failed: {e}"))?;
        }
        if self.live.status().center_freq_hz != to.center_hz {
            self.live
                .tune(to.center_hz, COMMAND_TIMEOUT)
                .map_err(|e| format!("source tune failed: {e}"))?;
        }
        self.sync_live();
        Ok(())
    }

    fn check_reachable(&self, centers: &[u64]) -> Result<(), String> {
        let device = self.live.status().device;
        match centers
            .iter()
            .find(|&&c| c < device.min_freq_hz || c > device.max_freq_hz)
        {
            Some(c) => Err(format!(
                "the receiver cannot tune to {c} Hz (it covers {}..{} Hz)",
                device.min_freq_hz, device.max_freq_hz
            )),
            None => Ok(()),
        }
    }

    fn checked_rate(&self, rate: Option<u32>) -> Result<u32, String> {
        self.reject_recording("the tuning")?;
        if !self.running {
            return Err("the source is stopped: nothing would be received".to_string());
        }
        let rate = rate.unwrap_or(DEFAULT_RATE_HZ);
        if RATE_RANGE_HZ.contains(&rate) {
            Ok(rate)
        } else {
            Err("sampleRateHz must be within 250000..=10000000".to_string())
        }
    }

    pub(super) fn start_sweep(&mut self, p: &SweepStartParams) -> Result<Value, String> {
        if self.sweeping() {
            return Err("a sweep is already running; stop it first".to_string());
        }
        let rate = self.checked_rate(p.sample_rate_hz)?;
        let dwell = p.dwell_ms.unwrap_or(DEFAULT_DWELL_MS);
        if !DWELL_RANGE_MS.contains(&dwell) {
            return Err("dwellMs must be within 500..=60000".to_string());
        }
        let centers = sweep_centers(p.start_hz, p.end_hz, rate)?;
        self.check_reachable(&centers)?;
        self.reject_busy()?;
        // A restore still owed is where the receiver belongs, not where it is stuck.
        let previous = self
            .watching
            .restore
            .take()
            .unwrap_or_else(|| self.tuning());
        let plan = SweepPlan {
            sample_rate_hz: rate,
            centers,
        };
        self.history().set_sweep(Some(plan.clone()));
        if let Err(err) = self.set_tuning(Tuning {
            center_hz: plan.centers[0],
            sample_rate_hz: rate,
        }) {
            self.history().set_sweep(None);
            self.restore_tuning(previous);
            return Err(format!("the sweep did not start: {err}"));
        }
        self.watching.ended = None;
        self.watching.active = Some(Active {
            start_hz: p.start_hz,
            end_hz: p.end_hz,
            dwell: Duration::from_millis(u64::from(dwell)),
            plan,
            next: 1,
            since: Instant::now(),
            started_ms: now_ms(),
            hops: 0,
            previous,
        });
        self.announce_sweep();
        Ok(self.sweep_status())
    }

    fn restore_tuning(&mut self, to: Tuning) {
        if let Err(err) = self.set_tuning(to) {
            eprintln!("cq-sentinel serve: warning: tuning not restored yet: {err}");
            self.watching.restore = Some(to);
        }
    }

    /// End the sweep, if one runs, and go back to where the receiver was.
    pub(super) fn end_sweep(&mut self, why: &str) {
        let Some(active) = self.watching.active.take() else {
            return;
        };
        self.watching.ended = Some(why.to_string());
        self.history().set_sweep(None);
        self.restore_tuning(active.previous);
        self.announce_sweep();
    }

    /// Move on when the time on a window is over. Called many times a second.
    pub(super) fn sweep_tick(&mut self) {
        if let Some(to) = self.watching.restore {
            if self.live.status().running && self.set_tuning(to).is_ok() {
                self.watching.restore = None;
            }
        }
        let Some(active) = self.watching.active.as_mut() else {
            return;
        };
        let status = self.live.status();
        if !status.running {
            // Wait for a reconnection; the time on this window starts again after it.
            active.since = Instant::now();
            if status.recovery.is_none() {
                self.end_sweep("the source failed");
            }
            return;
        }
        if active.plan.centers.len() < 2 || active.since.elapsed() < active.dwell {
            return;
        }
        let center = active.plan.centers[active.next % active.plan.centers.len()];
        if let Err(err) = self.live.tune(center, COMMAND_TIMEOUT) {
            // A receiver that just failed is handled above on a later tick.
            if self.live.status().running {
                self.end_sweep(&format!("tuning failed: {err}"));
            }
            return;
        }
        active.next = (active.next + 1) % active.plan.centers.len();
        active.hops += 1;
        active.since = Instant::now();
        self.sync_live();
    }

    fn announce_sweep(&self) {
        self.decoders
            .hub
            .publish("sweep.changed", self.sweep_brief());
    }

    /// What the state and the event say: enough for a client to know the receiver is moving.
    pub(super) fn sweep_brief(&self) -> Value {
        self.watching.active.as_ref().map_or_else(
            || json!({ "active": false }),
            |a| json!({ "active": true, "startHz": a.start_hz, "endHz": a.end_hz }),
        )
    }

    pub(super) fn sweep_status(&self) -> Value {
        let mut out = self.sweep_brief();
        if let Some(a) = &self.watching.active {
            let windows = a.plan.centers.len();
            let pass = a.dwell.as_secs_f64() * windows as f64;
            let fields = json!({
                "dwellMs": a.dwell.as_millis() as u64,
                "sampleRateHz": a.plan.sample_rate_hz,
                "windows": windows,
                "passSeconds": pass,
                "startedMs": a.started_ms,
                "hops": a.hops,
                "centerHz": self.center_freq_hz.round() as u64,
                "previous": tuning_json(a.previous),
                "note": if windows > 1 {
                    format!(
                        "each frequency is listened to only part of the time: a transmission \
                         shorter than about {pass:.0} s can be missed"
                    )
                } else {
                    "the range fits one window, which is watched without hopping".to_string()
                },
            });
            merge(&mut out, fields);
        } else {
            merge(
                &mut out,
                json!({
                    "ended": self.watching.ended,
                    "restorePending": self.watching.restore.map(tuning_json),
                }),
            );
        }
        out
    }

    pub(super) fn stop_sweep(&mut self) -> Result<Value, String> {
        if !self.sweeping() {
            return Err("no sweep is running".to_string());
        }
        self.end_sweep("stopped");
        Ok(self.sweep_status())
    }

    pub(super) fn watch_window(&mut self, p: &WindowWatchParams) -> Result<Value, String> {
        let rate = self.checked_rate(p.sample_rate_hz)?;
        let center = match (p.center_hz, p.start_hz, p.end_hz) {
            (Some(center), None, None) => center,
            (None, Some(start), Some(end)) => window_center(start, end, rate)?,
            _ => return Err("give centerHz, or startHz and endHz".to_string()),
        };
        self.check_reachable(&[center])?;
        self.reject_busy()?;
        self.end_sweep("replaced by a fixed window");
        let previous = self
            .watching
            .restore
            .take()
            .unwrap_or_else(|| self.tuning());
        if let Err(err) = self.set_tuning(Tuning {
            center_hz: center,
            sample_rate_hz: rate,
        }) {
            self.restore_tuning(previous);
            return Err(err);
        }
        let half = usable_half_hz(rate);
        Ok(json!({
            "centerHz": center,
            "sampleRateHz": rate,
            "loHz": center.saturating_sub(half),
            "hiHz": center + half,
            "blindLoHz": center.saturating_sub(DC_BLIND_HZ),
            "blindHiHz": center + DC_BLIND_HZ,
            "previous": tuning_json(previous),
        }))
    }
}

fn tuning_json(t: Tuning) -> Value {
    json!({ "centerHz": t.center_hz, "sampleRateHz": t.sample_rate_hz })
}

fn merge(into: &mut Value, from: Value) {
    if let (Some(into), Value::Object(from)) = (into.as_object_mut(), from) {
        into.extend(from);
    }
}
