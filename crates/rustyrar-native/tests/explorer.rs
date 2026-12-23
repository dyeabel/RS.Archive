#![cfg(windows)]
//! The menu of Windows Explorer, with the program registered for real.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Com::{CoTaskMemFree, IBindCtx};
use windows::Win32::System::Ole::OleInitialize;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_SFUIObject, CMF_NORMAL, CMINVOKECOMMANDINFO, IContextMenu, IContextMenu2, IShellItemArray,
    IsUserAnAdmin, SHCreateShellItemArrayFromIDLists, SHParseDisplayName,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DispatchMessageW, GetMenuItemCount, GetMenuItemID, GetMenuStringW, GetSubMenu,
    HMENU, MF_BYPOSITION, MSG, PM_REMOVE, PeekMessageW, SW_SHOWNORMAL, WM_INITMENUPOPUP,
};
use windows::core::{HSTRING, Interface, PCSTR};

const EXE: &str = env!("CARGO_BIN_EXE_rustyrar-desktop");

fn pump() {
    let mut message = MSG::default();
    unsafe {
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&message);
        }
    }
    std::thread::sleep(Duration::from_millis(20));
}

struct Menu {
    context: IContextMenu,
    menu: HMENU,
}

fn labels(menu: HMENU) -> Vec<String> {
    let count = unsafe { GetMenuItemCount(Some(menu)) };
    let label = |i| {
        let mut text = [0u16; 200];
        let n = unsafe { GetMenuStringW(menu, i as u32, Some(&mut text), MF_BYPOSITION) };
        String::from_utf16_lossy(&text[..n as usize]).replace('&', "")
    };
    (0..count).map(label).collect()
}

impl Menu {
    /// What Explorer shows for these selected items.
    fn of(paths: &[PathBuf]) -> Self {
        unsafe {
            let ids: Vec<*const ITEMIDLIST> = paths
                .iter()
                .map(|p| {
                    let mut id = std::ptr::null_mut();
                    SHParseDisplayName(&HSTRING::from(p.as_path()), None, &mut id, 0, None).unwrap();
                    id.cast_const()
                })
                .collect();
            let items: IShellItemArray = SHCreateShellItemArrayFromIDLists(&ids).unwrap();
            ids.iter().for_each(|id| CoTaskMemFree(Some(id.cast())));
            let context: IContextMenu =
                items.BindToHandler(None::<&IBindCtx>, &BHID_SFUIObject).unwrap();
            let menu = CreatePopupMenu().unwrap();
            context.QueryContextMenu(menu, 0, 1, 0x7fff, CMF_NORMAL).ok().unwrap();
            Self { context, menu }
        }
    }

    /// The commands of RustyRAR with their numbers.
    fn commands(&self) -> Vec<(String, u32)> {
        let places: Vec<_> = labels(self.menu)
            .into_iter()
            .enumerate()
            .filter(|(_, l)| l == "RustyRAR")
            .collect();
        assert_eq!(places.len(), 1, "one submenu in {:?}", labels(self.menu));
        let place = places[0].0 as i32;
        unsafe {
            let menu = GetSubMenu(self.menu, place);
            // Explorer fills a submenu when it opens.
            let context: IContextMenu2 = self.context.cast().unwrap();
            let _ = context.HandleMenuMsg(WM_INITMENUPOPUP, WPARAM(menu.0 as usize), LPARAM(place as isize));
            let ids = (0..).map(|i| GetMenuItemID(menu, i));
            labels(menu).into_iter().zip(ids).collect()
        }
    }

    fn click(&self, label: &str) {
        let commands = self.commands();
        let (_, id) = commands.iter().find(|(l, _)| l == label).unwrap();
        let info = CMINVOKECOMMANDINFO {
            cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
            lpVerb: PCSTR((id - 1) as usize as *const u8),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        unsafe { self.context.InvokeCommand(&info) }.unwrap();
    }
}

fn here(dir: &Path) -> String {
    let names = fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name());
    format!(": {:?}", names.collect::<Vec<_>>())
}

fn wait_for(dir: &Path, what: &str, done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(15), "{what} did not happen{}", here(dir));
        pump();
    }
}

fn names(archive: &Path) -> Vec<String> {
    let listing = rustyrar_core::list_archive(archive, None);
    let mut names: Vec<_> = listing.map_or(Vec::new(), |l| l.entries.into_iter().map(|e| e.path).collect());
    names.sort();
    names
}

