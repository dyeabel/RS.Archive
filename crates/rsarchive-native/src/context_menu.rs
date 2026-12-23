//! Per-user Explorer integration: right-click commands and the list of file types that Windows
//! offers RS.Archive for. Everything is under HKEY_CURRENT_USER and can be removed again.

use std::io;
use std::path::PathBuf;
use crate::verbs::{COMMANDS, Command, SERVER, class_id};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};

/// Windows installs from .msi files, so they only get the menu.
const MSI: &str = ".msi";
const EXTS: [&str; 17] = [
    ".zip", ".rar", ".7z", ".tar", ".gz", ".tgz", ".zst", ".tzst", ".xz", ".txz", ".bz2", ".tbz2",
    ".iso", ".cab", ".wim", ".001", MSI,
];
const APP: &str = r"Software\Classes\Applications\rsarchive-desktop.exe";
const PROG_ID: &str = "RSArchive.File";
const CAPABILITIES: &str = r"Software\RS.Archive\Capabilities";
/// The submenu of commands: for every file and folder, and a longer one for archives.
const MENU: &str = "RS.Archive";
const ALL_FILES: &str = r"Software\Classes\AllFilesystemObjects\shell";
/// Commands of version 0.4 and older, which ran once for each selected file.
const OLD_COMPRESS: [&str; 2] = [
    r"Software\Classes\*\shell\RustyRAR.Compress",
    r"Software\Classes\Directory\shell\RustyRAR.Compress",
];
const OLD_VERBS: [&str; 4] = ["RustyRAR.Open", "RustyRAR.ExtractHere", "RustyRAR.ExtractFolder", OLD_NAME];
/// The program's name up to version 0.5, with everything it registered.
const OLD_NAME: &str = "RustyRAR";
const OLD_APP: &str = r"Software\Classes\Applications\rustyrar-desktop.exe";
const OLD_PROG_ID: &str = "RustyRAR.Archive";

fn archive_shell(ext: &str) -> String {
    format!(r"Software\Classes\SystemFileAssociations\{ext}\shell")
}

fn class_key(command: &Command) -> String {
    format!(r"Software\Classes\CLSID\{}", class_text(command))
}

fn class_text(command: &Command) -> String {
    let class = class_id(command.name).expect("listed commands have a class");
    format!("{{{class:?}}}")
}

fn hkcu() -> RegKey {
    RegKey::predef(HKEY_CURRENT_USER)
}

fn set(root: &RegKey, key: &str, name: &str, value: &str) -> io::Result<()> {
    root.create_subkey(key)?.0.set_value(name, &value)
}

