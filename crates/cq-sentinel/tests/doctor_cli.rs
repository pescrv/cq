use std::process::Command;

use cq_protocol::DoctorReport;

#[test]
fn doctor_json_exits_zero_and_parses() {
    let bin = env!("CARGO_BIN_EXE_cq-sentinel");
    let output = Command::new(bin)
        .args(["doctor", "--json"])
        .output()
        .expect("run cq-sentinel doctor --json");

    assert!(
        output.status.success(),
        "doctor exited with {:?}: stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );

    let report: DoctorReport =
        serde_json::from_slice(&output.stdout).expect("valid DoctorReport JSON");
    assert!(report.healthy);
    assert!(report.checks.iter().any(|c| c.id == "engine_selftest"));
}
