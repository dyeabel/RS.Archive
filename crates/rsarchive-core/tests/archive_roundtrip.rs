use rsarchive_core::{
    ArchiveFormat, CancelToken, CompressionLevel, CreateOptions, ExtractOptions, ExtractTarget, OnExisting,
    PreviewContent, ProgressTracker, ArchiveError, create_archive, extract_archive, list_archive,
    preview_entry, test_archive,
};
use std::fs;
use std::io::Write;
use tempfile::TempDir;

fn seed_sample_tree(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let sub = root.join("project").join("src");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("main.rs"), "fn main() {\n    println!(\"hello rsarchive\");\n}\n").unwrap();
    fs::write(
        root.join("project").join("config.json"),
        "{\"name\":\"rsarchive\",\"threads\":4}\n",
    )
    .unwrap();
    // Create a compressible ~128 KB payload
    let large = "RS.Archive multi-threaded compression benchmark line.\n".repeat(2500);
    fs::write(root.join("project").join("log.txt"), large).unwrap();
    vec![root.join("project")]
}

#[test]
fn zip_roundtrip_and_preview() {
    let tmp = TempDir::new().unwrap();
    let inputs = seed_sample_tree(tmp.path());
    let archive_path = tmp.path().join("bundle.zip");

    let tracker = ProgressTracker::noop("create");
    let cancel = CancelToken::new();
    let summary = create_archive(
        &CreateOptions {
            inputs,
            output_path: archive_path.clone(),
            format: ArchiveFormat::Zip,
            level: CompressionLevel::Normal,
            password: None,
            threads: 4,
            overwrite: false,
            part_size: None,
            dictionary: None,
            solid: false,
        },
        &tracker,
        &cancel,
    )
    .unwrap();
    assert_eq!(summary.files_processed, 3);

    let listing = list_archive(&archive_path, None).unwrap();
    assert_eq!(listing.format, ArchiveFormat::Zip);
    assert_eq!(listing.entry_count, 3);

    let preview = preview_entry(&archive_path, "project/src/main.rs", None).unwrap();
    match preview {
        PreviewContent::Text { text, language, .. } => {
            assert_eq!(language, "rust");
            assert!(text.contains("hello rsarchive"));
        }
        other => panic!("expected text preview, got {other:?}"),
    }

    let out_dir = tmp.path().join("extracted");
    let ex_summary = extract_archive(
        &ExtractOptions {
            archive_path: archive_path.clone(),
            target: ExtractTarget::Custom(out_dir.clone()),
            password: None,
            selected_entries: vec![],
            existing: OnExisting::Replace,
            max_output_bytes: None,
            names: Default::default(),
        },
        4,
        &ProgressTracker::noop("extract"),
        &cancel,
    )
    .unwrap();
    assert_eq!(ex_summary.files_processed, 3);
    assert!(out_dir.join("project/src/main.rs").exists());

    let test_res = test_archive(&archive_path, None, &ProgressTracker::noop("test"), &cancel).unwrap();
    assert!(test_res.ok);
    assert_eq!(test_res.files_tested, 3);
}

#[test]
fn zip_aes256_password_protection() {
    let tmp = TempDir::new().unwrap();
    let inputs = seed_sample_tree(tmp.path());
    let archive_path = tmp.path().join("secret.zip");
    let cancel = CancelToken::new();

    create_archive(
        &CreateOptions {
            inputs,
            output_path: archive_path.clone(),
            format: ArchiveFormat::Zip,
            level: CompressionLevel::Fast,
            password: Some("hunter2-aes256".to_owned()),
            threads: 2,
            overwrite: false,
            part_size: None,
            dictionary: None,
            solid: false,
        },
        &ProgressTracker::noop("create"),
        &cancel,
    )
    .unwrap();

    // Only the content is secret.
    let listing = list_archive(&archive_path, None).unwrap();
    let config = listing.entries.iter().find(|e| e.name == "config.json").unwrap();
    assert!(config.encrypted && config.modified.is_some());
    let real = fs::metadata(tmp.path().join("project/config.json")).unwrap().len();
    assert_eq!(config.size, real);

    let out_bad = tmp.path().join("bad");
    let err = extract_archive(
        &ExtractOptions {
            archive_path: archive_path.clone(),
            target: ExtractTarget::Custom(out_bad),
            password: Some("wrong-pw".to_owned()),
            selected_entries: vec![],
            existing: OnExisting::Replace,
            max_output_bytes: None,
            names: Default::default(),
        },
        2,
        &ProgressTracker::noop("extract"),
        &cancel,
    )
    .unwrap_err();
    assert!(matches!(
        err,
        ArchiveError::InvalidPassword | ArchiveError::PasswordRequired
    ));

    let out_ok = tmp.path().join("ok");
    let ok = extract_archive(
        &ExtractOptions {
            archive_path,
            target: ExtractTarget::Custom(out_ok.clone()),
            password: Some("hunter2-aes256".to_owned()),
            selected_entries: vec![],
            existing: OnExisting::Replace,
            max_output_bytes: None,
            names: Default::default(),
        },
        2,
        &ProgressTracker::noop("extract"),
        &cancel,
    )
    .unwrap();
    assert_eq!(ok.files_processed, 3);
    assert!(out_ok.join("project/config.json").exists());
}

