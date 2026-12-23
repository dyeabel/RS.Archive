#![cfg(target_os = "linux")]

use std::fs;
use std::process::Command;
use std::time::{Duration, Instant};

// The small window closes by itself when everything went well.
fn run_until(command: &mut Command, complete: impl Fn() -> bool) {
    let mut child = command.spawn().expect("launch RS.Archive");
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(15) {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success() && complete(), "{command:?} ended with {status}");
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    panic!("{command:?} did not close");
}

#[test]
#[ignore = "requires a Wayland or X11 display"]
fn quick_archive_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("café file.txt");
    let archive = dir.path().join("my archive.zip");
    let output = dir.path().join("my archive/café file.txt");
    let data = b"RS.Archive Linux";
    fs::write(&input, data).unwrap();

    let desktop = || Command::new(env!("CARGO_BIN_EXE_rsarchive-desktop"));
    run_until(desktop().arg("create").arg(&archive).arg(&input), || {
        rsarchive_core::list_archive(&archive, None).is_ok()
    });
    run_until(
        desktop().args(["extract", "--to-folder"]).arg(&archive),
        || fs::read(&output).is_ok_and(|bytes| bytes == data),
    );
}