fn remove(root: &RegKey, key: &str) -> io::Result<()> {
    match root.delete_subkey_all(key) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn remove_value(root: &RegKey, key: &str, name: &str) -> io::Result<()> {
    match root
        .open_subkey_with_flags(key, KEY_SET_VALUE)
        .and_then(|k| k.delete_value(name))
    {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn add_submenu(root: &RegKey, shell: &str, exe: &str, archives: bool) -> io::Result<()> {
    let menu = format!(r"{shell}\{MENU}");
    set(root, &menu, "MUIVerb", "RS.Archive")?;
    set(root, &menu, "Icon", &format!("{exe},0"))?;
    // Empty: the commands are in the `shell` key below.
    set(root, &menu, "SubCommands", "")?;
    set(root, &menu, "MultiSelectModel", "Player")?;
    for (n, command) in COMMANDS.iter().enumerate().filter(|(_, c)| archives || !c.archives) {
        // Windows sorts them by the name of the key.
        let key = format!(r"{menu}\shell\{n:02}.{}", command.name);
        set(root, &key, "MUIVerb", command.label)?;
        set(root, &key, "MultiSelectModel", "Player")?;
        set(root, &format!(r"{key}\command"), "DelegateExecute", &class_text(command))?;
    }
    Ok(())
}

fn add_menu(root: &RegKey, exe: &str) -> io::Result<()> {
    remove_menu(root)?;
    for command in &COMMANDS {
        let class = class_key(command);
        set(root, &class, "", &format!("RS.Archive: {}", command.label))?;
        let server = format!(r#""{exe}" {SERVER} {}"#, command.name);
        set(root, &format!(r"{class}\LocalServer32"), "", &server)?;
    }
    add_submenu(root, ALL_FILES, exe, false)?;
    // The "Open with..." dialog
    set(root, APP, "FriendlyAppName", "RS.Archive")?;
    set(root, &format!(r"{APP}\DefaultIcon"), "", &format!("{exe},0"))?;
    set(root, &format!(r"{APP}\shell\open\command"), "", &format!(r#""{exe}" "%1""#))?;
    for ext in EXTS {
        set(root, &format!(r"{APP}\SupportedTypes"), ext, "")?;
        add_submenu(root, &archive_shell(ext), exe, true)?;
    }
    Ok(())
}

fn remove_menu(root: &RegKey) -> io::Result<()> {
    for key in OLD_COMPRESS.into_iter().chain([APP, OLD_APP]) {
        remove(root, key)?;
    }
    for name in [MENU, OLD_NAME] {
        remove(root, &format!(r"{ALL_FILES}\{name}"))?;
    }
    for ext in EXTS {
        for key in OLD_VERBS.into_iter().chain([MENU]) {
            remove(root, &format!(r"{}\{key}", archive_shell(ext)))?;
        }
    }
    for command in &COMMANDS {
        remove(root, &class_key(command))?;
    }
    Ok(())
}

/// Windows lists RS.Archive in Default apps and "Open with". Only the user can pick the default.
fn add_file_types(root: &RegKey, exe: &str) -> io::Result<()> {
    let class = |id: &str| format!(r"Software\Classes\{id}");
    let renamed = root.open_subkey(class(OLD_PROG_ID)).is_ok();
    if renamed {
        remove_old_file_types(root)?;
    }
    // Types that the user opens with the old name by default stay with it, and it starts this program.
    for id in [PROG_ID].into_iter().chain(renamed.then_some(OLD_PROG_ID)) {
        let class = class(id);
        set(root, &class, "", "Archive")?;
        set(root, &format!(r"{class}\DefaultIcon"), "", &format!("{exe},0"))?;
        set(root, &format!(r"{class}\shell\open\command"), "", &format!(r#""{exe}" "%1""#))?;
    }
    set(root, CAPABILITIES, "ApplicationName", "RS.Archive")?;
    set(root, CAPABILITIES, "ApplicationDescription", "Opens, creates, and changes archives")?;
    set(root, CAPABILITIES, "ApplicationIcon", &format!("{exe},0"))?;
    for ext in EXTS {
        if ext == MSI {
            continue;
        }
        set(root, &format!(r"{CAPABILITIES}\FileAssociations"), ext, PROG_ID)?;
        set(root, &format!(r"Software\Classes\{ext}\OpenWithProgids"), PROG_ID, "")?;
    }
    set(root, r"Software\RegisteredApplications", "RS.Archive", CAPABILITIES)
}

fn remove_old_file_types(root: &RegKey) -> io::Result<()> {
    remove_value(root, r"Software\RegisteredApplications", OLD_NAME)?;
    for ext in EXTS {
        remove_value(root, &format!(r"Software\Classes\{ext}\OpenWithProgids"), OLD_PROG_ID)?;
    }
    remove(root, &format!(r"Software\{OLD_NAME}"))
}

fn remove_file_types(root: &RegKey) -> io::Result<()> {
    remove_old_file_types(root)?;
    remove(root, &format!(r"Software\Classes\{OLD_PROG_ID}"))?;
    remove_value(root, r"Software\RegisteredApplications", "RS.Archive")?;
    for ext in EXTS {
        remove_value(root, &format!(r"Software\Classes\{ext}\OpenWithProgids"), PROG_ID)?;
    }
    remove(root, r"Software\RS.Archive")?;
    remove(root, &format!(r"Software\Classes\{PROG_ID}"))
}

fn current_exe() -> Result<String, String> {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|e| format!("unable to resolve current executable: {e}"))
}

fn finish(result: io::Result<()>) -> Result<(), String> {
    use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
    // SAFETY: this event takes no items.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    result.map_err(|e| format!("registry error: {e}"))
}

pub fn menu_enabled() -> bool {
    hkcu().open_subkey(format!(r"{ALL_FILES}\{MENU}")).is_ok() || hkcu().open_subkey(OLD_COMPRESS[0]).is_ok()
}

pub fn file_types_enabled() -> bool {
    hkcu().open_subkey(CAPABILITIES).is_ok()
}

pub fn set_menu(enable: bool) -> Result<(), String> {
    let exe = current_exe()?;
    finish(if enable {
        add_menu(&hkcu(), &exe)
    } else {
        remove_menu(&hkcu())
    })
}

pub fn set_file_types(enable: bool) -> Result<(), String> {
    let exe = current_exe()?;
    finish(if enable {
        add_file_types(&hkcu(), &exe)
    } else {
        remove_file_types(&hkcu())
    })
}

/// The program that a registered command starts.
fn registered_exe(root: &RegKey, key: &str) -> Option<PathBuf> {
    let command: String = root.open_subkey(key).ok()?.get_value("").ok()?;
    let exe = command.strip_prefix('"')?.split('"').next()?;
    Some(PathBuf::from(exe))
}

/// A portable copy may have been moved: point its commands to where it is now. Commands of
/// another copy that still exists stay as they are. This copy brings its own up to date after an
/// update that knows more commands or file types.
pub fn repair() {
    let exe_of = |key: &str| registered_exe(&hkcu(), key);
    let gone = |key: &str| exe_of(key).is_some_and(|exe| !exe.exists());
    let old = exe_of(&format!(r"{}\command", OLD_COMPRESS[0]));
    let own = std::env::current_exe().ok();
    let missing = |key: String| hkcu().open_subkey(key).is_err();
    let outdated = |key: &str, news: String| exe_of(key).is_some_and(|exe| Some(&exe) == own.as_ref()) && missing(news);
    let server = format!(r"{}\LocalServer32", class_key(&COMMANDS[0]));
    let open = format!(r"Software\Classes\{PROG_ID}\shell\open\command");
    let old_open = format!(r"Software\Classes\{OLD_PROG_ID}\shell\open\command");
    let class = format!(r"Software\Classes\{PROG_ID}");
    if gone(&server)
        || outdated(&server, format!(r"{}\{MENU}", archive_shell(".iso")))
        || old.is_some_and(|exe| !exe.exists() || Some(&exe) == own.as_ref())
    {
        let _ = set_menu(true);
    }
    if gone(&open)
        || gone(&old_open)
        || outdated(&open, r"Software\Classes\.iso\OpenWithProgids".to_owned())
        || outdated(&old_open, class)
    {
        let _ = set_file_types(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Works in a scratch key instead of the real associations.
    #[test]
    fn everything_registered_is_removed_again() {
        let name = format!(r"Software\RS.Archive-test-{}", std::process::id());
        let (root, _) = hkcu().create_subkey(&name).unwrap();
        let foreign = r"Software\Classes\.zip\OpenWithProgids";
        set(&root, foreign, "Other.App", "").unwrap();
        let exe = r"C:\Program Files\R\rsarchive-desktop.exe";
        add_menu(&root, exe).unwrap();
        add_file_types(&root, exe).unwrap();

        let open = format!(r"Software\Classes\{PROG_ID}\shell\open\command");
        assert_eq!(registered_exe(&root, &open), Some(PathBuf::from(exe)));
        let value = |key: &str, name: &str| -> String {
            root.open_subkey(key).unwrap().get_value(name).unwrap()
        };
        let command = format!(r"{ALL_FILES}\RS.Archive\shell\07.add-zip\command");
        let class = value(&command, "DelegateExecute");
        assert_eq!(
            value(&format!(r"Software\Classes\CLSID\{class}\LocalServer32"), ""),
            format!(r#""{exe}" --explorer-command add-zip"#)
        );
        let count = |shell: &str| {
            let key = root.open_subkey(format!(r"{shell}\RS.Archive\shell")).unwrap();
            key.enum_keys().count()
        };
        assert_eq!((count(ALL_FILES), count(&archive_shell(".7z"))), (4, 9));
        // What version 0.4 registered goes away too.
        for key in OLD_COMPRESS {
            set(&root, &format!(r"{key}\command"), "", "old").unwrap();
        }
        set(&root, &format!(r"{}\{}", archive_shell(".zip"), OLD_VERBS[1]), "", "old").unwrap();

        // The program was RustyRAR: only the class that a default choice may name stays.
        let old_open = format!(r"Software\Classes\{OLD_PROG_ID}\shell\open\command");
        set(&root, &old_open, "", "old").unwrap();
        set(&root, &format!(r"Software\{OLD_NAME}\Capabilities"), "ApplicationName", OLD_NAME).unwrap();
        set(&root, &format!(r"{ALL_FILES}\{OLD_NAME}"), "MUIVerb", OLD_NAME).unwrap();
        add_menu(&root, exe).unwrap();
        add_file_types(&root, exe).unwrap();
        assert_eq!(registered_exe(&root, &old_open), Some(exe.into()));
        for key in [format!(r"Software\{OLD_NAME}"), format!(r"{ALL_FILES}\{OLD_NAME}")] {
            assert!(root.open_subkey(&key).is_err(), "{key}");
        }

        remove_menu(&root).unwrap();
        remove_file_types(&root).unwrap();
        remove_file_types(&root).unwrap(); // nothing left to remove
        let mut left = Vec::new();
        collect(&root, "", &mut left);
        hkcu().delete_subkey_all(&name).unwrap();
        assert_eq!(left, [format!(r"\{foreign}:Other.App")]);
    }

    fn collect(key: &RegKey, path: &str, out: &mut Vec<String>) {
        out.extend(key.enum_values().map(|v| format!("{path}:{}", v.unwrap().0)));
        for sub in key.enum_keys().map(Result::unwrap) {
            collect(&key.open_subkey(&sub).unwrap(), &format!(r"{path}\{sub}"), out);
        }
    }
}
