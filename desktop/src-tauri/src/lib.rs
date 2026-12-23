mod context_menu;
/// The same file as in the native GUI, so that update security is fixed in one place.
#[path = "../../../crates/rustyrar-native/src/updater.rs"]
mod updater;

use context_menu::ContextMenuStatus;
use updater::UpdateInfo;
use rustyrar_core::{
    ArchiveListing, CancelToken, CreateOptions, ExtractOptions, ExtractTarget, OperationSummary,
    PreviewContent, ProgressEvent, ProgressTracker, RustyRarError, TestSummary, create_archive,
    extract_archive, list_archive, preview_entry, test_archive,
};
use serde::Serialize;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum StartupAction {
    #[serde(rename_all = "camelCase")]
    ExtractHere { archive_path: String },
    #[serde(rename_all = "camelCase")]
    ExtractToFolder { archive_path: String },
    #[serde(rename_all = "camelCase")]
    CreateZip {
        output_path: String,
        inputs: Vec<String>,
    },
}

struct ActiveJob {
    cancel: CancelToken,
    tracker: Arc<ProgressTracker>,
}

#[derive(Default)]
pub struct AppState {
    next_job_id: AtomicU64,
    active_jobs: Mutex<HashMap<u64, ActiveJob>>,
    startup_archive: Mutex<Option<PathBuf>>,
    startup_action: Mutex<Option<StartupAction>>,
    drag_staging_dirs: Mutex<Vec<tempfile::TempDir>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct JobProgressPayload {
    job_id: u64,
    progress: ProgressEvent,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct JobFinishedPayload {
    job_id: u64,
    ok: bool,
    cancelled: bool,
    summary: Option<OperationSummary>,
    test_summary: Option<TestSummary>,
    error: Option<String>,
    error_code: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskItem {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub is_archive: bool,
    pub modified: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickPlace {
    pub id: String,
    pub label: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandError {
    pub code: String,
    pub message: String,
}

impl From<RustyRarError> for CommandError {
    fn from(err: RustyRarError) -> Self {
        let code = match &err {
            RustyRarError::PasswordRequired => "password_required",
            RustyRarError::InvalidPassword => "invalid_password",
            RustyRarError::UnsafePath { .. } => "zip_slip_blocked",
            RustyRarError::Cancelled => "cancelled",
            RustyRarError::AlreadyExists(_) => "already_exists",
            RustyRarError::SizeLimit(_) => "size_limit",
            _ => "operation_failed",
        };
        Self {
            code: code.to_owned(),
            message: err.to_string(),
        }
    }
}

#[tauri::command]
fn get_startup_archive(state: State<'_, AppState>) -> Option<String> {
    state
        .startup_archive
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|p| p.to_string_lossy().into_owned()))
}

#[tauri::command]
fn get_startup_action(state: State<'_, AppState>) -> Option<StartupAction> {
    state
        .startup_action
        .lock()
        .ok()
        .and_then(|g| g.clone())
}

#[tauri::command]
async fn list_archive_cmd(
    path: String,
    password: Option<String>,
) -> Result<ArchiveListing, CommandError> {
    tokio::task::spawn_blocking(move || {
        let pw = password.as_deref().filter(|s| !s.is_empty());
        list_archive(Path::new(&path), pw).map_err(CommandError::from)
    })
    .await
    .map_err(|e| CommandError {
        code: "join_error".to_owned(),
        message: e.to_string(),
    })?
}

#[tauri::command]
async fn preview_entry_cmd(
    archive_path: String,
    entry_path: String,
    password: Option<String>,
) -> Result<PreviewContent, CommandError> {
    tokio::task::spawn_blocking(move || {
        let pw = password.as_deref().filter(|s| !s.is_empty());
        preview_entry(Path::new(&archive_path), &entry_path, pw).map_err(CommandError::from)
    })
    .await
    .map_err(|e| CommandError {
        code: "join_error".to_owned(),
        message: e.to_string(),
    })?
}

#[tauri::command]
fn start_extract_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    options: ExtractOptions,
    threads: Option<usize>,
) -> Result<u64, CommandError> {
    let job_id = state.next_job_id.fetch_add(1, Ordering::SeqCst) + 1;
    let cancel = CancelToken::new();
    let app_ev = app.clone();
    let tracker = Arc::new(ProgressTracker::new("extract", 0, 0, move |progress| {
        let _ = app_ev.emit(
            "rustyrar://progress",
            JobProgressPayload { job_id, progress },
        );
    }));
    if let Ok(mut jobs) = state.active_jobs.lock() {
        jobs.insert(
            job_id,
            ActiveJob {
                cancel: cancel.clone(),
                tracker: Arc::clone(&tracker),
            },
        );
    }

    let worker_threads = threads.unwrap_or(0);
    let app_clone = app.clone();

    tauri::async_runtime::spawn_blocking(move || {
        let result = extract_archive(&options, worker_threads, &tracker, &cancel);
        finish_job(&app_clone, job_id, result.map(|s| (Some(s), None)));
    });

    Ok(job_id)
}

#[tauri::command]
fn start_create_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    options: CreateOptions,
) -> Result<u64, CommandError> {
    let job_id = state.next_job_id.fetch_add(1, Ordering::SeqCst) + 1;
    let cancel = CancelToken::new();
    let app_ev = app.clone();
    let tracker = Arc::new(ProgressTracker::new("create", 0, 0, move |progress| {
        let _ = app_ev.emit(
            "rustyrar://progress",
            JobProgressPayload { job_id, progress },
        );
    }));
    if let Ok(mut jobs) = state.active_jobs.lock() {
        jobs.insert(
            job_id,
            ActiveJob {
                cancel: cancel.clone(),
                tracker: Arc::clone(&tracker),
            },
        );
    }

    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let result = create_archive(&options, &tracker, &cancel);
        finish_job(&app_clone, job_id, result.map(|s| (Some(s), None)));
    });

    Ok(job_id)
}

