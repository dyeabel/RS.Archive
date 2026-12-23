//! The window for a new archive, with its presets.

use super::*;
use serde::{Deserialize, Serialize};
use theme::{icon, palette, semi};

const MB: u32 = 1024 * 1024;

/// How to pack. This much is saved in a preset.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub format: ArchiveFormat,
    pub level: CompressionLevel,
    /// In bytes; without one the level decides.
    pub dictionary: Option<u32>,
    pub solid: bool,
    /// 0 for all processors.
    pub threads: usize,
    /// 0 for a single file.
    pub part_mb: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            format: ArchiveFormat::Zip,
            level: CompressionLevel::Normal,
            dictionary: None,
            solid: false,
            threads: 0,
            part_mb: 0,
        }
    }
}

impl Settings {
    fn can_split(&self) -> bool {
        matches!(self.format, ArchiveFormat::Zip | ArchiveFormat::SevenZ)
    }

    /// The largest dictionary of the format, in MB.
    fn largest_dictionary(&self) -> Option<u32> {
        match self.format {
            ArchiveFormat::SevenZ | ArchiveFormat::Xz | ArchiveFormat::TarXz => Some(512),
            ArchiveFormat::Zst | ArchiveFormat::TarZst => Some(128),
            _ => None,
        }
    }

    fn has_threads(&self) -> bool {
        self.format == ArchiveFormat::Zip || self.largest_dictionary().is_some()
    }

    /// The same without what the format does not have.
    pub fn usable(&self) -> Self {
        let largest = self.largest_dictionary();
        Self {
            dictionary: self.dictionary.and_then(|d| Some(d.min(largest? * MB))),
            solid: self.solid && self.format == ArchiveFormat::SevenZ,
            threads: if self.has_threads() { self.threads } else { 0 },
            part_mb: if self.can_split() { self.part_mb } else { 0 },
            ..self.clone()
        }
    }

    /// The options that are out of sight at first.
    fn summary(&self) -> String {
        let used = self.usable();
        let mut parts = Vec::new();
        if let Some(d) = used.dictionary {
            parts.push(format!("dictionary {}", dictionary_name(d)));
        }
        if used.solid {
            parts.push("solid".to_owned());
        }
        match used.threads {
            0 => {}
            1 => parts.push("1 thread".to_owned()),
            n => parts.push(format!("{n} threads")),
        }
        if parts.is_empty() {
            return "Everything automatic".to_owned();
        }
        let text = parts.join(", ");
        text[..1].to_uppercase() + &text[1..]
    }
}

fn dictionary_name(bytes: u32) -> String {
    format!("{} MB", bytes / MB)
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    name: String,
    #[serde(flatten)]
    settings: Settings,
    /// Turn the check of the finished archive on.
    #[serde(default)]
    verify: bool,
}

fn built_in() -> [Preset; 3] {
    let preset = |name: &str, settings, verify| Preset { name: name.to_owned(), settings, verify };
    [
        preset("Standard", Settings::default(), false),
        preset(
            "Backup",
            Settings {
                format: ArchiveFormat::SevenZ,
                level: CompressionLevel::Maximum,
                dictionary: Some(64 * MB),
                solid: true,
                ..Settings::default()
            },
            true,
        ),
        preset("E-mail", Settings { level: CompressionLevel::Maximum, ..Settings::default() }, false),
    ]
}

pub struct CreateForm {
    pub shown: bool,
    pub inputs: Vec<PathBuf>,
    pub settings: Settings,
    password: String,
    /// The size of parts is typed in.
    other_size: bool,
    verify: bool,
    remove_originals: bool,
    more: bool,
    own: Vec<Preset>,
    /// The name of a preset that is being saved.
    naming: Option<String>,
}

impl CreateForm {
    pub fn load() -> Self {
        let own = ArchiverApp::load_setting("presets").and_then(|v| serde_json::from_value(v).ok());
        Self {
            shown: false,
            inputs: Vec::new(),
            settings: Settings::default(),
            password: String::new(),
            other_size: false,
            verify: ArchiverApp::load_setting("verify_new_archives").and_then(|v| v.as_bool()) != Some(false),
            remove_originals: false,
            more: false,
            own: own.unwrap_or_default(),
            naming: None,
        }
    }

