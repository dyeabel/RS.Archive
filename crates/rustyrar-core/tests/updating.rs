//! Bringing archives up to date, compression settings, and names in old ZIP archives.

use rustyrar_core::{
    AddMode, ArchiveEdit, ArchiveFormat, CancelToken, CompressionLevel, CreateOptions, EditOptions,
    ExtractOptions, ExtractTarget, NameEncoding, OnExisting, OperationSummary, ProgressTracker,
    RustyRarError, create_archive, edit_archive, extract_archive, list_archive, list_archive_with,
    test_archive,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tempfile::tempdir;

fn options(inputs: &[PathBuf], output: &Path, format: ArchiveFormat) -> CreateOptions {
    CreateOptions {
        inputs: inputs.to_vec(),
        output_path: output.to_path_buf(),
        format,
        level: CompressionLevel::Normal,
        password: None,
        threads: 0,
        overwrite: false,
        part_size: None,
        dictionary: None,
        solid: false,
    }
}

fn create(opts: &CreateOptions) -> OperationSummary {
    create_archive(opts, &ProgressTracker::noop("t"), &CancelToken::new()).unwrap()
}

fn update(archive: &Path, input: &Path, folder: &str, mode: AddMode) -> Result<u64, RustyRarError> {
    let opts = EditOptions {
        archive_path: archive.to_path_buf(),
        password: None,
        names: NameEncoding::Auto,
        edit: ArchiveEdit::Add {
            inputs: vec![input.to_path_buf()],
            folder: folder.to_owned(),
            level: CompressionLevel::Normal,
            mode,
        },
    };
    edit_archive(&opts, &ProgressTracker::noop("t"), &CancelToken::new()).map(|s| s.files_processed)
}

fn extract(archive: &Path, to: &Path, names: NameEncoding) {
    let opts = ExtractOptions {
        archive_path: archive.to_path_buf(),
        target: ExtractTarget::Custom(to.to_path_buf()),
        password: None,
        selected_entries: vec![],
        existing: OnExisting::Fail,
        max_output_bytes: None,
        names,
    };
    extract_archive(&opts, 0, &ProgressTracker::noop("t"), &CancelToken::new()).unwrap();
}

fn write(path: &Path, text: &str, age: u64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
    let time = SystemTime::now() - Duration::from_secs(age);
    fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
}

fn files(archive: &Path) -> Vec<String> {
    let entries = list_archive(archive, None).unwrap().entries;
    let mut files: Vec<String> = entries.into_iter().filter(|e| !e.is_dir).map(|e| e.path).collect();
    files.sort();
    files
}

#[test]
fn updates_write_only_what_changed() {
    for (format, ext) in [
        (ArchiveFormat::Zip, "zip"),
        (ArchiveFormat::SevenZ, "7z"),
        (ArchiveFormat::Tar, "tar"),
        (ArchiveFormat::TarXz, "tar.xz"),
    ] {
        for folder in ["", "backup/old"] {
            let tmp = tempdir().unwrap();
            let docs = tmp.path().join("docs");
            for name in ["same.txt", "changed.txt", "longer.txt", "sub/gone.txt"] {
                write(&docs.join(name), "first", 5000);
            }
            write(&tmp.path().join("other.txt"), "other", 5000);
            let archive = tmp.path().join(format!("a.{ext}"));
            create(&options(&[tmp.path().join("other.txt")], &archive, format));
            let at = |name: &str| match folder {
                "" => name.to_owned(),
                folder => format!("{folder}/{name}"),
            };
            assert_eq!(update(&archive, &docs, folder, AddMode::Update).unwrap(), 4, "{ext}");

            // Nothing new: the archive is not even written again.
            let before = fs::metadata(&archive).unwrap().modified().unwrap();
            for mode in [AddMode::Update, AddMode::Freshen, AddMode::Sync] {
                assert_eq!(update(&archive, &docs, folder, mode).unwrap(), 0, "{ext} {mode:?}");
            }
            assert_eq!(fs::metadata(&archive).unwrap().modified().unwrap(), before);

            write(&docs.join("changed.txt"), "later", 1000);
            write(&docs.join("longer.txt"), "longer than before", 9000);
            write(&docs.join("new.txt"), "new", 1000);
            fs::remove_file(docs.join("sub/gone.txt")).unwrap();
            assert_eq!(update(&archive, &docs, folder, AddMode::Freshen).unwrap(), 2, "{ext}");
            assert!(!files(&archive).contains(&at("docs/new.txt")));
            assert_eq!(update(&archive, &docs, folder, AddMode::Update).unwrap(), 1, "{ext}");
            assert!(files(&archive).contains(&at("docs/sub/gone.txt")));

            // An older version came back. Only an exact copy cares.
            write(&docs.join("changed.txt"), "older", 9000);
            assert_eq!(update(&archive, &docs, folder, AddMode::Update).unwrap(), 0, "{ext}");
            assert_eq!(update(&archive, &docs, folder, AddMode::Sync).unwrap(), 2, "{ext}");
            let mut expected = vec![
                at("docs/changed.txt"),
                at("docs/longer.txt"),
                at("docs/new.txt"),
                at("docs/same.txt"),
                "other.txt".to_owned(),
            ];
            expected.sort();
            assert_eq!(files(&archive), expected, "{ext}");
            let out = tmp.path().join("out");
            extract(&archive, &out, NameEncoding::Auto);
            assert_eq!(fs::read_to_string(out.join(at("docs/changed.txt"))).unwrap(), "older");
            assert_eq!(fs::read_to_string(out.join(at("docs/longer.txt"))).unwrap(), "longer than before");
        }
    }
}

#[test]
fn solid_archives_are_smaller_and_complete() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("many");
    for i in 0..300 {
        let text = format!("File {i}\n{}", "The same introduction in each of the files.\n".repeat(3));
        write(&dir.join(format!("{}/{i}.{}", i % 7, ["txt", "md"][i % 2])), &text, 5000);
    }
    write(&dir.join("empty.txt"), "", 5000);
    let pack = |name: &str, solid, password: Option<&str>| {
        let path = tmp.path().join(name);
        let mut opts = options(&[dir.clone()], &path, ArchiveFormat::SevenZ);
        opts.solid = solid;
        opts.password = password.map(str::to_owned);
        opts.dictionary = Some(16 << 20);
        assert_eq!(create(&opts).files_processed, 301);
        (fs::metadata(&path).unwrap().len(), path)
    };
    let (plain, _) = pack("plain.7z", false, None);
    let (solid, path) = pack("solid.7z", true, None);
    assert!(solid * 2 < plain, "{solid} against {plain}");
    let out = tmp.path().join("out");
    extract(&path, &out, NameEncoding::Auto);
    for i in 0..300 {
        let name = format!("{}/{i}.{}", i % 7, ["txt", "md"][i % 2]);
        assert_eq!(fs::read(out.join("many").join(&name)).unwrap(), fs::read(dir.join(&name)).unwrap());
    }
    assert!(out.join("many/empty.txt").is_file());
    // Changing a file in a solid archive leaves the others whole.
    write(&dir.join("0/0.txt"), "changed", 10);
    assert_eq!(update(&path, &dir, "", AddMode::Update).unwrap(), 1);
    let (_, locked) = pack("locked.7z", true, Some("heslo"));
    for (path, password) in [(&path, None), (&locked, Some("heslo"))] {
        let tested = test_archive(path, password, &ProgressTracker::noop("t"), &CancelToken::new());
        assert_eq!(tested.unwrap().files_tested, 301);
    }
}

