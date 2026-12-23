//! Changes to an existing archive. A complete new copy is written next to it, checked, and only
//! then put in its place, so a failure or a cancel leaves the original as it was.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;

use chrono::NaiveDateTime;

use crate::RustyRarError;
use crate::detect::detect_format;
use crate::formats::{
    InputItem, collect_input_items, matches_selection, sevenz_fmt, tar_fmt, zip_fmt,
};
use crate::model::{ArchiveEntry, ArchiveFormat, CompressionLevel, OperationSummary};
use crate::ops::{guarded_job, list_archive_with};
use crate::names::NameEncoding;
use crate::output::{PendingArchive, copy_zone, format_time, modified_of};
use crate::progress::{CancelToken, ProgressTracker};
use crate::security::normalize_archive_entry_path;
use crate::volumes::volume_paths;

/// What adding does with files that are in the archive already.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AddMode {
    /// Fail with `AlreadyExists` when something would be replaced.
    #[default]
    Fail,
    Replace,
    /// Add new files, and replace those that have changed on the disk.
    Update,
    /// Only replace those that have changed.
    Freshen,
    /// Like `Update`; also remove what is no longer in the added folders on the disk.
    Sync,
}

#[derive(Debug, Clone)]
pub enum ArchiveEdit {
    /// Add files and folders into `folder` ("" is the top level).
    Add {
        inputs: Vec<PathBuf>,
        folder: String,
        level: CompressionLevel,
        mode: AddMode,
    },
    /// Remove these entries, folders with everything in them.
    Delete(Vec<String>),
    /// Rename or move one file or folder.
    Rename { from: String, to: String },
    /// Give an existing file the content of `input`. It keeps its name and Unix permissions.
    Replace {
        path: String,
        input: PathBuf,
        level: CompressionLevel,
    },
}

#[derive(Debug, Clone)]
pub struct EditOptions {
    pub archive_path: PathBuf,
    pub password: Option<String>,
    /// The character set of the names in an old ZIP archive.
    pub names: NameEncoding,
    pub edit: ArchiveEdit,
}

/// RAR can only be written by WinRAR; .gz and .zst hold one nameless stream.
pub fn supports_edit(format: ArchiveFormat) -> bool {
    matches!(format, ArchiveFormat::Zip | ArchiveFormat::SevenZ) || format.is_tar()
}

pub(crate) enum Mapped {
    Same,
    Renamed(String),
    Dropped,
}

/// What happens to each entry, and what is new.
#[derive(Default)]
pub(crate) struct EditPlan {
    dropped: HashSet<String>,
    renamed: HashMap<String, String>,
    pub added: Vec<InputItem>,
    pub level: CompressionLevel,
    /// The added file takes over the attributes of the one that it replaces.
    keep_attributes: bool,
}

impl EditPlan {
    /// Note the attributes of an entry that is left out, in the form its format uses.
    pub fn take_over(&self, added: &mut [InputItem], path: &str, attributes: Option<u32>) {
        if self.keep_attributes && self.dropped.contains(path) {
            for item in added {
                item.attributes = attributes;
            }
        }
    }

    pub fn map(&self, path: &str) -> Mapped {
        if self.dropped.contains(path) {
            Mapped::Dropped
        } else if let Some(new) = self.renamed.get(path) {
            Mapped::Renamed(new.clone())
        } else {
            Mapped::Same
        }
    }

    /// The listing the changed archive must have.
    fn expected(&self, entries: &[ArchiveEntry]) -> HashMap<String, Option<u64>> {
        let size = |is_dir: bool, size| (!is_dir).then_some(size);
        let kept = entries.iter().filter_map(|e| match self.map(&e.path) {
            Mapped::Dropped => None,
            Mapped::Same => Some((e.path.clone(), size(e.is_dir, e.size))),
            Mapped::Renamed(new) => Some((new, size(e.is_dir, e.size))),
        });
        let added = self
            .added
            .iter()
            .map(|i| (i.archive_path.clone(), size(i.is_dir, i.size)));
        kept.chain(added).collect()
    }
}

