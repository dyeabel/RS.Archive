#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod batch;
#[cfg(windows)]
mod context_menu;
mod create;
mod dialogs;
mod disk;
mod entries;
mod hash;
mod nested;
mod opened;
mod names;
#[cfg(windows)]
mod shell;
mod table;
mod theme;
#[cfg(windows)]
mod update_install;
#[cfg(windows)]
mod updater;
#[cfg(windows)]
mod verbs;
mod window;

use eframe::egui::{
    self, Align, Color32, Frame, Layout, Margin, RichText,
    ScrollArea, Stroke, Vec2,
};
use rsarchive_core::{
    create_archive, detect_by_extension, detect_format, edit_archive, extract_archive, list_archive_with,
    test_archive, AddMode, ArchiveEdit, ArchiveEntry, ArchiveFormat, ArchiveListing, CancelToken,
    CompressionLevel, CreateOptions, EditOptions, ExtractOptions, ExtractTarget, InputState, NameEncoding,
    OnExisting, OperationSummary, ProgressTracker, ArchiveError, Sources, TestSummary, unique_path,
};
use entries::EntryAction;
use opened::OpenWith;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

/// Folders with unpacked files that other programs use; the process number follows.
const TEMP_PREFIX: &str = "RS.Archive-drag-";
const APP_TITLE: &str = "RS.Archive";
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const GITHUB_URL: &str = "https://github.com/dyeabel/RS.Archive";
const ORIGINAL_URL: &str = "https://github.com/Sujalx77/Rustyrar";
/// Sizes in MB. FAT32 takes files of up to 4 GB less one byte.
const PART_SIZES: [(&str, u64); 6] = [
    ("Do not split", 0),
    ("10 MB", 10),
    ("25 MB (e-mail)", 25),
    ("100 MB", 100),
    ("700 MB", 700),
    ("4 GB (FAT32)", 4095),
];

fn fmt_bytes(b: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let bf = b as f64;
    if bf >= TB {
        format!("{:.2} TB", bf / TB)
    } else if bf >= GB {
        format!("{:.2} GB", bf / GB)
    } else if bf >= MB {
        format!("{:.1} MB", bf / MB)
    } else if bf >= KB {
        format!("{:.1} KB", bf / KB)
    } else {
        format!("{b} B")
    }
}

