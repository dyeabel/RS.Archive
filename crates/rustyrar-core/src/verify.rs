//! Checks a new archive against the files it was made from.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::RustyRarError;
use crate::formats::collect_input_items;
use crate::model::ArchiveFormat;
use crate::ops::{list_archive, test_archive};
use crate::progress::{CancelToken, ProgressTracker};

#[derive(PartialEq)]
struct SourceFile {
    archive_path: String,
    is_dir: bool,
    size: u64,
    modified: Option<SystemTime>,
}

struct Source {
    path: PathBuf,
    files: Vec<SourceFile>,
    /// Nothing in it was skipped, such as a link.
    complete: bool,
}

/// What the check says about one input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputState {
    /// Completely in the archive and unchanged since the scan.
    Packed,
    /// The same, but the archive itself lies in this folder, so it must not be removed.
    PackedAround,
    /// Changed since the scan, or something in it was skipped.
    Incomplete,
}

/// The state of the files to pack, taken before packing starts.
pub struct Sources {
    sources: Vec<Source>,
    output: PathBuf,
}

fn scan(path: &Path, output: &Path) -> Result<Source, RustyRarError> {
    let input = collect_input_items(&[path.to_path_buf()], output)?;
    let files = input
        .items
        .into_iter()
        .map(|i| SourceFile {
            modified: fs::metadata(&i.disk_path)
                .and_then(|m| m.modified())
                .ok()
                .filter(|_| !i.is_dir),
            archive_path: i.archive_path,
            is_dir: i.is_dir,
            size: i.size,
        })
        .collect();
    Ok(Source {
        path: path.to_path_buf(),
        files,
        complete: input.warnings.is_empty(),
    })
}

impl Sources {
    pub fn scan(inputs: &[PathBuf], output: &Path) -> Result<Self, RustyRarError> {
        Ok(Self {
            sources: inputs
                .iter()
                .map(|p| scan(p, output))
                .collect::<Result<_, _>>()?,
            output: output.to_path_buf(),
        })
    }

    /// Read the whole archive, check every checksum, and compare it with each input.
    pub fn verify(
        &self,
        archive: &Path,
        password: Option<&str>,
        tracker: &ProgressTracker,
        cancel: &CancelToken,
    ) -> Result<Vec<(PathBuf, InputState)>, RustyRarError> {
        let all = || self.sources.iter().flat_map(|s| &s.files);
        let count = all().filter(|f| !f.is_dir).count() as u64;
        tracker.restart(count, all().map(|f| f.size).sum());
        let failed = |e| match e {
            RustyRarError::Cancelled => RustyRarError::Cancelled,
            e => RustyRarError::Corrupted(format!("the new archive did not pass the check: {e}")),
        };
        let tested = test_archive(archive, password, tracker, cancel).map_err(failed)?;
        let listing = list_archive(archive, password).map_err(failed)?;

        let stored: HashMap<&str, (bool, u64)> = match listing.format {
            // These hold one stream without its real name and size.
            ArchiveFormat::Gz | ArchiveFormat::Zst => all()
                .filter(|_| count == 1)
                .map(|f| (f.archive_path.as_str(), (false, tested.bytes_verified)))
                .collect(),
            _ => listing
                .entries
                .iter()
                .map(|e| (e.path.as_str(), (e.is_dir, e.size)))
                .collect(),
        };
        let mut seen = HashSet::new();
        let twice: HashSet<&str> = all()
            .filter(|f| !seen.insert(f.archive_path.as_str()))
            .map(|f| f.archive_path.as_str())
            .collect();
        let output = fs::canonicalize(archive).or_else(|_| fs::canonicalize(&self.output))?;

        let state = |source: &Source| {
            let packed = |f: &SourceFile| {
                let expected = (f.is_dir, if f.is_dir { 0 } else { f.size });
                !twice.contains(f.archive_path.as_str())
                    && stored
                        .get(f.archive_path.as_str())
                        .is_some_and(|&(dir, size)| (dir, if dir { 0 } else { size }) == expected)
            };
            let complete = source.complete
                && source.files.iter().all(packed)
                && scan(&source.path, &self.output)
                    .is_ok_and(|now| now.complete && now.files == source.files);
            if !complete {
                InputState::Incomplete
            } else if fs::canonicalize(&source.path).is_ok_and(|p| !output.starts_with(p)) {
                InputState::Packed
            } else {
                InputState::PackedAround
            }
        };
        Ok(self
            .sources
            .iter()
            .map(|s| (s.path.clone(), state(s)))
            .collect())
    }
}
