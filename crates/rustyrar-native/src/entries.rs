//! The list of archive entries: selecting, dragging out, and changing them.

use super::*;
use theme::{icon, semi};
use rustyrar_core::{ArchiveEdit, supports_edit, volume_paths};
use table::{Line, Selection, Table, sort_by};
use std::collections::BTreeSet;

const COLUMNS: [(&str, f32); 7] = [
    ("Name", 0.0),
    ("Size", 84.0),
    ("Type", 84.0),
    ("Packed", 84.0),
    ("Ratio", 70.0),
    ("Modified", 125.0),
    ("Method", 80.0),
];

/// One line of the list. A folder may exist only as a part of longer paths.
#[derive(Clone, Default, Debug)]
pub struct Row {
    pub path: String,
    /// The path below the folder that is shown.
    name: String,
    pub is_dir: bool,
    entry: Option<usize>,
    /// Of a folder: everything in it.
    size: u64,
    packed: u64,
    files: usize,
}

/// What the list depends on.
#[derive(Clone, Default, PartialEq)]
struct Look {
    filter: String,
    /// The folder that is shown; empty for the top level.
    dir: String,
    /// Everything below the folder in one list.
    flat: bool,
    /// Column, and whether it is reversed.
    sort: (usize, bool),
}

/// What the list shows and what is selected in it.
#[derive(Default)]
pub struct EntryView {
    listing: Option<Arc<ArchiveListing>>,
    /// The state of `rows`, and the one that is wanted.
    shown: Look,
    look: Look,
    rows: Vec<Row>,
    pub selection: Selection,
    pub editable: bool,
}

pub fn kind(name: &str, is_dir: bool) -> String {
    match name.rsplit_once('.') {
        _ if is_dir => "File folder".to_owned(),
        Some((_, ext)) => format!("{} File", ext.to_ascii_uppercase()),
        None => "File".to_owned(),
    }
}

fn ratio(row: &Row) -> Option<f64> {
    (row.size > 0 && row.packed > 0).then(|| (1.0 - row.packed as f64 / row.size as f64) * 100.0)
}

fn build_rows(entries: &[ArchiveEntry], look: &Look) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let mut folders = std::collections::HashMap::new();
    for (index, e) in entries.iter().enumerate() {
        let below = match e.path.strip_prefix(&look.dir) {
            Some(rest) if look.dir.is_empty() => rest,
            Some(rest) => match rest.strip_prefix('/') {
                Some(rest) => rest,
                None => continue,
            },
            None => continue,
        };
        if below.is_empty() {
            continue;
        }
        let row = Row {
            path: e.path.clone(),
            name: below.to_owned(),
            is_dir: e.is_dir,
            entry: Some(index),
            size: e.size,
            packed: e.compressed_size.unwrap_or(0),
            files: usize::from(!e.is_dir),
        };
        if look.flat || !look.filter.is_empty() {
            if look.filter.is_empty() || below.to_lowercase().contains(&look.filter) {
                rows.push(row);
            }
            continue;
        }
        let (name, deeper) = match below.split_once('/') {
            Some((name, _)) => (name, true),
            None => (below, false),
        };
        if !deeper && !e.is_dir {
            rows.push(row);
            continue;
        }
        let at = *folders.entry(name).or_insert_with(|| {
            rows.push(Row {
                path: e.path[..e.path.len() - below.len() + name.len()].to_owned(),
                name: name.to_owned(),
                is_dir: true,
                ..Default::default()
            });
            rows.len() - 1
        });
        let folder = &mut rows[at];
        if !deeper {
            folder.entry = Some(index);
        } else if !e.is_dir {
            folder.size += row.size;
            folder.packed += row.packed;
            folder.files += 1;
        }
    }

    let text = |r: &Row| match (look.sort.0, r.entry.map(|i| &entries[i])) {
        (2, _) => kind(&r.name, r.is_dir).to_lowercase(),
        (5, Some(e)) => e.modified.clone().unwrap_or_default(),
        (6, Some(e)) => e.method.clone().unwrap_or_default(),
        _ => String::new(),
    };
    let number = |r: &Row| match look.sort.0 {
        1 => r.size as f64,
        3 => r.packed as f64,
        4 => ratio(r).unwrap_or(-1.0),
        _ => 0.0,
    };
    let mut keyed: Vec<_> = rows
        .into_iter()
        .map(|r| (number(&r), text(&r), r.name.to_lowercase(), r))
        .collect();
    keyed.sort_by(|a, b| {
        let order = a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.cmp(&b.2));
        let order = if look.sort.1 { order.reverse() } else { order };
        // Folders stay on top.
        b.3.is_dir.cmp(&a.3.is_dir).then(order)
    });
    keyed.into_iter().map(|k| k.3).collect()
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

