//! Installs an update in place. The package is downloaded and checked in the background and waits
//! in `update.staging` beside the program. "Restart to Update" starts the new executable from
//! there; it waits for this one to exit, swaps the files, and starts the program again. If the swap
//! fails, the old files go back. The `data` folder and unknown files are never touched.

use crate::updater::{self, Package};
use rsarchive_core::{CancelToken, ExtractOptions, ExtractTarget, OnExisting, ProgressTracker, extract_archive};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs::{self, File, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

pub const APPLY_UPDATE: &str = "--apply-update";
const EXE: &str = "rsarchive-desktop.exe";
const CLI: &str = "rsarchive.exe";
/// Everything an update may replace.
const FILES: [&str; 4] = [EXE, CLI, "README.md", "LICENSE"];
/// The names up to version 0.5. Those versions accept only a package that has `OLD_EXE`, so the
/// one made for them holds this program under that name.
const OLD_EXE: &str = "rustyrar-desktop.exe";
const OLD_CLI: &str = "rustyrar.exe";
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
            Err("another RS.Archive window is already preparing the update".to_owned())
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

/// What an update does in the program's folder.
struct Plan {
    /// Files of the package and their names in the folder.
    files: Vec<(&'static str, &'static str)>,
    /// Files that go away.
    retired: Vec<&'static str>,
    /// The program to start then.
    exe: &'static str,
}

impl Plan {
    fn new(renamed: bool, dir: &Path) -> Self {
        let same = |names: &[&'static str]| names.iter().map(|n| (*n, *n)).collect::<Vec<_>>();
        if !renamed {
            return Self { files: same(&FILES), retired: Vec::new(), exe: EXE };
        }
        let mut files = same(&FILES[2..]);
        // The old uninstaller and the shortcuts of an installed copy know only the old names. It
        // keeps them until the new installer replaces it.
        if dir.join("Uninstall.exe").is_file() {
            files.extend([(OLD_EXE, OLD_EXE), (CLI, OLD_CLI)]);
            return Self { files, retired: Vec::new(), exe: OLD_EXE };
        }
        files.extend([(OLD_EXE, EXE), (CLI, CLI)]);
        Self { files, retired: vec![OLD_EXE, OLD_CLI], exe: EXE }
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
            let now = rsarchive_core::output::format_time(std::time::SystemTime::now());
            let _ = writeln!(f, "{now} {message}");
        }
    };
    let plan = Plan::new(exe.ends_with(OLD_EXE), dir);
    match retry(|| lock(dir)) {
        Ok(_lock) => match swap(&dir.join(STAGING).join("new"), dir, &plan) {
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
    // After a failed renaming only the old program is there.
    let start = [plan.exe, OLD_EXE].map(|name| dir.join(name)).into_iter().find(|p| p.is_file());
    if let Err(e) = Command::new(start.unwrap_or_else(|| dir.join(EXE)))
        .args(args)
        .current_dir(dir)
        .spawn()
    {
        log(format!("could not start RS.Archive: {e}"));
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
fn swap(new: &Path, dir: &Path, plan: &Plan) -> io::Result<()> {
    let old = dir.join(OLD);
    retry(|| remove_dir(&old))?;
    fs::create_dir(&old)?;
    let mut replaced = Vec::new();
    let mut put_away = |name: &'static str| -> io::Result<()> {
        let existed = dir.join(name).exists();
        if existed {
            retry(|| fs::rename(dir.join(name), old.join(name)))?;
        }
        replaced.push((name, existed));
        Ok(())
    };
    let result = (|| {
        for (from, to) in plan.files.iter().filter(|(from, _)| new.join(from).is_file()) {
            put_away(to)?;
            fs::copy(new.join(from), dir.join(to))?;
        }
        plan.retired.iter().try_for_each(|name| put_away(name))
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
    let hkcu = winreg::RegKey::predef(HKEY_CURRENT_USER);
    for name in ["RS.Archive", "RustyRAR"] {
        let path = format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{name}");
        if let Ok(key) = hkcu.open_subkey_with_flags(path, KEY_READ | KEY_WRITE) {
            let location: String = key.get_value("InstallLocation").unwrap_or_default();
            if Path::new(&location) == dir {
                let _ = key.set_value("DisplayVersion", &updater::current_version());
            }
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
        swap(&new, &dir, &Plan::new(false, &dir)).unwrap();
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
        write(&dir, &[(EXE, "old"), ("rsarchive.exe", "old")]);
        write(&new, &[(EXE, "new"), ("rsarchive.exe", "new")]);
        // Nobody else may read the second file, so copying it fails.
        let held = File::options()
            .read(true)
            .share_mode(0)
            .open(new.join("rsarchive.exe"))
            .unwrap();
        assert!(swap(&new, &dir, &Plan::new(false, &dir)).is_err());
        drop(held);
        for name in [EXE, "rsarchive.exe"] {
            assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), "old", "{name}");
        }
    }

    #[test]
    fn an_update_from_the_old_name_renames_a_portable_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, new) = (tmp.path().join("app"), tmp.path().join("new"));
        write(&dir, &[(OLD_EXE, "old"), (OLD_CLI, "old"), ("LICENSE", "old"), ("data/native_settings.json", "mine")]);
        write(&new, &[(OLD_EXE, "new"), (CLI, "new"), ("LICENSE", "new")]);
        let names = || {
            let mut names: Vec<String> =
                fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        };
        // A failure leaves the old program as it was.
        let held = File::options().read(true).share_mode(0).open(new.join(CLI)).unwrap();
        assert!(swap(&new, &dir, &Plan::new(true, &dir)).is_err());
        drop(held);
        assert_eq!(names(), ["LICENSE", "data", OLD_EXE, OLD_CLI, OLD]);
        assert_eq!(fs::read_to_string(dir.join(OLD_EXE)).unwrap(), "old");

        let plan = Plan::new(true, &dir);
        swap(&new, &dir, &plan).unwrap();
        assert_eq!((names(), plan.exe), (["LICENSE", "data", EXE, CLI, OLD].map(String::from).to_vec(), EXE));
        assert_eq!(fs::read_to_string(dir.join(EXE)).unwrap(), "new");

        // The uninstaller of an installed copy would not find other names.
        let dir = tmp.path().join("installed");
        write(&dir, &[(OLD_EXE, "old"), (OLD_CLI, "old"), ("Uninstall.exe", "old")]);
        let plan = Plan::new(true, &dir);
        swap(&new, &dir, &plan).unwrap();
        assert_eq!(plan.exe, OLD_EXE);
        for name in [OLD_EXE, OLD_CLI] {
            assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), "new", "{name}");
        }
        assert!(!dir.join(EXE).exists());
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
