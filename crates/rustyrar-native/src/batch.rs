//! Extracting several archives in one go.

use super::*;
use rustyrar_core::{archive_folder_stem, first_volume};

pub struct Item {
    archive: PathBuf,
    /// Folder made for this archive; a retry uses it again.
    dest: Option<PathBuf>,
    result: Option<Result<String, String>>,
}

#[derive(Default)]
pub struct Batch {
    items: Vec<Item>,
    /// Folder for the results; without one they go next to each archive.
    into: Option<PathBuf>,
    password: String,
}

/// One archive of a running batch.
#[derive(Clone)]
pub struct Task {
    index: usize,
    archive: PathBuf,
    dest: Option<PathBuf>,
}

pub struct TaskResult {
    index: usize,
    dest: Option<PathBuf>,
    result: Result<String, String>,
}

impl Batch {
    pub fn add(&mut self, archives: impl IntoIterator<Item = PathBuf>) {
        for archive in archives.into_iter().map(|p| first_volume(&p)) {
            if !self.items.iter().any(|i| i.archive == archive) {
                self.items.push(Item {
                    archive,
                    dest: None,
                    result: None,
                });
            }
        }
    }

    pub fn single(&self) -> Option<PathBuf> {
        match &self.items[..] {
            [one] => Some(one.archive.clone()),
            _ => None,
        }
    }

    pub fn finished(&mut self, done: TaskResult) {
        let item = &mut self.items[done.index];
        item.dest = done.dest;
        item.result = Some(done.result);
    }

    /// Everything that is not extracted yet.
    fn job(&self) -> Option<Job> {
        let tasks: Vec<Task> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| !matches!(i.result, Some(Ok(_))))
            .map(|(index, i)| Task {
                index,
                archive: i.archive.clone(),
                dest: i.dest.clone(),
            })
            .collect();
        (!tasks.is_empty()).then(|| Job::Batch {
            tasks,
            into: self.into.clone(),
            password: Some(self.password.clone()).filter(|p| !p.is_empty()),
        })
    }

    /// Returns the summary for the status bar.
    pub fn summary(&self) -> Result<String, String> {
        let failed = self.items.iter().filter(|i| !matches!(i.result, Some(Ok(_)))).count();
        let all = self.items.len();
        match failed {
            0 => Ok(format!("Extracted {all} archives")),
            n => Err(format!("{n} of {all} archives were not extracted")),
        }
    }
}

/// A new folder that nobody else uses.
fn new_folder(base: &Path, name: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(base)?;
    for n in 1u32.. {
        let dir = base.join(match n {
            1 => name.to_owned(),
            n => format!("{name} ({n})"),
        });
        match std::fs::create_dir(&dir) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            result => return result.map(|()| dir),
        }
    }
    unreachable!("a free folder name exists")
}

/// Remove a folder that holds nothing but folders. Returns whether it is gone.
fn remove_empty(dir: &Path) -> bool {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            remove_empty(&entry.path());
        }
    }
    std::fs::remove_dir(dir).is_ok()
}

fn extract_one(
    task: &mut Task,
    into: Option<&Path>,
    password: Option<String>,
    tracker: &ProgressTracker,
    cancel: &CancelToken,
) -> Result<String, RustyRarError> {
    let dest = match &task.dest {
        Some(dest) => dest.clone(),
        None => {
            let base = into.or(task.archive.parent()).unwrap_or(Path::new("."));
            new_folder(base, &archive_folder_stem(&task.archive))?
        }
    };
    let opts = ExtractOptions {
        archive_path: task.archive.clone(),
        target: ExtractTarget::Custom(dest.clone()),
        password,
        selected_entries: Vec::new(),
        // The folder is ours; only an earlier try can have left something in it.
        overwrite: true,
        max_output_bytes: None,
    };
    let result = extract_archive(&opts, 0, tracker, cancel);
    // Files from before the failure stay.
    let removed = result.is_err() && remove_empty(&dest);
    task.dest = (!removed).then_some(dest);
    let sum = result?;
    let mut text = format!("{} files ({})", sum.files_processed, fmt_bytes(sum.bytes_processed));
    for warning in &sum.warnings {
        text.push_str("\n• ");
        text.push_str(warning);
    }
    Ok(text)
}

pub fn run(tasks: Vec<Task>, into: Option<PathBuf>, password: Option<String>, env: &JobEnv) {
    let count = tasks.len();
    for (n, mut task) in tasks.into_iter().enumerate() {
        let name = task.archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let progress = env.shared.clone();
        let tracker = ProgressTracker::new("batch", 0, 0, move |ev| {
            let mut s = progress.lock().unwrap();
            s.progress_pct = (n as f32 * 100.0 + ev.percent as f32) / count as f32;
            s.current_file = format!("{name}: {}", ev.current_file);
        });
        let result = env
            .cancel
            .check()
            .and_then(|()| extract_one(&mut task, into.as_deref(), password.clone(), &tracker, &env.cancel))
            .map_err(|e| e.to_string());
        let done = TaskResult {
            index: task.index,
            dest: task.dest,
            result,
        };
        env.shared.lock().unwrap().events.push(Event::BatchItem(done));
        env.ctx.request_repaint();
    }
}

