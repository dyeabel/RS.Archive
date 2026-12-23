//! Regression tests for bugs that lost or damaged user data.

use rustyrar_core::{
    ArchiveFormat, CancelToken, CompressionLevel, CreateOptions, ExtractOptions, ExtractTarget, OnExisting,
    OperationSummary, ProgressTracker, RustyRarError, create_archive, extract_archive,
    list_archive, preview_entry, test_archive, unique_path,
};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};
use tempfile::TempDir;

const TREE_FORMATS: [(ArchiveFormat, &str); 7] = [
    (ArchiveFormat::Zip, "zip"),
    (ArchiveFormat::SevenZ, "7z"),
    (ArchiveFormat::Tar, "tar"),
    (ArchiveFormat::TarGz, "tar.gz"),
    (ArchiveFormat::TarZst, "tar.zst"),
    (ArchiveFormat::TarXz, "tar.xz"),
    (ArchiveFormat::TarBz2, "tar.bz2"),
];

fn create_opts(input: &Path, output: &Path, format: ArchiveFormat) -> CreateOptions {
    CreateOptions {
        inputs: vec![input.to_path_buf()],
        output_path: output.to_path_buf(),
        format,
        level: CompressionLevel::Normal,
        password: None,
        threads: 2,
        overwrite: false,
        part_size: None,
        dictionary: None,
        solid: false,
    }
}

fn create(opts: &CreateOptions) -> Result<OperationSummary, RustyRarError> {
    create_archive(opts, &ProgressTracker::noop("create"), &CancelToken::new())
}

fn extract_opts(archive: &Path, dest: &Path) -> ExtractOptions {
    ExtractOptions {
        archive_path: archive.to_path_buf(),
        target: ExtractTarget::Custom(dest.to_path_buf()),
        password: None,
        selected_entries: vec![],
        existing: OnExisting::Fail,
        max_output_bytes: None,
        names: Default::default(),
    }
}

fn extract(opts: &ExtractOptions) -> Result<OperationSummary, RustyRarError> {
    extract_archive(
        opts,
        2,
        &ProgressTracker::noop("extract"),
        &CancelToken::new(),
    )
}

fn no_leftovers(dir: &Path) {
    for e in fs::read_dir(dir).unwrap() {
        let name = e.unwrap().file_name().to_string_lossy().into_owned();
        assert!(
            !name.starts_with(".rustyrar-"),
            "temporary file left: {name}"
        );
    }
}

fn noise(len: usize) -> Vec<u8> {
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

fn write_tar(path: &Path, build: impl FnOnce(&mut tar::Builder<File>)) {
    let mut b = tar::Builder::new(File::create(path).unwrap());
    build(&mut b);
    b.finish().unwrap();
}

fn tar_entry(
    b: &mut tar::Builder<File>,
    kind: tar::EntryType,
    name: &str,
    body: &[u8],
    link: &str,
) {
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(kind);
    h.set_size(body.len() as u64);
    h.set_mode(0o644);
    h.set_mtime(1_600_000_000);
    if link.is_empty() {
        b.append_data(&mut h, name, body).unwrap();
    } else {
        b.append_link(&mut h, name, link).unwrap();
    }
}

#[test]
fn wrong_password_keeps_the_existing_file() {
    for (format, ext) in &TREE_FORMATS[..2] {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("doc.txt");
        fs::write(&src, "from the archive").unwrap();
        let archive = tmp.path().join(format!("a.{ext}"));
        let mut c = create_opts(&src, &archive, *format);
        c.password = Some("right".into());
        create(&c).unwrap();

        let dest = tmp.path().join("out");
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("doc.txt"), "precious").unwrap();
        let mut x = extract_opts(&archive, &dest);
        x.existing = OnExisting::Replace;
        x.password = Some("wrong".into());
        let err = extract(&x).unwrap_err();
        assert!(
            matches!(err, RustyRarError::InvalidPassword),
            "{ext}: {err:?}"
        );
        assert_eq!(
            fs::read(dest.join("doc.txt")).unwrap(),
            b"precious",
            "{ext}"
        );
        no_leftovers(&dest);

        x.password = None;
        let err = extract(&x).unwrap_err();
        assert!(
            matches!(err, RustyRarError::PasswordRequired),
            "{ext}: {err:?}"
        );

        x.password = Some("right".into());
        extract(&x).unwrap();
        assert_eq!(fs::read(dest.join("doc.txt")).unwrap(), b"from the archive");
    }
}