    pub fn open(&mut self, inputs: Vec<PathBuf>) {
        if !inputs.is_empty() {
            self.inputs = inputs;
        }
        self.shown = true;
    }

    /// The archive is there. The way it was packed is kept for the next one.
    pub fn finished(&mut self) {
        self.shown = false;
        self.password.clear();
        self.inputs.clear();
        self.remove_originals = false;
    }

    fn save_presets(&self) {
        if let Ok(value) = serde_json::to_value(&self.own) {
            ArchiverApp::save_setting("presets", value);
        }
    }

    /// Keep the current settings under a name. An own preset of that name is replaced.
    fn save_preset(&mut self, name: &str) {
        self.own.retain(|p| !p.name.eq_ignore_ascii_case(name));
        self.own.push(Preset {
            name: name.to_owned(),
            settings: self.settings.clone(),
            verify: self.verify,
        });
        self.own.sort_by_key(|p| p.name.to_lowercase());
    }

    fn apply(&mut self, preset: Preset) {
        self.other_size = is_other_size(preset.settings.part_mb);
        self.verify |= preset.verify;
        self.settings = preset.settings;
    }

    fn preset_rows(&mut self, ui: &mut egui::Ui) {
        let fits = |p: &Preset| p.settings == self.settings;
        let own = self.own.iter().position(fits);
        let current = match own {
            Some(i) => self.own[i].name.clone(),
            None => built_in().iter().find(|p| fits(p)).map_or("Custom".to_owned(), |p| p.name.clone()),
        };
        let mut chosen = None;
        let (mut save, mut delete) = (false, false);
        theme::row(ui, "Preset", "", |ui| {
            egui::ComboBox::from_id_salt("preset").selected_text(&current).show_ui(ui, |ui| {
                for preset in built_in().into_iter().chain(self.own.iter().cloned()) {
                    if ui.selectable_label(preset.name == current, &preset.name).clicked() {
                        chosen = Some(preset);
                    }
                }
            });
            if own.is_some() {
                delete = theme::icon_button(ui, icon::TRASH, "Delete this preset").clicked();
            } else if current == "Custom" {
                save = theme::icon_button(ui, icon::FLOPPY_DISK, "Save as a preset...").clicked();
            }
        });
        if let Some(preset) = chosen {
            self.naming = None;
            self.apply(preset);
        }
        if let Some(i) = own.filter(|_| delete) {
            self.own.remove(i);
            self.save_presets();
        }
        if save {
            self.naming = Some(String::new());
        }
        let Some(mut name) = self.naming.take() else {
            return;
        };
        let (mut go, mut cancel) = (false, false);
        theme::row(ui, "Name of the preset", "The password is not saved", |ui| {
            cancel = theme::icon_button(ui, icon::X, "Cancel").clicked();
            let taken = built_in().iter().any(|p| p.name.eq_ignore_ascii_case(name.trim()));
            let ready = !name.trim().is_empty() && !taken;
            go = ui.add_enabled(ready, egui::Button::new("Save")).clicked();
            let edit = ui.add(theme::input(&mut name).desired_width(150.0));
            go |= ready && edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if save {
                edit.request_focus();
            }
        });
        if go {
            self.save_preset(name.trim());
            self.save_presets();
        } else if !cancel {
            self.naming = Some(name);
        }
    }

