//! The list of archive entries: selecting, dragging out, and changing them.

use super::*;
use egui_extras::{Column, TableBuilder};
use rustyrar_core::{ArchiveEdit, supports_edit, volume_paths};
use std::collections::BTreeSet;

const COLUMNS: [&str; 7] = ["Name", "Size", "Type", "Packed", "Ratio", "Modified", "Method"];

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
    /// Selected rows.
    selected: BTreeSet<usize>,
    anchor: usize,
    pub editable: bool,
}

fn kind(row: &Row) -> String {
    match row.name.rsplit_once('.') {
        _ if row.is_dir => "File folder".to_owned(),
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
        (2, _) => kind(r).to_lowercase(),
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
        self.selected.clear();
        self.anchor = 0;
    }

    fn click(&mut self, row: usize, modifiers: egui::Modifiers) {
        if modifiers.shift {
            let range = self.anchor.min(row)..=self.anchor.max(row);
            if !modifiers.command {
                self.selected.clear();
            }
            self.selected.extend(range);
            return;
        }
        if !modifiers.command {
            self.selected.clear();
        }
        if !self.selected.remove(&row) {
            self.selected.insert(row);
        }
        self.anchor = row;
    }

    /// Before a menu or a drag: keep a selection that the row belongs to.
    fn include(&mut self, row: usize) {
        if !self.selected.contains(&row) {
            self.click(row, egui::Modifiers::NONE);
        }
    }

    pub fn selected_rows(&self) -> impl Iterator<Item = &Row> {
        self.selected.iter().map(|&row| &self.rows[row])
    }

    pub fn selected_paths(&self) -> Vec<String> {
        self.selected_rows().map(|r| r.path.clone()).collect()
    }

    pub fn selected_count(&self) -> usize {
        self.selected.len()
    }

    fn single(&self) -> Option<&Row> {
        self.selected_rows().next().filter(|_| self.selected.len() == 1)
    }

    /// The folder that is shown.
    pub fn dir(&self) -> &str {
        &self.look.dir
    }

    pub fn go_up(&mut self) {
        self.look.dir = parent(&self.look.dir).to_owned();
    }

    pub fn flat(&mut self) -> &mut bool {
        &mut self.look.flat
    }

    fn sort_by(&mut self, column: usize) {
        let (current, reversed) = self.look.sort;
        self.look.sort = (column, column == current && !reversed);
    }
}

pub enum EditDialog {
    Rename { from: String, to: String },
    Delete(Vec<String>),
    Add { inputs: Vec<PathBuf>, folder: String },
    /// Open a file that can run code.
    Run(String),
}

#[derive(Clone, Copy, PartialEq)]
pub enum EntryAction {
    Open(OpenWith),
    Info,
    ExtractSelected,
    Rename,
    Delete,
    AddFiles,
    AddFolder,
}