#[test]
fn create_never_replaces_a_file_silently() {
    for (format, ext) in TREE_FORMATS {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("f.txt"), "x").unwrap();
        let archive = tmp.path().join(format!("a.{ext}"));
        fs::write(&archive, "older backup").unwrap();

        let mut c = create_opts(&src, &archive, format);
        assert!(
            matches!(create(&c), Err(RustyRarError::AlreadyExists(_))),
            "{ext}"
        );
        assert_eq!(fs::read(&archive).unwrap(), b"older backup");

        // A failed overwrite keeps the old archive as well.
        c.overwrite = true;
        c.inputs.push(tmp.path().join("missing"));
        assert!(create(&c).is_err(), "{ext}");
        assert_eq!(fs::read(&archive).unwrap(), b"older backup");
        no_leftovers(tmp.path());

        c.inputs.pop();
        create(&c).unwrap();
        assert_eq!(
            list_archive(&archive, None).unwrap().entry_count,
            1,
            "{ext}"
        );
    }
}

#[test]
fn archive_does_not_contain_its_older_self() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("f.txt"), "x").unwrap();
    let archive = src.join("self.zip");
    let mut c = create_opts(&src, &archive, ArchiveFormat::Zip);
    c.overwrite = true;
    create(&c).unwrap();
    create(&c).unwrap();
    assert_eq!(list_archive(&archive, None).unwrap().entry_count, 1);
}

#[test]
fn contents_and_times_survive_a_roundtrip() {
    let time = UNIX_EPOCH + Duration::from_secs(1_500_000_000);
    for (format, ext) in TREE_FORMATS {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("empty dir")).unwrap();
        let bodies: [(&str, Vec<u8>); 4] = [
            ("empty.txt", vec![]),
            ("příliš žluťoučký.txt", b"utf-8 name".to_vec()),
            ("small.bin", noise(5000)),
            // Above the parallel ZIP limit, so both code paths run.
            ("large.bin", noise(17 * 1024 * 1024)),
        ];
        for (name, body) in &bodies {
            let mut f = File::create(src.join(name)).unwrap();
            f.write_all(body).unwrap();
            f.set_modified(time).unwrap();
        }
        let archive = tmp.path().join(format!("a.{ext}"));
        create(&create_opts(&src, &archive, format)).unwrap();
        test_archive(
            &archive,
            None,
            &ProgressTracker::noop("test"),
            &CancelToken::new(),
        )
        .unwrap();
        let dest = tmp.path().join("out");
        let summary = extract(&extract_opts(&archive, &dest)).unwrap();
        assert_eq!(summary.warnings, Vec::<String>::new());
        assert!(dest.join("src/empty dir").is_dir(), "{ext}");
        for (name, body) in &bodies {
            let path = dest.join("src").join(name);
            assert!(fs::read(&path).unwrap() == *body, "{ext}: {name}");
            assert_eq!(
                fs::metadata(&path).unwrap().modified().unwrap(),
                time,
                "{ext}: {name}"
            );
        }
    }
}

#[test]
fn many_small_files_span_several_parallel_rounds() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("src");
    fs::create_dir(&src).unwrap();
    for i in 0..1500 {
        fs::write(src.join(format!("{i}.txt")), format!("file {i}")).unwrap();
    }
    let archive = tmp.path().join("a.zip");
    create(&create_opts(&src, &archive, ArchiveFormat::Zip)).unwrap();
    let dest = tmp.path().join("out");
    assert_eq!(
        extract(&extract_opts(&archive, &dest))
            .unwrap()
            .files_processed,
        1500
    );
    for i in 0..1500 {
        let body = fs::read_to_string(dest.join(format!("src/{i}.txt"))).unwrap();
        assert_eq!(body, format!("file {i}"));
    }
}

