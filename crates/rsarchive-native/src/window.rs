//! The main window: menus, bars, dialogs, and the small window that shows only progress.

use super::*;
use disk::DiskAction;
use theme::{icon, palette, semi};

/// Buttons and menu lines may ask for these.
#[derive(Clone, Copy, PartialEq)]
pub enum Extract {
    Here,
    ToFolder,
    Smart,
    Choose,
}

impl ArchiverApp {
    fn bar(ctx: &egui::Context, x: f32, y: f32) -> Frame {
        let p = theme::of(ctx.style().visuals.dark_mode);
        Frame::none().fill(p.chrome).inner_margin(Margin::symmetric(x, y))
    }

    /// Extract the open archive, or those that are selected in the folder.
    fn extract(&mut self, how: Extract) {
        let Some(l) = self.listing.clone() else {
            return self.disk_action(DiskAction::Extract(how));
        };
        let target = match how {
            Extract::Here => ExtractTarget::Here,
            Extract::ToFolder => ExtractTarget::ToFolder,
            Extract::Smart => Self::smart_extract_target(&l),
            Extract::Choose => match dialogs::pick_folder_dialog("Select Extract Folder") {
                Some(dir) => ExtractTarget::Custom(dir),
                None => return,
            },
        };
        self.start_extract(l.archive_path.clone(), target);
    }

    /// Extract an archive that is not open.
    pub fn extract_file(&mut self, archive: PathBuf, how: Extract) {
        let target = match how {
            Extract::Here => ExtractTarget::Here,
            // Its content decides, once it is known.
            Extract::ToFolder | Extract::Smart => ExtractTarget::ToFolder,
            Extract::Choose => match dialogs::pick_folder_dialog("Select Extract Folder") {
                Some(dir) => ExtractTarget::Custom(dir),
                None => return,
            },
        };
        self.start(Job::Extract {
            archive,
            target,
            selected: Vec::new(),
            existing: OnExisting::Fail,
            unlimited: false,
            smart: matches!(how, Extract::Smart),
        });
    }

    fn test(&mut self) {
        match self.listing.clone() {
            Some(l) => self.start(Job::Test(l.archive_path.clone())),
            None => self.disk_action(DiskAction::Test),
        }
    }

    /// Pack the files that are selected in the folder, if any.
    fn new_archive(&mut self) {
        let selected = match &self.listing {
            Some(_) => Vec::new(),
            None => self.disk.selected().filter(|i| i.special.is_none()).map(|i| i.path.clone()).collect(),
        };
        self.create.open(selected);
    }