impl EntryView {
    /// A new archive, folder, or filter starts without a selection, so nothing hidden stays
    /// selected.
    fn refresh(&mut self, listing: &Arc<ArchiveListing>, filter: &str) {
        self.look.filter = filter.trim().to_lowercase();
        let same = self.listing.as_ref().is_some_and(|l| Arc::ptr_eq(l, listing));
        if same && self.look == self.shown {
            return;
        }
        if !same {
            let path = &listing.archive_path;
            self.editable = supports_edit(listing.format) && volume_paths(path) == [path.as_path()];
            if self.listing.as_ref().is_none_or(|l| l.archive_path != *path) {
                self.look.dir.clear();
            }
        }
        // A change of the archive may have removed the folder.
        while !self.look.dir.is_empty() {
            let inside = format!("{}/", self.look.dir);
            let exists = |e: &ArchiveEntry| e.path.starts_with(&inside) || (e.is_dir && e.path == self.look.dir);
            if listing.entries.iter().any(exists) {
                break;
            }
            self.look.dir = parent(&self.look.dir).to_owned();
        }
        self.rows = build_rows(&listing.entries, &self.look);
        self.listing = Some(listing.clone());
        self.shown = self.look.clone();
        self.selection.clear();
    }

    pub fn selected_rows(&self) -> impl Iterator<Item = &Row> {
        self.selection.iter().map(|row| &self.rows[row])
    }

    pub fn selected_paths(&self) -> Vec<String> {
        self.selected_rows().map(|r| r.path.clone()).collect()
    }

    pub fn selected_count(&self) -> usize {
        self.selection.len()
    }

    fn single(&self) -> Option<&Row> {
        self.selection.single().map(|row| &self.rows[row])
    }

    /// Show an archive again as it was left.
    pub fn come_back(&mut self, listing: &Arc<ArchiveListing>, dir: String, entry: &str) {
        self.listing = None;
        self.refresh(listing, "");
        self.look.dir = dir;
        self.refresh(listing, "");
        if let Some(row) = self.rows.iter().position(|r| r.path == entry) {
            self.selection.set([row]);
        }
    }

    /// The folder that is shown.
    pub fn dir(&self) -> &str {
        &self.look.dir
    }

    pub fn go_up(&mut self) {
        self.look.dir = parent(&self.look.dir).to_owned();
    }

    pub fn go_to(&mut self, dir: String) {
        self.look.dir = dir;
    }

    pub fn flat(&mut self) -> &mut bool {
        &mut self.look.flat
    }

}

pub enum EditDialog {
    Rename { from: String, to: String },
    Delete(Vec<String>),
    Add { inputs: Vec<PathBuf>, folder: String, mode: AddMode },
    /// Open a file that can run code.
    Run(String),
}

#[derive(Clone, Copy, PartialEq)]
pub enum EntryAction {
    Open(OpenWith),
    /// Show an archive in the archive, whatever its name says.
    OpenInside,
    Info,
    ExtractSelected,
    Rename,
    Delete,
    AddFiles,
    AddFolder,
    Update,
}

