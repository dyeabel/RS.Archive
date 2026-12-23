//! Compressed streams: the ones around a TAR archive, and files packed on their own.

use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use bzip2::{read::MultiBzDecoder, write::BzEncoder};
use flate2::{Compression, GzBuilder, read::MultiGzDecoder, write::GzEncoder};
use lzma_rust2::{XzOptions, XzReader, XzWriter, XzWriterMt};
use tar::Builder;

use crate::ArchiveError;
use crate::formats::tar_fmt::write_tar_items;
use crate::formats::{
    archive_size, build_listing, collect_input_items, lzma_dictionary, lzma_threads, make_entry,
};
use crate::model::{
    ArchiveFormat, ArchiveListing, CompressionLevel, CreateOptions, OnExisting, OperationSummary, PreviewContent,
    TestSummary,
};
use crate::output::{ExtractSession, PendingArchive, modified_of, unix_time};
use crate::preview::{build_preview, max_preview_bytes_for_entry};
use crate::progress::{CancelToken, ProgressTracker, TrackedReader, TrackedWriter};
use crate::volumes::ArchiveFile;

/// A damaged header can ask for up to 4 GB; real files stay at 64 MB or a little above.
const XZ_MEMORY_KB: u32 = 2 * 1024 * 1024;

/// The data inside the compressed stream of an archive.
pub(crate) fn open(path: &Path, format: ArchiveFormat) -> Result<Box<dyn Read>, ArchiveError> {
    decode(ArchiveFile::open(path)?, path, format)
}

/// Like `open`; the tracker shows how far in the file it is.
pub(crate) fn open_tracked(
    path: &Path,
    format: ArchiveFormat,
    tracker: &ProgressTracker,
) -> Result<Box<dyn Read>, ArchiveError> {
    let mut file = ArchiveFile::open(path)?;
    let size = file.seek(SeekFrom::End(0))?;
    file.rewind()?;
    decode(tracker.input(file, size), path, format)
}

fn decode(file: impl Read + 'static, path: &Path, format: ArchiveFormat) -> Result<Box<dyn Read>, ArchiveError> {
    use ArchiveFormat::*;
    let file = BufReader::new(file);
    Ok(match format {
        Tar => Box::new(file),
        TarGz | Gz => Box::new(MultiGzDecoder::new(file)),
        TarZst | Zst => Box::new(zstd::stream::read::Decoder::with_buffer(file)?),
        TarXz | Xz => Box::new(XzReader::new_mem_limit(file, true, XZ_MEMORY_KB)),
        TarBz2 | Bz2 => Box::new(MultiBzDecoder::new(file)),
        _ => {
            return Err(ArchiveError::UnsupportedFormat(path.display().to_string()));
        }
    })
}

pub(crate) enum Encoder<W: Write> {
    Plain(W),
    Gz(GzEncoder<W>),
    Zst(zstd::stream::write::Encoder<'static, W>),
    Xz(Box<XzWriter<W>>),
    XzMt(Box<XzWriterMt<W>>),
    Bz2(BzEncoder<W>),
}

pub(crate) struct EncoderSettings {
    pub level: CompressionLevel,
    /// 0 uses every processor.
    pub threads: usize,
    /// As in `CreateOptions`.
    pub dictionary: Option<u32>,
    /// Expected amount of data; a small one is not worth several threads.
    pub size: u64,
    /// Stored in a GZip header; 0 for none.
    pub mtime: u32,
}

impl<W: Write> Encoder<W> {
    pub fn new(
        out: W,
        format: ArchiveFormat,
        settings: EncoderSettings,
    ) -> Result<Self, ArchiveError> {
        use ArchiveFormat::*;
        let level = settings.level;
        let threads = match settings.threads {
            0 => std::thread::available_parallelism().map_or(4, |n| n.get()),
            n => n,
        } as u64;
        Ok(match format {
            Tar => Self::Plain(out),
            TarGz | Gz => Self::Gz(
                GzBuilder::new()
                    .mtime(settings.mtime)
                    .write(out, Compression::new(level.gzip_level())),
            ),
            TarZst | Zst => {
                let mut encoder = zstd::stream::write::Encoder::new(out, level.zstd_level())?;
                encoder.include_checksum(true)?;
                let _ = encoder.multithread(threads as u32);
                if let Some(wanted) = settings.dictionary {
                    // Other programs refuse more than 128 MB unless they are told to go on.
                    let window = wanted.clamp(1 << 17, 1 << 27).ilog2();
                    encoder.window_log(window)?;
                    encoder.long_distance_matching(window >= 26)?;
                }
                Self::Zst(encoder)
            }
            TarXz | Xz => {
                const MB: u64 = 1024 * 1024;
                let mut options = XzOptions::with_preset(level.sevenz_level());
                let dict = lzma_dictionary(level, settings.dictionary, settings.size);
                options.lzma_options.dict_size = dict;
                let block = u64::from(dict).max(32 * MB);
                let threads = lzma_threads(settings.threads, dict, block);
                if threads > 1 && settings.size > 2 * block {
                    options.set_block_size(NonZeroU64::new(block));
                    Self::XzMt(Box::new(XzWriterMt::new(out, options, threads)?))
                } else {
                    Self::Xz(Box::new(XzWriter::new(out, options)?))
                }
            }
            TarBz2 | Bz2 => Self::Bz2(BzEncoder::new(
                out,
                bzip2::Compression::new(level.bzip2_level()),
            )),
            _ => {
                return Err(ArchiveError::UnsupportedFormat(format.label().to_owned()));
            }
        })
    }

