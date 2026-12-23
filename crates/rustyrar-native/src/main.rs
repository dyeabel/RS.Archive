#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod batch;
#[cfg(windows)]
mod context_menu;
mod dialogs;
mod entries;
mod hash;
mod opened;
#[cfg(windows)]
mod shell;
#[cfg(windows)]
mod update_install;
#[cfg(windows)]
mod updater;
#[cfg(windows)]
mod verbs;

use eframe::egui::{
    self, Align, Color32, Frame, Layout, Margin, RichText,
    Rounding, ScrollArea, Stroke, Vec2,
};
use rustyrar_core::{
    create_archive, detect_by_extension, detect_format, edit_archive, extract_archive, list_archive,
    test_archive, ArchiveEdit, ArchiveEntry, ArchiveFormat, ArchiveListing, CancelToken,
    CompressionLevel, CreateOptions, EditOptions, ExtractOptions, ExtractTarget, InputState,
    OperationSummary, ProgressTracker, RustyRarError, Sources, TestSummary, unique_path,
};
use entries::EntryAction;
use opened::OpenWith;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

/// Folders with unpacked files that other programs use; the process number follows.
const TEMP_PREFIX: &str = "RustyRAR-drag-";
const APP_TITLE: &str = "RustyRAR";
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const GITHUB_URL: &str = "https://github.com/dyeabel/Rustyrar";
const ORIGINAL_URL: &str = "https://github.com/Sujalx77/Rustyrar";
const ERROR_COLOR: Color32 = Color32::from_rgb(248, 113, 113);
const OK_COLOR: Color32 = Color32::from_rgb(34, 197, 94);
/// Sizes in MB. FAT32 takes files of up to 4 GB less one byte.
const PART_SIZES: [(&str, u64); 6] = [
    ("Do not split", 0),
    ("10 MB", 10),
    ("25 MB (e-mail)", 25),
    ("100 MB", 100),
    ("700 MB", 700),
    ("4 GB (FAT32)", 4095),
];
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

enum LaunchMode {
    /// Open archives, or offer to pack other files.
    Normal(Vec<PathBuf>),
    /// The window for a new archive, with these files.
    Create(Vec<PathBuf>),
    /// The window for extracting these archives.
    Extract(Vec<PathBuf>),
    /// A small window that shows only the progress.
    Quick(Vec<Job>),
}

/// The name for an archive of these files, without an extension, and the folder it goes to.
fn archive_place(inputs: &[PathBuf]) -> (Option<PathBuf>, String) {
    let folder = inputs.first().and_then(|p| p.parent()).filter(|p| !p.as_os_str().is_empty());
    let name = match inputs {
        [one] if one.is_dir() => one.file_name(),
        [one] => one.file_stem(),
        // Several files are named after the folder they are in.
        _ => folder.and_then(Path::file_name),
    };
    let name = name.map_or("Archive".into(), |n| n.to_string_lossy().into_owned());
    (folder.map(Path::to_path_buf), name)
}

/// A command of the Explorer menu or of the command line.
fn command(name: &str, paths: Vec<PathBuf>) -> Option<LaunchMode> {
    let extract = |target: ExtractTarget| {
        let job = |archive| Job::Extract {
            archive,
            target: target.clone(),
            selected: Vec::new(),
            overwrite: false,
            unlimited: false,
        };
        // Parts of one split archive are a single archive.
        let mut archives: Vec<PathBuf> = paths.iter().map(|p| rustyrar_core::first_volume(p)).collect();
        let mut seen = std::collections::HashSet::new();
        archives.retain(|a| seen.insert(a.clone()));
        LaunchMode::Quick(archives.into_iter().map(job).collect())
    };
    let pack = |format: ArchiveFormat| {
        let (folder, name) = archive_place(&paths);
        let file = format!("{name}.{}", format.extension());
        // Nobody can be asked, so an existing archive keeps its name.
        let output = unique_path(&folder.map_or(PathBuf::from(&file), |f| f.join(&file)));
        LaunchMode::Quick(vec![Job::quick_create(paths.clone(), output, format)])
    };
    if paths.is_empty() {
        return None;
    }
    Some(match name {
        "open" => LaunchMode::Normal(paths),
        "extract-files" => LaunchMode::Extract(paths),
        "extract-here" => extract(ExtractTarget::Here),
        "extract-to-folder" => extract(ExtractTarget::ToFolder),
        "test" => LaunchMode::Quick(paths.into_iter().map(Job::Test).collect()),
        "add" => LaunchMode::Create(paths),
        "add-7z" => pack(ArchiveFormat::SevenZ),
        "add-zip" => pack(ArchiveFormat::Zip),
        "checksums" => LaunchMode::Quick(vec![Job::Hash(paths)]),
        _ => return None,
    })
}