impl RustyRarApp {
    /// Buttons for the selected entries, in the menu bar and in the right-click menu.
    pub fn entry_menu(ui: &mut egui::Ui, view: &EntryView, idle: bool) -> Option<EntryAction> {
        theme::menu(ui);
        let count = view.selected_count();
        let file = view.single().is_some_and(|r| !r.is_dir);
        let edit = idle && view.editable;
        let mut action = None;
        let mut button = |ui: &mut egui::Ui, (glyph, label, keys): (&str, &str, &str), enabled: bool, changes: bool, what: EntryAction| {
            let response = theme::menu_item(ui, glyph, label, keys, enabled);
            let response = if idle && changes && !view.editable {
                response.on_hover_text("This archive cannot be changed.")
            } else {
                response
            };
            if response.clicked() {
                action = Some(what);
                ui.close_menu();
            }
        };
        button(ui, (icon::ARROW_SQUARE_OUT, "Open", "Enter"), idle && count == 1, false, EntryAction::Open(OpenWith::Default));
        button(ui, (icon::FILE_ZIP, "Open as Archive", "Ctrl+Enter"), idle && file, false, EntryAction::OpenInside);
        button(ui, (icon::APP_WINDOW, "Open With...", ""), idle && file, false, EntryAction::Open(OpenWith::Choose));
        button(ui, (icon::PENCIL_SIMPLE, "Edit in Text Editor", "F4"), idle && file, false, EntryAction::Open(OpenWith::Editor));
        theme::menu_separator(ui);
        button(ui, (icon::EXPORT, "Extract Selected To...", ""), idle && count > 0, false, EntryAction::ExtractSelected);
        theme::menu_separator(ui);
        button(ui, (icon::CURSOR_TEXT, "Rename...", "F2"), edit && count == 1, true, EntryAction::Rename);
        button(ui, (icon::TRASH, "Delete...", "Del"), edit && count > 0, true, EntryAction::Delete);
        button(ui, (icon::FILE_PLUS, "Add Files...", ""), edit, true, EntryAction::AddFiles);
        button(ui, (icon::FOLDER_PLUS, "Add Folder...", ""), edit, true, EntryAction::AddFolder);
        button(ui, (icon::ARROWS_CLOCKWISE, "Update from Folder...", ""), edit, true, EntryAction::Update);
        theme::menu_separator(ui);
        button(ui, (icon::INFO, "Info", "Alt+Enter"), true, false, EntryAction::Info);
        action
    }

    pub fn entry_action(&mut self, action: EntryAction) {
        let Some(listing) = self.listing.clone() else {
            return;
        };
        let selected = self.view.selected_paths();
        match action {
            EntryAction::Open(with) => {
                let Some(row) = self.view.single().cloned() else {
                    return;
                };
                if !row.is_dir {
                    if with == OpenWith::Default && detect_by_extension(Path::new(&row.name)).is_ok() {
                        return self.entry_action(EntryAction::OpenInside);
                    }
                    #[cfg(windows)]
                    if with == OpenWith::Default && shell::is_dangerous(&row.name) {
                        self.edit_dialog = Some(EditDialog::Run(row.path));
                        return;
                    }
                    self.start(Job::OpenEntry {
                        archive: listing.archive_path.clone(),
                        entry: row.path,
                        with: Some(with),
                    });
                } else if with == OpenWith::Default {
                    self.view.look.dir = row.path;
                    self.filter.clear();
                }
            }
            EntryAction::OpenInside => {
                if let Some(row) = self.view.single().filter(|r| !r.is_dir) {
                    self.start(Job::OpenEntry {
                        archive: listing.archive_path.clone(),
                        entry: row.path.clone(),
                        with: None,
                    });
                }
            }
            EntryAction::Info => self.show_info = !self.show_info,
            EntryAction::ExtractSelected if !selected.is_empty() => {
                if let Some(dir) = dialogs::pick_folder_dialog("Select Extract Folder") {
                    self.start(Job::Extract {
                        archive: listing.archive_path.clone(),
                        target: ExtractTarget::Custom(dir),
                        selected,
                        existing: OnExisting::Fail,
                        unlimited: false,
                        smart: false,
                    });
                }
            }
            EntryAction::Rename if self.view.editable => {
                if let [from] = &selected[..] {
                    self.edit_dialog = Some(EditDialog::Rename {
                        from: from.clone(),
                        to: from.clone(),
                    });
                }
            }
            EntryAction::Delete if self.view.editable && !selected.is_empty() => {
                self.edit_dialog = Some(EditDialog::Delete(selected));
            }
            EntryAction::AddFiles => self.offer_to_add(dialogs::pick_files_dialog()),
            EntryAction::AddFolder => {
                self.offer_to_add(dialogs::pick_folder_dialog("Select Folder to Add").into_iter().collect());
            }
            EntryAction::Update => {
                if let Some(input) = dialogs::pick_folder_dialog("Select Folder to Update From") {
                    let name = input.file_name().unwrap_or_default().to_string_lossy();
                    // The folder itself may be on the screen, or the one that it lies in.
                    let dir = self.view.dir();
                    let folder = if dir.rsplit('/').next() == Some(&*name) { parent(dir) } else { dir };
                    let folder = folder.to_owned();
                    self.edit_dialog = Some(EditDialog::Add { inputs: vec![input], folder, mode: AddMode::Update });
                }
            }
            _ => {}
        }
    }

