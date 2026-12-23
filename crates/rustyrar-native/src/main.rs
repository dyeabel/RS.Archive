#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod context_menu;
mod dialogs;
#[cfg(windows)]
mod update_install;
#[cfg(windows)]
mod updater;

use eframe::egui::{
    self, Align, Color32, Frame, Layout, Margin, RichText,
    Rounding, ScrollArea, Stroke, Vec2,
};
use rustyrar_core::{
    create_archive, extract_archive, list_archive, test_archive, ArchiveEntry, ArchiveFormat,
    ArchiveListing, CancelToken, CompressionLevel, CreateOptions, ExtractOptions, ExtractTarget,
    OperationSummary, ProgressTracker, RustyRarError, TestSummary, unique_path,
};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

const APP_TITLE: &str = "RustyRAR";
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const GITHUB_URL: &str = "https://github.com/dyeabel/Rustyrar";
const ORIGINAL_URL: &str = "https://github.com/Sujalx77/Rustyrar";
const ERROR_COLOR: Color32 = Color32::from_rgb(248, 113, 113);
const MAX_ROWS: usize = 3000;
const ACCENT: Color32 = Color32::from_rgb(234, 113, 40);

fn fmt_bytes(b: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let bf = b as f64;
    if bf >= GB {
        format!("{:.2} GB", bf / GB)
    } else if bf >= MB {
        format!("{:.1} MB", bf / MB)
    } else if bf >= KB {
        format!("{:.1} KB", bf / KB)
    } else {
        format!("{b} B")
    }
}

fn load_icon() -> Option<egui::IconData> {
    let bytes = include_bytes!("../../../desktop/src-tauri/icons/128x128.png");
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width: w,
        height: h,
    })
}

#[cfg(windows)]
fn setup_fonts(ctx: &egui::Context) {
    use egui::{FontData, FontDefinitions, FontFamily};
    let mut fonts = FontDefinitions::default();
    if let Ok(bytes) = std::fs::read("C:\\Windows\\Fonts\\segoeui.ttf") {
        fonts
            .font_data
            .insert("segoe".into(), FontData::from_owned(bytes));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe".into());
    }
    if let Ok(bytes) = std::fs::read("C:\\Windows\\Fonts\\consola.ttf") {
        fonts
            .font_data
            .insert("consola".into(), FontData::from_owned(bytes));
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "consola".into());
    }
    ctx.set_fonts(fonts);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ThemeMode {
    Dark,
    Light,
}

#[derive(Clone)]
enum LaunchMode {
    Normal(Option<PathBuf>),
    QuickExtract {
        archive: PathBuf,
        target: ExtractTarget,
    },
    QuickCreate {
        output: PathBuf,
        inputs: Vec<PathBuf>,
    },
}

fn parse_launch_mode() -> LaunchMode {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if args.is_empty() {
        return LaunchMode::Normal(None);
    }
    if args[0].eq_ignore_ascii_case(std::ffi::OsStr::new("extract")) {
        let mut to_folder = false;
        let mut archive = None;
        for a in &args[1..] {
            if a == "--to-folder" {
                to_folder = true;
            } else if a == "--here" {
                to_folder = false;
            } else if !a.as_encoded_bytes().starts_with(b"--") {
                archive = Some(PathBuf::from(a));
            }
        }
        if let Some(p) = archive {
            let target = if to_folder {
                ExtractTarget::ToFolder
            } else {
                ExtractTarget::Here
            };
            return LaunchMode::QuickExtract { archive: p, target };
        }
    }
    if args[0].eq_ignore_ascii_case(std::ffi::OsStr::new("create")) && args.len() >= 3 {
        let output = PathBuf::from(&args[1]);
        let inputs = args[2..].iter().map(PathBuf::from).collect();
        return LaunchMode::QuickCreate { output, inputs };
    }
    let p = PathBuf::from(&args[0]);
    if p.exists() {
        LaunchMode::Normal(Some(p))
    } else {
        LaunchMode::Normal(None)
    }
}

/// One background operation. Kept after it ends, so that it can be repeated with a password
/// or with permission to overwrite.
#[derive(Clone)]
enum Job {
    Open(PathBuf),
    Extract {
        archive: PathBuf,
        target: ExtractTarget,
        overwrite: bool,
        unlimited: bool,
    },
    Create {
        inputs: Vec<PathBuf>,
        output: PathBuf,
        format: ArchiveFormat,
        level: CompressionLevel,
        password: Option<String>,
        overwrite: bool,
    },
    Test(PathBuf),
}

enum JobOutput {
    Opened(ArchiveListing),
    Extracted(OperationSummary),
    Created(OperationSummary),
    Tested(TestSummary),
}

impl Job {
    /// The existing archive this job reads.
    fn archive(&self) -> Option<&Path> {
        match self {
            Job::Open(p) | Job::Test(p) | Job::Extract { archive: p, .. } => Some(p),
            Job::Create { .. } => None,
        }
    }

    fn describe(&self) -> String {
        let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match self {
            Job::Open(p) => format!("Opening {}...", name(p)),
            Job::Extract { archive, .. } => format!("Extracting {}...", name(archive)),
            Job::Create { output, .. } => format!("Creating {}...", name(output)),
            Job::Test(p) => format!("Testing {}...", name(p)),
        }
    }

    fn run(
        self,
        archive_password: Option<String>,
        rar_exe: PathBuf,
        tracker: &ProgressTracker,
        cancel: &CancelToken,
    ) -> Result<JobOutput, RustyRarError> {
        match self {
            Job::Open(path) => {
                list_archive(&path, archive_password.as_deref()).map(JobOutput::Opened)
            }
            Job::Test(path) => test_archive(&path, archive_password.as_deref(), tracker, cancel)
                .map(JobOutput::Tested),
            Job::Extract {
                archive,
                target,
                overwrite,
                unlimited,
            } => {
                let opts = ExtractOptions {
                    archive_path: archive,
                    target,
                    password: archive_password,
                    selected_entries: Vec::new(),
                    overwrite,
                    max_output_bytes: unlimited.then_some(u64::MAX),
                };
                extract_archive(&opts, 0, tracker, cancel).map(JobOutput::Extracted)
            }
            Job::Create {
                inputs,
                output,
                format: ArchiveFormat::Rar,
                level,
                password,
                ..
            } => create_rar_external(&rar_exe, &inputs, &output, level, password.as_deref(), cancel)
                .map(JobOutput::Created),
            Job::Create {
                inputs,
                output,
                format,
                level,
                password,
                overwrite,
            } => {
                let opts = CreateOptions {
                    inputs,
                    output_path: output,
                    format,
                    level,
                    password,
                    threads: 0,
                    overwrite,
                };
                create_archive(&opts, tracker, cancel).map(JobOutput::Created)
            }
        }
    }
}

