//! Disk images and installers. They are only read, so each format brings a list of its files and
//! a way to read some of them; everything else is common.

mod cab;
mod iso;
mod lz;
mod msi;
mod udf;
mod wim;

use std::collections::HashMap;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::RustyRarError;
use crate::formats::{build_listing, make_entry, matches_selection};
use crate::model::{
    ArchiveFormat, ArchiveListing, OnExisting, OperationSummary, PreviewContent, TestSummary,
};
use crate::output::{ExtractSession, Target, format_time};
use crate::preview::{build_preview, max_preview_bytes_for_entry};
use crate::progress::{CancelToken, ProgressTracker, TrackedWriter};
use crate::security::normalize_archive_entry_path;
use crate::volumes::ArchiveFile;

/// Damaged or hostile data must not grow lists without end.
const MAX_ITEMS: usize = 4_000_000;
const MAX_DEPTH: usize = 128;

#[derive(Default, Clone)]
struct Item {
    path: String,
    is_dir: bool,
    /// A symbolic link; it is listed, but not extracted.
    is_link: bool,
    size: u64,
    /// Only where a file has a compressed size of its own.
    packed: Option<u64>,
    modified: Option<SystemTime>,
    method: Option<&'static str>,
}

type Visit<'a> = dyn FnMut(usize, &Item, &mut dyn Read) -> Result<(), RustyRarError> + 'a;

trait Image {
    fn items(&self) -> &[Item];

    /// Pass the content of the wanted items to `visit`, in the order that is cheapest to read.
    fn read(&mut self, wanted: &[usize], visit: &mut Visit) -> Result<(), RustyRarError>;
}

fn open(path: &Path, format: ArchiveFormat) -> Result<Box<dyn Image>, RustyRarError> {
    let source = || Ok::<_, RustyRarError>(BufReader::new(ArchiveFile::open(path)?));
    Ok(match format {
        ArchiveFormat::Iso => {
            // An image with both holds the same files twice, and only UDF has large ones.
            match udf::Udf::open(source()?) {
                Ok(Some(udf)) => Box::new(udf),
                udf => match (iso::Iso::open(source()?), udf) {
                    (Ok(iso), _) => Box::new(iso),
                    (Err(_), Err(e)) => return Err(e),
                    (Err(e), _) => return Err(e),
                },
            }
        }
        ArchiveFormat::Cab => Box::new(cab::CabImage::open(path)?),
        ArchiveFormat::Msi => Box::new(msi::Msi::open(path)?),
        ArchiveFormat::Wim => Box::new(wim::Wim::open(source()?)?),
        _ => return Err(RustyRarError::UnsupportedFormat(format.label().to_owned())),
    })
}

pub fn list(path: &Path, format: ArchiveFormat) -> Result<ArchiveListing, RustyRarError> {
    let image = open(path, format)?;
    let mut entries = Vec::with_capacity(image.items().len());
    for item in image.items() {
        if normalize_archive_entry_path(&item.path).is_ok_and(|norm| !norm.is_empty()) {
            entries.push(make_entry(
                &item.path,
                item.is_dir,
                item.size,
                item.packed,
                item.modified.map(format_time),
                false,
                item.method.map(str::to_owned),
                None,
            )?);
        }
    }
    build_listing(path, format, entries)
}

/// Copy one file, which must have all the bytes that the list says.
fn copy(item: &Item, from: &mut dyn Read, to: &mut dyn io::Write) -> Result<(), RustyRarError> {
    let copied = io::copy(from, to)?;
    if copied != item.size {
        return Err(RustyRarError::Corrupted(format!(
            "'{}' has {copied} bytes instead of {}",
            item.path, item.size
        )));
    }
    Ok(())
}

