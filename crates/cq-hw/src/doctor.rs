//! Cross-platform host diagnostics helpers for Wave 2 `cq-sentinel doctor`.
//!
//! Pure parsers are unconditionally compiled and unit-tested across all platforms;
//! host probing inspects Linux sysfs/udev/`/proc/modules`, macOS USB/Homebrew paths,
//! and Windows WinUSB/Zadig & `SoapySDR.dll` runtime availability.

use std::fs;
use std::path::Path;

use cq_protocol::{CheckStatus, DoctorCheck};

/// Known SDR USB hardware families matching `packaging/linux/60-cq-sdr.rules`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UsbSdrKind {
    RtlSdrGeneric,
    RtlSdrBlogV4,
    RtlSdrBlogV4Lite,
    HackRf,
    AirspyR2OrMini,
    AirspyHfPlus,
    PlutoSdr,
}

impl UsbSdrKind {
    /// Human-readable label for diagnostics.
    pub const fn label(self) -> &'static str {
        match self {
            Self::RtlSdrGeneric => "RTL-SDR (RTL2832U)",
            Self::RtlSdrBlogV4 => "RTL-SDR Blog V4 (R828D + HF upconverter)",
            Self::RtlSdrBlogV4Lite => "RTL-SDR Blog V4 Lite (R820T + HF upconverter)",
            Self::HackRf => "HackRF",
            Self::AirspyR2OrMini => "Airspy R2 / Mini",
            Self::AirspyHfPlus => "Airspy HF+",
            Self::PlutoSdr => "ADALM-Pluto (PlutoSDR)",
        }
    }
}

/// Detected USB SDR device descriptor from host bus inspection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbSdrDevice {
    pub kind: UsbSdrKind,
    pub vid: u16,
    pub pid: u16,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub serial: Option<String>,
}

/// Classify a USB VID:PID pair (and optional product/manufacturer strings) into a known SDR family.
pub fn classify_usb_sdr(
    vid: u16,
    pid: u16,
    product_name: Option<&str>,
    manufacturer: Option<&str>,
) -> Option<UsbSdrKind> {
    match (vid, pid) {
        (0x0bda, 0x2832 | 0x2838) => {
            let prod = product_name.unwrap_or("").to_ascii_lowercase();
            let mfg = manufacturer.unwrap_or("").to_ascii_lowercase();
            if prod.contains("blog v4l") {
                Some(UsbSdrKind::RtlSdrBlogV4Lite)
            } else if prod.contains("blog v4")
                || (mfg.contains("rtlsdrblog") && prod.contains("v4"))
            {
                Some(UsbSdrKind::RtlSdrBlogV4)
            } else {
                Some(UsbSdrKind::RtlSdrGeneric)
            }
        }
        (0x1d50, 0x604b | 0x6089 | 0xcc15) => Some(UsbSdrKind::HackRf),
        (0x1d50, 0x60a1) => Some(UsbSdrKind::AirspyR2OrMini),
        (0x03eb, 0x800c) => Some(UsbSdrKind::AirspyHfPlus),
        (0x0456, 0xb673) => Some(UsbSdrKind::PlutoSdr),
        _ => None,
    }
}

/// Parse hex USB `idVendor` / `idProduct` strings (as found in Linux sysfs) into a [`UsbSdrDevice`].
pub fn parse_sysfs_usb_entry(
    vendor: &str,
    product: &str,
    product_name: Option<&str>,
    manufacturer: Option<&str>,
    serial: Option<&str>,
) -> Option<UsbSdrDevice> {
    let v_trim = vendor.trim();
    let v_hex = v_trim
        .strip_prefix("0x")
        .or_else(|| v_trim.strip_prefix("0X"))
        .unwrap_or(v_trim);
    let p_trim = product.trim();
    let p_hex = p_trim
        .strip_prefix("0x")
        .or_else(|| p_trim.strip_prefix("0X"))
        .unwrap_or(p_trim);
    let vid = u16::from_str_radix(v_hex, 16).ok()?;
    let pid = u16::from_str_radix(p_hex, 16).ok()?;
    let kind = classify_usb_sdr(vid, pid, product_name, manufacturer)?;
    Some(UsbSdrDevice {
        kind,
        vid,
        pid,
        manufacturer: manufacturer
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        product: product_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        serial: serial
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    })
}