    pub fn offer_to_add(&mut self, inputs: Vec<PathBuf>) {
        if inputs.is_empty() {
            return;
        }
        // Into the selected folder, next to the selected file, or into the folder that is shown.
        let folder = match self.view.single() {
            Some(one) if one.is_dir => one.path.clone(),
            Some(one) => parent(&one.path).to_owned(),
            None => self.view.dir().to_owned(),
        };
        self.edit_dialog = Some(EditDialog::Add { inputs, folder, mode: AddMode::Fail });
    }

    fn entry_keys(&mut self, ctx: &egui::Context) {
        if theme::menu_open(ctx) || ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        let key = |modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        if key(egui::Modifiers::NONE, egui::Key::Delete) {
            self.entry_action(EntryAction::Delete);
        }
        if key(egui::Modifiers::NONE, egui::Key::F2) {
            self.entry_action(EntryAction::Rename);
        }
        if key(egui::Modifiers::ALT, egui::Key::Enter) {
            self.entry_action(EntryAction::Info);
        } else if key(egui::Modifiers::COMMAND, egui::Key::Enter) {
            self.entry_action(EntryAction::OpenInside);
        } else if key(egui::Modifiers::NONE, egui::Key::Enter) {
            self.entry_action(EntryAction::Open(OpenWith::Default));
        }
        if key(egui::Modifiers::NONE, egui::Key::F4) {
            self.entry_action(EntryAction::Open(OpenWith::Editor));
        }
        if key(egui::Modifiers::NONE, egui::Key::Backspace) || key(egui::Modifiers::ALT, egui::Key::ArrowUp) {
            return self.go_up(false);
        }
        let EntryView { selection, rows, .. } = &mut self.view;
        selection.keys(ctx, rows.len(), |row| &rows[row].name);
    }

    pub fn draw_entries(&mut self, ui: &mut egui::Ui, listing: &Arc<ArchiveListing>, busy: bool) {
        self.view.refresh(listing, &self.filter);
        if !busy && !self.window_open() {
            self.entry_keys(ui.ctx());
            // A key can lead back to the outer archive, whose rows do not belong to this listing.
            if !self.listing.as_ref().is_some_and(|l| Arc::ptr_eq(l, listing)) {
                ui.ctx().request_repaint();
                return;
            }
        }
        let table = Table {
            id: "archive",
            columns: &COLUMNS,
            narrow: &[0, 1, 2, 5],
            sort: self.view.look.sort,
            rows: self.view.rows.len(),
            scroll_to: self.view.selection.scroll_to.take(),
        };
        let dark = ui.visuals().dark_mode;
        let view = &self.view;
        let line = |row: usize| {
            let row = &view.rows[row];
            let entry = row.entry.map(|i| &listing.entries[i]);
            Line {
                icon: theme::file_icon(&row.name, row.is_dir, dark),
                locked: entry.is_some_and(|e| e.encrypted),
                texts: columns(row, entry).into(),
            }
        };
        let out = table.show(ui, &view.selection, line, |ui| Self::entry_menu(ui, view, !busy));
        self.view.selection.apply(ui, &out);
        if out.clicked.is_some() {
            self.toast = None;
            self.last_error = None;
        }
        if let Some(column) = out.sort {
            self.view.look.sort = sort_by(self.view.look.sort, column);
        }
        let mut action = out.action;
        if let Some(row) = out.opened.filter(|_| !busy) {
            self.view.selection.only(row);
            action = Some(EntryAction::Open(OpenWith::Default));
        }
        if let Some(action) = action {
            self.entry_action(action);
        }
        #[cfg(windows)]
        if out.dragged && !busy {
            self.drag_selected(listing);
        }
    }