#[tauri::command]
fn start_test_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    archive_path: String,
    password: Option<String>,
) -> Result<u64, CommandError> {
    let job_id = state.next_job_id.fetch_add(1, Ordering::SeqCst) + 1;
    let cancel = CancelToken::new();
    let app_ev = app.clone();
    let tracker = Arc::new(ProgressTracker::new("test", 0, 0, move |progress| {
        let _ = app_ev.emit(
            "rustyrar://progress",
            JobProgressPayload { job_id, progress },
        );
    }));
    if let Ok(mut jobs) = state.active_jobs.lock() {
        jobs.insert(
            job_id,
            ActiveJob {
                cancel: cancel.clone(),
                tracker: Arc::clone(&tracker),
            },
        );
    }

    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let result = test_archive(
            Path::new(&archive_path),
            password.as_deref(),
            &tracker,
            &cancel,
        );
        finish_job(&app_clone, job_id, result.map(|t| (None, Some(t))));
    });

    Ok(job_id)
}

fn finish_job(
    app: &AppHandle,
    job_id: u64,
    result: Result<(Option<OperationSummary>, Option<TestSummary>), RustyRarError>,
) {
    let state: State<'_, AppState> = app.state();
    if let Ok(mut jobs) = state.active_jobs.lock() {
        jobs.remove(&job_id);
    }

    let payload = match result {
        Ok((summary, test_summary)) => JobFinishedPayload {
            job_id,
            ok: true,
            cancelled: false,
            summary,
            test_summary,
            error: None,
            error_code: None,
        },
        Err(RustyRarError::Cancelled) => JobFinishedPayload {
            job_id,
            ok: false,
            cancelled: true,
            summary: None,
            test_summary: None,
            error: Some("Operation cancelled.".to_owned()),
            error_code: Some("cancelled".to_owned()),
        },
        Err(err) => {
            let cmd_err = CommandError::from(err);
            JobFinishedPayload {
                job_id,
                ok: false,
                cancelled: false,
                summary: None,
                test_summary: None,
                error: Some(cmd_err.message),
                error_code: Some(cmd_err.code),
            }
        }
    };

    let _ = app.emit("rustyrar://job-done", payload);
}

#[tauri::command]
fn cancel_job_cmd(state: State<'_, AppState>, job_id: u64) -> bool {
    if let Ok(jobs) = state.active_jobs.lock() {
        if let Some(job) = jobs.get(&job_id) {
            job.cancel.cancel();
            return true;
        }
    }
    false
}

#[tauri::command]
fn set_job_paused_cmd(state: State<'_, AppState>, job_id: u64, paused: bool) -> bool {
    if let Ok(jobs) = state.active_jobs.lock() {
        if let Some(job) = jobs.get(&job_id) {
            job.cancel.set_paused(paused);
            job.tracker.set_paused(paused);
            return true;
        }
    }
    false
}

