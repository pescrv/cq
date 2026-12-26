//! `TxPipeline` heartbeat supervisor wired directly to `cq_hw::TxSafetyInterlock`
//! (`ItuR1Es` / regional allocation enforcement, Time-Out Timer, and 500 ms dead-man's switch).

use cq_dsp::{AmModulator, CwModulator, FmModulator, SsbModulator};
use cq_hw::{HwError, TxSafetyInterlock};
use cq_protocol::{ItuRegion, LeasePriority};
use num_complex::Complex32;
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
    #[error("TX pipeline is already transmitting")]
    AlreadyTransmitting,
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
    ///
    /// Rejects re-arming while actively transmitting so timers and leases cannot leak.
    pub fn arm(&mut self, freq_hz: u64) -> Result<(), TxPipelineError> {
        if matches!(self.state, TxPipelineState::Transmitting { .. }) {
            return Err(TxPipelineError::AlreadyTransmitting);
        }
        self.interlock.validate_tx_frequency(freq_hz)?;
        self.tx_started_ms = None;
        self.last_heartbeat_ms = None;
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
            if let Some(info) = arb.device_info(device_id) {
                if !info.can_tx {
                    return Err(TxPipelineError::Arbiter(ArbiterError::DeviceRxOnly(
                        device_id.to_string(),
                    )));
                }
            }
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
        self.last_heartbeat_ms = Some(
            self.last_heartbeat_ms
                .map_or(now_ms, |prev| prev.max(now_ms)),
        );
        Ok(())
    }

    /// Verify TOT and dead-man's switch; automatically aborts & disarms on any violation.
    pub fn check_limits(&mut self, now_ms: u64) -> Result<(), TxPipelineError> {
        let (Some(started_ms), Some(last_hb_ms)) = (self.tx_started_ms, self.last_heartbeat_ms)
        else {
            return Err(TxPipelineError::NotTransmitting);
        };
        let elapsed_secs =
            u32::try_from(now_ms.saturating_sub(started_ms) / 1000).unwrap_or(u32::MAX);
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

    /// Guard helper for loopback-only waveform generation.
    ///
    /// Strictly enforces that the pipeline is actively transmitting, within legal
    /// ITU regional allocations, within TOT, and holding a fresh 500 ms heartbeat.
    fn require_active_loopback(&mut self, now_ms: u64) -> Result<(), TxPipelineError> {
        let freq_hz = match self.state {
            TxPipelineState::Transmitting { freq_hz } => freq_hz,
            TxPipelineState::Disarmed | TxPipelineState::Aborted => {
                return Err(TxPipelineError::NotArmed);
            }
            TxPipelineState::Armed { .. } => {
                return Err(TxPipelineError::NotTransmitting);
            }
        };
        self.interlock.validate_tx_frequency(freq_hz)?;
        self.check_limits(now_ms)?;
        Ok(())
    }

    /// Generate loopback-only CW Morse IQ samples into `out` after enforcing TX safety.
    pub fn generate_cw_loopback(
        &mut self,
        now_ms: u64,
        modulator: &mut CwModulator,
        text: &str,
        out: &mut [Complex32],
    ) -> Result<usize, TxPipelineError> {
        if let Err(err) = self.require_active_loopback(now_ms) {
            out.fill(Complex32::new(0.0, 0.0));
            return Err(err);
        }
        Ok(modulator.encode_morse_text(text, out))
    }

    /// Generate loopback-only CW key-gate IQ samples into `out` after enforcing TX safety.
    pub fn generate_cw_key_loopback(
        &mut self,
        now_ms: u64,
        modulator: &mut CwModulator,
        key_down: bool,
        out: &mut [Complex32],
    ) -> Result<usize, TxPipelineError> {
        if let Err(err) = self.require_active_loopback(now_ms) {
            out.fill(Complex32::new(0.0, 0.0));
            return Err(err);
        }
        Ok(modulator.process_key(key_down, out))
    }

    /// Generate loopback-only FM (NFM/WFM) IQ samples into `out` after enforcing TX safety.
    pub fn generate_fm_loopback(
        &mut self,
        now_ms: u64,
        modulator: &mut FmModulator,
        audio: &[f32],
        out: &mut [Complex32],
    ) -> Result<usize, TxPipelineError> {
        if let Err(err) = self.require_active_loopback(now_ms) {
            out.fill(Complex32::new(0.0, 0.0));
            return Err(err);
        }
        Ok(modulator.process(audio, out))
    }

    /// Generate loopback-only AM IQ samples into `out` after enforcing TX safety.
    pub fn generate_am_loopback(
        &mut self,
        now_ms: u64,
        modulator: &mut AmModulator,
        audio: &[f32],
        out: &mut [Complex32],
    ) -> Result<usize, TxPipelineError> {
        if let Err(err) = self.require_active_loopback(now_ms) {
            out.fill(Complex32::new(0.0, 0.0));
            return Err(err);
        }
        Ok(modulator.process(audio, out))
    }

    /// Generate loopback-only SSB (USB/LSB) IQ samples into `out` after enforcing TX safety.
    pub fn generate_ssb_loopback(
        &mut self,
        now_ms: u64,
        modulator: &mut SsbModulator,
        audio: &[f32],
        out: &mut [Complex32],
    ) -> Result<usize, TxPipelineError> {
        if let Err(err) = self.require_active_loopback(now_ms) {
            out.fill(Complex32::new(0.0, 0.0));
            return Err(err);
        }
        Ok(modulator.process(audio, out))
    }
}