    #[cfg(windows)]
    fn drag_selected(&mut self, listing: &ArchiveListing) {
        let path = &listing.archive_path;
        let password = self
            .archive_password
            .clone()
            .filter(|_| self.password_path.as_ref() == Some(path));
        let inside = |e: &ArchiveEntry, dir: &str| {
            e.path.strip_prefix(dir).is_some_and(|r| r.is_empty() || r.starts_with('/'))
        };
        let selected = self.view.selected_paths();
        let encrypted = listing
            .entries
            .iter()
            .any(|e| e.encrypted && selected.iter().any(|s| inside(e, s)));
        let result = if encrypted && password.is_none() {
            Err(RustyRarError::PasswordRequired)
        } else {
            self.toast = None;
            self.last_error = None;
            shell::drag_out(path, password, self.names, &selected)
        };
        match result {
            Ok(None) => {}
            Ok(Some(folder)) => {
                self.dragged.push(folder);
                self.toast = Some("Extracted the dragged entries".to_owned());
            }
            Err(e @ (RustyRarError::PasswordRequired | RustyRarError::InvalidPassword)) => {
                // Opening again with the password lets the next drag work.
                self.last_job = Some(Job::Open(path.clone()));
                self.job_failed(e);
            }
            Err(e) => self.last_error = Some(e.to_string()),
        }
    }

