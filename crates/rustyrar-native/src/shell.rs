//! Dragging files out of an archive and moving files to the Recycle Bin, with the Windows shell.

use rustyrar_core::{
    CancelToken, ExtractOptions, ExtractTarget, NameEncoding, OnExisting, ProgressTracker, RustyRarError, extract_archive,
    sanitize_extract_path,
};
use crate::TEMP_PREFIX;
use crate::disk::Item;
use crate::theme::icon;
use std::cell::{Cell, RefCell};
use std::mem::ManuallyDrop;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};
use tempfile::TempDir;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_CANCELLED,
    DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC, E_ABORT,
    E_NOTIMPL, LPARAM, OLE_E_ADVISENOTSUPPORTED, POINT, S_OK, WPARAM,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject, IDataObject_Impl,
    IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW, MOVE_FILE_FLAGS,
    MoveFileExW,
};
use windows::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, DoDragDrop, IDropSource,
    IDropSource_Impl,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::System::WindowsProgramming::{DRIVE_CDROM, DRIVE_REMOTE, DRIVE_REMOVABLE};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows::Win32::UI::Shell::{
    AssocIsDangerous, CLSID_ProgressDialog, FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads,
    ILFree, KF_FLAG_DEFAULT, SHGetKnownFolderPath, SHOpenFolderAndSelectItems, SHParseDisplayName, DROPFILES, OAIF_EXEC, OPENASINFO, SEE_MASK_NOASYNC,
    SHELLEXECUTEINFOW, SHOpenWithDialog, ShellExecuteExW, FOF_NO_UI, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FileOperation, IFileOperation,
    IFileOperationProgressSink, IFileOperationProgressSink_Impl, IProgressDialog, IShellItem,
    PROGDLG_AUTOTIME, SHCreateItemFromParsingName, SHCreateStdEnumFmtEtc,
    ShellExecuteW, TSF_DELETE_RECYCLE_IF_POSSIBLE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowThreadProcessId, MSG, PM_NOREMOVE, PeekMessageW, PostMessageW,
    SW_SHOWNORMAL, WM_LBUTTONUP, WindowFromPoint,
};
use windows::core::{BOOL, GUID, HRESULT, HSTRING, PCWSTR, Ref, Result as WinResult, implement, w};


/// Windows asks the user to confirm default apps in its own settings.
pub fn open_default_apps() {
    let page = w!("ms-settings:defaultapps?registeredAppUser=RustyRAR");
    // SAFETY: a fixed URI, no window.
    unsafe { ShellExecuteW(None, w!("open"), page, None, None, SW_SHOWNORMAL) };
}

/// Run a shell call that may show windows and needs COM.
fn with_com<T>(call: impl FnOnce() -> WinResult<T>) -> Result<(), String> {
    // SAFETY: balanced by CoUninitialize below when it succeeds.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let result = call();
    if com.is_ok() {
        // SAFETY: see above.
        unsafe { CoUninitialize() };
    }
    match result {
        // The user closed the question that Windows asked.
        Err(e) if e.code() != ERROR_CANCELLED.to_hresult() => Err(e.message()),
        _ => Ok(()),
    }
}

