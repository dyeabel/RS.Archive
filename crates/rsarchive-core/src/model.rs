use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::names::NameEncoding;

/// Supported archive and single-stream compression formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveFormat {
    Zip,
    SevenZ,
    Rar,
    Tar,
    TarGz,
    TarZst,
    TarXz,
    TarBz2,
    Gz,
    Zst,
    Xz,
    Bz2,
    Iso,
    Cab,
    Msi,
    Wim,
}

impl ArchiveFormat {
    /// Human-readable short label for UI and CLI output.
    pub fn label(self) -> &'static str {
        match self {
            Self::Zip => "ZIP",
            Self::SevenZ => "7Z",
            Self::Rar => "RAR",
            Self::Tar => "TAR",
            Self::TarGz => "TAR.GZ",
            Self::TarZst => "TAR.ZST",
            Self::TarXz => "TAR.XZ",
            Self::TarBz2 => "TAR.BZ2",
            Self::Gz => "GZ",
            Self::Zst => "ZST",
            Self::Xz => "XZ",
            Self::Bz2 => "BZ2",
            Self::Iso => "ISO",
            Self::Cab => "CAB",
            Self::Msi => "MSI",
            Self::Wim => "WIM",
        }
    }

    /// Standard file extension without leading dot.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::SevenZ => "7z",
            Self::Rar => "rar",
            Self::Tar => "tar",
            Self::TarGz => "tar.gz",
            Self::TarZst => "tar.zst",
            Self::TarXz => "tar.xz",
            Self::TarBz2 => "tar.bz2",
            Self::Gz => "gz",
            Self::Zst => "zst",
            Self::Xz => "xz",
            Self::Bz2 => "bz2",
            Self::Iso => "iso",
            Self::Cab => "cab",
            Self::Msi => "msi",
            Self::Wim => "wim",
        }
    }

    /// Whether this format supports creating new archives in RS.Archive.
    pub fn supports_create(self) -> bool {
        self != Self::Rar && !self.is_image()
    }

    /// Disk images and installers, which are only read.
    pub fn is_image(self) -> bool {
        matches!(self, Self::Iso | Self::Cab | Self::Msi | Self::Wim)
    }

    /// A TAR archive, compressed or not.
    pub fn is_tar(self) -> bool {
        matches!(
            self,
            Self::Tar | Self::TarGz | Self::TarZst | Self::TarXz | Self::TarBz2
        )
    }

    /// One compressed file without a list of contents.
    pub fn is_single(self) -> bool {
        matches!(self, Self::Gz | Self::Zst | Self::Xz | Self::Bz2)
    }

    /// Whether this format supports AES-256 password encryption on creation.
    pub fn supports_encryption(self) -> bool {
        matches!(self, Self::Zip | Self::SevenZ)
    }
}

/// User-selectable compression levels across supported encoders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompressionLevel {
    Store,
    Fast,
    #[default]
    Normal,
    Maximum,
}

impl CompressionLevel {
    /// Map level to deflate/gzip numeric level (0..=9).
    pub fn gzip_level(self) -> u32 {
        match self {
            Self::Store => 0,
            Self::Fast => 1,
            Self::Normal => 6,
            Self::Maximum => 9,
        }
    }

    /// Map level to zip deflate numeric level (0..=9).
    pub fn zip_level(self) -> i64 {
        match self {
            Self::Store => 0,
            Self::Fast => 1,
            Self::Normal => 6,
            Self::Maximum => 9,
        }
    }

    /// Map level to Zstandard compression level.
    pub fn zstd_level(self) -> i32 {
        match self {
            Self::Store => 1,
            Self::Fast => 3,
            Self::Normal => 7,
            Self::Maximum => 19,
        }
    }

    /// Map level to BZip2 block size (1..=9).
    pub fn bzip2_level(self) -> u32 {
        match self {
            Self::Store | Self::Fast => 1,
            Self::Normal | Self::Maximum => 9,
        }
    }

    /// Map level to LZMA2 preset level (0..=9) for 7z and XZ.
    pub fn sevenz_level(self) -> u32 {
        match self {
            Self::Store => 0,
            Self::Fast => 1,
            Self::Normal => 5,
            Self::Maximum => 9,
        }
    }
}