    pub fn draw_edit_dialog(&mut self, ctx: &egui::Context, busy: bool) {
        let (Some(mut dialog), Some(listing)) = (self.edit_dialog.take(), self.listing.clone()) else {
            return;
        };
        let archive = listing.archive_path.clone();
        let name = archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let title = match &dialog {
            EditDialog::Rename { .. } => ("Rename", icon::CURSOR_TEXT),
            EditDialog::Delete(_) => ("Delete", icon::TRASH),
            EditDialog::Add { mode: AddMode::Fail | AddMode::Replace, .. } => ("Add to Archive", icon::FILE_PLUS),
            EditDialog::Add { .. } => ("Update Archive", icon::ARROWS_CLOCKWISE),
            EditDialog::Run(_) => ("Open Program", icon::WARNING),
        };
        let (mut go, mut cancel, mut new_archive) = (false, false, false);
        let closed = theme::dialog(ctx, title.0, title.1, 500.0, true, |ui| {
            let (label, ready) = match &mut dialog {
                EditDialog::Rename { from, to } => {
                    ui.label("New name, with the folder it is in:");
                    let edit = ui.add(theme::input(to).desired_width(f32::INFINITY));
                    go = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui.memory(|m| m.focused().is_none()) {
                        edit.request_focus();
                    }
                    ("Rename", !to.trim().is_empty() && to != from)
                }
                EditDialog::Delete(paths) => {
                    ui.label(format!("Delete this from {name}? It cannot be undone."));
                    list(ui, paths.iter().map(String::as_str));
                    ("Delete", true)
                }
                EditDialog::Run(path) => {
                    ui.add(egui::Label::new(semi(path.as_str())).wrap());
                    ui.label("This file can run a program and change your computer. Open it only if you trust the archive.");
                    ("Open", true)
                }
                EditDialog::Add { inputs, folder, mode } => {
                    ui.label(format!("Add to {name}:"));
                    list(ui, inputs.iter().map(|p| p.to_string_lossy()));
                    ui.label("Folder in the archive");
                    ui.add(theme::input(folder).hint_text("Top level").desired_width(f32::INFINITY));
                    let choices = [
                        (AddMode::Fail, "Ask", "You are asked if something is in the archive already."),
                        (AddMode::Replace, "Replace all", "Everything is packed again."),
                        (AddMode::Update, "Update", "New files are added, and changed ones replaced. Best for backups."),
                        (AddMode::Freshen, "Only existing", "Changed files are replaced, and no new ones added."),
                        (AddMode::Sync, "Exact copy", ""),
                    ];
                    ui.label("Files that are in the archive already");
                    theme::segmented(ui, mode, &choices.map(|(mode, label, _)| (mode, label)));
                    if *mode == AddMode::Sync {
                        let color = theme::palette(ui).warn;
                        let text = "Like Update. Files that are no longer in the folder on the disk are removed from the archive too.";
                        theme::note(ui, icon::WARNING, color, text);
                    } else if let Some((.., about)) = choices.iter().find(|(m, ..)| m == mode) {
                        ui.label(theme::muted(ui, *about));
                    }
                    (if matches!(mode, AddMode::Fail | AddMode::Replace) { "Add" } else { "Update" }, true)
                }
            };
            theme::footer(ui, |ui| {
                let risky = matches!(dialog, EditDialog::Delete(_) | EditDialog::Run(_));
                let button = if risky { theme::danger } else { theme::primary };
                go |= button(ui, label, ready && !busy);
                go &= ready && !busy;
                if matches!(dialog, EditDialog::Add { .. }) {
                    new_archive = theme::secondary(ui, "New Archive Instead...");
                }
                cancel = theme::secondary(ui, "Cancel");
            });
        });
        if new_archive {
            if let EditDialog::Add { inputs, .. } = dialog {
                self.create.open(inputs);
            }
        } else if go {
            let edit = match dialog {
                EditDialog::Run(entry) => {
                    self.start(Job::OpenEntry {
                        archive,
                        entry,
                        with: Some(OpenWith::Default),
                    });
                    return;
                }
                EditDialog::Rename { from, to } => ArchiveEdit::Rename { from, to },
                EditDialog::Delete(paths) => ArchiveEdit::Delete(paths),
                EditDialog::Add { inputs, folder, mode } => ArchiveEdit::Add {
                    inputs,
                    folder,
                    level: self.create.settings.level,
                    mode,
                },
            };
            self.start(Job::Edit { archive, edit });
        } else if !closed && !cancel {
            self.edit_dialog = Some(dialog);
        }
    }
}

pub fn list(ui: &mut egui::Ui, items: impl ExactSizeIterator<Item = impl AsRef<str>>) {
    const SHOWN: usize = 8;
    let more = items.len().saturating_sub(SHOWN);
    theme::card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        for item in items.take(SHOWN) {
            ui.add(egui::Label::new(item.as_ref()).truncate());
        }
        if more > 0 {
            ui.label(theme::muted(ui, format!("and {more} more")));
        }
    });
}

fn columns(row: &Row, entry: Option<&ArchiveEntry>) -> [String; 7] {
    let bytes = |n: u64| if row.is_dir && n == 0 { String::new() } else { fmt_bytes(n) };
    let packed = match entry {
        Some(e) if !e.is_dir && e.compressed_size.is_none() => String::new(),
        _ => bytes(row.packed),
    };
    let modified = entry.and_then(|e| e.modified.as_deref()).unwrap_or("");
    [
        row.name.clone(),
        bytes(row.size),
        kind(&row.name, row.is_dir),
        packed,
        ratio(row).map(|r| format!("{:.1}%", r.max(0.0))).unwrap_or_default(),
        modified.chars().take(16).collect::<String>().replace('T', " "),
        entry.and_then(|e| e.method.clone()).unwrap_or_default(),
    ]
}