#[test]
fn sevenz_encrypted_and_targz_and_zst_roundtrips() {
    let tmp = TempDir::new().unwrap();
    let inputs = seed_sample_tree(tmp.path());
    let cancel = CancelToken::new();

    // 7z with AES-256
    let sz_path = tmp.path().join("pack.7z");
    create_archive(
        &CreateOptions {
            inputs: inputs.clone(),
            output_path: sz_path.clone(),
            format: ArchiveFormat::SevenZ,
            level: CompressionLevel::Normal,
            password: Some("7z-secret".to_owned()),
            threads: 0,
            overwrite: false,
            part_size: None,
            dictionary: None,
            solid: false,
        },
        &ProgressTracker::noop("create"),
        &cancel,
    )
    .unwrap();

    let sz_out = tmp.path().join("sz_out");
    extract_archive(
        &ExtractOptions {
            archive_path: sz_path,
            target: ExtractTarget::Custom(sz_out.clone()),
            password: Some("7z-secret".to_owned()),
            selected_entries: vec![],
            existing: OnExisting::Replace,
            max_output_bytes: None,
            names: Default::default(),
        },
        0,
        &ProgressTracker::noop("extract"),
        &cancel,
    )
    .unwrap();
    assert!(sz_out.join("project/src/main.rs").exists());

    // .tar.gz
    let tgz_path = tmp.path().join("pack.tar.gz");
    create_archive(
        &CreateOptions {
            inputs,
            output_path: tgz_path.clone(),
            format: ArchiveFormat::TarGz,
            level: CompressionLevel::Maximum,
            password: None,
            threads: 0,
            overwrite: false,
            part_size: None,
            dictionary: None,
            solid: false,
        },
        &ProgressTracker::noop("create"),
        &cancel,
    )
    .unwrap();
    let tgz_out = tmp.path().join("tgz_out");
    extract_archive(
        &ExtractOptions {
            archive_path: tgz_path,
            target: ExtractTarget::Custom(tgz_out.clone()),
            password: None,
            selected_entries: vec![],
            existing: OnExisting::Replace,
            max_output_bytes: None,
            names: Default::default(),
        },
        0,
        &ProgressTracker::noop("extract"),
        &cancel,
    )
    .unwrap();
    assert!(tgz_out.join("project/log.txt").exists());

    // Single-file .zst
    let single_src = tmp.path().join("single.txt");
    fs::write(&single_src, "zstd frame content".repeat(200)).unwrap();
    let zst_path = tmp.path().join("single.txt.zst");
    create_archive(
        &CreateOptions {
            inputs: vec![single_src],
            output_path: zst_path.clone(),
            format: ArchiveFormat::Zst,
            level: CompressionLevel::Fast,
            password: None,
            threads: 2,
            overwrite: false,
            part_size: None,
            dictionary: None,
            solid: false,
        },
        &ProgressTracker::noop("create"),
        &cancel,
    )
    .unwrap();
    let zst_out = tmp.path().join("zst_out");
    extract_archive(
        &ExtractOptions {
            archive_path: zst_path,
            target: ExtractTarget::Custom(zst_out.clone()),
            password: None,
            selected_entries: vec![],
            existing: OnExisting::Replace,
            max_output_bytes: None,
            names: Default::default(),
        },
        2,
        &ProgressTracker::noop("extract"),
        &cancel,
    )
    .unwrap();
    assert!(zst_out.join("single.txt").exists());
}

#[test]
fn blocks_zip_slip_malicious_archive() {
    let tmp = TempDir::new().unwrap();
    let evil_zip = tmp.path().join("evil.zip");
    {
        let file = fs::File::create(&evil_zip).unwrap();
        let mut zw = zip::ZipWriter::new(file);
        zw.start_file("../escaped.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        zw.write_all(b"pwned").unwrap();
        zw.finish().unwrap();
    }

    let dest = tmp.path().join("sandbox");
    let cancel = CancelToken::new();
    let res = extract_archive(
        &ExtractOptions {
            archive_path: evil_zip,
            target: ExtractTarget::Custom(dest),
            password: None,
            selected_entries: vec![],
            existing: OnExisting::Replace,
            max_output_bytes: None,
            names: Default::default(),
        },
        2,
        &ProgressTracker::noop("extract"),
        &cancel,
    );

    assert!(matches!(res, Err(ArchiveError::UnsafePath { .. })));
    assert!(!tmp.path().join("escaped.txt").exists());
}

#[test]
fn cooperative_cancel_aborts_cleanly() {
    let tmp = TempDir::new().unwrap();
    let inputs = seed_sample_tree(tmp.path());
    let archive_path = tmp.path().join("cancel.zip");
    let cancel = CancelToken::new();
    cancel.cancel();

    let res = create_archive(
        &CreateOptions {
            inputs,
            output_path: archive_path,
            format: ArchiveFormat::Zip,
            level: CompressionLevel::Normal,
            password: None,
            threads: 2,
            overwrite: false,
            part_size: None,
            dictionary: None,
            solid: false,
        },
        &ProgressTracker::noop("create"),
        &cancel,
    );
    assert!(matches!(res, Err(ArchiveError::Cancelled)));
}

#[test]
fn pause_resume_and_eta_snapshot_work() {
    let cancel = CancelToken::new();
    let tracker = ProgressTracker::new("extract", 2, 1024 * 1024 * 10, |_| {});
    tracker.inc_bytes(1024 * 1024 * 2);
    let snap_active = tracker.snapshot();
    assert!(!snap_active.paused);

    cancel.pause();
    tracker.set_paused(true);
    assert!(cancel.is_paused());
    assert!(tracker.snapshot().paused);

    let c2 = cancel.clone();
    let h = std::thread::spawn(move || c2.wait_if_paused());
    std::thread::sleep(std::time::Duration::from_millis(60));
    cancel.resume();
    tracker.set_paused(false);
    assert!(h.join().unwrap().is_ok());
    assert!(!tracker.snapshot().paused);
}