/// Extraction target mode matching WinRAR / Explorer ergonomics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", content = "path", rename_all = "snake_case")]
pub enum ExtractTarget {
    /// Extract directly into the archive's parent directory.
    Here,
    /// Extract into a subfolder named after the archive stem.
    ToFolder,
    /// Extract into a caller-specified directory.
    Custom(PathBuf),
}

/// Single entry inside an archive.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveEntry {
    /// Normalized forward-slash path inside the archive (e.g. "src/main.rs").
    pub path: String,
    /// File or folder display name (last path segment).
    pub name: String,
    /// Parent directory inside the archive (empty string for root).
    pub parent: String,
    pub is_dir: bool,
    pub size: u64,
    pub compressed_size: Option<u64>,
    /// Savings ratio percentage (0.0..=100.0) when packed size is known.
    pub ratio: Option<f64>,
    /// Local time (`YYYY-MM-DD HH:MM:SS`) if present in archive metadata.
    pub modified: Option<String>,
    pub encrypted: bool,
    pub method: Option<String>,
    pub crc32: Option<u32>,
}

/// Archive summary returned when opening/listing an archive.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveListing {
    pub archive_path: PathBuf,
    pub format: ArchiveFormat,
    pub format_label: String,
    pub archive_size: u64,
    pub total_uncompressed: u64,
    pub total_compressed: u64,
    pub entry_count: usize,
    pub folder_count: usize,
    pub has_encrypted_entries: bool,
    pub entries: Vec<ArchiveEntry>,
}

/// Options for creating a new archive.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateOptions {
    pub inputs: Vec<PathBuf>,
    pub output_path: PathBuf,
    pub format: ArchiveFormat,
    pub level: CompressionLevel,
    pub password: Option<String>,
    /// Number of worker threads (0 = automatic via rayon/num_cpus).
    pub threads: usize,
    /// Replace an existing file at `output_path`; otherwise creation fails.
    #[serde(default)]
    pub overwrite: bool,
    /// Split a larger archive into parts of this many bytes (`name.001`, `name.002`, ...).
    #[serde(default)]
    pub part_size: Option<u64>,
    /// How far back 7z, XZ, and Zstandard look for repeated data, in bytes. `None` leaves it to
    /// the compression level.
    #[serde(default)]
    pub dictionary: Option<u32>,
    /// 7z: compress similar files together. Smaller, but one file takes longer to get out.
    #[serde(default)]
    pub solid: bool,
}

/// What to do with a file that already exists where an entry is extracted to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnExisting {
    /// Stop with an error before anything is written.
    #[default]
    Fail,
    Replace,
    /// Leave the file alone and do not extract the entry.
    Skip,
    /// Extract the entry under a new name.
    KeepBoth,
}

/// Options for extracting an archive.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractOptions {
    pub archive_path: PathBuf,
    pub target: ExtractTarget,
    pub password: Option<String>,
    /// Optional subset of normalized archive entry paths; empty means extract all.
    pub selected_entries: Vec<String>,
    #[serde(default)]
    pub existing: OnExisting,
    /// Stop after writing this many bytes. `None` applies the archive-bomb guard,
    /// `Some(u64::MAX)` disables it.
    #[serde(default)]
    pub max_output_bytes: Option<u64>,
    /// The character set of the names in an old ZIP archive.
    #[serde(default)]
    pub names: NameEncoding,
}

/// Result summary after an extraction or creation operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationSummary {
    pub output_path: PathBuf,
    pub format: ArchiveFormat,
    pub files_processed: u64,
    pub bytes_processed: u64,
    pub elapsed_ms: u64,
    pub average_speed_mb_s: f64,
    /// Entries that were skipped or renamed, for the user to read.
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Result of archive integrity testing.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestSummary {
    pub archive_path: PathBuf,
    pub format: ArchiveFormat,
    pub files_tested: u64,
    pub bytes_verified: u64,
    pub elapsed_ms: u64,
    pub ok: bool,
}

/// In-app preview payload for a single archive entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PreviewContent {
    Text {
        text: String,
        language: String,
        truncated: bool,
        total_size: u64,
    },
    Image {
        mime: String,
        base64_data: String,
        size: u64,
    },
    Binary {
        size: u64,
        hex_head: String,
        message: String,
    },
}