#[test]
fn multi_member_gzip_is_extracted_whole() {
    let tmp = TempDir::new().unwrap();
    let archive = tmp.path().join("log.txt.gz");
    let mut raw = Vec::new();
    for part in ["first\n", "second\n"] {
        let mut e = flate2::write::GzEncoder::new(&mut raw, flate2::Compression::default());
        e.write_all(part.as_bytes()).unwrap();
        e.finish().unwrap();
    }
    fs::write(&archive, raw).unwrap();
    let dest = tmp.path().join("out");
    extract(&extract_opts(&archive, &dest)).unwrap();
    assert_eq!(fs::read(dest.join("log.txt")).unwrap(), b"first\nsecond\n");
}

#[test]
fn padding_after_gzip_is_tolerated_with_a_warning() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("f.txt");
    fs::write(&src, "data").unwrap();
    for (format, ext) in [(ArchiveFormat::Gz, "gz"), (ArchiveFormat::TarGz, "tar.gz")] {
        let archive = tmp.path().join(format!("f.txt.{ext}"));
        create(&create_opts(&src, &archive, format)).unwrap();
        let mut raw = fs::read(&archive).unwrap();
        raw.extend([0; 512]);
        fs::write(&archive, raw).unwrap();
        let dest = tmp.path().join(format!("out-{ext}"));
        assert_eq!(
            extract(&extract_opts(&archive, &dest))
                .unwrap()
                .warnings
                .len(),
            1,
            "{ext}"
        );
        assert_eq!(fs::read(dest.join("f.txt")).unwrap(), b"data");
    }
}

#[test]
fn conflict_is_reported_before_anything_is_written() {
    for (format, ext) in TREE_FORMATS {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir(&src).unwrap();
        for n in ["a.txt", "b.txt", "c.txt"] {
            fs::write(src.join(n), "new").unwrap();
        }
        let archive = tmp.path().join(format!("a.{ext}"));
        create(&create_opts(&src, &archive, format)).unwrap();
        let dest = tmp.path().join("out");
        fs::create_dir_all(dest.join("src")).unwrap();
        fs::write(dest.join("src/c.txt"), "old").unwrap();

        let err = extract(&extract_opts(&archive, &dest)).unwrap_err();
        assert!(
            matches!(err, RustyRarError::AlreadyExists(_)),
            "{ext}: {err:?}"
        );
        assert!(!dest.join("src/a.txt").exists(), "{ext}");
        assert_eq!(fs::read(dest.join("src/c.txt")).unwrap(), b"old");
    }
}

#[test]
fn tar_links_are_copied_or_reported() {
    let tmp = TempDir::new().unwrap();
    let archive = tmp.path().join("links.tar");
    write_tar(&archive, |b| {
        tar_entry(b, tar::EntryType::Regular, "real.txt", b"data", "");
        tar_entry(b, tar::EntryType::Link, "hard.txt", b"", "real.txt");
        tar_entry(b, tar::EntryType::Link, "evil.txt", b"", "../../secret.txt");
        tar_entry(b, tar::EntryType::Symlink, "soft.txt", b"", "real.txt");
    });
    let dest = tmp.path().join("out");
    let summary = extract(&extract_opts(&archive, &dest)).unwrap();
    assert_eq!(fs::read(dest.join("hard.txt")).unwrap(), b"data");
    assert!(!dest.join("evil.txt").exists());
    assert!(!dest.join("soft.txt").exists());
    assert_eq!(summary.warnings.len(), 2, "{:?}", summary.warnings);
}

#[test]
fn repeated_name_keeps_the_last_entry() {
    let tmp = TempDir::new().unwrap();
    let archive = tmp.path().join("dup.tar");
    write_tar(&archive, |b| {
        tar_entry(b, tar::EntryType::Regular, "f.txt", b"old", "");
        tar_entry(b, tar::EntryType::Regular, "f.txt", b"new", "");
    });
    let dest = tmp.path().join("out");
    extract(&extract_opts(&archive, &dest)).unwrap();
    assert_eq!(fs::read(dest.join("f.txt")).unwrap(), b"new");
}