/// Return any conflicting RTL-SDR DVB kernel modules loaded in a `/proc/modules` snapshot.
pub fn parse_proc_modules_dvb(contents: &str) -> Vec<String> {
    const CONFLICTING: &[&str] = &["dvb_usb_rtl28xxu", "rtl2832", "rtl2832_sdr"];
    contents
        .lines()
        .filter_map(|line| {
            let module = line.split_whitespace().next()?;
            if CONFLICTING.contains(&module) {
                Some(module.to_string())
            } else {
                None
            }
        })
        .collect()
}

/// Scan `/sys/bus/usb/devices` on Linux for known SDR USB hardware.
pub fn detect_known_usb_devices() -> Vec<UsbSdrDevice> {
    if !cfg!(target_os = "linux") {
        return Vec::new();
    }
    let root = Path::new("/sys/bus/usb/devices");
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut devices = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        let Ok(vid) = fs::read_to_string(dir.join("idVendor")) else {
            continue;
        };
        let Ok(pid) = fs::read_to_string(dir.join("idProduct")) else {
            continue;
        };
        let product = fs::read_to_string(dir.join("product")).ok();
        let manufacturer = fs::read_to_string(dir.join("manufacturer")).ok();
        let serial = fs::read_to_string(dir.join("serial")).ok();
        if let Some(dev) = parse_sysfs_usb_entry(
            &vid,
            &pid,
            product.as_deref(),
            manufacturer.as_deref(),
            serial.as_deref(),
        ) {
            devices.push(dev);
        }
    }
    devices
}

/// Check compiled hardware backend feature flags for diagnostic reporting.
pub fn check_backend_capabilities() -> DoctorCheck {
    let mut backends = vec!["sigmf", "rtl_tcp", "pluto_iiod", "spyserver"];
    if cfg!(feature = "sim") {
        backends.push("sim");
    }
    if cfg!(feature = "hw-rtlsdr") {
        backends.push("hw-rtlsdr");
    }
    if cfg!(feature = "hw-rtlsdr-c") {
        backends.push("hw-rtlsdr-c");
    }
    if cfg!(feature = "hw-soapy-dlopen") {
        backends.push("hw-soapy-dlopen");
    }
    if cfg!(feature = "hw-hackrf") {
        backends.push("hw-hackrf");
    }
    if cfg!(feature = "hw-airspy") {
        backends.push("hw-airspy");
    }
    if cfg!(feature = "hw-airspyhf") {
        backends.push("hw-airspyhf");
    }
    DoctorCheck {
        id: "hw_backends".to_string(),
        status: CheckStatus::Info,
        summary: format!("Compiled cq-hw backends: {}", backends.join(", ")),
        remediation: None,
    }
}

