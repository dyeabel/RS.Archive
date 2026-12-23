use flate2::Compression;
use flate2::GzBuilder;
use flate2::read::MultiGzDecoder;
use flate2::write::GzEncoder;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::Path;
use tar::{Archive, Builder, EntryType};

use crate::RustyRarError;
use crate::edit::{EditPlan, Mapped};
use crate::formats::{
    archive_size, build_listing, collect_input_items, format_unix_timestamp, make_entry,
    matches_selection,
};
use crate::model::{
    ArchiveEntry, ArchiveFormat, ArchiveListing, CompressionLevel, OperationSummary,
    PreviewContent, TestSummary,
};
use crate::output::{ExtractSession, PendingArchive, modified_of, unix_time};
use crate::preview::{build_preview, max_preview_bytes_for_entry};
use crate::progress::{CancelToken, ProgressTracker, TrackedReader, TrackedWriter};
use crate::security::normalize_archive_entry_path;
use crate::volumes::ArchiveFile;

pub fn list_tar(path: &Path, format: ArchiveFormat) -> Result<ArchiveListing, RustyRarError> {
    let entries = match format {
        ArchiveFormat::Tar => read_tar_entries(BufReader::new(ArchiveFile::open(path)?))?,
        ArchiveFormat::TarGz => read_tar_entries(MultiGzDecoder::new(BufReader::new(
            ArchiveFile::open(path)?,
        )))?,
        ArchiveFormat::TarZst => {
            let dec = zstd::stream::read::Decoder::new(BufReader::new(ArchiveFile::open(path)?))?;
            read_tar_entries(dec)?
        }
        ArchiveFormat::Gz => {
            let archive_size = archive_size(path)?;
            let inner_name = gzip_inner_name(path);
            let e = make_entry(
                &inner_name,
                false,
                archive_size,
                Some(archive_size),
                None,
                false,
                Some("GZip".to_owned()),
                None,
            )?;
            vec![e]
        }
        _ => return Err(RustyRarError::UnsupportedFormat(path.display().to_string())),
    };

    build_listing(path, format, entries)
}