#[cfg(windows)]
#[test]
fn names_differing_in_case_both_survive() {
    let tmp = TempDir::new().unwrap();
    let archive = tmp.path().join("case.tar");
    write_tar(&archive, |b| {
        tar_entry(b, tar::EntryType::Regular, "A.txt", b"upper", "");
        tar_entry(b, tar::EntryType::Regular, "a.txt", b"lower", "");
    });
    let dest = tmp.path().join("out");
    let summary = extract(&extract_opts(&archive, &dest)).unwrap();
    assert_eq!(fs::read(dest.join("A.txt")).unwrap(), b"upper");
    assert_eq!(fs::read(dest.join("a (2).txt")).unwrap(), b"lower");
    assert_eq!(summary.warnings.len(), 1);
}

#[cfg(windows)]
#[test]
fn alternate_streams_and_device_names_are_defused() {
    let tmp = TempDir::new().unwrap();
    let archive = tmp.path().join("names.tar");
    write_tar(&archive, |b| {
        tar_entry(b, tar::EntryType::Regular, "ok.txt:hidden", b"x", "");
    });
    let dest = tmp.path().join("out");
    extract(&extract_opts(&archive, &dest)).unwrap();
    assert_eq!(fs::read(dest.join("ok.txt_hidden")).unwrap(), b"x");

    for name in ["CON ", "COM\u{b9}", "CONIN$", "nul .txt"] {
        let archive = tmp.path().join("device.tar");
        write_tar(&archive, |b| {
            tar_entry(b, tar::EntryType::Regular, name, b"x", "")
        });
        let res = extract(&extract_opts(&archive, &tmp.path().join("dev")));
        assert!(
            matches!(res, Err(RustyRarError::UnsafePath { .. })),
            "{name}: {res:?}"
        );
    }
}

#[cfg(windows)]
#[test]
fn mark_of_the_web_is_inherited() {
    let zone = |p: &Path| PathBuf::from(format!("{}:Zone.Identifier", p.display()));
    for (format, ext) in TREE_FORMATS {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("setup.exe");
        fs::write(&src, "MZ").unwrap();
        let archive = tmp.path().join(format!("a.{ext}"));
        create(&create_opts(&src, &archive, format)).unwrap();
        let dest = tmp.path().join("clean");
        extract(&extract_opts(&archive, &dest)).unwrap();
        assert!(fs::read(zone(&dest.join("setup.exe"))).is_err());

        fs::write(
            zone(&archive),
            "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://x\r\n",
        )
        .unwrap();
        let dest = tmp.path().join("marked");
        extract(&extract_opts(&archive, &dest)).unwrap();
        let mark = fs::read_to_string(zone(&dest.join("setup.exe"))).unwrap();
        assert!(mark.contains("ZoneId=3"), "{ext}");
    }
}

#[test]
fn output_limit_stops_archive_bombs() {
    for (format, ext) in TREE_FORMATS {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("zeros.bin");
        fs::write(&src, vec![0u8; 8 * 1024 * 1024]).unwrap();
        let archive = tmp.path().join(format!("a.{ext}"));
        create(&create_opts(&src, &archive, format)).unwrap();
        let dest = tmp.path().join("out");
        let mut x = extract_opts(&archive, &dest);
        x.max_output_bytes = Some(1024 * 1024);
        let err = extract(&x).unwrap_err();
        assert!(matches!(err, RustyRarError::SizeLimit(_)), "{ext}: {err:?}");
        assert!(!dest.join("zeros.bin").exists());
        no_leftovers(&dest);
    }
}