/// Names that differ only in letter case are one file on Windows.
fn fold(path: &str) -> String {
    path.to_lowercase()
}

/// Every path in the archive, with folders that exist only as part of a longer path.
/// `true` marks a folder.
fn occupied(entries: &[ArchiveEntry]) -> HashMap<String, bool> {
    let mut all = HashMap::new();
    for e in entries {
        let mut path = e.path.as_str();
        while let Some((parent, _)) = path.rsplit_once('/') {
            all.insert(fold(parent), true);
            path = parent;
        }
        all.entry(fold(&e.path))
            .and_modify(|dir| *dir |= e.is_dir)
            .or_insert(e.is_dir);
    }
    all
}

fn plan(
    opts: &EditOptions,
    entries: &[ArchiveEntry],
    warnings: &mut Vec<String>,
) -> Result<EditPlan, RustyRarError> {
    let mut plan = EditPlan::default();
    let occupied = occupied(entries);
    match &opts.edit {
        ArchiveEdit::Add {
            inputs,
            folder,
            level,
            mode,
        } => {
            plan.level = *level;
            let folder = normalize_archive_entry_path(folder)?;
            let input = collect_input_items(inputs, &opts.archive_path)?;
            warnings.extend(input.warnings);
            let mut replaced = HashSet::new();
            let stored: HashMap<String, &ArchiveEntry> = entries
                .iter()
                .filter(|e| !e.is_dir)
                .map(|e| (fold(&e.path), e))
                .collect();
            for mut item in input.items {
                if !folder.is_empty() {
                    item.archive_path = format!("{folder}/{}", item.archive_path);
                }
                // A file in place of a folder on the way there cannot be right either.
                let mut parent = item.archive_path.as_str();
                while let Some((up, _)) = parent.rsplit_once('/') {
                    if occupied.get(&fold(up)) == Some(&false) {
                        return Err(kind_conflict(up));
                    }
                    parent = up;
                }
                match occupied.get(&fold(&item.archive_path)) {
                    Some(true) if item.is_dir => continue,
                    Some(false) if !item.is_dir && *mode == AddMode::Fail => {
                        return Err(RustyRarError::AlreadyExists(item.archive_path));
                    }
                    Some(false) if !item.is_dir => {
                        let old = stored.get(&fold(&item.archive_path));
                        let both_ways = *mode == AddMode::Sync;
                        if *mode != AddMode::Replace
                            && old.is_some_and(|old| !has_changed(old, &item, both_ways))
                        {
                            continue;
                        }
                        replaced.insert(fold(&item.archive_path));
                    }
                    Some(_) => return Err(kind_conflict(&item.archive_path)),
                    None if *mode == AddMode::Freshen => continue,
                    None => {}
                }
                plan.added.push(item);
            }
            if plan.added.is_empty() && matches!(mode, AddMode::Fail | AddMode::Replace) {
                return Err(RustyRarError::InvalidInput("nothing to add".to_owned()));
            }
            let gone = |path: &str| *mode == AddMode::Sync && is_gone(path, &folder, inputs);
            plan.dropped = entries
                .iter()
                .filter(|e| replaced.contains(&fold(&e.path)) || gone(&e.path))
                .map(|e| e.path.clone())
                .collect();
        }
        ArchiveEdit::Replace { path, input, level } => {
            if !entries.iter().any(|e| e.path == *path && !e.is_dir) {
                return Err(RustyRarError::EntryNotFound(path.clone()));
            }
            let found = collect_input_items(std::slice::from_ref(input), &opts.archive_path)?;
            let [item] = found.items.as_slice() else {
                return Err(RustyRarError::InvalidInput("nothing to add".to_owned()));
            };
            if item.is_dir {
                return Err(kind_conflict(path));
            }
            plan.level = *level;
            plan.keep_attributes = true;
            plan.dropped.insert(path.clone());
            plan.added.push(InputItem {
                archive_path: path.clone(),
                ..item.clone()
            });
        }
        ArchiveEdit::Delete(selected) => {
            // An empty selection means "everything" when extracting; here it is a mistake.
            if let Some(missing) = selected
                .iter()
                .find(|s| !occupied.contains_key(&fold(s.trim_end_matches('/'))))
            {
                return Err(RustyRarError::EntryNotFound(missing.clone()));
            }
            if !selected.is_empty() {
                plan.dropped = entries
                    .iter()
                    .filter(|e| matches_selection(&e.path, selected))
                    .map(|e| e.path.clone())
                    .collect();
            }
            if plan.dropped.is_empty() {
                return Err(RustyRarError::InvalidInput("nothing to delete".to_owned()));
            }
            if entries.iter().all(|e| plan.dropped.contains(&e.path)) {
                return Err(RustyRarError::InvalidInput(
                    "this would leave the archive empty; delete the archive file instead"
                        .to_owned(),
                ));
            }
        }
        ArchiveEdit::Rename { from, to } => {
            let from = normalize_archive_entry_path(from)?;
            let to = normalize_archive_entry_path(to)?;
            if from.is_empty() || to.is_empty() || from == to {
                return Err(RustyRarError::InvalidInput("enter a new name".to_owned()));
            }
            let selected = [from.clone()];
            plan.renamed = entries
                .iter()
                .filter(|e| matches_selection(&e.path, &selected))
                .map(|e| (e.path.clone(), format!("{to}{}", &e.path[from.len()..])))
                .collect();
            if plan.renamed.is_empty() {
                return Err(RustyRarError::EntryNotFound(from));
            }
            let others: Vec<ArchiveEntry> = entries
                .iter()
                .filter(|e| !plan.renamed.contains_key(&e.path))
                .cloned()
                .collect();
            let others = self::occupied(&others);
            for new in plan.renamed.values().chain([&to]) {
                let mut path = new.as_str();
                // Neither the new name nor a folder above it may be taken by a file.
                let mut taken = others.contains_key(&fold(path));
                while let (false, Some((up, _))) = (taken, path.rsplit_once('/')) {
                    taken = others.get(&fold(up)) == Some(&false);
                    path = up;
                }
                if taken {
                    return Err(RustyRarError::AlreadyExists(path.to_owned()));
                }
            }
        }
    }
    Ok(plan)
}

