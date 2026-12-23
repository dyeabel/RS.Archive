use std::fs;
use std::io::Write;
use std::path::Path;
use unrar::Archive;

use crate::RustyRarError;
use crate::formats::{build_listing, make_entry, matches_selection};
use crate::model::{ArchiveFormat, ArchiveListing, OnExisting, OperationSummary, PreviewContent, TestSummary};
use crate::output::{ExtractSession, dos_time, format_time};
use crate::preview::build_preview;
use crate::progress::{CancelToken, ProgressTracker};
use crate::security::normalize_archive_entry_path;

// UnRAR uses the registry and crypto API, but `unrar_sys` does not link their library itself.
#[cfg(windows)]
#[link(name = "advapi32")]
unsafe extern "system" {}

pub fn list_rar(path: &Path, password: Option<&str>) -> Result<ArchiveListing, RustyRarError> {
    let open = match password {
        Some(pw) => Archive::with_password(path, pw).open_for_listing(),
        None => Archive::new(path).open_for_listing(),
    }
    .map_err(map_rar_error)?;

    let mut entries = Vec::new();
    let mut cursor = open;
    while let Some(header) = cursor.read_header().map_err(map_rar_error)? {
        let entry = header.entry();
        let raw_name = entry.filename.to_string_lossy().into_owned();
        if let Ok(norm) = normalize_archive_entry_path(&raw_name) {
            if !norm.is_empty() {
                let modified = dos_time(entry.file_time).map(format_time);
                entries.push(make_entry(
                    &norm,
                    entry.is_directory(),
                    entry.unpacked_size,
                    None,
                    modified,
                    entry.is_encrypted(),
                    Some("RAR".to_owned()),
                    Some(entry.file_crc),
                )?);
            }
        }
        cursor = header.skip().map_err(map_rar_error)?;
    }

    build_listing(path, ArchiveFormat::Rar, entries)
}