    /// Dictionary, solid blocks, and threads.
    fn more_rows(&mut self, ui: &mut egui::Ui) {
        let set = &mut self.settings;
        if let Some(largest) = set.largest_dictionary() {
            let zstd = matches!(set.format, ArchiveFormat::Zst | ArchiveFormat::TarZst);
            let about = match set.dictionary {
                None => "How far back repeated data is found".to_owned(),
                Some(d) if zstd => format!("Packing and unpacking take about {} of memory", dictionary_name(d)),
                Some(d) => format!(
                    "Unpacking takes {} of memory, packing about {} for each thread",
                    dictionary_name(d),
                    fmt_bytes(u64::from(d) * 12),
                ),
            };
            theme::row(ui, "Dictionary", &about, |ui| {
                let shown = set.dictionary.map(|d| d.min(largest * MB));
                let label = shown.map_or("Automatic".to_owned(), dictionary_name);
                egui::ComboBox::from_id_salt("dictionary").selected_text(label).show_ui(ui, |ui| {
                    ui.selectable_value(&mut set.dictionary, None, "Automatic");
                    for mb in [1, 4, 16, 32, 64, 128, 256, 512].into_iter().filter(|mb| *mb <= largest) {
                        ui.selectable_value(&mut set.dictionary, Some(mb * MB), format!("{mb} MB"));
                    }
                });
            });
        }
        if set.format == ArchiveFormat::SevenZ {
            theme::switch_row(
                ui,
                "Solid archive",
                "Smaller with many similar files, but one file takes longer to get out or change",
                &mut set.solid,
            );
        }
        if set.has_threads() {
            theme::row(ui, "Threads", "Fewer leave the computer free for other work", |ui| {
                let all = thread::available_parallelism().map_or(1, |n| n.get());
                let label = match set.threads {
                    0 => "Automatic".to_owned(),
                    n => n.to_string(),
                };
                egui::ComboBox::from_id_salt("threads").selected_text(label).show_ui(ui, |ui| {
                    ui.selectable_value(&mut set.threads, 0, "Automatic");
                    let mut n = 1;
                    while n <= all {
                        ui.selectable_value(&mut set.threads, n, n.to_string());
                        n = if n < 4 { n + 1 } else { n + n / 2 };
                    }
                });
            });
        }
    }

    fn input_card(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let title = match self.inputs.len() {
                0 => "Files to pack".to_owned(),
                1 => "1 item to pack".to_owned(),
                n => format!("{n} items to pack"),
            };
            ui.label(semi(title));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(format!("{}  Folder", icon::FOLDER_PLUS)).clicked() {
                    self.inputs.extend(dialogs::pick_folder_dialog("Select Folder to Compress"));
                }
                if ui.button(format!("{}  Files", icon::FILE_PLUS)).clicked() {
                    self.inputs.extend(dialogs::pick_files_dialog());
                }
            });
        });
        if self.inputs.is_empty() {
            ui.label(theme::muted(ui, "Add files and folders, or drop them on the window."));
            return;
        }
        let mut remove = None;
        ScrollArea::vertical().id_salt("inputs").max_height(130.0).show_rows(ui, 28.0, self.inputs.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for i in range {
                let path = &self.inputs[i];
                let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
                ui.horizontal(|ui| {
                    let (glyph, color) = theme::file_icon(&name, path.is_dir(), ui.visuals().dark_mode);
                    theme::show_icon(ui, glyph, 17.0, color, true);
                    let width = ui.available_width() - 44.0;
                    ui.allocate_ui_with_layout(egui::vec2(width, 28.0), Layout::left_to_right(Align::Center), |ui| {
                        ui.set_width(width);
                        ui.add(egui::Label::new(&*name).truncate()).on_hover_text(path.display().to_string());
                    });
                    if theme::icon_button(ui, icon::X, "Remove from the list").clicked() {
                        remove = Some(i);
                    }
                });
            }
        });
        if let Some(i) = remove {
            self.inputs.remove(i);
        }
    }

    fn part_row(&mut self, ui: &mut egui::Ui) {
        theme::row(ui, "Split into parts", "For e-mail or an old USB drive", |ui| {
            let known = PART_SIZES.iter().find(|(_, mb)| *mb == self.settings.part_mb && !self.other_size);
            if self.other_size {
                ui.label("MB");
                ui.add(egui::DragValue::new(&mut self.settings.part_mb).range(1..=1_000_000));
            }
            egui::ComboBox::from_id_salt("part_size")
                .selected_text(known.map_or("Other size", |(label, _)| label))
                .show_ui(ui, |ui| {
                    for (label, mb) in PART_SIZES {
                        let on = known.is_some_and(|(_, k)| *k == mb);
                        if ui.selectable_label(on, label).clicked() {
                            self.settings.part_mb = mb;
                            self.other_size = false;
                        }
                    }
                    if ui.selectable_label(self.other_size, "Other size").clicked() {
                        self.settings.part_mb = self.settings.part_mb.max(50);
                        self.other_size = true;
                    }
                });
        });
    }
}