fn copy_missing(from: &Path, to: &Path) {
    if let Some(folder) = to.parent().filter(|_| from.is_file() && !to.exists()) {
        let _ = std::fs::create_dir_all(folder).and_then(|()| std::fs::copy(from, to));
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
            existing: OnExisting::Fail,
            unlimited: false,
            smart: false,
        };
        // Parts of one split archive are a single archive.
        let mut archives: Vec<PathBuf> = paths.iter().map(|p| rsarchive_core::first_volume(p)).collect();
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
/// or with an answer about files that already exist.
#[derive(Clone)]
enum Job {
    Open(PathBuf),
    Extract {
        archive: PathBuf,
        target: ExtractTarget,
        /// Entries to extract; all of them when empty.
        selected: Vec<String>,
        existing: OnExisting,
        unlimited: bool,
        /// Into a new folder only when the archive has none of its own.
        smart: bool,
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
        settings: create::Settings,
        password: Option<String>,
        overwrite: bool,
        /// Read the finished archive back and compare it with the files.
        verify: bool,
        /// Then move the files to the Recycle Bin.
        remove_originals: bool,
    },
    Test(PathBuf),
    /// Unpack one file and open it in a program, or as an archive in this window.
    OpenEntry {
        archive: PathBuf,
        entry: String,
        with: Option<OpenWith>,
    },
    Hash(Vec<PathBuf>),
    /// Move files of the disk to the Recycle Bin.
    Recycle(Vec<PathBuf>),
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
    /// How many are gone, and what happened to the others.
    Recycled(usize, Vec<String>),
}

/// What a running job needs besides its own settings.
struct JobEnv {
    password: Option<String>,
    names: NameEncoding,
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
            names: NameEncoding::Auto,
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
            settings: create::Settings { format, ..Default::default() },
            password: None,
            overwrite: false,
            verify: ArchiverApp::load_setting("verify_new_archives").and_then(|v| v.as_bool()) != Some(false),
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
            Job::Create { .. } | Job::Batch { .. } | Job::Hash(_) | Job::Recycle(_) => None,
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
            Job::Recycle(_) => "Moving to the Recycle Bin...".to_owned(),
            Job::Batch { tasks, .. } => format!("Extracting {} archives...", tasks.len()),
        }
    }

    fn run(self, env: &JobEnv) -> Result<JobOutput, ArchiveError> {
        let tracker = &env.tracker();
        let cancel = &env.cancel;
        let archive_password = env.password.clone();
        match self {
            Job::Open(path) => {
                list_archive_with(&path, archive_password.as_deref(), env.names).map(JobOutput::Opened)
            }
            Job::Test(path) => test_archive(&path, archive_password.as_deref(), tracker, cancel)
                .map(JobOutput::Tested),
            Job::OpenEntry { archive, entry, .. } => {
                opened::unpack(&archive, &entry, env).map(JobOutput::Unpacked)
            }
            Job::Hash(paths) => hash::run(&paths, env).map(JobOutput::Hashed),
            Job::Recycle(paths) => {
                let kept = recycle(&paths);
                Ok(JobOutput::Recycled(paths.len() - kept.len(), kept))
            }
            Job::Extract {
                archive,
                target,
                selected,
                existing,
                unlimited,
                smart,
            } => {
                let target = if smart {
                    let listing = list_archive_with(&archive, archive_password.as_deref(), env.names)?;
                    ArchiverApp::smart_extract_target(&listing)
                } else {
                    target
                };
                let opts = ExtractOptions {
                    archive_path: archive,
                    target,
                    password: archive_password,
                    selected_entries: selected,
                    existing,
                    max_output_bytes: unlimited.then_some(u64::MAX),
                    names: env.names,
                };
                extract_archive(&opts, 0, tracker, cancel).map(JobOutput::Extracted)
            }
            Job::Edit { archive, edit } => {
                let opts = EditOptions {
                    archive_path: archive,
                    password: archive_password,
                    edit,
                    names: env.names,
                };
                let sum = edit_archive(&opts, tracker, cancel)?;
                let listing = list_archive_with(&opts.archive_path, opts.password.as_deref(), env.names)?;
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
                settings,
                password,
                overwrite,
                verify,
                remove_originals,
            } => {
                let sources = verify
                    .then(|| Sources::scan(&inputs, &output))
                    .transpose()?;
                let mut sum = if settings.format == ArchiveFormat::Rar {
                    create_rar_external(&env.rar_exe, &inputs, &output, settings.level, password.as_deref(), cancel)?
                } else {
                    let opts = CreateOptions {
                        inputs,
                        output_path: output,
                        format: settings.format,
                        level: settings.level,
                        password: password.clone(),
                        threads: settings.threads,
                        overwrite,
                        part_size: Some(settings.part_mb * 1024 * 1024).filter(|size| *size > 0),
                        dictionary: settings.dictionary,
                        solid: settings.solid,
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
) -> Result<String, ArchiveError> {
    env.shared.lock().unwrap().stage = "Checking ";
    let states = sources
        .verify(&sum.output_path, password, tracker, &env.cancel)
        .map_err(|e| match e {
            ArchiveError::Cancelled => ArchiveError::Other(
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
    let kept = recycle(&packed);
    let moved = packed.len() - kept.len();
    sum.warnings.extend(kept);
    Ok(format!(", checked, {moved} originals moved to the Recycle Bin"))
}

/// Move files to the Recycle Bin. Returns what happened to those that are still there.
fn recycle(paths: &[PathBuf]) -> Vec<String> {
    #[cfg(windows)]
    let kept = shell::recycle(paths);
    #[cfg(not(windows))]
    let kept = paths.iter().map(|p| (p.clone(), "there is no Recycle Bin".to_owned()));
    kept.into_iter().map(|(path, reason)| format!("'{}' was kept: {reason}", path.display())).collect()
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
) -> Result<OperationSummary, ArchiveError> {
    if !rar_exe.is_file() {
        return Err(ArchiveError::InvalidInput(
            "External Rar.exe not configured. Set its path in Settings.".to_owned(),
        ));
    }
    let started = std::time::Instant::now();
    let tmp = output_path.with_file_name(format!(".rsarchive-{}.tmp.rar", std::process::id()));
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
    let run = || -> Result<(), ArchiveError> {
        let mut child = cmd.spawn()?;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if cancel.is_cancelled() {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ArchiveError::Cancelled);
            }
            thread::sleep(std::time::Duration::from_millis(50));
        };
        if !status.success() {
            return Err(ArchiveError::Rar(format!(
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
    Job(Result<JobOutput, ArchiveError>),
    BatchItem(batch::TaskResult),
    LaunchFailed(String),
    Disk(disk::Answer),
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

struct ArchiverApp {
    theme: ThemeMode,
    /// The one that is in use.
    shown_theme: Option<ThemeMode>,
    /// Only the progress of the jobs is shown.
    quick: bool,
    /// Jobs that follow the running one, and the results of those before it.
    queue: VecDeque<Job>,
    results: Vec<(String, Result<String, String>)>,

    // Open archive state
    listing: Option<Arc<ArchiveListing>>,
    /// Password entered for the archive at `password_path`.
    archive_password: Option<String>,
    password_path: Option<PathBuf>,
    /// The character set of names in that archive.
    names: NameEncoding,
    ask_names: bool,
    filter: String,
    view: entries::EntryView,
    disk: disk::DiskView,
    /// A path that is being typed into the address bar.
    typed_path: Option<String>,
    edit_dialog: Option<entries::EditDialog>,
    batch: Option<batch::Batch>,
    show_info: bool,
    hashes: Option<Vec<hash::HashRow>>,

    /// The archives that the one on the screen is in, the outermost first.
    outer: Vec<nested::Outer>,
    /// An inner archive that is being opened.
    entering: Option<(nested::Outer, opened::OpenedFile)>,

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

    create: create::CreateForm,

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

impl ArchiverApp {
    fn new(cc: &eframe::CreationContext<'_>, mode: LaunchMode) -> Self {
        theme::setup_fonts(&cc.egui_ctx);
        let saved_rar = Self::load_rar_exe_path()
            .or_else(|| Self::detect_rar_exe().map(|p| p.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let mut app = Self {
            theme: match Self::load_setting("light_theme").and_then(|v| v.as_bool()) {
                Some(true) => ThemeMode::Light,
                _ => ThemeMode::Dark,
            },
            shown_theme: None,
            quick: matches!(mode, LaunchMode::Quick(_)),
            queue: VecDeque::new(),
            results: Vec::new(),
            listing: None,
            archive_password: None,
            password_path: None,
            names: NameEncoding::Auto,
            ask_names: false,
            filter: String::new(),
            view: Default::default(),
            disk: Default::default(),
            typed_path: None,
            edit_dialog: None,
            batch: None,
            show_info: false,
            hashes: None,
            outer: Vec::new(),
            entering: None,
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
            create: create::CreateForm::load(),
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
                app.create.open(inputs);
            }
            LaunchMode::Extract(archives) => {
                app.batch.get_or_insert_with(Default::default).add(archives);
            }
            LaunchMode::Quick(jobs) => {
                app.queue = jobs.into();
                app.next_job();
            }
        }
        app.disk.hidden = Self::load_setting("hidden_files").and_then(|v| v.as_bool()) == Some(true);
        if !app.quick {
            app.browse(Self::start_folder(), Vec::new());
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

    fn apply_theme(&mut self, ctx: &egui::Context) {
        if self.shown_theme != Some(self.theme) {
            theme::apply(ctx, self.theme == ThemeMode::Dark);
            if self.shown_theme.is_some() {
                Self::save_setting("light_theme", (self.theme == ThemeMode::Light).into());
            }
            self.shown_theme = Some(self.theme);
        }
    }

    /// The folder that was shown last time, or the downloads.
    fn start_folder() -> Option<PathBuf> {
        let last = Self::load_setting("folder").and_then(|v| v.as_str().map(PathBuf::from));
        #[cfg(windows)]
        let home = || shell::downloads();
        #[cfg(not(windows))]
        let home = || std::env::var_os("HOME").map(PathBuf::from);
        last.or_else(home)
    }

    fn open_archive(&mut self, path: PathBuf) {
        self.start(Job::Open(path));
    }

    /// Files and folders dropped on the window, or given on the command line.
    fn receive(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        if self.create.shown {
            self.create.inputs.extend(paths);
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
            self.create.open(paths);
        }
    }

    fn window_open(&self) -> bool {
        self.create.shown
            || self.show_settings
            || self.ask_names
            || self.disk.dialog.is_some()
            || self.batch.is_some()
            || self.prompt.is_some()
            || self.edit_dialog.is_some()
            || self.ask_close
            || self.hashes.is_some()
            || self.opened.iter().any(opened::OpenedFile::asks)
            || !self.warnings.is_empty()
    }

    fn start_extract(&mut self, archive: PathBuf, target: ExtractTarget) {
        let target = self.outside(&archive, target);
        self.start(Job::Extract {
            archive,
            target,
            selected: Vec::new(),
            existing: OnExisting::Fail,
            unlimited: false,
            smart: false,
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
                self.names = NameEncoding::Auto;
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
            names: self.names,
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

    /// Where programs keep their settings for this user.
    fn config_dir() -> Option<PathBuf> {
        let dir = |name: &str| std::env::var_os(name).map(PathBuf::from);
        if cfg!(windows) {
            dir("LOCALAPPDATA")
        } else {
            dir("XDG_CONFIG_HOME").or_else(|| Some(dir("HOME")?.join(".config")))
        }
    }

    fn settings_file() -> Option<PathBuf> {
        let folder = match Self::portable_data() {
            Some(data) => data,
            None => Self::config_dir()?.join(if cfg!(windows) { "RS.Archive" } else { "rsarchive" }),
        };
        Some(folder.join("native_settings.json"))
    }

    /// Up to version 0.5 the program was RustyRAR: take over its settings once.
    fn adopt_old_settings() {
        if Self::portable_data().is_some() {
            return;
        }
        let old = Self::config_dir().map(|d| d.join(if cfg!(windows) { "RustyRAR" } else { "rustyrar" }));
        if let (Some(old), Some(new)) = (old, Self::settings_file()) {
            copy_missing(&old.join("native_settings.json"), &new);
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
            .outermost()
            .iter()
            .map(|path| path.as_os_str().to_owned())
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
            if matches!(event, Event::Job(_)) && !self.quick {
                // The job may have written into the folder on the screen.
                self.refresh_disk();
            }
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
                Event::Disk(answer) => self.disk_answered(answer),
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
                self.show_listing(listing);
            }
            JobOutput::Extracted(sum) => {
                let skipped = matches!(self.last_job, Some(Job::Extract { existing: OnExisting::Skip, .. }));
                self.toast = Some(format!(
                    "Extracted {} files ({}) in {:.2}s{}",
                    sum.files_processed,
                    fmt_bytes(sum.bytes_processed),
                    sum.elapsed_ms as f64 / 1000.0,
                    if skipped { "; existing files were left alone" } else { "" }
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
                    self.create.finished();
                    self.open_archive(sum.output_path);
                }
                self.toast = Some(toast);
                self.warnings.extend(sum.warnings);
            }
            JobOutput::Edited(sum, listing) => {
                let done = match &self.last_job {
                    Some(Job::Edit { edit: ArchiveEdit::Add { mode, .. }, .. }) => match mode {
                        AddMode::Fail | AddMode::Replace => "Added",
                        _ => "Updated",
                    },
                    Some(Job::Edit { edit: ArchiveEdit::Delete(_), .. }) => "Deleted",
                    Some(Job::Edit { edit: ArchiveEdit::Replace { .. }, .. }) => "Saved",
                    _ => "Renamed",
                };
                let count = match sum.files_processed {
                    1 => "1 entry".to_owned(),
                    n => format!("{n} entries"),
                };
                self.toast = Some(match sum.files_processed {
                    0 => "The archive is up to date, so nothing was changed".to_owned(),
                    _ => format!("{done} {count}"),
                });
                self.warnings.extend(sum.warnings);
                self.saved_back(Ok(()));
                // A file may go back to an archive that is no longer shown.
                self.refresh_listing(listing);
            }
            JobOutput::Hashed(rows) => {
                self.toast = Some("Checksums are ready".to_owned());
                self.hashes = Some(rows);
            }
            JobOutput::Recycled(moved, kept) => {
                self.toast = Some(format!("Moved {moved} items to the Recycle Bin"));
                self.warnings.extend(kept);
            }
            JobOutput::Unpacked(unpacked) => {
                let Some(Job::OpenEntry { archive, entry, with }) = self.last_job.clone() else {
                    return;
                };
                let Some(with) = with else {
                    return self.enter(entry, unpacked);
                };
                let (editor, shared) = (self.text_editor.clone(), self.shared.clone());
                opened::launch(unpacked.file.clone(), with, editor, shared, self.ctx.clone());
                let password = self.archive_password.clone();
                let editable = self.view.editable;
                self.opened.push(opened::OpenedFile::new(archive, password, self.names, editable, entry, unpacked));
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

    fn job_failed(&mut self, error: ArchiveError) {
        let can_overwrite = matches!(
            self.last_job,
            Some(Job::Extract { .. } | Job::Edit { edit: ArchiveEdit::Add { .. }, .. })
        );
        let password = |wrong| Prompt::Password {
            input: String::new(),
            wrong,
        };
        match error {
            ArchiveError::PasswordRequired => self.prompt = Some(password(false)),
            ArchiveError::InvalidPassword => self.prompt = Some(password(true)),
            ArchiveError::AlreadyExists(path) if can_overwrite => {
                self.prompt = Some(Prompt::Overwrite(path));
            }
            ArchiveError::SizeLimit(limit) if matches!(self.last_job, Some(Job::Extract { .. })) => self.prompt = Some(Prompt::SizeLimit(limit)),
            e if self.quick => {
                if matches!(e, ArchiveError::Cancelled) {
                    self.queue.clear();
                }
                self.job_ended(Err(e.to_string()));
            }
            e => {
                self.abandon_entering();
                self.saved_back(Err(e.to_string()));
                self.last_error = Some(e.to_string());
            }
        }
    }

    pub fn smart_extract_target(listing: &ArchiveListing) -> ExtractTarget {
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
}

impl eframe::App for ArchiverApp {
    /// Dragged files go away with the program.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if !self.quick {
            let folder = self.disk.place().and_then(Path::to_str).map(str::to_owned);
            Self::save_setting("folder", folder.into());
        }
        #[cfg(windows)]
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
    ArchiverApp::adopt_old_settings();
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
        .with_app_id("io.github.dyeabel.rsarchive")
        .with_inner_size(if is_quick {
            [if wide { 700.0 } else { 480.0 }, if wide { 360.0 } else { 250.0 }]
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
    // The mode is still there for another try when the first window fails to open.
    let mode = std::cell::Cell::new(Some(mode));
    let show = |renderer| {
        let mut options = eframe::NativeOptions {
            viewport: viewport.clone(),
            renderer,
            ..Default::default()
        };
        #[cfg(windows)]
        {
            options.wgpu_options.supported_backends = wgpu::Backends::DX12;
        }
        let mode = &mode;
        eframe::run_native(
            APP_TITLE,
            options,
            Box::new(move |cc| {
                // Windows opens a program that Explorer asked for behind the other windows.
                #[cfg(windows)]
                if from_explorer {
                    cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                let mode = mode.take().ok_or("the window was closed")?;
                Ok(Box::new(ArchiverApp::new(cc, mode)))
            }),
        )
    };
    let result = show(eframe::Renderer::Glow);
    #[cfg(windows)]
    let result = match result {
        // Virtual machines and remote desktops may have no OpenGL, but all have DirectX.
        Err(_) if has_mode(&mode) => show(eframe::Renderer::Wgpu),
        other => other,
    };
    #[cfg(windows)]
    if let Err(e) = &result {
        shell::show_error(&format!("RS.Archive could not open its window.\n\n{e}"));
    }
    result
}

/// Whether no window has started to work on it.
#[cfg(windows)]
fn has_mode(mode: &std::cell::Cell<Option<LaunchMode>>) -> bool {
    let value = mode.take();
    let has = value.is_some();
    mode.set(value);
    has
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create(dir: &Path, inputs: &[&str], part_mb: u64, remove_originals: bool) -> (OperationSummary, String) {
        let job = Job::Create {
            inputs: inputs.iter().map(|i| dir.join(i)).collect(),
            output: dir.join("holds/x.zip"),
            settings: create::Settings { level: CompressionLevel::Store, part_mb, ..Default::default() },
            password: Some("pw".to_owned()),
            overwrite: true,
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
        for (name, data) in [("one.txt", vec![1; 9]), ("d/sub/two.bin", vec![2; 2_000_000]), ("holds/three.txt", vec![3; 9])] {
            let path = tmp.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, data).unwrap();
        }
        tmp
    }

    #[test]
    fn a_new_split_archive_is_checked() {
        let tmp = sample();
        let (sum, note) = create(tmp.path(), &["one.txt", "d", "holds"], 1, false);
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
        let (sum, note) = create(tmp.path(), &["one.txt", "d", "holds"], 0, true);
        assert_eq!(note, ", checked, 2 originals moved to the Recycle Bin");
        assert_eq!(sum.warnings.len(), 1, "{:?}", sum.warnings);
        assert!(!tmp.path().join("one.txt").exists() && !tmp.path().join("d").exists());
        assert!(tmp.path().join("holds/three.txt").exists() && sum.output_path.is_file());
    }
}