pub fn extract_rar(
    archive_path: &Path,
    dest_dir: &Path,
    password: Option<&str>,
    selected: &[String],
    existing: OnExisting,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<OperationSummary, RustyRarError> {
    cancel.check()?;
    let session = ExtractSession::new(archive_path, dest_dir, existing)?;

    // Quick pass for totals when unencrypted headers are readable
    if let Ok(listing) = list_rar(archive_path, password) {
        tracker.set_totals(listing.entry_count as u64, listing.total_uncompressed);
    }

    let mut cursor = match password {
        Some(pw) => Archive::with_password(archive_path, pw).open_for_processing(),
        None => Archive::new(archive_path).open_for_processing(),
    }
    .map_err(map_rar_error)?;

    while let Some(header) = cursor.read_header().map_err(map_rar_error)? {
        cancel.check()?;
        let entry = header.entry();
        let raw_name = entry.filename.to_string_lossy().into_owned();
        let is_dir = entry.is_directory();
        let unpacked_size = entry.unpacked_size;
        let encrypted = entry.is_encrypted();
        let modified = dos_time(entry.file_time);
        let attributes = entry.file_attr;

        if encrypted && password.is_none() {
            return Err(RustyRarError::PasswordRequired);
        }

        let norm = normalize_archive_entry_path(&raw_name)?;
        if norm.is_empty() || !matches_selection(&norm, selected) {
            cursor = header.skip().map_err(map_rar_error)?;
            continue;
        }

        tracker.set_current_file(&norm);
        if is_dir {
            session.create_dir(&raw_name)?;
            cursor = header.skip().map_err(map_rar_error)?;
            continue;
        }
        if is_link(attributes) {
            session.warn(format!("skipped symbolic link '{norm}'"));
            cursor = header.skip().map_err(map_rar_error)?;
            continue;
        }

        let Some(target) = session.claim(&raw_name)? else {
            cursor = header.skip().map_err(map_rar_error)?;
            continue;
        };
        let known_size = (unpacked_size < UNKNOWN_SIZE).then_some(unpacked_size);
        tracker.reserve_output(known_size.unwrap_or(0))?;
        let mut out = session.create(target)?;
        let written;
        if known_size.is_some_and(|s| s <= IN_MEMORY_MAX) {
            let (data, next) = header.read().map_err(|e| map_data_error(e, encrypted))?;
            written = data.len() as u64;
            cursor = next;
            if known_size == Some(written) {
                out.write_all(&data)?;
                out.commit(modified)?;
            }
        } else {
            // Large files go straight to disk; UnRAR would otherwise need them whole in memory.
            (cursor, written) = out.commit_with(modified, |tmp| {
                let next = header
                    .extract_to(tmp)
                    .map_err(|e| map_data_error(e, encrypted))?;
                let meta = fs::symlink_metadata(tmp)?;
                if !meta.is_file() || known_size.is_some_and(|s| s != meta.len()) {
                    return Err(RustyRarError::Corrupted(format!("'{norm}' is incomplete")));
                }
                Ok((next, meta.len()))
            })?;
        }
        if known_size.is_some_and(|s| s != written) {
            session.warn(format!(
                "skipped '{norm}': it is a link, not a regular file"
            ));
            continue;
        }
        tracker.inc_bytes(written);
        tracker.inc_files(1);
    }

    tracker.finish();
    let snap = tracker.snapshot();
    Ok(OperationSummary {
        output_path: dest_dir.to_path_buf(),
        format: ArchiveFormat::Rar,
        files_processed: snap.files_done,
        bytes_processed: snap.bytes_done,
        elapsed_ms: snap.elapsed_ms,
        average_speed_mb_s: snap.speed_mb_s,
        warnings: session.into_warnings(),
    })
}

pub fn test_rar(
    archive_path: &Path,
    password: Option<&str>,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<TestSummary, RustyRarError> {
    cancel.check()?;
    let mut cursor = match password {
        Some(pw) => Archive::with_password(archive_path, pw).open_for_processing(),
        None => Archive::new(archive_path).open_for_processing(),
    }
    .map_err(map_rar_error)?;

    let mut tested = 0u64;
    let mut bytes = 0u64;

    while let Some(header) = cursor.read_header().map_err(map_rar_error)? {
        cancel.check()?;
        let entry = header.entry();
        let raw_name = entry.filename.to_string_lossy().into_owned();
        let is_dir = entry.is_directory();
        let encrypted = entry.is_encrypted();
        if encrypted && password.is_none() {
            return Err(RustyRarError::PasswordRequired);
        }
        let _ = normalize_archive_entry_path(&raw_name)?;
        tracker.set_current_file(&raw_name);
        if is_dir {
            cursor = header.skip().map_err(map_rar_error)?;
        } else {
            let size = entry_size(header.entry().unpacked_size);
            let next = header.test().map_err(|e| map_data_error(e, encrypted))?;
            bytes = bytes.saturating_add(size);
            tracker.inc_bytes(size);
            tested += 1;
            tracker.inc_files(1);
            cursor = next;
        }
    }

    tracker.finish();
    Ok(TestSummary {
        archive_path: archive_path.to_path_buf(),
        format: ArchiveFormat::Rar,
        files_tested: tested,
        bytes_verified: bytes,
        elapsed_ms: tracker.elapsed().as_millis() as u64,
        ok: true,
    })
}

pub fn preview_rar(
    archive_path: &Path,
    entry_path: &str,
    password: Option<&str>,
) -> Result<PreviewContent, RustyRarError> {
    let target_norm = normalize_archive_entry_path(entry_path)?;
    let mut cursor = match password {
        Some(pw) => Archive::with_password(archive_path, pw).open_for_processing(),
        None => Archive::new(archive_path).open_for_processing(),
    }
    .map_err(map_rar_error)?;

    while let Some(header) = cursor.read_header().map_err(map_rar_error)? {
        let entry = header.entry();
        let raw_name = entry.filename.to_string_lossy().into_owned();
        let is_dir = entry.is_directory();
        let total = entry.unpacked_size;
        if let Ok(norm) = normalize_archive_entry_path(&raw_name) {
            if norm == target_norm && !is_dir {
                let encrypted = entry.is_encrypted();
                if encrypted && password.is_none() {
                    return Err(RustyRarError::PasswordRequired);
                }
                if total > IN_MEMORY_MAX {
                    return Err(RustyRarError::InvalidInput(
                        "the file is too large to preview; extract it instead".to_owned(),
                    ));
                }
                let (data, _) = header.read().map_err(|e| map_data_error(e, encrypted))?;
                return Ok(build_preview(&norm, &data, total));
            }
        }
        cursor = header.skip().map_err(map_rar_error)?;
    }

    Err(RustyRarError::EntryNotFound(entry_path.to_owned()))
}

/// UnRAR reports sizes it does not know as a huge marker value.
const UNKNOWN_SIZE: u64 = 0x7fff_ffff_0000_0000;
const IN_MEMORY_MAX: u64 = 64 * 1024 * 1024;

fn entry_size(size: u64) -> u64 {
    if size < UNKNOWN_SIZE { size } else { 0 }
}

/// Unix symlink mode or Windows reparse point.
fn is_link(attributes: u32) -> bool {
    let unix_type = attributes & 0xF000;
    // In a Unix mode the 0x400 bit means "set group id", so check it for Windows attributes only.
    unix_type == 0xA000 || (matches!(unix_type, 0 | 0x2000) && attributes & 0x400 != 0)
}

/// Old RAR versions cannot tell a wrong password from damage; both end in a checksum error.
fn map_data_error(err: unrar::error::UnrarError, encrypted: bool) -> RustyRarError {
    match map_rar_error(err) {
        RustyRarError::Rar(m) if encrypted && m.contains("CRC") => RustyRarError::InvalidPassword,
        e => e,
    }
}

fn map_rar_error(err: unrar::error::UnrarError) -> RustyRarError {
    let msg = err.to_string();
    let lower = msg.to_ascii_lowercase();
    if lower.contains("missing password")
        || lower.contains("password required")
        || lower.contains("password for encrypted archive not specified")
    {
        RustyRarError::PasswordRequired
    } else if lower.contains("bad password") || lower.contains("wrong password") {
        RustyRarError::InvalidPassword
    } else {
        RustyRarError::Rar(msg)
    }
}