/// Let WinRAR's own `Rar.exe` build the archive under a temporary name, then move it into place.
/// (Pointed at an existing archive, `rar a` would add to it instead of replacing it.)
fn create_rar_external(
    rar_exe: &Path,
    inputs: &[PathBuf],
    output_path: &Path,
    level: CompressionLevel,
    password: Option<&str>,
    cancel: &CancelToken,
) -> Result<OperationSummary, RustyRarError> {
    if !rar_exe.is_file() {
        return Err(RustyRarError::InvalidInput(
            "External Rar.exe not configured. Set its path in Settings.".to_owned(),
        ));
    }
    let started = std::time::Instant::now();
    let tmp = output_path.with_file_name(format!(".rustyrar-{}.tmp.rar", std::process::id()));
    let m_flag = match level {
        CompressionLevel::Store => "-m0",
        CompressionLevel::Fast => "-m1",
        CompressionLevel::Normal => "-m3",
        CompressionLevel::Maximum => "-m5",
    };
    let mut cmd = std::process::Command::new(rar_exe);
    cmd.args(["a", "-r", "-ep1", "-y", "-idq", m_flag]);
    if let Some(pw) = password.filter(|s| !s.is_empty()) {
        cmd.arg(format!("-p{pw}"));
    }
    // Everything after `--` is a file name, even when it starts with a dash.
    cmd.arg("--").arg(&tmp).args(inputs);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let run = || -> Result<(), RustyRarError> {
        let mut child = cmd.spawn()?;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if cancel.is_cancelled() {
                let _ = child.kill();
                let _ = child.wait();
                return Err(RustyRarError::Cancelled);
            }
            thread::sleep(std::time::Duration::from_millis(50));
        };
        if !status.success() {
            return Err(RustyRarError::Rar(format!(
                "Rar.exe failed with exit code {}",
                status.code().unwrap_or(-1)
            )));
        }
        Ok(std::fs::rename(&tmp, output_path)?)
    };
    let mut run = run;
    if let Err(e) = run() {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    let bytes = std::fs::metadata(output_path).map(|m| m.len()).unwrap_or(0);
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let secs = (elapsed_ms as f64 / 1000.0).max(0.001);
    Ok(OperationSummary {
        output_path: output_path.to_path_buf(),
        format: ArchiveFormat::Rar,
        files_processed: inputs.len() as u64,
        bytes_processed: bytes,
        elapsed_ms,
        average_speed_mb_s: (bytes as f64 / (1024.0 * 1024.0)) / secs,
        warnings: Vec::new(),
    })
}

/// A question the user has to answer before the last job can continue.
enum Prompt {
    Password { input: String, wrong: bool },
    Overwrite(String),
    SizeLimit(u64),
}

enum Event {
    Job(Result<JobOutput, RustyRarError>),
    #[cfg(windows)]
    Update(UpdateState),
}

/// Shown in the settings; a finished download also gets a button in the status bar.
#[cfg(windows)]
enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Downloading(String),
    Ready(update_install::Staged),
    /// This copy cannot replace itself, so the user gets a link.
    Manual(updater::UpdateInfo),
    Failed(String),
}

#[derive(Default)]
struct SharedState {
    busy: bool,
    current_file: String,
    progress_pct: f32,
    #[cfg(windows)]
    update_progress: f32,
    events: Vec<Event>,
}

struct RustyRarApp {
    theme: ThemeMode,
    mode: LaunchMode,
    logo_tex: Option<egui::TextureHandle>,

    // Open archive state
    listing: Option<Arc<ArchiveListing>>,
    /// Password entered for the archive at `password_path`.
    archive_password: Option<String>,
    password_path: Option<PathBuf>,
    filter: String,
    last_error: Option<String>,
    toast: Option<String>,

    // Create archive modal
    show_create: bool,
    create_inputs: Vec<PathBuf>,
    create_format: ArchiveFormat,
    create_level: CompressionLevel,
    create_password: String,

    // Settings modal
    show_settings: bool,
    rar_exe_path: String,
    #[cfg(windows)]
    ctx_menu_enabled: bool,
    #[cfg(windows)]
    update: UpdateState,
    #[cfg(windows)]
    auto_update: bool,

    // Background job state
    ctx: egui::Context,
    status: String,
    last_job: Option<Job>,
    prompt: Option<Prompt>,
    warnings: Vec<String>,
    cancel: CancelToken,
    shared: Arc<Mutex<SharedState>>,
}

