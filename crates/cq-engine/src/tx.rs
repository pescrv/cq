//! `TxPipeline` heartbeat supervisor wired directly to `cq_hw::TxSafetyInterlock`
//! (`ItuR1Es` / regional allocation enforcement, Time-Out Timer, and 500 ms dead-man's switch).

use cq_hw::{HwError, TxSafetyInterlock};
use cq_protocol::{ItuRegion, LeasePriority};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{ArbiterError, DeviceArbiter, HardwareLease};

/// Current state of the supervised transmit pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TxPipelineState {
    Disarmed,
    Armed { freq_hz: u64 },
    Transmitting { freq_hz: u64 },
    Aborted,
}

/// Errors returned by [`TxPipeline`].
#[derive(Debug, Error, PartialEq, Eq)]
pub enum TxPipelineError {
    #[error("TX safety interlock tripped: {0}")]
    Safety(#[from] HwError),
    #[error("TX pipeline is not armed")]
    NotArmed,
    #[error("TX pipeline is not transmitting")]
    NotTransmitting,
    #[error("arbiter error: {0}")]
    Arbiter(#[from] ArbiterError),
}

/// Supervised transmit state machine enforcing regional ITU allocations,
/// Time-Out Timer (TOT), and the 500 ms dead-man's switch heartbeat.
pub struct TxPipeline {
    interlock: TxSafetyInterlock,
    state: TxPipelineState,
    tx_started_ms: Option<u64>,
    last_heartbeat_ms: Option<u64>,
    active_lease: Option<HardwareLease>,
    abort_reason: Option<String>,
}

impl TxPipeline {
    /// Construct a pipeline enforcing the default TOT (180 s) and dead-man's switch (500 ms).
    pub fn new(region: ItuRegion) -> Self {
        Self::with_interlock(TxSafetyInterlock::new(region))
    }

    pub fn with_interlock(interlock: TxSafetyInterlock) -> Self {
        Self {
            interlock,
            state: TxPipelineState::Disarmed,
            tx_started_ms: None,
            last_heartbeat_ms: None,
            active_lease: None,
            abort_reason: None,
        }
    }

    pub fn interlock(&self) -> &TxSafetyInterlock {
        &self.interlock
    }

    pub fn state(&self) -> TxPipelineState {
        self.state
    }

    pub fn abort_reason(&self) -> Option<&str> {
        self.abort_reason.as_deref()
    }

    /// Arm the pipeline for `freq_hz` only if it passes regional ITU allocation checks.
    pub fn arm(&mut self, freq_hz: u64) -> Result<(), TxPipelineError> {
        self.interlock.validate_tx_frequency(freq_hz)?;
        self.abort_reason = None;
        self.state = TxPipelineState::Armed { freq_hz };
        Ok(())
    }

    /// Begin transmitting at `now_ms`, optionally acquiring an exclusive `Tx` lease on `arbiter`.
    pub fn start_tx(
        &mut self,
        now_ms: u64,
        arbiter: Option<(&mut DeviceArbiter, &str, u32)>,
    ) -> Result<(), TxPipelineError> {
        let TxPipelineState::Armed { freq_hz } = self.state else {
            return Err(TxPipelineError::NotArmed);
        };
        // Re-verify allocation immediately prior to keying.
        self.interlock.validate_tx_frequency(freq_hz)?;

        if let Some((arb, device_id, sample_rate_hz)) = arbiter {
            let (lease, _) = arb.acquire_lease(
                device_id,
                "tx-pipeline",
                LeasePriority::Tx,
                freq_hz,
                sample_rate_hz,
            )?;
            self.active_lease = Some(lease);
        }

        self.tx_started_ms = Some(now_ms);
        self.last_heartbeat_ms = Some(now_ms);
        self.state = TxPipelineState::Transmitting { freq_hz };
        Ok(())
    }

    /// Refresh the 500 ms dead-man's switch heartbeat while transmitting.
    pub fn heartbeat(&mut self, now_ms: u64) -> Result<(), TxPipelineError> {
        if !matches!(self.state, TxPipelineState::Transmitting { .. }) {
            return Err(TxPipelineError::NotTransmitting);
        }
        self.check_limits(now_ms)?;
        self.last_heartbeat_ms = Some(now_ms);
        Ok(())
    }

    /// Verify TOT and dead-man's switch; automatically aborts & disarms on any violation.
    pub fn check_limits(&mut self, now_ms: u64) -> Result<(), TxPipelineError> {
        let (Some(started_ms), Some(last_hb_ms)) = (self.tx_started_ms, self.last_heartbeat_ms)
        else {
            return Err(TxPipelineError::NotTransmitting);
        };
        let elapsed_secs = (now_ms.saturating_sub(started_ms) / 1000) as u32;
        let idle_ms = now_ms.saturating_sub(last_hb_ms);

        if let Err(err) = self.interlock.check_runtime_limits(elapsed_secs, idle_ms) {
            self.state = TxPipelineState::Aborted;
            self.tx_started_ms = None;
            self.last_heartbeat_ms = None;
            self.abort_reason = Some(err.to_string());
            return Err(TxPipelineError::Safety(err));
        }
        Ok(())
    }

    /// Cleanly unkey and release any active `Tx` lease from `arbiter`.
    pub fn stop(&mut self, arbiter: Option<&mut DeviceArbiter>) {
        if let (Some(arb), Some(lease)) = (arbiter, self.active_lease.take()) {
            arb.release_lease(&lease.device_id, lease.lease_id);
        } else {
            self.active_lease = None;
        }
        self.tx_started_ms = None;
        self.last_heartbeat_ms = None;
        self.state = TxPipelineState::Disarmed;
    }
}

#[cfg(test)]
mod tests {
    use cq_protocol::{DeviceInfo, DeviceRole};

    use super::*;

    fn tx_device() -> DeviceInfo {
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
    fn enforces_itu_r1_es_band_limits_on_arm() {
        let mut tx = TxPipeline::new(ItuRegion::ItuR1Es);
        assert!(matches!(
            tx.arm(146_500_000),
            Err(TxPipelineError::Safety(HwError::TxOutOfBand { .. }))
        ));
        assert!(matches!(
            tx.arm(7_250_000),
            Err(TxPipelineError::Safety(HwError::TxOutOfBand { .. }))
        ));
        assert!(tx.arm(145_775_000).is_ok());
        assert_eq!(
            tx.state(),
            TxPipelineState::Armed {
                freq_hz: 145_775_000
            }
        );
    }

    #[test]
    fn deadman_500ms_and_tot_abort_transmission() {
        let mut arb = DeviceArbiter::new();
        arb.register_device(tx_device());
        arb.acquire_lease("hackrf:0", "ui", LeasePriority::Ui, 145_775_000, 2_000_000)
            .expect("ui lease");

        let mut tx = TxPipeline::new(ItuRegion::ItuR1Es);
        tx.arm(145_775_000).expect("arm");
        tx.start_tx(1_000, Some((&mut arb, "hackrf:0", 2_000_000)))
            .expect("start tx");
        assert_eq!(
            arb.active_lease("hackrf:0").expect("lease").priority,
            LeasePriority::Tx
        );

        // Regular heartbeats within 500 ms keep TX alive.
        assert!(tx.heartbeat(1_300).is_ok());
        assert!(tx.heartbeat(1_700).is_ok());

        // Missing heartbeat > 500 ms trips dead-man's switch and aborts TX.
        assert!(matches!(
            tx.check_limits(2_201),
            Err(TxPipelineError::Safety(HwError::DeadmanExpired { .. }))
        ));
        assert_eq!(tx.state(), TxPipelineState::Aborted);
        assert!(tx.abort_reason().is_some());
        tx.stop(Some(&mut arb));
        assert!(arb.active_lease("hackrf:0").is_none());

        // TOT check (180 s default).
        let mut tx2 = TxPipeline::new(ItuRegion::ItuR1Es);
        tx2.arm(7_074_000).expect("arm 40m");
        tx2.start_tx(0, None).expect("start");
        for t in (400..=179_600).step_by(400) {
            tx2.heartbeat(t).expect("hb");
        }
        assert!(matches!(
            tx2.check_limits(180_000),
            Err(TxPipelineError::Safety(HwError::TxTimeoutExceeded { .. }))
        ));
        assert_eq!(tx2.state(), TxPipelineState::Aborted);
    }
}
