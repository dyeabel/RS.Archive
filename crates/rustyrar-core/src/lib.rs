pub mod detect;
pub mod edit;
pub mod formats;
pub mod model;
pub mod names;
pub mod ops;
pub mod output;
pub mod preview;
pub mod progress;
pub mod security;
pub mod verify;
pub mod volumes;

use thiserror::Error;

pub use detect::{archive_folder_stem, detect_by_extension, detect_format};
pub use edit::{AddMode, ArchiveEdit, EditOptions, edit_archive, supports_edit};
pub use model::{
    ArchiveEntry, ArchiveFormat, ArchiveListing, CompressionLevel, CreateOptions, ExtractOptions,
    ExtractTarget, OnExisting, OperationSummary, PreviewContent, TestSummary,
};
pub use names::NameEncoding;
pub use ops::{
    create_archive, extract_archive, list_archive, list_archive_with, preview_entry, resolve_extract_destination,
    test_archive,
};
pub use output::unique_path;
pub use progress::{CancelToken, ProgressEvent, ProgressTracker};
pub use security::{normalize_archive_entry_path, sanitize_extract_path};
pub use verify::{InputState, Sources};
pub use volumes::{first_volume, volume_paths};

#[derive(Debug, Error)]
pub enum RustyRarError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("ZIP archive error: {0}")]
    Zip(#[from] zip::result::ZipError),

    #[error("7z archive error: {0}")]
    SevenZ(String),

    #[error("RAR archive error: {0}")]
    Rar(String),

    #[error("unsupported archive format: {0}")]
    UnsupportedFormat(String),

    #[error("unsafe path blocked (Zip-Slip protection) for entry '{entry}': {reason}")]
    UnsafePath { entry: String, reason: String },

    #[error("password required to open or extract this archive")]
    PasswordRequired,

    #[error("incorrect password for encrypted archive")]
    InvalidPassword,

    #[error("entry not found inside archive: {0}")]
    EntryNotFound(String),

    #[error("destination file already exists: {0}")]
    AlreadyExists(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("the archive is damaged: {0}")]
    Corrupted(String),

    #[error("stopped: the archive expands to more than {} MB, which looks like an archive bomb", .0 / (1024 * 1024))]
    SizeLimit(u64),

    #[error("operation cancelled by user")]
    Cancelled,

    #[error("{0}")]
    Other(String),
}
