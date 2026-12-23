use sevenz_rust2::encoder_options::{AesEncoderOptions, Lzma2Options};
use sevenz_rust2::{
    Archive, ArchiveEntry as SevenZEntry, ArchiveReader, ArchiveWriter, BlockDecoder,
    EncoderConfiguration, EncoderMethod, Error as SevenZError, Password,
};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, Write};
use std::path::Path;

use crate::RustyRarError;
use crate::edit::{EditPlan, Mapped};
use crate::formats::{
    InputItem, build_listing, collect_input_items, lzma_dictionary, lzma_threads, make_entry,
    matches_selection,
};
use crate::model::{
    ArchiveFormat, ArchiveListing, CompressionLevel, CreateOptions, OnExisting, OperationSummary, PreviewContent, TestSummary,
};
use crate::output::{ExtractSession, PendingArchive, format_time, windows_time};
use crate::preview::{build_preview, max_preview_bytes_for_entry};
use crate::progress::{CancelToken, ProgressTracker, TrackedReader, TrackedWriter};
use crate::security::normalize_archive_entry_path;
use crate::volumes::ArchiveFile;

pub fn list_7z(path: &Path, password: Option<&str>) -> Result<ArchiveListing, RustyRarError> {
    let pw = password.map(Password::from).unwrap_or_else(Password::empty);
    let reader = ArchiveReader::new(BufReader::new(ArchiveFile::open(path)?), pw)
        .map_err(|e| map_7z_error(e, password.is_some()))?;
    let mut entries = Vec::with_capacity(reader.archive().files.len());

    for (index, f) in reader.archive().files.iter().enumerate() {
        if f.name().is_empty() {
            continue;
        }
        if let Ok(norm) = normalize_archive_entry_path(f.name()) {
            if norm.is_empty() {
                continue;
            }
            let modified = sevenz_time(f).map(format_time);
            entries.push(make_entry(
                &norm,
                f.is_directory(),
                f.size,
                None,
                modified,
                !f.is_directory() && reader.archive().is_file_encrypted(index),
                Some("7z/LZMA2".to_owned()),
                if f.has_crc { Some(f.crc as u32) } else { None },
            )?);
        }
    }

    build_listing(path, ArchiveFormat::SevenZ, entries)
}

pub fn create_7z(
    opts: &CreateOptions,
    password: Option<&str>,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<OperationSummary, RustyRarError> {
    cancel.check()?;
    let input = collect_input_items(&opts.inputs, &opts.output_path)?;
    tracker.set_totals(input.file_count(), input.total_bytes);

    let mut output = PendingArchive::begin_split(&opts.output_path, opts.overwrite, opts.part_size)?;
    let mut writer = ArchiveWriter::new(output.writer()).map_err(|e| map_7z_error(e, false))?;
    let packing = Packing {
        level: opts.level,
        password,
        threads: opts.threads,
        dictionary: opts.dictionary,
    };
    if opts.solid && opts.level != CompressionLevel::Store {
        write_7z_solid(&mut writer, &input.items, packing, tracker, cancel)?;
    } else {
        write_7z_items(&mut writer, &input.items, packing, tracker, cancel)?;
    }
    writer.finish()?.flush()?;
    let output_path = output.commit(None)?;
    tracker.finish();
    let snap = tracker.snapshot();
    Ok(OperationSummary {
        output_path,
        format: ArchiveFormat::SevenZ,
        files_processed: snap.files_done,
        bytes_processed: snap.bytes_done,
        elapsed_ms: snap.elapsed_ms,
        average_speed_mb_s: snap.speed_mb_s,
        warnings: input.warnings,
    })
}

/// How new data is packed.
#[derive(Clone, Copy, Default)]
struct Packing<'a> {
    level: CompressionLevel,
    password: Option<&'a str>,
    threads: usize,
    dictionary: Option<u32>,
}

