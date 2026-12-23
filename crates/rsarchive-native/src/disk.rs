//! Walking through the folders of the disk while no archive is open.

use super::*;
use entries::{exact, kind, list};
use std::ffi::OsStr;
use std::sync::atomic::{AtomicU64, Ordering};
use table::{Line, Selection, Table, sort_by};
use theme::icon;
use window::Extract;

const COLUMNS: [(&str, f32); 4] = [("Name", 0.0), ("Size", 90.0), ("Type", 130.0), ("Modified", 130.0)];

#[derive(Clone, Default, Debug)]
pub struct Item {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// Like in the list of an archive, so that text order is time order.
    pub modified: String,
    /// Something else than a file or folder in a folder: an icon and what it is.
    pub special: Option<(&'static str, String)>,
}

/// A folder, or the list of drives.
type Place = Option<PathBuf>;

pub enum Read {
    Folder(Place, Vec<Item>),
    /// The typed path is a file.
    File(PathBuf),
    Failed(String),
}

/// What was read, and for which request.
pub struct Answer {
    request: u64,
    /// The user typed the path, so it may take the place of an archive.
    typed: bool,
    /// Without them, the selection stays as it is by then.
    select: Option<Vec<PathBuf>>,
    read: Read,
}

#[derive(Default)]
pub struct DiskView {
    place: Place,
    items: Vec<Item>,
    /// Indexes of the items that are shown, in their order.
    rows: Vec<usize>,
    filter: String,
    sort: (usize, bool),
    pub selection: Selection,
    pub hidden: bool,
    /// Older requests that are still running do not count any more.
    request: u64,
    loading: bool,
    pub dialog: Option<DiskDialog>,
}

pub enum DiskDialog {
    Rename { path: PathBuf, name: String },
    NewFolder(String),
    Delete(Vec<PathBuf>),
}

#[derive(Clone, Copy, PartialEq)]
pub enum DiskAction {
    /// Folders and archives in this window, anything else in its program.
    Open,
    OpenInside,
    Launch(OpenWith),
    Extract(Extract),
    Test,
    Create,
    Hash,
    Rename,
    Delete,
    NewFolder,
    ShowInExplorer,
    Refresh,
}

/// Whether the list of drives exists above the folders.
const DRIVES: bool = cfg!(windows);

fn read_folder(dir: &Path, hidden: bool) -> std::io::Result<Vec<Item>> {
    let mut items = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        // A link counts as what it leads to. What cannot be read is still there.
        let own = entry.metadata().ok();
        if !hidden && is_hidden(&name, own.as_ref()) {
            continue;
        }
        let meta = match own {
            Some(m) if m.file_type().is_symlink() => std::fs::metadata(&path).ok(),
            own => own,
        };
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        let modified = meta.as_ref().and_then(|m| m.modified().ok());
        items.push(Item {
            name,
            is_dir,
            size: meta.filter(|_| !is_dir).map_or(0, |m| m.len()),
            modified: modified.map(rsarchive_core::output::format_time).unwrap_or_default(),
            special: None,
            path,
        });
    }
    Ok(items)
}

#[cfg(windows)]
fn is_hidden(_: &str, meta: Option<&std::fs::Metadata>) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 2;
    meta.is_some_and(|m| m.file_attributes() & HIDDEN != 0)
}

#[cfg(not(windows))]
fn is_hidden(name: &str, _: Option<&std::fs::Metadata>) -> bool {
    name.starts_with('.')
}

/// Read a folder. When it is gone, `climb` goes to the closest one that exists.
fn read(place: Place, hidden: bool, climb: bool) -> Read {
    let Some(mut dir) = place else {
        #[cfg(windows)]
        return Read::Folder(None, shell::places());
        #[cfg(not(windows))]
        return read(Some("/".into()), hidden, climb);
    };
    loop {
        if dir.is_file() {
            return Read::File(dir);
        }
        match read_folder(&dir, hidden) {
            Ok(items) => return Read::Folder(Some(dir), items),
            Err(e) if climb && e.kind() == std::io::ErrorKind::NotFound => match dir.parent() {
                Some(parent) => dir = parent.to_path_buf(),
                // An unplugged drive.
                None => return read(None, hidden, false),
            },
            Err(e) => return Read::Failed(format!("Cannot open {}: {e}", dir.display())),
        }
    }
}