impl RustyRarApp {
    fn new(cc: &eframe::CreationContext<'_>, mode: LaunchMode) -> Self {
        #[cfg(windows)]
        setup_fonts(&cc.egui_ctx);
        let logo_tex = {
            let bytes = include_bytes!("../../../desktop/src-tauri/icons/128x128.png");
            image::load_from_memory(bytes).ok().map(|img| {
                let rgba = img.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let color_image = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                cc.egui_ctx
                    .load_texture("logo", color_image, egui::TextureOptions::LINEAR)
            })
        };

        #[cfg(windows)]
        let ctx_menu_enabled = context_menu::status().enabled;
        let saved_rar = Self::load_rar_exe_path()
            .or_else(|| Self::detect_rar_exe().map(|p| p.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let mut app = Self {
            theme: ThemeMode::Dark,
            mode: mode.clone(),
            logo_tex,
            listing: None,
            archive_password: None,
            password_path: None,
            filter: String::new(),
            last_error: None,
            toast: None,
            show_create: false,
            create_inputs: Vec::new(),
            create_format: ArchiveFormat::Zip,
            create_level: CompressionLevel::Normal,
            create_password: String::new(),
            show_settings: false,
            rar_exe_path: saved_rar,
            #[cfg(windows)]
            ctx_menu_enabled,
            #[cfg(windows)]
            update: UpdateState::Idle,
            #[cfg(windows)]
            auto_update: Self::load_setting("auto_update").and_then(|v| v.as_bool()) != Some(false),
            ctx: cc.egui_ctx.clone(),
            status: String::new(),
            last_job: None,
            prompt: None,
            warnings: Vec::new(),
            cancel: CancelToken::new(),
            shared: Arc::default(),
        };

        match mode {
            LaunchMode::Normal(Some(p)) => app.open_archive(p),
            LaunchMode::QuickExtract { archive, target } => {
                app.start_extract(archive, target);
            }
            LaunchMode::QuickCreate { output, inputs } => {
                app.start(Job::Create {
                    inputs,
                    // Explorer cannot ask, so an existing archive keeps its name.
                    output: unique_path(&output),
                    format: ArchiveFormat::Zip,
                    level: CompressionLevel::Normal,
                    password: None,
                    overwrite: false,
                });
            }
            LaunchMode::Normal(None) => {}
        }
        #[cfg(windows)]
        if matches!(app.mode, LaunchMode::Normal(_)) {
            thread::spawn(update_install::clean_up);
            if app.auto_update {
                app.start_update(false);
            }
        }
        app
    }

    fn apply_theme(&self, ctx: &egui::Context) {
        let mut visuals = match self.theme {
            ThemeMode::Dark => egui::Visuals::dark(),
            ThemeMode::Light => egui::Visuals::light(),
        };
        if self.theme == ThemeMode::Dark {
            visuals.panel_fill = Color32::from_rgb(18, 18, 22);
            visuals.window_fill = Color32::from_rgb(24, 24, 29);
            visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(26, 27, 32);
            visuals.widgets.inactive.bg_fill = Color32::from_rgb(36, 37, 44);
            visuals.widgets.hovered.bg_fill = Color32::from_rgb(48, 50, 58);
            visuals.widgets.active.bg_fill = ACCENT;
        }
        visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(234, 113, 40, 80);
        visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
        ctx.set_visuals(visuals);
    }

    fn open_archive(&mut self, path: PathBuf) {
        self.start(Job::Open(path));
    }

    fn start_extract(&mut self, archive: PathBuf, target: ExtractTarget) {
        self.start(Job::Extract {
            archive,
            target,
            overwrite: false,
            unlimited: false,
        });
    }

    fn start(&mut self, job: Job) {
        if self.shared.lock().unwrap().busy {
            return;
        }
        if let Some(path) = job.archive() {
            if self.password_path.as_deref() != Some(path) {
                self.archive_password = None;
                self.password_path = Some(path.to_path_buf());
            }
        }
        self.status = job.describe();
        self.last_job = Some(job.clone());
        self.prompt = None;
        self.last_error = None;
        self.toast = None;
        self.warnings.clear();
        self.cancel = CancelToken::new();

        let cancel = self.cancel.clone();
        let shared = self.shared.clone();
        let ctx = self.ctx.clone();
        let password = self.archive_password.clone();
        let rar_exe = PathBuf::from(self.rar_exe_path.trim());
        {
            let mut s = shared.lock().unwrap();
            s.busy = true;
            s.progress_pct = 0.0;
            s.current_file.clear();
        }
        thread::spawn(move || {
            let progress = shared.clone();
            let tracker = ProgressTracker::new("job", 0, 0, move |ev| {
                if let Ok(mut s) = progress.lock() {
                    s.progress_pct = ev.percent as f32;
                    s.current_file = ev.current_file;
                }
            });
            let res = job.run(password, rar_exe, &tracker, &cancel);
            {
                let mut s = shared.lock().unwrap();
                s.busy = false;
                s.events.push(Event::Job(res));
            }
            ctx.request_repaint();
        });
    }

    /// A `data` folder beside the program makes it portable: settings stay with it.
    fn portable_data() -> Option<PathBuf> {
        let data = std::env::current_exe().ok()?.parent()?.join("data");
        data.is_dir().then_some(data)
    }

    fn settings_file() -> Option<PathBuf> {
        if let Some(data) = Self::portable_data() {
            return Some(data.join("native_settings.json"));
        }
        #[cfg(windows)]
        {
            return std::env::var_os("LOCALAPPDATA")
                .map(|b| PathBuf::from(b).join("RustyRAR").join("native_settings.json"));
        }
        #[cfg(not(windows))]
        {
            if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
                return Some(PathBuf::from(xdg).join("rustyrar").join("native_settings.json"));
            }
            return std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join(".config").join("rustyrar").join("native_settings.json"));
        }
    }

    fn load_setting(name: &str) -> Option<serde_json::Value> {
        let text = std::fs::read_to_string(Self::settings_file()?).ok()?;
        serde_json::from_str::<serde_json::Value>(&text)
            .ok()?
            .get(name)
            .cloned()
    }

    fn save_setting(name: &str, value: serde_json::Value) {
        let Some(path) = Self::settings_file() else {
            return;
        };
        let mut all: serde_json::Map<String, serde_json::Value> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        all.insert(name.to_owned(), value);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(text) = serde_json::to_string_pretty(&all) {
            let _ = std::fs::write(path, text);
        }
    }

    fn load_rar_exe_path() -> Option<String> {
        Self::load_setting("rar_exe_path")?
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
    }

    fn save_rar_exe_path(path: &str) {
        Self::save_setting("rar_exe_path", path.trim().into());
    }

    fn detect_rar_exe() -> Option<PathBuf> {
        #[cfg(windows)]
        {
            for cand in [
                r"C:\Program Files\WinRAR\Rar.exe",
                r"C:\Program Files (x86)\WinRAR\Rar.exe",
            ] {
                let p = PathBuf::from(cand);
                if p.is_file() {
                    return Some(p);
                }
            }
            use std::os::windows::process::CommandExt;
            if let Ok(out) = std::process::Command::new("where.exe")
                .arg("rar.exe")
                .creation_flags(0x0800_0000)
                .output()
            {
                if out.status.success() {
                    if let Some(line) = String::from_utf8_lossy(&out.stdout).lines().next() {
                        let p = PathBuf::from(line.trim());
                        if p.is_file() {
                            return Some(p);
                        }
                    }
                }
            }
        }
        #[cfg(not(windows))]
        {
            if let Ok(out) = std::process::Command::new("which").arg("rar").output() {
                if out.status.success() {
                    if let Some(line) = String::from_utf8_lossy(&out.stdout).lines().next() {
                        let p = PathBuf::from(line.trim());
                        if p.is_file() {
                            return Some(p);
                        }
                    }
                }
            }
        }
        None
    }

    /// Look for a newer version and, where this copy can replace itself, download it at once.
    /// An automatic check stays quiet when it fails.
    #[cfg(windows)]
    fn start_update(&mut self, explicit: bool) {
        self.update = UpdateState::Checking;
        self.shared.lock().unwrap().update_progress = 0.0;
        let shared = self.shared.clone();
        let ctx = self.ctx.clone();
        thread::spawn(move || {
            let send = |state| {
                shared.lock().unwrap().events.push(Event::Update(state));
                ctx.request_repaint();
            };
            let run = || -> Result<UpdateState, String> {
                let info = updater::check_for_update()?;
                let Some(package) = &info.package else {
                    return Ok(UpdateState::UpToDate);
                };
                let Some(dir) = update_install::target_dir() else {
                    return Ok(UpdateState::Manual(info));
                };
                send(UpdateState::Downloading(info.latest_version.clone()));
                update_install::stage(&dir, &info.latest_version, package, |done| {
                    shared.lock().unwrap().update_progress = done;
                    ctx.request_repaint();
                })
                .map(UpdateState::Ready)
            };
            send(match run() {
                Ok(state) => state,
                Err(e) if explicit => UpdateState::Failed(e),
                Err(_) => UpdateState::Idle,
            });
        });
    }

