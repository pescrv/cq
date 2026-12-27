//! `--device rtlsdr://` on the built binary. No hardware required: index `u32::MAX` never exists.

use std::process::{Command, Output, Stdio};

const MISSING: &str = "rtlsdr://4294967295";

fn expected_reason() -> &'static str {
    if cfg!(feature = "hw-rtlsdr-c") {
        "no RTL-SDR dongle"
    } else if cfg!(feature = "hw-rtlsdr") {
        "cannot open RTL-SDR"
    } else {
        "`hw-rtlsdr` feature"
    }
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cq-sentinel"))
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("run cq-sentinel")
}

#[test]
fn every_command_path_fails_explicitly_instead_of_simulating() {
    let commands: [&[&str]; 4] = [
        &["spectrum", "--device", MISSING, "--json"],
        &["serve", "--device", MISSING, "--json"],
        &["watch", "--device", MISSING, "--ticks", "1", "--json"],
        &["mcp", "--device", MISSING],
    ];
    for args in commands {
        let out = run(args);
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out.status.success(), "{args:?}: {text}");
        assert!(text.contains(expected_reason()), "{args:?}: {text}");
        assert!(!text.contains("\"simulated\":true"), "{args:?}: {text}");
        assert!(!text.contains("panicked"), "{args:?}: {text}");
    }
}