impl RustyRarApp {
    /// Buttons for the selected entries, in the menu bar and in the right-click menu.
    pub fn entry_menu(ui: &mut egui::Ui, view: &EntryView, idle: bool) -> Option<EntryAction> {
        let count = view.selected_count();
        let file = view.single().is_some_and(|r| !r.is_dir);
        let edit = idle && view.editable;
        let mut action = None;
        let mut button = |ui: &mut egui::Ui, label: &str, enabled: bool, changes: bool, what: EntryAction| {
            let response = ui.add_enabled(enabled, egui::Button::new(label));
            let response = if idle && changes && !view.editable {
                response.on_disabled_hover_text("This archive cannot be changed.")
            } else {
                response
            };
            if response.clicked() {
                action = Some(what);
                ui.close_menu();
            }
        };
        button(ui, "Open  (Enter)", idle && count == 1, false, EntryAction::Open(OpenWith::Default));
        button(ui, "Open With...", idle && file, false, EntryAction::Open(OpenWith::Choose));
        button(ui, "Edit in Text Editor  (F4)", idle && file, false, EntryAction::Open(OpenWith::Editor));
        ui.separator();
        button(ui, "Extract Selected To...", idle && count > 0, false, EntryAction::ExtractSelected);
        ui.separator();
        button(ui, "Rename...  (F2)", edit && count == 1, true, EntryAction::Rename);
        button(ui, "Delete...  (Del)", edit && count > 0, true, EntryAction::Delete);
        button(ui, "Add Files to This Archive...", edit, true, EntryAction::AddFiles);
        button(ui, "Add Folder to This Archive...", edit, true, EntryAction::AddFolder);
        ui.separator();
        button(ui, "Info  (Alt+Enter)", true, false, EntryAction::Info);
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
                    #[cfg(windows)]
                    if with == OpenWith::Default && shell::is_dangerous(&row.name) {
                        self.edit_dialog = Some(EditDialog::Run(row.path));
                        return;
                    }
                    self.start(Job::OpenEntry {
                        archive: listing.archive_path.clone(),
                        entry: row.path,
                        with,
                    });
                } else if with == OpenWith::Default {
                    self.view.look.dir = row.path;
                    self.filter.clear();
                }
            }
            EntryAction::Info => self.show_info = true,
            EntryAction::ExtractSelected if !selected.is_empty() => {
                if let Some(dir) = dialogs::pick_folder_dialog("Select Extract Folder") {
                    self.start(Job::Extract {
                        archive: listing.archive_path.clone(),
                        target: ExtractTarget::Custom(dir),
                        selected,
                        overwrite: false,
                        unlimited: false,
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
        self.edit_dialog = Some(EditDialog::Add { inputs, folder });
    }

    fn entry_keys(&mut self, ctx: &egui::Context) {
        if self.edit_dialog.is_some() || ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        let key = |modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        if key(egui::Modifiers::COMMAND, egui::Key::A) {
            self.view.selected = (0..self.view.rows.len()).collect();
        }
        if key(egui::Modifiers::NONE, egui::Key::Escape) {
            self.view.selected.clear();
        }
        if key(egui::Modifiers::NONE, egui::Key::Delete) {
            self.entry_action(EntryAction::Delete);
        }
        if key(egui::Modifiers::NONE, egui::Key::F2) {
            self.entry_action(EntryAction::Rename);
        }
        if key(egui::Modifiers::ALT, egui::Key::Enter) {
            self.entry_action(EntryAction::Info);
        } else if key(egui::Modifiers::NONE, egui::Key::Enter) {
            self.entry_action(EntryAction::Open(OpenWith::Default));
        }
        if key(egui::Modifiers::NONE, egui::Key::F4) {
            self.entry_action(EntryAction::Open(OpenWith::Editor));
        }
        if key(egui::Modifiers::NONE, egui::Key::Backspace) {
            self.view.go_up();
        }
    }

    pub fn draw_entries(&mut self, ui: &mut egui::Ui, listing: &Arc<ArchiveListing>, busy: bool) {
        self.view.refresh(listing, &self.filter);
        if !busy && !self.window_open() {
            self.entry_keys(ui.ctx());
        }
        let modifiers = ui.input(|i| i.modifiers);
        let sense = if cfg!(windows) {
            egui::Sense::click_and_drag()
        } else {
            egui::Sense::click()
        };
        let view = &self.view;
        let (mut clicked, mut menu_on, mut dragged, mut action) = (None, None, None, None);
        let (mut opened, mut sort) = (None, None);
        ui.style_mut().interaction.selectable_labels = false;
        ScrollArea::horizontal().auto_shrink([false; 2]).show(ui, |ui| {
            TableBuilder::new(ui)
                .striped(true)
                .resizable(true)
                .sense(sense)
                .drag_to_scroll(false)
                .auto_shrink([false; 2])
                .cell_layout(Layout::left_to_right(Align::Center))
                .column(Column::initial(430.0).at_least(120.0).clip(true))
                .columns(Column::initial(84.0).at_least(40.0).clip(true), 4)
                .column(Column::initial(125.0).at_least(40.0).clip(true))
                .column(Column::initial(90.0).at_least(40.0).clip(true))
                .header(22.0, |mut header| {
                    for (column, title) in COLUMNS.into_iter().enumerate() {
                        let arrow = match view.look.sort {
                            (c, false) if c == column => " ▲",
                            (c, true) if c == column => " ▼",
                            _ => "",
                        };
                        header.col(|ui| {
                            let title = RichText::new(format!("{title}{arrow}")).strong();
                            if ui.add(egui::Button::new(title).frame(false)).clicked() {
                                sort = Some(column);
                            }
                        });
                    }
                })
                .body(|body| {
                    body.rows(21.0, view.rows.len(), |mut row| {
                        let index = row.index();
                        let selected = view.selected.contains(&index);
                        row.set_selected(selected);
                        for text in columns(&view.rows[index], &listing.entries) {
                            row.col(|ui| {
                                if selected {
                                    // The accent color is hard to read on itself.
                                    let strong = ui.visuals().widgets.active.fg_stroke.color;
                                    ui.visuals_mut().override_text_color = Some(strong);
                                }
                                ui.add(egui::Label::new(text).truncate());
                            });
                        }
                        let response = row.response();
                        if response.clicked() {
                            clicked = Some(index);
                        }
                        if response.double_clicked() {
                            opened = Some(index);
                        }
                        if response.secondary_clicked() {
                            menu_on = Some(index);
                        }
                        if response.drag_started_by(egui::PointerButton::Primary) {
                            dragged = Some(index);
                        }
                        response.context_menu(|ui| {
                            action = action.or(Self::entry_menu(ui, view, !busy));
                        });
                    });
                });
        });
        if let Some(row) = clicked {
            // Also takes the keyboard away from the filter box.
            ui.memory_mut(|m| m.stop_text_input());
            self.view.click(row, modifiers);
            self.toast = None;
            self.last_error = None;
        }
        if let Some(column) = sort {
            self.view.sort_by(column);
        }
        if let Some(row) = opened.filter(|_| !busy) {
            self.view.selected = [row].into();
            action = Some(EntryAction::Open(OpenWith::Default));
        }
        if let Some(row) = menu_on.or(dragged) {
            self.view.include(row);
        }
        if let Some(action) = action {
            self.entry_action(action);
        }
        #[cfg(windows)]
        if dragged.is_some() && !busy {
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
            shell::drag_out(path, password, &selected)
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
            EditDialog::Rename { .. } => "Rename",
            EditDialog::Delete(_) => "Delete",
            EditDialog::Add { .. } => "Add to Archive",
            EditDialog::Run(_) => "Open Program",
        };
        let mut open = true;
        let (mut go, mut cancel, mut new_archive) = (false, false, false);
        egui::Window::new(title)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_max_width(480.0);
                let (label, ready) = match &mut dialog {
                    EditDialog::Rename { from, to } => {
                        ui.label("New name, with the folder it is in:");
                        let edit = ui.add(egui::TextEdit::singleline(to).desired_width(440.0));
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
                        ui.label(RichText::new(path.as_str()).strong());
                        ui.label("This file can run a program and change your computer. Open it only if you trust the archive.");
                        ("Open", true)
                    }
                    EditDialog::Add { inputs, folder } => {
                        ui.label(format!("Add to {name}:"));
                        list(ui, inputs.iter().map(|p| p.to_string_lossy()));
                        ui.horizontal(|ui| {
                            ui.label("Folder in the archive:");
                            ui.add(
                                egui::TextEdit::singleline(folder)
                                    .hint_text("top level")
                                    .desired_width(280.0),
                            );
                        });
                        ("Add", true)
                    }
                };
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    go |= ui.add_enabled(ready && !busy, egui::Button::new(label)).clicked();
                    go &= ready && !busy;
                    if matches!(dialog, EditDialog::Add { .. }) {
                        new_archive = ui.button("New Archive Instead...").clicked();
                    }
                    cancel = ui.button("Cancel").clicked();
                });
            });
        cancel |= ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if new_archive {
            if let EditDialog::Add { inputs, .. } = dialog {
                self.create_inputs = inputs;
                self.show_create = true;
            }
        } else if go {
            let edit = match dialog {
                EditDialog::Run(entry) => {
                    self.start(Job::OpenEntry {
                        archive,
                        entry,
                        with: OpenWith::Default,
                    });
                    return;
                }
                EditDialog::Rename { from, to } => ArchiveEdit::Rename { from, to },
                EditDialog::Delete(paths) => ArchiveEdit::Delete(paths),
                EditDialog::Add { inputs, folder } => ArchiveEdit::Add {
                    inputs,
                    folder,
                    level: self.create_level,
                    overwrite: false,
                },
            };
            self.start(Job::Edit { archive, edit });
        } else if open && !cancel {
            self.edit_dialog = Some(dialog);
        }
    }
}

