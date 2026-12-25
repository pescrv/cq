//! Build script for `cq-hw`.
//!
//! Intentionally a no-op unless the `hw-rtlsdr-c` feature is enabled so default
//! (`--no-default-features` / `sim`) builds require zero C toolchain or headers.

fn main() {
    println!("cargo:rerun-if-env-changed=CQ_RTLSDR_STATIC");
    println!("cargo:rerun-if-env-changed=CQ_RTLSDR_LIB_DIR");

    if std::env::var_os("CARGO_FEATURE_HW_RTLSDR_C").is_none() {
        return;
    }

    configure_rtlsdr_links();
}

fn configure_rtlsdr_links() {
    let static_link = matches!(
        std::env::var("CQ_RTLSDR_STATIC").as_deref(),
        Ok("1" | "true" | "TRUE" | "yes" | "YES")
    );

    if let Ok(lib_dir) = std::env::var("CQ_RTLSDR_LIB_DIR") {
        if !lib_dir.trim().is_empty() {
            println!("cargo:rustc-link-search=native={}", lib_dir.trim());
        }
    } else if let Ok(output) = std::process::Command::new("pkg-config")
        .args(["--libs-only-L", "librtlsdr", "libusb-1.0"])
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
        println!("cargo:rustc-link-lib=static=rtlsdr");
        println!("cargo:rustc-link-lib=static=usb-1.0");
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
            println!("cargo:rustc-link-lib=dylib=udev");
        }
    } else {
        println!("cargo:rustc-link-lib=rtlsdr");
        println!("cargo:rustc-link-lib=usb-1.0");
    }
}