#[test]
fn a_larger_dictionary_finds_more() {
    let tmp = tempdir().unwrap();
    // The second half repeats the first one, 3 MB back.
    let mut x = 1u32;
    let half: Vec<u8> = (0..3 << 20)
        .map(|_| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (x >> 16) as u8
        })
        .collect();
    let input = tmp.path().join("data.bin");
    fs::write(&input, [&half[..], &half[..]].concat()).unwrap();
    for (format, ext) in [
        (ArchiveFormat::SevenZ, "7z"),
        (ArchiveFormat::Xz, "xz"),
        (ArchiveFormat::Zst, "zst"),
    ] {
        let size = |dictionary: u32| {
            let path = tmp.path().join(format!("{dictionary}.{ext}"));
            let mut opts = options(&[input.clone()], &path, format);
            opts.level = CompressionLevel::Fast;
            opts.dictionary = Some(dictionary);
            create(&opts);
            test_archive(&path, None, &ProgressTracker::noop("t"), &CancelToken::new()).unwrap();
            fs::metadata(&path).unwrap().len()
        };
        let (small, large) = (size(1 << 20), size(64 << 20));
        assert!(small > 6 << 20 && large < 4 << 20, "{ext}: {small} and {large}");
    }
}

/// A ZIP archive with stored names, and without the mark of UTF-8.
fn old_zip(path: &Path, names: &[&[u8]]) {
    let (mut data, mut directory) = (Vec::new(), Vec::new());
    for name in names {
        let offset = (data.len() as u32).to_le_bytes();
        let mut common = Vec::new();
        for field in [20u16, 0, 0, 0x6000, 0x5865] {
            common.extend(field.to_le_bytes());
        }
        common.extend(crc32fast::hash(b"ahoj").to_le_bytes());
        common.extend([4u32.to_le_bytes(), 4u32.to_le_bytes()].concat());
        common.extend((name.len() as u16).to_le_bytes());
        common.extend([0, 0]);
        data.extend([b"PK\x03\x04", &common[..], name, b"ahoj"].concat());
        directory.extend([b"PK\x01\x02\x14\x00", &common[..], &[0; 10], &offset, name].concat());
    }
    let (start, count) = (data.len() as u32, names.len() as u16);
    data.extend(&directory);
    data.extend(b"PK\x05\x06\0\0\0\0");
    data.extend([count.to_le_bytes(), count.to_le_bytes()].concat());
    data.extend([(directory.len() as u32).to_le_bytes(), start.to_le_bytes()].concat());
    data.extend([0, 0]);
    fs::write(path, data).unwrap();
}

