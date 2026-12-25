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

#[test]
fn doctor_fix_json_is_non_destructive_and_valid_schema() {
    let bin = env!("CARGO_BIN_EXE_cq-sentinel");
    let output = Command::new(bin)
        .args(["doctor", "--fix", "--json"])
        .output()
        .expect("run cq-sentinel doctor --fix --json");

    assert!(
        output.status.success(),
        "doctor --fix exited with {:?}: stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );

    let raw: serde_json::Value = serde_json::from_slice(&output.stdout).expect("valid JSON value");
    assert!(raw
        .get("version")
        .and_then(serde_json::Value::as_str)
        .is_some());
    assert!(raw.get("os").and_then(serde_json::Value::as_str).is_some());
    assert!(raw
        .get("arch")
        .and_then(serde_json::Value::as_str)
        .is_some());
    assert!(raw
        .get("healthy")
        .and_then(serde_json::Value::as_bool)
        .is_some());
    assert!(raw
        .get("checks")
        .and_then(serde_json::Value::as_array)
        .is_some());

    let report: DoctorReport = serde_json::from_value(raw).expect("valid DoctorReport schema");
    assert!(report.healthy);
    let plan = report
        .checks
        .iter()
        .find(|c| c.id == "doctor_fix_plan")
        .expect("doctor --fix must emit doctor_fix_plan check");
    assert!(
        plan.summary.contains("[dry-run]"),
        "doctor --fix plan must remain strictly dry-run: {}",
        plan.summary
    );
}
