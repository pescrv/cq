//! Build script for `cq-hw`.
//!
//! Intentionally a no-op unless one of the Tier-1 C driver features (`hw-rtlsdr-c`,
//! `hw-hackrf`, `hw-airspy`, `hw-airspyhf`) is enabled so default
//! (`--no-default-features` / `sim`) builds require zero C toolchain or headers.

fn main() {
    for var in [
        "CQ_RTLSDR_STATIC",
        "CQ_RTLSDR_LIB_DIR",
        "CQ_HACKRF_STATIC",
        "CQ_HACKRF_LIB_DIR",
        "CQ_AIRSPY_STATIC",
        "CQ_AIRSPY_LIB_DIR",
        "CQ_AIRSPYHF_STATIC",
        "CQ_AIRSPYHF_LIB_DIR",
    ] {
        println!("cargo:rerun-if-env-changed={var}");
    }

    if std::env::var_os("CARGO_FEATURE_HW_RTLSDR_C").is_some() {
        configure_c_driver(
            "CQ_RTLSDR_STATIC",
            "CQ_RTLSDR_LIB_DIR",
            &["librtlsdr", "libusb-1.0"],
            &["rtlsdr", "usb-1.0"],
        );
    }

    if std::env::var_os("CARGO_FEATURE_HW_HACKRF").is_some() {
        configure_c_driver(
            "CQ_HACKRF_STATIC",
            "CQ_HACKRF_LIB_DIR",
            &["libhackrf", "libusb-1.0"],
            &["hackrf", "usb-1.0"],
        );
    }

    if std::env::var_os("CARGO_FEATURE_HW_AIRSPY").is_some() {
        configure_c_driver(
            "CQ_AIRSPY_STATIC",
            "CQ_AIRSPY_LIB_DIR",
            &["libairspy", "libusb-1.0"],
            &["airspy", "usb-1.0"],
        );
    }

    if std::env::var_os("CARGO_FEATURE_HW_AIRSPYHF").is_some() {
        configure_c_driver(
            "CQ_AIRSPYHF_STATIC",
            "CQ_AIRSPYHF_LIB_DIR",
            &["libairspyhf", "libusb-1.0"],
            &["airspyhf", "usb-1.0"],
        );
    }
}

fn configure_c_driver(
    static_env: &str,
    lib_dir_env: &str,
    pkg_config_names: &[&str],
    libs: &[&str],
) {
    let static_link = matches!(
        std::env::var(static_env).as_deref(),
        Ok("1" | "true" | "TRUE" | "yes" | "YES")
    );

    if let Ok(lib_dir) = std::env::var(lib_dir_env) {
        if !lib_dir.trim().is_empty() {
            println!("cargo:rustc-link-search=native={}", lib_dir.trim());
        }
    } else if let Ok(output) = std::process::Command::new("pkg-config")
        .arg("--libs-only-L")
        .args(pkg_config_names)
        .output()
    {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            for token in stdout.split_whitespace() {
                if let Some(path) = token.strip_prefix("-L") {
                    println!("cargo:rustc-link-search=native={path}");
                }
            }
        }
    }

    if static_link {
        for lib in libs {
            println!("cargo:rustc-link-lib=static={lib}");
        }
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
            println!("cargo:rustc-link-lib=dylib=udev");
        }
    } else {
        for lib in libs {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
}