#[test]
fn names_of_old_archives_are_readable() {
    // "Příliš/žluťoučký.txt" and "kůň.txt" as DOS programs in Czechia wrote them.
    let names: [&[u8]; 3] = [b"P\xFD\xA1li\xE7/\xA7lu\x9Cou\x9Fk\xEC.txt", b"k\x85\xE5.txt", b"plain.txt"];
    let czech = ["Příliš/žluťoučký.txt", "kůň.txt", "plain.txt"];
    let tmp = tempdir().unwrap();
    let archive = tmp.path().join("old.zip");
    old_zip(&archive, &names);
    let listed = |encoding| -> Vec<String> {
        let list = list_archive_with(&archive, None, encoding).unwrap();
        list.entries.into_iter().map(|e| e.path).collect()
    };
    assert_eq!(listed(NameEncoding::Auto), czech);
    assert_eq!(listed(NameEncoding::Cp852), czech);
    assert_eq!(listed(NameEncoding::Cp437)[1], "kàσ.txt");
    extract(&archive, &tmp.path().join("out"), NameEncoding::Auto);
    assert_eq!(fs::read(tmp.path().join("out").join(czech[0])).unwrap(), b"ahoj");

    // Changing the archive stores the names in a way that needs no guessing.
    write(&tmp.path().join("new.txt"), "new", 0);
    update(&archive, &tmp.path().join("new.txt"), "", AddMode::Fail).unwrap();
    assert_eq!(listed(NameEncoding::Cp437)[..3], czech);
    assert_eq!(listed(NameEncoding::Auto).len(), 4);
}
