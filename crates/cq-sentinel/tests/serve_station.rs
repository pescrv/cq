//! `serve` refuses a station location it cannot use, before it opens anything.

use std::process::Command;

fn refused(args: &[&str]) -> (String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_cq-sentinel"))
        .args([
            "serve",
            "--device",
            "sim",
            "--port",
            "0",
            "--no-rigctl",
            "--json",
        ])
        .args(args)
        .env_remove("CQ_SERVE_TOKEN")
        .output()
        .expect("run serve");
    assert!(!out.status.success(), "{args:?} was accepted");
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn bad_locations_are_refused_with_a_reason() {
    for (args, why) in [
        (
            &["--lat", "91", "--lon", "0"][..],
            "latitude must be between",
        ),
        (
            &["--lat", "0", "--lon", "-181"],
            "longitude must be between",
        ),
        (&["--locator", "ZZ99"], "not a Maidenhead locator"),
        (
            &["--config", "/nonexistent/sentinel.toml"],
            "cannot read config",
        ),
    ] {
        // The desktop app reads the reason from the JSON error line.
        let (stdout, _) = refused(args);
        assert!(stdout.contains(why), "{args:?}: {stdout}");
    }
    for args in [
        &["--lat", "1"][..],
        &["--lon", "1"],
        &["--lat", "1", "--lon", "1", "--locator", "JJ00"],
    ] {
        let (_, stderr) = refused(args);
        assert!(stderr.contains("error:"), "{args:?}: {stderr}");
    }
}