pub fn extract(
    path: &Path,
    dest_dir: &Path,
    format: ArchiveFormat,
    selected: &[String],
    existing: OnExisting,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<OperationSummary, RustyRarError> {
    cancel.check()?;
    let mut image = open(path, format)?;
    let session = ExtractSession::new(path, dest_dir, existing)?;
    // Keyed by destination: when a name is stored twice, only the last one is extracted.
    let mut files: HashMap<PathBuf, (usize, Target, u64)> = HashMap::new();
    for (index, item) in image.items().iter().enumerate() {
        let norm = normalize_archive_entry_path(&item.path)?;
        if norm.is_empty() || !matches_selection(&norm, selected) {
            continue;
        }
        if item.is_dir {
            session.create_dir(&item.path)?;
        } else if item.is_link {
            session.warn(format!("skipped symbolic link '{norm}'"));
        } else if let Some(target) = session.claim(&item.path)? {
            files.insert(target.path.clone(), (index, target, item.size));
        }
    }
    let total = files.values().fold(0, |sum: u64, f| sum.saturating_add(f.2));
    tracker.set_totals(files.len() as u64, total);
    let mut targets: HashMap<usize, Target> = files.into_values().map(|f| (f.0, f.1)).collect();
    let mut wanted: Vec<usize> = targets.keys().copied().collect();
    wanted.sort_unstable();

    image.read(&wanted, &mut |index, item, content| {
        cancel.check()?;
        let Some(target) = targets.remove(&index) else {
            return Ok(());
        };
        tracker.set_current_file(&item.path);
        let mut out = session.create(target)?;
        copy(item, content, &mut TrackedWriter::new(&mut out, tracker, cancel))?;
        out.commit(item.modified)?;
        tracker.inc_files(1);
        Ok(())
    })?;
    if !targets.is_empty() {
        return Err(missing(image.items(), targets.keys().next()));
    }

    tracker.finish();
    let snap = tracker.snapshot();
    Ok(OperationSummary {
        output_path: dest_dir.to_path_buf(),
        format,
        files_processed: snap.files_done,
        bytes_processed: snap.bytes_done,
        elapsed_ms: snap.elapsed_ms,
        average_speed_mb_s: snap.speed_mb_s,
        warnings: session.into_warnings(),
    })
}

fn missing(items: &[Item], index: Option<&usize>) -> RustyRarError {
    let name = index.map_or("", |&i| &items[i].path);
    RustyRarError::Corrupted(format!("the content of '{name}' is missing"))
}

pub fn test(
    path: &Path,
    format: ArchiveFormat,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<TestSummary, RustyRarError> {
    cancel.check()?;
    let mut image = open(path, format)?;
    let mut wanted = Vec::new();
    let mut bytes = 0u64;
    for (index, item) in image.items().iter().enumerate() {
        normalize_archive_entry_path(&item.path)?;
        if !item.is_dir && !item.is_link {
            wanted.push(index);
            bytes = bytes.saturating_add(item.size);
        }
    }
    tracker.set_totals(wanted.len() as u64, bytes);
    let mut tested = 0;
    image.read(&wanted, &mut |_, item, content| {
        cancel.check()?;
        tracker.set_current_file(&item.path);
        copy(item, content, &mut TrackedWriter::new(io::sink(), tracker, cancel))?;
        tracker.inc_files(1);
        tested += 1;
        Ok(())
    })?;
    if tested != wanted.len() {
        return Err(missing(image.items(), None));
    }
    tracker.finish();
    Ok(TestSummary {
        archive_path: path.to_path_buf(),
        format,
        files_tested: tested as u64,
        bytes_verified: tracker.snapshot().bytes_done,
        elapsed_ms: tracker.elapsed().as_millis() as u64,
        ok: true,
    })
}

pub fn preview(
    path: &Path,
    format: ArchiveFormat,
    entry_path: &str,
) -> Result<PreviewContent, RustyRarError> {
    let target = normalize_archive_entry_path(entry_path)?;
    let mut image = open(path, format)?;
    let found = image.items().iter().position(|item| {
        !item.is_dir
            && !item.is_link
            && normalize_archive_entry_path(&item.path).is_ok_and(|norm| norm == target)
    });
    let not_found = || RustyRarError::EntryNotFound(entry_path.to_owned());
    let index = found.ok_or_else(not_found)?;
    let mut preview = None;
    image.read(&[index], &mut |_, item, content| {
        let mut head = Vec::new();
        let limit = max_preview_bytes_for_entry(&target) as u64 + 1;
        content.take(limit).read_to_end(&mut head)?;
        preview = Some(build_preview(&target, &head, item.size));
        Ok(())
    })?;
    preview.ok_or_else(not_found)
}

/// Where the content of a file lies. `None` stands for zeros that are not stored.
type Extents = Vec<(Option<u64>, u64)>;

/// Read pieces of an image one after another.
struct ExtentReader<'a, R> {
    source: &'a mut R,
    extents: std::slice::Iter<'a, (Option<u64>, u64)>,
    current: (Option<u64>, u64),
}

impl<'a, R: Read + Seek> ExtentReader<'a, R> {
    fn new(source: &'a mut R, extents: &'a Extents) -> Self {
        Self { source, extents: extents.iter(), current: (None, 0) }
    }
}

impl<R: Read + Seek> Read for ExtentReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.current.1 == 0 {
            let Some(next) = self.extents.next() else {
                return Ok(0);
            };
            self.current = *next;
            if let Some(offset) = next.0 {
                self.source.seek(SeekFrom::Start(offset))?;
            }
        }
        let max = (buf.len() as u64).min(self.current.1) as usize;
        let read = match self.current.0 {
            Some(_) => self.source.read(&mut buf[..max])?,
            None => {
                buf[..max].fill(0);
                max
            }
        };
        if read == 0 && max > 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.current.1 -= read as u64;
        Ok(read)
    }
}