/// Extract selected entries into a safe temporary directory for native drag-out to Explorer.
#[tauri::command]
async fn prepare_drag_out_cmd(
    app: AppHandle,
    archive_path: String,
    entries: Vec<String>,
    password: Option<String>,
) -> Result<Vec<String>, CommandError> {
    if entries.is_empty() {
        return Err(CommandError {
            code: "invalid_input".to_owned(),
            message: "select at least one entry to drag out".to_owned(),
        });
    }

    tokio::task::spawn_blocking(move || {
        let staging = tempfile::Builder::new()
            .prefix("rustyrar-drag-")
            .tempdir()
            .map_err(|e| CommandError {
                code: "io_error".to_owned(),
                message: e.to_string(),
            })?;

        let opts = ExtractOptions {
            archive_path: PathBuf::from(&archive_path),
            target: ExtractTarget::Custom(staging.path().to_path_buf()),
            password,
            selected_entries: entries.clone(),
            overwrite: true,
            max_output_bytes: None,
        };
        let tracker = ProgressTracker::noop("drag-extract");
        let cancel = CancelToken::new();
        extract_archive(&opts, 0, &tracker, &cancel).map_err(CommandError::from)?;

        let mut out_paths = Vec::new();
        for entry in entries {
            let trimmed = entry.trim_end_matches('/');
            let disk = staging.path().join(trimmed.replace('/', std::path::MAIN_SEPARATOR_STR));
            if disk.exists() {
                out_paths.push(disk.to_string_lossy().into_owned());
            }
        }

        if let Ok(mut dirs) = app.state::<AppState>().drag_staging_dirs.lock() {
            // Keep at most 4 recent drag staging buffers alive so OS paste/drop finishes safely
            if dirs.len() >= 4 {
                dirs.remove(0);
            }
            dirs.push(staging);
        }

        Ok(out_paths)
    })
    .await
    .map_err(|e| CommandError {
        code: "join_error".to_owned(),
        message: e.to_string(),
    })?
}

#[tauri::command]
fn get_quick_places_cmd() -> Vec<QuickPlace> {
    let mut places = Vec::new();
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    if let Some(h) = home {
        if h.exists() {
            places.push(QuickPlace {
                id: "home".to_owned(),
                label: "Home".to_owned(),
                path: h.to_string_lossy().into_owned(),
            });
        }
        for (id, label, sub) in [
            ("desktop", "Desktop", "Desktop"),
            ("downloads", "Downloads", "Downloads"),
            ("documents", "Documents", "Documents"),
        ] {
            let p = h.join(sub);
            if p.exists() {
                places.push(QuickPlace {
                    id: id.to_owned(),
                    label: label.to_owned(),
                    path: p.to_string_lossy().into_owned(),
                });
            }
        }
    }
    places
}

#[tauri::command]
async fn list_disk_directory_cmd(path: String) -> Result<Vec<DiskItem>, CommandError> {
    tokio::task::spawn_blocking(move || {
        let dir = PathBuf::from(&path);
        let mut items = Vec::new();
        let read_dir = fs::read_dir(&dir).map_err(RustyRarError::from)?;
        for entry in read_dir.flatten() {
            let meta = match entry.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = meta.is_dir();
            let is_archive = !is_dir && rustyrar_core::detect_by_extension(&p).is_ok();
            // Show only folders and supported archive formats in the disk browser.
            if !is_dir && !is_archive {
                continue;
            }
            let modified = meta.modified().ok().and_then(|t| {
                t.duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .and_then(|d| {
                        rustyrar_core::formats::format_unix_timestamp(d.as_secs())
                    })
            });
            items.push(DiskItem {
                path: p.to_string_lossy().into_owned(),
                name,
                is_dir,
                size: if is_dir { 0 } else { meta.len() },
                is_archive,
                modified,
            });
        }
        items.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        Ok(items)
    })
    .await
    .map_err(|e| CommandError {
        code: "join_error".to_owned(),
        message: e.to_string(),
    })?
}

#[tauri::command]
fn get_context_menu_status_cmd() -> ContextMenuStatus {
    context_menu::status()
}

#[tauri::command]
fn set_context_menu_enabled_cmd(enabled: bool) -> Result<ContextMenuStatus, String> {
    context_menu::set_enabled(enabled)
}

#[tauri::command]
fn get_app_version_cmd() -> String {
    updater::current_version().to_owned()
}

#[tauri::command]
async fn check_for_update_cmd() -> Result<UpdateInfo, String> {
    tauri::async_runtime::spawn_blocking(updater::check_for_update)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn install_update_cmd(
    app: AppHandle,
    installer_url: String,
    installer_name: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        updater::download_and_launch_installer(&installer_url, &installer_name)
    })
    .await
    .map_err(|e| e.to_string())??;

    // Exit cleanly so the silent installer can replace the binaries in-place.
    app.exit(0);
    Ok(())
}

#[tauri::command]
fn set_window_mode_cmd(app: AppHandle, compact: bool) -> Result<(), String> {
    let win = app
        .get_webview_window("main")
        .ok_or_else(|| "main window not found".to_owned())?;
    if compact {
        let _ = win.set_min_size(Some(tauri::LogicalSize::new(420.0, 290.0)));
        let _ = win.set_size(tauri::LogicalSize::new(468.0, 356.0));
    } else {
        let _ = win.set_min_size(Some(tauri::LogicalSize::new(900.0, 580.0)));
        let _ = win.set_size(tauri::LogicalSize::new(1240.0, 800.0));
    }
    let _ = win.center();
    Ok(())
}

