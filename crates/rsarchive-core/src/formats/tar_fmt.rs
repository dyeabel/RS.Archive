use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use tar::{Archive, Builder, EntryType};

use crate::ArchiveError;
use crate::edit::{EditPlan, Mapped};
use crate::formats::stream_fmt::{
    self, Encoder, EncoderSettings, TRAILING_GARBAGE, is_trailing_garbage,
};
use crate::formats::{build_listing, format_unix_timestamp, make_entry, matches_selection};
use crate::model::{
    ArchiveEntry, ArchiveFormat, ArchiveListing, OnExisting, OperationSummary, PreviewContent,
    TestSummary,
};
use crate::output::{ExtractSession, unix_time};
use crate::preview::{build_preview, max_preview_bytes_for_entry};
use crate::progress::{CancelToken, ProgressTracker, TrackedReader, TrackedWriter};
use crate::security::normalize_archive_entry_path;

pub fn list_tar(path: &Path, format: ArchiveFormat) -> Result<ArchiveListing, ArchiveError> {
    build_listing(path, format, read_tar_entries(stream_fmt::open(path, format)?)?)
}

fn read_tar_entries<R: Read>(reader: R) -> Result<Vec<ArchiveEntry>, ArchiveError> {
    let mut archive = Archive::new(reader);
    let mut out = Vec::new();

    for entry_res in archive.entries()? {
        let entry = entry_res?;
        let raw_path = entry.path()?.to_string_lossy().into_owned();
        if raw_path.is_empty() || raw_path == "." || raw_path == "./" {
            continue;
        }
        let header = entry.header();
        let kind = header.entry_type();
        let is_dir = kind.is_dir();
        let size = header.size().unwrap_or(0);
        let modified = header.mtime().ok().and_then(format_unix_timestamp);

        let norm = normalize_archive_entry_path(&raw_path)?;
        if norm.is_empty() {
            continue;
        }
        out.push(make_entry(
            &norm,
            is_dir,
            size,
            None,
            modified,
            false,
            Some("TAR".to_owned()),
            None,
        )?);
    }

    Ok(out)
}