/// Check Linux udev rules covering non-root SDR USB access.
pub fn check_linux_udev_rules() -> DoctorCheck {
    let dirs = [
        Path::new("/etc/udev/rules.d"),
        Path::new("/lib/udev/rules.d"),
        Path::new("/usr/lib/udev/rules.d"),
    ];
    let found = find_matching_udev_rules(&dirs);
    if found.is_empty() {
        DoctorCheck {
            id: "linux_udev_rules".to_string(),
            status: CheckStatus::Warn,
            summary: "No SDR/RTL udev rules found in /etc/udev/rules.d, /lib/udev/rules.d, or /usr/lib/udev/rules.d".to_string(),
            remediation: Some(
                "Install packaging/linux/60-cq-sdr.rules to /lib/udev/rules.d/ and run `sudo udevadm control --reload-rules && sudo udevadm trigger`.".to_string(),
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

fn find_matching_udev_rules(dirs: &[&Path]) -> Vec<String> {
    let mut found = Vec::new();
    for dir in dirs {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if Path::new(&name)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("rules"))
                    && (name.contains("cq-sdr")
                        || name.contains("rtl")
                        || name.contains("sdr")
                        || name.contains("hackrf")
                        || name.contains("airspy")
                        || name.contains("pluto"))
                {
                    found.push(entry.path().display().to_string());
                }
            }
        }
    }
    found
}

/// Check Linux `/proc/modules` and modprobe blacklist configuration for conflicting DVB drivers.
pub fn check_linux_dvb_modules() -> DoctorCheck {
    let Ok(contents) = fs::read_to_string("/proc/modules") else {
        return DoctorCheck {
            id: "linux_dvb_blacklist".to_string(),
            status: CheckStatus::Info,
            summary: "/proc/modules not readable; skipped kernel DVB conflict check".to_string(),
            remediation: None,
        };
    };
    let loaded = parse_proc_modules_dvb(&contents);
    if !loaded.is_empty() {
        return DoctorCheck {
            id: "linux_dvb_blacklist".to_string(),
            // The Rust driver detaches the kernel module itself.
            status: if cfg!(feature = "hw-rtlsdr") {
                CheckStatus::Info
            } else {
                CheckStatus::Warn
            },
            summary: format!(
                "Conflicting kernel DVB module(s) loaded: {}",
                loaded.join(", ")
            ),
            remediation: Some(
                "Install packaging/linux/cq-blacklist-rtl.conf to /etc/modprobe.d/ and unload the modules (`sudo modprobe -r dvb_usb_rtl28xxu rtl2832`).".to_string(),
            ),
        };
    }

    let blacklist_installed =
        has_rtl_blacklist_file(&[Path::new("/etc/modprobe.d"), Path::new("/lib/modprobe.d")]);
    if blacklist_installed {
        DoctorCheck {
            id: "linux_dvb_blacklist".to_string(),
            status: CheckStatus::Pass,
            summary: "No conflicting DVB modules loaded and RTL-SDR blacklist file is present"
                .to_string(),
            remediation: None,
        }
    } else {
        DoctorCheck {
            id: "linux_dvb_blacklist".to_string(),
            status: CheckStatus::Pass,
            summary: "No conflicting RTL-SDR kernel DVB module is currently loaded".to_string(),
            remediation: Some(
                "Consider installing packaging/linux/cq-blacklist-rtl.conf to /etc/modprobe.d/ to prevent DVB modules from claiming future hot-plugged dongles.".to_string(),
            ),
        }
    }
}

fn has_rtl_blacklist_file(dirs: &[&Path]) -> bool {
    for dir in dirs {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if Path::new(&name)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("conf"))
                    && (name.contains("cq-blacklist-rtl") || name.contains("blacklist-rtl"))
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Produce a USB SDR discovery diagnostic check (including Blog V4 guidance when detected).
pub fn check_usb_sdr_devices(devices: &[UsbSdrDevice]) -> Vec<DoctorCheck> {
    if devices.is_empty() {
        return vec![DoctorCheck {
            id: "usb_sdr_devices".to_string(),
            status: CheckStatus::Info,
            summary: "No known SDR USB devices detected on host bus".to_string(),
            remediation: Some(
                "Connect a supported SDR (e.g., RTL-SDR Blog V4), use `rtl_tcp`, replay SigMF, or run with SimDevice.".to_string(),
            ),
        }];
    }

    let labels: Vec<String> = devices
        .iter()
        .map(|d| format!("{} ({:04x}:{:04x})", d.kind.label(), d.vid, d.pid))
        .collect();
    let mut checks = vec![DoctorCheck {
        id: "usb_sdr_devices".to_string(),
        status: CheckStatus::Pass,
        summary: format!(
            "Detected {} SDR USB device(s): {}",
            devices.len(),
            labels.join(", ")
        ),
        remediation: None,
    }];

    let models = [
        (
            UsbSdrKind::RtlSdrBlogV4,
            "rtlsdr_blog_v4",
            "RTL-SDR Blog V4 detected (R828D with HF upconverter)",
        ),
        (
            UsbSdrKind::RtlSdrBlogV4Lite,
            "rtlsdr_blog_v4_lite",
            "RTL-SDR Blog V4 Lite detected (R820T with HF upconverter)",
        ),
    ];
    for (kind, id, summary) in models {
        if !devices.iter().any(|d| d.kind == kind) {
            continue;
        }
        let (status, remediation) = if cfg!(feature = "hw-rtlsdr-c") {
            (CheckStatus::Pass, None)
        } else if cfg!(feature = "hw-rtlsdr") {
            (
                CheckStatus::Pass,
                Some(
                    "Native rtlsdr-nusb active; UHF gain may read 12-15 dB below rtl-sdr-blog/rtl_tcp on some bands."
                        .to_string(),
                ),
            )
        } else {
            (
                CheckStatus::Warn,
                Some(
                    "Rebuild with the `hw-rtlsdr` feature (on by default) for native USB."
                        .to_string(),
                ),
            )
        };
        checks.push(DoctorCheck {
            id: id.to_string(),
            status,
            summary: summary.to_string(),
            remediation,
        });
    }

    checks
}

/// macOS-specific USB/runtime library guidance.
pub fn check_macos_host() -> Vec<DoctorCheck> {
    let soapy_paths = [
        "/opt/homebrew/lib/libSoapySDR.dylib",
        "/usr/local/lib/libSoapySDR.dylib",
    ];
    let has_soapy = soapy_paths.iter().any(|p| Path::new(p).exists());
    vec![DoctorCheck {
        id: "macos_usb_runtime".to_string(),
        status: CheckStatus::Info,
        summary: if has_soapy {
            "macOS host: libSoapySDR detected in Homebrew lib directory".to_string()
        } else {
            "macOS host: no libSoapySDR found in standard Homebrew paths".to_string()
        },
        remediation: if has_soapy {
            None
        } else {
            Some("Optional: install `brew install soapysdr` for runtime Tier-2 SDR support. RTL-SDR over USB needs no library.".to_string())
        },
    }]
}

/// Windows-specific WinUSB/Zadig and `SoapySDR.dll` guidance.
pub fn check_windows_host() -> Vec<DoctorCheck> {
    let has_soapy = std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| dir.join("SoapySDR.dll").is_file())
    });
    vec![
        DoctorCheck {
            id: "windows_winusb_driver".to_string(),
            status: CheckStatus::Info,
            summary: "Windows host: RTL-SDR Blog V3/V4 requires WinUSB driver (via Zadig) on interface 0".to_string(),
            remediation: Some(
                "Run Zadig -> Options -> List All Devices -> select 'Bulk-In, Interface (Interface 0)' (0bda:2838) -> install WinUSB.".to_string(),
            ),
        },
        DoctorCheck {
            id: "windows_soapy_runtime".to_string(),
            status: if has_soapy {
                CheckStatus::Pass
            } else {
                CheckStatus::Info
            },
            summary: if has_soapy {
                "SoapySDR.dll found on PATH".to_string()
            } else {
                "SoapySDR.dll not found on PATH".to_string()
            },
            remediation: None,
        },
    ]
}

