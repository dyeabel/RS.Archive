use rayon::prelude::*;
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Cursor, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use zip::write::{FileOptions, SimpleFileOptions};
use zip::{AesMode, CompressionMethod, System, ZipArchive, ZipWriter};

use crate::RustyRarError;
use crate::edit::{EditPlan, Mapped};
use crate::formats::{
    InputItem, build_listing, collect_input_items, make_entry, matches_selection,
};
use crate::model::{
    ArchiveFormat, ArchiveListing, CompressionLevel, CreateOptions, OnExisting, OperationSummary, PreviewContent, TestSummary,
};
use crate::names::{NameEncoding, decode_names};
use crate::output::{ExtractSession, PendingArchive, Target, local_time, modified_of, zip_time};
use crate::preview::{build_preview, max_preview_bytes_for_entry};
use crate::progress::{CancelToken, ProgressTracker, TrackedWriter};
use crate::security::normalize_archive_entry_path;
use crate::volumes::ArchiveFile;

/// The names of all entries, by index. Only an old archive needs more than a look at them.
fn entry_names<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    encoding: NameEncoding,
) -> Result<Vec<String>, RustyRarError> {
    let raw: Vec<Vec<u8>> = archive.file_names_raw().map(<[u8]>::to_vec).collect();
    let mut names = Vec::with_capacity(raw.len());
    for (i, name) in raw.iter().enumerate() {
        const UTF8: u16 = 1 << 11;
        let utf8 = name.is_ascii() || archive.by_index_raw(i)?.flags().as_u16() & UTF8 != 0;
        names.push((&name[..], utf8));
    }
    Ok(decode_names(&names, encoding))
}

pub fn list_zip(
    path: &Path,
    password: Option<&str>,
    encoding: NameEncoding,
) -> Result<ArchiveListing, RustyRarError> {
    let file = BufReader::new(ArchiveFile::open(path)?);
    let mut archive = ZipArchive::new(file)?;
    let names = entry_names(&mut archive, encoding)?;
    let mut entries = Vec::with_capacity(archive.len());

    for i in 0..archive.len() {
        let mut need_decrypt = false;
        let mut meta = match archive.by_index(i) {
            Ok(entry) => Some((
                entry.is_dir(),
                entry.size(),
                Some(entry.compressed_size()),
                format_zip_time(entry.last_modified()),
                entry.encrypted(),
                Some(format!("{:?}", entry.compression())),
                Some(entry.crc32()),
            )),
            Err(zip::result::ZipError::UnsupportedArchive(_)) => {
                need_decrypt = true;
                None
            }
            Err(e) => return Err(e.into()),
        };

        if need_decrypt {
            if let Some(pw) = password {
                let entry = archive
                    .by_index_decrypt(i, pw.as_bytes())
                    .map_err(map_zip_decrypt_error)?;
                meta = Some((
                    entry.is_dir(),
                    entry.size(),
                    Some(entry.compressed_size()),
                    format_zip_time(entry.last_modified()),
                    true,
                    Some(format!("{:?}", entry.compression())),
                    Some(entry.crc32()),
                ));
            } else {
                // Everything but the content is readable without the password.
                let entry = archive.by_index_raw(i)?;
                meta = Some((
                    entry.is_dir(),
                    entry.size(),
                    Some(entry.compressed_size()),
                    format_zip_time(entry.last_modified()),
                    true,
                    Some(format!("{:?}", entry.compression())),
                    // Some encrypted entries leave it out.
                    Some(entry.crc32()).filter(|crc| *crc != 0),
                ));
            }
        }

        let Some((is_dir, size, compressed_size, modified, encrypted, method, crc32)) =
            meta
        else {
            continue;
        };

        if let Ok(norm) = normalize_archive_entry_path(&names[i]) {
            if norm.is_empty() {
                continue;
            }
            entries.push(make_entry(
                &norm,
                is_dir,
                size,
                compressed_size,
                modified,
                encrypted,
                method,
                crc32,
            )?);
        }
    }

    build_listing(path, ArchiveFormat::Zip, entries)
}

