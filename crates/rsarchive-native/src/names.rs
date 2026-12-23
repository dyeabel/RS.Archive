//! The question about the character set of names in an old ZIP archive.

use super::*;
use theme::icon;

impl ArchiverApp {
    pub fn draw_names(&mut self, ctx: &egui::Context, busy: bool) {
        let Some(listing) = self.listing.clone() else {
            self.ask_names = false;
            return;
        };
        let before = self.names;
        let mut done = false;
        let closed = theme::dialog(ctx, "Character Set of Names", icon::TRANSLATE, 500.0, true, |ui| {
            ui.label("Old ZIP archives do not say which characters their names are written in. If the names below look wrong, choose another set.");
            ui.add_enabled_ui(!busy, |ui| {
                egui::ComboBox::from_id_salt("names")
                    .width(ui.available_width() - 16.0)
                    .selected_text(self.names.label())
                    .show_ui(ui, |ui| {
                        for choice in NameEncoding::ALL {
                            ui.selectable_value(&mut self.names, choice, choice.label());
                        }
                    });
            });
            let special: Vec<&str> =
                listing.entries.iter().map(|e| e.path.as_str()).filter(|path| !path.is_ascii()).take(50).collect();
            if special.is_empty() {
                ui.label(theme::muted(ui, "All names in this archive are plain English letters."));
            } else {
                entries::list(ui, special.into_iter());
            }
            theme::footer(ui, |ui| done = theme::primary(ui, "Done", true));
        });
        if self.names != before {
            // The archive is read again, and the list shows the new names.
            self.start(Job::Open(listing.archive_path.clone()));
        }
        if closed || done {
            self.ask_names = false;
        }
    }
}
