use std::io::Read;
use std::path::Path;

use crate::volumes::{ArchiveFile, set_name};
use crate::{ArchiveFormat, RustyRarError};

/// Detect archive format from magic bytes first, falling back to extension when needed.
/// Distinguishes `.tar.gz`/`.tgz` vs single `.gz`, and `.tar.zst`/`.tzst` vs single `.zst`.
pub fn detect_format(path: &Path) -> Result<ArchiveFormat, RustyRarError> {
    if path.exists() {
        if let Ok(Some(fmt)) = detect_by_magic(path) {
            return Ok(fmt);
        }
    }
    detect_by_extension(path)
}

pub fn detect_by_extension(path: &Path) -> Result<ArchiveFormat, RustyRarError> {
    if let Some((whole, _)) = set_name(path) {
        return detect_by_extension(&whole);
    }
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        return Ok(ArchiveFormat::TarGz);
    }
    if name.ends_with(".tar.zst") || name.ends_with(".tzst") {
        return Ok(ArchiveFormat::TarZst);
    }

    match path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("zip") => Ok(ArchiveFormat::Zip),
        Some("7z") => Ok(ArchiveFormat::SevenZ),
        Some("rar") => Ok(ArchiveFormat::Rar),
        Some("tar") => Ok(ArchiveFormat::Tar),
        Some("gz") => Ok(ArchiveFormat::Gz),
        Some("zst") | Some("zstd") => Ok(ArchiveFormat::Zst),
        _ => Err(RustyRarError::UnsupportedFormat(
            path.display().to_string(),
        )),
    }
}

fn detect_by_magic(path: &Path) -> Result<Option<ArchiveFormat>, RustyRarError> {
    let mut f = ArchiveFile::open(path)?;
    let mut head = [0u8; 512];
    let n = f.read(&mut head)?;
    let buf = &head[..n];

    // ZIP: PK\x03\x04, PK\x05\x06 (empty), PK\x07\x08 (spanned)
    if buf.len() >= 4
        && (buf.starts_with(b"PK\x03\x04")
            || buf.starts_with(b"PK\x05\x06")
            || buf.starts_with(b"PK\x07\x08"))
    {
        return Ok(Some(ArchiveFormat::Zip));
    }

    // 7z: 37 7A BC AF 27 1C
    if buf.starts_with(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]) {
        return Ok(Some(ArchiveFormat::SevenZ));
    }

    // RAR4 (Rar!\x1A\x07\x00) or RAR5 (Rar!\x1A\x07\x01\x00)
    if buf.starts_with(b"Rar!\x1A\x07\x00") || buf.starts_with(b"Rar!\x1A\x07\x01\x00") {
        return Ok(Some(ArchiveFormat::Rar));
    }

    // GZIP: 1F 8B -> check extension or inner tar header
    if buf.starts_with(&[0x1F, 0x8B]) {
        let lower = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") || gzip_holds_tar(path) {
            return Ok(Some(ArchiveFormat::TarGz));
        }
        return Ok(Some(ArchiveFormat::Gz));
    }

    // ZSTD: 28 B5 2F FD -> check extension or inner tar header
    if buf.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) {
        let lower = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if lower.ends_with(".tar.zst") || lower.ends_with(".tzst") || zstd_holds_tar(path) {
            return Ok(Some(ArchiveFormat::TarZst));
        }
        return Ok(Some(ArchiveFormat::Zst));
    }

    // TAR: "ustar" at offset 257
    if buf.len() >= 263 && &buf[257..262] == b"ustar" {
        return Ok(Some(ArchiveFormat::Tar));
    }

    Ok(None)
}

fn gzip_holds_tar(path: &Path) -> bool {
    let Ok(f) = ArchiveFile::open(path) else {
        return false;
    };
    let mut decoder = flate2::read::GzDecoder::new(f);
    let mut inner = [0u8; 265];
    read_exact_prefix(&mut decoder, &mut inner) && &inner[257..262] == b"ustar"
}

fn zstd_holds_tar(path: &Path) -> bool {
    let Ok(f) = ArchiveFile::open(path) else {
        return false;
    };
    let Ok(mut decoder) = zstd::stream::read::Decoder::new(f) else {
        return false;
    };
    let mut inner = [0u8; 265];
    read_exact_prefix(&mut decoder, &mut inner) && &inner[257..262] == b"ustar"
}

fn read_exact_prefix<R: Read>(reader: &mut R, buf: &mut [u8]) -> bool {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => return false,
            Ok(n) => filled += n,
            Err(_) => return false,
        }
    }
    true
}

/// Strip archive compound extensions for "Extract to [Folder Name]" mode.
pub fn archive_folder_stem(path: &Path) -> String {
    if let Some((whole, _)) = set_name(path) {
        return archive_folder_stem(&whole);
    }
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("archive");
    let lower = name.to_ascii_lowercase();
    for suffix in [".tar.gz", ".tar.zst", ".tgz", ".tzst", ".zip", ".7z", ".rar", ".tar", ".gz", ".zst"] {
        if lower.ends_with(suffix) && name.len() > suffix.len() {
            return name[..name.len() - suffix.len()].to_owned();
        }
    }
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("archive")
        .to_owned()
}
