//! Host diagnostics and non-destructive `--fix` dry-run remediation planner.

use cq_decoders::DecoderRegistry;
use cq_dsp::{iq_ring, mean_power_dbfs};
use cq_engine::DeviceArbiter;
use cq_hw::{run_host_diagnostics, SdrBackend, SimDevice, TxSafetyInterlock};
use cq_protocol::{CheckStatus, DoctorCheck, DoctorReport, ItuRegion, LeasePriority};

/// Execute a deterministic in-memory engine self-test using `SimDevice`, `IqRing`,
/// `DeviceArbiter`, `TxSafetyInterlock`, and `DecoderRegistry`.
pub fn run_engine_self_test() -> DoctorCheck {
    let mut sim = SimDevice::new(145_775_000, 2_048_000);
    let mut arbiter = DeviceArbiter::new();
    arbiter.register_device(sim.info().clone());

    let lease = match arbiter.acquire_lease(
        "sim:0",
        "doctor",
        LeasePriority::IdleScan,
        145_775_000,
        2_048_000,
    ) {
        Ok((l, _)) => l,
        Err(err) => {
            return DoctorCheck {
                id: "engine_selftest".to_string(),
                status: CheckStatus::Fail,
                summary: format!("DeviceArbiter lease failed: {err}"),
                remediation: None,
            };
        }
    };

    let (mut tx, mut rx) = iq_ring(4);
    let block = match sim.read_block(1024) {
        Ok(b) => b,
        Err(err) => {
            return DoctorCheck {
                id: "engine_selftest".to_string(),
                status: CheckStatus::Fail,
                summary: format!("SimDevice read failed: {err}"),
                remediation: None,
            };
        }
    };
    let pushed = tx.try_push(block);
    let popped = rx.try_pop();
    let released = arbiter.release_lease("sim:0", lease.lease_id);

    let Some(iq) = popped else {
        return DoctorCheck {
            id: "engine_selftest".to_string(),
            status: CheckStatus::Fail,
            summary: "IqRing pop returned empty block".to_string(),
            remediation: None,
        };
    };

    let power_dbfs = mean_power_dbfs(&iq.samples);
    let tx_guard = TxSafetyInterlock::new(ItuRegion::ItuR1Es);
    let oob_blocked = tx_guard.validate_tx_frequency(146_500_000).is_err();
    let decoders = DecoderRegistry.all().len();

    if pushed && released && oob_blocked && tx.dropped_blocks() == 0 && power_dbfs.is_finite() {
        DoctorCheck {
            id: "engine_selftest".to_string(),
            status: CheckStatus::Pass,
            summary: format!(
                "SimDevice+IqRing+DeviceArbiter OK (power={power_dbfs:.1} dBFS, dropped=0, itu_interlock=ok, decoders={decoders})"
            ),
            remediation: None,
        }
    } else {
        DoctorCheck {
            id: "engine_selftest".to_string(),
            status: CheckStatus::Fail,
            summary: "Self-test invariant failed".to_string(),
            remediation: None,
        }
    }
}

/// Build a safe, non-destructive remediation plan from diagnostic findings (dry-run only).
pub fn build_fix_plan(checks: &[DoctorCheck]) -> Vec<DoctorCheck> {
    let mut actions = Vec::new();
    let mut manual_only = 0usize;
    for check in checks {
        if !matches!(check.status, CheckStatus::Warn | CheckStatus::Fail) {
            continue;
        }
        let Some(remediation) = check
            .remediation
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            manual_only += 1;
            continue;
        };
        actions.push(DoctorCheck {
            id: format!("fix_plan_{}", check.id),
            status: CheckStatus::Info,
            summary: format!(
                "[dry-run] Would remediate `{}` (no system files modified)",
                check.id
            ),
            remediation: Some(remediation.to_string()),
        });
    }

    if actions.is_empty() && manual_only == 0 {
        actions.push(DoctorCheck {
            id: "doctor_fix_plan".to_string(),
            status: CheckStatus::Pass,
            summary: "[dry-run] No host remediations required; system state is clean".to_string(),
            remediation: None,
        });
    } else if actions.is_empty() {
        actions.push(DoctorCheck {
            id: "doctor_fix_plan".to_string(),
            status: CheckStatus::Info,
            summary: format!(
                "[dry-run] No automated remediations available; {manual_only} warning/failure check(s) require manual inspection"
            ),
            remediation: None,
        });
    } else {
        let planned = actions.len();
        let suffix = if manual_only > 0 {
            format!(" ({manual_only} additional check(s) require manual inspection)")
        } else {
            String::new()
        };
        actions.push(DoctorCheck {
            id: "doctor_fix_plan".to_string(),
            status: CheckStatus::Info,
            summary: format!(
                "[dry-run] {planned} remediation step(s) planned{suffix}; run the listed commands manually with appropriate privileges"
            ),
            remediation: None,
        });
    }

    actions
}