/// Open the first dongle, so that a failure is reported with the step that fixes it.
#[cfg(feature = "hw-rtlsdr")]
fn check_rtlsdr_open() -> Option<DoctorCheck> {
    if crate::rtlsdr::device_count() == 0 {
        return None;
    }
    let options = crate::rtlsdr::RtlSdrOptions {
        index: 0,
        center_freq_hz: 100_000_000,
        sample_rate_hz: 2_048_000,
        gain_db: None,
        ppm: 0,
        bias_tee: false,
    };
    let (status, summary) = match crate::rtlsdr::RtlSdrDevice::open(options) {
        Ok(_) => (CheckStatus::Pass, "RTL-SDR #0 opens".to_string()),
        Err(err) => (CheckStatus::Warn, err.to_string()),
    };
    Some(DoctorCheck {
        id: "rtlsdr_open".to_string(),
        status,
        summary,
        remediation: None,
    })
}

/// Run the full cross-platform hardware diagnostic suite for `cq-sentinel doctor`.
pub fn run_host_diagnostics() -> Vec<DoctorCheck> {
    let mut checks = vec![check_backend_capabilities()];

    if cfg!(target_os = "linux") {
        let usb = detect_known_usb_devices();
        checks.extend(check_usb_sdr_devices(&usb));
        checks.push(check_linux_udev_rules());
        checks.push(check_linux_dvb_modules());
    } else if cfg!(target_os = "macos") {
        checks.extend(check_macos_host());
    } else if cfg!(target_os = "windows") {
        checks.extend(check_windows_host());
    } else {
        checks.push(DoctorCheck {
            id: "os_usb_notes".to_string(),
            status: CheckStatus::Info,
            summary: format!(
                "Host '{}' has no platform-specific USB probes",
                std::env::consts::OS
            ),
            remediation: None,
        });
    }

    #[cfg(feature = "hw-rtlsdr")]
    checks.extend(check_rtlsdr_open());

    checks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_rtlsdr_blog_v4_and_other_known_sdrs() {
        let v4 = parse_sysfs_usb_entry(
            "0bda",
            "2838",
            Some("Blog V4"),
            Some("RTLSDRBlog"),
            Some("00000001"),
        )
        .expect("v4");
        assert_eq!(v4.kind, UsbSdrKind::RtlSdrBlogV4);
        assert_eq!(v4.vid, 0x0bda);
        assert_eq!(v4.pid, 0x2838);

        let generic =
            parse_sysfs_usb_entry("0bda", "2832", Some("RTL2832U"), None, None).expect("generic");
        assert_eq!(generic.kind, UsbSdrKind::RtlSdrGeneric);

        let hackrf =
            parse_sysfs_usb_entry("1d50", "6089", Some("HackRF One"), None, None).expect("hackrf");
        assert_eq!(hackrf.kind, UsbSdrKind::HackRf);

        let pluto =
            parse_sysfs_usb_entry("0456", "b673", Some("PlutoSDR"), None, None).expect("pluto");
        assert_eq!(pluto.kind, UsbSdrKind::PlutoSdr);

        assert!(parse_sysfs_usb_entry("1234", "5678", Some("Keyboard"), None, None).is_none());
        assert!(parse_sysfs_usb_entry("0x0x0bda", "2838", None, None, None).is_none());
        assert_eq!(
            parse_sysfs_usb_entry("0X0BDA", "0x2838", None, None, None)
                .expect("uppercase prefix")
                .kind,
            UsbSdrKind::RtlSdrGeneric
        );
    }

    #[test]
    fn blog_v4_lite_is_not_reported_as_a_v4() {
        let dev = parse_sysfs_usb_entry("0bda", "2838", Some("Blog V4L"), Some("RTLSDRBlog"), None)
            .expect("v4 lite");
        assert_eq!(dev.kind, UsbSdrKind::RtlSdrBlogV4Lite);
        let checks = check_usb_sdr_devices(&[dev]);
        assert!(checks.iter().any(|c| c.id == "rtlsdr_blog_v4_lite"));
        assert!(!checks.iter().any(|c| c.id == "rtlsdr_blog_v4"));
        assert!(checks[0].summary.contains("Blog V4 Lite (R820T"));
    }

    #[test]
    fn parses_conflicting_dvb_modules_from_proc_modules() {
        let sample = "\
snd_hda_intel 61440 1 - Live 0x0000000000000000
dvb_usb_rtl28xxu 40960 0 - Live 0x0000000000000000
rtl2832 28672 1 dvb_usb_rtl28xxu, Live 0x0000000000000000
usbcore 348160 5 - Live 0x0000000000000000
";
        let hits = parse_proc_modules_dvb(sample);
        assert_eq!(hits, vec!["dvb_usb_rtl28xxu", "rtl2832"]);
        assert_eq!(
            parse_proc_modules_dvb("usbcore 348160 5 - Live 0x0\n"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn blog_v4_check_emits_dedicated_diagnostic() {
        let dev = parse_sysfs_usb_entry("0bda", "2838", Some("Blog V4"), Some("RTLSDRBlog"), None)
            .expect("v4");
        let checks = check_usb_sdr_devices(&[dev]);
        assert!(checks.iter().any(|c| c.id == "usb_sdr_devices"));
        assert!(checks.iter().any(|c| c.id == "rtlsdr_blog_v4"));
    }

    #[test]
    fn host_diagnostics_returns_non_empty_checks() {
        let checks = run_host_diagnostics();
        assert!(checks.iter().any(|c| c.id == "hw_backends"));
    }

    #[test]
    fn udev_and_blacklist_scanners_ignore_backups_and_match_valid_files() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("cq_hw_doctor_{}_{stamp}", std::process::id()));
        let udev_dir = root.join("udev");
        let modprobe_dir = root.join("modprobe");
        fs::create_dir_all(&udev_dir).expect("mkdir udev");
        fs::create_dir_all(&modprobe_dir).expect("mkdir modprobe");

        fs::write(udev_dir.join("60-cq-sdr.rules.bak"), "").expect("bak");
        fs::write(udev_dir.join("README-sdr.txt"), "").expect("txt");
        fs::write(modprobe_dir.join("cq-blacklist-rtl.conf.disabled"), "").expect("disabled");
        assert_eq!(
            find_matching_udev_rules(&[udev_dir.as_path()]),
            Vec::<String>::new()
        );
        assert!(!has_rtl_blacklist_file(&[modprobe_dir.as_path()]));

        fs::write(udev_dir.join("52-airspy.rules"), "").expect("airspy rule");
        fs::write(modprobe_dir.join("cq-blacklist-rtl.conf"), "").expect("blacklist");
        assert_eq!(find_matching_udev_rules(&[udev_dir.as_path()]).len(), 1);
        assert!(has_rtl_blacklist_file(&[modprobe_dir.as_path()]));

        let _ = fs::remove_dir_all(&root);
    }
}
