//! Files of an archive that are open in other programs, and saving their changes back.

use super::*;
use theme::{icon, semi};
use rsarchive_core::sanitize_extract_path;
use std::time::{Duration, Instant, SystemTime};
use tempfile::TempDir;

/// Unpacked files are watched this often.
const INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OpenWith {
    /// The program that Windows uses for this type of file.
    Default,
    /// Windows asks the user for a program.
    Choose,
    Editor,
}

type Stamp = Option<(SystemTime, u64)>;

/// `None` while an editor swaps the file for its new version.
fn stamp(file: &Path) -> Stamp {
    let meta = std::fs::metadata(file).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

pub struct OpenedFile {
    archive: PathBuf,
    password: Option<String>,
    names: NameEncoding,
    /// Whether the archive can take the file back.
    editable: bool,
    entry: String,
    file: PathBuf,
    /// The version that the archive has.
    saved: Stamp,
    /// The version at the last look.
    seen: Stamp,
    changed: bool,
    /// Save without asking.
    auto: bool,
    error: Option<String>,
    /// An archive that is on the screen, or an outer one of it. Questions wait until it is left.
    shown: bool,
    /// Opened in this window only, not in another program.
    inside: bool,
    _temp: TempDir,
}

impl OpenedFile {
    pub fn new(archive: PathBuf, password: Option<String>, names: NameEncoding, editable: bool, entry: String, unpacked: Unpacked) -> Self {
        let now = stamp(&unpacked.file);
        Self {
            archive,
            password,
            names,
            editable,
            entry,
            file: unpacked.file,
            saved: now,
            seen: now,
            changed: false,
            auto: false,
            error: None,
            shown: false,
            inside: false,
            _temp: unpacked.temp,
        }
    }

    /// An archive in the archive, for this window.
    pub fn shown(archive: PathBuf, password: Option<String>, names: NameEncoding, editable: bool, entry: String, unpacked: Unpacked) -> Self {
        Self {
            shown: true,
            inside: true,
            ..Self::new(archive, password, names, editable, entry, unpacked)
        }
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    pub fn is_shown_at(&self, file: &Path) -> bool {
        self.shown && self.file == file
    }

    /// Whether it was unpacked from this archive.
    pub fn is_from(&self, archive: &Path) -> bool {
        self.archive == archive
    }

    /// The archive is left. Returns whether it has changes to ask about.
    pub fn hide(&mut self) -> bool {
        self.shown = false;
        self.changed = self.unsaved();
        self.changed
    }

    /// A change counts once the file has stayed the same between two looks, so that a program
    /// that is still writing can finish. Returns whether a change was just found.
    fn look(&mut self) -> bool {
        let now = stamp(&self.file);
        let settled = now.is_some() && now == self.seen;
        self.seen = now;
        let before = self.changed;
        if settled {
            self.changed = now != self.saved;
        }
        self.changed && !before
    }

    /// Whether there is a question about the file on the screen.
    pub fn asks(&self) -> bool {
        self.changed && !self.shown && (!self.auto || !self.editable || self.error.is_some())
    }

    /// Whether closing RS.Archive could lose something. Pictures and the like are only looked at.
    fn matters(&self) -> bool {
        const VIEWED: [&str; 16] = [
            "png", "jpg", "jpeg", "gif", "bmp", "webp", "ico", "tif", "tiff", "pdf", "mp3", "wav",
            "mp4", "mkv", "avi", "mov",
        ];
        let ext = self.file.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        self.unsaved() || (!self.inside && self.editable && !VIEWED.contains(&&*ext))
    }

    fn name(&self) -> String {
        self.file.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    pub fn unsaved(&self) -> bool {
        self.changed || stamp(&self.file) != self.saved
    }
}

pub struct Unpacked {
    temp: TempDir,
    pub file: PathBuf,
}

/// Unpack one file into a folder of its own.
pub fn unpack(archive: &Path, entry: &str, env: &JobEnv) -> Result<Unpacked, ArchiveError> {
    let prefix = format!("{TEMP_PREFIX}{}-", std::process::id());
    let temp = tempfile::Builder::new().prefix(&prefix).tempdir()?;
    let opts = ExtractOptions {
        archive_path: archive.to_path_buf(),
        target: ExtractTarget::Custom(temp.path().to_path_buf()),
        password: env.password.clone(),
        selected_entries: vec![entry.to_owned()],
        existing: OnExisting::Fail,
        max_output_bytes: None,
        names: env.names,
    };
    extract_archive(&opts, 0, &env.tracker(), &env.cancel)?;
    let file = sanitize_extract_path(temp.path(), entry)?;
    if !file.is_file() {
        return Err(ArchiveError::EntryNotFound(entry.to_owned()));
    }
    Ok(Unpacked { temp, file })
}

/// Start the program. It runs on another thread, because Windows may show windows of its own.
pub fn launch(file: PathBuf, with: OpenWith, editor: String, shared: Arc<Mutex<SharedState>>, ctx: egui::Context) {
    thread::spawn(move || {
        if let Err(e) = open(&file, with, editor.trim()) {
            let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let text = format!("Cannot open {name}: {e}");
            shared.lock().unwrap().events.push(Event::LaunchFailed(text));
            ctx.request_repaint();
        }
    });
}

fn run_program(program: &Path, file: &Path) -> Result<(), String> {
    std::process::Command::new(program)
        .arg(file)
        .spawn()
        .map(drop)
        .map_err(|e| format!("{}: {e}", program.display()))
}

#[cfg(windows)]
fn open(file: &Path, with: OpenWith, editor: &str) -> Result<(), String> {
    match with {
        OpenWith::Default => shell::open_file(file),
        OpenWith::Choose => shell::open_with(file),
        OpenWith::Editor if editor.is_empty() => {
            let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
            run_program(&Path::new(&windows).join(r"System32\notepad.exe"), file)
        }
        OpenWith::Editor => run_program(Path::new(editor), file),
    }
}

#[cfg(not(windows))]
fn open(file: &Path, with: OpenWith, editor: &str) -> Result<(), String> {
    match with {
        OpenWith::Choose => match dialogs::pick_program_dialog() {
            Some(program) => run_program(&program, file),
            None => Ok(()),
        },
        OpenWith::Editor if !editor.is_empty() => run_program(Path::new(editor), file),
        _ => run_program(Path::new("xdg-open"), file),
    }
}

impl ArchiverApp {
    /// Look for changed files now and then, and save those that need no question.
    pub fn watch_opened(&mut self, ctx: &egui::Context, busy: bool) {
        if self.opened.is_empty() {
            return;
        }
        ctx.request_repaint_after(INTERVAL);
        if self.looked.is_some_and(|t| t.elapsed() < INTERVAL) {
            return;
        }
        self.looked = Some(Instant::now());
        let mut found = false;
        for file in &mut self.opened {
            found |= file.look() && file.asks();
        }
        if found {
            let attention = egui::UserAttentionType::Informational;
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(attention));
        }
        let ready = |f: &OpenedFile| f.changed && !f.shown && f.auto && f.editable && f.error.is_none();
        if let Some(index) = self.opened.iter().position(ready) {
            if !busy && self.prompt.is_none() {
                self.save_back(index);
            }
        }
    }

    fn save_back(&mut self, index: usize) {
        let file = &mut self.opened[index];
        file.error = None;
        // A change during the packing differs from this and is found again.
        self.saving = Some((index, stamp(&file.file)));
        self.archive_password = file.password.clone();
        self.names = file.names;
        self.password_path = Some(file.archive.clone());
        let job = Job::Edit {
            archive: file.archive.clone(),
            edit: ArchiveEdit::Replace {
                path: file.entry.clone(),
                input: file.file.clone(),
                level: CompressionLevel::Normal,
            },
        };
        self.start(job);
    }

    /// The job that puts a file back has ended.
    pub fn saved_back(&mut self, result: Result<(), String>) {
        let Some((index, stamp)) = self.saving.take() else {
            return;
        };
        let password = self.archive_password.clone();
        let file = &mut self.opened[index];
        match result {
            Ok(()) => {
                file.saved = stamp;
                file.changed = false;
                file.password = password;
            }
            Err(e) => file.error = Some(e),
        }
    }

    /// Ask what to do with a changed file.
    pub fn draw_opened(&mut self, ctx: &egui::Context, busy: bool) -> bool {
        if self.saving.is_some() {
            return false;
        }
        let Some(index) = self.opened.iter().position(OpenedFile::asks) else {
            return false;
        };
        let file = &mut self.opened[index];
        let archive = file.archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let (mut save, mut copy, mut discard) = (false, false, false);
        theme::dialog(ctx, "Changed File", icon::FLOPPY_DISK, 480.0, false, |ui| {
            ui.add(egui::Label::new(semi(&file.entry)).wrap());
            if file.editable {
                ui.label(format!("This file was changed. Save it back to {archive}?"));
            } else {
                ui.label(format!("This file was changed, but {archive} cannot be changed. You can keep a copy."));
            }
            if let Some(e) = &file.error {
                theme::note(ui, icon::WARNING_CIRCLE, theme::palette(ui).error, &format!("It was not saved: {e}"));
            }
            if file.editable && !file.inside {
                theme::switch_row(ui, "Save later changes without asking", "Only for this file", &mut file.auto);
            }
            theme::footer(ui, |ui| {
                if file.editable {
                    save = theme::primary(ui, "Save to Archive", !busy);
                }
                copy = theme::secondary(ui, "Save a Copy...");
                discard = theme::secondary(ui, "Do Not Save");
            });
        });
        if save {
            self.save_back(index);
        } else if copy {
            if let Some(to) = dialogs::save_copy_dialog(&file.name()) {
                let now = stamp(&file.file);
                match std::fs::copy(&file.file, &to) {
                    Ok(_) => {
                        file.saved = now;
                        file.changed = false;
                        file.error = None;
                        self.toast = Some(format!("Saved {}", to.display()));
                    }
                    Err(e) => file.error = Some(e.to_string()),
                }
            }
        } else if discard {
            file.saved = file.seen;
            file.changed = false;
            file.error = None;
        }
        true
    }

    /// Closing would cut other programs off from the archive, so ask first.
    pub fn draw_closing(&mut self, ctx: &egui::Context) -> bool {
        let closing = ctx.input(|i| i.viewport().close_requested()) && !self.closing;
        if closing && !self.shared.lock().unwrap().busy && self.leave_before_closing() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            return false;
        }
        if closing && self.opened.iter().any(OpenedFile::matters) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.ask_close = true;
        }
        if !self.ask_close {
            return false;
        }
        let (mut close, mut stay) = (false, false);
        let closed = theme::dialog(ctx, "Close RS.Archive?", icon::WARNING, 480.0, true, |ui| {
            let p = theme::palette(ui);
            ui.label("These files were opened from an archive. Their temporary copies will be deleted, so save and close them in the other program first.");
            theme::card(ui, |ui| {
                for file in self.opened.iter().filter(|f| f.matters()).take(12) {
                    ui.horizontal(|ui| {
                        let (glyph, color) = theme::file_icon(&file.name(), false, ui.visuals().dark_mode);
                        theme::show_icon(ui, glyph, 17.0, color, true);
                        ui.label(semi(file.name()));
                        if file.unsaved() {
                            ui.label(RichText::new("not saved in the archive").small().color(p.error));
                        }
                    });
                }
            });
            theme::footer(ui, |ui| {
                stay = theme::primary(ui, "Keep Open", true);
                close = theme::secondary(ui, "Close RS.Archive");
            });
        });
        if stay || closed {
            self.ask_close = false;
        }
        if close {
            self.closing = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn a_changed_file_goes_back() {
        let tmp = TempDir::new().unwrap();
        write(&tmp.path().join("d/a.txt"), "old");
        write(&tmp.path().join("d/b.txt"), "other");
        let archive = tmp.path().join("x.7z");
        let opts = CreateOptions {
            inputs: vec![tmp.path().join("d")],
            output_path: archive.clone(),
            format: ArchiveFormat::SevenZ,
            level: CompressionLevel::Normal,
            password: Some("pw".to_owned()),
            threads: 1,
            overwrite: false,
            part_size: None,
            dictionary: None,
            solid: false,
        };
        create_archive(&opts, &ProgressTracker::noop("t"), &CancelToken::new()).unwrap();
        let env = JobEnv {
            password: Some("pw".to_owned()),
            ..JobEnv::for_test()
        };
        let unpacked = unpack(&archive, "d/a.txt", &env).unwrap();
        let path = unpacked.file.clone();
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        let mut file = OpenedFile::new(archive.clone(), None, NameEncoding::Auto, true, "d/a.txt".into(), unpacked);
        assert!(!file.look() && !file.unsaved());

        write(&path, "new text");
        assert!(file.unsaved());
        assert!(!file.look(), "it may still be written");
        assert!(file.look());
        assert!(!file.look(), "found only once");
        std::fs::remove_file(&path).unwrap();
        assert!(!file.look() && file.changed, "an editor replaces the file");
        write(&path, "new text");

        let edit = ArchiveEdit::Replace {
            path: "d/a.txt".into(),
            input: path,
            level: CompressionLevel::Normal,
        };
        let Ok(JobOutput::Edited(..)) = (Job::Edit { archive: archive.clone(), edit }).run(&env) else {
            panic!("not saved");
        };
        let again = unpack(&archive, "d/a.txt", &env).unwrap();
        assert_eq!(std::fs::read(&again.file).unwrap(), b"new text");
        assert!(unpack(&archive, "d", &env).is_err(), "a folder is not a file");

        // An archive in this window is asked about only after it is left.
        let path = again.file.clone();
        let mut inner = OpenedFile::shown(archive.clone(), None, NameEncoding::Auto, true, "d/a.txt".into(), again);
        assert!(inner.is_shown_at(&path) && inner.is_from(&archive) && !inner.matters());
        write(&path, "changed inside");
        inner.look();
        inner.look();
        assert!(!inner.asks() && inner.matters());
        assert!(inner.hide() && inner.asks());
    }
}