    pub fn draw_main_ui(&mut self, ctx: &egui::Context) {
        let busy = self.shared.lock().unwrap().busy;
        let has_listing = self.listing.is_some();
        self.draw_menu_bar(ctx, busy, has_listing);
        self.draw_toolbar(ctx, busy, has_listing);
        self.draw_status_bar(ctx, busy);
        self.draw_info(ctx);
        self.draw_address_bar(ctx, busy);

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

        let p = theme::of(self.theme == ThemeMode::Dark);
        let frame = Frame::none().fill(p.base).inner_margin(Margin::symmetric(10.0, 6.0));
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            if let Some(listing) = self.listing.clone() {
                self.draw_entries(ui, &listing, busy);
            } else {
                self.draw_disk(ui, busy);
            }
        });

        self.watch_opened(ctx, busy);
        self.draw_dialogs(ctx, busy);
    }

    /// Only the most urgent dialog is on the screen; the others wait below it.
    fn draw_dialogs(&mut self, ctx: &egui::Context, busy: bool) {
        if self.draw_closing(ctx) {
            return;
        }
        if let Some(prompt) = &self.prompt {
            let (title, glyph) = match prompt {
                Prompt::Password { .. } => ("Password", icon::LOCK_SIMPLE),
                Prompt::Overwrite(_) => ("Files Already Exist", icon::FILES),
                Prompt::SizeLimit(_) => ("Very Large Archive", icon::WARNING),
            };
            theme::dialog(ctx, title, glyph, 440.0, false, |ui| self.draw_prompt(ui));
            return;
        }
        if !self.warnings.is_empty() && !busy {
            let mut done = false;
            let closed = theme::dialog(ctx, "Please Note", icon::WARNING, 480.0, true, |ui| {
                self.draw_warnings(ui);
                theme::footer(ui, |ui| done = theme::primary(ui, "OK", true));
            });
            if closed || done {
                self.warnings.clear();
            }
            return;
        }
        if self.draw_opened(ctx, busy) {
            return;
        }
        if self.edit_dialog.is_some() {
            self.draw_edit_dialog(ctx, busy);
        } else if self.disk.dialog.is_some() {
            self.draw_disk_dialog(ctx, busy);
        } else if self.ask_names {
            self.draw_names(ctx, busy);
        } else if self.show_settings {
            self.draw_settings(ctx, busy);
        } else if self.create.shown {
            self.draw_create(ctx, busy);
        } else if self.batch.is_some() {
            self.draw_batch(ctx, busy);
        } else if let Some(rows) = &self.hashes {
            if theme::dialog(ctx, "Checksums", icon::HASH, 660.0, true, |ui| hash::draw(ui, rows)) {
                self.hashes = None;
            }
        }
    }

    fn draw_menu_bar(&mut self, ctx: &egui::Context, busy: bool, has_listing: bool) {
        use theme::{menu, menu_item, menu_separator};
        let ready = !busy && (has_listing || !self.disk.selected_archives().is_empty());
        egui::TopBottomPanel::top("menu_bar")
            .frame(Self::bar(ctx, 8.0, 4.0))
            .show_separator_line(false)
            .show(ctx, |ui| {
                egui::menu::bar(ui, |ui| {
                    ui.spacing_mut().button_padding = egui::vec2(10.0, 4.0);
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.menu_button("File", |ui| {
                        menu(ui);
                        if menu_item(ui, icon::FOLDER_OPEN, "Open Archive...", "Ctrl+O", !busy).clicked() {
                            ui.close_menu();
                            self.receive(dialogs::open_archives_dialog());
                        }
                        if menu_item(ui, icon::PACKAGE, "Create Archive...", "Ctrl+N", !busy).clicked() {
                            ui.close_menu();
                            self.new_archive();
                        }
                        if menu_item(ui, icon::STACK, "Extract Several Archives...", "", !busy).clicked() {
                            ui.close_menu();
                            self.batch.get_or_insert_with(Default::default);
                        }
                        if menu_item(ui, icon::X, "Close Archive", "", has_listing && !busy).clicked() {
                            ui.close_menu();
                            self.close_archive();
                        }
                        menu_separator(ui);
                        if menu_item(ui, icon::SIGN_OUT, "Exit", "Alt+F4", true).clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                    ui.menu_button("Extract", |ui| {
                        menu(ui);
                        for (glyph, label, how) in [
                            (icon::EXPORT, "Extract To...", Extract::Choose),
                            (icon::DOWNLOAD_SIMPLE, "Extract Here", Extract::Here),
                            (icon::FOLDER_SIMPLE_PLUS, "Extract to New Folder", Extract::ToFolder),
                            (icon::LIGHTNING, "Smart Extract", Extract::Smart),
                        ] {
                            if menu_item(ui, glyph, label, "", ready).clicked() {
                                ui.close_menu();
                                self.extract(how);
                            }
                        }
                        menu_separator(ui);
                        if menu_item(ui, icon::SEAL_CHECK, "Test Archive", "", ready).clicked() {
                            ui.close_menu();
                            self.test();
                        }
                    });
                    ui.menu_button("Edit", |ui| {
                        if has_listing {
                            if let Some(action) = Self::entry_menu(ui, &self.view, !busy) {
                                self.entry_action(action);
                            }
                        } else if let Some(action) = Self::disk_menu(ui, &self.disk, !busy) {
                            self.disk_action(action);
                        }
                    });
                    ui.menu_button("View", |ui| {
                        menu(ui);
                        let flat = *self.view.flat();
                        let glyph = if flat { icon::CHECK } else { icon::ROWS };
                        if menu_item(ui, glyph, "Files of All Folders", "", has_listing).clicked() {
                            ui.close_menu();
                            *self.view.flat() = !flat;
                            Self::save_setting("flat_view", (!flat).into());
                        }
                        let zip = self.listing.as_ref().is_some_and(|l| l.format == ArchiveFormat::Zip);
                        if menu_item(ui, icon::TRANSLATE, "Character Set of Names...", "", zip).clicked() {
                            ui.close_menu();
                            self.ask_names = true;
                        }
                        let glyph = if self.disk.hidden { icon::CHECK } else { icon::EYE };
                        if menu_item(ui, glyph, "Hidden Files on the Disk", "", true).clicked() {
                            ui.close_menu();
                            self.disk.hidden = !self.disk.hidden;
                            Self::save_setting("hidden_files", self.disk.hidden.into());
                            self.refresh_disk();
                        }
                        menu_separator(ui);
                        let glyph = if self.show_info { icon::CHECK } else { icon::INFO };
                        if menu_item(ui, glyph, "Info Pane", "Alt+Enter", true).clicked() {
                            ui.close_menu();
                            self.show_info = !self.show_info;
                        }
                        menu_separator(ui);
                        for (mode, glyph, label) in [
                            (ThemeMode::Light, icon::SUN, "Light Theme"),
                            (ThemeMode::Dark, icon::MOON, "Dark Theme"),
                        ] {
                            let glyph = if self.theme == mode { icon::CHECK } else { glyph };
                            if menu_item(ui, glyph, label, "", true).clicked() {
                                ui.close_menu();
                                self.theme = mode;
                            }
                        }
                    });
                    ui.menu_button("Tools", |ui| {
                        menu(ui);
                        if menu_item(ui, icon::HASH, "Checksums of Files...", "", !busy).clicked() {
                            ui.close_menu();
                            let files = dialogs::pick_files_dialog();
                            if !files.is_empty() {
                                self.start(Job::Hash(files));
                            }
                        }
                        menu_separator(ui);
                        if menu_item(ui, icon::GEAR_SIX, "Settings...", "", true).clicked() {
                            ui.close_menu();
                            self.show_settings = true;
                        }
                    });
                    ui.menu_button("Help", |ui| {
                        menu(ui);
                        if menu_item(ui, icon::GITHUB_LOGO, "Project Page", "", true).clicked() {
                            ui.close_menu();
                            ctx.open_url(egui::OpenUrl::new_tab(GITHUB_URL));
                        }
                        if menu_item(ui, icon::GITHUB_LOGO, "Original RustyRAR by Sujalx7", "", true).clicked() {
                            ui.close_menu();
                            ctx.open_url(egui::OpenUrl::new_tab(ORIGINAL_URL));
                        }
                        menu_separator(ui);
                        menu_item(ui, icon::INFO, &format!("RS.Archive {APP_VERSION}"), "", false);
                    });
                });
            });
        if !busy && !self.window_open() {
            let pressed = |key| ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, key));
            if pressed(egui::Key::O) {
                self.receive(dialogs::open_archives_dialog());
            }
            if pressed(egui::Key::N) {
                self.new_archive();
            }
        }
    }

    fn draw_toolbar(&mut self, ctx: &egui::Context, busy: bool, has_listing: bool) {
        use theme::tool_button;
        let ready = !busy && (has_listing || !self.disk.selected_archives().is_empty());
        egui::TopBottomPanel::top("toolbar")
            .frame(Self::bar(ctx, 8.0, 4.0))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let gap = |ui: &mut egui::Ui| {
                        ui.add_space(4.0);
                        ui.add(egui::Separator::default().vertical().shrink(10.0).spacing(6.0));
                        ui.add_space(4.0);
                    };
                    if tool_button(ui, "Create", icon::PACKAGE, true, !busy) {
                        self.new_archive();
                    }
                    if tool_button(ui, "Open", icon::FOLDER_OPEN, false, !busy) {
                        self.receive(dialogs::open_archives_dialog());
                    }
                    gap(ui);
                    if tool_button(ui, "Extract To", icon::EXPORT, true, ready) {
                        self.extract(Extract::Choose);
                    }
                    if tool_button(ui, "Smart", icon::LIGHTNING, false, ready) {
                        self.extract(Extract::Smart);
                    }
                    let file = if has_listing {
                        self.view.selected_count() == 1 && self.view.selected_rows().all(|r| !r.is_dir)
                    } else {
                        self.disk.selection.len() == 1 && self.disk.selected().all(|i| !i.is_dir)
                    };
                    if tool_button(ui, "Edit", icon::PENCIL_SIMPLE, false, !busy && file) {
                        if has_listing {
                            self.entry_action(EntryAction::Open(OpenWith::Editor));
                        } else {
                            self.disk_action(DiskAction::Launch(OpenWith::Editor));
                        }
                    }
                    if tool_button(ui, "Test", icon::SEAL_CHECK, false, ready) {
                        self.test();
                    }
                    gap(ui);
                    if tool_button(ui, "Info", icon::INFO, self.show_info, true) {
                        self.show_info = !self.show_info;
                    }
                    #[cfg(windows)]
                    let news = matches!(self.update, UpdateState::Ready(_) | UpdateState::Manual(_));
                    #[cfg(not(windows))]
                    let news = false;
                    let label = if news { "Update" } else { "Settings" };
                    if tool_button(ui, label, icon::GEAR_SIX, news, true) {
                        self.show_settings = true;
                    }
                });
            });
    }

    /// Where the list is, and the filter.
    fn draw_address_bar(&mut self, ctx: &egui::Context, busy: bool) {
        /// Where a part of the address leads.
        enum Go {
            Disk(Option<PathBuf>),
            /// Out of an archive, to where it is.
            Out,
            Outer(usize),
            Inside(String),
        }
        let mut crumbs: Vec<(String, Go)> = Vec::new();
        let mut hint = String::new();
        if let Some(listing) = &self.listing {
            let name = |l: &ArchiveListing| l.archive_path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let folder = self.outermost().and_then(Path::parent);
            if let Some(folder) = folder {
                let name = folder.file_name().unwrap_or(folder.as_os_str()).to_string_lossy();
                crumbs.push((name.into_owned(), Go::Out));
            }
            for (level, outer) in self.outer.iter().enumerate() {
                crumbs.push((name(&outer.listing), Go::Outer(level)));
            }
            crumbs.push((name(listing), Go::Inside(String::new())));
            let dir = self.view.dir();
            let ends = dir.match_indices('/').map(|(i, _)| i).chain([dir.len()]);
            let mut start = 0;
            for end in ends.filter(|end| *end > 0) {
                crumbs.push((dir[start..end].to_owned(), Go::Inside(dir[..end].to_owned())));
                start = end + 1;
            }
            hint = listing.archive_path.display().to_string();
        } else {
            crumbs.extend(self.disk_crumbs().into_iter().map(|(name, place)| (name, Go::Disk(place))));
        }
        let can_go_up = if self.listing.is_some() { self.can_go_up(busy) } else { self.disk.can_go_up() };
        let start_typing = !self.window_open()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::L));
        let mut typed = self.typed_path.take();
        let mut type_now = start_typing && typed.is_none();
        let mut go = None;
        egui::TopBottomPanel::top("addr_bar")
            .frame(Self::bar(ctx, 10.0, 7.0))
            .show(ctx, |ui| {
                let p = palette(ui);
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(can_go_up, |ui| {
                        if theme::icon_button(ui, icon::ARROW_UP, "Up one folder (Backspace)").clicked() {
                            if self.listing.is_some() {
                                self.go_up(busy);
                            } else {
                                self.disk_up();
                            }
                        }
                    });
                    let filter_width = 230.0;
                    let width = (ui.available_width() - filter_width - 8.0).max(160.0);
                    if let Some(mut path) = typed.take() {
                        let edit = ui.add(theme::input(&mut path).desired_width(width - 24.0).hint_text("Path of a folder or an archive"));
                        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                            edit.surrender_focus();
                        } else if edit.lost_focus() {
                            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                self.go_to_typed(&path);
                            }
                        } else {
                            edit.request_focus();
                            typed = Some(path);
                        }
                    } else {
                        let field = Frame::none()
                            .fill(p.inset)
                            .rounding(8.0)
                            .stroke(Stroke::new(1.0_f32, p.border))
                            .inner_margin(Margin::symmetric(8.0, 1.0));
                        ui.allocate_ui(egui::vec2(width, 32.0), |ui| {
                            field.show(ui, |ui| {
                                ui.set_width(width - 18.0);
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    type_now |= theme::icon_button(ui, icon::CURSOR_TEXT, "Type a path (Ctrl+L)").clicked();
                                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                        ScrollArea::horizontal()
                                            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                                            .stick_to_right(true)
                                            .show(ui, |ui| {
                                                ui.spacing_mut().item_spacing.x = 2.0;
                                                ui.spacing_mut().button_padding = egui::vec2(6.0, 3.0);
                                                let glyph = if self.listing.is_some() { icon::FILE_ZIP } else { icon::FOLDER };
                                                theme::show_icon(ui, glyph, 17.0, p.accent, true);
                                                let last = crumbs.len() - 1;
                                                for (i, (name, to)) in crumbs.into_iter().enumerate() {
                                                    if i > 0 {
                                                        theme::show_icon(ui, icon::CARET_RIGHT, 12.0, p.muted, false);
                                                    }
                                                    let text = if i == last { semi(name) } else { RichText::new(name).color(p.muted) };
                                                    let mut link = ui.add(egui::Button::new(text).frame(false));
                                                    if matches!(&to, Go::Inside(dir) if dir.is_empty()) {
                                                        link = link.on_hover_text(&hint);
                                                    }
                                                    if link.clicked() {
                                                        go = Some(to);
                                                    }
                                                }
                                            });
                                    });
                                });
                            });
                        });
                    }
                    let edit = ui.add(
                        theme::input(&mut self.filter)
                            .desired_width(filter_width - 24.0)
                            .hint_text(format!("{}  Filter files", icon::MAGNIFYING_GLASS)),
                    );
                    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
                        edit.request_focus();
                    }
                });
            });
        if type_now {
            let place = match &self.listing {
                Some(_) => self.outermost(),
                None => self.disk.place(),
            };
            typed = Some(place.map(|p| p.display().to_string()).unwrap_or_default());
        }
        self.typed_path = typed;
        match go {
            Some(Go::Inside(dir)) => self.view.go_to(dir),
            Some(Go::Disk(place)) => self.browse(place, Vec::new()),
            Some(Go::Out) if !busy => self.close_archive(),
            Some(Go::Outer(level)) if !busy => self.step_out(level),
            _ => {}
        }
    }

    fn draw_status_bar(&mut self, ctx: &egui::Context, busy: bool) {
        egui::TopBottomPanel::bottom("status_bar")
            .frame(Self::bar(ctx, 12.0, 4.0))
            .show(ctx, |ui| {
                let p = palette(ui);
                ui.spacing_mut().interact_size.y = 24.0;
                ui.spacing_mut().button_padding = egui::vec2(10.0, 3.0);
                // What needs to be read last gets its place first.
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    #[cfg(windows)]
                    if let UpdateState::Ready(staged) = &self.update {
                        let label = format!("Restart to Update to {}", staged.version);
                        if theme::primary(ui, &label, !busy) {
                            self.restart_to_update();
                        }
                    }
                    if busy {
                        if ui.button("Cancel").clicked() {
                            self.cancel.cancel();
                        }
                    } else {
                        ui.label(theme::muted(ui, "Made by dyeabel"));
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let text = |ui: &mut egui::Ui, glyph: &str, color: Color32, text: &str| {
                            theme::show_icon(ui, glyph, 15.0, color, true);
                            let label = egui::Label::new(RichText::new(text).small().color(color)).truncate();
                            ui.add(label).on_hover_text(text);
                        };
                        if busy {
                            let (done, file) = {
                                let s = self.shared.lock().unwrap();
                                (s.progress_pct, s.current_file.clone())
                            };
                            theme::progress(ui, done / 100.0, 180.0);
                            ui.label(RichText::new(format!("{done:.0} %")).small());
                            ui.add(egui::Label::new(theme::muted(ui, file)).truncate());
                            ctx.request_repaint_after(std::time::Duration::from_millis(60));
                        } else if let Some(error) = &self.last_error {
                            text(ui, icon::WARNING_CIRCLE, p.error, error);
                        } else if let Some(done) = &self.toast {
                            text(ui, icon::CHECK_CIRCLE, p.ok, done);
                        } else if let Some(l) = &self.listing {
                            let selected = match self.view.selected_count() {
                                0 => String::new(),
                                n => format!("{n} selected  ·  "),
                            };
                            let all = format!(
                                "{selected}{} files, {} folders  ·  {} in {} ({})",
                                l.entry_count,
                                l.folder_count,
                                fmt_bytes(l.total_uncompressed),
                                fmt_bytes(l.archive_size),
                                l.format_label,
                            );
                            ui.add(egui::Label::new(theme::muted(ui, all)).truncate());
                        } else {
                            ui.label(theme::muted(ui, self.disk.status()));
                        }
                    });
                });
            });
    }

    /// Show the pending question and repeat the last job when the user agrees.
    fn draw_prompt(&mut self, ui: &mut egui::Ui) {
        let Some(mut prompt) = self.prompt.take() else {
            return;
        };
        let p = palette(ui);
        let mut accept = false;
        let mut existing = OnExisting::Replace;
        let mut adding = AddMode::Replace;
        let extracting = matches!(self.last_job, Some(Job::Extract { .. }));
        let label = match &mut prompt {
            Prompt::Password { input, wrong } => {
                if *wrong {
                    theme::note(ui, icon::WARNING_CIRCLE, p.error, "Wrong password, or the archive is damaged.");
                } else {
                    ui.label("This archive is protected by a password.");
                }
                let edit = ui.add(
                    theme::input(input)
                        .password(true)
                        .hint_text("Password")
                        .desired_width(f32::INFINITY),
                );
                accept = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.memory(|m| m.focused().is_none()) {
                    edit.request_focus();
                }
                "Continue"
            }
            Prompt::Overwrite(path) => {
                ui.label("Some files already exist, for example:");
                ui.add(egui::Label::new(semi(path.as_str())).wrap());
                if extracting {
                    ui.label(theme::muted(ui, "Keep Both adds a number to the names of the new files."));
                    "Replace"
                } else {
                    ui.label(theme::muted(ui, "Only Changed leaves files alone that are the same on the disk."));
                    "Replace All"
                }
            }
            Prompt::SizeLimit(limit) => {
                ui.label(format!(
                    "The archive unpacks to more than {}. It may be an archive bomb made to fill the disk.",
                    fmt_bytes(*limit)
                ));
                "Extract Anyway"
            }
        };
        let mut dismiss = false;
        theme::footer(ui, |ui| {
            accept |= match prompt {
                Prompt::Password { .. } => theme::primary(ui, label, true),
                _ => theme::danger(ui, label, true),
            };
            if extracting && matches!(prompt, Prompt::Overwrite(_)) {
                for (label, choice) in [("Keep Both", OnExisting::KeepBoth), ("Skip", OnExisting::Skip)] {
                    if theme::secondary(ui, label) {
                        existing = choice;
                        accept = true;
                    }
                }
            }
            if !extracting && matches!(prompt, Prompt::Overwrite(_)) && theme::secondary(ui, "Only Changed") {
                adding = AddMode::Update;
                accept = true;
            }
            dismiss = theme::secondary(ui, "Cancel");
        });
        if dismiss {
            let text = "Cancelled.".to_owned();
            self.abandon_entering();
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
            (Prompt::Overwrite(_), Job::Extract { existing: answer, .. }) => *answer = existing,
            (Prompt::Overwrite(_), Job::Edit { edit: ArchiveEdit::Add { mode, .. }, .. }) => *mode = adding,
            // The first run checked for conflicts, so whatever exists now is its own output.
            // Any other answer still holds and keeps the user's files.
            (Prompt::SizeLimit(_), Job::Extract { existing, unlimited, .. }) => {
                if *existing == OnExisting::Fail {
                    *existing = OnExisting::Replace;
                }
                *unlimited = true;
            }
            _ => {}
        }
        self.start(job);
    }

    fn draw_warnings(&self, ui: &mut egui::Ui) {
        let color = palette(ui).warn;
        ScrollArea::vertical().max_height(theme::room(ui).min(300.0)).show(ui, |ui| {
            for w in &self.warnings {
                theme::note(ui, icon::WARNING, color, w);
            }
        });
    }

    /// A text field for the path of a program, with a button that finds it.
    fn program_field(ui: &mut egui::Ui, path: &mut String, hint: &str, extra: impl FnOnce(&mut egui::Ui)) -> bool {
        let mut changed = false;
        let size = egui::vec2(ui.available_width(), 34.0);
        ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
            extra(ui);
            if ui.button("Browse...").clicked() {
                if let Some(p) = dialogs::pick_program_dialog() {
                    *path = p.to_string_lossy().into_owned();
                    changed = true;
                }
            }
            let width = ui.available_width() - 22.0;
            changed |= ui.add(theme::input(path).hint_text(hint).desired_width(width)).changed();
        });
        changed
    }

    fn draw_settings(&mut self, ctx: &egui::Context, busy: bool) {
        let mut done = false;
        let closed = theme::dialog(ctx, "Settings", icon::GEAR_SIX, 580.0, true, |ui| {
            ScrollArea::vertical().max_height(theme::room(ui)).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                theme::section(ui, "Appearance");
                theme::card(ui, |ui| {
                    theme::row(ui, "Theme", "", |ui| {
                        let choices = [(ThemeMode::Light, "Light"), (ThemeMode::Dark, "Dark")];
                        theme::segmented(ui, &mut self.theme, &choices);
                    });
                });

                #[cfg(windows)]
                self.windows_settings(ui);

                theme::section(ui, "Programs");
                theme::card(ui, |ui| {
                    ui.label("Text editor");
                    ui.label(theme::muted(ui, "Edits files straight from an archive (F4) and offers to save them back."));
                    let hint = if cfg!(windows) { "Notepad" } else { "Default program" };
                    if Self::program_field(ui, &mut self.text_editor, hint, |_| {}) {
                        Self::save_setting("text_editor", self.text_editor.trim().into());
                    }
                    ui.add(egui::Separator::default().spacing(12.0));
                    ui.label("Rar.exe of WinRAR");
                    let found = Path::new(self.rar_exe_path.trim()).is_file();
                    let status = if found {
                        "Found. RS.Archive can create RAR archives with it."
                    } else {
                        "Only needed to create RAR archives. Extracting them works without it."
                    };
                    ui.label(theme::muted(ui, status));
                    let mut detect = false;
                    let hint = r"C:\Program Files\WinRAR\Rar.exe";
                    let mut changed = Self::program_field(ui, &mut self.rar_exe_path, hint, |ui| {
                        detect = ui.button("Find").clicked();
                    });
                    if detect {
                        match Self::detect_rar_exe() {
                            Some(p) => {
                                self.rar_exe_path = p.to_string_lossy().into_owned();
                                changed = true;
                            }
                            None => self.last_error = Some("Rar.exe was not found on this computer.".to_owned()),
                        }
                    }
                    if changed {
                        Self::save_rar_exe_path(&self.rar_exe_path);
                    }
                });

                #[cfg(windows)]
                self.update_settings(ui, busy);
                #[cfg(not(windows))]
                let _ = busy;

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    ui.hyperlink_to(RichText::new("Project page").small(), GITHUB_URL);
                    ui.label(theme::muted(ui, "·  based on"));
                    ui.hyperlink_to(RichText::new("RustyRAR by Sujalx7").small(), ORIGINAL_URL);
                });
            });
            theme::footer(ui, |ui| done = theme::primary(ui, "Done", true));
        });
        if closed || done {
            self.show_settings = false;
        }
    }

    #[cfg(windows)]
    fn windows_settings(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "Windows");
        theme::card(ui, |ui| {
            let mut enabled = self.ctx_menu_enabled;
            if theme::switch_row(
                ui,
                "RS.Archive in the Explorer menu",
                "Pack, extract, and test what you right-click",
                &mut enabled,
            ) {
                self.last_error = context_menu::set_menu(enabled).err();
                self.ctx_menu_enabled = context_menu::menu_enabled();
            }
            let mut enabled = self.file_types_enabled;
            if theme::switch_row(
                ui,
                "Offer RS.Archive for opening archives",
                "Adds it to \"Open with\" and to the default apps",
                &mut enabled,
            ) {
                self.last_error = context_menu::set_file_types(enabled).err();
                self.file_types_enabled = context_menu::file_types_enabled();
            }
            let mut choose = false;
            theme::row(
                ui,
                "Open archives by double click",
                "Windows lets only you choose: pick RS.Archive for each file type",
                |ui| choose = ui.button("Choose...").clicked(),
            );
            if choose {
                self.last_error = context_menu::set_file_types(true).err();
                self.file_types_enabled = context_menu::file_types_enabled();
                if self.last_error.is_none() {
                    shell::open_default_apps();
                }
            }
        });
    }

    #[cfg(windows)]
    fn update_settings(&mut self, ui: &mut egui::Ui, busy: bool) {
        let (mut check, mut restart) = (false, false);
        theme::section(ui, "Updates");
        theme::card(ui, |ui| {
            let p = palette(ui);
            let idle = !matches!(
                self.update,
                UpdateState::Checking | UpdateState::Downloading(_) | UpdateState::Ready(_)
            );
            theme::row(ui, &format!("Version {APP_VERSION}"), "", |ui| {
                check = ui.add_enabled(idle, egui::Button::new("Check Now")).clicked();
            });
            match &self.update {
                UpdateState::Idle => {}
                UpdateState::Checking => {
                    ui.label(theme::muted(ui, "Looking for a new version..."));
                }
                UpdateState::UpToDate => theme::note(ui, icon::CHECK_CIRCLE, p.ok, "This is the latest version."),
                UpdateState::Downloading(version) => {
                    let done = self.shared.lock().unwrap().update_progress;
                    ui.label(theme::muted(ui, format!("Downloading version {version}...")));
                    theme::progress(ui, done, ui.available_width());
                }
                UpdateState::Ready(staged) => {
                    let label = format!("Restart to Update to {}", staged.version);
                    restart = theme::primary(ui, &label, !busy);
                }
                UpdateState::Manual(info) => {
                    ui.label(semi(format!("Version {} is available", info.latest_version)));
                    ui.hyperlink_to("Open the release page", &info.release_url);
                }
                UpdateState::Failed(e) => theme::note(ui, icon::WARNING_CIRCLE, p.error, e),
            }
            if theme::switch_row(ui, "Download updates automatically", "", &mut self.auto_update) {
                Self::save_setting("auto_update", self.auto_update.into());
            }
        });
        if check {
            self.start_update(true);
        }
        if restart {
            self.restart_to_update();
        }
    }

    pub fn draw_quick_mode(&mut self, ctx: &egui::Context) {
        let (busy, pct, cur_file) = {
            let s = self.shared.lock().unwrap();
            (s.busy, s.progress_pct, s.current_file.clone())
        };
        let p = theme::of(self.theme == ThemeMode::Dark);
        let frame = Frame::none().fill(p.chrome).inner_margin(Margin::same(20.0));
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            let (doing, done, glyph) = match &self.last_job {
                Some(Job::Create { .. }) => ("Creating Archive", "Archive Created", icon::PACKAGE),
                Some(Job::Test(_)) => ("Testing", "Tested", icon::SEAL_CHECK),
                Some(Job::Hash(_)) => ("Calculating Checksums", "Checksums", icon::HASH),
                _ => ("Extracting", "Extracted", icon::EXPORT),
            };
            let failed = self.results.iter().any(|(_, r)| r.is_err());
            let asking = self.prompt.is_some();
            let (title, glyph, color) = match (busy || asking, failed) {
                (true, _) => (doing, glyph, p.accent),
                (false, true) => ("Not Everything Was Done", icon::WARNING_CIRCLE, p.error),
                (false, false) => (done, glyph, p.accent),
            };
            ui.horizontal(|ui| {
                theme::show_icon(ui, glyph, 22.0, color, false);
                ui.label(semi(title).size(18.0));
                let all = self.results.len() + 1 + self.queue.len();
                if busy && all > 1 {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(theme::muted(ui, format!("{} of {all}", self.results.len() + 1)));
                    });
                }
            });
            ui.add_space(4.0);
            if asking {
                if let Some(archive) = self.last_job.as_ref().and_then(Job::archive) {
                    let name = archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    ui.add(egui::Label::new(semi(name)).truncate());
                }
                self.draw_prompt(ui);
                return;
            }
            if busy {
                ui.add(egui::Label::new(&self.status).truncate());
                ui.add_space(6.0);
                theme::progress(ui, pct / 100.0, ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{pct:.0} %")).small());
                    ui.add(egui::Label::new(theme::muted(ui, cur_file)).truncate());
                });
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    let size = egui::vec2(ui.available_width(), 32.0);
                    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                        if theme::secondary(ui, "Cancel") {
                            self.queue.clear();
                            self.cancel.cancel();
                        }
                    });
                });
                return;
            }
            ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                let size = egui::vec2(ui.available_width(), 32.0);
                ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                    if theme::primary(ui, "Close", true) {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
                ui.add_space(4.0);
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    if let Some(rows) = &self.hashes {
                        hash::draw(ui, rows);
                        return;
                    }
                    ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        for (name, result) in &self.results {
                            draw_result(ui, name, None, Some(result));
                        }
                        self.draw_warnings(ui);
                    });
                });
            });
        });
        if busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(60));
        }
    }
}

/// An archive and how its job went.
pub fn draw_result(ui: &mut egui::Ui, name: &str, hint: Option<String>, result: Option<&Result<String, String>>) {
    let p = palette(ui);
    let (glyph, color, text) = match result {
        None => (icon::FILE_ZIP, p.muted, ""),
        Some(Ok(text)) => (icon::CHECK_CIRCLE, p.ok, text.as_str()),
        Some(Err(text)) => (icon::X_CIRCLE, p.error, text.as_str()),
    };
    ui.horizontal_top(|ui| {
        theme::show_icon(ui, glyph, 18.0, color, true);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            let label = ui.add(egui::Label::new(semi(name)).truncate());
            if let Some(hint) = hint {
                label.on_hover_text(hint);
            }
            if !text.is_empty() {
                ui.add(egui::Label::new(RichText::new(text).small().color(color)).wrap());
            }
        });
    });
}