/// Parts of the path that lead somewhere, from the outermost.
fn crumbs(place: &Path) -> Vec<(String, PathBuf)> {
    let mut all: Vec<_> = place
        .ancestors()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| {
            let name = p.file_name().unwrap_or(p.as_os_str()).to_string_lossy();
            let name = name.trim_start_matches(r"\\?\").trim_end_matches('\\');
            (if name.is_empty() { "/" } else { name }.to_owned(), p.to_path_buf())
        })
        .collect();
    all.reverse();
    all
}

fn is_archive(item: &Item) -> bool {
    !item.is_dir && detect_by_extension(Path::new(&item.name)).is_ok()
}

/// A name that Windows takes and that stays in the folder.
fn check_name(name: &str) -> Result<(), &'static str> {
    let bad = |c: char| c.is_control() || r#"<>:"/\|?*"#.contains(c);
    if name.trim().is_empty() || matches!(name, "." | "..") {
        Err("")
    } else if name.contains(bad) {
        Err(r#"A name cannot contain < > : " / \ | ? *"#)
    } else if name.ends_with(['.', ' ']) {
        Err("A name cannot end with a dot or a space")
    } else {
        Ok(())
    }
}

/// Never replaces anything.
fn rename(from: &Path, to: &Path) -> Result<(), String> {
    #[cfg(windows)]
    return shell::rename(from, to);
    #[cfg(not(windows))]
    {
        if std::fs::symlink_metadata(to).is_ok() {
            return Err("this name is already taken".to_owned());
        }
        std::fs::rename(from, to).map_err(|e| e.to_string())
    }
}

impl DiskView {
    fn arrange(&mut self) {
        let shown = |i: &usize| self.items[*i].name.to_lowercase().contains(&self.filter);
        let mut rows: Vec<usize> = (0..self.items.len()).filter(shown).collect();
        let key = |i: &usize| {
            let item = &self.items[*i];
            let (number, text) = match self.sort.0 {
                1 => (item.size, String::new()),
                2 => (0, kind(&item.name, item.is_dir).to_lowercase()),
                3 => (0, item.modified.clone()),
                _ => (0, String::new()),
            };
            (number, text, item.name.to_lowercase())
        };
        // Drives have an order of their own.
        if self.place.is_some() || !DRIVES {
            rows.sort_by_cached_key(key);
            if self.sort.1 {
                rows.reverse();
            }
            rows.sort_by_key(|i| !self.items[*i].is_dir);
        }
        self.rows = rows;
    }

    fn show(&mut self, place: Place, items: Vec<Item>, select: Option<&[PathBuf]>) {
        let selected = self.selected_paths();
        let at = |view: &Self, row: usize| view.rows.get(row).map(|i| view.items[*i].path.clone());
        let cursor = at(self, self.selection.cursor());
        self.place = place;
        self.items = items;
        self.arrange();
        match select {
            Some(select) => self.select(select),
            None => {
                let cursor = cursor.and_then(|path| self.rows_of(&[path]).first().copied());
                self.selection.moved(self.rows_of(&selected), cursor);
            }
        }
    }

    fn rows_of(&self, paths: &[PathBuf]) -> Vec<usize> {
        let paths: std::collections::HashSet<&PathBuf> = paths.iter().collect();
        let rows = self.rows.iter().enumerate();
        rows.filter(|(_, i)| paths.contains(&self.items[**i].path)).map(|(row, _)| row).collect()
    }

    fn select(&mut self, paths: &[PathBuf]) {
        self.selection.set(self.rows_of(paths));
    }

    pub fn selected(&self) -> impl Iterator<Item = &Item> {
        self.selection.iter().map(|row| &self.items[self.rows[row]])
    }

    pub fn selected_paths(&self) -> Vec<PathBuf> {
        self.selected().map(|i| i.path.clone()).collect()
    }