/// Open a file like a double click does, with the warnings that Windows has for downloads.
pub fn open_file(file: &Path) -> Result<(), String> {
    let name = HSTRING::from(file);
    let folder = file.parent().map(HSTRING::from).unwrap_or_default();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpFile: PCWSTR(name.as_ptr()),
        lpDirectory: PCWSTR(folder.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: the strings outlive the call.
    with_com(|| unsafe { ShellExecuteExW(&mut info) })
}

/// Let the user pick a program for the file.
pub fn open_with(file: &Path) -> Result<(), String> {
    let name = HSTRING::from(file);
    let info = OPENASINFO {
        pcszFile: PCWSTR(name.as_ptr()),
        pcszClass: PCWSTR::null(),
        oaifInFlags: OAIF_EXEC,
    };
    // SAFETY: the string outlives the call.
    with_com(|| unsafe { SHOpenWithDialog(None, &info) })
}

/// Open the folder of a file in Explorer, with the file selected.
pub fn show_in_explorer(path: &Path) -> Result<(), String> {
    let name = HSTRING::from(path);
    // SAFETY: the list of identifiers is freed after its only use.
    with_com(|| unsafe {
        let mut list = std::ptr::null_mut();
        SHParseDisplayName(&name, None, &mut list, 0, None)?;
        let result = SHOpenFolderAndSelectItems(list, None, 0);
        ILFree(Some(list));
        result
    })
}

/// Rename a file or folder. An existing one is never replaced.
pub fn rename(from: &Path, to: &Path) -> Result<(), String> {
    // SAFETY: both strings outlive the call.
    unsafe { MoveFileExW(&HSTRING::from(from), &HSTRING::from(to), MOVE_FILE_FLAGS(0)) }.map_err(|e| e.message())
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    // SAFETY: the string is freed after it was copied.
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = text.to_string();
        CoTaskMemFree(Some(text.as_ptr().cast()));
        path.ok().map(PathBuf::from)
    }
}

pub fn downloads() -> Option<PathBuf> {
    known_folder(&FOLDERID_Downloads)
}

/// The folders of the user and the drives.
pub fn places() -> Vec<Item> {
    let folder = |(id, name, glyph): (&GUID, &str, &'static str)| {
        let path = known_folder(id)?;
        Some(Item { path, name: name.to_owned(), is_dir: true, special: Some((glyph, "Folder".to_owned())), ..Default::default() })
    };
    let mut places: Vec<Item> = [
        (&FOLDERID_Desktop, "Desktop", icon::DESKTOP),
        (&FOLDERID_Documents, "Documents", icon::FILE_TEXT),
        (&FOLDERID_Downloads, "Downloads", icon::DOWNLOAD_SIMPLE),
    ]
    .into_iter()
    .filter_map(folder)
    .collect();
    // SAFETY: no arguments.
    let mask = unsafe { GetLogicalDrives() };
    let roots: Vec<String> = ('A'..='Z').enumerate().filter(|(i, _)| mask & (1 << i) != 0).map(|(_, l)| format!(r"{l}:\")).collect();
    // A network drive that is away answers after a long time, so nobody waits for all of them.
    let (send, answers) = std::sync::mpsc::channel();
    for root in roots.clone() {
        let send = send.clone();
        thread::spawn(move || send.send((describe_drive(&root), root)));
    }
    drop(send);
    let until = Instant::now() + Duration::from_millis(1500);
    let mut known = std::collections::HashMap::new();
    while let Ok((drive, root)) = answers.recv_timeout(until.saturating_duration_since(Instant::now())) {
        known.insert(root, drive);
    }
    places.extend(roots.into_iter().map(|root| {
        known.remove(&root).unwrap_or_else(|| Item {
            name: root[..2].to_owned(),
            path: PathBuf::from(&root),
            is_dir: true,
            special: Some((icon::HARD_DRIVES, "Not connected".to_owned())),
            ..Default::default()
        })
    }));
    places
}

fn describe_drive(root: &str) -> Item {
    let name = HSTRING::from(root);
    let mut label = [0u16; 64];
    let (mut free, mut total) = (0, 0);
    // SAFETY: the buffers are live locals. An empty card reader fails instead of asking for a card.
    let kind = unsafe {
        let _ = SetThreadErrorMode(SEM_FAILCRITICALERRORS, None);
        let _ = GetVolumeInformationW(&name, Some(&mut label), None, None, None, None);
        let _ = GetDiskFreeSpaceExW(&name, Some(&mut free), Some(&mut total), None);
        GetDriveTypeW(&name)
    };
    let (glyph, kind) = match kind {
        DRIVE_REMOVABLE => (icon::USB, "Removable drive"),
        DRIVE_REMOTE => (icon::HARD_DRIVES, "Network drive"),
        DRIVE_CDROM => (icon::DISC, "CD or DVD"),
        _ => (icon::HARD_DRIVE, "Drive"),
    };
    let label = String::from_utf16_lossy(&label[..label.iter().position(|c| *c == 0).unwrap_or(0)]);
    let kind = if total > 0 { format!("{} free", crate::fmt_bytes(free)) } else { kind.to_owned() };
    Item {
        path: PathBuf::from(root),
        name: if label.is_empty() { root[..2].to_owned() } else { format!("{label} ({})", &root[..2]) },
        is_dir: true,
        size: total,
        special: Some((glyph, kind)),
        ..Default::default()
    }
}

/// Programs, scripts, and other files that can do anything once they are opened.
pub fn is_dangerous(name: &str) -> bool {
    match name.rsplit_once('.') {
        // SAFETY: the string outlives the call.
        Some((_, ext)) => unsafe { AssocIsDangerous(&HSTRING::from(format!(".{ext}"))) }.as_bool(),
        None => false,
    }
}

fn is_running(process: u32) -> bool {
    const STILL_ACTIVE: u32 = 259;
    // SAFETY: the handle is closed again.
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process) else {
            return false;
        };
        let mut code = 0;
        let known = GetExitCodeProcess(handle, &mut code).is_ok();
        let _ = CloseHandle(handle);
        known && code == STILL_ACTIVE
    }
}

