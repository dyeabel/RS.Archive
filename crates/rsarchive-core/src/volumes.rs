//! Archives split into numbered parts (`backup.7z.001`, `backup.7z.002`, ...), as 7-Zip and
//! WinRAR write them: one archive cut into pieces, so reading the pieces in order is enough.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// `backup.7z.002` -> (`backup.7z`, 2, 3 digits)
fn split_name(name: &str) -> Option<(&str, u32, usize)> {
    let (stem, digits) = name.rsplit_once('.')?;
    let numeric = digits.len() >= 3 && digits.bytes().all(|b| b.is_ascii_digit());
    (numeric && !stem.is_empty())
        .then(|| digits.parse().ok())
        .flatten()
        .map(|n| (stem, n, digits.len()))
}

pub(crate) fn part_path(target: &Path, number: u32, digits: usize) -> PathBuf {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    target.with_file_name(format!("{name}.{number:0digits$}"))
}

/// The archive name without the part number, when `path` belongs to a set whose first part exists.
pub(crate) fn set_name(path: &Path) -> Option<(PathBuf, usize)> {
    let (stem, _, digits) = split_name(path.file_name()?.to_str()?)?;
    let target = path.with_file_name(stem);
    part_path(&target, 1, digits)
        .is_file()
        .then_some((target, digits))
}

/// All files that make up the archive at `path`, in order.
pub fn volume_paths(path: &Path) -> Vec<PathBuf> {
    match set_name(path) {
        Some((target, digits)) => (1..)
            .map(|n| part_path(&target, n, digits))
            .take_while(|p| p.is_file())
            .collect(),
        None => vec![path.to_path_buf()],
    }
}

/// The part to open for the archive that `path` belongs to; `path` itself when it is not split.
/// Lets a list of dropped files hold every part and still name each archive once.
pub fn first_volume(path: &Path) -> PathBuf {
    if let Some((target, digits)) = set_name(path) {
        return part_path(&target, 1, digits);
    }
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let lower = name.to_ascii_lowercase();
    // name.part02.rar -> name.part01.rar
    let new_style = lower.strip_suffix(".rar").and_then(|stem| {
        let (base, digits) = stem.rsplit_once(".part")?;
        let numeric = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
        numeric.then(|| {
            let width = digits.len();
            let part = &name[base.len()..base.len() + 5];
            let ext = &name[name.len() - 4..];
            format!("{}{part}{:0width$}{ext}", &name[..base.len()], 1)
        })
    });
    // name.r00 -> name.rar
    let old_style = || {
        let (base, ext) = lower.rsplit_once('.')?;
        let digits = ext.strip_prefix('r')?;
        (digits.len() == 2 && digits.bytes().all(|b| b.is_ascii_digit()))
            .then(|| format!("{}.rar", &name[..base.len()]))
    };
    new_style
        .or_else(old_style)
        .map(|n| path.with_file_name(n))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| path.to_path_buf())
}

struct Part {
    file: File,
    start: u64,
    len: u64,
}

/// Reads an archive, whether it is one file or a set of parts.
pub struct ArchiveFile {
    parts: Vec<Part>,
    pos: u64,
    len: u64,
}

impl ArchiveFile {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut parts = Vec::new();
        let mut len = 0u64;
        for p in volume_paths(path) {
            let file = File::open(p)?;
            let size = file.metadata()?.len();
            parts.push(Part {
                file,
                start: len,
                len: size,
            });
            len += size;
        }
        Ok(Self { parts, pos: 0, len })
    }
}

impl Read for ArchiveFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let [only] = &mut self.parts[..] {
            return only.file.read(buf);
        }
        let pos = self.pos;
        let index = self.parts.partition_point(|p| p.start + p.len <= pos);
        let Some(part) = self.parts.get_mut(index) else {
            return Ok(0);
        };
        let offset = pos - part.start;
        part.file.seek(SeekFrom::Start(offset))?;
        let max = usize::try_from(part.len - offset).map_or(buf.len(), |left| left.min(buf.len()));
        let n = part.file.read(&mut buf[..max])?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for ArchiveFile {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        if let [only] = &mut self.parts[..] {
            return only.file.seek(to);
        }
        let pos = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
        };
        self.pos = pos.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}

/// Whether `path` is a part of the split archive `target`.
pub(crate) fn is_part_of(path: &Path, target: &Path) -> bool {
    let folder = |p: &Path| fs::canonicalize(p.parent().filter(|d| !d.as_os_str().is_empty())?).ok();
    set_name(path).is_some_and(|(whole, _)| {
        whole.file_name() == target.file_name()
            && std::path::absolute(target).ok().and_then(|t| folder(&t)) == folder(&whole)
    })
}

/// Whether any numbered part of `target` exists, including ones left over from an older set.
pub(crate) fn any_part_exists(target: &Path) -> Option<PathBuf> {
    let name = target.file_name()?.to_string_lossy().to_lowercase();
    let dir = target.parent().filter(|p| !p.as_os_str().is_empty());
    fs::read_dir(dir.unwrap_or(Path::new(".")))
        .ok()?
        .flatten()
        .find(|e| {
            let other = e.file_name().to_string_lossy().to_lowercase();
            split_name(&other).is_some_and(|(stem, ..)| stem == name)
        })
        .map(|e| e.path())
}