    /// The selected files, if all of them look like archives.
    pub fn selected_archives(&self) -> Vec<PathBuf> {
        if self.selected().all(is_archive) { self.selected_paths() } else { Vec::new() }
    }

    fn single(&self) -> Option<&Item> {
        self.selection.single().map(|row| &self.items[self.rows[row]])
    }

    pub fn place(&self) -> Option<&Path> {
        self.place.as_deref()
    }

    pub fn can_go_up(&self) -> bool {
        self.place.as_ref().is_some_and(|p| DRIVES || p.parent().is_some())
    }

    pub fn status(&self) -> String {
        if self.loading {
            return "Reading...".to_owned();
        }
        let count = self.selection.len();
        if count > 0 {
            let size: u64 = self.selected().map(|i| i.size).sum();
            let size = if size > 0 { format!(" ({})", fmt_bytes(size)) } else { String::new() };
            return format!("{count} selected{size}");
        }
        if self.place.is_none() && DRIVES {
            return String::new();
        }
        let folders = self.rows.iter().filter(|i| self.items[**i].is_dir).count();
        format!("{} files, {folders} folders", self.rows.len() - folders)
    }
}

impl ArchiverApp {
    fn read_place(&mut self, place: Place, select: Option<Vec<PathBuf>>, climb: bool, typed: bool) {
        static REQUESTS: AtomicU64 = AtomicU64::new(1);
        let request = REQUESTS.fetch_add(1, Ordering::Relaxed);
        self.disk.request = request;
        self.disk.loading = true;
        let (shared, ctx, hidden) = (self.shared.clone(), self.ctx.clone(), self.disk.hidden);
        // A network drive may take its time.
        thread::spawn(move || {
            let read = read(place, hidden, climb);
            shared.lock().unwrap().events.push(Event::Disk(Answer { request, typed, select, read }));
            ctx.request_repaint();
        });
    }

    /// Show a folder, with these files selected.
    pub fn browse(&mut self, place: Place, select: Vec<PathBuf>) {
        self.filter.clear();
        self.last_error = None;
        self.toast = None;
        self.read_place(place, Some(select), true, false);
    }

    /// Read the folder again after something in it may have changed.
    pub fn refresh_disk(&mut self) {
        if self.listing.is_none() && !self.disk.loading {
            self.read_place(self.disk.place.clone(), None, true, false);
        }
    }

    /// Show the folder that the user typed, or open the archive.
    pub fn go_to_typed(&mut self, text: &str) {
        let text = text.trim().trim_matches('"');
        if text.is_empty() {
            return;
        }
        let base = match self.outermost() {
            Some(archive) => archive.parent().map(Path::to_path_buf),
            None => self.disk.place.clone(),
        };
        // "C:" alone would be the current folder of that drive.
        let text = if text.len() == 2 && text.ends_with(':') { format!("{text}\\") } else { text.to_owned() };
        let path = base.map_or(PathBuf::from(&text), |b| b.join(&text));
        self.last_error = None;
        self.read_place(Some(path), Some(Vec::new()), false, true);
    }

    pub fn disk_answered(&mut self, answer: Answer) {
        if answer.request != self.disk.request {
            return;
        }
        self.disk.loading = false;
        match answer.read {
            Read::Folder(place, items) => {
                if answer.typed && self.listing.is_some() {
                    self.forget_archive();
                }
                if answer.typed {
                    self.filter.clear();
                }
                self.disk.show(place, items, answer.select.as_deref());
            }
            Read::File(path) => {
                if !self.shared.lock().unwrap().busy {
                    self.open_archive(path);
                }
            }
            Read::Failed(e) => self.last_error = Some(e),
        }
    }

    pub fn disk_up(&mut self) {
        if let Some(place) = self.disk.place.clone().filter(|_| self.disk.can_go_up()) {
            self.browse(place.parent().map(Path::to_path_buf), vec![place]);
        }
    }