/// Slow checks get one test per format so that they run side by side.
macro_rules! per_format {
    ($check:ident: $($name:ident = $index:literal),*) => {
        mod $check {
            $(#[test] fn $name() { super::$check(super::TREE_FORMATS[$index]); })*
        }
    };
}
per_format!(cancel_stops_promptly: zip = 0, sevenz = 1, tar = 2, tar_gz = 3, tar_zst = 4);
per_format!(damage_is_detected: zip = 0, sevenz = 1, tar = 2, tar_gz = 3, tar_zst = 4);

/// Cancelling used to spin forever, so run each case on its own thread with a deadline.
fn cancel_stops_promptly((format, ext): (ArchiveFormat, &str)) {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("big.bin");
    fs::write(&src, noise(40 * 1024 * 1024)).unwrap();
    {
        let archive = tmp.path().join(format!("a.{ext}"));
        create(&create_opts(&src, &archive, format)).unwrap();
        for creating in [true, false] {
            let cancel = CancelToken::new();
            let tracker = Arc::new(ProgressTracker::noop("job"));
            let (trigger, watched) = (cancel.clone(), tracker.clone());
            std::thread::spawn(move || {
                while watched.snapshot().bytes_done == 0 {
                    std::hint::spin_loop();
                }
                trigger.cancel();
            });
            let (tx, rx) = std::sync::mpsc::channel();
            let dest = tmp.path().join(format!("out-{ext}"));
            let second = tmp.path().join(format!("second.{ext}"));
            let (c, x) = (
                create_opts(&src, &second, format),
                extract_opts(&archive, &dest),
            );
            std::thread::spawn(move || {
                tx.send(if creating {
                    create_archive(&c, &tracker, &cancel)
                } else {
                    extract_archive(&x, 2, &tracker, &cancel)
                })
            });
            let res = rx
                .recv_timeout(Duration::from_secs(60))
                .unwrap_or_else(|_| panic!("{ext}: cancel did not stop (creating: {creating})"));
            assert!(
                matches!(res, Err(RustyRarError::Cancelled)),
                "{ext}: {res:?}"
            );
            assert!(!second.exists());
        }
    }
    no_leftovers(tmp.path());
}

/// Damaged input must end in an error or in correct data, never in a panic or wrong content.
fn damage_is_detected((format, ext): (ArchiveFormat, &str)) {
    let body = "The quick brown fox jumps over the lazy dog. ".repeat(60);
    {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("fox.txt");
        fs::write(&src, &body).unwrap();
        let archive = tmp.path().join(format!("a.{ext}"));
        create(&create_opts(&src, &archive, format)).unwrap();
        let good = fs::read(&archive).unwrap();
        let bad = tmp.path().join(format!("bad.{ext}"));
        for i in 0..150 {
            let mut data = good.clone();
            let at = i * good.len() / 150;
            data[at] ^= 0x55;
            fs::write(&bad, &data).unwrap();
            let dest = tmp.path().join(format!("o{i}"));
            let ok = extract(&extract_opts(&bad, &dest)).is_ok();
            let _ = list_archive(&bad, None);
            let _ = preview_entry(&bad, "fox.txt", None);
            // Plain TAR has no checksum over file contents.
            if ok && format != ArchiveFormat::Tar && dest.join("fox.txt").exists() {
                assert!(
                    fs::read(dest.join("fox.txt")).unwrap() == body.as_bytes(),
                    "{ext} @{at}"
                );
            }
        }
    }
}

#[test]
fn sevenz_level_changes_the_result() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("t.txt");
    let text: String = noise(200_000)
        .iter()
        .map(|b| ["alpha ", "beta ", "gamma ", "delta\n"][*b as usize % 4])
        .collect();
    fs::write(&src, text).unwrap();
    let size = |level, name: &str| {
        let archive = tmp.path().join(name);
        let mut c = create_opts(&src, &archive, ArchiveFormat::SevenZ);
        c.level = level;
        create(&c).unwrap();
        extract(&extract_opts(
            &archive,
            &tmp.path().join(format!("{name}-out")),
        ))
        .unwrap();
        fs::metadata(archive).unwrap().len()
    };
    let store = size(CompressionLevel::Store, "s.7z");
    let fast = size(CompressionLevel::Fast, "f.7z");
    let max = size(CompressionLevel::Maximum, "m.7z");
    assert!(max < fast && fast < store, "{max} {fast} {store}");
}

#[test]
fn unique_path_keeps_the_extension() {
    let tmp = TempDir::new().unwrap();
    let p = tmp.path().join("a.tar.gz");
    assert_eq!(unique_path(&p), p);
    fs::write(&p, "").unwrap();
    assert_eq!(unique_path(&p), tmp.path().join("a (2).tar.gz"));
    fs::write(tmp.path().join("a (2).tar.gz"), "").unwrap();
    assert_eq!(unique_path(&p), tmp.path().join("a (3).tar.gz"));
}