fn parse_launch_mode(args: Vec<std::ffi::OsString>) -> LaunchMode {
    let paths = |args: &[std::ffi::OsString]| args.iter().map(PathBuf::from).collect::<Vec<_>>();
    let first = args.first().and_then(|a| a.to_str()).unwrap_or_default().to_ascii_lowercase();
    if first == "extract" {
        let to_folder = args.iter().any(|a| a == "--to-folder");
        let archives: Vec<_> = args[1..]
            .iter()
            .filter(|a| !a.as_encoded_bytes().starts_with(b"--"))
            .cloned()
            .collect();
        let name = if to_folder { "extract-to-folder" } else { "extract-here" };
        if let Some(mode) = command(name, paths(&archives)) {
            return mode;
        }
    }
    if first == "create" && args.len() >= 3 {
        let output = unique_path(&PathBuf::from(&args[1]));
        return LaunchMode::Quick(vec![Job::quick_create(paths(&args[2..]), output, ArchiveFormat::Zip)]);
    }
    // A file with such a name is opened instead.
    if matches!(&*first, "add" | "add-7z" | "add-zip" | "test" | "checksums") && args.len() >= 2 {
        if let Some(mode) = command(&first, paths(&args[1..])) {
            return mode;
        }
    }
    LaunchMode::Normal(paths(&args).into_iter().filter(|p| p.exists()).collect())
}

/// One background operation. Kept after it ends, so that it can be repeated with a password
/// or with permission to overwrite.
#[derive(Clone)]
enum Job {
    Open(PathBuf),
    Extract {
        archive: PathBuf,
        target: ExtractTarget,
        /// Entries to extract; all of them when empty.
        selected: Vec<String>,
        overwrite: bool,
        unlimited: bool,
    },
    Edit {
        archive: PathBuf,
        edit: ArchiveEdit,
    },
    Batch {
        tasks: Vec<batch::Task>,
        into: Option<PathBuf>,
        password: Option<String>,
    },
    Create {
        inputs: Vec<PathBuf>,
        output: PathBuf,
        format: ArchiveFormat,
        level: CompressionLevel,
        password: Option<String>,
        overwrite: bool,
        part_size: Option<u64>,
        /// Read the finished archive back and compare it with the files.
        verify: bool,
        /// Then move the files to the Recycle Bin.
        remove_originals: bool,
    },
    Test(PathBuf),
    /// Unpack one file and open it in a program.
    OpenEntry {
        archive: PathBuf,
        entry: String,
        with: OpenWith,
    },
    Hash(Vec<PathBuf>),
}

enum JobOutput {
    Opened(ArchiveListing),
    Extracted(OperationSummary),
    /// With a note on what followed.
    Created(OperationSummary, String),
    Tested(TestSummary),
    Edited(OperationSummary, ArchiveListing),
    BatchDone,
    Unpacked(opened::Unpacked),
    Hashed(Vec<hash::HashRow>),
}

/// What a running job needs besides its own settings.
struct JobEnv {
    password: Option<String>,
    rar_exe: PathBuf,
    cancel: CancelToken,
    shared: Arc<Mutex<SharedState>>,
    ctx: egui::Context,
}

impl JobEnv {
    #[cfg(test)]
    fn for_test() -> Self {
        Self {
            password: None,
            rar_exe: PathBuf::new(),
            cancel: CancelToken::new(),
            shared: Arc::default(),
            ctx: egui::Context::default(),
        }
    }

    fn tracker(&self) -> ProgressTracker {
        let progress = self.shared.clone();
        ProgressTracker::new("job", 0, 0, move |ev| {
            if let Ok(mut s) = progress.lock() {
                s.progress_pct = ev.percent as f32;
                s.current_file = format!("{}{}", s.stage, ev.current_file);
            }
        })
    }
}

impl Job {
    fn quick_create(inputs: Vec<PathBuf>, output: PathBuf, format: ArchiveFormat) -> Self {
        Job::Create {
            inputs,
            output,
            format,
            level: CompressionLevel::Normal,
            password: None,
            overwrite: false,
            part_size: None,
            verify: RustyRarApp::load_setting("verify_new_archives").and_then(|v| v.as_bool()) != Some(false),
            remove_originals: false,
        }
    }

    /// The existing archive this job reads.
    fn archive(&self) -> Option<&Path> {
        match self {
            Job::Open(p)
            | Job::Test(p)
            | Job::Extract { archive: p, .. }
            | Job::Edit { archive: p, .. }
            | Job::OpenEntry { archive: p, .. } => Some(p),
            Job::Create { .. } | Job::Batch { .. } | Job::Hash(_) => None,
        }
    }

    fn describe(&self) -> String {
        let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match self {
            Job::Open(p) => format!("Opening {}...", name(p)),
            Job::Extract { archive, .. } => format!("Extracting {}...", name(archive)),
            Job::Create { output, .. } => format!("Creating {}...", name(output)),
            Job::Test(p) => format!("Testing {}...", name(p)),
            Job::Edit { archive, .. } => format!("Changing {}...", name(archive)),
            Job::OpenEntry { entry, .. } => format!("Opening {entry}..."),
            Job::Hash(_) => "Calculating checksums...".to_owned(),
            Job::Batch { tasks, .. } => format!("Extracting {} archives...", tasks.len()),
        }
    }