    pub fn disk_menu(ui: &mut egui::Ui, view: &DiskView, idle: bool) -> Option<DiskAction> {
        theme::menu(ui);
        let selected = view.selection.len();
        let single = view.single();
        let file = idle && single.is_some_and(|i| !i.is_dir);
        // Drives and the like stay as they are.
        let own = idle && selected > 0 && view.selected().all(|i| i.special.is_none());
        let archives = !view.selected_archives().is_empty();
        let mut action = None;
        let room = ui.ctx().screen_rect().height() - 24.0;
        // Without a least height it would stay where the mouse is and scroll.
        ScrollArea::vertical().max_height(room).min_scrolled_height(room).show(ui, |ui| {
            let mut button = |ui: &mut egui::Ui, (glyph, label, keys): (&str, &str, &str), enabled: bool, what: DiskAction| {
                if theme::menu_item(ui, glyph, label, keys, enabled).clicked() {
                    action = Some(what);
                    ui.close_menu();
                }
            };
            button(ui, (icon::ARROW_SQUARE_OUT, "Open", "Enter"), idle && single.is_some(), DiskAction::Open);
            if archives {
                let launch = DiskAction::Launch(OpenWith::Default);
                button(ui, (icon::APP_WINDOW, "Open in Its Program", "Shift+Enter"), file, launch);
            } else {
                button(ui, (icon::FILE_ZIP, "Open as Archive", "Ctrl+Enter"), file, DiskAction::OpenInside);
            }
            button(ui, (icon::APP_WINDOW, "Open With...", ""), file, DiskAction::Launch(OpenWith::Choose));
            if archives {
                theme::menu_separator(ui);
                for (glyph, label, how) in [
                    (icon::EXPORT, "Extract To...", Extract::Choose),
                    (icon::DOWNLOAD_SIMPLE, "Extract Here", Extract::Here),
                    (icon::FOLDER_SIMPLE_PLUS, "Extract to New Folder", Extract::ToFolder),
                ] {
                    button(ui, (glyph, label, ""), idle, DiskAction::Extract(how));
                }
                button(ui, (icon::SEAL_CHECK, "Test", ""), idle, DiskAction::Test);
            } else {
                button(ui, (icon::PENCIL_SIMPLE, "Edit in Text Editor", "F4"), file, DiskAction::Launch(OpenWith::Editor));
            }
            theme::menu_separator(ui);
            button(ui, (icon::PACKAGE, "Create Archive...", "Ctrl+N"), own, DiskAction::Create);
            button(ui, (icon::HASH, "Checksums", ""), own, DiskAction::Hash);
            theme::menu_separator(ui);
            button(ui, (icon::CURSOR_TEXT, "Rename...", "F2"), own && selected == 1, DiskAction::Rename);
            if cfg!(windows) {
                button(ui, (icon::TRASH, "Move to Recycle Bin...", "Del"), own, DiskAction::Delete);
            }
            button(ui, (icon::FOLDER_PLUS, "New Folder...", "F7"), idle && view.place.is_some(), DiskAction::NewFolder);
            theme::menu_separator(ui);
            if cfg!(windows) {
                button(ui, (icon::FOLDER_OPEN, "Show in Explorer", ""), view.place.is_some(), DiskAction::ShowInExplorer);
            }
            button(ui, (icon::ARROW_CLOCKWISE, "Refresh", "F5"), true, DiskAction::Refresh);
        });
        action
    }

