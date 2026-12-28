//! `cq-sentinel weak` on recordings written here, not by CQ's simulator or sink.

use std::f64::consts::TAU;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

const FS: f64 = 8000.0;
const CENTER_HZ: f64 = 10_000_000.0;

fn run(args: &[&str]) -> (bool, Value) {
    let out = Command::new(env!("CARGO_BIN_EXE_cq-sentinel"))
        .arg("weak")
        .args(args)
        .arg("--json")
        .env("CQ_AUTODETECT", "0")
        .output()
        .unwrap();
    let json = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stderr)));
    (out.status.success(), json)
}

/// 100 s of white noise (unit power, `N0 = 1 / FS`), with a carrier if `cn0_db_hz`.
fn recording(dir: &Path, name: &str, cn0_db_hz: Option<f64>) -> PathBuf {
    let mut state = 0x1234_5678_9ABC_DEF0_u64;
    let mut uniform = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 11) as f64 / (1u64 << 53) as f64
    };
    let amp = cn0_db_hz.map_or(0.0, |c| (10f64.powf(c / 10.0) / FS).sqrt());
    let mut data = Vec::new();
    for i in 0..(100.0 * FS) as usize {
        let t = i as f64 / FS;
        let r = (-(1.0 - uniform()).ln()).sqrt();
        let (noise_q, noise_i) = (TAU * uniform()).sin_cos();
        let phase = TAU * (750.0 * t + 0.5 * 0.3 * t * t);
        for v in [
            r * noise_i + amp * phase.cos(),
            r * noise_q + amp * phase.sin(),
        ] {
            // Scaled to stay inside 16 bits.
            data.extend_from_slice(&((v * 4000.0).round() as i16).to_le_bytes());
        }
    }
    std::fs::write(dir.join(format!("{name}.sigmf-data")), data).unwrap();
    let meta = serde_json::json!({
        "global": {"core:datatype": "ci16_le", "core:sample_rate": FS, "core:version": "1.0.0"},
        "captures": [{"core:sample_start": 0, "core:frequency": CENTER_HZ}],
        "annotations": []
    });
    let path = dir.join(format!("{name}.sigmf-meta"));
    std::fs::write(&path, meta.to_string()).unwrap();
    path
}

#[test]
fn weak_finds_a_drifting_carrier_and_says_when_there_is_none() {
    let dir = std::env::temp_dir().join(format!("cq-weak-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let path = recording(&dir, "carrier", Some(1.0));
    let path = path.to_str().unwrap();
    let search = ["--input", path, "--freq", "10000800", "--span", "400"];
    let (ok, found) = run(&search);
    assert!(ok, "{found}");
    assert_eq!(found["found"], true, "{found}");
    assert!((found["freqHz"].as_f64().unwrap() - (CENTER_HZ + 750.0)).abs() < 1.5);
    assert!((found["offsetHz"].as_f64().unwrap() + 50.0).abs() < 1.5);
    assert!((found["driftHzPerS"].as_f64().unwrap() - 0.3).abs() < 0.02);
    assert!((found["cn0DbHz"].as_f64().unwrap() - 1.0).abs() < 2.0);
    assert!(found["falseAlarmProbability"].as_f64().unwrap() < 1e-3);
    assert!(found.get("simulated").is_none(), "{found}");

    let mut plain = search.to_vec();
    plain.extend(["--max-drift", "0"]);
    let (_, plain) = run(&plain);
    assert_eq!(plain["found"], false, "{plain}");

    let path = recording(&dir, "noise", None);
    let path = path.to_str().unwrap();
    let (ok, nothing) = run(&["--sigmf", path, "--span", "2000"]);
    assert!(ok, "{nothing}");
    assert_eq!(nothing["found"], false, "{nothing}");
    assert!(nothing["falseAlarmProbability"].as_f64().unwrap() > 1e-3);
    assert!(nothing["limitCn0DbHz"].as_f64().unwrap() < 3.0, "{nothing}");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn weak_labels_the_simulator_and_refuses_to_guess() {
    // The simulator sends a carrier 12.5 kHz above the frequency it is tuned to.
    let (ok, sim) = run(&[
        "--device",
        "sim",
        "--freq",
        "145775000",
        "--span",
        "30000",
        "--duration",
        "8",
        "--sample-rate",
        "240000",
        "--bin",
        "8",
        "--max-drift",
        "0",
    ]);
    assert!(ok, "{sim}");
    assert_eq!(sim["simulated"], true);
    assert_eq!(sim["found"], true, "{sim}");

    let (ok, no_freq) = run(&["--device", "sim"]);
    assert!(!ok && no_freq["error"].is_string(), "{no_freq}");
}