impl Packing<'_> {
    fn methods(&self, size: u64) -> Vec<EncoderConfiguration> {
        let level = self.level.sevenz_level();
        let compression = if self.level == CompressionLevel::Store {
            EncoderConfiguration::new(EncoderMethod::COPY)
        } else {
            // Independent chunks cost some ratio, so only data spanning several uses threads.
            let dictionary = lzma_dictionary(self.level, self.dictionary, size);
            let chunk = LZMA_CHUNK.max(u64::from(dictionary) * 2);
            let threads = lzma_threads(self.threads, dictionary, chunk);
            let mut options = if size > 2 * chunk && threads > 1 {
                Lzma2Options::from_level_mt(level, threads, chunk)
            } else {
                Lzma2Options::from_level(level)
            };
            options.set_dictionary_size(dictionary);
            options.into()
        };
        match self.password {
            Some(pw) => vec![
                AesEncoderOptions::new(Password::from(pw)).into(),
                compression,
            ],
            None => vec![compression],
        }
    }
}

fn new_entry(item: &InputItem) -> SevenZEntry {
    let mut entry = SevenZEntry::from_path(&item.disk_path, item.archive_path.clone());
    if let Some(attributes) = item.attributes {
        entry.has_windows_attributes = true;
        entry.windows_attributes = attributes;
    }
    entry
}

/// A file of a solid block. It is open only while it is its turn.
struct Queued<'a> {
    item: &'a InputItem,
    file: Option<TrackedReader<'a, File>>,
    tracker: &'a ProgressTracker,
    cancel: &'a CancelToken,
}

impl Read for Queued<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.file.is_none() {
            self.tracker.set_current_file(&self.item.archive_path);
            let file = File::open(&self.item.disk_path)?;
            self.file = Some(TrackedReader::new(file, self.tracker, self.cancel));
        }
        let read = self.file.as_mut().unwrap().read(buf)?;
        if read == 0 {
            self.file = None;
            self.tracker.inc_files(1);
        }
        Ok(read)
    }
}