    pub fn disk_action(&mut self, action: DiskAction) {
        let selected = self.disk.selected_paths();
        let own = !selected.is_empty() && self.disk.selected().all(|i| i.special.is_none());
        match action {
            DiskAction::Open => {
                let Some(item) = self.disk.single().cloned() else {
                    return;
                };
                if item.is_dir {
                    self.browse(Some(item.path), Vec::new());
                } else if is_archive(&item) {
                    self.open_archive(rsarchive_core::first_volume(&item.path));
                } else {
                    self.disk_action(DiskAction::Launch(OpenWith::Default));
                }
            }
            DiskAction::OpenInside => {
                if let Some(item) = self.disk.single().filter(|i| !i.is_dir) {
                    self.open_archive(item.path.clone());
                }
            }
            DiskAction::Launch(with) => {
                if let Some(item) = self.disk.single().filter(|i| !i.is_dir) {
                    let (editor, shared) = (self.text_editor.clone(), self.shared.clone());
                    opened::launch(item.path.clone(), with, editor, shared, self.ctx.clone());
                }
            }
            DiskAction::Extract(how) => match &self.disk.selected_archives()[..] {
                [] => {}
                [one] => self.extract_file(rsarchive_core::first_volume(one), how),
                several => {
                    let mut batch = batch::Batch::default();
                    batch.add(several.iter().cloned());
                    self.batch = Some(batch);
                }
            },
            DiskAction::Test => match &self.disk.selected_archives()[..] {
                [] => {}
                [one] => self.start(Job::Test(rsarchive_core::first_volume(one))),
                // The small window tells about each of them.
                several => {
                    let run = std::env::current_exe()
                        .and_then(|exe| std::process::Command::new(exe).arg("test").args(several).spawn());
                    if let Err(e) = run {
                        self.last_error = Some(e.to_string());
                    }
                }
            },
            DiskAction::Create if own => self.create.open(selected),
            DiskAction::Hash if own => self.start(Job::Hash(selected)),
            DiskAction::Rename if own => {
                if let Some(item) = self.disk.single() {
                    self.disk.dialog = Some(DiskDialog::Rename { path: item.path.clone(), name: item.name.clone() });
                }
            }
            DiskAction::Delete if own && cfg!(windows) => self.disk.dialog = Some(DiskDialog::Delete(selected)),
            DiskAction::NewFolder if self.disk.place.is_some() => {
                self.disk.dialog = Some(DiskDialog::NewFolder(String::new()));
            }
            DiskAction::ShowInExplorer => {
                #[cfg(windows)]
                if let Some(path) = selected.into_iter().next().or(self.disk.place.clone()) {
                    self.last_error = shell::show_in_explorer(&path).err();
                }
            }
            DiskAction::Refresh => self.refresh_disk(),
            _ => {}
        }
    }

