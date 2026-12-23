use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::formats::stream_fmt;
use crate::volumes::{ArchiveFile, set_name};
use crate::{ArchiveFormat, RustyRarError};

/// Detect archive format from magic bytes first, falling back to extension when needed.
/// Distinguishes `.tar.gz`/`.tgz` from a single `.gz`, and likewise for `.zst`, `.xz`, and `.bz2`.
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

    if let Some((_, format)) = tar_suffix(&name) {
        return Ok(format);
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
        Some("xz") => Ok(ArchiveFormat::Xz),
        Some("bz2") | Some("bzip2") => Ok(ArchiveFormat::Bz2),
        Some("iso") | Some("udf") => Ok(ArchiveFormat::Iso),
        Some("cab") => Ok(ArchiveFormat::Cab),
        Some("msi") | Some("msm") | Some("msp") => Ok(ArchiveFormat::Msi),
        Some("wim") | Some("swm") | Some("esd") => Ok(ArchiveFormat::Wim),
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

    // Compressed streams; the name or the start of the content tells whether a TAR is inside.
    let stream = if buf.starts_with(&[0x1F, 0x8B]) {
        Some((ArchiveFormat::Gz, ArchiveFormat::TarGz))
    } else if buf.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) {
        Some((ArchiveFormat::Zst, ArchiveFormat::TarZst))
    } else if buf.starts_with(b"\xFD7zXZ\0") {
        Some((ArchiveFormat::Xz, ArchiveFormat::TarXz))
    } else if is_bzip2(buf) {
        Some((ArchiveFormat::Bz2, ArchiveFormat::TarBz2))
    } else {
        None
    };
    if let Some((single, tar)) = stream {
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or_default();
        let named = tar_suffix(&name.to_ascii_lowercase()).is_some_and(|(_, f)| f == tar);
        return Ok(Some(if named || holds_tar(path, single) { tar } else { single }));
    }

    if buf.starts_with(b"MSCF\0\0\0\0") {
        return Ok(Some(ArchiveFormat::Cab));
    }
    if buf.starts_with(b"MSWIM\0\0\0") {
        return Ok(Some(ArchiveFormat::Wim));
    }
    // Old Word and Excel files are compound files too, so the name has to say that it is an MSI.
    if buf.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]) {
        return Ok(Some(ArchiveFormat::Msi).filter(|&f| matches!(detect_by_extension(path), Ok(e) if e == f)));
    }

    // TAR: "ustar" at offset 257
    if buf.len() >= 263 && &buf[257..262] == b"ustar" {
        return Ok(Some(ArchiveFormat::Tar));
    }

    // Disk images start with 16 sectors for the boot loader.
    let mut volume = [0u8; 6];
    f.seek(SeekFrom::Start(16 * 2048))?;
    if read_exact_prefix(&mut f, &mut volume) && matches!(&volume[1..], b"CD001" | b"BEA01") {
        return Ok(Some(ArchiveFormat::Iso));
    }

    Ok(None)
}

/// "BZh", the block size, and the start of a block or of the end of an empty stream.
fn is_bzip2(buf: &[u8]) -> bool {
    buf.starts_with(b"BZh")
        && buf.get(3).is_some_and(|n| (b'1'..=b'9').contains(n))
        && buf.get(4..10).is_some_and(|magic| {
            magic == [0x31, 0x41, 0x59, 0x26, 0x53, 0x59]
                || magic == [0x17, 0x72, 0x45, 0x38, 0x50, 0x90]
        })
}

fn holds_tar(path: &Path, format: ArchiveFormat) -> bool {
    let Ok(mut decoder) = stream_fmt::open(path, format) else {
        return false;
    };
    let mut inner = [0u8; 265];
    read_exact_prefix(&mut decoder, &mut inner) && &inner[257..262] == b"ustar"
}

/// Endings of compressed TAR archives.
const TAR_SUFFIXES: [(&str, ArchiveFormat); 9] = [
    (".tar.gz", ArchiveFormat::TarGz),
    (".tgz", ArchiveFormat::TarGz),
    (".tar.zst", ArchiveFormat::TarZst),
    (".tzst", ArchiveFormat::TarZst),
    (".tar.xz", ArchiveFormat::TarXz),
    (".txz", ArchiveFormat::TarXz),
    (".tar.bz2", ArchiveFormat::TarBz2),
    (".tbz2", ArchiveFormat::TarBz2),
    (".tbz", ArchiveFormat::TarBz2),
];

/// The ending of a lower-case file name that stands for a compressed TAR archive.
pub(crate) fn tar_suffix(name: &str) -> Option<(&'static str, ArchiveFormat)> {
    TAR_SUFFIXES
        .into_iter()
        .find(|(suffix, _)| name.ends_with(suffix))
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
    if let Some((suffix, _)) = tar_suffix(&lower) {
        if name.len() > suffix.len() {
            return name[..name.len() - suffix.len()].to_owned();
        }
    }
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("archive")
        .to_owned()
}
