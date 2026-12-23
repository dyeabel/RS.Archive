//! Changing archives, splitting them into parts, and checking new ones.

use rustyrar_core::{
    AddMode, ArchiveEdit, ArchiveFormat, CancelToken, CompressionLevel, CreateOptions, EditOptions,
    ExtractOptions, ExtractTarget, OnExisting, InputState, OperationSummary, ProgressTracker, RustyRarError, Sources,
    create_archive, edit_archive, extract_archive, first_volume, list_archive, test_archive,
};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const FORMATS: [(ArchiveFormat, &str); 7] = [
    (ArchiveFormat::Zip, "zip"),
    (ArchiveFormat::SevenZ, "7z"),
    (ArchiveFormat::Tar, "tar"),
    (ArchiveFormat::TarXz, "tar.xz"),
    (ArchiveFormat::TarBz2, "tar.bz2"),
    (ArchiveFormat::TarGz, "tar.gz"),
    (ArchiveFormat::TarZst, "tar.zst"),
];

fn noise(len: usize) -> Vec<u8> {
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            // The plain low byte has a pattern that BZip2 finds.
            (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8
        })
        .collect()
}

fn write(root: &Path, files: &[(&str, &[u8])]) {
    for (name, data) in files {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
}

fn options(inputs: &[PathBuf], output: &Path, format: ArchiveFormat) -> CreateOptions {
    CreateOptions {
        inputs: inputs.to_vec(),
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
    create_archive(opts, &ProgressTracker::noop("t"), &CancelToken::new())
}

fn edit(
    archive: &Path,
    password: Option<&str>,
    edit: ArchiveEdit,
) -> Result<OperationSummary, RustyRarError> {
    let opts = EditOptions {
        archive_path: archive.to_path_buf(),
        password: password.map(str::to_owned),
        edit,
        names: Default::default(),
    };
    edit_archive(&opts, &ProgressTracker::noop("t"), &CancelToken::new())
}

fn add(inputs: &[PathBuf], folder: &str, overwrite: bool) -> ArchiveEdit {
    ArchiveEdit::Add {
        inputs: inputs.to_vec(),
        folder: folder.to_owned(),
        level: CompressionLevel::Normal,
        mode: if overwrite { AddMode::Replace } else { AddMode::Fail },
    }
}

fn delete(paths: &[&str]) -> ArchiveEdit {
    ArchiveEdit::Delete(paths.iter().map(|p| (*p).to_owned()).collect())
}

fn rename(from: &str, to: &str) -> ArchiveEdit {
    ArchiveEdit::Rename {
        from: from.to_owned(),
        to: to.to_owned(),
    }
}

/// Files the archive really unpacks to.
fn contents(archive: &Path, password: Option<&str>) -> BTreeMap<String, Vec<u8>> {
    let out = TempDir::new().unwrap();
    let opts = ExtractOptions {
        archive_path: archive.to_path_buf(),
        target: ExtractTarget::Custom(out.path().to_path_buf()),
        password: password.map(str::to_owned),
        selected_entries: vec![],
        existing: OnExisting::Fail,
        max_output_bytes: None,
        names: Default::default(),
    };
    extract_archive(&opts, 2, &ProgressTracker::noop("t"), &CancelToken::new()).unwrap();
    let mut all = BTreeMap::new();
    let mut dirs = vec![out.path().to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for e in fs::read_dir(dir).unwrap() {
            let path = e.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                let rel = path.strip_prefix(out.path()).unwrap();
                let name = rel.to_string_lossy().replace('\\', "/");
                all.insert(name, fs::read(&path).unwrap());
            }
        }
    }
    all
}

fn names(map: &BTreeMap<String, Vec<u8>>) -> Vec<&str> {
    map.keys().map(String::as_str).collect()
}

/// Inputs that may be removed after the check.
fn packed(sources: &Sources, archive: &Path) -> Result<Vec<PathBuf>, RustyRarError> {
    let t = ProgressTracker::noop("t");
    let states = sources.verify(archive, None, &t, &CancelToken::new())?;
    let packed = states.into_iter().filter(|(_, s)| *s == InputState::Packed);
    Ok(packed.map(|(p, _)| p).collect())
}

fn no_leftovers(dir: &Path) {
    for e in fs::read_dir(dir).unwrap() {
        let name = e.unwrap().file_name().to_string_lossy().into_owned();
        assert!(!name.starts_with(".rustyrar-"), "left behind: {name}");
    }
}

#[test]
fn add_delete_and_rename_in_every_format() {
    for (format, ext) in FORMATS {
        let tmp = TempDir::new().unwrap();
        let long = format!("p/{}/{}.txt", "složka".repeat(12), "název".repeat(15));
        let big = noise(300_000);
        write(
            tmp.path(),
            &[
                ("p/a.txt", b"alpha"),
                ("p/empty", b""),
                ("p/sub/b.bin", &big),
                ("p/sub/c.txt", b"gamma"),
                (&long, b"long"),
                ("new/n.txt", b"new"),
                ("a.txt", b"second alpha"),
            ],
        );
        let archive = tmp.path().join(format!("x.{ext}"));
        create(&options(&[tmp.path().join("p")], &archive, format)).unwrap();
        let time = |path: &str| {
            let listing = list_archive(&archive, None).unwrap();
            let entry = listing.entries.into_iter().find(|e| e.path == path);
            entry.unwrap().modified
        };
        let b_time = time("p/sub/b.bin");

        let done = edit(
            &archive,
            None,
            add(&[tmp.path().join("new")], "p/sub", false),
        )
        .unwrap();
        assert_eq!(done.files_processed, 1, "{ext}");
        edit(&archive, None, rename("p/sub", "moved/deep")).unwrap();
        edit(&archive, None, delete(&["moved/deep/c.txt", "p/empty"])).unwrap();
        edit(&archive, None, rename("p/a.txt", "p/ä.txt")).unwrap();

        let now = contents(&archive, None);
        let mut expected = vec!["moved/deep/b.bin", "moved/deep/new/n.txt", "p/ä.txt", &long];
        expected.sort_unstable();
        assert_eq!(names(&now), expected, "{ext}");
        assert_eq!(now["moved/deep/b.bin"], big);
        assert_eq!(now["p/ä.txt"], b"alpha");
        assert_eq!(now[long.as_str()], b"long");
        assert_eq!(time("moved/deep/b.bin"), b_time, "{ext}");

        // Replacing needs permission.
        edit(&archive, None, rename("p/ä.txt", "a.txt")).unwrap();
        let again = [tmp.path().join("a.txt")];
        assert!(matches!(
            edit(&archive, None, add(&again, "", false)),
            Err(RustyRarError::AlreadyExists(p)) if p == "a.txt"
        ));
        assert_eq!(contents(&archive, None)["a.txt"], b"alpha");
        edit(&archive, None, add(&again, "", true)).unwrap();
        assert_eq!(contents(&archive, None)["a.txt"], b"second alpha");
        no_leftovers(tmp.path());
    }
}

#[test]
fn refused_edits_leave_the_archive_alone() {
    for (format, ext) in FORMATS {
        let tmp = TempDir::new().unwrap();
        write(
            tmp.path(),
            &[
                ("d/a.txt", b"a"),
                ("d/b.txt", b"b"),
                ("d.txt", b"d"),
                ("other/d", b"file"),
            ],
        );
        let archive = tmp.path().join(format!("x.{ext}"));
        let inputs = [tmp.path().join("d"), tmp.path().join("d.txt")];
        create(&options(&inputs, &archive, format)).unwrap();
        let before = fs::read(&archive).unwrap();
        for bad in [
            rename("d/a.txt", "d/b.txt"),
            rename("d/a.txt", "D/B.TXT"),
            rename("d/a.txt", "d.txt/inside"),
            rename("d.txt", "d"),
            rename("d/a.txt", "../out.txt"),
            rename("d/a.txt", "C:/out.txt"),
            rename("missing", "x"),
            rename("d.txt", "d.txt"),
            delete(&[]),
            delete(&["missing"]),
            delete(&["d", "d.txt"]),
            add(&[tmp.path().join("other/d")], "", true), // a file over a folder
            add(&[tmp.path().join("d.txt")], "d.txt", true), // into a file
            add(&[tmp.path().join("gone")], "", true),
        ] {
            let what = format!("{ext}: {bad:?}");
            assert!(edit(&archive, None, bad).is_err(), "{what}");
            assert_eq!(fs::read(&archive).unwrap(), before, "{what}");
        }
        let cancel = CancelToken::new();
        cancel.cancel();
        let opts = EditOptions {
            archive_path: archive.clone(),
            password: None,
            edit: delete(&["d"]),
            names: Default::default(),
        };
        let res = edit_archive(&opts, &ProgressTracker::noop("t"), &cancel);
        assert!(matches!(res, Err(RustyRarError::Cancelled)));
        assert_eq!(fs::read(&archive).unwrap(), before);
        no_leftovers(tmp.path());
    }
}

#[test]
fn damaged_archives_are_not_rewritten() {
    for (format, ext) in [
        (ArchiveFormat::TarGz, "tar.gz"),
        (ArchiveFormat::TarZst, "tar.zst"),
        (ArchiveFormat::TarXz, "tar.xz"),
        (ArchiveFormat::TarBz2, "tar.bz2"),
    ] {
        let tmp = TempDir::new().unwrap();
        write(
            tmp.path(),
            &[("d/a.bin", &noise(200_000)), ("d/b.txt", b"b")],
        );
        let archive = tmp.path().join(format!("x.{ext}"));
        create(&options(&[tmp.path().join("d")], &archive, format)).unwrap();
        let mut data = fs::read(&archive).unwrap();
        let middle = data.len() / 2;
        data[middle] ^= 0xFF;
        fs::write(&archive, &data).unwrap();
        assert!(edit(&archive, None, delete(&["d/b.txt"])).is_err(), "{ext}");
        assert_eq!(fs::read(&archive).unwrap(), data);
    }
}

#[test]
fn encrypted_archives_stay_encrypted_with_one_password() {
    for (format, ext) in [(ArchiveFormat::Zip, "zip"), (ArchiveFormat::SevenZ, "7z")] {
        let tmp = TempDir::new().unwrap();
        write(
            tmp.path(),
            &[
                ("d/a.txt", b"secret a"),
                ("d/b.txt", b"secret b"),
                ("n.txt", b"new secret"),
            ],
        );
        let archive = tmp.path().join(format!("x.{ext}"));
        let mut opts = options(&[tmp.path().join("d")], &archive, format);
        opts.password = Some("heslo".into());
        create(&opts).unwrap();
        let new = [tmp.path().join("n.txt")];

        assert!(matches!(
            edit(&archive, None, add(&new, "", false)),
            Err(RustyRarError::PasswordRequired)
        ));
        assert!(matches!(
            edit(&archive, Some("wrong"), add(&new, "", false)),
            Err(RustyRarError::InvalidPassword | RustyRarError::Corrupted(_))
        ));
        let pw = Some("heslo");
        edit(&archive, pw, add(&new, "", false)).unwrap();
        edit(&archive, pw, rename("d", "e")).unwrap();
        edit(&archive, pw, delete(&["e/a.txt"])).unwrap();
        let now = contents(&archive, pw);
        assert_eq!(names(&now), ["e/b.txt", "n.txt"], "{ext}");
        assert_eq!(now["n.txt"], b"new secret");

        let t = ProgressTracker::noop("t");
        assert!(matches!(
            test_archive(&archive, None, &t, &CancelToken::new()),
            Err(RustyRarError::PasswordRequired)
        ));
        // 7z also hides the names; the change must not reveal them.
        let raw = fs::read(&archive).unwrap();
        let utf16: Vec<u8> = "n.txt".encode_utf16().flat_map(u16::to_le_bytes).collect();
        if format == ArchiveFormat::SevenZ {
            assert!(!raw.windows(utf16.len()).any(|w| w == utf16));
        }
        assert!(!raw.windows(10).any(|w| w == b"new secret"));
    }
}

#[test]
fn tar_links_and_attributes_survive() {
    let tmp = TempDir::new().unwrap();
    let archive = tmp.path().join("x.tar");
    let mut b = tar::Builder::new(fs::File::create(&archive).unwrap());
    let pax = |b: &mut tar::Builder<fs::File>, body: &[u8]| {
        let mut h = tar::Header::new_ustar();
        h.set_entry_type(tar::EntryType::XHeader);
        h.set_size(body.len() as u64);
        h.set_path("pax").unwrap();
        h.set_cksum();
        b.append(&h, body).unwrap();
    };
    let file = |mode| {
        let mut h = tar::Header::new_gnu();
        h.set_mode(mode);
        h.set_mtime(1_600_000_000);
        h.set_size(3);
        h
    };
    pax(&mut b, b"30 mtime=1600000000.123456789\n");
    b.append_data(&mut file(0o755), "d/run.sh", &b"#!x"[..])
        .unwrap();
    b.append_data(&mut file(0o644), "gone.txt", &b"abc"[..])
        .unwrap();
    let mut hard = file(0o644);
    hard.set_entry_type(tar::EntryType::Link);
    hard.set_size(0);
    b.append_link(&mut hard, "hard", "d/run.sh").unwrap();
    let mut soft = file(0o777);
    soft.set_entry_type(tar::EntryType::Symlink);
    soft.set_size(0);
    b.append_link(&mut soft, "soft", "d/run.sh").unwrap();
    b.finish().unwrap();
    drop(b);

    edit(&archive, None, rename("d", "e")).unwrap();
    edit(&archive, None, delete(&["gone.txt"])).unwrap();
    // The hard link has no data of its own.
    assert!(edit(&archive, None, delete(&["e"])).is_err());

    let mut found = Vec::new();
    let mut ar = tar::Archive::new(fs::File::open(&archive).unwrap());
    for e in ar.entries().unwrap() {
        let mut e = e.unwrap();
        let path = e.path().unwrap().to_string_lossy().into_owned();
        let link = e
            .link_name()
            .unwrap()
            .map(|l| l.to_string_lossy().into_owned());
        let nanos = e.pax_extensions().unwrap().is_some_and(|mut p| {
            p.any(|r| r.is_ok_and(|r| r.value_bytes() == b"1600000000.123456789"))
        });
        found.push((path, e.header().mode().unwrap(), link, nanos));
    }
    assert_eq!(
        found,
        [
            ("e/run.sh".into(), 0o755, None, true),
            ("hard".into(), 0o644, Some("e/run.sh".into()), false),
            ("soft".into(), 0o777, Some("d/run.sh".into()), false),
        ]
    );
}

fn replace(path: &str, input: &Path) -> ArchiveEdit {
    ArchiveEdit::Replace {
        path: path.to_owned(),
        input: input.to_path_buf(),
        level: CompressionLevel::Normal,
    }
}

#[test]
fn replacing_changes_only_the_content_of_one_file() {
    for (format, ext) in FORMATS {
        let tmp = TempDir::new().unwrap();
        write(
            tmp.path(),
            &[
                ("d/a.txt", b"old"),
                ("d/b.txt", b"b"),
                ("edited/other name.tmp", b"new content"),
                ("edited/empty", b""),
            ],
        );
        let archive = tmp.path().join(format!("x.{ext}"));
        create(&options(&[tmp.path().join("d")], &archive, format)).unwrap();
        let input = tmp.path().join("edited/other name.tmp");
        edit(&archive, None, replace("d/a.txt", &input)).unwrap();
        let now = contents(&archive, None);
        assert_eq!(names(&now), ["d/a.txt", "d/b.txt"], "{ext}");
        assert_eq!(now["d/a.txt"], b"new content");
        edit(&archive, None, replace("d/a.txt", &tmp.path().join("edited/empty"))).unwrap();
        assert_eq!(contents(&archive, None)["d/a.txt"], b"");

        let before = fs::read(&archive).unwrap();
        for bad in [
            replace("d/gone.txt", &input),
            replace("d", &input),
            replace("d/a.txt", &tmp.path().join("d")),
        ] {
            assert!(edit(&archive, None, bad).is_err(), "{ext}");
        }
        assert_eq!(fs::read(&archive).unwrap(), before);
    }
}

#[test]
fn replacing_keeps_unix_permissions() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), &[("new.sh", b"#!/bin/bash")]);
    let input = tmp.path().join("new.sh");

    let archive = tmp.path().join("x.tar");
    let mut b = tar::Builder::new(fs::File::create(&archive).unwrap());
    let mut h = tar::Header::new_gnu();
    h.set_mode(0o755);
    h.set_size(3);
    b.append_data(&mut h, "run.sh", &b"#!x"[..]).unwrap();
    b.finish().unwrap();
    drop(b);
    edit(&archive, None, replace("run.sh", &input)).unwrap();
    let mut ar = tar::Archive::new(fs::File::open(&archive).unwrap());
    let entry = ar.entries().unwrap().next().unwrap().unwrap();
    assert_eq!(entry.header().mode().unwrap(), 0o755);

    let archive = tmp.path().join("x.zip");
    let mut z = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
    let options = zip::write::SimpleFileOptions::default()
        .system(zip::System::Unix)
        .unix_permissions(0o755);
    z.start_file("run.sh", options).unwrap();
    z.write_all(b"#!x").unwrap();
    z.finish().unwrap();
    edit(&archive, None, replace("run.sh", &input)).unwrap();
    let mut z = zip::ZipArchive::new(fs::File::open(&archive).unwrap()).unwrap();
    let mode = z.by_index(0).unwrap().unix_mode().unwrap();
    assert_eq!(mode & 0o777, 0o755);
}