/// Name and value of everything worth knowing about the archive.
fn archive_facts(l: &ArchiveListing, file: String, editable: bool) -> Vec<(&'static str, String)> {
    let methods: BTreeSet<&str> = l.entries.iter().filter_map(|e| e.method.as_deref()).collect();
    let newest = l.entries.iter().filter_map(|e| e.modified.as_deref()).max();
    let parts = volume_paths(&l.archive_path).len();
    let mut facts = vec![
        ("File", file),
        ("Format", l.format_label.clone()),
        ("Contents", format!("{} files, {} folders", l.entry_count, l.folder_count)),
        ("Size", exact(l.archive_size)),
        ("Unpacked", exact(l.total_uncompressed)),
    ];
    if l.total_uncompressed > 0 {
        let share = l.archive_size as f64 * 100.0 / l.total_uncompressed as f64;
        facts.push(("Packed to", format!("{share:.1}% of the original size")));
    }
    if !methods.is_empty() {
        facts.push(("Method", methods.into_iter().collect::<Vec<_>>().join(", ")));
    }
    if let Some(newest) = newest {
        facts.push(("Newest file", newest.replace('T', " ")));
    }
    facts.push(("Encrypted", if l.has_encrypted_entries { "Yes" } else { "No" }.to_owned()));
    if parts > 1 {
        facts.push(("Split", format!("{parts} parts")));
    }
    facts.push(("Can be changed", if editable { "Yes" } else { "No" }.to_owned()));
    facts
}

fn selection_facts(view: &EntryView, entries: &[ArchiveEntry]) -> Vec<(&'static str, String)> {
    let Some(row) = view.single() else {
        let sum = |f: fn(&Row) -> u64| view.selected_rows().map(f).sum::<u64>();
        return vec![
            ("Selected", format!("{} items, {} files", view.selected_count(), sum(|r| r.files as u64))),
            ("Size", exact(sum(|r| r.size))),
            ("Packed", exact(sum(|r| r.packed))),
        ];
    };
    let mut facts = vec![("Path", row.path.clone())];
    if row.is_dir {
        facts.push(("Contents", format!("{} files", row.files)));
    }
    facts.push(("Size", exact(row.size)));
    if row.packed > 0 {
        facts.push(("Packed", exact(row.packed)));
    }
    if let Some(e) = row.entry.map(|i| &entries[i]) {
        let mut add = |name, value: Option<String>| facts.extend(value.map(|v| (name, v)));
        add("Modified", e.modified.as_ref().map(|m| m.replace('T', " ")));
        add("Method", e.method.clone());
        add("CRC-32", e.crc32.map(|c| format!("{c:08X}")));
        add("Encrypted", e.encrypted.then(|| "Yes".to_owned()));
    }
    facts
}

pub fn exact(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let digits = bytes.to_string();
    let mut grouped = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            grouped.push(' ');
        }
        grouped.push(digit);
    }
    format!("{} ({grouped} bytes)", fmt_bytes(bytes))
}