/// Whether the file on the disk is another version than the one in the archive: newer, or
/// `both_ways` also older, or of another size.
fn has_changed(old: &ArchiveEntry, new: &InputItem, both_ways: bool) -> bool {
    // ZIP stores every other second, and FAT disks do the same.
    const TOLERANCE: i64 = 2;
    let parse = |time: &str| NaiveDateTime::parse_from_str(time, "%Y-%m-%d %H:%M:%S").ok();
    let old_time = old.modified.as_deref().and_then(parse);
    let new_time = modified_of(&new.disk_path).and_then(|t| parse(&format_time(t)));
    let (Some(old_time), Some(new_time)) = (old_time, new_time) else {
        return true;
    };
    let newer = (new_time - old_time).num_seconds();
    old.size != new.size || newer > TOLERANCE || (both_ways && newer < -TOLERANCE)
}

/// Whether an entry belongs to one of the added folders, but is no longer there on the disk.
fn is_gone(path: &str, folder: &str, inputs: &[PathBuf]) -> bool {
    let below = |path: &str, dir: &str| {
        let rest = path.get(..dir.len()).filter(|start| fold(start) == fold(dir))?;
        path[rest.len()..].strip_prefix('/').map(str::to_owned)
    };
    let path = match folder {
        "" => Some(path.to_owned()),
        folder => below(path, folder),
    };
    let Some(path) = path else {
        return false;
    };
    let copies: Vec<PathBuf> = inputs
        .iter()
        .filter(|input| input.is_dir())
        .filter_map(|input| {
            let name = input.file_name()?.to_str()?;
            below(&path, name).map(|rest| input.join(rest))
        })
        .collect();
    // An error other than "not found" says nothing about the file, so it stays.
    let missing = |copy: &PathBuf| {
        fs::symlink_metadata(copy).is_err_and(|e| e.kind() == ErrorKind::NotFound)
    };
    !copies.is_empty() && copies.iter().all(missing)
}

