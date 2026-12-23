use std::io::ErrorKind;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use crate::RustyRarError;
use crate::detect::{archive_folder_stem, detect_format};
use crate::formats::{archive_size, matches_selection};
use crate::formats::{rar_fmt, sevenz_fmt, tar_fmt, zip_fmt, zstd_fmt};
use crate::model::{
    ArchiveFormat, ArchiveListing, CreateOptions, ExtractOptions, ExtractTarget, OperationSummary,
    PreviewContent, TestSummary,
};
use crate::progress::{CancelToken, ProgressTracker};
use crate::security::sanitize_extract_path;

/// Decoders parse untrusted data, so a panic inside one is reported as a damaged archive instead
/// of taking the application down (or leaving its progress window waiting forever).
fn guarded<T>(run: impl FnOnce() -> Result<T, RustyRarError>) -> Result<T, RustyRarError> {
    catch_unwind(AssertUnwindSafe(run)).unwrap_or_else(|panic| {
        let reason = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or("internal decoder error");
        Err(RustyRarError::Corrupted(reason.to_owned()))
    })
}

/// Like `guarded`; also names the real reason when a cancel or the size limit broke the I/O.
pub(crate) fn guarded_job<T>(
    tracker: &ProgressTracker,
    cancel: &CancelToken,
    run: impl FnOnce() -> Result<T, RustyRarError>,
) -> Result<T, RustyRarError> {
    guarded(run).map_err(|e| {
        if cancel.is_cancelled() {
            RustyRarError::Cancelled
        } else if let Some(limit) = tracker.limit_hit() {
            RustyRarError::SizeLimit(limit)
        } else {
            match e {
                // Not the disk's fault: the decoder reports bad data this way.
                RustyRarError::Io(io)
                    if io.raw_os_error().is_none()
                        && matches!(
                            io.kind(),
                            ErrorKind::InvalidData
                                | ErrorKind::InvalidInput
                                | ErrorKind::UnexpectedEof
                        ) =>
                {
                    RustyRarError::Corrupted(io.to_string())
                }
                e => e,
            }
        }
    })
}

/// Real data rarely expands a thousandfold; archive bombs do.
fn default_output_limit(archive_path: &Path) -> u64 {
    const FLOOR: u64 = 4 * 1024 * 1024 * 1024;
    const MAX_RATIO: u64 = 1000;
    volume_set_size(archive_path)
        .saturating_mul(MAX_RATIO)
        .max(FLOOR)
}

/// Size of the archive including the other parts of a multi-volume RAR.
fn volume_set_size(path: &Path) -> u64 {
    let own = archive_size(path).unwrap_or(0);
    let name = |p: &Path| {
        p.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase()
    };
    let full = name(path);
    let Some(stem) = full.strip_suffix(".rar") else {
        return own;
    };
    let stem = stem.rfind(".part").map_or(stem, |i| &stem[..i]).to_owned() + ".";
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty());
    let Ok(siblings) = std::fs::read_dir(dir.unwrap_or(Path::new("."))) else {
        return own;
    };
    siblings
        .flatten()
        .filter(|e| name(&e.path()).starts_with(&stem))
        .filter_map(|e| e.metadata().ok())
        .fold(0u64, |sum, m| sum.saturating_add(m.len()))
        .max(own)
}

/// Report an existing file before anything is written, not halfway through the archive.
fn check_no_conflicts(opts: &ExtractOptions, dest: &Path) -> Result<(), RustyRarError> {
    let occupied = std::fs::read_dir(dest).is_ok_and(|mut d| d.next().is_some());
    if opts.overwrite || !occupied {
        return Ok(());
    }
    let pw = opts.password.as_deref().filter(|s| !s.is_empty());
    let Ok(listing) = list_archive(&opts.archive_path, pw) else {
        return Ok(()); // the extraction itself reports what is wrong
    };
    for e in listing.entries.iter().filter(|e| !e.is_dir) {
        if matches_selection(&e.path, &opts.selected_entries) {
            let target = sanitize_extract_path(dest, &e.path)?;
            if target.exists() {
                return Err(RustyRarError::AlreadyExists(target.display().to_string()));
            }
        }
    }
    Ok(())
}