#[tauri::command]
fn open_folder_cmd(path: String) -> Result<(), String> {
    #[cfg(windows)]
    {
        std::process::Command::new("explorer.exe")
            .arg(&path)
            .spawn()
            .map_err(|e| format!("failed to open folder: {e}"))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err("not supported on this OS".to_owned())
    }
}

#[tauri::command]
fn is_archive_file_cmd(path: String) -> bool {
    rustyrar_core::detect_format(Path::new(&path)).is_ok()
}

#[cfg(windows)]
fn configure_webview2_fallback() {
    if std::env::var_os("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER").is_some() {
        return;
    }
    let system_dir = PathBuf::from(r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application");
    if has_webview2_exe(&system_dir) {
        return;
    }
    if let Some(local_app) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        let user_wv = local_app.join("Microsoft").join("EdgeWebView").join("Application");
        if has_webview2_exe(&user_wv) {
            return;
        }
        let portable_wv = local_app.join("Programs").join("rustyrar-webview2");
        if portable_wv.join("msedgewebview2.exe").exists() {
            // SAFETY: executed once at process startup before Tauri spawns worker threads.
            unsafe {
                std::env::set_var("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER", &portable_wv);
            }
            return;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let beside = dir.join("webview2");
            if beside.join("msedgewebview2.exe").exists() {
                unsafe {
                    std::env::set_var("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER", &beside);
                }
            }
        }
    }
}

#[cfg(windows)]
fn has_webview2_exe(app_root: &Path) -> bool {
    let Ok(entries) = fs::read_dir(app_root) else {
        return false;
    };
    entries
        .flatten()
        .any(|e| e.path().join("msedgewebview2.exe").exists())
}

#[cfg(windows)]
fn show_startup_error(msg: &str) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(hwnd: *mut core::ffi::c_void, text: *const u16, caption: *const u16, utype: u32) -> i32;
    }

    let wide_text: Vec<u16> = OsStr::new(msg).encode_wide().chain(Some(0)).collect();
    let wide_cap: Vec<u16> = OsStr::new("RustyRAR Startup Error")
        .encode_wide()
        .chain(Some(0))
        .collect();
    unsafe {
        MessageBoxW(
            core::ptr::null_mut(),
            wide_text.as_ptr(),
            wide_cap.as_ptr(),
            0x10,
        );
    }
}

#[cfg(windows)]
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let bt = std::backtrace::Backtrace::force_capture();
        let report = format!("RustyRAR panic: {info}\n\nBacktrace:\n{bt}\n");
        if let Some(local_app) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            let log_dir = local_app.join("RustyRAR");
            let _ = fs::create_dir_all(&log_dir);
            let _ = fs::write(log_dir.join("crash.log"), &report);
        }
        let short = format!(
            "RustyRAR encountered an unexpected error:\n\n{info}\n\nDetails were saved to %LOCALAPPDATA%\\RustyRAR\\crash.log"
        );
        show_startup_error(&short);
    }));
}

pub fn run(startup_archive: Option<PathBuf>) {
    run_with_action(startup_archive, None);
}

pub fn run_with_action(
    startup_archive: Option<PathBuf>,
    startup_action: Option<StartupAction>,
) {
    #[cfg(windows)]
    {
        install_panic_hook();
        configure_webview2_fallback();
    }

    let start_compact = startup_action.is_some();
    let state = AppState {
        startup_archive: Mutex::new(startup_archive),
        startup_action: Mutex::new(startup_action),
        ..Default::default()
    };

    if let Err(err) = tauri::Builder::default()
        .manage(state)
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_drag::init())
        .setup(move |app| {
            if start_compact {
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.set_min_size(Some(tauri::LogicalSize::new(420.0, 290.0)));
                    let _ = win.set_size(tauri::LogicalSize::new(468.0, 356.0));
                    let _ = win.center();
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_startup_archive,
            get_startup_action,
            list_archive_cmd,
            preview_entry_cmd,
            start_extract_cmd,
            start_create_cmd,
            start_test_cmd,
            cancel_job_cmd,
            set_job_paused_cmd,
            prepare_drag_out_cmd,
            get_quick_places_cmd,
            list_disk_directory_cmd,
            get_context_menu_status_cmd,
            set_context_menu_enabled_cmd,
            get_app_version_cmd,
            check_for_update_cmd,
            install_update_cmd,
            set_window_mode_cmd,
            open_folder_cmd,
            is_archive_file_cmd,
        ])
        .run(tauri::generate_context!())
    {
        let msg = format!(
            "RustyRAR could not start the desktop interface:\n\n{err}\n\nEnsure Microsoft Edge WebView2 Runtime is installed."
        );
        #[cfg(windows)]
        show_startup_error(&msg);
        #[cfg(not(windows))]
        eprintln!("{msg}");
    }
}