    pub fn finish(self) -> io::Result<W> {
        match self {
            Self::Plain(w) => Ok(w),
            Self::Gz(w) => w.finish(),
            Self::Zst(w) => w.finish(),
            Self::Xz(w) => w.finish(),
            Self::XzMt(w) => w.finish(),
            Self::Bz2(w) => w.finish(),
        }
    }

    fn inner(&mut self) -> &mut dyn Write {
        match self {
            Self::Plain(w) => w,
            Self::Gz(w) => w,
            Self::Zst(w) => w,
            Self::Xz(w) => w,
            Self::XzMt(w) => w,
            Self::Bz2(w) => w,
        }
    }
}

impl<W: Write> Write for Encoder<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner().write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner().flush()
    }
}

fn summary(
    output_path: PathBuf,
    format: ArchiveFormat,
    tracker: &ProgressTracker,
    warnings: Vec<String>,
) -> OperationSummary {
    tracker.finish();
    let snap = tracker.snapshot();
    OperationSummary {
        output_path,
        format,
        files_processed: snap.files_done,
        bytes_processed: snap.bytes_done,
        elapsed_ms: snap.elapsed_ms,
        average_speed_mb_s: snap.speed_mb_s,
        warnings,
    }
}

/// Pack files into a TAR archive with any compression, or one file into a compressed stream.
pub fn create(
    opts: &CreateOptions,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<OperationSummary, ArchiveError> {
    cancel.check()?;
    let CreateOptions {
        inputs,
        output_path,
        overwrite,
        part_size,
        format,
        level,
        threads,
        dictionary,
        ..
    } = opts;
    let (format, level, threads) = (*format, *level, *threads);
    let one_file = matches!(&inputs[..], [one] if one.is_file());
    // Several files packed as .zst have always become a TAR inside of it.
    if format.is_tar() || (format == ArchiveFormat::Zst && !one_file) {
        let input = collect_input_items(inputs, output_path)?;
        tracker.set_totals(input.file_count(), input.total_bytes);
        let mut output = PendingArchive::begin_split(output_path, *overwrite, *part_size)?;
        let settings = EncoderSettings {
            level,
            threads,
            dictionary: *dictionary,
            size: input.total_bytes,
            mtime: 0,
        };
        let mut builder = Builder::new(Encoder::new(output.writer(), format, settings)?);
        write_tar_items(&mut builder, &input.items, tracker, cancel)?;
        builder.into_inner()?.finish()?.flush()?;
        let output_path = output.commit(None)?;
        return Ok(summary(output_path, format, tracker, input.warnings));
    }
    if !one_file {
        let ext = format.extension();
        return Err(ArchiveError::InvalidInput(format!(
            "single-stream .{ext} requires exactly one input file \
             (use .tar.{ext} for folders or multiple files)"
        )));
    }

    let src = &inputs[0];
    let size = fs::metadata(src)?.len();
    tracker.set_totals(1, size);
    tracker.set_current_file(src.file_name().unwrap_or_default().to_string_lossy());
    let modified = modified_of(src);
    let mut output = PendingArchive::begin_split(output_path, *overwrite, *part_size)?;
    let settings = EncoderSettings {
        level,
        threads,
        dictionary: *dictionary,
        size,
        mtime: modified
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .and_then(|d| u32::try_from(d.as_secs()).ok())
            .unwrap_or(0),
    };
    let mut encoder = Encoder::new(output.writer(), format, settings)?;
    let mut reader = TrackedReader::new(BufReader::new(File::open(src)?), tracker, cancel);
    io::copy(&mut reader, &mut encoder)?;
    encoder.finish()?.flush()?;
    let output_path = output.commit(modified)?;
    tracker.inc_files(1);
    Ok(summary(output_path, format, tracker, Vec::new()))
}

pub fn list_single(path: &Path, format: ArchiveFormat) -> Result<ArchiveListing, ArchiveError> {
    let size = archive_size(path)?;
    let method = match format {
        ArchiveFormat::Gz => "GZip",
        ArchiveFormat::Zst => "Zstandard",
        ArchiveFormat::Xz => "XZ",
        _ => "BZip2",
    };
    let entry = make_entry(
        &inner_name(path),
        false,
        size,
        Some(size),
        None,
        false,
        Some(method.to_owned()),
        None,
    )?;
    build_listing(path, format, vec![entry])
}

pub(crate) const TRAILING_GARBAGE: &str = "ignored extra data after the end of the gzip stream";

/// Padding after a gzip stream is harmless and common; the decoder takes it for another header.
/// Checksum and truncation errors read differently and stay errors.
pub(crate) fn is_trailing_garbage(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::InvalidInput && e.to_string().contains("invalid gzip header")
}

/// The time of the packed file, when the GZip header has one.
fn gzip_time(path: &Path) -> io::Result<Option<std::time::SystemTime>> {
    let mut head = [0u8; 8];
    ArchiveFile::open(path)?.read_exact(&mut head)?;
    let secs = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
    Ok((secs != 0).then(|| unix_time(secs.into())).flatten())
}

pub fn extract_single(
    archive_path: &Path,
    dest_dir: &Path,
    format: ArchiveFormat,
    existing: OnExisting,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<OperationSummary, ArchiveError> {
    cancel.check()?;
    let session = ExtractSession::new(archive_path, dest_dir, existing)?;
    let name = inner_name(archive_path);
    tracker.set_totals(1, 0);
    tracker.set_current_file(&name);
    if let Some(target) = session.claim(&name)? {
        let mut out = session.create(target)?;
        let mut decoder = open_tracked(archive_path, format, tracker)?;
        match io::copy(
            &mut decoder,
            &mut TrackedWriter::new(&mut out, tracker, cancel),
        ) {
            Err(e) if is_trailing_garbage(&e) && tracker.snapshot().bytes_done > 0 => {
                session.warn(TRAILING_GARBAGE);
            }
            other => {
                other?;
            }
        }
        let stored = match format {
            ArchiveFormat::Gz => gzip_time(archive_path)?,
            _ => None,
        };
        out.commit(stored.or_else(|| modified_of(archive_path)))?;
        tracker.inc_files(1);
    }
    Ok(summary(
        dest_dir.to_path_buf(),
        format,
        tracker,
        session.into_warnings(),
    ))
}

pub fn test_single(
    archive_path: &Path,
    format: ArchiveFormat,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<TestSummary, ArchiveError> {
    cancel.check()?;
    let mut sink = TrackedWriter::new(io::sink(), tracker, cancel);
    let bytes = io::copy(&mut open_tracked(archive_path, format, tracker)?, &mut sink)?;
    tracker.inc_files(1);
    tracker.finish();
    Ok(TestSummary {
        archive_path: archive_path.to_path_buf(),
        format,
        files_tested: 1,
        bytes_verified: bytes,
        elapsed_ms: tracker.elapsed().as_millis() as u64,
        ok: true,
    })
}

pub fn preview_single(
    archive_path: &Path,
    format: ArchiveFormat,
    entry_path: &str,
) -> Result<PreviewContent, ArchiveError> {
    let max_bytes = max_preview_bytes_for_entry(entry_path);
    let mut buf = Vec::new();
    open(archive_path, format)?
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut buf)?;
    let total = buf.len() as u64;
    Ok(build_preview(entry_path, &buf, total))
}

/// Name of the packed file: that of the archive without its last extension.
fn inner_name(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let lower = name.to_ascii_lowercase();
    for suffix in [".gz", ".zst", ".zstd", ".xz", ".bz2", ".bzip2"] {
        if lower.ends_with(suffix) && name.len() > suffix.len() {
            return name[..name.len() - suffix.len()].to_owned();
        }
    }
    format!("{name}.out")
}
