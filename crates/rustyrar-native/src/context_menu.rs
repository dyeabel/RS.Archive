//! Per-user Explorer integration: right-click commands and the list of file types that Windows
//! offers RustyRAR for. Everything is under HKEY_CURRENT_USER and can be removed again.

use std::io;
use std::path::{Path, PathBuf};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};

const EXTS: [&str; 9] = [
    ".zip", ".rar", ".7z", ".tar", ".gz", ".tgz", ".zst", ".tzst", ".001",
];
const APP: &str = r"Software\Classes\Applications\rustyrar-desktop.exe";
const PROG_ID: &str = "RustyRAR.Archive";
const CAPABILITIES: &str = r"Software\RustyRAR\Capabilities";
const COMPRESS: [&str; 2] = [
    r"Software\Classes\*\shell\RustyRAR.Compress",
    r"Software\Classes\Directory\shell\RustyRAR.Compress",
];
/// Key, label, and arguments of the commands for archives.
const VERBS: [(&str, &str, &str); 3] = [
    ("RustyRAR.Open", "Open with RustyRAR", r#""%1""#),
    ("RustyRAR.ExtractHere", "Extract Here (RustyRAR)", r#"extract --here "%1""#),
    ("RustyRAR.ExtractFolder", "Extract to Folder (RustyRAR)", r#"extract --to-folder "%1""#),
];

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

fn set_verb(root: &RegKey, key: &str, label: &str, exe: &str, args: &str) -> io::Result<()> {
    set(root, key, "", label)?;
    set(root, key, "Icon", &format!("{exe},0"))?;
    set(root, &format!(r"{key}\command"), "", &format!(r#""{exe}" {args}"#))
}

fn add_menu(root: &RegKey, exe: &str) -> io::Result<()> {
    for key in COMPRESS {
        set_verb(root, key, "Compress with RustyRAR", exe, r#"create "%1.zip" "%1""#)?;
    }
    // The "Open with..." dialog
    set(root, APP, "FriendlyAppName", "RustyRAR")?;
    set(root, &format!(r"{APP}\DefaultIcon"), "", &format!("{exe},0"))?;
    set(root, &format!(r"{APP}\shell\open\command"), "", &format!(r#""{exe}" "%1""#))?;
    for (key, label, args) in &VERBS[1..] {
        set_verb(root, &format!(r"{APP}\shell\{key}"), label, exe, args)?;
    }
    for ext in EXTS {
        set(root, &format!(r"{APP}\SupportedTypes"), ext, "")?;
        for (key, label, args) in VERBS {
            let key = format!(r"Software\Classes\SystemFileAssociations\{ext}\shell\{key}");
            set_verb(root, &key, label, exe, args)?;
        }
    }
    Ok(())
}

fn remove_menu(root: &RegKey) -> io::Result<()> {
    for key in COMPRESS.into_iter().chain([APP]) {
        remove(root, key)?;
    }
    for ext in EXTS {
        for (key, ..) in VERBS {
            let key = format!(r"Software\Classes\SystemFileAssociations\{ext}\shell\{key}");
            remove(root, &key)?;
        }
    }
    Ok(())
}

/// Windows lists RustyRAR in Default apps and "Open with". Only the user can pick the default.
fn add_file_types(root: &RegKey, exe: &str) -> io::Result<()> {
    let class = format!(r"Software\Classes\{PROG_ID}");
    set(root, &class, "", "Archive")?;
    set(root, &format!(r"{class}\DefaultIcon"), "", &format!("{exe},0"))?;
    set(root, &format!(r"{class}\shell\open\command"), "", &format!(r#""{exe}" "%1""#))?;
    set(root, CAPABILITIES, "ApplicationName", "RustyRAR")?;
    set(root, CAPABILITIES, "ApplicationDescription", "Opens, creates, and changes archives")?;
    set(root, CAPABILITIES, "ApplicationIcon", &format!("{exe},0"))?;
    for ext in EXTS {
        set(root, &format!(r"{CAPABILITIES}\FileAssociations"), ext, PROG_ID)?;
        set(root, &format!(r"Software\Classes\{ext}\OpenWithProgids"), PROG_ID, "")?;
    }
    set(root, r"Software\RegisteredApplications", "RustyRAR", CAPABILITIES)
}

fn remove_file_types(root: &RegKey) -> io::Result<()> {
    remove_value(root, r"Software\RegisteredApplications", "RustyRAR")?;
    for ext in EXTS {
        remove_value(root, &format!(r"Software\Classes\{ext}\OpenWithProgids"), PROG_ID)?;
    }
    remove(root, r"Software\RustyRAR")?;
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
    hkcu().open_subkey(COMPRESS[0]).is_ok()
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
/// another copy that still exists stay as they are.
pub fn repair() {
    let gone = |key: &str| {
        registered_exe(&hkcu(), &format!(r"{key}\command"))
            .is_some_and(|exe| !Path::new(&exe).exists())
    };
    if gone(COMPRESS[0]) {
        let _ = set_menu(true);
    }
    if gone(&format!(r"Software\Classes\{PROG_ID}\shell\open")) {
        let _ = set_file_types(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Works in a scratch key instead of the real associations.
    #[test]
    fn everything_registered_is_removed_again() {
        let name = format!(r"Software\RustyRAR-test-{}", std::process::id());
        let (root, _) = hkcu().create_subkey(&name).unwrap();
        let foreign = r"Software\Classes\.zip\OpenWithProgids";
        set(&root, foreign, "Other.App", "").unwrap();
        let exe = r"C:\Program Files\R\rustyrar-desktop.exe";
        add_menu(&root, exe).unwrap();
        add_file_types(&root, exe).unwrap();

        let open = format!(r"Software\Classes\{PROG_ID}\shell\open\command");
        assert_eq!(registered_exe(&root, &open), Some(PathBuf::from(exe)));
        let key = r"Software\Classes\SystemFileAssociations\.7z\shell\RustyRAR.ExtractHere\command";
        let command: String = root.open_subkey(key).unwrap().get_value("").unwrap();
        assert_eq!(command, format!(r#""{exe}" extract --here "%1""#));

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