    fn run(self, env: &JobEnv) -> Result<JobOutput, RustyRarError> {
        let tracker = &env.tracker();
        let cancel = &env.cancel;
        let archive_password = env.password.clone();
        match self {
            Job::Open(path) => {
                list_archive(&path, archive_password.as_deref()).map(JobOutput::Opened)
            }
            Job::Test(path) => test_archive(&path, archive_password.as_deref(), tracker, cancel)
                .map(JobOutput::Tested),
            Job::OpenEntry { archive, entry, .. } => {
                opened::unpack(&archive, &entry, env).map(JobOutput::Unpacked)
            }
            Job::Hash(paths) => hash::run(&paths, env).map(JobOutput::Hashed),
            Job::Extract {
                archive,
                target,
                selected,
                overwrite,
                unlimited,
            } => {
                let opts = ExtractOptions {
                    archive_path: archive,
                    target,
                    password: archive_password,
                    selected_entries: selected,
                    overwrite,
                    max_output_bytes: unlimited.then_some(u64::MAX),
                };
                extract_archive(&opts, 0, tracker, cancel).map(JobOutput::Extracted)
            }
            Job::Edit { archive, edit } => {
                let opts = EditOptions {
                    archive_path: archive,
                    password: archive_password,
                    edit,
                };
                let sum = edit_archive(&opts, tracker, cancel)?;
                let listing = list_archive(&opts.archive_path, opts.password.as_deref())?;
                Ok(JobOutput::Edited(sum, listing))
            }
            Job::Batch {
                tasks,
                into,
                password,
            } => {
                batch::run(tasks, into, password, env);
                Ok(JobOutput::BatchDone)
            }
            Job::Create {
                inputs,
                output,
                format,
                level,
                password,
                overwrite,
                part_size,
                verify,
                remove_originals,
            } => {
                let sources = verify
                    .then(|| Sources::scan(&inputs, &output))
                    .transpose()?;
                let mut sum = if format == ArchiveFormat::Rar {
                    create_rar_external(&env.rar_exe, &inputs, &output, level, password.as_deref(), cancel)?
                } else {
                    let opts = CreateOptions {
                        inputs,
                        output_path: output,
                        format,
                        level,
                        password: password.clone(),
                        threads: 0,
                        overwrite,
                        part_size,
                    };
                    create_archive(&opts, tracker, cancel)?
                };
                let note = match sources {
                    Some(sources) => {
                        check_created(&sources, &mut sum, password.as_deref(), remove_originals, tracker, env)?
                    }
                    None => String::new(),
                };
                Ok(JobOutput::Created(sum, note))
            }
        }
    }
}

/// Compare a new archive with the files it was made from. Only then can they go to the
/// Recycle Bin. Returns a note for the status bar.
fn check_created(
    sources: &Sources,
    sum: &mut OperationSummary,
    password: Option<&str>,
    remove_originals: bool,
    tracker: &ProgressTracker,
    env: &JobEnv,
) -> Result<String, RustyRarError> {
    env.shared.lock().unwrap().stage = "Checking ";
    let states = sources
        .verify(&sum.output_path, password, tracker, &env.cancel)
        .map_err(|e| match e {
            RustyRarError::Cancelled => RustyRarError::Other(
                "The check was cancelled. The archive exists, and the original files were kept."
                    .to_owned(),
            ),
            e => e,
        })?;
    let mut packed = Vec::new();
    for (path, state) in states {
        match state {
            InputState::Packed => packed.push(path),
            InputState::PackedAround if remove_originals => sum.warnings.push(format!(
                "'{}' was kept: the new archive is in it",
                path.display()
            )),
            InputState::PackedAround => {}
            InputState::Incomplete => sum.warnings.push(format!(
                "'{}' changed while it was packed, or was not packed completely{}",
                path.display(),
                if remove_originals { "; it was kept" } else { "" }
            )),
        }
    }
    if !remove_originals {
        return Ok(", checked".to_owned());
    }
    #[cfg(windows)]
    {
        let kept = shell::recycle(&packed);
        let moved = packed.len() - kept.len();
        for (path, reason) in kept {
            sum.warnings.push(format!("'{}' was kept: {reason}", path.display()));
        }
        Ok(format!(", checked, {moved} originals moved to the Recycle Bin"))
    }
    #[cfg(not(windows))]
    Ok(", checked".to_owned())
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
    BatchItem(batch::TaskResult),
    LaunchFailed(String),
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
    /// Shown before the current file.
    stage: &'static str,
    current_file: String,
    progress_pct: f32,
    #[cfg(windows)]
    update_progress: f32,
    events: Vec<Event>,
}

struct RustyRarApp {
    theme: ThemeMode,
    /// Only the progress of the jobs is shown.
    quick: bool,
    /// Jobs that follow the running one, and the results of those before it.
    queue: VecDeque<Job>,
    results: Vec<(String, Result<String, String>)>,
    logo_tex: Option<egui::TextureHandle>,

    // Open archive state
    listing: Option<Arc<ArchiveListing>>,
    /// Password entered for the archive at `password_path`.
    archive_password: Option<String>,
    password_path: Option<PathBuf>,
    filter: String,
    view: entries::EntryView,
    edit_dialog: Option<entries::EditDialog>,
    batch: Option<batch::Batch>,
    show_info: bool,
    hashes: Option<Vec<hash::HashRow>>,

