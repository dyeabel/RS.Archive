//! Update check and signed one-click update.
//!
//! An installer runs only after its minisign signature was verified with the public key built
//! into this program. Without a key the user is sent to the release page instead.

use serde::Serialize;
#[cfg(windows)]
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
const REPO_API_LATEST: &str = "https://api.github.com/repos/dyeabel/Rustyrar/releases/latest";
const RELEASES_URL: &str = "https://github.com/dyeabel/Rustyrar/releases";
#[cfg(windows)]
const ALLOWED_DOWNLOAD_PREFIX: &str = "https://github.com/dyeabel/Rustyrar/releases/download/";
/// Base64 minisign public key, or empty while releases are not signed.
#[cfg(any(windows, test))]
const PUBLIC_KEY: &str = include_str!("update-key.pub");
/// The signed comment of an installer is this text followed by its version.
#[cfg(any(windows, test))]
const COMMENT_PREFIX: &str = "RustyRAR ";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_url: String,
    pub notes: String,
    pub installer_url: Option<String>,
    pub installer_name: Option<String>,
    pub installer_size: Option<u64>,
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches('v').trim_start_matches('V');
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_semver(latest), parse_semver(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

/// Check the signature, and that the signed version is newer than this one, so that an old
/// vulnerable release cannot be passed off as an update.
#[cfg(any(windows, test))]
fn verify_installer(key: &str, data: &[u8], signature: &str, current: &str) -> Result<(), String> {
    let key = minisign_verify::PublicKey::from_base64(key.trim())
        .map_err(|e| format!("invalid update key: {e}"))?;
    let signature = minisign_verify::Signature::decode(signature)
        .map_err(|e| format!("invalid update signature: {e}"))?;
    key.verify(data, &signature, false)
        .map_err(|_| "the update is not signed by the RustyRAR maintainer".to_owned())?;
    let version = signature
        .trusted_comment()
        .strip_prefix(COMMENT_PREFIX)
        .unwrap_or_default();
    if !is_newer(version, current) {
        return Err(format!(
            "the downloaded update '{version}' is not newer than {current}"
        ));
    }
    Ok(())
}

/// Values go in as environment variables and never become part of the script text.
#[cfg(windows)]
fn powershell(script: &str, vars: &[(&str, &std::ffi::OsStr)]) -> Command {
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", script])
        .envs(vars.iter().copied())
        .creation_flags(CREATE_NO_WINDOW);
    cmd
}

#[cfg(windows)]
pub fn check_for_update() -> Result<UpdateInfo, String> {
    // 404 means that no release has been published yet.
    let script = "[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); \
         $ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; \
         try { \
           $r=Invoke-WebRequest -Uri $env:RR_URL -Headers @{'User-Agent'='RustyRAR';'Accept'='application/vnd.github+json'} -UseBasicParsing -TimeoutSec 12; \
           [Console]::Out.Write($r.Content) \
         } catch { \
           if ($_.Exception.Response -and [int]$_.Exception.Response.StatusCode -eq 404) { [Console]::Out.Write('{}') } \
           else { [Console]::Error.Write($_.Exception.Message); exit 1 } \
         }";
    let out = powershell(script, &[("RR_URL", REPO_API_LATEST.as_ref())])
        .output()
        .map_err(|e| format!("failed to launch update check: {e}"))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("update check failed: {}", stderr.trim()));
    }

    let raw = String::from_utf8_lossy(&out.stdout);
    let trimmed = raw.trim().trim_start_matches('\u{feff}');
    let json: serde_json::Value =
        serde_json::from_str(trimmed).map_err(|e| format!("invalid release metadata: {e}"))?;

    // The JSON has no tag when there is no release: then this version is the latest one.
    let tag = json["tag_name"].as_str().unwrap_or(current_version());
    let latest_version = tag
        .trim_start_matches('v')
        .trim_start_matches('V')
        .to_owned();
    let release_url = json["html_url"].as_str().unwrap_or(RELEASES_URL).to_owned();
    let notes = json["body"].as_str().unwrap_or("").trim().to_owned();

    let mut installer_url = None;
    let mut installer_name = None;
    let mut installer_size = None;
    let assets = json["assets"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let asset = |wanted: &dyn Fn(&str) -> bool| {
        assets
            .iter()
            .find(|a| a["name"].as_str().is_some_and(wanted))
    };
    let setup = asset(&|n| n.starts_with("RustyRAR-") && n.ends_with("-windows-x64-setup.exe"));
    if let (Some(a), false) = (setup, PUBLIC_KEY.trim().is_empty()) {
        let name = a["name"].as_str().unwrap_or_default();
        if asset(&|n| n.strip_suffix(".minisig") == Some(name)).is_some() {
            installer_url = a["browser_download_url"].as_str().map(str::to_owned);
            installer_name = Some(name.to_owned());
            installer_size = a["size"].as_u64();
        }
    }

    let current = current_version().to_owned();
    let update_available = is_newer(&latest_version, &current);

    Ok(UpdateInfo {
        current_version: current,
        latest_version,
        update_available,
        release_url,
        notes,
        installer_url,
        installer_name,
        installer_size,
    })
}

