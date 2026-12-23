//! Installs an update in place. The package is downloaded and checked in the background and waits
//! in `update.staging` beside the program. "Restart to Update" starts the new executable from
//! there; it waits for this one to exit, swaps the files, and starts the program again. If the swap
//! fails, the old files go back. The `data` folder and unknown files are never touched.

use crate::updater::{self, Package};
use rustyrar_core::{CancelToken, ExtractOptions, ExtractTarget, OnExisting, ProgressTracker, extract_archive};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs::{self, File, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

pub const APPLY_UPDATE: &str = "--apply-update";
const EXE: &str = "rustyrar-desktop.exe";
/// Everything an update may replace.
const FILES: [&str; 4] = [EXE, "rustyrar.exe", "README.md", "LICENSE"];
const STAGING: &str = "update.staging";
const OLD: &str = "update.old";
const LOCK: &str = "update.lock";

/// The program's folder, if it is ours alone: a portable copy (with a `data` folder) or an
/// installed one. A lone executable, say in Downloads, only gets a link to the new version.
pub fn target_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let ours = dir.join("data").is_dir() || dir.join("Uninstall.exe").is_file();
    (ours && exe.file_name()? == EXE).then(|| dir.to_path_buf())
}

/// Held by the window that prepares an update until that window exits.
fn lock(dir: &Path) -> Result<File, String> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK))
        .map_err(|e| format!("cannot write to {}: {e}", dir.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => {
            Err("another RustyRAR window is already preparing the update".to_owned())
        }
        Err(TryLockError::Error(e)) => Err(e.to_string()),
    }
}

/// An update that waits for "Restart to Update".
pub struct Staged {
    pub version: String,
    staging: PathBuf,
    _lock: File,
}

/// Download, verify, and unpack the package.
pub fn stage(
    dir: &Path,
    version: &str,
    package: &Package,
    progress: impl Fn(f32),
) -> Result<Staged, String> {
    let lock = lock(dir)?;
    let staging = dir.join(STAGING);
    let result = (|| {
        remove_dir(&staging).map_err(|e| format!("cannot remove an older update: {e}"))?;
        fs::create_dir(&staging).map_err(|e| e.to_string())?;
        let zip = staging.join("package.zip");
        download(package, &zip, progress)?;
        if sha256(&zip).map_err(|e| e.to_string())? != package.sha256 {
            return Err("the downloaded update is damaged (its checksum differs)".to_owned());
        }
        let new = staging.join("new");
        let options = ExtractOptions {
            archive_path: zip,
            target: ExtractTarget::Custom(new.clone()),
            password: None,
            selected_entries: Vec::new(),
            existing: OnExisting::Fail,
            max_output_bytes: None,
            names: Default::default(),
        };
        extract_archive(
            &options,
            0,
            &ProgressTracker::noop("update"),
            &CancelToken::new(),
        )
        .map_err(|e| e.to_string())?;
        if !new.join(EXE).is_file() {
            return Err(format!("the update has no {EXE}"));
        }
        Ok(())
    })();
    if let Err(e) = result {
        let _ = remove_dir(&staging);
        return Err(e);
    }
    Ok(Staged {
        version: version.to_owned(),
        staging,
        _lock: lock,
    })
}

fn download(package: &Package, to: &Path, progress: impl Fn(f32)) -> Result<(), String> {
    let mut curl = updater::curl()
        .args(["-f", "--max-time", "1800", "-o"])
        .arg(to)
        .arg(&package.url)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start curl: {e}"))?;
    while curl.try_wait().map_err(|e| e.to_string())?.is_none() {
        let done = fs::metadata(to).map_or(0, |m| m.len());
        progress(done as f32 / package.size.max(1) as f32);
        std::thread::sleep(Duration::from_millis(200));
    }
    let out = curl.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "the update could not be downloaded: {}",
            stderr.trim()
        ));
    }
    Ok(())
}