/// Files up to this size are compressed in parallel, each into memory first.
const PARALLEL_FILE_MAX: u64 = 16 * 1024 * 1024;
/// Input bytes compressed per parallel round; bounds memory use for any number of files.
const PARALLEL_ROUND_BYTES: u64 = 128 * 1024 * 1024;
const PARALLEL_ROUND_FILES: usize = 1024;

fn write_zip_file<W: Write + Seek>(
    writer: &mut ZipWriter<W>,
    item: &InputItem,
    options: FileOptions<'_, '_, ()>,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<(), RustyRarError> {
    cancel.check()?;
    tracker.set_current_file(&item.archive_path);
    let mut file = File::open(&item.disk_path)?;
    let meta = file.metadata()?;
    let mut options = options.large_file(meta.len() >= u32::MAX as u64);
    if let Some(t) = meta.modified().ok().and_then(zip_time) {
        options = options.last_modified_time(t);
    }
    if let Some(mode) = item.attributes {
        options = options.system(System::Unix).unix_permissions(mode);
    }
    writer.start_file(&item.archive_path, options)?;
    io::copy(
        &mut file,
        &mut TrackedWriter::new(&mut *writer, tracker, cancel),
    )?;
    tracker.inc_files(1);
    Ok(())
}

/// Create a `.zip` archive. Small files are compressed in parallel and then copied into the
/// archive in order; large and encrypted files are streamed.
pub fn create_zip(
    opts: &CreateOptions,
    password: Option<&str>,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<OperationSummary, RustyRarError> {
    cancel.check()?;
    let input = collect_input_items(&opts.inputs, &opts.output_path)?;
    tracker.set_totals(input.file_count(), input.total_bytes);

    let mut output = PendingArchive::begin_split(&opts.output_path, opts.overwrite, opts.part_size)?;
    let mut writer = ZipWriter::new(output.writer());
    write_zip_items(
        &mut writer,
        &input.items,
        opts.level,
        password,
        opts.threads,
        tracker,
        cancel,
    )?;
    writer.finish()?.flush()?;
    let output_path = output.commit(None)?;
    tracker.finish();
    let snap = tracker.snapshot();

    Ok(OperationSummary {
        output_path,
        format: ArchiveFormat::Zip,
        files_processed: snap.files_done,
        bytes_processed: snap.bytes_done,
        elapsed_ms: snap.elapsed_ms,
        average_speed_mb_s: snap.speed_mb_s,
        warnings: input.warnings,
    })
}

fn write_zip_items<W: Write + Seek>(
    writer: &mut ZipWriter<W>,
    items: &[InputItem],
    level: CompressionLevel,
    password: Option<&str>,
    threads: usize,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<(), RustyRarError> {
    let base_options = if level == CompressionLevel::Store {
        SimpleFileOptions::default().compression_method(CompressionMethod::Stored)
    } else {
        SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .compression_level(Some(level.zip_level()))
    };
    let file_options = match password {
        Some(pw) => base_options.with_aes_encryption(AesMode::Aes256, pw),
        None => base_options,
    };

    let pool = build_rayon_pool(threads)?;
    let parallel = |i: &InputItem| !i.is_dir && i.size <= PARALLEL_FILE_MAX && password.is_none();
    let mut rest = items;
    while let Some(item) = rest.first() {
        cancel.check()?;
        if item.is_dir {
            let mut options = SimpleFileOptions::default();
            if let Some(t) = modified_of(&item.disk_path).and_then(zip_time) {
                options = options.last_modified_time(t);
            }
            writer.add_directory(&item.archive_path, options)?;
            rest = &rest[1..];
            continue;
        }
        if !parallel(item) {
            write_zip_file(writer, item, file_options, tracker, cancel)?;
            rest = &rest[1..];
            continue;
        }

        let mut bytes = 0;
        let count = rest
            .iter()
            .take(PARALLEL_ROUND_FILES)
            .take_while(|i| {
                bytes += i.size;
                parallel(i) && bytes <= PARALLEL_ROUND_BYTES
            })
            .count();
        let (round, tail) = rest.split_at(count);
        rest = tail;
        let packed = pool.install(|| {
            round
                .par_iter()
                .map(|item| {
                    let mut single = ZipWriter::new(Cursor::new(Vec::new()));
                    write_zip_file(&mut single, item, file_options, tracker, cancel)?;
                    Ok(single.finish()?)
                })
                .collect::<Result<Vec<_>, RustyRarError>>()
        })?;
        for single in packed {
            let mut single = ZipArchive::new(single)?;
            writer.raw_copy_file(single.by_index_raw(0)?)?;
        }
    }

    Ok(())
}

/// Write a changed copy of a ZIP archive. Kept entries are copied as they are stored.
pub(crate) fn edit_zip<W: Write + Seek>(
    archive_path: &Path,
    out: W,
    plan: &EditPlan,
    password: Option<&str>,
    encoding: NameEncoding,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<W, RustyRarError> {
    let mut archive = ZipArchive::new(BufReader::new(ArchiveFile::open(archive_path)?))?;
    let mut writer = ZipWriter::new(out);
    writer.set_raw_comment(archive.comment().into())?;
    let names = entry_names(&mut archive, encoding)?;

    let mut encrypted: Option<(u64, usize)> = None;
    let mut kept = Vec::new();
    let mut added = plan.added.clone();
    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i)?;
        if entry.encrypted() && !entry.is_dir() {
            let candidate = (entry.compressed_size(), i);
            encrypted = Some(encrypted.map_or(candidate, |e| e.min(candidate)));
        }
        // A name in an old character set is stored again as UTF-8, so that nobody has to guess it.
        let same = (entry.name_raw() != names[i].as_bytes()).then(|| names[i].clone());
        match normalize_archive_entry_path(&names[i]) {
            // An entry with an unsafe name is not listed either; leave it alone.
            Err(_) => kept.push((i, None)),
            Ok(norm) => match plan.map(&norm) {
                Mapped::Dropped => {
                    // Entries made on Windows have no mode; the library would invent one.
                    let mode = entry.unix_mode().filter(|_| entry.system() == System::Unix);
                    plan.take_over(&mut added, &norm, mode);
                }
                Mapped::Same => kept.push((i, same)),
                Mapped::Renamed(new) if entry.is_dir() => kept.push((i, Some(new + "/"))),
                Mapped::Renamed(new) => kept.push((i, Some(new))),
            },
        }
    }
    let password = match (encrypted, plan.added.is_empty()) {
        // New files get the password of the archive, so it has to be the right one.
        (Some((_, index)), false) => {
            let password = password.ok_or(RustyRarError::PasswordRequired)?;
            let mut entry = open_zip_entry(&mut archive, index, Some(password))?;
            io::copy(&mut entry, &mut io::sink()).map_err(|_| RustyRarError::InvalidPassword)?;
            Some(password)
        }
        _ => None,
    };

    for (index, new_name) in kept {
        cancel.check()?;
        let entry = archive.by_index_raw(index)?;
        tracker.set_current_file(&names[index]);
        match new_name {
            Some(name) => writer.raw_copy_file_rename(entry, name)?,
            None => writer.raw_copy_file(entry)?,
        }
    }
    write_zip_items(
        &mut writer,
        &added,
        plan.level,
        password,
        0,
        tracker,
        cancel,
    )?;
    Ok(writer.finish()?)
}

/// Extract a `.zip` archive in parallel using Rayon worker-local `ZipArchive` handles,
/// enforcing Zip-Slip protection on every entry.
#[allow(clippy::too_many_arguments)]
pub fn extract_zip(
    archive_path: &Path,
    dest_dir: &Path,
    password: Option<&str>,
    selected: &[String],
    existing: OnExisting,
    encoding: NameEncoding,
    threads: usize,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<OperationSummary, RustyRarError> {
    cancel.check()?;
    let session = ExtractSession::new(archive_path, dest_dir, existing)?;

    let mut index_archive = ZipArchive::new(BufReader::new(ArchiveFile::open(archive_path)?))?;
    let names = entry_names(&mut index_archive, encoding)?;
    // Keyed by destination: when a name is stored twice, only the last entry is extracted.
    let mut files: HashMap<PathBuf, (usize, Target, u64)> = HashMap::new();

    for i in 0..index_archive.len() {
        cancel.check()?;
        let entry = index_archive.by_index_raw(i)?;
        let raw_name = &names[i];
        let norm = normalize_archive_entry_path(raw_name)?;
        if norm.is_empty() || !matches_selection(&norm, selected) {
            continue;
        }
        if entry.is_dir() {
            session.create_dir(raw_name)?;
        } else if entry.is_symlink() {
            session.warn(format!("skipped symbolic link '{norm}'"));
        } else if let Some(target) = session.claim(raw_name)? {
            files.insert(target.path.clone(), (i, target, entry.size()));
        }
    }

    let mut files: Vec<_> = files.into_values().collect();
    files.sort_unstable_by_key(|f| f.0);
    tracker.set_totals(
        files.len() as u64,
        files.iter().fold(0, |sum, f| sum.saturating_add(f.2)),
    );

    build_rayon_pool(threads)?.install(|| {
        files
            .par_chunks(16)
            .try_for_each(|chunk| -> Result<(), RustyRarError> {
                let mut archive = ZipArchive::new(BufReader::with_capacity(
                    256 * 1024,
                    ArchiveFile::open(archive_path)?,
                ))?;
                for (index, target, _) in chunk {
                    cancel.check()?;
                    let mut entry = open_zip_entry(&mut archive, *index, password)?;
                    tracker.set_current_file(&names[*index]);
                    let modified = entry.last_modified().and_then(zip_system_time);
                    let mut out = session.create(target.clone())?;
                    io::copy(
                        &mut entry,
                        &mut TrackedWriter::new(&mut out, tracker, cancel),
                    )?;
                    out.commit(modified)?;
                    tracker.inc_files(1);
                }
                Ok(())
            })
    })?;

    tracker.finish();
    let snap = tracker.snapshot();
    Ok(OperationSummary {
        output_path: dest_dir.to_path_buf(),
        format: ArchiveFormat::Zip,
        files_processed: snap.files_done,
        bytes_processed: snap.bytes_done,
        elapsed_ms: snap.elapsed_ms,
        average_speed_mb_s: snap.speed_mb_s,
        warnings: session.into_warnings(),
    })
}

fn open_zip_entry<'a, R: Read + Seek>(
    archive: &'a mut ZipArchive<R>,
    index: usize,
    password: Option<&str>,
) -> Result<zip::read::ZipFile<'a, R>, RustyRarError> {
    match password {
        Some(pw) => archive
            .by_index_decrypt(index, pw.as_bytes())
            .map_err(map_zip_decrypt_error),
        None => archive.by_index(index).map_err(|e| match e {
            zip::result::ZipError::UnsupportedArchive(m)
                if m.to_lowercase().contains("password") =>
            {
                RustyRarError::PasswordRequired
            }
            other => other.into(),
        }),
    }
}

fn zip_system_time(t: zip::DateTime) -> Option<SystemTime> {
    local_time(
        t.year() as i32,
        t.month() as u32,
        t.day() as u32,
        t.hour() as u32,
        t.minute() as u32,
        t.second() as u32,
    )
}

pub fn test_zip(
    archive_path: &Path,
    password: Option<&str>,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<TestSummary, RustyRarError> {
    cancel.check()?;
    let mut archive = ZipArchive::new(BufReader::new(ArchiveFile::open(archive_path)?))?;
    let names = entry_names(&mut archive, NameEncoding::Auto)?;
    let total_files = archive.len() as u64;
    tracker.set_totals(total_files, 0);
    let mut tested = 0u64;
    let mut bytes = 0u64;

    for i in 0..archive.len() {
        cancel.check()?;
        let mut entry = if let Some(pw) = password {
            archive
                .by_index_decrypt(i, pw.as_bytes())
                .map_err(map_zip_decrypt_error)?
        } else {
            match archive.by_index(i) {
                Ok(e) => e,
                Err(zip::result::ZipError::UnsupportedArchive(_)) => {
                    return Err(RustyRarError::PasswordRequired);
                }
                Err(e) => return Err(e.into()),
            }
        };
        let _ = normalize_archive_entry_path(&names[i])?;
        tracker.set_current_file(&names[i]);
        if !entry.is_dir() {
            let mut sink = TrackedWriter::new(io::sink(), tracker, cancel);
            bytes = bytes.saturating_add(io::copy(&mut entry, &mut sink)?);
            tested += 1;
            tracker.inc_files(1);
        }
    }

    tracker.finish();
    Ok(TestSummary {
        archive_path: archive_path.to_path_buf(),
        format: ArchiveFormat::Zip,
        files_tested: tested,
        bytes_verified: bytes,
        elapsed_ms: tracker.elapsed().as_millis() as u64,
        ok: true,
    })
}

pub fn preview_zip(
    archive_path: &Path,
    entry_path: &str,
    password: Option<&str>,
) -> Result<PreviewContent, RustyRarError> {
    let target_norm = normalize_archive_entry_path(entry_path)?;
    let max_bytes = max_preview_bytes_for_entry(&target_norm);
    let mut archive = ZipArchive::new(BufReader::new(ArchiveFile::open(archive_path)?))?;

    for (i, name) in entry_names(&mut archive, NameEncoding::Auto)?.iter().enumerate() {
        if !normalize_archive_entry_path(name).is_ok_and(|norm| norm == target_norm) {
            continue;
        }
        let entry = if let Some(pw) = password {
            archive
                .by_index_decrypt(i, pw.as_bytes())
                .map_err(map_zip_decrypt_error)?
        } else {
            match archive.by_index(i) {
                Ok(e) => e,
                Err(zip::result::ZipError::UnsupportedArchive(_)) => {
                    return Err(RustyRarError::PasswordRequired);
                }
                Err(e) => return Err(e.into()),
            }
        };

        if entry.is_dir() {
            return Err(RustyRarError::InvalidInput(
                "cannot preview a directory entry".to_owned(),
            ));
        }

        let total = entry.size();
        let mut buf = Vec::new();
        entry.take((max_bytes + 1) as u64).read_to_end(&mut buf)?;
        return Ok(build_preview(&target_norm, &buf, total));
    }

    Err(RustyRarError::EntryNotFound(entry_path.to_owned()))
}

fn map_zip_decrypt_error(err: zip::result::ZipError) -> RustyRarError {
    match err {
        zip::result::ZipError::InvalidPassword => RustyRarError::InvalidPassword,
        zip::result::ZipError::UnsupportedArchive(msg)
            if msg.to_ascii_lowercase().contains("password") =>
        {
            RustyRarError::PasswordRequired
        }
        other => other.into(),
    }
}

fn format_zip_time(dt: Option<zip::DateTime>) -> Option<String> {
    let dt = dt?;
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        dt.year(),
        dt.month(),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second()
    ))
}

pub fn build_rayon_pool(threads: usize) -> Result<rayon::ThreadPool, RustyRarError> {
    let mut builder = rayon::ThreadPoolBuilder::new();
    if threads > 0 {
        builder = builder.num_threads(threads);
    }
    builder
        .build()
        .map_err(|e| RustyRarError::Other(format!("failed to initialize worker pool: {e}")))
}