/// Pack files of the same type next to each other in common blocks.
fn write_7z_solid<W: Write + Seek>(
    writer: &mut ArchiveWriter<W>,
    items: &[InputItem],
    packing: Packing,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<(), RustyRarError> {
    let (mut files, rest): (Vec<&InputItem>, Vec<&InputItem>) =
        items.iter().partition(|i| !i.is_dir && i.size > 0);
    let rest: Vec<InputItem> = rest.into_iter().cloned().collect();
    write_7z_items(writer, &rest, packing, tracker, cancel)?;
    files.sort_by_cached_key(|i| {
        let name = i.archive_path.rsplit('/').next().unwrap_or_default().to_lowercase();
        let ext = name.rsplit_once('.').map_or("", |(_, ext)| ext).to_owned();
        (ext, name)
    });
    // One huge block would have to be unpacked whole for its last file.
    let total = files.iter().map(|f| f.size).sum();
    let dictionary = u64::from(lzma_dictionary(packing.level, packing.dictionary, total));
    let limit = (dictionary * 64).clamp(256 * 1024 * 1024, 4 * 1024 * 1024 * 1024);
    let mut files = &files[..];
    while !files.is_empty() {
        cancel.check()?;
        let mut size = 0;
        let count = files
            .iter()
            .take_while(|f| {
                size += f.size;
                size <= limit
            })
            .count()
            .max(1);
        let (block, later) = files.split_at(count);
        files = later;
        writer.set_content_methods(packing.methods(block.iter().map(|f| f.size).sum()));
        let entries = block.iter().map(|item| new_entry(item)).collect();
        let readers = block
            .iter()
            .map(|&item| {
                let file = None;
                Queued { item, file, tracker, cancel }.into()
            })
            .collect();
        writer
            .push_archive_entries(entries, readers)
            .map_err(|e| map_7z_error(e, false))?;
    }
    Ok(())
}

fn write_7z_items<W: Write + Seek>(
    writer: &mut ArchiveWriter<W>,
    items: &[InputItem],
    packing: Packing,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<(), RustyRarError> {
    for item in items {
        cancel.check()?;
        tracker.set_current_file(&item.archive_path);
        let entry = new_entry(item);
        // An empty file must be stored without a stream, otherwise other tools reject the archive.
        let source = if item.is_dir || item.size == 0 {
            None
        } else {
            writer.set_content_methods(packing.methods(item.size));
            Some(TrackedReader::new(
                File::open(&item.disk_path)?,
                tracker,
                cancel,
            ))
        };
        writer
            .push_archive_entry(entry, source)
            .map_err(|e| map_7z_error(e, false))?;
        if !item.is_dir {
            tracker.inc_files(1);
        }
    }
    Ok(())
}

/// Write a changed copy of a 7z archive. Compressed blocks are copied as they are; only a block
/// that loses some of its files has to be packed again.
pub(crate) fn edit_7z<W: Write + Seek>(
    archive_path: &Path,
    out: W,
    plan: &EditPlan,
    password: Option<&str>,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<W, RustyRarError> {
    let mut source = BufReader::new(ArchiveFile::open(archive_path)?);
    // Without the password, an encrypted header cannot be read.
    let header_encrypted = matches!(
        Archive::read(&mut source, &Password::empty()),
        Err(SevenZError::PasswordRequired | SevenZError::MaybeBadPassword(_))
    );
    source.rewind()?;
    let pw = password.map(Password::from).unwrap_or_else(Password::empty);
    let archive =
        Archive::read(&mut source, &pw).map_err(|e| map_7z_error(e, password.is_some()))?;
    let any_encrypted = (0..archive.files.len()).any(|i| archive.is_file_encrypted(i));
    let new_password = match password {
        None if any_encrypted && !plan.added.is_empty() => {
            return Err(RustyRarError::PasswordRequired);
        }
        pw => pw.filter(|_| any_encrypted || header_encrypted),
    };
    if new_password.is_some() && !header_encrypted && !plan.added.is_empty() {
        check_password(&archive, &mut source, &pw)?;
    }

    let mut writer = ArchiveWriter::new(out).map_err(|e| map_7z_error(e, false))?;
    writer.set_encrypt_header(header_encrypted);
    let mapped = |entry: &SevenZEntry| match normalize_archive_entry_path(entry.name()) {
        Ok(norm) => plan.map(&norm),
        Err(_) => Mapped::Same, // not listed either; leave it alone
    };
    let new_name = |entry: &SevenZEntry| match mapped(entry) {
        Mapped::Renamed(new) => new,
        _ => entry.name().to_owned(),
    };

    for block in 0..archive.blocks.len() {
        cancel.check()?;
        let files: Vec<&SevenZEntry> = archive
            .files
            .iter()
            .zip(&archive.stream_map.file_block_index)
            .filter(|(f, b)| f.has_stream && **b == Some(block))
            .map(|(f, _)| f)
            .collect();
        let dropped = |f: &SevenZEntry| matches!(mapped(f), Mapped::Dropped);
        if let Some(first) = files.first() {
            tracker.set_current_file(first.name());
        }
        if files.iter().all(|f| dropped(f)) {
            continue;
        }
        if !files.iter().any(|f| dropped(f)) {
            writer
                .push_raw_block(&archive, block, &mut source, new_name)
                .map_err(|e| map_7z_error(e, password.is_some()))?;
            continue;
        }
        let encrypted = archive.blocks[block]
            .coders
            .iter()
            .any(|c| c.encoder_method_id() == EncoderMethod::ID_AES256_SHA256);
        if encrypted && password.is_none() {
            return Err(RustyRarError::PasswordRequired);
        }
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()) as u32;
        BlockDecoder::new(threads, block, &archive, &pw, &mut source)
            .for_each_entries(&mut |entry, r| {
                if cancel.is_cancelled() {
                    return Err(sevenz_other("operation cancelled"));
                }
                if !entry.has_stream {
                    return Ok(true); // written below
                }
                if dropped(entry) {
                    io::copy(r, &mut io::sink())?;
                    return Ok(true);
                }
                let packing = Packing {
                    password: password.filter(|_| encrypted),
                    ..Default::default()
                };
                writer.set_content_methods(packing.methods(entry.size));
                let mut entry = entry.clone();
                entry.name = new_name(&entry);
                writer.push_archive_entry(entry, Some(r))?;
                Ok(true)
            })
            .map_err(|e| map_7z_error(e, password.is_some()))?;
    }
    for entry in archive.files.iter().filter(|f| !f.has_stream) {
        if !matches!(mapped(entry), Mapped::Dropped) {
            let mut entry = entry.clone();
            entry.name = new_name(&entry);
            writer
                .push_archive_entry(entry, None::<&[u8]>)
                .map_err(|e| map_7z_error(e, false))?;
        }
    }
    let mut added = plan.added.clone();
    for entry in archive.files.iter().filter(|e| e.has_windows_attributes) {
        if let Ok(norm) = normalize_archive_entry_path(entry.name()) {
            plan.take_over(&mut added, &norm, Some(entry.windows_attributes));
        }
    }
    let packing = Packing {
        level: plan.level,
        password: new_password,
        ..Default::default()
    };
    write_7z_items(&mut writer, &added, packing, tracker, cancel)?;
    // Copied blocks say nothing about the header, so name its password explicitly.
    writer.set_content_methods(packing.methods(0));
    Ok(writer.finish()?)
}

/// Decrypt the smallest encrypted block; new files must get the password that the others have.
fn check_password<R: Read + Seek>(
    archive: &Archive,
    source: &mut R,
    password: &Password,
) -> Result<(), RustyRarError> {
    let smallest = archive
        .files
        .iter()
        .enumerate()
        .filter(|(i, f)| f.has_stream && archive.is_file_encrypted(*i))
        .min_by_key(|(_, f)| f.size)
        .and_then(|(i, _)| archive.stream_map.file_block_index[i]);
    let Some(block) = smallest else {
        return Ok(());
    };
    BlockDecoder::new(1, block, archive, password, source)
        .for_each_entries(&mut |_, r| {
            io::copy(r, &mut io::sink())?;
            Ok(true)
        })
        .map(drop)
        .map_err(|_| RustyRarError::InvalidPassword)
}

const LZMA_CHUNK: u64 = 32 * 1024 * 1024;

fn sevenz_other(message: impl Into<std::borrow::Cow<'static, str>>) -> SevenZError {
    SevenZError::Other(message.into())
}

fn sevenz_time(entry: &SevenZEntry) -> Option<std::time::SystemTime> {
    entry
        .has_last_modified_date
        .then(|| windows_time(entry.last_modified_date.into()))
        .flatten()
}

pub fn extract_7z(
    archive_path: &Path,
    dest_dir: &Path,
    password: Option<&str>,
    selected: &[String],
    existing: OnExisting,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<OperationSummary, RustyRarError> {
    cancel.check()?;
    let pw = password.map(Password::from).unwrap_or_else(Password::empty);
    let mut reader = ArchiveReader::new(BufReader::new(ArchiveFile::open(archive_path)?), pw)
        .map_err(|e| map_7z_error(e, password.is_some()))?;
    let session = ExtractSession::new(archive_path, dest_dir, existing)?;

    let wanted = |f: &&SevenZEntry| {
        !f.is_directory()
            && normalize_archive_entry_path(f.name()).is_ok_and(|n| matches_selection(&n, selected))
    };
    let (files, bytes) = reader
        .archive()
        .files
        .iter()
        .filter(wanted)
        .fold((0, 0u64), |(n, b), f| (n + 1, b.saturating_add(f.size)));
    tracker.set_totals(files, bytes);

    // The library only carries its own error type through the callback; keep ours aside.
    let mut failure: Option<RustyRarError> = None;
    let result = reader.for_each_entries(|entry, r| {
        let mut extract = || -> Result<(), RustyRarError> {
            cancel.check()?;
            let norm = normalize_archive_entry_path(entry.name())?;
            if norm.is_empty() || !matches_selection(&norm, selected) || entry.is_anti_item() {
                return Ok(()); // the library reads past data we leave alone
            }
            tracker.set_current_file(&norm);
            if entry.is_directory() {
                return session.create_dir(entry.name());
            }
            let Some(target) = session.claim(entry.name())? else {
                return Ok(());
            };
            let mut out = session.create(target)?;
            // Reading to the end is what verifies the checksum, so commit only after it.
            io::copy(r, &mut TrackedWriter::new(&mut out, tracker, cancel)).map_err(|e| match e
                .raw_os_error()
            {
                Some(_) => RustyRarError::Io(e),
                None if password.is_some() => RustyRarError::InvalidPassword,
                None => RustyRarError::Corrupted(e.to_string()),
            })?;
            out.commit(sevenz_time(entry))?;
            tracker.inc_files(1);
            Ok(())
        };
        extract().map(|()| true).map_err(|e| {
            failure = Some(e);
            sevenz_other("extraction stopped")
        })
    });
    if let Some(e) = failure {
        return Err(e);
    }
    result.map_err(|e| map_7z_error(e, password.is_some()))?;

    tracker.finish();
    let snap = tracker.snapshot();
    Ok(OperationSummary {
        output_path: dest_dir.to_path_buf(),
        format: ArchiveFormat::SevenZ,
        files_processed: snap.files_done,
        bytes_processed: snap.bytes_done,
        elapsed_ms: snap.elapsed_ms,
        average_speed_mb_s: snap.speed_mb_s,
        warnings: session.into_warnings(),
    })
}

pub fn test_7z(
    archive_path: &Path,
    password: Option<&str>,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<TestSummary, RustyRarError> {
    cancel.check()?;
    let pw = password.map(Password::from).unwrap_or_else(Password::empty);
    let mut reader = ArchiveReader::new(BufReader::new(ArchiveFile::open(archive_path)?), pw)
        .map_err(|e| map_7z_error(e, password.is_some()))?;
    let mut tested = 0u64;
    let mut bytes = 0u64;

    reader
        .for_each_entries(|entry, r| {
            if cancel.is_cancelled() {
                return Err(sevenz_other("operation cancelled"));
            }
            let _ = normalize_archive_entry_path(entry.name())
                .map_err(|e| sevenz_other(e.to_string()))?;
            tracker.set_current_file(entry.name());
            if !entry.is_directory() {
                let mut sink = TrackedWriter::new(io::sink(), tracker, cancel);
                bytes = bytes.saturating_add(io::copy(r, &mut sink)?);
                tested += 1;
                tracker.inc_files(1);
            }
            Ok(true)
        })
        .map_err(|e| {
            if cancel.is_cancelled() {
                RustyRarError::Cancelled
            } else {
                map_7z_error(e, password.is_some())
            }
        })?;

    tracker.finish();
    Ok(TestSummary {
        archive_path: archive_path.to_path_buf(),
        format: ArchiveFormat::SevenZ,
        files_tested: tested,
        bytes_verified: bytes,
        elapsed_ms: tracker.elapsed().as_millis() as u64,
        ok: true,
    })
}

pub fn preview_7z(
    archive_path: &Path,
    entry_path: &str,
    password: Option<&str>,
) -> Result<PreviewContent, RustyRarError> {
    let target_norm = normalize_archive_entry_path(entry_path)?;
    let max_bytes = max_preview_bytes_for_entry(&target_norm);
    let pw = password.map(Password::from).unwrap_or_else(Password::empty);
    let mut reader = ArchiveReader::new(BufReader::new(ArchiveFile::open(archive_path)?), pw)
        .map_err(|e| map_7z_error(e, password.is_some()))?;
    let mut found: Option<PreviewContent> = None;

    reader
        .for_each_entries(|entry, r| {
            if let Ok(norm) = normalize_archive_entry_path(entry.name()) {
                if norm == target_norm && !entry.is_directory() {
                    let mut buf = Vec::new();
                    r.take((max_bytes + 1) as u64).read_to_end(&mut buf)?;
                    found = Some(build_preview(&norm, &buf, entry.size));
                    return Ok(false);
                }
            }
            if !entry.is_directory() {
                io::copy(r, &mut io::sink())?;
            }
            Ok(true)
        })
        .map_err(|e| map_7z_error(e, password.is_some()))?;

    found.ok_or_else(|| RustyRarError::EntryNotFound(entry_path.to_owned()))
}

fn map_7z_error(err: SevenZError, has_password: bool) -> RustyRarError {
    match err {
        SevenZError::PasswordRequired => RustyRarError::PasswordRequired,
        SevenZError::MaybeBadPassword(_) if has_password => RustyRarError::InvalidPassword,
        SevenZError::MaybeBadPassword(_) => RustyRarError::PasswordRequired,
        SevenZError::ChecksumVerificationFailed | SevenZError::NextHeaderCrcMismatch => {
            RustyRarError::Corrupted("checksum mismatch".to_owned())
        }
        SevenZError::Io(e, context) if context.is_empty() => RustyRarError::SevenZ(e.to_string()),
        SevenZError::Io(e, context) => RustyRarError::SevenZ(format!("{context}: {e}")),
        SevenZError::Other(m) | SevenZError::Unsupported(m) => {
            RustyRarError::SevenZ(m.into_owned())
        }
        other => RustyRarError::SevenZ(other.to_string()),
    }
}