/// Remove unpacked files that a crashed run left behind.
pub fn clean_up_temp() {
    let day = Duration::from_secs(24 * 60 * 60);
    let old = |e: &std::fs::DirEntry| {
        let modified = e.metadata().and_then(|m| m.modified()).ok();
        let age = modified.and_then(|t| SystemTime::now().duration_since(t).ok());
        age.is_some_and(|age| age > day)
    };
    for e in std::fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix(TEMP_PREFIX) else {
            continue;
        };
        let owner = rest.split('-').next().and_then(|id| id.parse().ok());
        if old(&e) && !owner.is_some_and(is_running) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Selected entries that do not lie in another selected folder.
fn outermost(selected: &[String]) -> Vec<&str> {
    let all: std::collections::HashSet<&str> = selected.iter().map(String::as_str).collect();
    let inside = |path: &str| {
        path.match_indices('/')
            .any(|(i, _)| all.contains(&path[..i]))
    };
    selected.iter().map(String::as_str).filter(|p| !inside(p)).collect()
}

/// Let the user drop entries of an archive into another program. They are unpacked when the
/// mouse button is released over a target that takes files. Returns the folder that holds them:
/// the target may still read it, so it has to live until the program ends.
pub fn drag_out(
    archive: &Path,
    password: Option<String>,
    names: NameEncoding,
    selected: &[String],
) -> Result<Option<TempDir>, RustyRarError> {
    let prefix = format!("{TEMP_PREFIX}{}-", std::process::id());
    let temp = tempfile::Builder::new().prefix(&prefix).tempdir()?;
    let (data, source) = drag_objects(archive, password, names, selected, temp.path())?;
    let dropped = drag(&data, source)?;
    Ok(dropped.then_some(temp))
}

/// Let the user drop files of the disk into another program, which only gets to copy them.
pub fn drag_files(paths: Vec<PathBuf>) -> Result<(), RustyRarError> {
    let source = SourceHandle::new(None);
    drag(&FileList(paths).into(), source).map(drop)
}

/// Returns whether something was dropped.
fn drag(data: &IDataObject, source: SourceHandle) -> Result<bool, RustyRarError> {
    let mut effect = DROPEFFECT_NONE;
    let source_com: IDropSource = source.clone().into_interface();
    // SAFETY: runs on the window thread, where winit has initialized OLE.
    let result = unsafe { DoDragDrop(data, &source_com, DROPEFFECT_COPY, &mut effect) };
    // The drag has swallowed the release of the button that the window waits for.
    unsafe {
        let window = GetActiveWindow();
        if !window.is_invalid() {
            let _ = PostMessageW(Some(window), WM_LBUTTONUP, WPARAM(0), LPARAM(-1));
        }
    }
    if let Some(error) = source.0.failed.take() {
        return Err(error);
    }
    if result.is_err() {
        return Err(RustyRarError::Other(format!("drag and drop failed: {}", result.message())));
    }
    Ok(result == DRAGDROP_S_DROP)
}

/// The drop source, shared with the code that reads its result.
#[derive(Clone)]
struct SourceHandle(std::rc::Rc<SourceState>);

struct SourceState {
    /// What to unpack when the button is released.
    options: Option<ExtractOptions>,
    effect: Cell<DROPEFFECT>,
    failed: RefCell<Option<RustyRarError>>,
}

impl SourceHandle {
    fn new(options: Option<ExtractOptions>) -> Self {
        Self(std::rc::Rc::new(SourceState {
            options,
            effect: Cell::new(DROPEFFECT_NONE),
            failed: RefCell::new(None),
        }))
    }

    fn into_interface(self) -> IDropSource {
        DropSource(self.0).into()
    }
}

fn drag_objects(
    archive: &Path,
    password: Option<String>,
    names: NameEncoding,
    selected: &[String],
    temp: &Path,
) -> Result<(IDataObject, SourceHandle), RustyRarError> {
    let paths = outermost(selected)
        .into_iter()
        .map(|p| sanitize_extract_path(temp, p))
        .collect::<Result<Vec<_>, _>>()?;
    let options = ExtractOptions {
        archive_path: archive.to_path_buf(),
        target: ExtractTarget::Custom(temp.to_path_buf()),
        password,
        selected_entries: selected.to_vec(),
        existing: OnExisting::Fail,
        max_output_bytes: None,
        names,
    };
    Ok((FileList(paths).into(), SourceHandle::new(Some(options))))
}

#[implement(IDropSource)]
struct DropSource(std::rc::Rc<SourceState>);

impl IDropSource_Impl for DropSource_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape.as_bool() {
            return DRAGDROP_S_CANCEL;
        }
        if keys.0 & MK_LBUTTON.0 != 0 {
            return S_OK;
        }
        if self.0.effect.get() == DROPEFFECT_NONE || cursor_over_own_window() {
            return DRAGDROP_S_CANCEL;
        }
        let Some(options) = &self.0.options else {
            return DRAGDROP_S_DROP;
        };
        match extract_with_progress(options) {
            Ok(()) => DRAGDROP_S_DROP,
            Err(RustyRarError::Cancelled) => DRAGDROP_S_CANCEL,
            Err(e) => {
                self.0.failed.replace(Some(e));
                DRAGDROP_S_CANCEL
            }
        }
    }

    fn GiveFeedback(&self, effect: DROPEFFECT) -> HRESULT {
        self.0.effect.set(effect);
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

fn cursor_over_own_window() -> bool {
    let mut point = POINT::default();
    let mut process = 0;
    // SAFETY: both pointers are to live locals.
    unsafe {
        GetCursorPos(&mut point).is_ok()
            && GetWindowThreadProcessId(WindowFromPoint(point), Some(&mut process)) != 0
            && process == GetCurrentProcessId()
    }
}

/// Unpack on another thread, with the standard Windows progress window when it takes longer.
fn extract_with_progress(options: &ExtractOptions) -> Result<(), RustyRarError> {
    let state = Arc::new(Mutex::new((0u64, String::new())));
    let cancel = CancelToken::new();
    let worker = {
        let (state, cancel, options) = (state.clone(), cancel.clone(), options.clone());
        thread::spawn(move || {
            let tracker = ProgressTracker::new("drag", 0, 0, move |ev| {
                *state.lock().unwrap() = ((ev.percent * 10.0) as u64, ev.current_file);
            });
            extract_archive(&options, 0, &tracker, &cancel).map(drop)
        })
    };
    let started = Instant::now();
    let mut dialog: Option<IProgressDialog> = None;
    while !worker.is_finished() {
        thread::sleep(Duration::from_millis(15));
        let mut message = MSG::default();
        // SAFETY: COM is initialized on this thread; PeekMessage only looks, which keeps
        // Windows from marking the program as not responding.
        unsafe {
            let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
            if dialog.is_none() && started.elapsed() > Duration::from_millis(600) {
                dialog = CoCreateInstance(&CLSID_ProgressDialog, None, CLSCTX_ALL).ok();
                if let Some(d) = &dialog {
                    let _ = d.SetTitle(w!("RustyRAR"));
                    let _ = d.SetLine(1, w!("Extracting..."), false, None);
                    let _ = d.StartProgressDialog(None, None, PROGDLG_AUTOTIME, None);
                }
            }
            if let Some(d) = &dialog {
                let (done, file) = state.lock().unwrap().clone();
                let _ = d.SetProgress64(done, 1000);
                let _ = d.SetLine(2, &HSTRING::from(file), true, None);
                if d.HasUserCancelled().as_bool() {
                    cancel.cancel();
                }
            }
        }
    }
    if let Some(d) = dialog {
        // SAFETY: as above.
        let _ = unsafe { d.StopProgressDialog() };
    }
    worker
        .join()
        .unwrap_or_else(|_| Err(RustyRarError::Other("extraction failed".to_owned())))
}

/// A list of files, as Explorer puts it on the clipboard.
#[implement(IDataObject)]
struct FileList(Vec<PathBuf>);

fn hdrop_format() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

impl IDataObject_Impl for FileList_Impl {
    fn GetData(&self, format: *const FORMATETC) -> WinResult<STGMEDIUM> {
        self.QueryGetData(format).ok()?;
        let mut names: Vec<u16> = Vec::new();
        for path in &self.0 {
            names.extend(path.as_os_str().encode_wide().chain([0]));
        }
        names.push(0);
        let header = size_of::<DROPFILES>();
        // SAFETY: the block holds the header and all names, and the receiver frees it.
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, header + names.len() * 2)?;
            let start = GlobalLock(memory).cast::<u8>();
            if start.is_null() {
                return Err(windows::core::Error::from_thread());
            }
            let info = DROPFILES {
                pFiles: header as u32,
                fWide: true.into(),
                ..Default::default()
            };
            start.cast::<DROPFILES>().write_unaligned(info);
            let bytes = names.as_ptr().cast::<u8>();
            std::ptr::copy_nonoverlapping(bytes, start.add(header), names.len() * 2);
            let _ = GlobalUnlock(memory);
            Ok(STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: STGMEDIUM_0 { hGlobal: memory },
                pUnkForRelease: ManuallyDrop::new(None),
            })
        }
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> WinResult<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, format: *const FORMATETC) -> HRESULT {
        // SAFETY: COM passes a valid pointer or null.
        match unsafe { format.as_ref() } {
            Some(f)
                if f.cfFormat == CF_HDROP.0
                    && f.dwAspect == DVASPECT_CONTENT.0
                    && f.tymed & TYMED_HGLOBAL.0 as u32 != 0 =>
            {
                S_OK
            }
            _ => DV_E_FORMATETC,
        }
    }

    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, out: *mut FORMATETC) -> HRESULT {
        // SAFETY: COM passes a valid pointer or null.
        if let Some(out) = unsafe { out.as_mut() } {
            out.ptd = std::ptr::null_mut();
        }
        E_NOTIMPL
    }

    fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> WinResult<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, direction: u32) -> WinResult<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        // SAFETY: the format is copied.
        unsafe { SHCreateStdEnumFmtEtc(&[hdrop_format()]) }
    }

    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<IAdviseSink>) -> WinResult<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _: u32) -> WinResult<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> WinResult<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