#[test]
fn split_archives_round_trip() {
    const PART: u64 = 100 * 1024;
    let big = noise(750_000);
    for (format, ext) in FORMATS {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), &[("d/big.bin", &big), ("d/a.txt", b"alpha")]);
        let target = tmp.path().join(format!("x.{ext}"));
        let mut opts = options(&[tmp.path().join("d")], &target, format);
        opts.part_size = Some(PART);
        let sources = Sources::scan(&opts.inputs, &target).unwrap();
        let done = create(&opts).unwrap();
        let first = tmp.path().join(format!("x.{ext}.001"));
        assert_eq!(done.output_path, first, "{ext}");
        assert!(!target.exists());
        assert_eq!(fs::metadata(&first).unwrap().len(), PART);
        let last = tmp.path().join(format!("x.{ext}.008"));
        let parts = fs::read_dir(tmp.path()).unwrap().count() - 1;
        assert_eq!(parts, 8, "{ext}");
        assert!(fs::metadata(&last).unwrap().len() <= PART);

        // Any part opens the whole archive.
        let third = tmp.path().join(format!("x.{ext}.003"));
        assert_eq!(first_volume(&third), first);
        let listing = list_archive(&third, None).unwrap();
        assert_eq!(listing.format, format);
        assert!(listing.archive_size > 7 * PART);
        assert_eq!(contents(&third, None)["d/big.bin"], big);
        let t = ProgressTracker::noop("t");
        assert_eq!(packed(&sources, &first).unwrap(), opts.inputs);

        // Parts are never replaced, and split archives are not edited.
        assert!(matches!(
            create(&opts),
            Err(RustyRarError::AlreadyExists(_))
        ));
        opts.overwrite = true;
        assert!(matches!(
            create(&opts),
            Err(RustyRarError::AlreadyExists(_))
        ));
        assert!(edit(&first, None, delete(&["d/a.txt"])).is_err());

        // The joined parts are an ordinary archive, and a missing part is noticed.
        let mut joined = Vec::new();
        for n in 1..=8 {
            joined.extend(fs::read(tmp.path().join(format!("x.{ext}.{n:03}"))).unwrap());
        }
        fs::write(&target, joined).unwrap();
        assert_eq!(contents(&target, None)["d/a.txt"], b"alpha");
        fs::remove_file(&last).unwrap();
        assert!(
            test_archive(&first, None, &t, &CancelToken::new()).is_err(),
            "{ext}"
        );
        no_leftovers(tmp.path());
    }
}

