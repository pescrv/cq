//! `cq-sentinel` — Single-binary CLI, MCP server, autonomous watch daemon, and CQ Studio backend.

use std::fs;
use std::path::Path;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use cq_decoders::DecoderRegistry;
use cq_dsp::{iq_ring, mean_power_dbfs};
use cq_engine::DeviceArbiter;
use cq_hw::{SdrBackend, SimDevice, TxSafetyInterlock};
use cq_protocol::{CheckStatus, DoctorCheck, DoctorReport, ItuRegion, LeasePriority};

#[derive(Debug, Parser)]
#[command(
    name = "cq-sentinel",
    version,
    about = "CQ Sentinel — single-binary Rust SDR CLI, MCP server, watch daemon, and CQ Studio backend"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Diagnose host USB/udev/kernel RTL-SDR state and run engine self-tests.
    Doctor {
        /// Emit deterministic JSON (`DoctorReport`).
        #[arg(long)]
        json: bool,
        /// Attempt safe guided remediation (Phase 1).
        #[arg(long)]
        fix: bool,
    },
    /// Sweep spectrum range and report noise floor + peaks (Phase 1).
    Spectrum {
        /// Emit JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Demodulate a frequency to audio / WAV / OGG-Opus (Phase 1).
    Tune {
        /// Emit JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Scan a band or parallel multi-VFO channel bank (Phase 1).
    Scan {
        /// Emit JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Run a clean-room digital protocol decoder (Phase 2).
    Decode {
        /// Emit JSON/NDJSON output.
        #[arg(long)]
        json: bool,
    },
    /// Predict or capture satellite passes with SGP4 + Doppler (Phase 1–4).
    Sat {
        /// Emit JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Record IQ to `SigMF` v1.0.0 with optional pre-trigger replay (Phase 2).
    Record {
        /// Emit JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Run autonomous 24/7 watch daemon (Phase 1).
    Watch {
        /// Emit JSON/NDJSON output.
        #[arg(long)]
        json: bool,
    },
    /// Start native RX-only MCP server over stdio/HTTP (Phase 2).
    Mcp {
        /// Emit JSON error payloads when unavailable.
        #[arg(long)]
        json: bool,
    },
    /// Start CQ Studio drop-in WebSocket + Thin-Stream backend (Phase 2).
    Serve {
        /// Emit JSON error payloads when unavailable.
        #[arg(long)]
        json: bool,
    },
}

fn check_udev_rules() -> DoctorCheck {
    let dirs = ["/etc/udev/rules.d", "/lib/udev/rules.d"];
    let mut found = Vec::new();
    for dir in dirs {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if name.contains("rtl") || name.contains("cq-sdr") || name.contains("sdr") {
                    found.push(entry.path().display().to_string());
                }
            }
        }
    }
    if found.is_empty() {
        DoctorCheck {
            id: "linux_udev_rules".to_string(),
            status: CheckStatus::Warn,
            summary: "No SDR/RTL udev rules found in /etc/udev/rules.d or /lib/udev/rules.d"
                .to_string(),
            remediation: Some(
                "Install packaging/linux/60-cq-sdr.rules to /lib/udev/rules.d/ and reload udevadm."
                    .to_string(),
            ),
        }
    } else {
        DoctorCheck {
            id: "linux_udev_rules".to_string(),
            status: CheckStatus::Pass,
            summary: format!("Found {} SDR udev rule file(s)", found.len()),
            remediation: None,
        }
    }
}

fn check_dvb_kernel_module() -> DoctorCheck {
    let proc_modules = Path::new("/proc/modules");
    let Ok(contents) = fs::read_to_string(proc_modules) else {
        return DoctorCheck {
            id: "linux_dvb_blacklist".to_string(),
            status: CheckStatus::Info,
            summary: "/proc/modules not readable; skipped kernel DVB conflict check".to_string(),
            remediation: None,
        };
    };
    let loaded = contents
        .lines()
        .any(|line| line.starts_with("dvb_usb_rtl28xxu ") || line.starts_with("rtl2832 "));
    if loaded {
        DoctorCheck {
            id: "linux_dvb_blacklist".to_string(),
            status: CheckStatus::Warn,
            summary: "Kernel DVB driver dvb_usb_rtl28xxu/rtl2832 is currently loaded".to_string(),
            remediation: Some(
                "Install packaging/linux/cq-blacklist-rtl.conf to /etc/modprobe.d/ and unload the module."
                    .to_string(),
            ),
        }
    } else {
        DoctorCheck {
            id: "linux_dvb_blacklist".to_string(),
            status: CheckStatus::Pass,
            summary: "No conflicting RTL-SDR kernel DVB module is loaded".to_string(),
            remediation: None,
        }
    }
}

fn run_engine_self_test() -> DoctorCheck {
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

fn build_doctor_report(fix: bool) -> DoctorReport {
    let mut checks = vec![DoctorCheck {
        id: "host".to_string(),
        status: CheckStatus::Info,
        summary: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        remediation: None,
    }];

    if cfg!(target_os = "linux") {
        checks.push(check_udev_rules());
        checks.push(check_dvb_kernel_module());
    } else {
        checks.push(DoctorCheck {
            id: "os_usb_notes".to_string(),
            status: CheckStatus::Info,
            summary: "Non-Linux host: automated udev/DVB checks skipped".to_string(),
            remediation: None,
        });
    }

    checks.push(run_engine_self_test());

    if fix {
        checks.push(DoctorCheck {
            id: "doctor_fix".to_string(),
            status: CheckStatus::Info,
            summary: "Automated --fix remediation is scheduled for Phase 1".to_string(),
            remediation: None,
        });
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

fn print_doctor_human(report: &DoctorReport) {
    println!(
        "cq-sentinel doctor v{} ({}/{})",
        report.version, report.os, report.arch
    );
    for check in &report.checks {
        let tag = match check.status {
            CheckStatus::Pass => "PASS",
            CheckStatus::Warn => "WARN",
            CheckStatus::Fail => "FAIL",
            CheckStatus::Info => "INFO",
        };
        println!("  [{tag}] {}: {}", check.id, check.summary);
        if let Some(rem) = &check.remediation {
            println!("         remediation: {rem}");
        }
    }
}

fn not_yet_implemented(cmd: &str, phase: &str, json: bool) -> ExitCode {
    if json {
        let payload = serde_json::json!({
            "error": "not_implemented",
            "command": cmd,
            "phase": phase,
            "message": format!("`cq-sentinel {cmd}` is scheduled for {phase} (see ROADMAP.md)"),
        });
        println!("{payload}");
    } else {
        eprintln!("cq-sentinel {cmd}: not yet implemented (scheduled for {phase}; see ROADMAP.md)");
    }
    ExitCode::from(2)
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    match cli.command {
        Commands::Doctor { json, fix } => {
            let report = build_doctor_report(fix);
            if json {
                match serde_json::to_string_pretty(&report) {
                    Ok(out) => println!("{out}"),
                    Err(err) => {
                        eprintln!("failed to serialize doctor report: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                print_doctor_human(&report);
            }
            if report.healthy {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Commands::Spectrum { json } => not_yet_implemented("spectrum", "Phase 1 (v0.1)", json),
        Commands::Tune { json } => not_yet_implemented("tune", "Phase 1 (v0.1)", json),
        Commands::Scan { json } => not_yet_implemented("scan", "Phase 1 (v0.1)", json),
        Commands::Decode { json } => not_yet_implemented("decode", "Phase 2 (v0.2)", json),
        Commands::Sat { json } => not_yet_implemented("sat", "Phase 1–4 (v0.1–v0.4)", json),
        Commands::Record { json } => not_yet_implemented("record", "Phase 2 (v0.2)", json),
        Commands::Watch { json } => not_yet_implemented("watch", "Phase 1 (v0.1)", json),
        Commands::Mcp { json } => not_yet_implemented("mcp", "Phase 2 (v0.2)", json),
        Commands::Serve { json } => not_yet_implemented("serve", "Phase 2 (v0.2)", json),
    }
}