#[cfg(test)]
mod tests {
    use cq_dsp::Sideband;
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

    #[test]
    fn loopback_waveforms_succeed_when_armed_with_fresh_heartbeat() {
        let sr = 12_000.0_f32;
        let audio: Vec<f32> = (0..256)
            .map(|i| 0.5 * (std::f32::consts::TAU * 1_000.0 * (i as f32) / sr).sin())
            .collect();
        let mut out = vec![Complex32::new(0.0, 0.0); 256];

        let mut tx = TxPipeline::new(ItuRegion::ItuR1Es);
        tx.arm(145_775_000).expect("arm legal 2m freq");
        tx.start_tx(1_000, None).expect("start tx");

        let mut cw = CwModulator::standard(sr, 20.0);
        let cw_written = tx
            .generate_cw_key_loopback(1_100, &mut cw, true, &mut out)
            .expect("cw key loopback");
        assert_eq!(cw_written, 256);
        assert!(out.iter().any(|s| s.norm() > 0.1));

        let mut morse_out = vec![Complex32::new(0.0, 0.0); cw.morse_sample_len("CQ")];
        cw.reset();
        let morse_written = tx
            .generate_cw_loopback(1_200, &mut cw, "CQ", &mut morse_out)
            .expect("cw morse loopback");
        assert_eq!(morse_written, morse_out.len());
        assert!(morse_out.iter().any(|s| s.norm() > 0.9));

        let mut fm = FmModulator::nfm(sr);
        let fm_written = tx
            .generate_fm_loopback(1_300, &mut fm, &audio, &mut out)
            .expect("fm loopback");
        assert_eq!(fm_written, 256);
        assert!(out.iter().all(|s| s.norm() <= 1.0 + 1.0e-5));

        let mut am = AmModulator::standard(sr);
        let am_written = tx
            .generate_am_loopback(1_400, &mut am, &audio, &mut out)
            .expect("am loopback");
        assert_eq!(am_written, 256);
        assert!(out.iter().all(|s| s.norm() <= 1.0 + 1.0e-5));

        let mut ssb = SsbModulator::new(Sideband::Usb);
        let ssb_written = tx
            .generate_ssb_loopback(1_450, &mut ssb, &audio, &mut out)
            .expect("ssb loopback");
        assert_eq!(ssb_written, 256);
        assert!(out.iter().any(|s| s.norm() > 0.05));
    }

    #[test]
    fn loopback_waveforms_reject_disarmed_armed_only_expired_and_out_of_band() {
        let mut out = vec![Complex32::new(1.0, 1.0); 64];
        let audio = vec![0.25_f32; 64];
        let mut fm = FmModulator::nfm(12_000.0);
        let mut cw = CwModulator::standard(12_000.0, 20.0);
        let mut am = AmModulator::standard(12_000.0);
        let mut ssb = SsbModulator::new(Sideband::Lsb);

        // Disarmed rejects and clears output buffer.
        let mut tx = TxPipeline::new(ItuRegion::ItuR1Es);
        assert_eq!(
            tx.generate_fm_loopback(0, &mut fm, &audio, &mut out),
            Err(TxPipelineError::NotArmed)
        );
        assert!(out.iter().all(|s| *s == Complex32::new(0.0, 0.0)));

        // Out-of-band arm fails (ItuR1Es rejects 147 MHz).
        assert!(matches!(
            tx.arm(147_000_000),
            Err(TxPipelineError::Safety(HwError::TxOutOfBand { .. }))
        ));

        // Armed but not yet keyed rejects with NotTransmitting.
        tx.arm(145_775_000).expect("arm");
        assert_eq!(
            tx.generate_am_loopback(100, &mut am, &audio, &mut out),
            Err(TxPipelineError::NotTransmitting)
        );

        // Expired dead-man's switch (> 500 ms since last heartbeat) aborts and zeroes output.
        tx.start_tx(1_000, None).expect("start tx");
        out.fill(Complex32::new(0.5, 0.5));
        assert!(matches!(
            tx.generate_ssb_loopback(1_501, &mut ssb, &audio, &mut out),
            Err(TxPipelineError::Safety(HwError::DeadmanExpired { .. }))
        ));
        assert_eq!(tx.state(), TxPipelineState::Aborted);
        assert!(out.iter().all(|s| *s == Complex32::new(0.0, 0.0)));

        // Subsequent loopback call while aborted is rejected.
        assert_eq!(
            tx.generate_cw_key_loopback(1_510, &mut cw, true, &mut out),
            Err(TxPipelineError::NotArmed)
        );
    }

