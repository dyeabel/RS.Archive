//! XZ and BZip2, and what happens to files that already exist.

use rsarchive_core::{
    ArchiveFormat, CancelToken, CompressionLevel, CreateOptions, ExtractOptions, ExtractTarget,
    OnExisting, OperationSummary, ProgressTracker, ArchiveError, archive_folder_stem,
    create_archive, detect_format, extract_archive, list_archive, preview_entry, test_archive,
    unique_path,
};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

fn pack(
    inputs: &[PathBuf],
    output: &Path,
    format: ArchiveFormat,
    level: CompressionLevel,
) -> Result<OperationSummary, ArchiveError> {
    let opts = CreateOptions {
        inputs: inputs.to_vec(),
        output_path: output.to_path_buf(),
        format,
        level,
        password: None,
        threads: 4,
        overwrite: false,
        part_size: None,
        dictionary: None,
        solid: false,
    };
    create_archive(&opts, &ProgressTracker::noop("t"), &CancelToken::new())
}

fn unpack(
    archive: &Path,
    dest: &Path,
    existing: OnExisting,
) -> Result<OperationSummary, ArchiveError> {
    let opts = ExtractOptions {
        archive_path: archive.to_path_buf(),
        target: ExtractTarget::Custom(dest.to_path_buf()),
        password: None,
        selected_entries: vec![],
        existing,
        max_output_bytes: None,
        names: Default::default(),
    };
    extract_archive(&opts, 2, &ProgressTracker::noop("t"), &CancelToken::new())
}

fn check(archive: &Path) -> Result<u64, ArchiveError> {
    test_archive(
        archive,
        None,
        &ProgressTracker::noop("t"),
        &CancelToken::new(),
    )
    .map(|t| t.bytes_verified)
}

fn read(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).unwrap()
}

/// Text that packs, but not to nothing.
fn text(len: usize) -> Vec<u8> {
    let mut x = 1u32;
    (0..len)
        .map(|_| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            b"aeiou rstln\n"[(x >> 16) as usize % 12]
        })
        .collect()
}

#[test]
fn single_files_in_xz_and_bz2() {
    use CompressionLevel::*;
    for (format, ext) in [(ArchiveFormat::Xz, "xz"), (ArchiveFormat::Bz2, "bz2")] {
        for level in [Store, Fast, Normal, Maximum] {
            let tmp = TempDir::new().unwrap();
            let src = tmp.path().join("notes.txt");
            let body = text(300_000);
            fs::write(&src, &body).unwrap();
            let archive = tmp.path().join(format!("notes.txt.{ext}"));
            pack(&[src.clone()], &archive, format, level).unwrap();
            assert!(fs::metadata(&archive).unwrap().len() < 200_000);

            assert_eq!(detect_format(&archive).unwrap(), format);
            let list = list_archive(&archive, None).unwrap();
            assert_eq!(list.entries[0].path, "notes.txt");
            assert_eq!(check(&archive).unwrap(), 300_000);
            preview_entry(&archive, "notes.txt", None).unwrap();
            let dest = tmp.path().join("out");
            unpack(&archive, &dest, OnExisting::Fail).unwrap();
            assert!(fs::read(dest.join("notes.txt")).unwrap() == body);

            // The content decides when the name says nothing.
            let renamed = tmp.path().join("no-extension");
            fs::copy(&archive, &renamed).unwrap();
            assert_eq!(detect_format(&renamed).unwrap(), format);

            let mut damaged = fs::read(&archive).unwrap();
            let middle = damaged.len() / 2;
            damaged[middle] ^= 0x55;
            fs::write(&renamed, &damaged).unwrap();
            assert!(check(&renamed).is_err(), "{ext} {level:?}: damage found");
            damaged.truncate(middle);
            fs::write(&renamed, &damaged).unwrap();
            assert!(check(&renamed).is_err(), "{ext} {level:?}: cut off");
        }
        let tmp = TempDir::new().unwrap();
        let out = tmp.path().join(format!("x.{ext}"));
        assert!(pack(&[tmp.path().to_path_buf()], &out, format, Normal).is_err());
    }
}

#[test]
fn large_xz_uses_several_blocks() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("big.bin");
    let mut body = text(1 << 20);
    body.resize(80 << 20, b'x');
    fs::write(&src, &body).unwrap();
    let archive = tmp.path().join("big.bin.xz");
    pack(&[src], &archive, ArchiveFormat::Xz, CompressionLevel::Fast).unwrap();
    assert_eq!(check(&archive).unwrap(), 80 << 20);
    let dest = tmp.path().join("out");
    unpack(&archive, &dest, OnExisting::Fail).unwrap();
    assert!(fs::read(dest.join("big.bin")).unwrap() == body);
}

#[test]
fn names_of_compressed_tars() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir(tmp.path().join("d")).unwrap();
    fs::write(tmp.path().join("d/a.txt"), "a").unwrap();
    for (format, names) in [
        (ArchiveFormat::TarXz, ["x.tar.xz", "x.txz"]),
        (ArchiveFormat::TarBz2, ["x.tar.bz2", "x.tbz2"]),
    ] {
        for name in names {
            let archive = tmp.path().join(name);
            assert_eq!(detect_format(&archive).unwrap(), format, "by name");
            let inputs = [tmp.path().join("d")];
            pack(&inputs, &archive, format, CompressionLevel::Normal).unwrap();
            assert_eq!(detect_format(&archive).unwrap(), format);
            assert_eq!(archive_folder_stem(&archive), "x");
            let plain = tmp.path().join("plain");
            fs::copy(&archive, &plain).unwrap();
            assert_eq!(detect_format(&plain).unwrap(), format, "by content");
        }
        let taken = tmp.path().join(names[0]);
        let ext = names[0].strip_prefix('x').unwrap();
        assert_eq!(unique_path(&taken), tmp.path().join(format!("x (2){ext}")));
    }
}