fn list(ui: &mut egui::Ui, items: impl ExactSizeIterator<Item = impl AsRef<str>>) {
    const SHOWN: usize = 8;
    let more = items.len().saturating_sub(SHOWN);
    for item in items.take(SHOWN) {
        ui.add(egui::Label::new(RichText::new(item.as_ref()).small().strong()).truncate());
    }
    if more > 0 {
        ui.label(RichText::new(format!("and {more} more")).small());
    }
}

fn columns(row: &Row, entries: &[ArchiveEntry]) -> [String; 7] {
    let entry = row.entry.map(|i| &entries[i]);
    let icon = if row.is_dir { "📁" } else { "📄" };
    let lock = if entry.is_some_and(|e| e.encrypted) { " 🔒" } else { "" };
    let bytes = |n: u64| if row.is_dir && n == 0 { String::new() } else { fmt_bytes(n) };
    let packed = match entry {
        Some(e) if !e.is_dir && e.compressed_size.is_none() => String::new(),
        _ => bytes(row.packed),
    };
    let modified = entry.and_then(|e| e.modified.as_deref()).unwrap_or("");
    [
        format!("{icon} {}{lock}", row.name),
        bytes(row.size),
        kind(row),
        packed,
        ratio(row).map(|r| format!("{:.1}%", r.max(0.0))).unwrap_or_default(),
        modified.chars().take(16).collect::<String>().replace('T', " "),
        entry.and_then(|e| e.method.clone()).unwrap_or_default(),
    ]
}

