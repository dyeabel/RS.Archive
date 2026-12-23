//! Commands of the Explorer menu. Windows would start a plain command once for every selected
//! file. A command with a `DelegateExecute` class gets the whole selection at once instead: Windows
//! starts this program as the server of that class and hands it the list of items.

use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::rc::Rc;
use windows::Win32::Foundation::{CLASS_E_NOAGGREGATION, E_FAIL, POINT};
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoInitializeEx, CoRegisterClassObject,
    CoRevokeClassObject, CoTaskMemFree, IClassFactory, IClassFactory_Impl, REGCLS_SINGLEUSE,
};
use windows::Win32::UI::Shell::{
    IExecuteCommand, IExecuteCommand_Impl, IObjectWithSelection, IObjectWithSelection_Impl,
    IShellItemArray, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, KillTimer, MSG, PostQuitMessage, SetTimer, TranslateMessage,
    WM_TIMER,
};
use windows::core::{
    BOOL, GUID, IUnknown, Interface, PCWSTR, Ref, Result as WinResult, implement,
};

/// Command-line switch of the server; the name of the command follows.
pub const SERVER: &str = "--explorer-command";

pub struct Command {
    pub name: &'static str,
    pub label: &'static str,
    /// Only offered for archives.
    pub archives: bool,
}

const fn command(name: &'static str, label: &'static str, archives: bool) -> Command {
    Command {
        name,
        label,
        archives,
    }
}

/// In the order of the menu.
pub const COMMANDS: [Command; 9] = [
    command("open", "Open Archive", true),
    command("extract-files", "Extract Files...", true),
    command("extract-here", "Extract Here", true),
    command("extract-to-folder", "Extract to Folder", true),
    command("test", "Test Archive", true),
    command("add", "Add to Archive...", false),
    command("add-7z", "Add to .7z Archive", false),
    command("add-zip", "Add to .zip Archive", false),
    command("checksums", "CRC-32 and SHA-256", false),
];

/// The class of a command. Never reuse a number for another command.
pub fn class_id(name: &str) -> Option<GUID> {
    let index = COMMANDS.iter().position(|c| c.name == name)?;
    Some(GUID::from_u128(
        0x6d0f1c52_8f0e_4b7a_9c35_5a41e2b7d300 + index as u128,
    ))
}

#[derive(Default)]
struct State {
    selection: RefCell<Option<IShellItemArray>>,
    executed: Cell<bool>,
}

// Not agile: the calls have to arrive on the thread that runs the message loop.
#[implement(IClassFactory, Agile = false)]
struct Factory(Rc<State>);

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        iid: *const GUID,
        object: *mut *mut core::ffi::c_void,
    ) -> WinResult<()> {
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let command: IUnknown = ExplorerCommand(self.0.clone()).into();
        // SAFETY: COM passes valid pointers.
        unsafe { command.query(iid, object).ok() }
    }

    fn LockServer(&self, _: BOOL) -> WinResult<()> {
        Ok(())
    }
}

#[implement(IExecuteCommand, IObjectWithSelection, Agile = false)]
struct ExplorerCommand(Rc<State>);

impl IObjectWithSelection_Impl for ExplorerCommand_Impl {
    fn SetSelection(&self, items: Ref<IShellItemArray>) -> WinResult<()> {
        self.0.selection.replace(items.cloned());
        Ok(())
    }

    fn GetSelection(&self, iid: *const GUID, out: *mut *mut core::ffi::c_void) -> WinResult<()> {
        match &*self.0.selection.borrow() {
            // SAFETY: COM passes valid pointers.
            Some(items) => unsafe { items.query(iid, out).ok() },
            None => Err(E_FAIL.into()),
        }
    }
}

impl IExecuteCommand_Impl for ExplorerCommand_Impl {
    fn SetKeyState(&self, _: u32) -> WinResult<()> {
        Ok(())
    }
    fn SetParameters(&self, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }
    fn SetPosition(&self, _: &POINT) -> WinResult<()> {
        Ok(())
    }
    fn SetShowWindow(&self, _: i32) -> WinResult<()> {
        Ok(())
    }
    fn SetNoShowUI(&self, _: BOOL) -> WinResult<()> {
        Ok(())
    }
    fn SetDirectory(&self, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }
    /// Explorer waits for this call, so the list is read later.
    fn Execute(&self) -> WinResult<()> {
        self.0.executed.set(true);
        // SAFETY: ends the message loop of this thread.
        unsafe { PostQuitMessage(0) };
        Ok(())
    }
}

/// Paths of the items. Things that are not files, such as those on a phone, have none.
fn paths(items: &IShellItemArray) -> WinResult<Vec<PathBuf>> {
    let mut paths = Vec::new();
    // SAFETY: plain calls on a valid object; every name is freed once.
    unsafe {
        for i in 0..items.GetCount()? {
            if let Ok(name) = items.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH) {
                paths.push(PathBuf::from(OsString::from_wide(name.as_wide())));
                CoTaskMemFree(Some(name.0.cast()));
            }
        }
    }
    Ok(paths)
}

/// Serve one command and return the selected paths. The rest of the program then runs as usual,
/// in the same COM apartment, because Explorer still has to release the objects.
pub fn receive(name: &str) -> Option<Vec<PathBuf>> {
    let class = class_id(name)?;
    let state = Rc::new(State::default());
    let factory: IClassFactory = Factory(state.clone()).into();
    // SAFETY: everything stays on this thread, which runs a message loop until Execute.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().ok()?;
        let cookie =
            CoRegisterClassObject(&class, &factory, CLSCTX_LOCAL_SERVER, REGCLS_SINGLEUSE).ok()?;
        // Whoever started this and never calls must not leave a process behind.
        let timer = SetTimer(None, 0, 60_000, None);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            if message.message == WM_TIMER && message.wParam.0 == timer {
                break;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        let _ = KillTimer(None, timer);
        let _ = CoRevokeClassObject(cookie);
    }
    if !state.executed.get() {
        return None;
    }
    let items = state.selection.take()?;
    paths(&items).ok().filter(|p| !p.is_empty())
}
