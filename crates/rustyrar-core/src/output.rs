//! Safe file output: every file is written next to its destination and renamed into place only
//! once it is complete, so a wrong password, damaged archive, or cancel never destroys data.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone, Timelike};
use tempfile::{NamedTempFile, TempPath};

use crate::RustyRarError;
use crate::security::sanitize_extract_path;

const WRITE_BUFFER: usize = 256 * 1024;

fn temp_in(dir: &Path) -> io::Result<NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".rustyrar-").suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // The default 0600 would stick to the final file; let the umask decide instead.
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    builder.tempfile_in(dir)
}

fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn persist(tmp: TempPath, target: &Path, replace: bool) -> Result<(), RustyRarError> {
    let res = if replace {
        tmp.persist(target)
    } else {
        tmp.persist_noclobber(target)
    };
    res.map_err(|e| {
        if !replace && target.exists() {
            RustyRarError::AlreadyExists(target.display().to_string())
        } else {
            RustyRarError::Io(e.error)
        }
    })
}

/// First free `name (2).ext`, `name (3).ext`, ... next to `path`; `path` itself when it is free.
pub fn unique_path(path: &Path) -> PathBuf {
    unique_path_where(path, |p| fs::symlink_metadata(p).is_err())
}

fn unique_path_where(path: &Path, is_free: impl Fn(&Path) -> bool) -> PathBuf {
    if is_free(path) {
        return path.to_path_buf();
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let lower = name.to_ascii_lowercase();
    let split = [".tar.gz", ".tar.zst"]
        .iter()
        .find(|s| lower.ends_with(*s) && name.len() > s.len())
        .map(|s| name.len() - s.len())
        .or_else(|| name.rfind('.').filter(|&i| i > 0))
        .unwrap_or(name.len());
    let (stem, ext) = name.split_at(split);
    (2u32..)
        .map(|n| path.with_file_name(format!("{stem} ({n}){ext}")))
        .find(|p| is_free(p))
        .expect("a free file name exists")
}

/// A new archive that replaces its destination only after it was written completely.
pub struct PendingArchive {
    tmp: NamedTempFile,
    target: PathBuf,
    overwrite: bool,
}

impl PendingArchive {
    pub fn begin(target: &Path, overwrite: bool) -> Result<Self, RustyRarError> {
        if !overwrite && fs::symlink_metadata(target).is_ok() {
            return Err(RustyRarError::AlreadyExists(target.display().to_string()));
        }
        let dir = parent_dir(target);
        fs::create_dir_all(dir)?;
        Ok(Self {
            tmp: temp_in(dir)?,
            target: target.to_path_buf(),
            overwrite,
        })
    }

    pub fn writer(&self) -> BufWriter<&File> {
        BufWriter::with_capacity(1024 * 1024, self.tmp.as_file())
    }

    pub fn commit(self, modified: Option<SystemTime>) -> Result<(), RustyRarError> {
        if let Some(t) = modified {
            let _ = self.tmp.as_file().set_modified(t);
        }
        persist(self.tmp.into_temp_path(), &self.target, self.overwrite)
    }
}

/// Reserved destination of one entry.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Target {
    pub path: PathBuf,
    replace: bool,
}

/// State shared by all files of one extraction.
pub struct ExtractSession<'a> {
    dest: &'a Path,
    overwrite: bool,
    zone: Option<String>,
    claimed: Mutex<HashMap<String, PathBuf>>,
    warnings: Mutex<Vec<String>>,
}

impl<'a> ExtractSession<'a> {
    pub fn new(archive: &Path, dest: &'a Path, overwrite: bool) -> Result<Self, RustyRarError> {
        fs::create_dir_all(dest)?;
        Ok(Self {
            dest,
            overwrite,
            zone: read_zone(archive),
            claimed: Mutex::default(),
            warnings: Mutex::default(),
        })
    }

    pub fn warn(&self, message: impl Into<String>) {
        self.warnings.lock().unwrap().push(message.into());
    }

    pub fn into_warnings(self) -> Vec<String> {
        self.warnings.into_inner().unwrap()
    }

    pub fn create_dir(&self, raw: &str) -> Result<(), RustyRarError> {
        Ok(fs::create_dir_all(sanitize_extract_path(self.dest, raw)?)?)
    }

    /// Resolve and reserve the destination of an entry. Two entries that differ only in letter
    /// case are one file on Windows, so the later one gets a new name instead of replacing it.
    pub fn claim(&self, raw: &str) -> Result<Target, RustyRarError> {
        let path = sanitize_extract_path(self.dest, raw)?;
        let mut claimed = self.claimed.lock().unwrap();
        match claimed.get(&fold(&path)) {
            // The same name twice: like other tools, the last entry wins.
            Some(earlier) if *earlier == path => {
                return Ok(Target {
                    path,
                    replace: true,
                });
            }
            Some(earlier) => {
                let renamed = unique_path_where(&path, |p| {
                    !claimed.contains_key(&fold(p)) && fs::symlink_metadata(p).is_err()
                });
                self.warn(format!(
                    "'{raw}' differs from '{}' only in letter case; extracted as '{}'",
                    file_name(earlier),
                    file_name(&renamed)
                ));
                claimed.insert(fold(&renamed), renamed.clone());
                return Ok(Target {
                    path: renamed,
                    replace: false,
                });
            }
            None => {}
        }
        if !self.overwrite && path.exists() {
            return Err(RustyRarError::AlreadyExists(path.display().to_string()));
        }
        claimed.insert(fold(&path), path.clone());
        Ok(Target {
            path,
            replace: self.overwrite,
        })
    }