impl RustyRarApp {
    pub fn draw_batch(&mut self, ctx: &egui::Context, busy: bool) {
        let Some(mut batch) = self.batch.take() else {
            return;
        };
        let mut open = true;
        let mut start = None;
        egui::Window::new("Extract Several Archives")
            .open(&mut open)
            .collapsible(false)
            .default_width(620.0)
            .show(ctx, |ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    ui.horizontal(|ui| {
                        if ui.button("Add Archives...").clicked() {
                            batch.add(dialogs::open_archives_dialog());
                        }
                        if ui.button("Clear").clicked() {
                            batch.items.clear();
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Extract:");
                        if ui.radio(batch.into.is_none(), "next to each archive").clicked() {
                            batch.into = None;
                        }
                        let label = match &batch.into {
                            Some(dir) => format!("into {}", dir.display()),
                            None => "into a folder...".to_owned(),
                        };
                        if ui.radio(batch.into.is_some(), label).clicked() {
                            batch.into = dialogs::pick_folder_dialog("Select Extract Folder")
                                .or(batch.into.take());
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Password (if needed):");
                        ui.add(
                            egui::TextEdit::singleline(&mut batch.password)
                                .password(true)
                                .desired_width(220.0),
                        );
                    });
                });
                ui.label(RichText::new("Each archive gets a new folder of its own.").small().weak());
                ui.separator();
                ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    for item in &batch.items {
                        let name = item.archive.file_name().unwrap_or_default().to_string_lossy();
                        ui.horizontal_wrapped(|ui| {
                            let (icon, color, text) = match &item.result {
                                None => ("•", Color32::GRAY, ""),
                                Some(Ok(text)) => ("✔", OK_COLOR, text.as_str()),
                                Some(Err(text)) => ("✖", ERROR_COLOR, text.as_str()),
                            };
                            ui.label(RichText::new(icon).color(color));
                            ui.label(RichText::new(name).strong())
                                .on_hover_text(item.archive.display().to_string());
                            ui.label(RichText::new(text).color(color).small());
                        });
                    }
                });
                ui.separator();
                let tried = batch.items.iter().any(|i| i.result.is_some());
                let label = if tried { "Retry Failed" } else { "Extract All" };
                let job = batch.job().filter(|_| !busy);
                let button = egui::Button::new(RichText::new(label).color(Color32::WHITE)).fill(ACCENT);
                if ui.add_enabled(job.is_some(), button).clicked() {
                    start = job;
                }
            });
        // Results of a running batch still have to arrive.
        if open || busy {
            self.batch = Some(batch);
        }
        if let Some(job) = start {
            self.start(job);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_do_not_stop_the_others_and_can_be_retried() {
        let tmp = tempfile::TempDir::new().unwrap();
        std::fs::create_dir(tmp.path().join("d")).unwrap();
        std::fs::write(tmp.path().join("d/a.txt"), "alpha").unwrap();
        let make = |name: &str, password: Option<&str>| {
            let opts = CreateOptions {
                inputs: vec![tmp.path().join("d")],
                output_path: tmp.path().join(name),
                format: ArchiveFormat::Zip,
                level: CompressionLevel::Normal,
                password: password.map(str::to_owned),
                threads: 1,
                overwrite: false,
                part_size: None,
            };
            create_archive(&opts, &ProgressTracker::noop("t"), &CancelToken::new()).unwrap();
            opts.output_path
        };
        let good = make("good.zip", None);
        let locked = make("locked.zip", Some("pw"));
        let broken = tmp.path().join("broken.zip");
        std::fs::write(&broken, "PK not a zip").unwrap();
        std::fs::create_dir(tmp.path().join("good")).unwrap();

        let mut batch = Batch::default();
        batch.add([broken, locked, good.clone(), good]);
        assert_eq!(batch.items.len(), 3);
        let go = |batch: &mut Batch| {
            let env = JobEnv::for_test();
            let Some(Job::Batch { tasks, into, password }) = batch.job() else {
                panic!("nothing to do");
            };
            let count = tasks.len();
            run(tasks, into, password, &env);
            for event in std::mem::take(&mut env.shared.lock().unwrap().events) {
                if let Event::BatchItem(done) = event {
                    batch.finished(done);
                }
            }
            count
        };
        assert_eq!(go(&mut batch), 3);
        assert_eq!(batch.summary(), Err("2 of 3 archives were not extracted".to_owned()));
        // An existing folder is left alone, and failures leave no empty folder.
        assert!(tmp.path().join("good (2)/d/a.txt").is_file());
        assert!(!tmp.path().join("locked").exists() && !tmp.path().join("broken").exists());

        batch.password = "pw".to_owned();
        assert_eq!(go(&mut batch), 2);
        assert!(tmp.path().join("locked/d/a.txt").is_file());
        assert_eq!(batch.summary(), Err("1 of 3 archives were not extracted".to_owned()));
    }
}