/// Move files and folders to the Recycle Bin. Returns those that stayed, with the reason:
/// where there is no Recycle Bin, nothing is deleted. Call it from a background thread.
pub fn recycle(paths: &[PathBuf]) -> Vec<(PathBuf, String)> {
    // SAFETY: balanced by CoUninitialize below when it succeeds.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let kept = paths
        .iter()
        .filter_map(|p| {
            let result = recycle_one(p);
            let reason = match result {
                Err(e) if e.code() == E_ABORT => "there is no Recycle Bin for it".to_owned(),
                Err(e) => e.message(),
                Ok(()) => "Windows did not move it".to_owned(),
            };
            std::fs::symlink_metadata(p).is_ok().then(|| (p.clone(), reason))
        })
        .collect();
    if com.is_ok() {
        // SAFETY: see above.
        unsafe { CoUninitialize() };
    }
    kept
}

fn recycle_one(path: &Path) -> WinResult<()> {
    let path = std::path::absolute(path)?;
    // SAFETY: COM is initialized on this thread, and all arguments outlive the calls.
    unsafe {
        let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        operation.SetOperationFlags(FOF_NO_UI | FOFX_RECYCLEONDELETE | FOFX_EARLYFAILURE)?;
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path.as_path()), None)?;
        let sink: IFileOperationProgressSink = RecycleOnly.into();
        operation.DeleteItem(&item, &sink)?;
        operation.PerformOperations()?;
        if operation.GetAnyOperationsAborted()?.as_bool() {
            return Err(E_ABORT.into());
        }
    }
    Ok(())
}