#[test]
fn a_small_archive_is_not_split() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), &[("a.txt", b"alpha")]);
    let target = tmp.path().join("x.zip");
    let mut opts = options(&[tmp.path().join("a.txt")], &target, ArchiveFormat::Zip);
    opts.part_size = Some(1 << 20);
    assert_eq!(create(&opts).unwrap().output_path, target);
    assert_eq!(contents(&target, None)["a.txt"], b"alpha");
    opts.part_size = Some(10);
    opts.output_path = tmp.path().join("y.zip");
    assert!(matches!(create(&opts), Err(RustyRarError::InvalidInput(_))));
}

#[test]
fn verify_names_only_inputs_that_are_safely_packed() {
    let formats = FORMATS
        .into_iter()
        .chain([(ArchiveFormat::Gz, "gz"), (ArchiveFormat::Zst, "zst")]);
    for (format, ext) in formats {
        let tmp = TempDir::new().unwrap();
        write(
            tmp.path(),
            &[
                ("one.txt", b"one"),
                ("dir/a.txt", b"a"),
                ("dir/b.txt", b"b"),
                ("changed.txt", b"before"),
                ("x/same.txt", b"1"),
                ("y/same.txt", b"2"),
                ("holds/z.txt", b"z"),
            ],
        );
        let single = matches!(format, ArchiveFormat::Gz | ArchiveFormat::Zst);
        let names: &[&str] = if single {
            &["one.txt"]
        } else {
            &[
                "one.txt",
                "dir",
                "changed.txt",
                "x/same.txt",
                "y/same.txt",
                "holds",
            ]
        };
        let inputs: Vec<PathBuf> = names.iter().map(|n| tmp.path().join(n)).collect();
        // The archive lies in one of the packed folders.
        let archive = tmp.path().join(format!("holds/out.{ext}"));
        let sources = Sources::scan(&inputs, &archive).unwrap();
        let done = create(&options(&inputs, &archive, format)).unwrap();
        if !single {
            assert_eq!(done.warnings.len(), 1, "{ext}: {:?}", done.warnings);
            fs::write(tmp.path().join("changed.txt"), b"after!").unwrap();
        }
        let safe = packed(&sources, &archive).unwrap();
        let expected = if single { &inputs[..1] } else { &inputs[..2] };
        assert_eq!(safe, expected, "{ext}");
        fs::write(tmp.path().join("dir/late.txt"), b"late").unwrap();
        let safe = packed(&sources, &archive).unwrap();
        assert_eq!(safe, &inputs[..1], "{ext}");

        let mut data = fs::read(&archive).unwrap();
        data.truncate(data.len() / 2);
        fs::write(&archive, data).unwrap();
        assert!(packed(&sources, &archive).is_err(), "{ext}");
    }
}