const FORMATS: [(ArchiveFormat, &str); 7] = [
    (ArchiveFormat::Zip, "zip"),
    (ArchiveFormat::SevenZ, "7z"),
    (ArchiveFormat::Tar, "tar"),
    (ArchiveFormat::TarGz, "tar.gz"),
    (ArchiveFormat::TarZst, "tar.zst"),
    (ArchiveFormat::TarXz, "tar.xz"),
    (ArchiveFormat::TarBz2, "tar.bz2"),
];

#[test]
fn existing_files_are_kept_or_replaced_as_asked() {
    for (format, ext) in FORMATS {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("d");
        fs::create_dir(&src).unwrap();
        for name in ["a.txt", "a (2).txt", "b.txt"] {
            fs::write(src.join(name), format!("new {name}")).unwrap();
        }
        let archive = tmp.path().join(format!("x.{ext}"));
        pack(&[src], &archive, format, CompressionLevel::Normal).unwrap();

        let dest = |name: &str| {
            let dir = tmp.path().join(name);
            fs::create_dir_all(dir.join("d")).unwrap();
            fs::write(dir.join("d/a.txt"), "mine").unwrap();
            dir
        };
        let count = |dir: &Path| fs::read_dir(dir.join("d")).unwrap().count();

        let dir = dest("fail");
        assert!(matches!(
            unpack(&archive, &dir, OnExisting::Fail),
            Err(ArchiveError::AlreadyExists(_))
        ));
        assert_eq!((read(dir.join("d/a.txt")), count(&dir)), ("mine".into(), 1));

        let dir = dest("skip");
        let sum = unpack(&archive, &dir, OnExisting::Skip).unwrap();
        assert_eq!(sum.files_processed, 2, "{ext}");
        assert_eq!(read(dir.join("d/a.txt")), "mine");
        assert_eq!(read(dir.join("d/b.txt")), "new b.txt");
        assert_eq!(count(&dir), 3);

        let dir = dest("replace");
        unpack(&archive, &dir, OnExisting::Replace).unwrap();
        assert_eq!(read(dir.join("d/a.txt")), "new a.txt");
        assert_eq!(count(&dir), 3);

        // The new name can collide with another entry; nothing may get lost then either.
        let dir = dest("both");
        unpack(&archive, &dir, OnExisting::KeepBoth).unwrap();
        assert_eq!(read(dir.join("d/a.txt")), "mine", "{ext}");
        let mut all: Vec<String> = fs::read_dir(dir.join("d"))
            .unwrap()
            .map(|e| read(e.unwrap().path()))
            .collect();
        all.sort();
        assert_eq!(all, ["mine", "new a (2).txt", "new a.txt", "new b.txt"], "{ext}");
    }
}

#[test]
fn a_single_stream_can_be_kept_twice() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("a.txt");
    fs::write(&src, "new").unwrap();
    let archive = tmp.path().join("a.txt.xz");
    let inputs = [src.clone()];
    pack(&inputs, &archive, ArchiveFormat::Xz, CompressionLevel::Normal).unwrap();
    fs::write(&src, "mine").unwrap();
    let sum = unpack(&archive, tmp.path(), OnExisting::Skip).unwrap();
    assert_eq!((sum.files_processed, read(&src)), (0, "mine".into()));
    unpack(&archive, tmp.path(), OnExisting::KeepBoth).unwrap();
    assert_eq!(read(&src), "mine");
    assert_eq!(read(tmp.path().join("a (2).txt")), "new");
}

#[test]
fn a_password_hides_the_names_in_7z() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("salary.txt");
    fs::write(&src, "secret").unwrap();
    let archive = tmp.path().join("x.7z");
    let opts = CreateOptions {
        inputs: vec![src],
        output_path: archive.clone(),
        format: ArchiveFormat::SevenZ,
        level: CompressionLevel::Normal,
        password: Some("heslo".into()),
        threads: 1,
        overwrite: false,
        part_size: None,
        dictionary: None,
        solid: false,
    };
    create_archive(&opts, &ProgressTracker::noop("t"), &CancelToken::new()).unwrap();
    assert!(matches!(
        list_archive(&archive, None),
        Err(ArchiveError::PasswordRequired)
    ));
    let list = list_archive(&archive, Some("heslo")).unwrap();
    assert_eq!(list.entries[0].path, "salary.txt");
}

/// The size of the content is unknown there, but the bar must not stand still.
#[test]
fn compressed_tars_show_how_far_they_are() {
    let tmp = TempDir::new().unwrap();
    let (file, archive) = (tmp.path().join("text.txt"), tmp.path().join("text.tar.bz2"));
    fs::write(&file, text(20 << 20)).unwrap();
    pack(&[file], &archive, ArchiveFormat::TarBz2, CompressionLevel::Fast).unwrap();

    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = seen.clone();
    let tracker = ProgressTracker::new("test", 0, 0, move |e| sink.lock().unwrap().push(e.percent));
    test_archive(&archive, None, &tracker, &CancelToken::new()).unwrap();
    let seen = seen.lock().unwrap();
    assert!(seen.is_sorted(), "{seen:?}");
    assert!(seen.iter().any(|p| (5.0..95.0).contains(p)), "{seen:?}");
    assert_eq!(seen.last(), Some(&100.0));
}