pub fn write_tar_items<W: Write>(
    builder: &mut Builder<W>,
    items: &[crate::formats::InputItem],
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<(), ArchiveError> {
    for item in items {
        cancel.check()?;
        tracker.set_current_file(&item.archive_path);
        if item.is_dir {
            builder.append_dir(&item.archive_path, &item.disk_path)?;
        } else {
            let mut file = TrackedReader::new(File::open(&item.disk_path)?, tracker, cancel);
            let meta = fs::metadata(&item.disk_path)?;
            let mut header = tar::Header::new_gnu();
            header.set_metadata(&meta);
            header.set_size(meta.len());
            if let Some(mode) = item.attributes {
                header.set_mode(mode);
            }
            header.set_cksum();
            builder.append_data(&mut header, &item.archive_path, &mut file)?;
            tracker.inc_files(1);
        }
    }
    Ok(())
}

/// Write a changed copy of a TAR archive, compressed like the original.
pub(crate) fn edit_tar<W: Write>(
    archive_path: &Path,
    format: ArchiveFormat,
    mut out: W,
    plan: &EditPlan,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<W, ArchiveError> {
    let settings = EncoderSettings {
        dictionary: None,
        level: plan.level,
        threads: 0,
        size: u64::MAX,
        mtime: 0,
    };
    let mut builder = Builder::new(Encoder::new(&mut out, format, settings)?);
    let source = stream_fmt::open(archive_path, format)?;
    edit_tar_stream(source, &mut builder, plan, tracker, cancel)?;
    builder.into_inner()?.finish()?;
    Ok(out)
}

fn edit_tar_stream<R: Read, W: Write>(
    source: R,
    builder: &mut Builder<W>,
    plan: &EditPlan,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<(), ArchiveError> {
    let mut archive = Archive::new(source);
    let mut added = plan.added.clone();
    let mapped = |path: &str| match normalize_archive_entry_path(path) {
        Ok(norm) if !norm.is_empty() => plan.map(&norm),
        _ => Mapped::Same, // not listed either; leave it alone
    };
    for entry in archive.entries()? {
        cancel.check()?;
        let mut entry = entry?;
        let mut header = entry.header().clone();
        let kind = header.entry_type();
        if kind.is_pax_global_extensions() {
            builder.append(&header, &mut entry)?;
            continue;
        }
        let old_path = entry.path()?.to_string_lossy().into_owned();
        let path = match mapped(&old_path) {
            Mapped::Dropped => {
                if let Ok(norm) = normalize_archive_entry_path(&old_path) {
                    plan.take_over(&mut added, &norm, header.mode().ok());
                }
                continue;
            }
            Mapped::Renamed(new) => new,
            Mapped::Same => old_path.clone(),
        };
        tracker.set_current_file(&path);

        // Times, owners, and attributes that did not fit in the header. The builder writes
        // names again, and it stores sizes in the header.
        let mut extra = Vec::new();
        for record in entry.pax_extensions()?.into_iter().flatten() {
            let record = record?;
            let key = record.key_bytes();
            if !matches!(key, b"path" | b"linkpath" | b"size") && !key.starts_with(b"GNU.sparse") {
                push_pax_record(&mut extra, key, record.value_bytes());
            }
        }
        if !extra.is_empty() {
            let mut pax = tar::Header::new_ustar();
            pax.set_entry_type(EntryType::XHeader);
            pax.set_path("PaxHeader")?;
            pax.set_mode(0o644);
            pax.set_size(extra.len() as u64);
            pax.set_cksum();
            builder.append(&pax, extra.as_slice())?;
        }

        if kind.is_hard_link() || kind.is_symlink() {
            let link = entry.link_name()?.unwrap_or_default();
            let mut link = link.to_string_lossy().into_owned();
            if kind.is_hard_link() {
                match mapped(&link) {
                    Mapped::Renamed(new) => link = new,
                    Mapped::Same => {}
                    Mapped::Dropped => {
                        return Err(ArchiveError::InvalidInput(format!(
                            "'{path}' is a link to '{link}' and would lose its content; \
                             delete both or neither"
                        )));
                    }
                }
            }
            builder.append_link(&mut header, &path, &link)?;
            continue;
        }
        if kind.is_gnu_sparse() {
            // The entry reads as the complete file, so store it as an ordinary one.
            let mut plain = tar::Header::new_gnu();
            plain.set_mode(header.mode().unwrap_or(0o644));
            plain.set_uid(header.uid().unwrap_or(0));
            plain.set_gid(header.gid().unwrap_or(0));
            plain.set_mtime(header.mtime().unwrap_or(0));
            header = plain;
        }
        let size = entry.size();
        header.set_size(size);
        let mut data = CountingReader {
            inner: &mut entry,
            count: 0,
        };
        builder.append_data(&mut header, &path, &mut data)?;
        if data.count != size {
            return Err(ArchiveError::Corrupted(format!("'{path}' is truncated")));
        }
    }
    // Reading to the end checks the checksum of the compressed stream.
    match io::copy(&mut archive.into_inner(), &mut io::sink()) {
        Err(e) if !is_trailing_garbage(&e) => return Err(ArchiveError::Corrupted(e.to_string())),
        _ => {}
    }
    write_tar_items(builder, &added, tracker, cancel)
}

struct CountingReader<R> {
    inner: R,
    count: u64,
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.count += n as u64;
        Ok(n)
    }
}

/// `<length> <key>=<value>\n`, where the length includes its own digits.
fn push_pax_record(out: &mut Vec<u8>, key: &[u8], value: &[u8]) {
    let rest = key.len() + value.len() + 3;
    let mut len = rest + 1;
    while len != rest + len.to_string().len() {
        len = rest + len.to_string().len();
    }
    out.extend_from_slice(len.to_string().as_bytes());
    out.push(b' ');
    out.extend_from_slice(key);
    out.push(b'=');
    out.extend_from_slice(value);
    out.push(b'\n');
}

pub fn extract_tar(
    archive_path: &Path,
    dest_dir: &Path,
    format: ArchiveFormat,
    selected: &[String],
    existing: OnExisting,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<OperationSummary, ArchiveError> {
    cancel.check()?;
    let session = ExtractSession::new(archive_path, dest_dir, existing)?;
    let mut archive = Archive::new(stream_fmt::open_tracked(archive_path, format, tracker)?);
    for entry_res in archive.entries()? {
        cancel.check()?;
        let mut entry = entry_res?;
        let kind = entry.header().entry_type();
        if kind.is_pax_global_extensions() {
            continue;
        }
        let raw_path = entry.path()?.to_string_lossy().into_owned();
        let norm = normalize_archive_entry_path(&raw_path)?;
        if norm.is_empty() || !matches_selection(&norm, selected) {
            continue;
        }
        tracker.set_current_file(&norm);

        if kind.is_dir() {
            session.create_dir(&raw_path)?;
            continue;
        }
        let modified = entry.header().mtime().ok().and_then(unix_time);

        if kind.is_hard_link() {
            // A hard link repeats a file stored earlier in the same archive: copy that file.
            let link = entry.link_name()?.map(|l| l.to_string_lossy().into_owned());
            let source = link.as_deref().and_then(|l| session.extracted(l));
            let Some(source) = source else {
                session.warn(format!(
                    "skipped hard link '{norm}': its target was not extracted"
                ));
                continue;
            };
            let Some(target) = session.claim(&raw_path)? else {
                continue;
            };
            let mut from = File::open(source)?;
            let mut out = session.create(target)?;
            io::copy(
                &mut from,
                &mut TrackedWriter::new(&mut out, tracker, cancel),
            )?;
            out.commit(modified)?;
            tracker.inc_files(1);
            continue;
        }
        if !(kind.is_file() || kind.is_contiguous() || kind.is_gnu_sparse()) {
            // Links are never created: they are the classic way to write outside the target.
            let what = if kind == EntryType::Symlink {
                "symbolic link"
            } else {
                "special file"
            };
            session.warn(format!("skipped {what} '{norm}'"));
            continue;
        }

        let Some(target) = session.claim(&raw_path)? else {
            continue;
        };
        let mut out = session.create(target)?;
        let expected = entry.size();
        let written = io::copy(
            &mut entry,
            &mut TrackedWriter::new(&mut out, tracker, cancel),
        )?;
        if written != expected {
            return Err(ArchiveError::Corrupted(format!("'{norm}' is truncated")));
        }
        out.commit(modified)?;
        tracker.inc_files(1);
    }
    // The checksum of the compressed stream sits after the last entry.
    match io::copy(&mut archive.into_inner(), &mut io::sink()) {
        Err(e) if is_trailing_garbage(&e) => session.warn(TRAILING_GARBAGE),
        Err(e) => return Err(ArchiveError::Corrupted(e.to_string())),
        Ok(_) => {}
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

pub fn test_tar(
    archive_path: &Path,
    format: ArchiveFormat,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<TestSummary, ArchiveError> {
    cancel.check()?;
    let mut archive = Archive::new(stream_fmt::open_tracked(archive_path, format, tracker)?);
    let mut files = 0u64;
    let mut bytes = 0u64;
    for entry_res in archive.entries()? {
        cancel.check()?;
        let mut entry = entry_res?;
        let raw_path = entry.path()?.to_string_lossy().into_owned();
        if raw_path.is_empty() || raw_path == "." || raw_path == "./" {
            continue;
        }
        let _ = normalize_archive_entry_path(&raw_path)?;
        tracker.set_current_file(&raw_path);
        if !entry.header().entry_type().is_dir() {
            let mut sink = TrackedWriter::new(io::sink(), tracker, cancel);
            let expected = entry.size();
            let read = io::copy(&mut entry, &mut sink)?;
            if read != expected {
                return Err(ArchiveError::Corrupted(format!(
                    "'{raw_path}' is truncated"
                )));
            }
            bytes = bytes.saturating_add(read);
            files += 1;
            tracker.inc_files(1);
        }
    }
    io::copy(&mut archive.into_inner(), &mut io::sink())?;
    tracker.finish();
    Ok(TestSummary {
        archive_path: archive_path.to_path_buf(),
        format,
        files_tested: files,
        bytes_verified: bytes,
        elapsed_ms: tracker.elapsed().as_millis() as u64,
        ok: true,
    })
}

pub fn preview_tar(
    archive_path: &Path,
    format: ArchiveFormat,
    entry_path: &str,
) -> Result<PreviewContent, ArchiveError> {
    let max_bytes = max_preview_bytes_for_entry(entry_path);
    let target_norm = normalize_archive_entry_path(entry_path)?;
    let mut archive = Archive::new(stream_fmt::open(archive_path, format)?);
    for entry_res in archive.entries()? {
        let entry = entry_res?;
        let raw_path = entry.path()?.to_string_lossy().into_owned();
        if let Ok(norm) = normalize_archive_entry_path(&raw_path) {
            if norm == target_norm && !entry.header().entry_type().is_dir() {
                let total = entry.header().size().unwrap_or(0);
                let mut buf = Vec::new();
                entry.take((max_bytes + 1) as u64).read_to_end(&mut buf)?;
                return Ok(build_preview(&norm, &buf, total));
            }
        }
    }
    Err(ArchiveError::EntryNotFound(entry_path.to_owned()))
}
