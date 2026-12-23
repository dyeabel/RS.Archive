//! Disk images, cabinets, and installers. The fixtures were made by the tools of Windows (IMAPI,
//! wimgapi, makecab, bsdtar) out of the same small tree, and are stored as .xz.

use rustyrar_core::{
    ArchiveFormat, CancelToken, ExtractOptions, ExtractTarget, OnExisting, OperationSummary,
    PreviewContent, ProgressTracker, RustyRarError, detect_format, extract_archive, list_archive,
    preview_entry, supports_edit, test_archive,
};
use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use tempfile::tempdir;

const README: u32 = 0x82f2_2588;
const CODE: u32 = 0x7536_e88c;
const LONG_NAME: &str = "Složka s mezerou/žluťoučký kůň s hodně dlouhým názvem.txt";

fn fixture(dir: &Path, name: &str) -> PathBuf {
    let packed = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(format!("{name}.xz"));
    let packed = fs::read(packed).unwrap();
    let mut data = Vec::new();
    lzma_rust2::XzReader::new(&packed[..], true).read_to_end(&mut data).unwrap();
    let path = dir.join(name);
    fs::write(&path, data).unwrap();
    path
}

fn extract(archive: &Path, to: &Path, selected: &[&str]) -> Result<OperationSummary, RustyRarError> {
    let opts = ExtractOptions {
        archive_path: archive.to_path_buf(),
        target: ExtractTarget::Custom(to.to_path_buf()),
        password: None,
        selected_entries: selected.iter().map(|s| (*s).to_owned()).collect(),
        existing: OnExisting::Fail,
        max_output_bytes: None,
        names: Default::default(),
    };
    extract_archive(&opts, 0, &ProgressTracker::noop("t"), &CancelToken::new())
}

fn test(archive: &Path) -> Result<u64, RustyRarError> {
    test_archive(archive, None, &ProgressTracker::noop("t"), &CancelToken::new()).map(|t| t.files_tested)
}

fn crc(path: &Path) -> u32 {
    crc32fast::hash(&fs::read(path).unwrap())
}

fn check_tree(root: &Path, long_name: &str) {
    assert_eq!(crc(&root.join("readme.txt")), README);
    assert_eq!(crc(&root.join("Složka s mezerou/hluboko/code.bin")), CODE);
    assert_eq!(fs::read(root.join(long_name)).unwrap(), b"ahoj\n");
    assert_eq!(fs::metadata(root.join("empty.bin")).unwrap().len(), 0);
    assert!(root.join("prázdná").is_dir());
}

#[test]
fn whole_trees_come_out_of_images() {
    for (name, format, images) in [
        ("joliet.iso", ArchiveFormat::Iso, 1),
        ("rockridge.iso", ArchiveFormat::Iso, 1),
        ("udf102.iso", ArchiveFormat::Iso, 1),
        ("udf250.iso", ArchiveFormat::Iso, 1),
        ("xpress.wim", ArchiveFormat::Wim, 1),
        ("lzx.wim", ArchiveFormat::Wim, 2),
    ] {
        let tmp = tempdir().unwrap();
        let archive = fixture(tmp.path(), name);
        assert_eq!(detect_format(&archive).unwrap(), format, "{name}");
        assert!(!supports_edit(format) && !format.supports_create());
        let list = list_archive(&archive, None).unwrap();
        let paths: Vec<_> = list.entries.iter().map(|e| &e.path).collect();
        assert_eq!(list.entry_count, 4 * images, "{name}: {paths:?}");
        // bsdtar on Windows knows only the letters of the Western code page.
        let long_name = match name {
            "rockridge.iso" => "Složka s mezerou/žlutoucký kun s hodne dlouhým názvem.txt",
            _ => LONG_NAME,
        };
        assert!(paths.iter().any(|p| p.ends_with(long_name)), "{name}: {paths:?}");
        assert_eq!(test(&archive).unwrap(), 4 * images as u64, "{name}");
        let out = tmp.path().join("out");
        let summary = extract(&archive, &out, &[]).unwrap();
        assert_eq!(summary.warnings, [""; 0], "{name}");
        if images == 1 {
            check_tree(&out, long_name);
        } else {
            check_tree(&out.join("1"), long_name);
            check_tree(&out.join("2"), long_name);
        }
        let top = if images == 1 { out.clone() } else { out.join("2") };
        let written = fs::metadata(top.join("readme.txt")).unwrap().modified().unwrap();
        let secs = written.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        assert_eq!(secs, 1_709_645_420, "{name}");
    }
}

#[test]
fn iso_without_extensions_has_short_names() {
    let tmp = tempdir().unwrap();
    let archive = fixture(tmp.path(), "plain.iso");
    extract(&archive, tmp.path(), &["README.TXT"]).unwrap();
    assert_eq!(crc(&tmp.path().join("README.TXT")), README);
    assert!(!tmp.path().join("EMPTY.BIN").exists());
}

#[test]
fn cabinets_are_read() {
    for name in ["mszip.cab", "lzx.cab"] {
        let tmp = tempdir().unwrap();
        let archive = fixture(tmp.path(), name);
        assert_eq!(detect_format(&archive).unwrap(), ArchiveFormat::Cab);
        let list = list_archive(&archive, None).unwrap();
        let code = list.entries.iter().find(|e| e.path == "sub/code.bin").unwrap();
        assert_eq!(code.modified.as_deref(), Some("2024-03-05 14:30:20"));
        assert_eq!(test(&archive).unwrap(), 3);
        // The last file alone, behind others in the same folder.
        let out = tmp.path().join("out");
        extract(&archive, &out, &["sub"]).unwrap();
        assert_eq!(crc(&out.join("sub/code.bin")), CODE);
        assert!(!out.join("readme.txt").exists());
        let PreviewContent::Text { text, .. } = preview_entry(&archive, "readme.txt", None).unwrap() else {
            panic!("no text");
        };
        assert!(text.contains("žluťoučký kůň"));
    }
}