/// Name and value of everything worth knowing about the archive.
fn archive_facts(l: &ArchiveListing, editable: bool) -> Vec<(&'static str, String)> {
    let methods: BTreeSet<&str> = l.entries.iter().filter_map(|e| e.method.as_deref()).collect();
    let newest = l.entries.iter().filter_map(|e| e.modified.as_deref()).max();
    let parts = volume_paths(&l.archive_path).len();
    let mut facts = vec![
        ("File", l.archive_path.display().to_string()),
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

fn exact(bytes: u64) -> String {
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
    pub fn draw_info(&mut self, ctx: &egui::Context) {
        if !self.show_info {
            return;
        }
        let mut open = true;
        let table = |ui: &mut egui::Ui, id: &str, facts: Vec<(&'static str, String)>| {
            egui::Grid::new(id).num_columns(2).spacing([16.0, 5.0]).show(ui, |ui| {
                for (name, value) in facts {
                    ui.label(RichText::new(name).weak());
                    ui.add(egui::Label::new(value).wrap());
                    ui.end_row();
                }
            });
        };
        egui::Window::new("Info")
            .open(&mut open)
            .collapsible(false)
            .default_width(460.0)
            .show(ctx, |ui| match &self.listing {
                Some(listing) => {
                    ui.strong("Archive");
                    table(ui, "archive_info", archive_facts(listing, self.view.editable));
                    if self.view.selected_count() > 0 {
                        ui.separator();
                        ui.strong("Selection");
                        table(ui, "selection_info", selection_facts(&self.view, &listing.entries));
                    }
                }
                None => {
                    ui.strong(format!("RustyRAR {APP_VERSION}"));
                    ui.label("Opens ZIP, RAR, 7Z, TAR, TAR.GZ, TAR.ZST, GZ, and ZST. Creates and changes ZIP, 7Z, and TAR archives.");
                    ui.label(RichText::new("Open an archive to see its details here.").weak());
                    ui.horizontal(|ui| {
                        ui.hyperlink_to("Project page", GITHUB_URL);
                        ui.label("— based on");
                        ui.hyperlink_to("RustyRAR by Sujalx7", ORIGINAL_URL);
                    });
                }
            });
        self.show_info = open;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_select_like_in_explorer() {
        let mut view = EntryView {
            rows: vec![Row::default(); 10],
            ..Default::default()
        };
        let selected = |v: &EntryView| v.selected.iter().copied().collect::<Vec<_>>();
        let (none, ctrl, shift) = (
            egui::Modifiers::NONE,
            egui::Modifiers::COMMAND,
            egui::Modifiers::SHIFT,
        );
        view.click(2, none);
        view.click(5, shift);
        assert_eq!(selected(&view), [2, 3, 4, 5]);
        view.click(1, shift);
        assert_eq!(selected(&view), [1, 2]);
        view.click(7, ctrl);
        view.click(1, ctrl);
        assert_eq!(selected(&view), [2, 7]);
        view.include(7);
        assert_eq!(selected(&view), [2, 7]);
        view.include(9);
        assert_eq!(selected(&view), [9]);
        view.click(9, none);
        assert_eq!(selected(&view), [9]);
    }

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

    /// Clicks go through the real table, frame by frame.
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
