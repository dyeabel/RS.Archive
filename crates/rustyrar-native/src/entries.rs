//! The list of archive entries: selecting, dragging out, and changing them.

use super::*;
use egui_extras::{Column, TableBuilder};
use rustyrar_core::{ArchiveEdit, supports_edit, volume_paths};
use std::collections::BTreeSet;

/// What the list shows and what is selected in it.
#[derive(Default)]
pub struct EntryView {
    listing: Option<Arc<ArchiveListing>>,
    filter: String,
    /// Indexes of the entries that match the filter.
    rows: Vec<usize>,
    /// Selected rows.
    selected: BTreeSet<usize>,
    anchor: usize,
    pub editable: bool,
}

impl EntryView {
    /// A new archive or filter starts without a selection, so nothing hidden stays selected.
    fn refresh(&mut self, listing: &Arc<ArchiveListing>, filter: &str) {
        let filter = filter.trim().to_lowercase();
        let same = self.listing.as_ref().is_some_and(|l| Arc::ptr_eq(l, listing));
        if same && self.filter == filter {
            return;
        }
        if !same {
            let path = &listing.archive_path;
            self.editable = supports_edit(listing.format) && volume_paths(path) == [path.as_path()];
        }
        self.rows = (0..listing.entries.len())
            .filter(|&i| {
                filter.is_empty() || listing.entries[i].path.to_lowercase().contains(&filter)
            })
            .collect();
        self.listing = Some(listing.clone());
        self.filter = filter;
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

    fn entries(&self) -> impl Iterator<Item = &ArchiveEntry> {
        let entries = self.listing.iter().flat_map(|l| &l.entries);
        let all: Vec<&ArchiveEntry> = entries.collect();
        self.selected.iter().map(move |&row| all[self.rows[row]])
    }

    pub fn selected_paths(&self) -> Vec<String> {
        self.entries().map(|e| e.path.clone()).collect()
    }

    pub fn selected_count(&self) -> usize {
        self.selected.len()
    }
}

pub enum EditDialog {
    Rename { from: String, to: String },
    Delete(Vec<String>),
    Add { inputs: Vec<PathBuf>, folder: String },
}

#[derive(Clone, Copy)]
pub enum EntryAction {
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
        let edit = idle && view.editable;
        let mut action = None;
        let mut button = |label: &str, enabled: bool, what: EntryAction| {
            let response = ui.add_enabled(enabled, egui::Button::new(label));
            let response = if idle && !view.editable && !matches!(what, EntryAction::ExtractSelected) {
                response.on_disabled_hover_text("This archive cannot be changed.")
            } else {
                response
            };
            if response.clicked() {
                action = Some(what);
                ui.close_menu();
            }
        };
        button("Extract Selected To...", idle && count > 0, EntryAction::ExtractSelected);
        button("Rename...  (F2)", edit && count == 1, EntryAction::Rename);
        button("Delete...  (Del)", edit && count > 0, EntryAction::Delete);
        button("Add Files to This Archive...", edit, EntryAction::AddFiles);
        button("Add Folder to This Archive...", edit, EntryAction::AddFolder);
        action
    }

    pub fn entry_action(&mut self, action: EntryAction) {
        let Some(listing) = self.listing.clone() else {
            return;
        };
        let selected = self.view.selected_paths();
        match action {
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
        // Next to the selected file, or into the selected folder.
        let folder = match &self.view.entries().collect::<Vec<_>>()[..] {
            [one] if one.is_dir => one.path.clone(),
            [one] => one.path.rsplit_once('/').map_or("", |(dir, _)| dir).to_owned(),
            _ => String::new(),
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
                    for title in ["Name", "Size", "Type", "Packed", "Ratio", "Modified", "Method"] {
                        header.col(|ui| {
                            ui.strong(title);
                        });
                    }
                })
                .body(|body| {
                    body.rows(21.0, view.rows.len(), |mut row| {
                        let index = row.index();
                        let selected = view.selected.contains(&index);
                        row.set_selected(selected);
                        for text in columns(&listing.entries[view.rows[index]]) {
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

fn columns(e: &ArchiveEntry) -> [String; 7] {
    let icon = if e.is_dir { "📁" } else { "📄" };
    let lock = if e.encrypted { " 🔒" } else { "" };
    let kind = match e.name.rsplit_once('.') {
        _ if e.is_dir => "File folder".to_owned(),
        Some((_, ext)) => format!("{} File", ext.to_ascii_uppercase()),
        None => "File".to_owned(),
    };
    let modified = e.modified.as_deref().unwrap_or("");
    [
        format!("{icon} {}{lock}", e.path),
        if e.is_dir { String::new() } else { fmt_bytes(e.size) },
        kind,
        e.compressed_size.map(fmt_bytes).unwrap_or_default(),
        e.ratio.map(|r| format!("{r:.1}%")).unwrap_or_default(),
        modified.chars().take(16).collect::<String>().replace('T', " "),
        e.method.clone().unwrap_or_default(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_select_like_in_explorer() {
        let mut view = EntryView {
            rows: (0..10).collect(),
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
}
