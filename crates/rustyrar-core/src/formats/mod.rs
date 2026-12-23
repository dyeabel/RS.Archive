pub mod rar_fmt;
pub mod sevenz_fmt;
pub mod stream_fmt;
pub mod tar_fmt;
pub mod zip_fmt;

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use crate::model::{ArchiveEntry, ArchiveListing, ArchiveFormat};
use crate::security::normalize_archive_entry_path;
use crate::RustyRarError;
use crate::volumes::is_part_of;

/// Source item collected from disk for archiving.
#[derive(Debug, Clone)]
pub struct InputItem {
    pub disk_path: PathBuf,
    pub archive_path: String,
    pub is_dir: bool,
    pub size: u64,
    /// Unix mode (ZIP, TAR) or 7z attributes to store instead of those of the file on disk.
    pub attributes: Option<u32>,
}

/// Everything a new archive will contain.
pub struct InputSet {
    pub items: Vec<InputItem>,
    pub total_bytes: u64,
    pub warnings: Vec<String>,
}

impl InputSet {
    pub fn file_count(&self) -> u64 {
        self.items.iter().filter(|i| !i.is_dir).count() as u64
    }
}

/// Recursively scan input paths with `walkdir` into clean relative archive entries.
/// An existing archive at `output`, or its parts, are left out, so it never packs itself.
pub fn collect_input_items(inputs: &[PathBuf], output: &Path) -> Result<InputSet, RustyRarError> {
    let parts_of = output;
    let output = fs::canonicalize(output).ok();
    let mut warnings = Vec::new();
    if inputs.is_empty() {
        return Err(RustyRarError::InvalidInput(
            "at least one input file or folder is required".to_owned(),
        ));
    }

    let mut items = Vec::new();
    let mut seen = HashSet::new();
    let mut total_bytes = 0u64;

    for raw_input in inputs {
        if !raw_input.exists() {
            return Err(RustyRarError::InvalidInput(format!(
                "input path does not exist: {}",
                raw_input.display()
            )));
        }

        let base_parent = raw_input.parent().unwrap_or_else(|| Path::new(""));
        if raw_input.is_file() {
            let file_name = raw_input
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| RustyRarError::InvalidInput("invalid input filename".to_owned()))?;
            let archive_path = normalize_archive_entry_path(file_name)?;
            if seen.insert(archive_path.clone()) {
                let size = fs::metadata(raw_input)?.len();
                total_bytes = total_bytes.saturating_add(size);
                items.push(InputItem {
                    disk_path: raw_input.clone(),
                    archive_path,
                    is_dir: false,
                    size,
                    attributes: None,
                });
            } else {
                warnings.push(same_name(raw_input));
            }
            continue;
        }

        // Directory: walk recursively including the root folder name.
        for entry_res in WalkDir::new(raw_input).follow_links(false) {
            let entry = entry_res.map_err(|e| RustyRarError::Io(e.into()))?;
            let rel = entry
                .path()
                .strip_prefix(base_parent)
                .unwrap_or(entry.path());
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            let archive_path = normalize_archive_entry_path(&rel_str)?;
            if archive_path.is_empty() {
                continue;
            }
            if !seen.insert(archive_path.clone()) {
                if !entry.file_type().is_dir() {
                    warnings.push(same_name(entry.path()));
                }
                continue;
            }
            let is_dir = entry.file_type().is_dir();
            // Links are followed for files only; a linked folder could lead anywhere or loop.
            let size = if is_dir {
                0
            } else {
                match fs::metadata(entry.path()) {
                    Ok(m) if m.is_file() => m.len(),
                    _ => {
                        warnings.push(format!("skipped link or special file '{archive_path}'"));
                        continue;
                    }
                }
            };
            if !is_dir
                && (is_part_of(entry.path(), parts_of)
                    || output
                        .as_ref()
                        .is_some_and(|o| fs::canonicalize(entry.path()).is_ok_and(|p| p == *o)))
            {
                continue;
            }
            total_bytes = total_bytes.saturating_add(size);
            items.push(InputItem {
                disk_path: entry.path().to_path_buf(),
                archive_path,
                is_dir,
                size,
                attributes: None,
            });
        }
    }

    Ok(InputSet {
        items,
        total_bytes,
        warnings,
    })
}

fn same_name(path: &Path) -> String {
    format!(
        "skipped '{}': another added file has the same name",
        path.display()
    )
}

/// Build an `ArchiveEntry` cleanly from normalized metadata.
pub fn make_entry(
    raw_path: &str,
    is_dir: bool,
    size: u64,
    compressed_size: Option<u64>,
    modified: Option<String>,
    encrypted: bool,
    method: Option<String>,
    crc32: Option<u32>,
) -> Result<ArchiveEntry, RustyRarError> {
    let norm = normalize_archive_entry_path(raw_path)?;
    let (parent, name) = split_parent_name(&norm);
    let ratio = match (is_dir, size, compressed_size) {
        (false, s, Some(c)) if s > 0 => {
            let pct = (1.0 - (c as f64 / s as f64)) * 100.0;
            Some((pct * 10.0).round() / 10.0)
        }
        (false, 0, Some(0)) => Some(0.0),
        _ => None,
    };

    Ok(ArchiveEntry {
        path: norm,
        name,
        parent,
        is_dir,
        size,
        compressed_size,
        ratio,
        modified,
        encrypted,
        method,
        crc32,
    })
}

/// Size of the archive with all its parts.
pub fn archive_size(path: &Path) -> std::io::Result<u64> {
    crate::volumes::volume_paths(path)
        .iter()
        .try_fold(0, |sum, p| Ok(sum + fs::metadata(p)?.len()))
}

pub fn split_parent_name(path: &str) -> (String, String) {
    match path.rsplit_once('/') {
        Some((parent, name)) => (parent.to_owned(), name.to_owned()),
        None => (String::new(), path.to_owned()),
    }
}

pub fn build_listing(
    archive_path: &Path,
    format: ArchiveFormat,
    entries: Vec<ArchiveEntry>,
) -> Result<ArchiveListing, RustyRarError> {
    let archive_size = archive_size(archive_path)?;
    let mut total_uncompressed = 0u64;
    let mut total_compressed = 0u64;
    let mut folder_count = 0usize;
    let mut has_encrypted_entries = false;

    for e in &entries {
        if e.is_dir {
            folder_count += 1;
        } else {
            total_uncompressed = total_uncompressed.saturating_add(e.size);
            total_compressed = total_compressed.saturating_add(e.compressed_size.unwrap_or(0));
        }
        if e.encrypted {
            has_encrypted_entries = true;
        }
    }

    if total_compressed == 0 && !entries.is_empty() {
        total_compressed = archive_size;
    }

    let entry_count = entries.len().saturating_sub(folder_count);

    Ok(ArchiveListing {
        archive_path: archive_path.to_path_buf(),
        format,
        format_label: format.label().to_owned(),
        archive_size,
        total_uncompressed,
        total_compressed,
        entry_count,
        folder_count,
        has_encrypted_entries,
        entries,
    })
}

/// Check if an entry path matches any selected entry or folder prefix.
pub fn matches_selection(entry_path: &str, selected: &[String]) -> bool {
    if selected.is_empty() {
        return true;
    }
    selected.iter().any(|sel| {
        let sel_trim = sel.trim_end_matches('/');
        entry_path
            .strip_prefix(sel_trim)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

pub fn format_unix_timestamp(secs: u64) -> Option<String> {
    crate::output::unix_time(secs).map(crate::output::format_time)
}