    #[cfg(windows)]
    fn restart_to_update(&mut self) {
        let UpdateState::Ready(staged) = &self.update else {
            return;
        };
        let open: Vec<_> = self
            .listing
            .iter()
            .map(|l| l.archive_path.clone().into_os_string())
            .collect();
        match staged.restart(&open) {
            Ok(()) => self.ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Err(e) => self.last_error = Some(e),
        }
    }

    fn poll_shared(&mut self) {
        let events = std::mem::take(&mut self.shared.lock().unwrap().events);
        for event in events {
            match event {
                Event::Job(Ok(output)) => self.job_finished(output),
                Event::Job(Err(e)) => self.job_failed(e),
                #[cfg(windows)]
                Event::Update(state) => self.update = state,
            }
        }
    }

    fn job_finished(&mut self, output: JobOutput) {
        match output {
            JobOutput::Opened(listing) => {
                self.toast = Some(format!(
                    "Opened {} ({} files)",
                    listing.archive_path.file_name().unwrap_or_default().to_string_lossy(),
                    listing.entry_count
                ));
                self.listing = Some(Arc::new(listing));
            }
            JobOutput::Extracted(sum) => {
                self.toast = Some(format!(
                    "Extracted {} files ({}) in {:.2}s",
                    sum.files_processed,
                    fmt_bytes(sum.bytes_processed),
                    sum.elapsed_ms as f64 / 1000.0
                ));
                self.warnings = sum.warnings;
            }
            JobOutput::Created(sum) => {
                if let Some(Job::Create { password, .. }) = &self.last_job {
                    self.archive_password = password.clone();
                    self.password_path = Some(sum.output_path.clone());
                }
                let toast = format!(
                    "Created {} ({} files, {}) in {:.2}s",
                    sum.output_path.file_name().unwrap_or_default().to_string_lossy(),
                    sum.files_processed,
                    fmt_bytes(sum.bytes_processed),
                    sum.elapsed_ms as f64 / 1000.0
                );
                if matches!(self.mode, LaunchMode::Normal(_)) {
                    self.show_create = false;
                    self.create_password.clear();
                    self.open_archive(sum.output_path);
                }
                self.toast = Some(toast);
                self.warnings = sum.warnings;
            }
            JobOutput::Tested(sum) => {
                self.toast = Some(format!(
                    "Integrity OK: {} files verified ({})",
                    sum.files_tested,
                    fmt_bytes(sum.bytes_verified)
                ));
            }
        }
    }

    fn job_failed(&mut self, error: RustyRarError) {
        let extracting = matches!(self.last_job, Some(Job::Extract { .. }));
        let password = |wrong| Prompt::Password {
            input: String::new(),
            wrong,
        };
        match error {
            RustyRarError::PasswordRequired => self.prompt = Some(password(false)),
            RustyRarError::InvalidPassword => self.prompt = Some(password(true)),
            RustyRarError::AlreadyExists(path) if extracting => {
                self.prompt = Some(Prompt::Overwrite(path));
            }
            RustyRarError::SizeLimit(limit) => self.prompt = Some(Prompt::SizeLimit(limit)),
            e => self.last_error = Some(e.to_string()),
        }
    }

    /// Show the pending question and repeat the last job when the user agrees.
    fn draw_prompt(&mut self, ui: &mut egui::Ui) {
        let Some(mut prompt) = self.prompt.take() else {
            return;
        };
        let mut accept = false;
        let label = match &mut prompt {
            Prompt::Password { input, wrong } => {
                if *wrong {
                    ui.label(RichText::new("Wrong password, or the archive is damaged.").color(ERROR_COLOR));
                } else {
                    ui.label("This archive is protected by a password.");
                }
                let edit = ui.add(
                    egui::TextEdit::singleline(input)
                        .password(true)
                        .hint_text("Password")
                        .desired_width(260.0),
                );
                accept = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.memory(|m| m.focused().is_none()) {
                    edit.request_focus();
                }
                "Continue"
            }
            Prompt::Overwrite(path) => {
                ui.label("Some files already exist, for example:");
                ui.label(RichText::new(path.as_str()).small().strong());
                "Replace existing files"
            }
            Prompt::SizeLimit(limit) => {
                ui.label(format!(
                    "The archive unpacks to more than {}. It may be an archive bomb made to fill the disk.",
                    fmt_bytes(*limit)
                ));
                "Extract anyway"
            }
        };
        ui.add_space(6.0);
        let mut dismiss = false;
        ui.horizontal(|ui| {
            accept |= ui.button(label).clicked();
            dismiss = ui.button("Cancel").clicked();
        });
        if dismiss {
            self.last_error = Some("Cancelled.".to_owned());
            return;
        }
        if !accept {
            self.prompt = Some(prompt);
            return;
        }
        let Some(mut job) = self.last_job.clone() else {
            return;
        };
        match (&prompt, &mut job) {
            (Prompt::Password { input, .. }, _) => self.archive_password = Some(input.clone()),
            (Prompt::Overwrite(_), Job::Extract { overwrite, .. }) => *overwrite = true,
            // The first run checked for conflicts, so whatever exists now is its own output.
            (Prompt::SizeLimit(_), Job::Extract { overwrite, unlimited, .. }) => {
                *overwrite = true;
                *unlimited = true;
            }
            _ => {}
        }
        self.start(job);
    }