/// Stops a deletion that would be permanent.
#[implement(IFileOperationProgressSink)]
struct RecycleOnly;

impl IFileOperationProgressSink_Impl for RecycleOnly_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> WinResult<()> {
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            return Err(E_ABORT.into());
        }
        Ok(())
    }
    fn StartOperations(&self) -> WinResult<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> WinResult<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> WinResult<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> WinResult<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }
    fn PostDeleteItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> WinResult<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> WinResult<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> WinResult<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> WinResult<()> {
        Ok(())
    }
}

/// Tell about an error before there is a window.
pub fn show_error(text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    // SAFETY: the strings live until the box is closed.
    unsafe { MessageBoxW(None, &windows::core::HSTRING::from(text), windows::core::w!("RustyRAR"), MB_OK | MB_ICONERROR) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustyrar_core::{ArchiveFormat, CompressionLevel, CreateOptions, create_archive};
    use std::fs;
    use windows::Win32::Foundation::POINTL;
    use windows::Win32::System::Com::IBindCtx;
    use windows::Win32::System::Ole::{IDropTarget, OleInitialize};
    use windows::Win32::UI::Shell::BHID_SFViewObject;

    fn sample(dir: &Path, password: Option<&str>) -> PathBuf {
        fs::create_dir_all(dir.join("d/sub")).unwrap();
        fs::write(dir.join("d/a.txt"), "alpha").unwrap();
        fs::write(dir.join("d/sub/ž.txt"), "deep").unwrap();
        fs::write(dir.join("d/other.txt"), "other").unwrap();
        let archive = dir.join("x.zip");
        let opts = CreateOptions {
            inputs: vec![dir.join("d")],
            output_path: archive.clone(),
            format: ArchiveFormat::Zip,
            level: CompressionLevel::Normal,
            password: password.map(str::to_owned),
            threads: 1,
            overwrite: false,
            part_size: None,
            dictionary: None,
            solid: false,
        };
        create_archive(&opts, &ProgressTracker::noop("t"), &CancelToken::new()).unwrap();
        archive
    }

    /// Everything of a drag except the mouse: Explorer's own folder object takes the files.
    #[test]
    fn explorer_accepts_dragged_entries() {
        let tmp = TempDir::new().unwrap();
        let archive = sample(tmp.path(), None);
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();
        let staging = TempDir::new().unwrap();
        let selected = ["d/a.txt", "d/sub", "d/sub/ž.txt"].map(str::to_owned);
        let (data, handle) = drag_objects(&archive, None, NameEncoding::Auto, &selected, staging.path()).unwrap();
        let source: IDropSource = handle.clone().into_interface();
        unsafe {
            OleInitialize(None).unwrap();
            // Pressed, then released over something that takes no files, then over a target.
            assert_eq!(source.QueryContinueDrag(false, MK_LBUTTON), S_OK);
            assert_eq!(
                source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0)),
                DRAGDROP_S_CANCEL
            );
            let _ = source.GiveFeedback(DROPEFFECT_COPY);
            assert_eq!(source.QueryContinueDrag(true, MK_LBUTTON), DRAGDROP_S_CANCEL);
            assert!(fs::read_dir(staging.path()).unwrap().next().is_none());

            let folder: IShellItem =
                SHCreateItemFromParsingName(&HSTRING::from(out.as_path()), None).unwrap();
            let target: IDropTarget = folder
                .BindToHandler(None::<&IBindCtx>, &BHID_SFViewObject)
                .unwrap();
            let mut effect = DROPEFFECT_COPY;
            let at = POINTL::default();
            target.DragEnter(&data, MK_LBUTTON, at, &mut effect).unwrap();
            assert_eq!(effect, DROPEFFECT_COPY);
            assert_eq!(
                source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0)),
                DRAGDROP_S_DROP
            );
            target.Drop(&data, MODIFIERKEYS_FLAGS(0), at, &mut effect).unwrap();
        }
        let wanted = [("a.txt", "alpha"), ("sub/ž.txt", "deep")];
        let arrived = || wanted.iter().all(|(n, t)| fs::read(out.join(n)).is_ok_and(|d| d == t.as_bytes()));
        let started = Instant::now();
        while !arrived() && started.elapsed() < Duration::from_secs(10) {
            let mut message = MSG::default();
            let _ = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE) };
            thread::sleep(Duration::from_millis(20));
        }
        assert!(arrived());
        assert_eq!(fs::read_dir(&out).unwrap().count(), 2);
    }

    #[test]
    fn a_wrong_password_cancels_the_drop() {
        let tmp = TempDir::new().unwrap();
        let archive = sample(tmp.path(), Some("right"));
        let staging = TempDir::new().unwrap();
        let selected = ["d/a.txt".to_owned()];
        let wrong = Some("wrong".to_owned());
        let (_, handle) = drag_objects(&archive, wrong, NameEncoding::Auto, &selected, staging.path()).unwrap();
        let source: IDropSource = handle.clone().into_interface();
        unsafe {
            let _ = source.GiveFeedback(DROPEFFECT_COPY);
            let answer = source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0));
            assert_eq!(answer, DRAGDROP_S_CANCEL);
        }
        assert!(matches!(handle.0.failed.take(), Some(RustyRarError::InvalidPassword)));
    }

    #[test]
    fn nested_selections_are_dragged_once() {
        let all = ["a", "a/b", "a/b/c", "ab", "x/y"].map(str::to_owned);
        assert_eq!(outermost(&all), ["a", "ab", "x/y"]);
    }

    /// Shows a console window for a moment, so it runs only on request (and in CI).
    #[test]
    #[ignore]
    fn files_open_like_with_a_double_click() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("a b.cmd");
        fs::write(&file, "@echo done> \"%~dp0made.txt\"\r\n").unwrap();
        assert!(is_dangerous("a b.cmd") && !is_dangerous("a.txt"));
        open_file(&file).unwrap();
        let started = Instant::now();
        while !tmp.path().join("made.txt").exists() {
            assert!(started.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(50));
        }
        // The console closes before its folder goes away.
        thread::sleep(Duration::from_millis(500));
    }

    /// Leaves a small file in the real Recycle Bin, so it runs only on request (and in CI).
    #[test]
    #[ignore]
    fn recycled_files_disappear() {
        let tmp = TempDir::new().unwrap();
        let folder = tmp.path().join("rustyrar-recycle-test");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("a.txt"), "test").unwrap();
        assert_eq!(recycle(&[folder.clone()]), []);
        assert!(!folder.exists());
        assert_eq!(recycle(&[folder]), []); // already gone
    }
}
