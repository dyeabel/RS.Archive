use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::Path;
use tar::Builder;

use crate::RustyRarError;
use crate::formats::{
    archive_size, build_listing, collect_input_items, make_entry, tar_fmt::write_tar_items,
};
use crate::model::{
    ArchiveFormat, ArchiveListing, CompressionLevel, OperationSummary, PreviewContent, TestSummary,
};
use crate::output::{ExtractSession, PendingArchive, modified_of};
use crate::preview::{build_preview, max_preview_bytes_for_entry};
use crate::progress::{CancelToken, ProgressTracker, TrackedReader, TrackedWriter};
use crate::volumes::ArchiveFile;

pub fn list_zst(path: &Path) -> Result<ArchiveListing, RustyRarError> {
    let archive_size = archive_size(path)?;
    let inner_name = zst_inner_name(path);
    let entry = make_entry(
        &inner_name,
        false,
        archive_size,
        Some(archive_size),
        None,
        false,
        Some("Zstandard".to_owned()),
        None,
    )?;
    build_listing(path, ArchiveFormat::Zst, vec![entry])
}

/// Multi-threaded Zstandard compression.
///
/// - When creating `.tar.zst` (or `.zst` from multiple inputs or a directory), streams a tar container
///   through a multi-threaded `zstd::Encoder`.
/// - When compressing a single file to `.zst`, writes a standard single-stream `.zst` frame using
///   Zstandard's native worker thread pool (`multithread(threads)`).
#[allow(clippy::too_many_arguments)]
pub fn create_zst(
    inputs: &[std::path::PathBuf],
    output_path: &Path,
    overwrite: bool,
    part_size: Option<u64>,
    format: ArchiveFormat,
    level: CompressionLevel,
    threads: usize,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<OperationSummary, RustyRarError> {
    cancel.check()?;

    let worker_count = if threads == 0 {
        std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(4)
    } else {
        threads as u32
    };

    let use_tar = format == ArchiveFormat::TarZst || inputs.len() != 1 || inputs[0].is_dir();

    if !use_tar {
        let src = &inputs[0];
        let total = fs::metadata(src)?.len();
        tracker.set_totals(1, total);
        tracker.set_current_file(src.file_name().unwrap_or_default().to_string_lossy());

        let mut output = PendingArchive::begin_split(output_path, overwrite, part_size)?;
        let mut encoder = zstd::stream::write::Encoder::new(output.writer(), level.zstd_level())?;
        encoder.include_checksum(true)?;
        let _ = encoder.multithread(worker_count);

        let mut reader = TrackedReader::new(BufReader::new(File::open(src)?), tracker, cancel);
        io::copy(&mut reader, &mut encoder)?;
        encoder.finish()?.flush()?;
        let output_path = output.commit(modified_of(src))?;
        tracker.inc_files(1);
        tracker.finish();

        let snap = tracker.snapshot();
        return Ok(OperationSummary {
            output_path,
            format: ArchiveFormat::Zst,
            files_processed: 1,
            bytes_processed: total,
            elapsed_ms: snap.elapsed_ms,
            average_speed_mb_s: snap.speed_mb_s,
            warnings: Vec::new(),
        });
    }

    let input = collect_input_items(inputs, output_path)?;
    tracker.set_totals(input.file_count(), input.total_bytes);

    let mut output = PendingArchive::begin_split(output_path, overwrite, part_size)?;
    let mut encoder = zstd::stream::write::Encoder::new(output.writer(), level.zstd_level())?;
    encoder.include_checksum(true)?;
    let _ = encoder.multithread(worker_count);

    let mut builder = Builder::new(encoder);
    write_tar_items(&mut builder, &input.items, tracker, cancel)?;
    builder.into_inner()?.finish()?.flush()?;
    let output_path = output.commit(None)?;

    tracker.finish();
    let snap = tracker.snapshot();
    Ok(OperationSummary {
        output_path,
        format,
        files_processed: snap.files_done,
        bytes_processed: snap.bytes_done,
        elapsed_ms: snap.elapsed_ms,
        average_speed_mb_s: snap.speed_mb_s,
        warnings: input.warnings,
    })
}

pub fn extract_zst(
    archive_path: &Path,
    dest_dir: &Path,
    overwrite: bool,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<OperationSummary, RustyRarError> {
    cancel.check()?;
    let session = ExtractSession::new(archive_path, dest_dir, overwrite)?;

    let out_name = zst_inner_name(archive_path);
    let mut out = session.create(session.claim(&out_name)?)?;

    tracker.set_totals(1, 0);
    tracker.set_current_file(&out_name);

    let mut decoder =
        zstd::stream::read::Decoder::new(BufReader::new(ArchiveFile::open(archive_path)?))?;
    io::copy(
        &mut decoder,
        &mut TrackedWriter::new(&mut out, tracker, cancel),
    )?;
    out.commit(modified_of(archive_path))?;

    tracker.inc_files(1);
    tracker.finish();
    let snap = tracker.snapshot();
    Ok(OperationSummary {
        output_path: dest_dir.to_path_buf(),
        format: ArchiveFormat::Zst,
        files_processed: 1,
        bytes_processed: snap.bytes_done,
        elapsed_ms: snap.elapsed_ms,
        average_speed_mb_s: snap.speed_mb_s,
        warnings: session.into_warnings(),
    })
}

pub fn test_zst(
    archive_path: &Path,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<TestSummary, RustyRarError> {
    cancel.check()?;
    let mut dec =
        zstd::stream::read::Decoder::new(BufReader::new(ArchiveFile::open(archive_path)?))?;
    let mut sink = TrackedWriter::new(io::sink(), tracker, cancel);
    let bytes = io::copy(&mut dec, &mut sink)?;
    tracker.inc_files(1);
    tracker.finish();
    Ok(TestSummary {
        archive_path: archive_path.to_path_buf(),
        format: ArchiveFormat::Zst,
        files_tested: 1,
        bytes_verified: bytes,
        elapsed_ms: tracker.elapsed().as_millis() as u64,
        ok: true,
    })
}

pub fn preview_zst(archive_path: &Path, entry_path: &str) -> Result<PreviewContent, RustyRarError> {
    let max_bytes = max_preview_bytes_for_entry(entry_path);
    let dec = zstd::stream::read::Decoder::new(BufReader::new(ArchiveFile::open(archive_path)?))?;
    let mut buf = Vec::new();
    dec.take((max_bytes + 1) as u64).read_to_end(&mut buf)?;
    let total = buf.len() as u64;
    Ok(build_preview(entry_path, &buf, total))
}

fn zst_inner_name(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let lower = name.to_ascii_lowercase();
    for suffix in [".zst", ".zstd"] {
        if lower.ends_with(suffix) && name.len() > suffix.len() {
            return name[..name.len() - suffix.len()].to_owned();
        }
    }
    format!("{name}.out")
}