    fn draw_warnings(&self, ui: &mut egui::Ui) {
        ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
            for w in &self.warnings {
                ui.label(RichText::new(format!("• {w}")).small());
            }
        });
    }

    fn draw_quick_mode(&mut self, ctx: &egui::Context) {
        let (busy, pct, cur_file) = {
            let s = self.shared.lock().unwrap();
            (s.busy, s.progress_pct, s.current_file.clone())
        };
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(14.0);
                ui.heading(
                    RichText::new(if matches!(self.mode, LaunchMode::QuickCreate { .. }) {
                        "RustyRAR — Creating Archive"
                    } else {
                        "RustyRAR — Extracting"
                    })
                    .size(18.0)
                    .strong(),
                );
                ui.add_space(8.0);
                if self.prompt.is_some() {
                    self.draw_prompt(ui);
                    return;
                }
                let finished = !busy && self.last_error.is_none();
                match (&self.last_error, &self.toast) {
                    (Some(e), _) => ui.label(RichText::new(e).color(ERROR_COLOR)),
                    (None, Some(done)) if !busy => ui.label(done),
                    _ => ui.label(RichText::new(&self.status).color(Color32::GRAY)),
                };
                ui.add_space(12.0);
                let frac = (pct / 100.0).clamp(0.0, 1.0);
                ui.add(
                    egui::ProgressBar::new(if finished { 1.0 } else { frac })
                        .desired_width(400.0)
                        .fill(ACCENT)
                        .show_percentage(),
                );
                if !cur_file.is_empty() && busy {
                    ui.add_space(4.0);
                    ui.add(egui::Label::new(RichText::new(cur_file).small().weak()).truncate());
                }
                ui.add_space(14.0);
                if busy {
                    if ui.button("Cancel").clicked() {
                        self.cancel.cancel();
                    }
                } else if ui.button("Close").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                if !self.warnings.is_empty() {
                    self.draw_warnings(ui);
                }
            });
        });
        if busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(60));
        }
    }

    fn smart_extract_target(listing: &ArchiveListing) -> ExtractTarget {
        let mut top = std::collections::HashSet::new();
        for e in &listing.entries {
            let clean = e.path.trim_start_matches(['/', '\\']);
            if let Some(first) = clean.split(['/', '\\']).find(|s| !s.is_empty()) {
                top.insert(first.to_owned());
            }
        }
        if top.len() <= 1 {
            ExtractTarget::Here
        } else {
            ExtractTarget::ToFolder
        }
    }

    fn toolbar_btn(ui: &mut egui::Ui, label: &str, glyph: &str, glyph_color: Color32, enabled: bool) -> bool {
        let desired = Vec2::new(66.0, 56.0);
        let (rect, resp) = ui.allocate_exact_size(
            desired,
            if enabled {
                egui::Sense::click()
            } else {
                egui::Sense::hover()
            },
        );
        let bg = if enabled && resp.hovered() {
            ui.visuals().widgets.hovered.bg_fill
        } else {
            Color32::TRANSPARENT
        };
        let stroke = if enabled && resp.hovered() {
            Stroke::new(1.0_f32, ACCENT)
        } else {
            Stroke::NONE
        };
        ui.painter().rect(rect, Rounding::same(4.0), bg, stroke);
        let gcol = if enabled { glyph_color } else { Color32::from_gray(110) };
        let tcol = if enabled { ui.visuals().text_color() } else { Color32::from_gray(110) };
        ui.painter().text(
            rect.center_top() + Vec2::new(0.0, 20.0),
            egui::Align2::CENTER_CENTER,
            glyph,
            egui::FontId::proportional(20.0),
            gcol,
        );
        ui.painter().text(
            rect.center_bottom() - Vec2::new(0.0, 11.0),
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(11.5),
            tcol,
        );
        enabled && resp.clicked()
    }

    fn draw_main_ui(&mut self, ctx: &egui::Context) {
        let busy = self.shared.lock().unwrap().busy;
        let has_listing = self.listing.is_some();
        let dark = self.theme == ThemeMode::Dark;
        let chrome_bg = if dark {
            Color32::from_rgb(24, 24, 28)
        } else {
            Color32::from_rgb(246, 246, 246)
        };
        let border_col = if dark {
            Color32::from_rgb(48, 50, 56)
        } else {
            Color32::from_rgb(212, 212, 216)
        };

        // 1. Classic WinRAR Menu Bar
        egui::TopBottomPanel::top("menu_bar")
            .frame(Frame::none().fill(chrome_bg).inner_margin(Margin::symmetric(6.0, 2.0)))
            .show(ctx, |ui| {
                egui::menu::bar(ui, |ui| {
                    ui.menu_button("File", |ui| {
                        if ui.button("Open Archive...").clicked() {
                            ui.close_menu();
                            if let Some(p) = dialogs::open_archive_dialog() {
                                self.open_archive(p);
                            }
                        }
                        if ui.button("Create Archive...").clicked() {
                            ui.close_menu();
                            self.show_create = true;
                        }
                        ui.separator();
                        if ui.button("Exit").clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                    ui.menu_button("Commands", |ui| {
                        if ui.add_enabled(has_listing && !busy, egui::Button::new("Extract Here")).clicked() {
                            ui.close_menu();
                            if let Some(l) = self.listing.clone() {
                                self.start_extract(l.archive_path.clone(), ExtractTarget::Here);
                            }
                        }
                        if ui.add_enabled(has_listing && !busy, egui::Button::new("Extract to Folder")).clicked() {
                            ui.close_menu();
                            if let Some(l) = self.listing.clone() {
                                self.start_extract(l.archive_path.clone(), ExtractTarget::ToFolder);
                            }
                        }
                        if ui.add_enabled(has_listing && !busy, egui::Button::new("Smart Extract (BandiZip-style)")).clicked() {
                            ui.close_menu();
                            if let Some(l) = self.listing.clone() {
                                let tgt = Self::smart_extract_target(&l);
                                self.start_extract(l.archive_path.clone(), tgt);
                            }
                        }
                        if ui.add_enabled(has_listing && !busy, egui::Button::new("Extract To...")).clicked() {
                            ui.close_menu();
                            if let Some(l) = self.listing.clone() {
                                if let Some(dir) = dialogs::pick_folder_dialog("Select Extract Folder") {
                                    self.start_extract(l.archive_path.clone(), ExtractTarget::Custom(dir));
                                }
                            }
                        }
                        ui.separator();
                        if ui.add_enabled(has_listing && !busy, egui::Button::new("Test Archive")).clicked() {
                            ui.close_menu();
                            if let Some(l) = self.listing.clone() {
                                self.start(Job::Test(l.archive_path.clone()));
                            }
                        }
                    });
                    ui.menu_button("Tools", |ui| {
                        if ui.button("Clear Current View").clicked() {
                            ui.close_menu();
                            self.listing = None;
                            self.filter.clear();
                        }
                    });
                    ui.menu_button("Options", |ui| {
                        if ui.button("Settings...").clicked() {
                            ui.close_menu();
                            self.show_settings = true;
                        }
                        ui.separator();
                        if ui.selectable_label(self.theme == ThemeMode::Light, "Light Theme (Classic WinRAR)").clicked() {
                            self.theme = ThemeMode::Light;
                            ui.close_menu();
                        }
                        if ui.selectable_label(self.theme == ThemeMode::Dark, "Dark Theme").clicked() {
                            self.theme = ThemeMode::Dark;
                            ui.close_menu();
                        }
                    });
                    ui.menu_button("Help", |ui| {
                        if ui.button("GitHub Repository").clicked() {
                            ui.close_menu();
                            ctx.open_url(egui::OpenUrl::new_tab(GITHUB_URL));
                        }
                        ui.label(RichText::new(format!("RustyRAR v{APP_VERSION} by Sujalx7")).small().weak());
                    });
                });
            });

        // 2. Classic WinRAR Big Icon Toolbar
        egui::TopBottomPanel::top("toolbar")
            .frame(
                Frame::none()
                    .fill(chrome_bg)
                    .stroke(Stroke::new(1.0_f32, border_col))
                    .inner_margin(Margin::symmetric(8.0, 4.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if Self::toolbar_btn(ui, "Add", "➕", ACCENT, !busy) {
                        self.show_create = true;
                    }
                    if Self::toolbar_btn(ui, "Open", "📂", Color32::from_rgb(234, 179, 8), !busy) {
                        if let Some(p) = dialogs::open_archive_dialog() {
                            self.open_archive(p);
                        }
                    }
                    ui.separator();
                    if Self::toolbar_btn(ui, "Extract To", "📤", Color32::from_rgb(59, 130, 246), has_listing && !busy) {
                        if let Some(l) = self.listing.clone() {
                            if let Some(dir) = dialogs::pick_folder_dialog("Select Extract Folder") {
                                self.start_extract(l.archive_path.clone(), ExtractTarget::Custom(dir));
                            }
                        }
                    }
                    if Self::toolbar_btn(ui, "Smart", "⚡", Color32::from_rgb(34, 197, 94), has_listing && !busy) {
                        if let Some(l) = self.listing.clone() {
                            let tgt = Self::smart_extract_target(&l);
                            self.start_extract(l.archive_path.clone(), tgt);
                        }
                    }
                    if Self::toolbar_btn(ui, "Test", "✔", Color32::from_rgb(16, 185, 129), has_listing && !busy) {
                        if let Some(l) = self.listing.clone() {
                            self.start(Job::Test(l.archive_path.clone()));
                        }
                    }
                    ui.separator();
                    if Self::toolbar_btn(ui, "Find", "🔍", Color32::from_rgb(96, 165, 250), has_listing) {
                        // Focus stays on filter box in address bar
                        self.toast = Some("Type in the Filter box on the right to search entries.".into());
                    }
                    if Self::toolbar_btn(ui, "Info", "ℹ", Color32::from_rgb(56, 189, 248), true) {
                        self.show_settings = true;
                    }
                    #[cfg(not(windows))]
                    let set_lbl = "Settings";
                    #[cfg(windows)]
                    let set_lbl = if matches!(self.update, UpdateState::Ready(_) | UpdateState::Manual(_)) { "Settings*" } else { "Settings" };
                    if Self::toolbar_btn(ui, set_lbl, "⚙", Color32::from_rgb(156, 163, 175), true) {
                        self.show_settings = true;
                    }
                });
            });

        // 3. Classic Address Bar Row
        egui::TopBottomPanel::top("addr_bar")
            .frame(
                Frame::none()
                    .fill(chrome_bg)
                    .stroke(Stroke::new(1.0_f32, border_col))
                    .inner_margin(Margin::symmetric(8.0, 4.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if let Some(tex) = &self.logo_tex {
                        ui.image((tex.id(), Vec2::splat(20.0)));
                    }
                    let mut path_txt = self
                        .listing
                        .as_ref()
                        .map(|l| l.archive_path.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "Drop an archive here or click Open...".to_owned());
                    let filter_w = 190.0;
                    let addr_w = (ui.available_width() - filter_w - 22.0).max(160.0);
                    ui.add_enabled(
                        false,
                        egui::TextEdit::singleline(&mut path_txt).desired_width(addr_w),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.filter)
                            .desired_width(filter_w)
                            .hint_text("Filter entries..."),
                    );
                });
            });

        // 4. Classic Bottom Status Bar
        egui::TopBottomPanel::bottom("status_bar")
            .frame(
                Frame::none()
                    .fill(chrome_bg)
                    .stroke(Stroke::new(1.0_f32, border_col))
                    .inner_margin(Margin::symmetric(10.0, 4.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if busy {
                        let (pct, cur_file) = {
                            let s = self.shared.lock().unwrap();
                            (s.progress_pct, s.current_file.clone())
                        };
                        let frac = (pct / 100.0).clamp(0.0, 1.0);
                        ui.add(
                            egui::ProgressBar::new(frac)
                                .desired_width(220.0)
                                .fill(ACCENT)
                                .show_percentage(),
                        );
                        ui.label(cur_file);
                        if ui.button("Cancel").clicked() {
                            self.cancel.cancel();
                        }
                        ctx.request_repaint_after(std::time::Duration::from_millis(60));
                    } else if let Some(err) = &self.last_error {
                        ui.label(RichText::new(err).color(Color32::from_rgb(248, 113, 113)).small());
                    } else if let Some(msg) = &self.toast {
                        ui.label(RichText::new(msg).color(Color32::from_rgb(34, 197, 94)).small());
                    } else if let Some(l) = &self.listing {
                        ui.label(
                            RichText::new(format!(
                                "Total {} folders and {} files  •  {} unpacked ({} packed, {})",
                                l.folder_count,
                                l.entry_count,
                                fmt_bytes(l.total_uncompressed),
                                fmt_bytes(l.archive_size),
                                l.format_label,
                            ))
                            .small(),
                        );
                    } else {
                        ui.label(
                            RichText::new(format!("RustyRAR v{APP_VERSION}  •  ZIP / RAR / 7Z / TAR / ZST  •  Zero WebView2"))
                                .small()
                                .weak(),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new("Made by Sujal🌸").small().weak());
                        #[cfg(windows)]
                        if let UpdateState::Ready(staged) = &self.update {
                            let label = format!("Restart to Update to v{}", staged.version);
                            let button = egui::Button::new(RichText::new(label).color(Color32::WHITE)).fill(ACCENT);
                            if ui.add_enabled(!busy, button).clicked() {
                                self.restart_to_update();
                            }
                        }
                    });
                });
            });

        // Handle drag-and-drop archive opening
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if let Some(first) = dropped.first().filter(|_| !busy) {
            self.open_archive(first.clone());
        }

        // 5. Classic Tight File List Table
        egui::CentralPanel::default().show(ctx, |ui| {
            if let Some(listing) = self.listing.clone() {
                let filter_lower = self.filter.trim().to_lowercase();
                let entries: Vec<&ArchiveEntry> = listing
                    .entries
                    .iter()
                    .filter(|e| {
                        filter_lower.is_empty() || e.path.to_lowercase().contains(&filter_lower)
                    })
                    .collect();

                ScrollArea::both().auto_shrink([false; 2]).show(ui, |ui| {
                    egui::Grid::new("entries_grid")
                        .num_columns(7)
                        .striped(true)
                        .spacing([18.0, 3.0])
                        .min_col_width(68.0)
                        .show(ui, |ui| {
                            ui.strong("Name");
                            ui.strong("Size");
                            ui.strong("Type");
                            ui.strong("Packed");
                            ui.strong("Ratio");
                            ui.strong("Modified");
                            ui.strong("Method");
                            ui.end_row();

                            for e in entries.iter().take(MAX_ROWS) {
                                let icon = if e.is_dir { "📁 " } else { "📄 " };
                                let lock = if e.encrypted { " 🔒" } else { "" };
                                ui.label(format!("{icon}{}{lock}", e.path));
                                ui.label(if e.is_dir {
                                    "".into()
                                } else {
                                    fmt_bytes(e.size)
                                });
                                let ext_type = if e.is_dir {
                                    "File folder".to_owned()
                                } else {
                                    e.name
                                        .rsplit_once('.')
                                        .map(|(_, ext)| format!("{} File", ext.to_ascii_uppercase()))
                                        .unwrap_or_else(|| "File".to_owned())
                                };
                                ui.label(ext_type);
                                ui.label(
                                    e.compressed_size
                                        .map(fmt_bytes)
                                        .unwrap_or_else(|| "".into()),
                                );
                                ui.label(
                                    e.ratio
                                        .map(|r| format!("{r:.1}%"))
                                        .unwrap_or_else(|| "".into()),
                                );
                                ui.label(
                                    e.modified
                                        .as_deref()
                                        .map(|m| m.chars().take(16).collect::<String>().replace('T', " "))
                                        .unwrap_or_else(|| "".into()),
                                );
                                ui.label(e.method.as_deref().unwrap_or(""));
                                ui.end_row();
                            }
                        });
                    if entries.len() > MAX_ROWS {
                        ui.label(format!(
                            "{} more entries are not shown. Use the filter to narrow the list.",
                            entries.len() - MAX_ROWS
                        ));
                    }
                });
            } else {
                ui.vertical_centered(|ui| {
                    ui.add_space(120.0);
                    if let Some(tex) = &self.logo_tex {
                        ui.image((tex.id(), Vec2::splat(96.0)));
                    }
                    ui.add_space(14.0);
                    ui.heading(RichText::new("Drop an archive here to open").size(22.0).strong());
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Supports ZIP, RAR (extract), 7Z, TAR, TAR.GZ, TAR.ZST, GZ, and ZST")
                            .weak(),
                    );
                    ui.add_space(18.0);
                    ui.horizontal(|ui| {
                        ui.add_space(ui.available_width() / 2.0 - 115.0);
                        if ui.button("Open Archive").clicked() {
                            if let Some(p) = dialogs::open_archive_dialog() {
                                self.open_archive(p);
                            }
                        }
                        if ui.button("Create Archive").clicked() {
                            self.show_create = true;
                        }
                    });
                });
            }
        });

        if self.prompt.is_some() {
            egui::Window::new("RustyRAR")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| self.draw_prompt(ui));
        }
        if !self.warnings.is_empty() && !busy {
            let mut open = true;
            egui::Window::new("Please note")
                .open(&mut open)
                .collapsible(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| self.draw_warnings(ui));
            if !open {
                self.warnings.clear();
            }
        }

        // Create Archive modal
        if self.show_create {
            let mut open = self.show_create;
            egui::Window::new("Create Archive")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .default_width(480.0)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        if ui.button("Add Files").clicked() {
                            self.create_inputs.extend(dialogs::pick_files_dialog());
                        }
                        if ui.button("Add Folder").clicked() {
                            if let Some(d) = dialogs::pick_folder_dialog("Select Folder to Compress") {
                                self.create_inputs.push(d);
                            }
                        }
                        if ui.button("Clear").clicked() {
                            self.create_inputs.clear();
                        }
                    });
                    ui.add_space(6.0);
                    Frame::none()
                        .rounding(Rounding::same(6.0))
                        .stroke(Stroke::new(1.0_f32, Color32::from_gray(70)))
                        .inner_margin(Margin::same(8.0))
                        .show(ui, |ui| {
                            if self.create_inputs.is_empty() {
                                ui.label(RichText::new("No files or folders selected.").weak());
                            } else {
                                ScrollArea::vertical().max_height(130.0).show(ui, |ui| {
                                    for p in &self.create_inputs {
                                        ui.label(p.to_string_lossy());
                                    }
                                });
                            }
                        });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.label("Format:");
                        for fmt in [
                            ArchiveFormat::Zip,
                            ArchiveFormat::SevenZ,
                            ArchiveFormat::Rar,
                            ArchiveFormat::TarGz,
                            ArchiveFormat::Tar,
                            ArchiveFormat::Zst,
                        ] {
                            ui.selectable_value(&mut self.create_format, fmt, fmt.label());
                        }
                    });
                    let rar_ready = !self.rar_exe_path.trim().is_empty()
                        && std::path::Path::new(self.rar_exe_path.trim()).is_file();
                    if self.create_format == ArchiveFormat::Rar {
                        if rar_ready {
                            ui.label(
                                RichText::new(format!("Using external Rar.exe: {}", self.rar_exe_path.trim()))
                                    .small()
                                    .color(Color32::from_rgb(89, 195, 123)),
                            );
                        } else {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("Creating .rar requires WinRAR's external Rar.exe.")
                                        .small()
                                        .color(Color32::from_rgb(245, 158, 11)),
                                );
                                if ui.small_button("Configure in Settings").clicked() {
                                    self.show_settings = true;
                                }
                            });
                        }
                    }
                    ui.horizontal(|ui| {
                        ui.label("Compression:");
                        ui.selectable_value(&mut self.create_level, CompressionLevel::Store, "Store");
                        ui.selectable_value(&mut self.create_level, CompressionLevel::Fast, "Fast");
                        ui.selectable_value(&mut self.create_level, CompressionLevel::Normal, "Normal");
                        ui.selectable_value(&mut self.create_level, CompressionLevel::Maximum, "Max");
                    });
                    if self.create_format.supports_encryption() || self.create_format == ArchiveFormat::Rar {
                        ui.horizontal(|ui| {
                            ui.label("Password (optional):");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.create_password)
                                    .password(true)
                                    .desired_width(220.0),
                            );
                        });
                    }
                    ui.add_space(12.0);
                    let can_go = !self.create_inputs.is_empty()
                        && !busy
                        && (self.create_format != ArchiveFormat::Rar || rar_ready);
                    if ui
                        .add_enabled(
                            can_go,
                            egui::Button::new(RichText::new("Create Archive").color(Color32::WHITE))
                                .fill(ACCENT),
                        )
                        .clicked()
                    {
                        let ext = self.create_format.extension();
                        let stem = self
                            .create_inputs
                            .first()
                            .and_then(|p| p.file_stem())
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "archive".into());
                        let default_name = format!("{stem}.{ext}");
                        if let Some(out) = dialogs::save_archive_dialog(&default_name, ext) {
                            let pw = (!self.create_password.is_empty())
                                .then(|| self.create_password.clone());
                            let inputs = self.create_inputs.clone();
                            self.start(Job::Create {
                                inputs,
                                output: out,
                                format: self.create_format,
                                level: self.create_level,
                                password: pw,
                                // The save dialog has already asked.
                                overwrite: true,
                            });
                        }
                    }
                });
            self.show_create = open;
        }

        // Settings modal
        if self.show_settings {
            let mut open = self.show_settings;
            egui::Window::new("Settings")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .default_width(440.0)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Color theme:");
                        ui.selectable_value(&mut self.theme, ThemeMode::Dark, "Dark");
                        ui.selectable_value(&mut self.theme, ThemeMode::Light, "Light");
                    });
                    ui.add_space(8.0);
                    ui.separator();
                    ui.strong("External RAR Encoder (optional, Total Commander style)");
                    ui.label(
                        RichText::new("Point to WinRAR's Rar.exe to enable creating .rar archives without bundling proprietary code.")
                            .small()
                            .weak(),
                    );
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut self.rar_exe_path)
                                    .desired_width(260.0)
                                    .hint_text(r"C:\Program Files\WinRAR\Rar.exe"),
                            )
                            .changed()
                        {
                            Self::save_rar_exe_path(&self.rar_exe_path);
                        }
                        if ui.button("Browse...").clicked() {
                            if let Some(p) = dialogs::pick_rar_exe_dialog() {
                                self.rar_exe_path = p.to_string_lossy().into_owned();
                                Self::save_rar_exe_path(&self.rar_exe_path);
                            }
                        }
                        if ui.button("Auto-detect").clicked() {
                            if let Some(p) = Self::detect_rar_exe() {
                                self.rar_exe_path = p.to_string_lossy().into_owned();
                                Self::save_rar_exe_path(&self.rar_exe_path);
                                self.toast = Some(format!("Found Rar.exe: {}", self.rar_exe_path));
                            } else {
                                self.last_error = Some("Rar.exe not found in default WinRAR paths or PATH.".to_owned());
                            }
                        }
                    });
                    let rar_ok = !self.rar_exe_path.trim().is_empty()
                        && std::path::Path::new(self.rar_exe_path.trim()).is_file();
                    ui.label(
                        RichText::new(if rar_ok {
                            "Status: Rar.exe found — creating .rar archives is enabled."
                        } else {
                            "Status: Not configured (extracting .rar still works built-in)."
                        })
                        .small()
                        .color(if rar_ok {
                            Color32::from_rgb(89, 195, 123)
                        } else {
                            Color32::GRAY
                        }),
                    );
                    ui.separator();
                    #[cfg(windows)]
                    {
                        let mut enabled = self.ctx_menu_enabled;
                        if ui
                            .checkbox(&mut enabled, "Windows Explorer right-click menu (HKCU, no admin)")
                            .changed()
                        {
                            match context_menu::set_enabled(enabled) {
                                Ok(st) => self.ctx_menu_enabled = st.enabled,
                                Err(e) => self.last_error = Some(e),
                            }
                        }
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.strong("Updates");
                            ui.label(RichText::new(format!("Current: v{APP_VERSION}")).weak());
                            if ui
                                .add_enabled(
                                    !matches!(
                                        self.update,
                                        UpdateState::Checking | UpdateState::Downloading(_) | UpdateState::Ready(_)
                                    ),
                                    egui::Button::new("Check now"),
                                )
                                .clicked()
                            {
                                self.start_update(true);
                            }
                        });
                        if ui
                            .checkbox(&mut self.auto_update, "Download updates automatically")
                            .changed()
                        {
                            Self::save_setting("auto_update", self.auto_update.into());
                        }
                        let mut restart = false;
                        match &self.update {
                            UpdateState::Idle => {}
                            UpdateState::Checking => {
                                ui.label(RichText::new("Checking GitHub Releases...").weak());
                            }
                            UpdateState::UpToDate => {
                                ui.label(
                                    RichText::new("You are on the latest version.")
                                        .color(Color32::from_rgb(89, 195, 123)),
                                );
                            }
                            UpdateState::Downloading(version) => {
                                let done = self.shared.lock().unwrap().update_progress;
                                ui.label(format!("Downloading v{version}..."));
                                ui.add(egui::ProgressBar::new(done.min(1.0)).fill(ACCENT).show_percentage());
                            }
                            UpdateState::Ready(staged) => {
                                let label = format!("Restart to Update to v{}", staged.version);
                                restart = ui.add_enabled(!busy, egui::Button::new(label)).clicked();
                            }
                            UpdateState::Manual(info) => {
                                ui.label(
                                    RichText::new(format!("New version v{} available!", info.latest_version))
                                        .color(ACCENT)
                                        .strong(),
                                );
                                ui.hyperlink_to("Open the release page", &info.release_url);
                            }
                            UpdateState::Failed(e) => {
                                ui.label(RichText::new(e).color(ERROR_COLOR).small());
                            }
                        }
                        if restart {
                            self.restart_to_update();
                        }
                        ui.separator();
                    }
                    ui.horizontal(|ui| {
                        ui.hyperlink_to("Project page", GITHUB_URL);
                        ui.label("— based on");
                        ui.hyperlink_to("RustyRAR by Sujalx7", ORIGINAL_URL);
                    });
                });
            self.show_settings = open;
        }
    }
}

