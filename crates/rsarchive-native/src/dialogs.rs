//! Native file dialogs.

use rfd::FileDialog;
use std::path::{Path, PathBuf};

/// Several archives are extracted together.
pub fn open_archives_dialog() -> Vec<PathBuf> {
    FileDialog::new()
        .set_title("Open Archive — RS.Archive")
        .add_filter(
            "Archives",
            &["zip", "rar", "7z", "tar", "gz", "tgz", "zst", "tzst", "xz", "txz", "bz2", "tbz2", "iso", "cab", "msi", "wim", "001"],
        )
        .add_filter("All files", &["*"])
        .pick_files()
        .unwrap_or_default()
}

pub fn pick_files_dialog() -> Vec<PathBuf> {
    FileDialog::new()
        .set_title("Select Files to Compress")
        .pick_files()
        .unwrap_or_default()
}

pub fn pick_folder_dialog(title: &str) -> Option<PathBuf> {
    FileDialog::new().set_title(title).pick_folder()
}

pub fn save_archive_dialog(folder: Option<&Path>, default_name: &str, ext: &str) -> Option<PathBuf> {
    let dialog = match folder {
        Some(folder) => FileDialog::new().set_directory(folder),
        None => FileDialog::new(),
    };
    dialog
        .set_title("Save Archive — RS.Archive")
        .set_file_name(default_name)
        .add_filter("Archive", &[ext])
        .save_file()
}

pub fn save_copy_dialog(name: &str) -> Option<PathBuf> {
    FileDialog::new()
        .set_title("Save a Copy — RS.Archive")
        .set_file_name(name)
        .save_file()
}

pub fn pick_program_dialog() -> Option<PathBuf> {
    let dialog = FileDialog::new().set_title("Select a Program");
    #[cfg(windows)]
    let dialog = dialog.add_filter("Programs", &["exe", "com", "bat", "cmd"]);
    dialog.pick_file()
}