    fn disk_keys(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};
        if theme::menu_open(ctx) || ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        let key = |modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        if key(Modifiers::NONE, Key::Backspace) || key(Modifiers::ALT, Key::ArrowUp) {
            return self.disk_up();
        }
        for (modifiers, pressed, action) in [
            (Modifiers::COMMAND, Key::Enter, DiskAction::OpenInside),
            (Modifiers::SHIFT, Key::Enter, DiskAction::Launch(OpenWith::Default)),
            (Modifiers::NONE, Key::Enter, DiskAction::Open),
            (Modifiers::NONE, Key::F4, DiskAction::Launch(OpenWith::Editor)),
            (Modifiers::NONE, Key::F2, DiskAction::Rename),
            (Modifiers::NONE, Key::Delete, DiskAction::Delete),
            (Modifiers::NONE, Key::F7, DiskAction::NewFolder),
            (Modifiers::NONE, Key::F5, DiskAction::Refresh),
        ] {
            if pressed == Key::Enter && modifiers == Modifiers::NONE && key(Modifiers::ALT, Key::Enter) {
                self.show_info = !self.show_info;
            } else if key(modifiers, pressed) {
                return self.disk_action(action);
            }
        }
        let disk = &mut self.disk;
        let (items, rows) = (&disk.items, &disk.rows);
        disk.selection.keys(ctx, rows.len(), |row| &items[rows[row]].name);
    }

    pub fn draw_disk(&mut self, ui: &mut egui::Ui, busy: bool) {
        let filter = self.filter.trim().to_lowercase();
        if filter != self.disk.filter {
            self.disk.filter = filter;
            self.disk.arrange();
            self.disk.selection.clear();
        }
        // Another program may have changed the folder meanwhile.
        if ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::WindowFocused(true)))) {
            self.refresh_disk();
        }
        if !busy && !self.window_open() {
            self.disk_keys(ui.ctx());
        }
        if ui.input(|i| !i.raw.hovered_files.is_empty()) {
            let p = theme::palette(ui);
            let rect = ui.max_rect();
            ui.painter().rect(rect, 12.0, p.accent_soft, Stroke::new(1.0_f32, p.accent));
        }
        let table = Table {
            id: "disk",
            columns: &COLUMNS,
            narrow: &[0, 1, 2, 3],
            sort: self.disk.sort,
            rows: self.disk.rows.len(),
            scroll_to: self.disk.selection.scroll_to.take(),
        };
        let dark = ui.visuals().dark_mode;
        let view = &self.disk;
        let line = |row: usize| {
            let item = &view.items[view.rows[row]];
            let size = if item.is_dir && item.size == 0 { String::new() } else { fmt_bytes(item.size) };
            let (icon, kind) = match &item.special {
                Some((glyph, kind)) => ((*glyph, theme::file_icon("", true, dark).1), kind.clone()),
                None => (theme::file_icon(&item.name, item.is_dir, dark), kind(&item.name, item.is_dir)),
            };
            let modified = item.modified.chars().take(16).collect::<String>().replace('T', " ");
            Line { icon, locked: false, texts: vec![item.name.clone(), size, kind, modified] }
        };
        let out = table.show(ui, &view.selection, line, |ui| Self::disk_menu(ui, view, !busy));
        if self.disk.rows.is_empty() && !self.disk.loading {
            let text = if self.disk.filter.is_empty() { "This folder is empty" } else { "Nothing matches the filter" };
            let p = theme::palette(ui);
            let font = egui::FontId::proportional(14.0);
            ui.painter().text(ui.max_rect().center(), egui::Align2::CENTER_CENTER, text, font, p.muted);
        }
        self.disk.selection.apply(ui, &out);
        if out.clicked.is_some() {
            self.toast = None;
            self.last_error = None;
        }
        if let Some(column) = out.sort {
            let selected = self.disk.selected_paths();
            self.disk.sort = sort_by(self.disk.sort, column);
            self.disk.arrange();
            self.disk.select(&selected);
        }
        if let Some(row) = out.opened.filter(|_| !busy) {
            self.disk.selection.only(row);
            return self.disk_action(DiskAction::Open);
        }
        if let Some(action) = out.action {
            return self.disk_action(action);
        }
        #[cfg(windows)]
        if out.dragged && self.disk.selected().all(|i| i.special.is_none()) {
            if let Err(e) = shell::drag_files(self.disk.selected_paths()) {
                self.last_error = Some(e.to_string());
            }
        }
    }

    pub fn draw_disk_dialog(&mut self, ctx: &egui::Context, busy: bool) {
        let Some(mut dialog) = self.disk.dialog.take() else {
            return;
        };
        let (title, glyph, label) = match &dialog {
            DiskDialog::Rename { .. } => ("Rename", icon::CURSOR_TEXT, "Rename"),
            DiskDialog::NewFolder(_) => ("New Folder", icon::FOLDER_PLUS, "Create"),
            DiskDialog::Delete(_) => ("Move to Recycle Bin", icon::TRASH, "Move"),
        };
        let (mut go, mut cancel) = (false, false);
        let closed = theme::dialog(ctx, title, glyph, 460.0, true, |ui| {
            let ready = match &mut dialog {
                DiskDialog::Rename { name, .. } | DiskDialog::NewFolder(name) => {
                    let edit = ui.add(theme::input(name).hint_text("Name").desired_width(f32::INFINITY));
                    go = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui.memory(|m| m.focused().is_none()) {
                        edit.request_focus();
                    }
                    let checked = check_name(name);
                    if let Some(problem) = checked.err().filter(|p| !p.is_empty()) {
                        theme::note(ui, icon::WARNING_CIRCLE, theme::palette(ui).error, problem);
                    }
                    checked.is_ok()
                }
                DiskDialog::Delete(paths) => {
                    ui.label("Move this to the Recycle Bin?");
                    list(ui, paths.iter().map(|p| p.file_name().unwrap_or(OsStr::new("")).to_string_lossy()));
                    true
                }
            };
            theme::footer(ui, |ui| {
                go |= theme::primary(ui, label, ready && !busy);
                go &= ready && !busy;
                cancel = theme::secondary(ui, "Cancel");
            });
        });
        if closed || cancel {
            return;
        }
        if !go {
            self.disk.dialog = Some(dialog);
            return;
        }
        let (done, path) = match dialog {
            DiskDialog::Delete(paths) => return self.start(Job::Recycle(paths)),
            DiskDialog::Rename { path, name } => {
                let new = path.with_file_name(name);
                (rename(&path, &new), new)
            }
            DiskDialog::NewFolder(name) => {
                let Some(place) = self.disk.place.as_ref() else {
                    return;
                };
                let new = place.join(name);
                (std::fs::create_dir(&new).map_err(|e| e.to_string()), new)
            }
        };
        self.last_error = done.err();
        self.read_place(self.disk.place.clone(), Some(vec![path]), true, false);
    }

    /// What the pane on the right shows.
    pub fn disk_facts(&self) -> Vec<(&'static str, String)> {
        let view = &self.disk;
        let Some(item) = view.single() else {
            let place = view.place.as_ref().map_or("This PC".to_owned(), |p| p.display().to_string());
            let mut found = vec![("Folder", place)];
            found.extend(Some(("Contents", view.status())).filter(|(_, status)| !status.is_empty()));
            return found;
        };
        let mut found = vec![("Path", item.path.display().to_string())];
        if item.size > 0 || !item.is_dir {
            found.push(("Size", exact(item.size)));
        }
        if !item.modified.is_empty() {
            found.push(("Modified", item.modified.replace('T', " ")));
        }
        if let Some((_, kind)) = &item.special {
            found.push(("Type", kind.clone()));
        }
        found
    }

    /// Links to the folders on the way to the one that is shown.
    pub fn disk_crumbs(&self) -> Vec<(String, Place)> {
        let folders = self.disk.place.iter().flat_map(|p| crumbs(p)).map(|(name, path)| (name, Some(path)));
        DRIVES.then(|| ("This PC".to_owned(), None)).into_iter().chain(folders).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(view: &DiskView) -> Vec<&str> {
        view.rows.iter().map(|i| &*view.items[*i].name).collect()
    }

    #[test]
    fn folders_are_read_and_sorted() {
        let tmp = tempfile::TempDir::new().unwrap();
        for (name, size) in [("b.txt", 5), ("A.zip", 9), ("c.TXT", 1)] {
            std::fs::write(tmp.path().join(name), vec![0; size]).unwrap();
        }
        std::fs::create_dir_all(tmp.path().join("sub/deeper")).unwrap();
        let Read::Folder(Some(place), items) = read(Some(tmp.path().to_path_buf()), false, false) else {
            panic!("not a folder");
        };
        let mut view = DiskView::default();
        view.show(Some(place.clone()), items.clone(), Some(&[place.join("b.txt")]));
        assert_eq!(names(&view), ["sub", "A.zip", "b.txt", "c.TXT"]);
        assert_eq!(view.selected_paths(), [place.join("b.txt")]);
        assert!(view.selected_archives().is_empty());
        view.sort = (1, true);
        view.show(Some(place.clone()), items.clone(), Some(&[place.join("A.zip")]));
        assert_eq!(names(&view), ["sub", "A.zip", "b.txt", "c.TXT"]);
        assert_eq!(view.selected_archives().len(), 1);
        // Reading it again keeps the selection, and the list does not jump.
        view.selection.scroll_to = None;
        let fewer: Vec<Item> = items.iter().filter(|i| i.name != "sub").cloned().collect();
        view.show(Some(place.clone()), fewer, None);
        assert_eq!((view.selected_paths(), view.selection.cursor()), (vec![place.join("A.zip")], 0));
        assert_eq!(view.selection.scroll_to, None);
        view.sort = (2, false);
        view.filter = "t".to_owned();
        view.arrange();
        assert_eq!(names(&view), ["b.txt", "c.TXT"]);

        // A folder that is gone leads to the closest one that is left.
        let gone = place.join("sub/deeper/no/such");
        assert!(matches!(read(Some(gone.clone()), false, true), Read::Folder(Some(p), _) if p == place.join("sub/deeper")));
        assert!(matches!(read(Some(gone), false, false), Read::Failed(_)));
        assert!(matches!(read(Some(place.join("A.zip")), false, false), Read::File(_)));
    }

    /// A long menu near the lower edge moves up instead of being cut off.
    #[test]
    fn the_menu_fits_into_the_window() {
        let ctx = egui::Context::default();
        theme::setup_fonts(&ctx);
        theme::apply(&ctx, true);
        let item = |i: usize| Item { name: format!("{i}.zip"), path: format!("{i}.zip").into(), ..Default::default() };
        let mut view = DiskView::default();
        view.show(Some("x".into()), (0..12).map(item).collect(), None);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1040.0, 680.0));
        let mut time = 0.0;
        let mut frame = |events: Vec<egui::Event>| {
            time += 0.1;
            let input = egui::RawInput { time: Some(time), events, screen_rect: Some(screen), ..Default::default() };
            let mut drawn = None;
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let table = Table { id: "t", columns: &COLUMNS, narrow: &[0, 1, 2, 3], sort: (0, false), rows: 12, scroll_to: None };
                    let line = |_| Line { icon: ("", Color32::RED), locked: false, texts: vec![String::new(); 4] };
                    let seen = std::cell::Cell::new(None);
                    let out = table.show(ui, &view.selection, line, |ui| {
                        let action = ArchiverApp::disk_menu(ui, &view, true);
                        seen.set(Some(ui.min_rect()));
                        action
                    });
                    view.selection.apply(ui, &out);
                    drawn = seen.get();
                });
            });
            drawn
        };
        let pos = egui::pos2(200.0, 350.0);
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![]);
        frame(vec![egui::Event::PointerMoved(pos)]);
        frame(vec![press(true)]);
        frame(vec![press(false)]);
        for _ in 0..5 {
            frame(vec![]);
        }
        let menu = frame(vec![]).expect("the menu stays open");
        // Cut off at the mouse it would have 330 at most. Outside Windows it is two lines shorter.
        assert!(screen.contains_rect(menu) && menu.height() > 400.0, "{menu:?}");
    }

    #[test]
    fn names_stay_in_the_folder_and_replace_nothing() {
        for bad in ["", " ", "..", r"a\b", "a/b", "a:b", "x.", "x "] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        assert!(check_name("Příliš žluťoučký.txt").is_ok());
        let tmp = tempfile::TempDir::new().unwrap();
        let at = |name: &str| tmp.path().join(name);
        std::fs::write(at("a"), "a").unwrap();
        std::fs::write(at("b"), "b").unwrap();
        assert!(rename(&at("a"), &at("b")).is_err());
        assert_eq!(std::fs::read(at("b")).unwrap(), b"b");
        rename(&at("a"), &at("c")).unwrap();
        assert!(!at("a").exists() && at("c").exists());
    }

    #[cfg(windows)]
    #[test]
    fn paths_split_into_crumbs() {
        let split = |p: &str| crumbs(Path::new(p)).into_iter().map(|(n, p)| (n, p.display().to_string())).collect::<Vec<_>>();
        let pairs = |all: &[(&str, &str)]| all.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
        assert_eq!(split(r"C:\Users\x"), pairs(&[("C:", r"C:\"), ("Users", r"C:\Users"), ("x", r"C:\Users\x")]));
        assert_eq!(split(r"\\srv\share\d"), pairs(&[(r"\\srv\share", r"\\srv\share\"), ("d", r"\\srv\share\d")]));
    }

    #[cfg(windows)]
    #[test]
    fn the_top_lists_drives() {
        let Read::Folder(None, items) = read(None, false, false) else {
            panic!("not the list of drives");
        };
        let system = std::env::var("SystemDrive").unwrap() + "\\";
        assert!(items.iter().any(|i| i.path == Path::new(&system) && i.special.is_some()));
    }
}