impl eframe::App for RustyRarApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.apply_theme(ctx);
        self.poll_shared();
        match self.mode {
            LaunchMode::QuickExtract { .. } | LaunchMode::QuickCreate { .. } => {
                self.draw_quick_mode(ctx);
            }
            LaunchMode::Normal(_) => {
                self.draw_main_ui(ctx);
            }
        }
    }
}

fn main() -> eframe::Result<()> {
    #[cfg(windows)]
    {
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        if let [first, rest @ ..] = &args[..] {
            if first == update_install::APPLY_UPDATE {
                update_install::apply(rest);
                return Ok(());
            }
        }
    }
    let mode = parse_launch_mode();
    let is_quick = matches!(
        mode,
        LaunchMode::QuickExtract { .. } | LaunchMode::QuickCreate { .. }
    );
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(APP_TITLE)
        .with_app_id("dev.rustyrar.app")
        .with_inner_size(if is_quick {
            [480.0, 230.0]
        } else {
            [1040.0, 680.0]
        })
        .with_min_inner_size(if is_quick {
            [400.0, 200.0]
        } else {
            [720.0, 460.0]
        });
    if let Some(icon) = load_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        APP_TITLE,
        options,
        Box::new(move |cc| Ok(Box::new(RustyRarApp::new(cc, mode)))),
    )
}