#[cfg(not(windows))]
pub fn check_for_update() -> Result<UpdateInfo, String> {
    Ok(UpdateInfo {
        current_version: current_version().to_owned(),
        latest_version: current_version().to_owned(),
        update_available: false,
        release_url: RELEASES_URL.to_owned(),
        notes: String::new(),
        installer_url: None,
        installer_name: None,
        installer_size: None,
    })
}

#[cfg(windows)]
pub fn download_and_launch_installer(
    installer_url: &str,
    installer_name: &str,
) -> Result<(), String> {
    if PUBLIC_KEY.trim().is_empty() {
        return Err("this build has no update key; download the update manually".to_owned());
    }
    if !installer_url.starts_with(ALLOWED_DOWNLOAD_PREFIX) || !installer_name.ends_with(".exe") {
        return Err("refusing to download update from untrusted URL".to_owned());
    }

    // A fresh private folder: nothing planted earlier can sit next to the installer.
    let dir = tempfile::Builder::new()
        .prefix("rustyrar-update-")
        .tempdir()
        .map_err(|e| format!("cannot create a temporary folder: {e}"))?;
    let setup = dir.path().join("setup.exe");
    let signature = dir.path().join("setup.exe.minisig");
    let script = "$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; \
         Invoke-WebRequest -Uri \"$env:RR_URL.minisig\" -OutFile $env:RR_SIG -UseBasicParsing -TimeoutSec 30; \
         Invoke-WebRequest -Uri $env:RR_URL -OutFile $env:RR_SETUP -UseBasicParsing -TimeoutSec 300";
    let dl = powershell(
        script,
        &[
            ("RR_URL", installer_url.as_ref()),
            ("RR_SIG", signature.as_os_str()),
            ("RR_SETUP", setup.as_os_str()),
        ],
    )
    .output()
    .map_err(|e| format!("failed to download update: {e}"))?;
    if !dl.status.success() {
        let stderr = String::from_utf8_lossy(&dl.stderr);
        return Err(format!("update download failed: {}", stderr.trim()));
    }

    let data = std::fs::read(&setup).map_err(|e| format!("cannot read the update: {e}"))?;
    let signature = std::fs::read_to_string(&signature)
        .map_err(|e| format!("cannot read the update signature: {e}"))?;
    verify_installer(PUBLIC_KEY, &data, &signature, current_version())?;

    // Wait for this process to exit, install silently, start the new version, clean up.
    let relaunch = std::env::current_exe().map_err(|e| e.to_string())?;
    let helper = "Wait-Process -Id $env:RR_PID -Timeout 30 -ErrorAction SilentlyContinue; \
         $p = Start-Process -FilePath $env:RR_SETUP -ArgumentList '/S' -Wait -PassThru; \
         Remove-Item -LiteralPath $env:RR_DIR -Recurse -Force -ErrorAction SilentlyContinue; \
         if ($p.ExitCode -eq 0) { Start-Process -FilePath $env:RR_APP }";
    let dir = dir.keep();
    powershell(
        helper,
        &[
            ("RR_PID", std::process::id().to_string().as_ref()),
            ("RR_SETUP", setup.as_os_str()),
            ("RR_DIR", dir.as_os_str()),
            ("RR_APP", relaunch.as_os_str()),
        ],
    )
    .spawn()
    .map_err(|e| format!("failed to start updater: {e}"))?;

    Ok(())
}

#[cfg(not(windows))]
pub fn download_and_launch_installer(_url: &str, _name: &str) -> Result<(), String> {
    Err("one-click update is currently supported on Windows only".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_works() {
        assert!(is_newer("0.3.0", "0.2.0"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
    }

    #[test]
    fn only_newer_versions_signed_with_our_key_are_accepted() {
        use minisign::{KeyAlgorithm, KeyPair};
        let ours = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
        let other = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
        let key = ours.pk.to_base64();
        let sign = |pair: &KeyPair, comment: &str| {
            minisign::sign(None, &pair.sk, &b"setup"[..], Some(comment), None)
                .unwrap()
                .into_string()
        };
        let good = sign(&ours, "RustyRAR 1.2.0");
        assert_eq!(verify_installer(&key, b"setup", &good, "1.1.9"), Ok(()));
        assert!(verify_installer(&key, b"tampered", &good, "1.1.9").is_err());
        assert!(verify_installer(&key, b"setup", &good, "1.2.0").is_err());
        assert!(
            verify_installer(&key, b"setup", &good.replace("1.2.0", "9.9.9"), "1.1.9").is_err()
        );
        assert!(verify_installer(&key, b"setup", &sign(&ours, "other"), "1.1.9").is_err());
        assert!(
            verify_installer(&key, b"setup", &sign(&other, "RustyRAR 1.2.0"), "1.1.9").is_err()
        );
        assert!(verify_installer("", b"setup", &good, "1.1.9").is_err());
    }
}