fn kind_conflict(path: &str) -> RustyRarError {
    RustyRarError::InvalidInput(format!(
        "'{path}' is a file on one side and a folder on the other"
    ))
}

/// Add, delete, or rename entries of a ZIP, 7z, or TAR archive.
pub fn edit_archive(
    opts: &EditOptions,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<OperationSummary, RustyRarError> {
    guarded_job(tracker, cancel, || {
        let path = &opts.archive_path;
        let format = detect_format(path)?;
        if !supports_edit(format) {
            return Err(RustyRarError::UnsupportedFormat(format!(
                "{} archives cannot be changed",
                format.label()
            )));
        }
        if volume_paths(path) != [path.as_path()] {
            return Err(RustyRarError::InvalidInput(
                "an archive split into parts cannot be changed".to_owned(),
            ));
        }
        let password = opts.password.as_deref().filter(|s| !s.is_empty());
        let before = list_archive_with(path, password, opts.names)?.entries;
        let mut warnings = Vec::new();
        let plan = plan(opts, &before, &mut warnings)?;
        let files = plan.added.iter().filter(|i| !i.is_dir).count();
        let bytes = plan.added.iter().map(|i| i.size).sum();
        tracker.set_totals(files as u64, bytes);
        if plan.added.is_empty() && plan.dropped.is_empty() && plan.renamed.is_empty() {
            // An update that found nothing new.
            tracker.finish();
            return Ok(OperationSummary {
                output_path: path.clone(),
                format,
                files_processed: 0,
                bytes_processed: 0,
                elapsed_ms: tracker.elapsed().as_millis() as u64,
                average_speed_mb_s: 0.0,
                warnings,
            });
        }

        let mut output = PendingArchive::begin(path, true)?;
        let out = output.writer();
        match format {
            ArchiveFormat::Zip => {
                zip_fmt::edit_zip(path, out, &plan, password, opts.names, tracker, cancel)?.flush()?;
            }
            ArchiveFormat::SevenZ => {
                sevenz_fmt::edit_7z(path, out, &plan, password, tracker, cancel)?.flush()?;
            }
            _ => tar_fmt::edit_tar(path, format, out, &plan, tracker, cancel)?.flush()?,
        }
        cancel.check()?;

        let after: HashMap<String, Option<u64>> = list_archive_with(output.path(), password, opts.names)?
            .entries
            .into_iter()
            .map(|e| (e.path, (!e.is_dir).then_some(e.size)))
            .collect();
        if after != plan.expected(&before) {
            return Err(RustyRarError::Other(
                "the changed archive did not pass the check; the original was kept".to_owned(),
            ));
        }
        copy_zone(path, output.path());
        output.commit(None)?;
        tracker.finish();
        let snap = tracker.snapshot();
        Ok(OperationSummary {
            output_path: path.clone(),
            format,
            files_processed: match &opts.edit {
                ArchiveEdit::Add { mode: AddMode::Sync, .. } => {
                    let new: HashSet<String> =
                        plan.added.iter().map(|i| fold(&i.archive_path)).collect();
                    let removed = |e: &&ArchiveEntry| {
                        !e.is_dir && plan.dropped.contains(&e.path) && !new.contains(&fold(&e.path))
                    };
                    files + before.iter().filter(removed).count()
                }
                ArchiveEdit::Add { .. } | ArchiveEdit::Replace { .. } => files,
                ArchiveEdit::Delete(_) => plan.dropped.len(),
                ArchiveEdit::Rename { .. } => plan.renamed.len(),
            } as u64,
            bytes_processed: snap.bytes_done,
            elapsed_ms: snap.elapsed_ms,
            average_speed_mb_s: snap.speed_mb_s,
            warnings,
        })
    })
}