fn damaged(what: &str) -> RustyRarError {
    RustyRarError::Corrupted(what.to_owned())
}

// Reading fields out of a buffer; whatever lies outside of it is damage, not a panic.

fn bytes<'a>(data: &'a [u8], at: usize, len: usize) -> Result<&'a [u8], RustyRarError> {
    at.checked_add(len)
        .and_then(|end| data.get(at..end))
        .ok_or_else(|| damaged("a structure is cut short"))
}

fn u16_at(data: &[u8], at: usize) -> Result<u16, RustyRarError> {
    Ok(u16::from_le_bytes(bytes(data, at, 2)?.try_into().unwrap()))
}

fn u32_at(data: &[u8], at: usize) -> Result<u32, RustyRarError> {
    Ok(u32::from_le_bytes(bytes(data, at, 4)?.try_into().unwrap()))
}

fn u64_at(data: &[u8], at: usize) -> Result<u64, RustyRarError> {
    Ok(u64::from_le_bytes(bytes(data, at, 8)?.try_into().unwrap()))
}

fn read_at<R: Read + Seek>(source: &mut R, at: u64, len: usize) -> Result<Vec<u8>, RustyRarError> {
    source.seek(SeekFrom::Start(at))?;
    let mut data = Vec::new();
    // Grows with what is really there, whatever the length claims.
    source.take(len as u64).read_to_end(&mut data)?;
    if data.len() != len {
        return Err(damaged("the image is cut short"));
    }
    Ok(data)
}

fn utf16(data: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    let units: Vec<u16> = data.chunks_exact(2).map(|c| unit([c[0], c[1]])).collect();
    String::from_utf16_lossy(&units)
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.to_owned() } else { format!("{dir}/{name}") }
}

/// A date and time with minutes east of Greenwich.
#[allow(clippy::too_many_arguments)]
fn time_with_zone(y: i32, mo: u8, d: u8, h: u8, mi: u8, s: u8, zone: i64) -> Option<SystemTime> {
    let date = chrono::NaiveDate::from_ymd_opt(y, mo.into(), d.into())?;
    let time = date.and_hms_opt(h.into(), mi.into(), s.into())?.and_utc();
    Some((time - chrono::Duration::minutes(zone)).into())
}
