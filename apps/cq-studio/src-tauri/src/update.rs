//! "Check for updates": lists the public releases of `pescrv/cq` and says whether one of
//! them is newer than this app and has a CQ Studio installer for this computer.
//!
//! Nothing is downloaded or installed, and nothing runs unless the user asks. The request
//! is made here rather than in the webview, so that it carries a generic `User-Agent` and
//! nothing else about the user or the computer, and so that the webview needs neither
//! network access to GitHub nor permission to open URLs.

use std::sync::Arc;
use std::time::Duration;

use semver::Version;
use serde::{Deserialize, Serialize};
use tauri::Url;

const RELEASES_API: &str = "https://api.github.com/repos/pescrv/cq/releases?per_page=100";
/// Every URL handed to the system browser is under this path.
const RELEASES_PATH: &str = "/pescrv/cq/releases/";
const USER_AGENT: &str = "cq-studio";
const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_BODY: u64 = 5 * 1024 * 1024;

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Update {
    UpToDate,
    Available {
        version: String,
        notes_url: String,
        download_url: String,
    },
    /// Newer, but with nothing to install here: there is only something to read.
    NoInstaller {
        version: String,
        notes_url: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CheckError {
    Network,
    RateLimit,
    BadResponse,
}

/// The installers that would work on a computer, the preferred one first, as the ends
/// of `cq-studio-<version>-<target>`.
fn installers(os: &str, arch: &str, linux: LinuxPackaging) -> Vec<String> {
    let (triple, extensions): (&str, &[&str]) = match os {
        "macos" => ("apple-darwin", &["dmg"]),
        "windows" => ("pc-windows-msvc", &["exe", "msi"]),
        "linux" => (
            "unknown-linux-gnu",
            match linux {
                LinuxPackaging::AppImage => &["AppImage"],
                LinuxPackaging::Deb => &["deb", "AppImage"],
                LinuxPackaging::Rpm => &["rpm", "AppImage"],
                LinuxPackaging::Other => &["AppImage"],
            },
        ),
        _ => return Vec::new(),
    };
    extensions
        .iter()
        .map(|ext| format!("{arch}-{triple}.{ext}"))
        .collect()
}

#[derive(Debug, Clone, Copy)]
enum LinuxPackaging {
    AppImage,
    Deb,
    Rpm,
    Other,
}

fn linux_packaging() -> LinuxPackaging {
    let exists = |path: &str| std::path::Path::new(path).exists();
    if std::env::var_os("APPIMAGE").is_some() {
        LinuxPackaging::AppImage
    } else if exists("/etc/debian_version") {
        LinuxPackaging::Deb
    } else if exists("/etc/redhat-release") || exists("/etc/SuSE-release") {
        LinuxPackaging::Rpm
    } else {
        LinuxPackaging::Other
    }
}

/// `url` if it is an `https` address of this repository's releases on github.com.
fn release_url(url: &str) -> Option<Url> {
    let parsed = Url::parse(url).ok()?;
    (parsed.scheme() == "https"
        && parsed.host_str() == Some("github.com")
        && parsed.port().is_none()
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.path().starts_with(RELEASES_PATH))
    .then_some(parsed)
}

/// The newest release above `installed` that can be installed here. Versions compare
/// as SemVer, and a stable one is never offered a prerelease.
fn evaluate(installed: &Version, body: &str, installers: &[String]) -> Result<Update, CheckError> {
    let releases: Vec<Release> = serde_json::from_str(body).map_err(|_| CheckError::BadResponse)?;
    let stable = installed.pre.is_empty();
    let mut newer: Vec<(Version, Release)> = releases
        .into_iter()
        .filter(|r| !r.draft)
        .filter_map(|r| {
            let tag = r.tag_name.strip_prefix('v').unwrap_or(&r.tag_name);
            Some((Version::parse(tag).ok()?, r))
        })
        .filter(|(v, r)| !(stable && (r.prerelease || !v.pre.is_empty())))
        // Precedence, not `Ord`: build metadata does not make a version newer.
        .filter(|(v, _)| v.cmp_precedence(installed).is_gt())
        .collect();
    newer.sort_by(|(a, _), (b, _)| b.cmp_precedence(a));

    for (version, release) in &newer {
        let download = installers.iter().find_map(|end| {
            let name = format!("cq-studio-{version}-{end}");
            release.assets.iter().find(|a| a.name == name)
        });
        if let Some(asset) = download {
            let (Some(notes), Some(download)) = (
                release_url(&release.html_url),
                release_url(&asset.browser_download_url),
            ) else {
                return Err(CheckError::BadResponse);
            };
            return Ok(Update::Available {
                version: version.to_string(),
                notes_url: notes.into(),
                download_url: download.into(),
            });
        }
    }
    match newer.first() {
        None => Ok(Update::UpToDate),
        Some((version, release)) => Ok(Update::NoInstaller {
            version: version.to_string(),
            notes_url: release_url(&release.html_url)
                .ok_or(CheckError::BadResponse)?
                .into(),
        }),
    }
}

/// GitHub answers 403 or 429 when the anonymous limit is used up.
fn status_error(status: u16, remaining: Option<&str>, retry_after: bool) -> Option<CheckError> {
    match status {
        200 => None,
        429 => Some(CheckError::RateLimit),
        403 if remaining == Some("0") || retry_after => Some(CheckError::RateLimit),
        _ => Some(CheckError::BadResponse),
    }
}

// `ring` rather than rustls's default `aws-lc`, which needs a C toolchain with CMake and
// NASM on some targets. rustls deprecates it only for lacking post-quantum key exchange,
// and this reads a public list.
#[allow(deprecated)]
fn fetch(url: &str) -> Result<String, CheckError> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .http_status_as_error(false)
        .user_agent(USER_AGENT)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .unversioned_rustls_crypto_provider(Arc::new(
                    rustls::crypto::ring::default_provider(),
                ))
                .build(),
        )
        .build()
        .into();
    let mut response = agent
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|_| CheckError::Network)?;
    let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok());
    if let Some(error) = status_error(
        response.status().as_u16(),
        header("x-ratelimit-remaining"),
        header("retry-after").is_some(),
    ) {
        return Err(error);
    }
    response
        .body_mut()
        .with_config()
        .limit(MAX_BODY)
        .read_to_string()
        .map_err(|err| match err {
            ureq::Error::Io(_) | ureq::Error::Timeout(_) => CheckError::Network,
            _ => CheckError::BadResponse,
        })
}

