//! Native file dialogs.

use rfd::FileDialog;
use std::path::PathBuf;

/// Several archives are extracted together.
pub fn open_archives_dialog() -> Vec<PathBuf> {
    FileDialog::new()
        .set_title("Open Archive — RustyRAR")
        .add_filter(
            "Archives",
            &["zip", "rar", "7z", "tar", "gz", "tgz", "zst", "tzst", "001"],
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

pub fn save_archive_dialog(default_name: &str, ext: &str) -> Option<PathBuf> {
    FileDialog::new()
        .set_title("Save Archive — RustyRAR")
        .set_file_name(default_name)
        .add_filter("Archive", &[ext])
        .save_file()
}

pub fn pick_rar_exe_dialog() -> Option<PathBuf> {
    FileDialog::new()
        .set_title("Select the external Rar executable")
        .pick_file()
}