    /// Path of a file this extraction already wrote (used to resolve hard links).
    pub fn extracted(&self, raw: &str) -> Option<PathBuf> {
        let path = sanitize_extract_path(self.dest, raw).ok()?;
        self.claimed
            .lock()
            .unwrap()
            .get(&fold(&path))
            .filter(|p| p.is_file())
            .cloned()
    }

    pub fn create(&self, target: Target) -> Result<PendingFile, RustyRarError> {
        let dir = parent_dir(&target.path);
        fs::create_dir_all(dir)?;
        Ok(PendingFile {
            file: BufWriter::with_capacity(WRITE_BUFFER, temp_in(dir)?),
            zone: self.zone.clone(),
            replace: target.replace,
            target: target.path,
        })
    }
}

fn fold(path: &Path) -> String {
    let s = path.to_string_lossy();
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s.into_owned()
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// A file being extracted. Dropping it without `commit` removes the partial data.
pub struct PendingFile {
    file: BufWriter<NamedTempFile>,
    target: PathBuf,
    replace: bool,
    zone: Option<String>,
}

impl Write for PendingFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl PendingFile {
    pub fn commit(self, modified: Option<SystemTime>) -> Result<(), RustyRarError> {
        let tmp = self.file.into_inner().map_err(|e| e.into_error())?;
        write_zone(tmp.path(), self.zone.as_deref());
        if let Some(t) = modified {
            let _ = tmp.as_file().set_modified(t);
        }
        persist(tmp.into_temp_path(), &self.target, self.replace)
    }

    /// Let `write` produce the file itself at a temporary path (used by the UnRAR library).
    pub fn commit_with<T>(
        self,
        modified: Option<SystemTime>,
        write: impl FnOnce(&Path) -> Result<T, RustyRarError>,
    ) -> Result<T, RustyRarError> {
        let tmp = self
            .file
            .into_inner()
            .map_err(|e| e.into_error())?
            .into_temp_path();
        let out = write(&tmp)?;
        write_zone(&tmp, self.zone.as_deref());
        if let Some(t) = modified {
            if let Ok(f) = OpenOptions::new().write(true).open(&tmp) {
                let _ = f.set_modified(t);
            }
        }
        persist(tmp, &self.target, self.replace)?;
        Ok(out)
    }
}

fn zone_stream(path: &Path) -> PathBuf {
    let mut s = OsString::from(path);
    s.push(":Zone.Identifier");
    PathBuf::from(s)
}

/// Mark of the Web of the archive: only zones 3 (Internet) and 4 (Restricted) matter.
fn read_zone(archive: &Path) -> Option<String> {
    if !cfg!(windows) {
        return None;
    }
    let raw = fs::read(zone_stream(archive)).ok()?;
    let zone: u32 = String::from_utf8_lossy(&raw)
        .lines()
        .find_map(|l| l.trim().strip_prefix("ZoneId=")?.trim().parse().ok())?;
    (zone >= 3).then(|| format!("[ZoneTransfer]\r\nZoneId={zone}\r\n"))
}

fn write_zone(path: &Path, zone: Option<&str>) {
    if let Some(z) = zone {
        // File systems without alternate streams (FAT, network shares) cannot hold the mark.
        let _ = fs::write(zone_stream(path), z);
    }
}

pub fn unix_time(secs: u64) -> Option<SystemTime> {
    UNIX_EPOCH.checked_add(Duration::from_secs(secs))
}

/// Windows FILETIME (100 ns ticks since 1601) to `SystemTime`.
pub fn windows_time(ticks: u64) -> Option<SystemTime> {
    const EPOCH_DIFF_SECS: u64 = 11_644_473_600;
    let secs = (ticks / 10_000_000).checked_sub(EPOCH_DIFF_SECS)?;
    if ticks > i64::MAX as u64 {
        return None;
    }
    UNIX_EPOCH.checked_add(Duration::new(secs, (ticks % 10_000_000) as u32 * 100))
}

/// ZIP and RAR store local wall-clock time.
pub fn local_time(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> Option<SystemTime> {
    let naive = NaiveDate::from_ymd_opt(y, mo, d)?.and_hms_opt(h, mi, s.min(59))?;
    Local
        .from_local_datetime(&naive)
        .earliest()
        .map(SystemTime::from)
}

/// Packed MS-DOS date/time as reported by UnRAR.
pub fn dos_time(v: u32) -> Option<SystemTime> {
    local_time(
        1980 + (v >> 25) as i32,
        (v >> 21) & 15,
        (v >> 16) & 31,
        (v >> 11) & 31,
        (v >> 5) & 63,
        (v & 31) * 2,
    )
}

pub fn zip_time(t: SystemTime) -> Option<zip::DateTime> {
    let l: DateTime<Local> = t.into();
    zip::DateTime::from_date_and_time(
        u16::try_from(l.year()).ok()?,
        l.month() as u8,
        l.day() as u8,
        l.hour() as u8,
        l.minute() as u8,
        l.second() as u8,
    )
    .ok()
}

pub fn format_time(t: SystemTime) -> String {
    DateTime::<Local>::from(t)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

pub fn modified_of(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}