#[tauri::command]
pub async fn check_update(app: tauri::AppHandle) -> Result<Update, CheckError> {
    let installed = app.package_info().version.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let installers = installers(
            std::env::consts::OS,
            std::env::consts::ARCH,
            linux_packaging(),
        );
        evaluate(&installed, &fetch(RELEASES_API)?, &installers)
    })
    .await
    .map_err(|_| CheckError::BadResponse)?
}

/// Open release notes or an installer in the system browser.
#[tauri::command]
pub fn open_release_url(url: String) -> Result<(), String> {
    let url = release_url(&url).ok_or("not a release address of pescrv/cq")?;
    open::that_detached(url.as_str()).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "https://github.com/pescrv/cq/releases";

    fn release(tag: &str, prerelease: bool, draft: bool, assets: &[&str]) -> serde_json::Value {
        let assets: Vec<_> = assets
            .iter()
            .map(|name| {
                serde_json::json!({
                    "name": name,
                    "browser_download_url": format!("{BASE}/download/{tag}/{name}"),
                })
            })
            .collect();
        serde_json::json!({
            "tag_name": tag,
            "html_url": format!("{BASE}/tag/{tag}"),
            "draft": draft,
            "prerelease": prerelease,
            "assets": assets,
        })
    }

    /// A release with an Apple Silicon installer.
    fn mac(version: &str) -> serde_json::Value {
        let name = format!("cq-studio-{version}-aarch64-apple-darwin.dmg");
        release(
            &format!("v{version}"),
            version.contains('-'),
            false,
            &[&name],
        )
    }

    fn check(installed: &str, releases: &[serde_json::Value]) -> Result<Update, CheckError> {
        evaluate(
            &Version::parse(installed).unwrap(),
            &serde_json::to_string(releases).unwrap(),
            &installers("macos", "aarch64", LinuxPackaging::Other),
        )
    }

    fn offered(installed: &str, releases: &[serde_json::Value]) -> Option<String> {
        match check(installed, releases).unwrap() {
            Update::Available { version, .. } => Some(version),
            _ => None,
        }
    }

    #[test]
    fn versions_compare_as_semver() {
        let order = [
            "0.1.0-alpha.1",
            "0.1.0-alpha.2",
            "0.1.0-alpha.10",
            "0.1.0-beta.1",
            "0.1.0",
            "0.2.0-alpha.1",
        ];
        for (i, older) in order.iter().enumerate() {
            for newer in &order[i + 1..] {
                // A stable one is not offered prereleases: covered below.
                if !older.contains('-') && newer.contains('-') {
                    continue;
                }
                assert_eq!(offered(older, &[mac(newer)]).as_deref(), Some(*newer));
            }
        }
        // The same or an older one is not an update, whatever order GitHub lists them in.
        assert_eq!(
            check(
                "0.1.0-alpha.10",
                &[mac("0.1.0-alpha.2"), mac("0.1.0-alpha.10")]
            ),
            Ok(Update::UpToDate)
        );
        assert_eq!(
            offered(
                "0.1.0-alpha.1",
                &[
                    mac("0.1.0-alpha.10"),
                    mac("0.1.0-beta.1"),
                    mac("0.1.0-alpha.2")
                ]
            )
            .as_deref(),
            Some("0.1.0-beta.1")
        );
    }

    #[test]
    fn a_stable_version_is_never_offered_a_prerelease() {
        assert_eq!(check("0.1.0", &[mac("0.2.0-beta.1")]), Ok(Update::UpToDate));
        // Marked as one on GitHub, even without a suffix.
        let marked = release(
            "v0.2.0",
            true,
            false,
            &["cq-studio-0.2.0-aarch64-apple-darwin.dmg"],
        );
        assert_eq!(check("0.1.0", &[marked]), Ok(Update::UpToDate));
        assert_eq!(
            offered("0.1.0", &[mac("0.2.0-beta.1"), mac("0.1.1")]).as_deref(),
            Some("0.1.1")
        );
    }

    #[test]
    fn drafts_and_other_tags_are_ignored() {
        let draft = release(
            "v0.2.0",
            false,
            true,
            &["cq-studio-0.2.0-aarch64-apple-darwin.dmg"],
        );
        let other = release("nightly", false, false, &[]);
        assert_eq!(
            check("0.1.0-alpha.2", &[draft, other]),
            Ok(Update::UpToDate)
        );
    }

    #[test]
    fn only_a_studio_installer_for_this_computer_is_offered() {
        let names = [
            "cq-sentinel-0.2.0-aarch64-apple-darwin.tar.gz",
            "cq-studio-0.2.0-x86_64-apple-darwin.dmg",
            "SHA256SUMS",
        ];
        assert_eq!(
            check("0.1.0", &[release("v0.2.0", false, false, &names)]),
            Ok(Update::NoInstaller {
                version: "0.2.0".into(),
                notes_url: format!("{BASE}/tag/v0.2.0"),
            })
        );
        // A newer one without an installer does not hide an older one with it.
        assert_eq!(
            check(
                "0.1.0",
                &[release("v0.3.0", false, false, &names), mac("0.2.0")]
            ),
            Ok(Update::Available {
                version: "0.2.0".into(),
                notes_url: format!("{BASE}/tag/v0.2.0"),
                download_url: format!(
                    "{BASE}/download/v0.2.0/cq-studio-0.2.0-aarch64-apple-darwin.dmg"
                ),
            })
        );
    }

    #[test]
    fn installers_follow_system_architecture_and_packaging() {
        use LinuxPackaging::{AppImage, Deb, Other, Rpm};
        assert_eq!(
            installers("macos", "x86_64", Other),
            ["x86_64-apple-darwin.dmg"]
        );
        assert_eq!(
            installers("windows", "x86_64", Other),
            ["x86_64-pc-windows-msvc.exe", "x86_64-pc-windows-msvc.msi"]
        );
        assert_eq!(
            installers("linux", "aarch64", Deb),
            [
                "aarch64-unknown-linux-gnu.deb",
                "aarch64-unknown-linux-gnu.AppImage"
            ]
        );
        assert_eq!(
            installers("linux", "x86_64", Rpm)[0],
            "x86_64-unknown-linux-gnu.rpm"
        );
        assert_eq!(
            installers("linux", "x86_64", AppImage),
            ["x86_64-unknown-linux-gnu.AppImage"]
        );
        assert!(installers("freebsd", "x86_64", Other).is_empty());
    }

    #[test]
    fn only_this_repository_on_github_is_opened() {
        assert!(release_url(&format!("{BASE}/tag/v0.2.0")).is_some());
        for bad in [
            "http://github.com/pescrv/cq/releases/tag/v1",
            "https://github.com.example.org/pescrv/cq/releases/tag/v1",
            "https://user@github.com/pescrv/cq/releases/tag/v1",
            "https://github.com:8443/pescrv/cq/releases/tag/v1",
            "https://github.com/other/cq/releases/tag/v1",
            "https://github.com/pescrv/cq/releases/../../../other/repo",
            "file:///etc/passwd",
            "",
        ] {
            assert!(release_url(bad).is_none(), "{bad}");
        }
        let mut hostile = mac("0.2.0");
        hostile["assets"][0]["browser_download_url"] = "https://example.org/x.dmg".into();
        assert_eq!(check("0.1.0", &[hostile]), Err(CheckError::BadResponse));
    }

    #[test]
    fn errors_are_told_apart() {
        assert_eq!(status_error(200, Some("0"), false), None);
        assert_eq!(
            status_error(403, Some("0"), false),
            Some(CheckError::RateLimit)
        );
        assert_eq!(
            status_error(403, Some("59"), true),
            Some(CheckError::RateLimit)
        );
        assert_eq!(status_error(429, None, false), Some(CheckError::RateLimit));
        assert_eq!(
            status_error(403, Some("59"), false),
            Some(CheckError::BadResponse)
        );
        assert_eq!(
            status_error(500, None, false),
            Some(CheckError::BadResponse)
        );
        let installed = Version::new(0, 1, 0);
        for body in ["<html>", "{\"message\":\"Not Found\"}"] {
            assert_eq!(
                evaluate(&installed, body, &[]),
                Err(CheckError::BadResponse)
            );
        }
        // Nothing listens on port 1.
        assert_eq!(fetch("http://127.0.0.1:1/"), Err(CheckError::Network));
    }

    /// `cargo test -- --ignored`: one real request to the public API.
    #[test]
    #[ignore = "uses the network"]
    fn the_public_api_answers_as_expected() {
        let body = fetch(RELEASES_API).unwrap();
        let mac = installers("macos", "aarch64", LinuxPackaging::Other);
        let from_alpha1 = evaluate(&Version::parse("0.1.0-alpha.1").unwrap(), &body, &mac);
        println!("from 0.1.0-alpha.1 on Apple Silicon: {from_alpha1:?}");
        assert!(matches!(from_alpha1, Ok(Update::Available { .. })));
        let here = installers("linux", "aarch64", LinuxPackaging::Deb);
        let linux = evaluate(&Version::parse("0.1.0-alpha.1").unwrap(), &body, &here);
        println!("from 0.1.0-alpha.1 on Linux arm64: {linux:?}");
    }
}