#[test]
fn a_set_of_cabinets_is_one_archive() {
    let tmp = tempdir().unwrap();
    let first = fixture(tmp.path(), "set1.cab");
    let second = fixture(tmp.path(), "set2.cab");
    for (i, archive) in [&first, &second].into_iter().enumerate() {
        assert_eq!(list_archive(archive, None).unwrap().entry_count, 3);
        let out = tmp.path().join(i.to_string());
        extract(archive, &out, &[]).unwrap();
        assert_eq!(crc(&out.join("readme.txt")), README);
        assert_eq!(crc(&out.join("sub/code.bin")), CODE);
    }
    fs::remove_file(&second).unwrap();
    let error = list_archive(&first, None).unwrap_err().to_string();
    assert!(error.contains("set2.cab"), "{error}");
}

fn installer(dir: &Path) -> PathBuf {
    use msi::{Column, Insert, Package, PackageType, Value};
    let mut package = Package::create(PackageType::Installer, Cursor::new(Vec::new())).unwrap();
    let text = |name: &str| Column::build(name).nullable().string(255);
    let int = |name: &str| Column::build(name).nullable().int32();
    let key = |name: &str| Column::build(name).primary_key().id_string(72);
    let mut table = |name: &str, columns: Vec<Column>, rows: Vec<Vec<Value>>| {
        package.create_table(name, columns).unwrap();
        package.insert_rows(Insert::into(name).rows(rows)).unwrap();
    };
    let s = |v: &str| Value::Str(v.to_owned());
    table(
        "Directory",
        vec![key("Directory"), text("Directory_Parent"), text("DefaultDir")],
        vec![
            vec![s("TARGETDIR"), Value::Null, s("SourceDir")],
            vec![s("ProgramFilesFolder"), s("TARGETDIR"), s("PFiles|Program Files:.")],
            vec![s("APP"), s("ProgramFilesFolder"), s("APP~1|My Application")],
        ],
    );
    table(
        "Component",
        vec![key("Component"), text("Directory_")],
        vec![vec![s("C1"), s("APP")]],
    );
    table(
        "File",
        vec![key("File"), text("Component_"), text("FileName"), int("FileSize"), int("Sequence")],
        vec![
            vec![s("readme.txt"), s("C1"), s("READM~1.TXT|Read me first.txt"), Value::Int(3950), Value::Int(1)],
            vec![s("empty.bin"), s("C1"), s("empty.bin"), Value::Int(0), Value::Int(2)],
        ],
    );
    table(
        "Media",
        vec![Column::build("DiskId").primary_key().int16(), int("LastSequence"), text("Cabinet")],
        vec![vec![Value::Int(1), Value::Int(2), s("#files.cab")]],
    );
    let cab = fs::read(fixture(dir, "lzx.cab")).unwrap();
    package.write_stream("files.cab").unwrap().write_all(&cab).unwrap();
    let path = dir.join("setup.msi");
    fs::write(&path, package.into_inner().unwrap().into_inner()).unwrap();
    path
}

#[test]
fn installers_show_where_files_belong() {
    let tmp = tempdir().unwrap();
    let archive = installer(tmp.path());
    assert_eq!(detect_format(&archive).unwrap(), ArchiveFormat::Msi);
    let paths: Vec<String> = list_archive(&archive, None).unwrap().entries.into_iter().map(|e| e.path).collect();
    let readme = "Program Files/My Application/Read me first.txt";
    assert_eq!(paths, [readme, "Program Files/My Application/empty.bin"]);
    assert_eq!(test(&archive).unwrap(), 2);
    extract(&archive, tmp.path(), &[]).unwrap();
    assert_eq!(crc(&tmp.path().join(readme)), README);
    // A Word document is the same kind of file, but no installer.
    let document = tmp.path().join("old.doc");
    fs::copy(&archive, &document).unwrap();
    assert!(detect_format(&document).is_err());
}

#[test]
fn damaged_images_are_errors() {
    for name in [
        "joliet.iso", "rockridge.iso", "udf102.iso", "udf250.iso", "xpress.wim", "lzx.wim", "mszip.cab", "lzx.cab",
    ] {
        let tmp = tempdir().unwrap();
        let archive = fixture(tmp.path(), name);
        let good = fs::read(&archive).unwrap();
        // Some end with empty space that nobody would miss.
        let end = good.iter().rposition(|b| *b != 0).unwrap();
        for part in [3, 2] {
            fs::write(&archive, &good[..end / part]).unwrap();
            assert!(test(&archive).is_err(), "{name} cut to 1/{part}");
        }
        // Whatever a damaged byte leads to, it may not be a crash or an endless loop.
        let used: Vec<usize> = (0..good.len()).filter(|&i| good[i] != 0).collect();
        for round in 0..60 {
            let mut bad = good.clone();
            for k in 0..3 {
                let at = used[(round * 7919 + k * 104_729) % used.len()];
                bad[at] ^= 1 << (round % 8);
            }
            fs::write(&archive, &bad).unwrap();
            let _ = list_archive(&archive, None);
            let _ = test(&archive);
        }
    }
}