fn sha256(path: &Path) -> io::Result<String> {
    let digest = Sha256::digest(fs::read(path)?);
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

fn remove_dir(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

impl Staged {
    /// Start the helper. It begins once this process has exited and so released the lock.
    pub fn restart(&self, args: &[OsString]) -> Result<(), String> {
        Command::new(self.staging.join("new").join(EXE))
            .arg(APPLY_UPDATE)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(drop)
            .map_err(|e| format!("cannot start the update: {e}"))
    }
}

/// Remove what the last update left behind, unless another window is using it.
pub fn clean_up() {
    if let Some(dir) = target_dir().filter(|d| d.join(LOCK).exists()) {
        if let Ok(_lock) = lock(&dir) {
            let _ = remove_dir(&dir.join(STAGING));
            let _ = remove_dir(&dir.join(OLD));
        }
    }
}

/// The helper's whole job; it runs from `<dir>\update.staging\new`.
pub fn apply(args: &[OsString]) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe
        .ancestors()
        .nth(2)
        .filter(|staging| staging.ends_with(STAGING))
        .and_then(Path::parent)
    else {
        return;
    };
    let log = |message: String| {
        let folder = Some(dir.join("data")).filter(|d| d.is_dir());
        let path = folder.as_deref().unwrap_or(dir).join("update.log");
        if let Ok(mut f) = File::options().create(true).append(true).open(path) {
            let now = rustyrar_core::output::format_time(std::time::SystemTime::now());
            let _ = writeln!(f, "{now} {message}");
        }
    };
    match retry(|| lock(dir)) {
        Ok(_lock) => match swap(&dir.join(STAGING).join("new"), dir) {
            Ok(()) => {
                update_uninstall_entry(dir);
                log(format!("updated to {}", updater::current_version()));
            }
            Err(e) => log(format!("update failed, the previous version was kept: {e}")),
        },
        Err(e) => {
            log(format!("update not installed: {e}"));
            return; // the old program still runs
        }
    }
    if let Err(e) = Command::new(dir.join(EXE))
        .args(args)
        .current_dir(dir)
        .spawn()
    {
        log(format!("could not start RustyRAR: {e}"));
    }
}

/// Repeat for up to 30 s: programs and virus scanners may hold a file for a moment.
fn retry<T, E>(mut run: impl FnMut() -> Result<T, E>) -> Result<T, E> {
    for _ in 0..60 {
        if let Ok(value) = run() {
            return Ok(value);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    run()
}

/// Put the new files in and keep the replaced ones in `update.old`. (Windows lets a running
/// executable be renamed, so other open windows do not matter.) On failure everything goes back.
fn swap(new: &Path, dir: &Path) -> io::Result<()> {
    let old = dir.join(OLD);
    retry(|| remove_dir(&old))?;
    fs::create_dir(&old)?;
    let mut replaced = Vec::new();
    let result = (|| {
        for name in FILES.into_iter().filter(|n| new.join(n).is_file()) {
            let target = dir.join(name);
            let existed = target.exists();
            if existed {
                retry(|| fs::rename(&target, old.join(name)))?;
            }
            replaced.push((name, existed));
            fs::copy(new.join(name), &target)?;
        }
        Ok(())
    })();
    if result.is_err() {
        for (name, existed) in replaced.into_iter().rev() {
            let _ = fs::remove_file(dir.join(name));
            if existed {
                retry(|| fs::rename(old.join(name), dir.join(name)))?;
            }
        }
    }
    result
}

/// Keep the version in Windows' list of installed apps right.
fn update_uninstall_entry(dir: &Path) {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
    let path = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\RustyRAR";
    let hkcu = winreg::RegKey::predef(HKEY_CURRENT_USER);
    if let Ok(key) = hkcu.open_subkey_with_flags(path, KEY_READ | KEY_WRITE) {
        let location: String = key.get_value("InstallLocation").unwrap_or_default();
        if Path::new(&location) == dir {
            let _ = key.set_value("DisplayVersion", &updater::current_version());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    fn write(dir: &Path, files: &[(&str, &str)]) {
        for (name, body) in files {
            let path = dir.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        }
    }

    #[test]
    fn swap_replaces_only_our_files() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, new) = (tmp.path().join("app"), tmp.path().join("new"));
        write(
            &dir,
            &[
                (EXE, "old"),
                ("data/settings.json", "mine"),
                ("notes.txt", "mine"),
            ],
        );
        write(
            &new,
            &[
                (EXE, "new"),
                ("LICENSE", "new"),
                ("data/settings.json", "x"),
                ("notes.txt", "x"),
            ],
        );
        swap(&new, &dir).unwrap();
        let read = |n: &str| fs::read_to_string(dir.join(n)).unwrap();
        assert_eq!((read(EXE), read("LICENSE")), ("new".into(), "new".into()));
        assert_eq!(
            (read("data/settings.json"), read("notes.txt")),
            ("mine".into(), "mine".into())
        );
        assert_eq!(fs::read_to_string(dir.join(OLD).join(EXE)).unwrap(), "old");
    }

    #[test]
    fn failed_swap_puts_everything_back() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, new) = (tmp.path().join("app"), tmp.path().join("new"));
        write(&dir, &[(EXE, "old"), ("rustyrar.exe", "old")]);
        write(&new, &[(EXE, "new"), ("rustyrar.exe", "new")]);
        // Nobody else may read the second file, so copying it fails.
        let held = File::options()
            .read(true)
            .share_mode(0)
            .open(new.join("rustyrar.exe"))
            .unwrap();
        assert!(swap(&new, &dir).is_err());
        drop(held);
        for name in [EXE, "rustyrar.exe"] {
            assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), "old", "{name}");
        }
    }

    #[test]
    fn only_one_window_prepares_an_update() {
        let tmp = tempfile::tempdir().unwrap();
        let first = lock(tmp.path()).unwrap();
        assert!(lock(tmp.path()).is_err());
        drop(first);
        assert!(lock(tmp.path()).is_ok());
    }
}
