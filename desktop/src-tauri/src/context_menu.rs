use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextMenuStatus {
    pub supported: bool,
    pub enabled: bool,
    pub executable: Option<String>,
}

#[cfg(windows)]
pub fn status() -> ContextMenuStatus {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let enabled = hkcu
        .open_subkey(r"Software\Classes\*\shell\RS.Archive.Compress")
        .is_ok();
    let executable = std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().into_owned());

    ContextMenuStatus {
        supported: true,
        enabled,
        executable,
    }
}

#[cfg(windows)]
pub fn set_enabled(enable: bool) -> Result<ContextMenuStatus, String> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let exts = [".zip", ".rar", ".7z", ".tar", ".gz", ".tgz", ".zst"];

    if !enable {
        let _ = hkcu.delete_subkey_all(r"Software\Classes\*\shell\RS.Archive.Compress");
        let _ = hkcu.delete_subkey_all(r"Software\Classes\Directory\shell\RS.Archive.Compress");
        let _ = hkcu.delete_subkey_all(r"Software\Classes\Applications\rsarchive-desktop.exe");
        for ext in exts {
            let _ = hkcu.delete_subkey_all(format!(
                r"Software\Classes\SystemFileAssociations\{ext}\shell\RS.Archive.Open"
            ));
            let _ = hkcu.delete_subkey_all(format!(
                r"Software\Classes\SystemFileAssociations\{ext}\shell\RS.Archive.ExtractHere"
            ));
            let _ = hkcu.delete_subkey_all(format!(
                r"Software\Classes\SystemFileAssociations\{ext}\shell\RS.Archive.ExtractFolder"
            ));
        }
        return Ok(status());
    }

    let exe_path = std::env::current_exe()
        .map_err(|e| format!("unable to resolve current executable: {e}"))?;
    let exe_str = exe_path.to_string_lossy().into_owned();
    let icon_val = format!("{exe_str},0");

    let (compress_file, _) = hkcu
        .create_subkey(r"Software\Classes\*\shell\RS.Archive.Compress")
        .map_err(|e| format!("registry write error: {e}"))?;
    compress_file
        .set_value("", &"Compress with RS.Archive")
        .map_err(|e| e.to_string())?;
    compress_file
        .set_value("Icon", &icon_val)
        .map_err(|e| e.to_string())?;
    let (compress_file_cmd, _) = hkcu
        .create_subkey(r"Software\Classes\*\shell\RS.Archive.Compress\command")
        .map_err(|e| e.to_string())?;
    compress_file_cmd
        .set_value("", &format!("\"{exe_str}\" create \"%1.zip\" \"%1\""))
        .map_err(|e| e.to_string())?;

    let (compress_dir, _) = hkcu
        .create_subkey(r"Software\Classes\Directory\shell\RS.Archive.Compress")
        .map_err(|e| e.to_string())?;
    compress_dir
        .set_value("", &"Compress with RS.Archive")
        .map_err(|e| e.to_string())?;
    compress_dir
        .set_value("Icon", &icon_val)
        .map_err(|e| e.to_string())?;
    let (compress_dir_cmd, _) = hkcu
        .create_subkey(r"Software\Classes\Directory\shell\RS.Archive.Compress\command")
        .map_err(|e| e.to_string())?;
    compress_dir_cmd
        .set_value("", &format!("\"{exe_str}\" create \"%1.zip\" \"%1\""))
        .map_err(|e| e.to_string())?;

    // Register in Windows "Open with..." menu for supported archive extensions
    let (app_key, _) = hkcu
        .create_subkey(r"Software\Classes\Applications\rsarchive-desktop.exe")
        .map_err(|e| e.to_string())?;
    app_key
        .set_value("FriendlyAppName", &"RS.Archive")
        .map_err(|e| e.to_string())?;
    let (app_icon, _) = hkcu
        .create_subkey(r"Software\Classes\Applications\rsarchive-desktop.exe\DefaultIcon")
        .map_err(|e| e.to_string())?;
    app_icon.set_value("", &icon_val).map_err(|e| e.to_string())?;
    let (app_cmd, _) = hkcu
        .create_subkey(r"Software\Classes\Applications\rsarchive-desktop.exe\shell\open\command")
        .map_err(|e| e.to_string())?;
    app_cmd
        .set_value("", &format!("\"{exe_str}\" \"%1\""))
        .map_err(|e| e.to_string())?;
    let (supported, _) = hkcu
        .create_subkey(r"Software\Classes\Applications\rsarchive-desktop.exe\SupportedTypes")
        .map_err(|e| e.to_string())?;
    for ext in exts {
        supported.set_value(ext, &"").map_err(|e| e.to_string())?;
    }

    for ext in exts {
        let base_open =
            format!(r"Software\Classes\SystemFileAssociations\{ext}\shell\RS.Archive.Open");
        let (k_open, _) = hkcu.create_subkey(&base_open).map_err(|e| e.to_string())?;
        k_open
            .set_value("", &"Open with RS.Archive")
            .map_err(|e| e.to_string())?;
        k_open
            .set_value("Icon", &icon_val)
            .map_err(|e| e.to_string())?;
        let (k_open_cmd, _) = hkcu
            .create_subkey(format!(r"{base_open}\command"))
            .map_err(|e| e.to_string())?;
        k_open_cmd
            .set_value("", &format!("\"{exe_str}\" \"%1\""))
            .map_err(|e| e.to_string())?;

        let base_here =
            format!(r"Software\Classes\SystemFileAssociations\{ext}\shell\RS.Archive.ExtractHere");
        let (k_here, _) = hkcu.create_subkey(&base_here).map_err(|e| e.to_string())?;
        k_here
            .set_value("", &"Extract Here (RS.Archive)")
            .map_err(|e| e.to_string())?;
        k_here
            .set_value("Icon", &icon_val)
            .map_err(|e| e.to_string())?;
        let (k_here_cmd, _) = hkcu
            .create_subkey(format!(r"{base_here}\command"))
            .map_err(|e| e.to_string())?;
        k_here_cmd
            .set_value("", &format!("\"{exe_str}\" extract --here \"%1\""))
            .map_err(|e| e.to_string())?;

        let base_folder =
            format!(r"Software\Classes\SystemFileAssociations\{ext}\shell\RS.Archive.ExtractFolder");
        let (k_folder, _) = hkcu.create_subkey(&base_folder).map_err(|e| e.to_string())?;
        k_folder
            .set_value("", &"Extract to Folder (RS.Archive)")
            .map_err(|e| e.to_string())?;
        k_folder
            .set_value("Icon", &icon_val)
            .map_err(|e| e.to_string())?;
        let (k_folder_cmd, _) = hkcu
            .create_subkey(format!(r"{base_folder}\command"))
            .map_err(|e| e.to_string())?;
        k_folder_cmd
            .set_value("", &format!("\"{exe_str}\" extract --to-folder \"%1\""))
            .map_err(|e| e.to_string())?;
    }

    Ok(status())
}

#[cfg(not(windows))]
pub fn status() -> ContextMenuStatus {
    ContextMenuStatus {
        supported: false,
        enabled: false,
        executable: None,
    }
}

#[cfg(not(windows))]
pub fn set_enabled(_enable: bool) -> Result<ContextMenuStatus, String> {
    Err("Windows Explorer context menu integration is available only on Windows.".to_owned())
}