impl RustyRarApp {
    /// The pane on the right.
    pub fn draw_info(&mut self, ctx: &egui::Context) {
        if !self.show_info {
            return;
        }
        let facts = |ui: &mut egui::Ui, title: &str, facts: Vec<(&'static str, String)>| {
            theme::section(ui, title);
            theme::card(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 9.0;
                for (name, value) in facts {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(theme::muted(ui, name));
                        ui.add(egui::Label::new(value).wrap());
                    });
                }
            });
        };
        let p = theme::of(ctx.style().visuals.dark_mode);
        egui::SidePanel::right("info")
            .frame(Frame::none().fill(p.chrome).inner_margin(Margin::same(14.0)))
            .default_width(290.0)
            .width_range(230.0..=460.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(semi("Info").size(17.0));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if theme::icon_button(ui, icon::X, "Close").clicked() {
                            self.show_info = false;
                        }
                    });
                });
                ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match &self.listing {
                    Some(listing) => {
                        if self.view.selected_count() > 0 {
                            facts(ui, "Selection", selection_facts(&self.view, &listing.entries));
                        }
                        let file = match self.outermost().filter(|_| !self.outer.is_empty()) {
                            Some(outermost) => {
                                let name = listing.archive_path.file_name().unwrap_or_default();
                                format!("{} in {}", name.to_string_lossy(), outermost.display())
                            }
                            None => listing.archive_path.display().to_string(),
                        };
                        facts(ui, "Archive", archive_facts(listing, file, self.view.editable));
                    }
                    None => {
                        let title = if self.disk.selection.single().is_some() { "Selection" } else { "Folder" };
                        facts(ui, title, self.disk_facts());
                    }
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_extras::{Column, TableBuilder};

    fn entry(path: &str, size: u64) -> ArchiveEntry {
        let (parent, name) = path.trim_end_matches('/').rsplit_once('/').unwrap_or(("", path));
        ArchiveEntry {
            path: path.trim_end_matches('/').to_owned(),
            name: name.to_owned(),
            parent: parent.to_owned(),
            is_dir: path.ends_with('/'),
            size,
            compressed_size: Some(size / 2),
            ratio: None,
            modified: None,
            encrypted: false,
            method: None,
            crc32: None,
        }
    }

    #[test]
    fn folders_are_walked_through() {
        let entries = [
            entry("z.txt", 1),
            entry("d/", 0),
            entry("d/a.txt", 10),
            entry("only/in/paths.txt", 30),
            entry("da.txt", 5),
            entry("d/sub/b.txt", 20),
        ];
        let names = |look: &Look| {
            let rows = build_rows(&entries, look);
            rows.iter().map(|r| format!("{}={}", r.name, r.size)).collect::<Vec<_>>()
        };
        let mut look = Look::default();
        assert_eq!(names(&look), ["d=30", "only=30", "da.txt=5", "z.txt=1"]);
        look.sort = (1, false);
        assert_eq!(names(&look), ["d=30", "only=30", "z.txt=1", "da.txt=5"]);
        look.dir = "only".to_owned();
        assert_eq!(names(&look), ["in=30"]);
        assert_eq!(build_rows(&entries, &look)[0].path, "only/in");
        look.dir = "d".to_owned();
        assert_eq!(names(&look), ["sub=20", "a.txt=10"]);
        look.flat = true;
        assert_eq!(names(&look), ["a.txt=10", "sub/b.txt=20"]);
        look = Look { filter: "b".to_owned(), ..Default::default() };
        assert_eq!(names(&look), ["d/sub/b.txt=20"]);
    }

    #[test]
    fn sizes_are_exact() {
        assert_eq!(exact(1023), "1023 bytes");
        assert_eq!(exact(1_234_567), "1.2 MB (1 234 567 bytes)");
    }

    /// Clicks go through a table like the real one, frame by frame.
    #[test]
    fn a_double_click_is_seen_on_a_row() {
        let ctx = egui::Context::default();
        let pos = egui::pos2(60.0, 60.0);
        let frame = |time: f64, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                time: Some(time),
                events,
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(800.0, 600.0))),
                ..Default::default()
            };
            let mut seen = None;
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ScrollArea::horizontal().auto_shrink([false; 2]).show(ui, |ui| {
                        TableBuilder::new(ui)
                            .sense(egui::Sense::click_and_drag())
                            .drag_to_scroll(false)
                            .column(Column::initial(430.0))
                            .body(|body| {
                                body.rows(21.0, 10, |mut row| {
                                    row.col(|ui| {
                                        ui.add(egui::Label::new("name").truncate());
                                    });
                                    let r = row.response();
                                    if r.clicked() || r.double_clicked() {
                                        seen = Some((r.clicked(), r.double_clicked()));
                                    }
                                });
                            });
                    });
                });
            });
            seen
        };
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let click = || vec![egui::Event::PointerMoved(pos), button(true), button(false)];
        frame(0.0, vec![]);
        frame(0.1, vec![]);
        assert_eq!(frame(1.0, click()), Some((true, false)));
        assert_eq!(frame(1.1, vec![]), None);
        assert_eq!(frame(1.2, click()), Some((true, true)));
    }
}