/// Build the complete [`DoctorReport`] combining `cq_hw::run_host_diagnostics()`,
/// the engine self-test, and optional non-destructive `--fix` dry-run planning.
pub fn build_doctor_report(fix: bool) -> DoctorReport {
    let mut checks = vec![DoctorCheck {
        id: "host".to_string(),
        status: CheckStatus::Info,
        summary: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        remediation: None,
    }];

    checks.extend(run_host_diagnostics());
    checks.push(run_engine_self_test());

    if fix {
        let plan = build_fix_plan(&checks);
        checks.extend(plan);
    }

    let healthy = checks.iter().all(|c| c.status != CheckStatus::Fail);
    DoctorReport {
        version: env!("CARGO_PKG_VERSION").to_string(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        healthy,
        checks,
    }
}

/// Render a [`DoctorReport`] in human-readable form without panicking on `BrokenPipe`.
pub(crate) fn print_doctor_human(report: &DoctorReport) -> crate::StdoutStatus {
    let header = format!(
        "cq-sentinel doctor v{} ({}/{}) — {}",
        report.version,
        report.os,
        report.arch,
        if report.healthy {
            "healthy"
        } else {
            "unhealthy"
        }
    );
    match crate::stdout_writeln(&header) {
        crate::StdoutStatus::Ok => {}
        other => return other,
    }
    for check in &report.checks {
        let tag = match check.status {
            CheckStatus::Pass => "PASS",
            CheckStatus::Warn => "WARN",
            CheckStatus::Fail => "FAIL",
            CheckStatus::Info => "INFO",
        };
        let line = format!("  [{tag}] {}: {}", check.id, check.summary);
        match crate::stdout_writeln(&line) {
            crate::StdoutStatus::Ok => {}
            other => return other,
        }
        if let Some(rem) = &check.remediation {
            let rem_line = format!("         remediation: {rem}");
            match crate::stdout_writeln(&rem_line) {
                crate::StdoutStatus::Ok => {}
                other => return other,
            }
        }
    }
    crate::StdoutStatus::Ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_fix_plan_is_dry_run_only_for_warnings_and_failures() {
        let checks = vec![
            DoctorCheck {
                id: "udev_rules".to_string(),
                status: CheckStatus::Warn,
                summary: "Missing RTL-SDR udev rule".to_string(),
                remediation: Some("sudo cp 20-rtlsdr.rules /etc/udev/rules.d/".to_string()),
            },
            DoctorCheck {
                id: "dvb_blacklist".to_string(),
                status: CheckStatus::Pass,
                summary: "Kernel module blacklisted".to_string(),
                remediation: Some("unused".to_string()),
            },
        ];

        let plan = build_fix_plan(&checks);
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[0].id, "fix_plan_udev_rules");
        assert_eq!(plan[0].status, CheckStatus::Info);
        assert!(plan[0].summary.contains("[dry-run]"));
        assert!(plan[0].summary.contains("no system files modified"));
        assert_eq!(plan[1].id, "doctor_fix_plan");
        assert_eq!(plan[1].status, CheckStatus::Info);
        assert!(plan[1].summary.contains("[dry-run]"));
    }

    #[test]
    fn build_fix_plan_clean_state_reports_no_actions_required() {
        let checks = vec![DoctorCheck {
            id: "engine_selftest".to_string(),
            status: CheckStatus::Pass,
            summary: "OK".to_string(),
            remediation: None,
        }];

        let plan = build_fix_plan(&checks);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].id, "doctor_fix_plan");
        assert_eq!(plan[0].status, CheckStatus::Pass);
        assert!(plan[0].summary.contains("[dry-run]"));
    }

    #[test]
    fn build_fix_plan_handles_blank_and_missing_remediations_and_non_ascii_paths() {
        let checks = vec![
            DoctorCheck {
                id: "engine_selftest".to_string(),
                status: CheckStatus::Fail,
                summary: "Permission denied reading /tmp/señal_📡/capture".to_string(),
                remediation: Some("   ".to_string()),
            },
            DoctorCheck {
                id: "missing_dir".to_string(),
                status: CheckStatus::Warn,
                summary: "Directory missing".to_string(),
                remediation: None,
            },
        ];

        let plan = build_fix_plan(&checks);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].id, "doctor_fix_plan");
        assert_eq!(plan[0].status, CheckStatus::Info);
        assert!(plan[0].summary.contains("[dry-run]"));
        assert!(plan[0].summary.contains("2 warning/failure"));
        assert!(!plan[0].summary.contains("clean"));

        let with_non_ascii = vec![
            DoctorCheck {
                id: "udev_rules".to_string(),
                status: CheckStatus::Warn,
                summary: "Missing rule".to_string(),
                remediation: Some(
                    "  sudo cp '/opt/señal/60-cq-sdr.rules' /etc/udev/rules.d/  ".to_string(),
                ),
            },
            DoctorCheck {
                id: "unwritable_cache".to_string(),
                status: CheckStatus::Fail,
                summary: "Read-only filesystem".to_string(),
                remediation: None,
            },
        ];
        let mixed = build_fix_plan(&with_non_ascii);
        assert_eq!(mixed.len(), 2);
        assert_eq!(
            mixed[0].remediation.as_deref(),
            Some("sudo cp '/opt/señal/60-cq-sdr.rules' /etc/udev/rules.d/")
        );
        assert!(mixed[0].summary.contains("[dry-run]"));
        assert!(mixed[1].summary.contains("1 remediation step(s) planned"));
        assert!(mixed[1]
            .summary
            .contains("1 additional check(s) require manual inspection"));
        assert!(mixed.iter().all(|c| c.status != CheckStatus::Fail));
    }

    #[test]
    fn build_fix_plan_is_idempotent_on_its_own_output() {
        let initial = vec![DoctorCheck {
            id: "udev_rules".to_string(),
            status: CheckStatus::Warn,
            summary: "Missing".to_string(),
            remediation: Some("echo install".to_string()),
        }];
        let mut combined = initial.clone();
        combined.extend(build_fix_plan(&initial));
        let second = build_fix_plan(&combined);
        assert_eq!(second.len(), 2);
        assert_eq!(second[0].id, "fix_plan_udev_rules");
    }
}