fn is_other_size(mb: u64) -> bool {
    PART_SIZES.iter().all(|(_, known)| *known != mb)
}

impl ArchiverApp {
    pub fn draw_create(&mut self, ctx: &egui::Context, busy: bool) {
        let (mut go, mut cancel) = (false, false);
        let rar_exe = self.rar_exe_path.trim();
        let rar_ready = !rar_exe.is_empty() && Path::new(rar_exe).is_file();
        let form = &mut self.create;
        // One stream holds one file; a TAR in it holds anything.
        let one_file = matches!(&form.inputs[..], [one] if one.is_file());
        if !one_file {
            form.settings.format = match form.settings.format {
                ArchiveFormat::Gz => ArchiveFormat::TarGz,
                ArchiveFormat::Xz => ArchiveFormat::TarXz,
                ArchiveFormat::Bz2 => ArchiveFormat::TarBz2,
                ArchiveFormat::Zst => ArchiveFormat::TarZst,
                other => other,
            };
        }
        let rar = form.settings.format == ArchiveFormat::Rar;
        let mut set_up_rar = false;
        let closed = theme::dialog(ctx, "Create Archive", icon::PACKAGE, 580.0, true, |ui| {
            let p = palette(ui);
            ScrollArea::vertical().max_height(theme::room(ui)).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                theme::card(ui, |ui| form.input_card(ui));

                theme::card(ui, |ui| {
                    form.preset_rows(ui);
                    let format = &mut form.settings.format;
                    theme::row(ui, "Format", "", |ui| {
                        egui::ComboBox::from_id_salt("format").selected_text(format.label()).show_ui(ui, |ui| {
                            for choice in [
                                ArchiveFormat::Zip,
                                ArchiveFormat::SevenZ,
                                ArchiveFormat::Rar,
                                ArchiveFormat::TarGz,
                                ArchiveFormat::TarXz,
                                ArchiveFormat::TarZst,
                                ArchiveFormat::TarBz2,
                                ArchiveFormat::Tar,
                                ArchiveFormat::Gz,
                                ArchiveFormat::Xz,
                                ArchiveFormat::Zst,
                                ArchiveFormat::Bz2,
                            ] {
                                if one_file || !choice.is_single() {
                                    ui.selectable_value(format, choice, choice.label());
                                }
                            }
                        });
                    });
                    if rar && !rar_ready {
                        theme::note(ui, icon::WARNING, p.warn, "Creating RAR needs the Rar.exe of WinRAR.");
                        set_up_rar = ui.button("Set It Up...").clicked();
                    }
                    theme::row(ui, "Compression", "", |ui| {
                        let choices = [
                            (CompressionLevel::Store, "None"),
                            (CompressionLevel::Fast, "Fast"),
                            (CompressionLevel::Normal, "Normal"),
                            (CompressionLevel::Maximum, "Best"),
                        ];
                        theme::segmented(ui, &mut form.settings.level, &choices);
                    });
                    if form.settings.format.supports_encryption() || rar {
                        let hint = if form.settings.format == ArchiveFormat::SevenZ {
                            "Hides the file names too"
                        } else {
                            "Leave it empty for none"
                        };
                        theme::row(ui, "Password", hint, |ui| {
                            ui.add(theme::input(&mut form.password).password(true).desired_width(170.0));
                        });
                    }
                    if form.settings.can_split() {
                        form.part_row(ui);
                    }
                    if form.settings.has_threads() {
                        let summary = form.settings.summary();
                        theme::row(ui, "More options", &summary, |ui| {
                            let (glyph, hint) = match form.more {
                                true => (icon::CARET_UP, "Show less"),
                                false => (icon::CARET_DOWN, "Show more"),
                            };
                            form.more ^= theme::icon_button(ui, glyph, hint).clicked();
                        });
                        if form.more {
                            form.more_rows(ui);
                        }
                    }
                });

                theme::card(ui, |ui| {
                    if theme::switch_row(
                        ui,
                        "Check the archive when it is done",
                        "Reads it back and compares it with the files",
                        &mut form.verify,
                    ) {
                        Self::save_setting("verify_new_archives", form.verify.into());
                    }
                    #[cfg(windows)]
                    ui.add_enabled_ui(form.verify, |ui| {
                        theme::switch_row(
                            ui,
                            "Then move the originals to the Recycle Bin",
                            "Only those that are safely in the archive",
                            &mut form.remove_originals,
                        );
                    });
                });
            });
            theme::footer(ui, |ui| {
                let ready = !form.inputs.is_empty() && !busy && (!rar || rar_ready);
                go = theme::primary(ui, "Create...", ready);
                cancel = theme::secondary(ui, "Cancel");
            });
        });
        if closed || cancel {
            form.shown = false;
        }
        if set_up_rar {
            self.show_settings = true;
        }
        if !go {
            return;
        }
        let settings = form.settings.usable();
        let ext = settings.format.extension();
        let (folder, stem) = archive_place(&form.inputs);
        let default_name = match &form.inputs[..] {
            // Unpacking takes the last extension away and leaves the original name.
            [one] if settings.format.is_single() => {
                format!("{}.{ext}", one.file_name().unwrap_or_default().to_string_lossy())
            }
            _ => format!("{stem}.{ext}"),
        };
        let Some(output) = dialogs::save_archive_dialog(folder.as_deref(), &default_name, ext) else {
            return;
        };
        let job = Job::Create {
            inputs: form.inputs.clone(),
            output,
            settings,
            password: Some(form.password.clone()).filter(|p| !p.is_empty()),
            // The save dialog has already asked.
            overwrite: true,
            verify: form.verify,
            remove_originals: form.remove_originals && form.verify,
        };
        self.start(job);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_survive_saving() {
        let mut form = CreateForm { own: Vec::new(), verify: true, ..CreateForm::load() };
        let [standard, backup, email] = built_in();
        form.apply(backup.clone());
        form.settings.part_mb = 123;
        form.save_preset("Weekly");
        form.save_preset("weekly");
        assert_eq!(form.own.len(), 1);
        let text = serde_json::to_string(&form.own).unwrap();
        let read: Vec<Preset> = serde_json::from_str(&text).unwrap();
        assert!(read == form.own);
        form.apply(email);
        form.apply(read[0].clone());
        assert!(form.other_size && form.settings.solid && form.settings.format == ArchiveFormat::SevenZ);
        assert_eq!(form.settings.summary(), "Dictionary 64 MB, solid");
        assert_eq!(standard.settings.summary(), "Everything automatic");
        // A later version may know less or more about a preset.
        let old: Preset = serde_json::from_str(r#"{"name":"x","format":"zip","new":1}"#).unwrap();
        assert!(old.settings == Settings::default());
    }

    #[test]
    fn only_what_the_format_has_is_used() {
        let all = Settings { dictionary: Some(512 * MB), solid: true, threads: 3, part_mb: 10, ..Default::default() };
        let used = |format| Settings { format, ..all.clone() }.usable();
        assert!(used(ArchiveFormat::SevenZ) == Settings { format: ArchiveFormat::SevenZ, ..all.clone() });
        let zip = used(ArchiveFormat::Zip);
        assert_eq!((zip.dictionary, zip.solid, zip.threads, zip.part_mb), (None, false, 3, 10));
        let zst = used(ArchiveFormat::TarZst);
        assert_eq!((zst.dictionary, zst.solid, zst.threads, zst.part_mb), (Some(128 * MB), false, 3, 0));
        assert!(used(ArchiveFormat::Tar) == Settings { format: ArchiveFormat::Tar, ..Default::default() });
    }
}