    // Files that are open in other programs
    opened: Vec<opened::OpenedFile>,
    looked: Option<std::time::Instant>,
    /// The file that the running job puts back, and its version.
    saving: Option<(usize, Option<(std::time::SystemTime, u64)>)>,
    ask_close: bool,
    closing: bool,
    text_editor: String,
    /// Files dragged out of archives; their targets may read them until the program ends.
    #[cfg(windows)]
    dragged: Vec<tempfile::TempDir>,
    last_error: Option<String>,
    toast: Option<String>,

    // Create archive modal
    show_create: bool,
    create_inputs: Vec<PathBuf>,
    create_format: ArchiveFormat,
    create_level: CompressionLevel,
    create_password: String,
    /// Index into `PART_SIZES`; one past its end means `create_part_mb`.
    create_part: usize,
    create_part_mb: u64,
    create_verify: bool,
    remove_originals: bool,

    // Settings modal
    show_settings: bool,
    rar_exe_path: String,
    #[cfg(windows)]
    ctx_menu_enabled: bool,
    #[cfg(windows)]
    file_types_enabled: bool,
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

        let saved_rar = Self::load_rar_exe_path()
            .or_else(|| Self::detect_rar_exe().map(|p| p.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let mut app = Self {
            theme: ThemeMode::Dark,
            quick: matches!(mode, LaunchMode::Quick(_)),
            queue: VecDeque::new(),
            results: Vec::new(),
            logo_tex,
            listing: None,
            archive_password: None,
            password_path: None,
            filter: String::new(),
            view: Default::default(),
            edit_dialog: None,
            batch: None,
            show_info: false,
            hashes: None,
            opened: Vec::new(),
            looked: None,
            saving: None,
            ask_close: false,
            closing: false,
            text_editor: Self::load_setting("text_editor")
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default(),
            #[cfg(windows)]
            dragged: Vec::new(),
            last_error: None,
            toast: None,
            show_create: false,
            create_inputs: Vec::new(),
            create_format: ArchiveFormat::Zip,
            create_level: CompressionLevel::Normal,
            create_password: String::new(),
            create_part: 0,
            create_part_mb: 50,
            create_verify: Self::load_setting("verify_new_archives").and_then(|v| v.as_bool())
                != Some(false),
            remove_originals: false,
            show_settings: false,
            rar_exe_path: saved_rar,
            #[cfg(windows)]
            ctx_menu_enabled: context_menu::menu_enabled(),
            #[cfg(windows)]
            file_types_enabled: context_menu::file_types_enabled(),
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
            LaunchMode::Normal(paths) => match &paths[..] {
                // Whatever Explorer was told to open with this program.
                [one] if one.is_file() => app.open_archive(one.clone()),
                _ => app.receive(paths),
            },
            LaunchMode::Create(inputs) => {
                app.create_inputs = inputs;
                app.show_create = true;
            }
            LaunchMode::Extract(archives) => {
                app.batch.get_or_insert_with(Default::default).add(archives);
            }
            LaunchMode::Quick(jobs) => {
                app.queue = jobs.into();
                app.next_job();
            }
        }
        *app.view.flat() = Self::load_setting("flat_view").and_then(|v| v.as_bool()) == Some(true);
        #[cfg(windows)]
        if !app.quick {
            thread::spawn(|| {
                update_install::clean_up();
                shell::clean_up_temp();
                context_menu::repair();
            });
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

    /// Files and folders dropped on the window, or given on the command line.
    fn receive(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        if self.show_create {
            self.create_inputs.extend(paths);
            return;
        }
        let editing = self.listing.is_some() && self.view.editable;
        // A .docx or .jar is a ZIP inside, but next to an open archive it is a file to add.
        let is_archive = |p: &PathBuf| {
            p.is_file() && (detect_by_extension(p).is_ok() || (!editing && detect_format(p).is_ok()))
        };
        if paths.iter().all(is_archive) {
            let collecting = self.batch.is_some();
            let mut batch = self.batch.take().unwrap_or_default();
            batch.add(paths);
            match batch.single() {
                Some(one) if !collecting => self.open_archive(one),
                _ => self.batch = Some(batch),
            }
        } else if editing {
            self.offer_to_add(paths);
        } else {
            self.create_inputs = paths;
            self.show_create = true;
        }
    }

    fn window_open(&self) -> bool {
        self.show_create
            || self.show_settings
            || self.batch.is_some()
            || self.prompt.is_some()
            || self.edit_dialog.is_some()
            || self.show_info
            || self.ask_close
            || self.hashes.is_some()
            || self.opened.iter().any(opened::OpenedFile::asks)
            || !self.warnings.is_empty()
    }

    fn start_extract(&mut self, archive: PathBuf, target: ExtractTarget) {
        self.start(Job::Extract {
            archive,
            target,
            selected: Vec::new(),
            overwrite: false,
            unlimited: false,
        });
    }

    /// Start the next job of the small window. It closes when everything went well, unless it
    /// has something to show.
    fn next_job(&mut self) {
        if let Some(job) = self.queue.pop_front() {
            return self.start(job);
        }
        let silent = matches!(self.last_job, Some(Job::Create { .. } | Job::Extract { .. }));
        if silent && self.warnings.is_empty() && self.results.iter().all(|(_, r)| r.is_ok()) {
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// Note how a job of the small window ended.
    fn job_ended(&mut self, result: Result<String, String>) {
        let name = match &self.last_job {
            Some(Job::Create { output, .. }) => Some(output.as_path()),
            Some(job) => job.archive(),
            None => None,
        };
        let name = name.and_then(Path::file_name).unwrap_or_default().to_string_lossy().into_owned();
        self.results.push((name, result));
        self.next_job();
    }

    fn start(&mut self, job: Job) {
        if self.shared.lock().unwrap().busy {
            return;
        }
        if let Some(path) = job.archive() {
            // Archives that are extracted together often share a password.
            if self.password_path.as_deref() != Some(path) && !self.quick {
                self.archive_password = None;
                self.password_path = Some(path.to_path_buf());
            }
        }
        self.status = job.describe();
        self.last_job = Some(job.clone());
        self.prompt = None;
        self.last_error = None;
        self.toast = None;
        if !self.quick {
            self.warnings.clear();
        }
        self.cancel = CancelToken::new();

        let env = JobEnv {
            password: self.archive_password.clone(),
            rar_exe: PathBuf::from(self.rar_exe_path.trim()),
            cancel: self.cancel.clone(),
            shared: self.shared.clone(),
            ctx: self.ctx.clone(),
        };
        {
            let mut s = self.shared.lock().unwrap();
            s.busy = true;
            s.stage = "";
            s.progress_pct = 0.0;
            s.current_file.clear();
        }
        thread::spawn(move || {
            let res = job.run(&env);
            {
                let mut s = env.shared.lock().unwrap();
                s.busy = false;
                s.events.push(Event::Job(res));
            }
            env.ctx.request_repaint();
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
        if self.opened.iter().any(opened::OpenedFile::unsaved) {
            self.last_error = Some("Save the changed files to the archive first.".to_owned());
            return;
        }
        let open: Vec<_> = self
            .listing
            .iter()
            .map(|l| l.archive_path.clone().into_os_string())
            .collect();
        match staged.restart(&open) {
            Ok(()) => {
                // The new version waits for this one to end.
                self.closing = true;
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => self.last_error = Some(e),
        }
    }

    fn poll_shared(&mut self) {
        let events = std::mem::take(&mut self.shared.lock().unwrap().events);
        for event in events {
            match event {
                Event::Job(Ok(output)) => {
                    self.job_finished(output);
                    if self.quick {
                        self.job_ended(Ok(self.toast.clone().unwrap_or_default()));
                    }
                }
                Event::Job(Err(e)) => self.job_failed(e),
                Event::BatchItem(done) => {
                    if let Some(batch) = &mut self.batch {
                        batch.finished(done);
                    }
                }
                Event::LaunchFailed(text) => self.last_error = Some(text),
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
                self.warnings.extend(sum.warnings);
            }
            JobOutput::Created(sum, note) => {
                if let Some(Job::Create { password, .. }) = &self.last_job {
                    self.archive_password = password.clone();
                    self.password_path = Some(sum.output_path.clone());
                }
                let toast = format!(
                    "Created {} ({} files, {}) in {:.2}s{note}",
                    sum.output_path.file_name().unwrap_or_default().to_string_lossy(),
                    sum.files_processed,
                    fmt_bytes(sum.bytes_processed),
                    sum.elapsed_ms as f64 / 1000.0
                );
                if !self.quick {
                    self.show_create = false;
                    self.create_password.clear();
                    self.create_inputs.clear();
                    self.remove_originals = false;
                    self.open_archive(sum.output_path);
                }
                self.toast = Some(toast);
                self.warnings.extend(sum.warnings);
            }
            JobOutput::Edited(sum, listing) => {
                let done = match &self.last_job {
                    Some(Job::Edit { edit: ArchiveEdit::Add { .. }, .. }) => "Added",
                    Some(Job::Edit { edit: ArchiveEdit::Delete(_), .. }) => "Deleted",
                    Some(Job::Edit { edit: ArchiveEdit::Replace { .. }, .. }) => "Saved",
                    _ => "Renamed",
                };
                let count = match sum.files_processed {
                    1 => "1 entry".to_owned(),
                    n => format!("{n} entries"),
                };
                self.toast = Some(format!("{done} {count}"));
                self.warnings.extend(sum.warnings);
                self.saved_back(Ok(()));
                // A file may go back to an archive that is no longer shown.
                if self.listing.as_ref().is_some_and(|l| l.archive_path == listing.archive_path) {
                    self.listing = Some(Arc::new(listing));
                }
            }
            JobOutput::Hashed(rows) => {
                self.toast = Some("Checksums are ready".to_owned());
                self.hashes = Some(rows);
            }
            JobOutput::Unpacked(unpacked) => {
                let Some(Job::OpenEntry { archive, entry, with }) = self.last_job.clone() else {
                    return;
                };
                let (editor, shared) = (self.text_editor.clone(), self.shared.clone());
                opened::launch(unpacked.file.clone(), with, editor, shared, self.ctx.clone());
                let password = self.archive_password.clone();
                let editable = self.view.editable;
                self.opened.push(opened::OpenedFile::new(archive, password, editable, entry, unpacked));
                self.toast = Some("Changes that you save in the program can go back to the archive".to_owned());
            }
            JobOutput::BatchDone => match self.batch.as_ref().map(|b| b.summary()) {
                Some(Ok(text)) => self.toast = Some(text),
                Some(Err(text)) => self.last_error = Some(text),
                None => {}
            },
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
        let can_overwrite = matches!(
            self.last_job,
            Some(Job::Extract { .. } | Job::Edit { edit: ArchiveEdit::Add { .. }, .. })
        );
        let password = |wrong| Prompt::Password {
            input: String::new(),
            wrong,
        };
        match error {
            RustyRarError::PasswordRequired => self.prompt = Some(password(false)),
            RustyRarError::InvalidPassword => self.prompt = Some(password(true)),
            RustyRarError::AlreadyExists(path) if can_overwrite => {
                self.prompt = Some(Prompt::Overwrite(path));
            }
            RustyRarError::SizeLimit(limit) if matches!(self.last_job, Some(Job::Extract { .. })) => self.prompt = Some(Prompt::SizeLimit(limit)),
            e if self.quick => {
                if matches!(e, RustyRarError::Cancelled) {
                    self.queue.clear();
                }
                self.job_ended(Err(e.to_string()));
            }
            e => {
                self.saved_back(Err(e.to_string()));
                self.last_error = Some(e.to_string());
            }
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
            let text = "Cancelled.".to_owned();
            if self.quick {
                self.job_ended(Err(text));
            } else {
                self.saved_back(Err(text.clone()));
                self.last_error = Some(text);
            }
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
            (
                Prompt::Overwrite(_),
                Job::Extract { overwrite, .. }
                | Job::Edit { edit: ArchiveEdit::Add { overwrite, .. }, .. },
            ) => *overwrite = true,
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
                let (doing, done) = match &self.last_job {
                    Some(Job::Create { .. }) => ("Creating Archive", "Archive Created"),
                    Some(Job::Test(_)) => ("Testing", "Tested"),
                    Some(Job::Hash(_)) => ("Calculating Checksums", "Checksums"),
                    _ => ("Extracting", "Extracted"),
                };
                let failed = self.results.iter().any(|(_, r)| r.is_err());
                let title = match (busy || self.prompt.is_some(), failed) {
                    (true, _) => doing,
                    (false, true) => "Not Everything Was Done",
                    (false, false) => done,
                };
                ui.heading(RichText::new(format!("RustyRAR — {title}")).size(18.0).strong());
                ui.add_space(8.0);
                if self.prompt.is_some() {
                    if let Some(archive) = self.last_job.as_ref().and_then(Job::archive) {
                        let name = archive.file_name().unwrap_or_default().to_string_lossy();
                        ui.label(RichText::new(name).strong());
                    }
                    self.draw_prompt(ui);
                    return;
                }
                if busy {
                    ui.label(RichText::new(&self.status).color(Color32::GRAY));
                    let all = self.results.len() + 1 + self.queue.len();
                    if all > 1 {
                        ui.label(RichText::new(format!("{} of {all}", self.results.len() + 1)).small().weak());
                    }
                    ui.add_space(12.0);
                    ui.add(
                        egui::ProgressBar::new((pct / 100.0).clamp(0.0, 1.0))
                            .desired_width(400.0)
                            .fill(ACCENT)
                            .show_percentage(),
                    );
                    if !cur_file.is_empty() {
                        ui.add_space(4.0);
                        ui.add(egui::Label::new(RichText::new(cur_file).small().weak()).truncate());
                    }
                    ui.add_space(14.0);
                    if ui.button("Cancel").clicked() {
                        self.queue.clear();
                        self.cancel.cancel();
                    }
                    return;
                }
                if ui.button("Close").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                ui.add_space(8.0);
                if let Some(rows) = &self.hashes {
                    hash::draw(ui, rows);
                    return;
                }
                ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
                    for (name, result) in &self.results {
                        ui.horizontal_wrapped(|ui| {
                            let (icon, color, text) = match result {
                                Ok(text) => ("✔", OK_COLOR, text),
                                Err(text) => ("✖", ERROR_COLOR, text),
                            };
                            ui.label(RichText::new(icon).color(color));
                            ui.label(RichText::new(name).strong());
                            ui.label(RichText::new(text).color(color).small());
                        });
                    }
                    for warning in &self.warnings {
                        ui.label(RichText::new(format!("• {warning}")).small());
                    }
                });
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
                            self.receive(dialogs::open_archives_dialog());
                        }
                        if ui.button("Extract Several Archives...").clicked() {
                            ui.close_menu();
                            self.batch.get_or_insert_with(Default::default);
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
                    ui.add_enabled_ui(has_listing, |ui| {
                        ui.menu_button("Edit", |ui| {
                            if let Some(action) = Self::entry_menu(ui, &self.view, !busy) {
                                self.entry_action(action);
                            }
                        });
                    });
                    ui.menu_button("Tools", |ui| {
                        if ui.add_enabled(!busy, egui::Button::new("CRC-32 and SHA-256 of Files...")).clicked() {
                            ui.close_menu();
                            let files = dialogs::pick_files_dialog();
                            if !files.is_empty() {
                                self.start(Job::Hash(files));
                            }
                        }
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
                        if ui.checkbox(self.view.flat(), "Flat View (files of all folders)").changed() {
                            Self::save_setting("flat_view", (*self.view.flat()).into());
                            ui.close_menu();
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
                        self.receive(dialogs::open_archives_dialog());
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
                    let file = self.view.selected_count() == 1 && self.view.selected_rows().all(|r| !r.is_dir);
                    if Self::toolbar_btn(ui, "Edit", "📝", Color32::from_rgb(168, 85, 247), has_listing && file && !busy) {
                        self.entry_action(EntryAction::Open(OpenWith::Editor));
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
                        self.show_info = !self.show_info;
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
                    let up = ui.add_enabled(has_listing && !self.view.dir().is_empty(), egui::Button::new("⬆"));
                    if up.on_hover_text("Up one folder (Backspace)").clicked() {
                        self.view.go_up();
                    }
                    let mut path_txt = self
                        .listing
                        .as_ref()
                        .map(|l| {
                            let inside = self.view.dir().replace('/', std::path::MAIN_SEPARATOR_STR);
                            l.archive_path.join(inside).to_string_lossy().trim_end_matches(['/', '\\']).to_owned()
                        })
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
                        let selected = match self.view.selected_count() {
                            0 => String::new(),
                            n => format!("{n} selected  •  "),
                        };
                        ui.label(
                            RichText::new(format!(
                                "{selected}Total {} folders and {} files  •  {} unpacked ({} packed, {})",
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
        if !busy {
            self.receive(dropped);
        }

        // 5. Classic Tight File List Table
        egui::CentralPanel::default().show(ctx, |ui| {
            if let Some(listing) = self.listing.clone() {
                self.draw_entries(ui, &listing, busy);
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
                            self.receive(dialogs::open_archives_dialog());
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

        self.watch_opened(ctx, busy);
        self.draw_opened(ctx, busy);
        self.draw_closing(ctx);
        self.draw_info(ctx);
        if let Some(rows) = &self.hashes {
            let mut open = true;
            egui::Window::new("CRC-32 and SHA-256")
                .open(&mut open)
                .collapsible(false)
                .default_size([660.0, 360.0])
                .show(ctx, |ui| hash::draw(ui, rows));
            if !open {
                self.hashes = None;
            }
        }
        self.draw_edit_dialog(ctx, busy);
        self.draw_batch(ctx, busy);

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
                    let can_split = matches!(self.create_format, ArchiveFormat::Zip | ArchiveFormat::SevenZ);
                    if can_split {
                        ui.horizontal(|ui| {
                            ui.label("Split into parts of:");
                            let custom = PART_SIZES.len();
                            let label = |i: usize| PART_SIZES.get(i).map_or("Other size", |p| p.0);
                            egui::ComboBox::from_id_salt("part_size")
                                .selected_text(label(self.create_part))
                                .show_ui(ui, |ui| {
                                    for i in 0..=custom {
                                        ui.selectable_value(&mut self.create_part, i, label(i));
                                    }
                                });
                            if self.create_part == custom {
                                ui.add(egui::DragValue::new(&mut self.create_part_mb).range(1..=1_000_000));
                                ui.label("MB");
                            }
                        });
                    }
                    if ui
                        .checkbox(&mut self.create_verify, "Check the archive against the files when it is done")
                        .changed()
                    {
                        Self::save_setting("verify_new_archives", self.create_verify.into());
                    }
                    #[cfg(windows)]
                    ui.add_enabled(
                        self.create_verify,
                        egui::Checkbox::new(
                            &mut self.remove_originals,
                            "Then move the original files to the Recycle Bin",
                        ),
                    );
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
                        let (folder, stem) = archive_place(&self.create_inputs);
                        let default_name = format!("{stem}.{ext}");
                        if let Some(out) = dialogs::save_archive_dialog(folder.as_deref(), &default_name, ext) {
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
                                part_size: Some(match PART_SIZES.get(self.create_part) {
                                    Some((_, mb)) => *mb,
                                    None => self.create_part_mb,
                                })
                                .filter(|mb| *mb > 0 && can_split)
                                .map(|mb| mb * 1024 * 1024),
                                verify: self.create_verify,
                                remove_originals: self.remove_originals && self.create_verify,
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
                    ui.strong("Text Editor");
                    ui.horizontal(|ui| {
                        let hint = if cfg!(windows) { "Notepad" } else { "Default program" };
                        let edit = egui::TextEdit::singleline(&mut self.text_editor)
                            .desired_width(260.0)
                            .hint_text(hint);
                        let mut changed = ui.add(edit).changed();
                        if ui.button("Browse...").clicked() {
                            if let Some(p) = dialogs::pick_program_dialog() {
                                self.text_editor = p.to_string_lossy().into_owned();
                                changed = true;
                            }
                        }
                        if changed {
                            Self::save_setting("text_editor", self.text_editor.trim().into());
                        }
                    });
                    ui.label(
                        RichText::new("Edits files straight from an archive (F4). RustyRAR then offers to save them back.")
                            .small()
                            .weak(),
                    );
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
                            self.last_error = context_menu::set_menu(enabled).err();
                            self.ctx_menu_enabled = context_menu::menu_enabled();
                        }
                        let mut enabled = self.file_types_enabled;
                        let mut choose = false;
                        ui.horizontal(|ui| {
                            let label = "Offer RustyRAR for opening archives";
                            if ui.checkbox(&mut enabled, label).changed() {
                                self.last_error = context_menu::set_file_types(enabled).err();
                            }
                            choose = ui.button("Open by double click...").clicked();
                        });
                        if choose {
                            self.last_error = context_menu::set_file_types(true).err();
                            if self.last_error.is_none() {
                                shell::open_default_apps();
                            }
                        }
                        self.file_types_enabled = context_menu::file_types_enabled();
                        ui.label(
                            RichText::new("Windows lets only you choose the default app: pick RustyRAR for each file type there.")
                                .small()
                                .weak(),
                        );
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
    /// Dragged files go away with the program.
    #[cfg(windows)]
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.dragged.clear();
        self.opened.clear();
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.apply_theme(ctx);
        self.poll_shared();
        if self.quick {
            self.draw_quick_mode(ctx);
        } else {
            self.draw_main_ui(ctx);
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
            // Used by the installer and the uninstaller.
            for (flag, enable) in [("--register", true), ("--unregister", false)] {
                if first == flag {
                    let results = [context_menu::set_menu(enable), context_menu::set_file_types(enable)];
                    std::process::exit(results.iter().any(Result::is_err).into());
                }
            }
        }
    }
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    #[cfg(windows)]
    let from_explorer = args.first().is_some_and(|a| a == verbs::SERVER);
    #[cfg(windows)]
    let mode = if from_explorer {
        let name = args.get(1).and_then(|n| n.to_str()).unwrap_or_default();
        match verbs::receive(name).and_then(|paths| command(name, paths)) {
            Some(mode) => mode,
            None => return Ok(()),
        }
    } else {
        parse_launch_mode(args)
    };
    #[cfg(not(windows))]
    let mode = parse_launch_mode(args);
    let is_quick = matches!(mode, LaunchMode::Quick(_));
    // Checksums are long.
    let wide = matches!(&mode, LaunchMode::Quick(jobs) if matches!(jobs[..], [Job::Hash(_)]));
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(APP_TITLE)
        .with_app_id("dev.rustyrar.app")
        .with_inner_size(if is_quick {
            [if wide { 700.0 } else { 480.0 }, if wide { 360.0 } else { 230.0 }]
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
        Box::new(move |cc| {
            // Windows opens a program that Explorer asked for behind the other windows.
            #[cfg(windows)]
            if from_explorer {
                cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            Ok(Box::new(RustyRarApp::new(cc, mode)))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create(dir: &Path, inputs: &[&str], part_size: Option<u64>, remove_originals: bool) -> (OperationSummary, String) {
        let job = Job::Create {
            inputs: inputs.iter().map(|i| dir.join(i)).collect(),
            output: dir.join("holds/x.zip"),
            format: ArchiveFormat::Zip,
            level: CompressionLevel::Store,
            password: Some("pw".to_owned()),
            overwrite: true,
            part_size,
            verify: true,
            remove_originals,
        };
        match job.run(&JobEnv::for_test()) {
            Ok(JobOutput::Created(sum, note)) => (sum, note),
            Err(e) => panic!("{e}"),
            Ok(_) => panic!("another result"),
        }
    }

    fn sample() -> tempfile::TempDir {
        let tmp = tempfile::TempDir::new().unwrap();
        for (name, data) in [("one.txt", vec![1; 9]), ("d/sub/two.bin", vec![2; 200_000]), ("holds/three.txt", vec![3; 9])] {
            let path = tmp.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, data).unwrap();
        }
        tmp
    }

    #[test]
    fn a_new_split_archive_is_checked() {
        let tmp = sample();
        let (sum, note) = create(tmp.path(), &["one.txt", "d", "holds"], Some(64 * 1024), false);
        assert_eq!(note, ", checked");
        assert_eq!(sum.warnings, [String::new(); 0]);
        assert!(sum.output_path.ends_with("x.zip.001"));
        assert!(tmp.path().join("one.txt").exists());
    }

    /// Leaves small files in the real Recycle Bin, so it runs only on request (and in CI).
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn originals_go_to_the_recycle_bin_except_the_folder_with_the_archive() {
        let tmp = sample();
        let (sum, note) = create(tmp.path(), &["one.txt", "d", "holds"], None, true);
        assert_eq!(note, ", checked, 2 originals moved to the Recycle Bin");
        assert_eq!(sum.warnings.len(), 1, "{:?}", sum.warnings);
        assert!(!tmp.path().join("one.txt").exists() && !tmp.path().join("d").exists());
        assert!(tmp.path().join("holds/three.txt").exists() && sum.output_path.is_file());
    }
}