/// Windows ignores the COM classes of a user in programs that run as administrator. Explorer never
/// does, but the machines of GitHub do, so this repeats the test with the rights of Explorer.
fn run_as_explorer(test: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let [script, log, code] = ["run.cmd", "log.txt", "code.txt"].map(|n| tmp.path().join(n));
    let exe = std::env::current_exe().unwrap();
    let text = format!(
        "@set RUSTYRAR_NO_ADMIN=1\r\n@\"{}\" {test} --exact --include-ignored > \"{}\" 2>&1\r\n@echo %errorlevel% > \"{}\"\r\n",
        exe.display(),
        log.display(),
        code.display(),
    );
    fs::write(&script, text).unwrap();
    let started = Command::new("runas")
        .arg("/trustlevel:0x20000")
        .arg(format!("cmd /c {}", script.display()))
        .status()
        .unwrap();
    assert!(started.success());
    let end = Instant::now() + Duration::from_secs(120);
    let result = loop {
        match fs::read_to_string(&code) {
            Ok(text) if text.ends_with('\n') => break text,
            _ => assert!(Instant::now() < end, "no result: {:?}", fs::read_to_string(&log)),
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(result.trim(), "0", "{}", fs::read_to_string(&log).unwrap_or_default());
}

/// Changes the Explorer menu of the current user, so it runs only on request (and in CI).
#[test]
#[ignore]
fn a_selection_becomes_one_archive() {
    if unsafe { IsUserAnAdmin() }.as_bool() {
        assert!(std::env::var_os("RUSTYRAR_NO_ADMIN").is_none(), "still an administrator");
        return run_as_explorer("a_selection_becomes_one_archive");
    }
    let register = |flag| assert!(Command::new(EXE).arg(flag).status().unwrap().success());
    register("--register");
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("My files");
    fs::create_dir_all(dir.join("sub")).unwrap();
    for (name, text) in [("a.txt", "alpha"), ("ž b.docx", "beta"), ("sub/c.txt", "gamma")] {
        fs::write(dir.join(name), text).unwrap();
    }
    let files_here = || fs::read_dir(&dir).unwrap().count();
    unsafe { OleInitialize(None).unwrap() };

    let selection = ["a.txt", "ž b.docx", "sub"].map(|n| dir.join(n));
    let menu = Menu::of(&selection);
    let shown: Vec<String> = menu.commands().into_iter().map(|(l, _)| l).collect();
    assert_eq!(
        shown,
        ["Add to Archive...", "Add to .7z Archive", "Add to .zip Archive", "CRC-32 and SHA-256"]
    );
    menu.click("Add to .zip Archive");
    let all = ["a.txt", "sub", "sub/c.txt", "ž b.docx"];
    let archive = dir.join("My files.zip");
    wait_for(&dir, "packing", || names(&archive) == all);
    menu.click("Add to .7z Archive");
    let second = dir.join("My files.7z");
    wait_for(&dir, "packing", || names(&second) == all);
    assert_eq!(files_here(), 5, "nothing but one archive for each click");

    // Two archives, extracted by one command.
    let menu = Menu::of(&[archive, second]);
    assert_eq!(menu.commands().len(), 9);
    fs::rename(dir.join("My files.7z"), dir.join("Other.7z")).unwrap();
    let menu = Menu::of(&[dir.join("My files.zip"), dir.join("Other.7z")]);
    menu.click("Extract to Folder");
    for folder in ["My files", "Other"] {
        let file = dir.join(folder).join("sub/c.txt");
        wait_for(&dir, "extracting", || fs::read(&file).is_ok_and(|d| d == b"gamma"));
    }
    // Windows hides plain commands when more than 15 files are selected.
    let many = tmp.path().join("many");
    fs::create_dir(&many).unwrap();
    let files: Vec<_> = (0..60).map(|n| many.join(format!("{n}.txt"))).collect();
    files.iter().for_each(|f| fs::write(f, "x").unwrap());
    Menu::of(&files).click("Add to .zip Archive");
    wait_for(&many, "packing", || names(&many.join("many.zip")).len() == 60);
    // The windows close by themselves, and nothing holds the folder any more.
    std::thread::sleep(Duration::from_secs(2));
    register("--unregister");
    let left = Menu::of(&selection);
    assert!(!labels(left.menu).iter().any(|l| l == "RustyRAR"));
}