/// Inspect an archive's contents without extracting it to disk.
pub fn list_archive(
    archive_path: &Path,
    password: Option<&str>,
) -> Result<ArchiveListing, RustyRarError> {
    guarded(|| {
        let format = detect_format(archive_path)?;
        match format {
            ArchiveFormat::Zip => zip_fmt::list_zip(archive_path, password),
            ArchiveFormat::SevenZ => sevenz_fmt::list_7z(archive_path, password),
            ArchiveFormat::Rar => rar_fmt::list_rar(archive_path, password),
            ArchiveFormat::Tar
            | ArchiveFormat::TarGz
            | ArchiveFormat::TarZst
            | ArchiveFormat::Gz => tar_fmt::list_tar(archive_path, format),
            ArchiveFormat::Zst => zstd_fmt::list_zst(archive_path),
        }
    })
}

/// Resolve the effective output directory for `ExtractTarget`.
pub fn resolve_extract_destination(archive_path: &Path, target: &ExtractTarget) -> PathBuf {
    let parent = archive_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    match target {
        ExtractTarget::Here => parent.to_path_buf(),
        ExtractTarget::ToFolder => parent.join(archive_folder_stem(archive_path)),
        ExtractTarget::Custom(path) => path.clone(),
    }
}

/// Extract an archive (full or selected entries) with Zip-Slip protection, progress tracking,
/// and cooperative cancellation.
pub fn extract_archive(
    opts: &ExtractOptions,
    threads: usize,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<OperationSummary, RustyRarError> {
    guarded_job(tracker, cancel, || {
        let format = detect_format(&opts.archive_path)?;
        let dest_dir = resolve_extract_destination(&opts.archive_path, &opts.target);
        let pw = opts.password.as_deref().filter(|s| !s.is_empty());
        cancel.check()?;
        check_no_conflicts(opts, &dest_dir)?;
        tracker.set_output_limit(
            opts.max_output_bytes
                .unwrap_or_else(|| default_output_limit(&opts.archive_path)),
        );

        match format {
            ArchiveFormat::Zip => zip_fmt::extract_zip(
                &opts.archive_path,
                &dest_dir,
                pw,
                &opts.selected_entries,
                opts.overwrite,
                threads,
                tracker,
                cancel,
            ),
            ArchiveFormat::SevenZ => sevenz_fmt::extract_7z(
                &opts.archive_path,
                &dest_dir,
                pw,
                &opts.selected_entries,
                opts.overwrite,
                tracker,
                cancel,
            ),
            ArchiveFormat::Rar => rar_fmt::extract_rar(
                &opts.archive_path,
                &dest_dir,
                pw,
                &opts.selected_entries,
                opts.overwrite,
                tracker,
                cancel,
            ),
            ArchiveFormat::Tar
            | ArchiveFormat::TarGz
            | ArchiveFormat::TarZst
            | ArchiveFormat::Gz => tar_fmt::extract_tar(
                &opts.archive_path,
                &dest_dir,
                format,
                &opts.selected_entries,
                opts.overwrite,
                tracker,
                cancel,
            ),
            ArchiveFormat::Zst => zstd_fmt::extract_zst(
                &opts.archive_path,
                &dest_dir,
                opts.overwrite,
                tracker,
                cancel,
            ),
        }
    })
}

/// Create an archive (`.zip`, `.7z`, `.tar`, `.tar.gz`, `.tar.zst`, `.gz`, `.zst`) with optional
/// compression levels, multi-threading, and AES-256 encryption (`.zip` / `.7z`).
pub fn create_archive(
    opts: &CreateOptions,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<OperationSummary, RustyRarError> {
    guarded_job(tracker, cancel, || {
        if !opts.format.supports_create() {
            return Err(RustyRarError::UnsupportedFormat(format!(
                "creating {} archives is not supported (RAR is extract-only)",
                opts.format.label()
            )));
        }
        let pw = opts.password.as_deref().filter(|s| !s.is_empty());
        if pw.is_some() && !opts.format.supports_encryption() {
            return Err(RustyRarError::InvalidInput(format!(
                "{} format does not support AES-256 encryption; choose ZIP or 7Z",
                opts.format.label()
            )));
        }

        match opts.format {
            ArchiveFormat::Zip => zip_fmt::create_zip(
                &opts.inputs,
                &opts.output_path,
                opts.overwrite,
                opts.part_size,
                opts.level,
                pw,
                opts.threads,
                tracker,
                cancel,
            ),
            ArchiveFormat::SevenZ => sevenz_fmt::create_7z(
                &opts.inputs,
                &opts.output_path,
                opts.overwrite,
                opts.part_size,
                opts.level,
                pw,
                opts.threads,
                tracker,
                cancel,
            ),
            ArchiveFormat::Tar | ArchiveFormat::TarGz | ArchiveFormat::Gz => {
                tar_fmt::create_tar_or_gz(
                    &opts.inputs,
                    &opts.output_path,
                    opts.overwrite,
                    opts.part_size,
                    opts.format,
                    opts.level,
                    tracker,
                    cancel,
                )
            }
            ArchiveFormat::Zst | ArchiveFormat::TarZst => zstd_fmt::create_zst(
                &opts.inputs,
                &opts.output_path,
                opts.overwrite,
                opts.part_size,
                opts.format,
                opts.level,
                opts.threads,
                tracker,
                cancel,
            ),
            ArchiveFormat::Rar => Err(RustyRarError::UnsupportedFormat(
                "creating RAR archives is not supported".to_owned(),
            )),
        }
    })
}

/// Verify archive readability, path safety, and decompression checksums without writing files.
pub fn test_archive(
    archive_path: &Path,
    password: Option<&str>,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<TestSummary, RustyRarError> {
    guarded_job(tracker, cancel, || {
        let format = detect_format(archive_path)?;
        let pw = password.filter(|s| !s.is_empty());
        match format {
            ArchiveFormat::Zip => zip_fmt::test_zip(archive_path, pw, tracker, cancel),
            ArchiveFormat::SevenZ => sevenz_fmt::test_7z(archive_path, pw, tracker, cancel),
            ArchiveFormat::Rar => rar_fmt::test_rar(archive_path, pw, tracker, cancel),
            ArchiveFormat::Tar
            | ArchiveFormat::TarGz
            | ArchiveFormat::TarZst
            | ArchiveFormat::Gz => tar_fmt::test_tar(archive_path, format, tracker, cancel),
            ArchiveFormat::Zst => zstd_fmt::test_zst(archive_path, tracker, cancel),
        }
    })
}

/// Read an archive entry into memory (bounded to preview caps) for in-app text/code/image preview.
pub fn preview_entry(
    archive_path: &Path,
    entry_path: &str,
    password: Option<&str>,
) -> Result<PreviewContent, RustyRarError> {
    guarded(|| {
        let format = detect_format(archive_path)?;
        let pw = password.filter(|s| !s.is_empty());
        match format {
            ArchiveFormat::Zip => zip_fmt::preview_zip(archive_path, entry_path, pw),
            ArchiveFormat::SevenZ => sevenz_fmt::preview_7z(archive_path, entry_path, pw),
            ArchiveFormat::Rar => rar_fmt::preview_rar(archive_path, entry_path, pw),
            ArchiveFormat::Tar
            | ArchiveFormat::TarGz
            | ArchiveFormat::TarZst
            | ArchiveFormat::Gz => tar_fmt::preview_tar_or_gz(archive_path, format, entry_path),
            ArchiveFormat::Zst => zstd_fmt::preview_zst(archive_path, entry_path),
        }
    })
}