fn read_tar_entries<R: Read>(reader: R) -> Result<Vec<ArchiveEntry>, RustyRarError> {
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

#[allow(clippy::too_many_arguments)]
pub fn create_tar_or_gz(
    inputs: &[std::path::PathBuf],
    output_path: &Path,
    overwrite: bool,
    part_size: Option<u64>,
    format: ArchiveFormat,
    level: CompressionLevel,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<OperationSummary, RustyRarError> {
    cancel.check()?;
    let mut warnings = Vec::new();
    let mut modified = None;
    let mut output;
    match format {
        ArchiveFormat::Gz => {
            if inputs.len() != 1 || !inputs[0].is_file() {
                return Err(RustyRarError::InvalidInput(
                    "single-stream .gz requires exactly one input file (use .tar.gz for folders or multiple files)"
                        .to_owned(),
                ));
            }
            let src = &inputs[0];
            let name = src.file_name().unwrap_or_default().to_string_lossy();
            tracker.set_totals(1, fs::metadata(src)?.len());
            tracker.set_current_file(&*name);
            modified = modified_of(src);
            output = PendingArchive::begin_split(output_path, overwrite, part_size)?;

            let mtime = modified
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .and_then(|d| u32::try_from(d.as_secs()).ok())
                .unwrap_or(0);
            let mut encoder = GzBuilder::new()
                .mtime(mtime)
                .write(output.writer(), Compression::new(level.gzip_level()));
            let mut reader = TrackedReader::new(BufReader::new(File::open(src)?), tracker, cancel);
            io::copy(&mut reader, &mut encoder)?;
            encoder.finish()?.flush()?;
            tracker.inc_files(1);
        }
        ArchiveFormat::Tar | ArchiveFormat::TarGz => {
            let input = collect_input_items(inputs, output_path)?;
            tracker.set_totals(input.file_count(), input.total_bytes);
            output = PendingArchive::begin_split(output_path, overwrite, part_size)?;
            if format == ArchiveFormat::TarGz {
                let encoder = GzEncoder::new(output.writer(), Compression::new(level.gzip_level()));
                let mut builder = Builder::new(encoder);
                write_tar_items(&mut builder, &input.items, tracker, cancel)?;
                builder.into_inner()?.finish()?.flush()?;
            } else {
                let mut builder = Builder::new(output.writer());
                write_tar_items(&mut builder, &input.items, tracker, cancel)?;
                builder.into_inner()?.flush()?;
            }
            warnings = input.warnings;
        }
        _ => {
            return Err(RustyRarError::UnsupportedFormat(
                output_path.display().to_string(),
            ));
        }
    }

    let output_path = output.commit(modified)?;
    tracker.finish();
    let snap = tracker.snapshot();
    Ok(OperationSummary {
        output_path,
        format,
        files_processed: snap.files_done,
        bytes_processed: snap.bytes_done,
        elapsed_ms: snap.elapsed_ms,
        average_speed_mb_s: snap.speed_mb_s,
        warnings,
    })
}

pub fn write_tar_items<W: Write>(
    builder: &mut Builder<W>,
    items: &[crate::formats::InputItem],
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<(), RustyRarError> {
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
) -> Result<W, RustyRarError> {
    let source = BufReader::new(ArchiveFile::open(archive_path)?);
    match format {
        ArchiveFormat::Tar => {
            let mut builder = Builder::new(&mut out);
            edit_tar_stream(source, &mut builder, plan, tracker, cancel)?;
            builder.finish()?;
        }
        ArchiveFormat::TarGz => {
            let level = Compression::new(plan.level.gzip_level());
            let mut builder = Builder::new(GzEncoder::new(&mut out, level));
            edit_tar_stream(
                MultiGzDecoder::new(source),
                &mut builder,
                plan,
                tracker,
                cancel,
            )?;
            builder.into_inner()?.finish()?;
        }
        _ => {
            let mut encoder = zstd::stream::write::Encoder::new(&mut out, plan.level.zstd_level())?;
            encoder.include_checksum(true)?;
            let mut builder = Builder::new(encoder);
            let source = zstd::stream::read::Decoder::with_buffer(source)?;
            edit_tar_stream(source, &mut builder, plan, tracker, cancel)?;
            builder.into_inner()?.finish()?;
        }
    }
    Ok(out)
}

fn edit_tar_stream<R: Read, W: Write>(
    source: R,
    builder: &mut Builder<W>,
    plan: &EditPlan,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<(), RustyRarError> {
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
                        return Err(RustyRarError::InvalidInput(format!(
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
            return Err(RustyRarError::Corrupted(format!("'{path}' is truncated")));
        }
    }
    // Reading to the end checks the checksum of the compressed stream.
    match io::copy(&mut archive.into_inner(), &mut io::sink()) {
        Err(e) if !is_trailing_garbage(&e) => return Err(RustyRarError::Corrupted(e.to_string())),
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
    overwrite: bool,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<OperationSummary, RustyRarError> {
    cancel.check()?;
    let session = ExtractSession::new(archive_path, dest_dir, overwrite)?;

    match format {
        ArchiveFormat::Gz => {
            let out_name = gzip_inner_name(archive_path);
            let mut out = session.create(session.claim(&out_name)?)?;
            tracker.set_totals(1, 0);
            tracker.set_current_file(&out_name);
            let mut decoder = MultiGzDecoder::new(BufReader::new(ArchiveFile::open(archive_path)?));
            match io::copy(
                &mut decoder,
                &mut TrackedWriter::new(&mut out, tracker, cancel),
            ) {
                Err(e) if is_trailing_garbage(&e) && tracker.snapshot().bytes_done > 0 => {
                    session.warn(TRAILING_GARBAGE);
                }
                other => {
                    other?;
                }
            }
            let stored = decoder.header().map_or(0, |h| h.mtime());
            let modified = match stored {
                0 => modified_of(archive_path),
                secs => unix_time(secs.into()),
            };
            out.commit(modified)?;
            tracker.inc_files(1);
            tracker.finish();
            let snap = tracker.snapshot();
            Ok(OperationSummary {
                output_path: dest_dir.to_path_buf(),
                format,
                files_processed: 1,
                bytes_processed: snap.bytes_done,
                elapsed_ms: snap.elapsed_ms,
                average_speed_mb_s: snap.speed_mb_s,
                warnings: session.into_warnings(),
            })
        }
        ArchiveFormat::Tar => extract_tar_stream(
            BufReader::new(ArchiveFile::open(archive_path)?),
            session,
            dest_dir,
            format,
            selected,
            tracker,
            cancel,
        ),
        ArchiveFormat::TarGz => extract_tar_stream(
            MultiGzDecoder::new(BufReader::new(ArchiveFile::open(archive_path)?)),
            session,
            dest_dir,
            format,
            selected,
            tracker,
            cancel,
        ),
        ArchiveFormat::TarZst => {
            let dec =
                zstd::stream::read::Decoder::new(BufReader::new(ArchiveFile::open(archive_path)?))?;
            extract_tar_stream(dec, session, dest_dir, format, selected, tracker, cancel)
        }
        _ => Err(RustyRarError::UnsupportedFormat(
            archive_path.display().to_string(),
        )),
    }
}

const TRAILING_GARBAGE: &str = "ignored extra data after the end of the gzip stream";

/// Padding after a gzip stream is harmless and common; the decoder takes it for another header.
/// Checksum and truncation errors read differently and stay errors.
fn is_trailing_garbage(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::InvalidInput && e.to_string().contains("invalid gzip header")
}

fn extract_tar_stream<R: Read>(
    reader: R,
    session: ExtractSession<'_>,
    dest_dir: &Path,
    format: ArchiveFormat,
    selected: &[String],
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<OperationSummary, RustyRarError> {
    let mut archive = Archive::new(reader);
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
            let mut from = File::open(source)?;
            let mut out = session.create(session.claim(&raw_path)?)?;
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

        let mut out = session.create(session.claim(&raw_path)?)?;
        let expected = entry.size();
        let written = io::copy(
            &mut entry,
            &mut TrackedWriter::new(&mut out, tracker, cancel),
        )?;
        if written != expected {
            return Err(RustyRarError::Corrupted(format!("'{norm}' is truncated")));
        }
        out.commit(modified)?;
        tracker.inc_files(1);
    }
    // The checksum of the compressed stream sits after the last entry.
    match io::copy(&mut archive.into_inner(), &mut io::sink()) {
        Err(e) if is_trailing_garbage(&e) => session.warn(TRAILING_GARBAGE),
        Err(e) => return Err(RustyRarError::Corrupted(e.to_string())),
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
) -> Result<TestSummary, RustyRarError> {
    cancel.check()?;
    match format {
        ArchiveFormat::Gz => {
            let mut dec = MultiGzDecoder::new(BufReader::new(ArchiveFile::open(archive_path)?));
            let mut sink = TrackedWriter::new(io::sink(), tracker, cancel);
            let bytes = io::copy(&mut dec, &mut sink)?;
            tracker.inc_files(1);
            tracker.finish();
            return Ok(TestSummary {
                archive_path: archive_path.to_path_buf(),
                format,
                files_tested: 1,
                bytes_verified: bytes,
                elapsed_ms: tracker.elapsed().as_millis() as u64,
                ok: true,
            });
        }
        ArchiveFormat::Tar => test_tar_stream(
            BufReader::new(ArchiveFile::open(archive_path)?),
            archive_path,
            format,
            tracker,
            cancel,
        ),
        ArchiveFormat::TarGz => test_tar_stream(
            MultiGzDecoder::new(BufReader::new(ArchiveFile::open(archive_path)?)),
            archive_path,
            format,
            tracker,
            cancel,
        ),
        ArchiveFormat::TarZst => {
            let dec =
                zstd::stream::read::Decoder::new(BufReader::new(ArchiveFile::open(archive_path)?))?;
            test_tar_stream(dec, archive_path, format, tracker, cancel)
        }
        _ => Err(RustyRarError::UnsupportedFormat(
            archive_path.display().to_string(),
        )),
    }
}

fn test_tar_stream<R: Read>(
    reader: R,
    archive_path: &Path,
    format: ArchiveFormat,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<TestSummary, RustyRarError> {
    let mut archive = Archive::new(reader);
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
                return Err(RustyRarError::Corrupted(format!(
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

pub fn preview_tar_or_gz(
    archive_path: &Path,
    format: ArchiveFormat,
    entry_path: &str,
) -> Result<PreviewContent, RustyRarError> {
    let max_bytes = max_preview_bytes_for_entry(entry_path);
    match format {
        ArchiveFormat::Gz => {
            let dec = MultiGzDecoder::new(BufReader::new(ArchiveFile::open(archive_path)?));
            let mut buf = Vec::new();
            dec.take((max_bytes + 1) as u64).read_to_end(&mut buf)?;
            let total = buf.len() as u64;
            Ok(build_preview(entry_path, &buf, total))
        }
        ArchiveFormat::Tar => read_tar_entry_preview(
            BufReader::new(ArchiveFile::open(archive_path)?),
            entry_path,
            max_bytes,
        ),
        ArchiveFormat::TarGz => read_tar_entry_preview(
            MultiGzDecoder::new(BufReader::new(ArchiveFile::open(archive_path)?)),
            entry_path,
            max_bytes,
        ),
        ArchiveFormat::TarZst => {
            let dec =
                zstd::stream::read::Decoder::new(BufReader::new(ArchiveFile::open(archive_path)?))?;
            read_tar_entry_preview(dec, entry_path, max_bytes)
        }
        _ => Err(RustyRarError::UnsupportedFormat(
            archive_path.display().to_string(),
        )),
    }
}

fn read_tar_entry_preview<R: Read>(
    reader: R,
    target_path: &str,
    max_bytes: usize,
) -> Result<PreviewContent, RustyRarError> {
    let target_norm = normalize_archive_entry_path(target_path)?;
    let mut archive = Archive::new(reader);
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
    Err(RustyRarError::EntryNotFound(target_path.to_owned()))
}

fn gzip_inner_name(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    if let Some(stripped) = name.strip_suffix(".gz") {
        stripped.to_owned()
    } else {
        format!("{name}.out")
    }
}