    #[test]
    fn tot_check_saturates_instead_of_wrapping_u32() {
        let mut tx = TxPipeline::new(ItuRegion::ItuR1Es);
        tx.arm(145_775_000).expect("arm");
        tx.start_tx(0, None).expect("start");

        // Exactly (u32::MAX + 1) seconds in ms would truncate to 0 under `as u32`,
        // bypassing the Time-Out Timer.
        let wrap_ms = (u64::from(u32::MAX) + 1) * 1_000;
        assert!(matches!(
            tx.check_limits(wrap_ms),
            Err(TxPipelineError::Safety(HwError::TxTimeoutExceeded {
                elapsed_secs: u32::MAX,
                max_secs: 180,
            }))
        ));
        assert_eq!(tx.state(), TxPipelineState::Aborted);

        // u64::MAX must also saturate cleanly.
        let mut tx2 = TxPipeline::new(ItuRegion::ItuR1Es);
        tx2.arm(7_074_000).expect("arm");
        tx2.start_tx(1_000, None).expect("start");
        assert!(matches!(
            tx2.check_limits(u64::MAX),
            Err(TxPipelineError::Safety(HwError::TxTimeoutExceeded {
                elapsed_secs: u32::MAX,
                max_secs: 180,
            }))
        ));
        assert_eq!(tx2.state(), TxPipelineState::Aborted);
    }

    #[test]
    fn heartbeat_never_moves_backward_on_clock_regression() {
        let mut tx = TxPipeline::new(ItuRegion::ItuR1Es);
        tx.arm(145_775_000).expect("arm");
        tx.start_tx(1_000, None).expect("start");

        assert!(tx.heartbeat(1_200).is_ok());
        // Stale/regressed timestamp must not push last_heartbeat_ms backward.
        assert!(tx.heartbeat(900).is_ok());
        // 499 ms after 1_200 ms is still within the 500 ms dead-man window.
        assert!(tx.check_limits(1_699).is_ok());
        // 501 ms after 1_200 ms expires on schedule.
        assert!(matches!(
            tx.check_limits(1_701),
            Err(TxPipelineError::Safety(HwError::DeadmanExpired {
                idle_ms: 501,
                timeout_ms: 500,
            }))
        ));
    }

    #[test]
    fn arm_rejects_while_transmitting_and_start_tx_rejects_rx_only_device() {
        let rx_only = DeviceInfo {
            id: "rtlsdr:rx".to_string(),
            label: "RTL-SDR RX Only".to_string(),
            driver: "sim".to_string(),
            min_freq_hz: 500_000,
            max_freq_hz: 1_766_000_000,
            max_sample_rate_hz: 2_400_000,
            role: DeviceRole::Sentinel,
            can_tx: false,
        };
        let mut arb = DeviceArbiter::new();
        arb.register_device(rx_only);
        arb.register_device(tx_device());

        let mut tx = TxPipeline::new(ItuRegion::ItuR1Es);
        tx.arm(145_775_000).expect("arm legal");

        // Must refuse to acquire a TX lease on an RX-only device.
        assert_eq!(
            tx.start_tx(1_000, Some((&mut arb, "rtlsdr:rx", 2_000_000))),
            Err(TxPipelineError::Arbiter(ArbiterError::DeviceRxOnly(
                "rtlsdr:rx".to_string()
            )))
        );
        assert!(arb.active_lease("rtlsdr:rx").is_none());
        assert_eq!(
            tx.state(),
            TxPipelineState::Armed {
                freq_hz: 145_775_000
            }
        );

        // Start cleanly on a TX-capable device; re-arming while transmitting must fail
        // without clobbering the active lease or timers.
        tx.start_tx(1_000, Some((&mut arb, "hackrf:0", 2_000_000)))
            .expect("start on tx device");
        assert_eq!(tx.arm(7_074_000), Err(TxPipelineError::AlreadyTransmitting));
        assert_eq!(
            tx.state(),
            TxPipelineState::Transmitting {
                freq_hz: 145_775_000
            }
        );
        assert_eq!(
            arb.active_lease("hackrf:0").expect("tx lease").priority,
            LeasePriority::Tx
        );
        assert!(tx.heartbeat(1_250).is_ok());

        tx.stop(Some(&mut arb));
        assert!(arb.active_lease("hackrf:0").is_none());
        // After stop, ItuR1Es guard remains fully enforced.
        assert!(matches!(
            tx.arm(146_520_000),
            Err(TxPipelineError::Safety(HwError::TxOutOfBand {
                region: ItuRegion::ItuR1Es,
                freq_hz: 146_520_000,
            }))
        ));
    }
}
