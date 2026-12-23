//! Finds the newest release. Every release carries a small feed file with the version, the address
//! of the portable package, and its SHA-256 hash.

use serde::Serialize;
use std::process::{Command, Stdio};

/// The only place updates come from.
const RELEASES_URL: &str = "https://github.com/dyeabel/RS.Archive/releases";
/// `windows-x64-portable.json` is for versions up to 0.5, which had another name.
const FEED: &str = "rsarchive-windows-x64.json";

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_url: String,
    #[serde(skip)]
    pub package: Option<Package>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Package {
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Plain `major.minor.patch`; anything else is not a version of ours.
fn parse_version(raw: &str) -> Option<[u64; 3]> {
    let parts: Vec<u64> = raw
        .split('.')
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    parts.try_into().ok()
}

/// Debug builds may rehearse an update from a server on this computer, never from elsewhere.
fn is_rehearsal(url: &str) -> bool {
    cfg!(debug_assertions) && url.starts_with("http://127.0.0.1:")
}

fn feed_url() -> String {
    std::env::var("RSARCHIVE_UPDATE_FEED")
        .ok()
        .filter(|url| is_rehearsal(url))
        .unwrap_or_else(|| format!("{RELEASES_URL}/latest/download/{FEED}"))
}

pub fn curl() -> Command {
    // Windows 10 and later ship curl; the full path keeps a planted curl.exe out.
    let exe = match std::env::var_os("SystemRoot") {
        Some(root) if cfg!(windows) => std::path::Path::new(&root)
            .join("System32")
            .join("curl.exe"),
        _ => "curl".into(),
    };
    let mut cmd = Command::new(exe);
    // `-q`: ignore the user's .curlrc, which could turn certificate checks off.
    cmd.args(["-q", "-sSL"]);
    if !cfg!(debug_assertions) {
        cmd.args(["--proto", "=https", "--proto-redir", "=https"]);
    }
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

pub fn check_for_update() -> Result<UpdateInfo, String> {
    let url = feed_url();
    let out = curl()
        .args([
            "--max-time",
            "30",
            "--max-filesize",
            "65536",
            "-w",
            "\n%{http_code}",
            &url,
        ])
        .output()
        .map_err(|e| format!("cannot start curl: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("update check failed: {}", stderr.trim()));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, status) = text.rsplit_once('\n').unwrap_or_default();
    match status {
        "200" => parse_feed(body, current_version()),
        // No release yet, or one without a feed.
        "404" => Ok(up_to_date(current_version())),
        _ => Err(format!("update check failed: the server answered {status}")),
    }
}

fn up_to_date(current: &str) -> UpdateInfo {
    UpdateInfo {
        current_version: current.to_owned(),
        latest_version: current.to_owned(),
        update_available: false,
        release_url: RELEASES_URL.to_owned(),
        package: None,
    }
}

fn parse_feed(body: &str, current: &str) -> Result<UpdateInfo, String> {
    let feed: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("invalid update feed: {e}"))?;
    let version = feed["version"].as_str().unwrap_or_default();
    let newest = parse_version(version).ok_or("invalid update feed: no version")?;
    if Some(newest) <= parse_version(current) {
        return Ok(up_to_date(current));
    }

    let url = feed["url"].as_str().unwrap_or_default();
    if !url.starts_with(&format!("{RELEASES_URL}/download/v{version}/")) && !is_rehearsal(url) {
        return Err("invalid update feed: the package is not in our release".to_owned());
    }
    let sha256 = feed["sha256hash"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid update feed: no SHA-256 hash".to_owned());
    }
    Ok(UpdateInfo {
        current_version: current.to_owned(),
        latest_version: version.to_owned(),
        update_available: true,
        release_url: format!("{RELEASES_URL}/tag/v{version}"),
        package: Some(Package {
            url: url.to_owned(),
            sha256,
            size: feed["size"].as_u64().unwrap_or(0),
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(version: &str, hash: &str) -> String {
        format!(
            r#"{{"version":"{version}","url":"{RELEASES_URL}/download/v{version}/p.zip","sha256hash":"{hash}","size":5}}"#
        )
    }

    #[test]
    fn only_a_newer_version_is_an_update() {
        let hash = "AB".repeat(32);
        for (version, newer) in [
            ("0.4.1", true),
            ("0.10.0", true),
            ("0.4.0", false),
            ("0.3.9", false),
        ] {
            let info = parse_feed(&feed(version, &hash), "0.4.0").unwrap();
            assert_eq!(info.update_available, newer, "{version}");
            assert_eq!(info.package.is_some(), newer);
        }
        let package = parse_feed(&feed("1.0.0", &hash), "0.4.0")
            .unwrap()
            .package
            .unwrap();
        assert_eq!(package.sha256, "ab".repeat(32));
    }

    #[test]
    fn a_malformed_feed_is_an_error() {
        let hash = "ab".repeat(32);
        for body in [
            "",
            "{}",
            &feed("../x", &hash),
            &feed("1.0", &hash),
            &feed("1.0.0", "abc"),
        ] {
            assert!(parse_feed(body, "0.4.0").is_err(), "{body}");
        }
    }

    #[test]
    fn packages_from_elsewhere_are_refused() {
        let ours = feed("1.0.0", &"ab".repeat(32));
        for elsewhere in [
            "https://github.com/Sujalx77/Rustyrar/releases",
            "https://github.com/dyeabel/RS.Archive-x/releases",
            "https://github.com.evil.example/dyeabel/RS.Archive/releases",
            "http://github.com/dyeabel/RS.Archive/releases",
            "http://127.0.0.1.evil.example/releases",
            "",
        ] {
            let body = ours.replace(RELEASES_URL, elsewhere);
            assert!(parse_feed(&body, "0.4.0").is_err(), "{elsewhere}");
        }
        assert!(parse_feed(&ours, "0.4.0").is_ok());
    }
}
