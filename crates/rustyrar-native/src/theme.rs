//! Colors, fonts, and the widgets that all windows share.

use eframe::egui::{
    self, Align, Align2, Color32, Context, FontData, FontDefinitions, FontFamily, FontId, Frame,
    Layout, Margin, Response, RichText, Rounding, Sense, Shadow, Stroke, TextStyle, Ui, Vec2, vec2,
};
use egui_phosphor::Variant;
pub use egui_phosphor::regular as icon;

pub const ACCENT: Color32 = Color32::from_rgb(234, 113, 40);

#[derive(Clone, Copy)]
pub struct Palette {
    /// Behind the list.
    pub base: Color32,
    /// Bars and panes around it.
    pub chrome: Color32,
    /// Dialogs and menus.
    pub raised: Color32,
    /// Groups in a dialog.
    pub card: Color32,
    /// Text fields.
    pub inset: Color32,
    pub border: Color32,
    pub hover: Color32,
    pub text: Color32,
    pub muted: Color32,
    /// The accent color for text and icons.
    pub accent: Color32,
    /// Behind selected things.
    pub accent_soft: Color32,
    pub ok: Color32,
    pub error: Color32,
    pub warn: Color32,
}

const DARK: Palette = Palette {
    base: Color32::from_rgb(20, 21, 25),
    chrome: Color32::from_rgb(27, 28, 33),
    raised: Color32::from_rgb(34, 35, 42),
    card: Color32::from_rgb(41, 43, 51),
    inset: Color32::from_rgb(24, 25, 30),
    border: Color32::from_rgb(54, 56, 66),
    hover: Color32::from_rgb(50, 52, 62),
    text: Color32::from_rgb(232, 233, 238),
    muted: Color32::from_rgb(158, 161, 174),
    accent: Color32::from_rgb(249, 146, 82),
    accent_soft: Color32::from_rgb(74, 48, 36),
    ok: Color32::from_rgb(86, 200, 134),
    error: Color32::from_rgb(248, 121, 121),
    warn: Color32::from_rgb(242, 180, 76),
};

const LIGHT: Palette = Palette {
    base: Color32::from_rgb(255, 255, 255),
    chrome: Color32::from_rgb(247, 247, 249),
    raised: Color32::from_rgb(255, 255, 255),
    card: Color32::from_rgb(247, 247, 250),
    inset: Color32::from_rgb(255, 255, 255),
    border: Color32::from_rgb(222, 223, 230),
    hover: Color32::from_rgb(236, 237, 242),
    text: Color32::from_rgb(29, 30, 37),
    muted: Color32::from_rgb(98, 101, 115),
    accent: Color32::from_rgb(190, 78, 16),
    accent_soft: Color32::from_rgb(253, 232, 219),
    ok: Color32::from_rgb(22, 128, 72),
    error: Color32::from_rgb(196, 43, 43),
    warn: Color32::from_rgb(158, 98, 0),
};

pub fn palette(ui: &Ui) -> &'static Palette {
    of(ui.visuals().dark_mode)
}

pub fn of(dark: bool) -> &'static Palette {
    if dark { &DARK } else { &LIGHT }
}

fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

fn filled() -> FontFamily {
    FontFamily::Name("filled-icons".into())
}

pub fn setup_fonts(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    let mut system = |name: &str, file: &str| {
        let Ok(bytes) = std::fs::read(format!(r"C:\Windows\Fonts\{file}")) else {
            return false;
        };
        fonts.font_data.insert(name.into(), FontData::from_owned(bytes));
        true
    };
    let regular = cfg!(windows) && system("segoe", "segoeui.ttf");
    let bold = cfg!(windows) && system("segoe-semibold", "seguisb.ttf");
    let mono = cfg!(windows) && system("consola", "consola.ttf");
    fonts.font_data.insert("icons".into(), Variant::Regular.font_data());
    fonts.font_data.insert("filled-icons".into(), Variant::Fill.font_data());

    let text = fonts.families.entry(FontFamily::Proportional).or_default();
    if regular {
        text.insert(0, "segoe".into());
    }
    text.insert(1, "icons".into());
    let mut strong = text.clone();
    if bold {
        strong.insert(0, "segoe-semibold".into());
    }
    fonts.families.insert(semibold(), strong);
    fonts.families.insert(filled(), vec!["filled-icons".into()]);
    if mono {
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "consola".into());
    }
    ctx.set_fonts(fonts);
}

pub fn apply(ctx: &Context, dark: bool) {
    let p = of(dark);
    let (theme, bar) = if dark {
        (egui::Theme::Dark, egui::SystemTheme::Dark)
    } else {
        (egui::Theme::Light, egui::SystemTheme::Light)
    };
    ctx.set_theme(theme);
    ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(bar));
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Heading, FontId::new(20.0, semibold())),
            (TextStyle::Body, FontId::proportional(14.0)),
            (TextStyle::Button, FontId::proportional(14.0)),
            (TextStyle::Small, FontId::proportional(12.5)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
        ]
        .into();
        let s = &mut style.spacing;
        s.item_spacing = vec2(8.0, 8.0);
        s.button_padding = vec2(12.0, 6.0);
        s.menu_margin = Margin::same(6.0);
        s.interact_size.y = 30.0;
        s.icon_width = 18.0;
        s.combo_width = 150.0;
        s.combo_height = 400.0;
        s.menu_width = 250.0;
        // The bar goes next to the content, not over it.
        s.scroll.floating_allocated_width = 12.0;

        let mut v = if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        v.panel_fill = p.base;
        v.window_fill = p.raised;
        v.window_stroke = Stroke::new(1.0_f32, p.border);
        v.window_rounding = Rounding::same(14.0);
        v.menu_rounding = Rounding::same(10.0);
        v.window_shadow = Shadow {
            offset: vec2(0.0, 12.0),
            blur: 40.0,
            spread: 0.0,
            color: Color32::from_black_alpha(if dark { 130 } else { 50 }),
        };
        v.popup_shadow = Shadow {
            offset: vec2(0.0, 6.0),
            blur: 20.0,
            spread: 0.0,
            color: Color32::from_black_alpha(if dark { 110 } else { 36 }),
        };
        v.extreme_bg_color = p.inset;
        v.faint_bg_color = p.card;
        v.hyperlink_color = p.accent;
        v.selection.bg_fill = p.accent_soft;
        v.selection.stroke = Stroke::new(1.0_f32, p.accent);
        let w = &mut v.widgets;
        w.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border);
        w.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text);
        for (state, fill, border) in [
            (&mut w.inactive, p.card, p.border),
            (&mut w.hovered, p.hover, p.muted.gamma_multiply(0.5)),
            (&mut w.active, p.hover, p.accent),
            (&mut w.open, p.hover, p.border),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::new(1.0_f32, border);
            state.fg_stroke = Stroke::new(1.0_f32, p.text);
            state.expansion = 0.0;
        }
        for state in [
            &mut w.noninteractive,
            &mut w.inactive,
            &mut w.hovered,
            &mut w.active,
            &mut w.open,
        ] {
            state.rounding = Rounding::same(7.0);
        }
        style.visuals = v;
    });
}

pub fn semi(text: impl Into<String>) -> RichText {
    RichText::new(text).family(semibold())
}

pub fn muted(ui: &Ui, text: impl Into<String>) -> RichText {
    RichText::new(text).small().color(palette(ui).muted)
}

/// An icon in the middle of `rect`.
pub fn paint_icon(ui: &Ui, rect: egui::Rect, glyph: &str, size: f32, color: Color32, fill: bool) {
    let family = if fill { filled() } else { FontFamily::Proportional };
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, glyph, FontId::new(size, family), color);
}

pub fn show_icon(ui: &mut Ui, glyph: &str, size: f32, color: Color32, fill: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size + 2.0), Sense::hover());
    paint_icon(ui, rect, glyph, size, color, fill);
}

/// A button that is only an icon.
pub fn icon_button(ui: &mut Ui, glyph: &str, hint: &str) -> Response {
    let p = palette(ui);
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
    if response.hovered() && ui.is_enabled() {
        ui.painter().rect_filled(rect, 7.0, p.hover);
    }
    // Something that is disabled already fades by itself.
    let color = if ui.is_enabled() { p.text } else { p.muted };
    paint_icon(ui, rect, glyph, 17.0, color, false);
    response.on_hover_text(hint)
}

/// A large button with an icon above its name.
pub fn tool_button(ui: &mut Ui, label: &str, glyph: &str, main: bool, enabled: bool) -> bool {
    let p = palette(ui);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(68.0, 54.0), sense);
    if enabled && response.hovered() {
        let fill = if response.is_pointer_button_down_on() { p.border } else { p.hover };
        ui.painter().rect_filled(rect, 9.0, fill);
    }
    let faded = |color: Color32| if enabled { color } else { p.muted.gamma_multiply(0.45) };
    let top = egui::Rect::from_min_size(rect.min + vec2(0.0, 6.0), vec2(rect.width(), 24.0));
    paint_icon(ui, top, glyph, 21.0, faded(if main { p.accent } else { p.text }), false);
    ui.painter().text(
        rect.center_bottom() - vec2(0.0, 12.0),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(12.0),
        faded(p.muted),
    );
    enabled && response.clicked()
}

fn filled_button(ui: &mut Ui, text: &str, fill: Color32, enabled: bool) -> bool {
    let text = semi(text).color(Color32::WHITE);
    let button = egui::Button::new(text)
        .fill(fill)
        .stroke(Stroke::NONE)
        .min_size(vec2(84.0, 32.0));
    ui.add_enabled(enabled, button).clicked()
}

/// The one button that does what a dialog is for.
pub fn primary(ui: &mut Ui, text: &str, enabled: bool) -> bool {
    filled_button(ui, text, Color32::from_rgb(207, 88, 20), enabled)
}

pub fn danger(ui: &mut Ui, text: &str, enabled: bool) -> bool {
    filled_button(ui, text, Color32::from_rgb(196, 48, 48), enabled)
}

pub fn secondary(ui: &mut Ui, text: &str) -> bool {
    ui.add(egui::Button::new(text).min_size(vec2(84.0, 32.0))).clicked()
}

pub fn input(text: &mut String) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(text)
        .margin(Margin::symmetric(10.0, 7.0))
        .vertical_align(Align::Center)
}

fn menu_frame() -> egui::Id {
    egui::Id::new("last frame with a menu")
}

/// Call first in every menu.
pub fn menu(ui: &mut Ui) {
    ui.set_min_width(250.0);
    ui.spacing_mut().item_spacing.y = 2.0;
    let frame = ui.ctx().cumulative_pass_nr();
    ui.data_mut(|d| d.insert_temp(menu_frame(), frame));
    if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        ui.close_menu();
    }
}

/// Whether the keyboard belongs to a menu.
pub fn menu_open(ctx: &Context) -> bool {
    let frame = ctx.cumulative_pass_nr();
    ctx.data(|d| d.get_temp::<u64>(menu_frame()))
        .is_some_and(|last| frame.saturating_sub(last) <= 1)
}

pub fn menu_separator(ui: &mut Ui) {
    ui.add(egui::Separator::default().spacing(9.0));
}

/// A line of a menu, with its keyboard shortcut on the right.
pub fn menu_item(ui: &mut Ui, glyph: &str, label: &str, shortcut: &str, enabled: bool) -> Response {
    let p = palette(ui);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let color = if enabled { p.text } else { p.muted.gamma_multiply(0.55) };
    let text = |ui: &Ui, text: &str, size: f32, color: Color32| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), FontId::proportional(size), color)
    };
    let name = text(ui, label, 14.0, color);
    let keys = text(ui, shortcut, 12.0, p.muted.gamma_multiply(if enabled { 1.0 } else { 0.55 }));
    let gap = if shortcut.is_empty() { 0.0 } else { 24.0 };
    let width = 36.0 + name.size().x + gap + keys.size().x + 12.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width.max(ui.available_width()), 31.0), sense);
    if enabled && response.hovered() {
        ui.painter().rect_filled(rect, 6.0, p.hover);
    }
    let left = egui::Rect::from_min_size(rect.min, vec2(34.0, rect.height()));
    paint_icon(ui, left, glyph, 16.0, if enabled { p.muted } else { color }, false);
    let middle = |size: Vec2| rect.center().y - size.y / 2.0;
    ui.painter()
        .galley(egui::pos2(rect.left() + 36.0, middle(name.size())), name, color);
    let x = rect.right() - 12.0 - keys.size().x;
    ui.painter().galley(egui::pos2(x, middle(keys.size())), keys, p.muted);
    response
}

/// A group of settings.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = palette(ui);
    Frame::none()
        .fill(p.card)
        .rounding(10.0)
        .stroke(Stroke::new(1.0_f32, p.border))
        .inner_margin(Margin::symmetric(14.0, 12.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

pub fn section(ui: &mut Ui, title: &str) {
    ui.add_space(4.0);
    ui.label(semi(title).size(13.0).color(palette(ui).muted));
}

/// A name and an explanation on the left, and what changes it on the right.
pub fn row(ui: &mut Ui, title: &str, about: &str, control: impl FnOnce(&mut Ui)) {
    let p = palette(ui);
    let width = ui.available_width();
    let wrap = width * 0.62;
    let layout = |text: &str, size: f32, color: Color32| {
        ui.painter()
            .layout(text.to_owned(), FontId::proportional(size), color, wrap)
    };
    let name = layout(title, 14.0, p.text);
    let more = (!about.is_empty()).then(|| layout(about, 12.5, p.muted));
    let below = more.as_ref().map_or(0.0, |g| g.size().y + 2.0);
    let texts = name.size().y + below;
    let (rect, _) = ui.allocate_exact_size(vec2(width, (texts + 6.0).max(34.0)), Sense::hover());
    let mut at = egui::pos2(rect.left(), rect.center().y - texts / 2.0);
    let height = name.size().y;
    ui.painter().galley(at, name, p.text);
    if let Some(more) = more {
        at.y += height + 2.0;
        ui.painter().galley(at, more, p.muted);
    }
    let builder = egui::UiBuilder::new()
        .max_rect(rect)
        .layout(Layout::right_to_left(Align::Center));
    ui.allocate_new_ui(builder, control);
}

pub fn switch(ui: &mut Ui, on: &mut bool) -> Response {
    let p = palette(ui);
    let (rect, mut response) = ui.allocate_exact_size(vec2(40.0, 22.0), Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, *on, ""));
    let t = ui.ctx().animate_bool_responsive(response.id, *on);
    let track = if *on { ACCENT } else { p.border };
    let fade = if enabled { 1.0 } else { 0.4 };
    ui.painter().rect_filled(rect, 11.0, track.gamma_multiply(fade));
    let x = egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, t);
    ui.painter()
        .circle_filled(egui::pos2(x, rect.center().y), 8.0, Color32::WHITE.gamma_multiply(fade));
    response
}

/// A row with a switch. The whole text belongs to it.
pub fn switch_row(ui: &mut Ui, title: &str, about: &str, on: &mut bool) -> bool {
    let mut changed = false;
    row(ui, title, about, |ui| changed = switch(ui, on).changed());
    changed
}

/// One choice of a few.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, choices: &[(T, &str)]) -> bool {
    let p = palette(ui);
    let before = *value;
    let parts: Vec<_> = choices
        .iter()
        .map(|(choice, label)| {
            let on = *choice == before;
            let color = if on { p.accent } else { p.text };
            let font = FontId::new(13.5, if on { semibold() } else { FontFamily::Proportional });
            let galley = ui.painter().layout_no_wrap((*label).to_owned(), font, color);
            (*choice, on, color, galley)
        })
        .collect();
    let width: f32 = parts.iter().map(|(.., g)| g.size().x + 24.0).sum();
    let (rect, response) = ui.allocate_exact_size(vec2(width + 6.0, 32.0), Sense::hover());
    ui.painter().rect(rect, 9.0, p.inset, Stroke::new(1.0_f32, p.border));
    let mut left = rect.left() + 3.0;
    for (i, (choice, on, color, galley)) in parts.into_iter().enumerate() {
        let size = vec2(galley.size().x + 24.0, 26.0);
        let part = egui::Rect::from_min_size(egui::pos2(left, rect.top() + 3.0), size);
        left += size.x;
        let click = ui.interact(part, response.id.with(i), Sense::click());
        click.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, choices[i].1));
        if on || click.hovered() {
            let fill = if on { p.accent_soft } else { p.hover };
            ui.painter().rect_filled(part, 6.0, fill);
        }
        ui.painter().galley(part.center() - galley.size() / 2.0, galley, color);
        if click.clicked() {
            *value = choice;
        }
    }
    *value != before
}

/// A thin bar.
pub fn progress(ui: &mut Ui, done: f32, width: f32) {
    let p = palette(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
    ui.painter().rect_filled(rect, 3.0, p.border);
    let mut part = rect;
    part.set_width((rect.width() * done.clamp(0.0, 1.0)).max(6.0));
    ui.painter().rect_filled(part, 3.0, ACCENT);
}

/// Text with an icon for how something went.
pub fn note(ui: &mut Ui, glyph: &str, color: Color32, text: &str) {
    ui.horizontal_top(|ui| {
        show_icon(ui, glyph, 16.0, color, true);
        ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
    });
}

/// The buttons at the end of a dialog; the first one is on the right.
pub fn footer(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.add_space(8.0);
    let size = vec2(ui.available_width(), 32.0);
    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), add);
}

/// A dialog in the middle of the dimmed window. Returns whether the user closed it with the
/// cross or Escape, which only one that is `closable` has.
pub fn dialog(ctx: &Context, title: &str, glyph: &str, width: f32, closable: bool, body: impl FnOnce(&mut Ui)) -> bool {
    let screen = ctx.screen_rect();
    egui::Area::new(egui::Id::new("dim"))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            // Takes the clicks away from what is below.
            ui.allocate_rect(screen, Sense::click_and_drag());
            let alpha = if ui.visuals().dark_mode { 140 } else { 70 };
            ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(alpha));
        });
    let popup = ctx.memory(|m| m.any_popup_open());
    let mut closed = closable && !popup && !menu_open(ctx) && ctx.input(|i| i.key_pressed(egui::Key::Escape));
    egui::Area::new(egui::Id::new(("dialog", title)))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            let frame = Frame::window(ui.style()).inner_margin(Margin::same(20.0));
            frame.show(ui, |ui| {
                ui.set_width(width.min(screen.width() - 72.0));
                ui.horizontal(|ui| {
                    show_icon(ui, glyph, 20.0, palette(ui).accent, false);
                    ui.label(semi(title).size(17.0));
                    if closable {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            closed |= icon_button(ui, icon::X, "Close (Esc)").clicked();
                        });
                    }
                });
                ui.add_space(6.0);
                body(ui);
            });
        });
    closed
}

/// The space that the content of a tall dialog may use before it scrolls.
pub fn room(ui: &Ui) -> f32 {
    (ui.ctx().screen_rect().height() - 190.0).max(160.0)
}

/// An icon for a file, by its name.
pub fn file_icon(name: &str, is_dir: bool, dark: bool) -> (&'static str, Color32) {
    let color = |d: (u8, u8, u8), l: (u8, u8, u8)| {
        let (r, g, b) = if dark { d } else { l };
        Color32::from_rgb(r, g, b)
    };
    if is_dir {
        return (icon::FOLDER, color((244, 190, 79), (222, 158, 30)));
    }
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e).to_ascii_lowercase();
    let blue = color((108, 166, 250), (43, 108, 210));
    let green = color((96, 200, 142), (28, 138, 82));
    let red = color((244, 122, 116), (205, 60, 52));
    let purple = color((184, 146, 248), (122, 76, 206));
    let gray = color((158, 161, 174), (112, 116, 130));
    match &*ext {
        "zip" | "rar" | "7z" | "tar" | "gz" | "tgz" | "zst" | "tzst" | "xz" | "txz" | "bz2" | "tbz2" | "jar" | "cab" => {
            (icon::FILE_ZIP, color((249, 146, 82), (205, 88, 24)))
        }
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico" | "svg" | "tif" | "tiff" => {
            (icon::FILE_IMAGE, purple)
        }
        "iso" | "udf" | "wim" => (icon::DISC, blue),
        "pdf" => (icon::FILE_PDF, red),
        "doc" | "docx" | "odt" | "rtf" => (icon::FILE_DOC, blue),
        "xls" | "xlsx" | "ods" | "csv" => (icon::FILE_XLS, green),
        "ppt" | "pptx" | "odp" => (icon::FILE_PPT, red),
        "mp3" | "wav" | "flac" | "ogg" | "m4a" => (icon::FILE_AUDIO, green),
        "mp4" | "mkv" | "avi" | "mov" | "webm" => (icon::FILE_VIDEO, purple),
        "exe" | "msi" | "bat" | "cmd" | "ps1" | "com" | "sh" => (icon::APP_WINDOW, green),
        "rs" | "py" | "js" | "ts" | "tsx" | "c" | "h" | "cpp" | "cs" | "java" | "go" | "html"
        | "css" | "json" | "xml" | "yml" | "yaml" | "toml" | "sql" => (icon::FILE_CODE, blue),
        "txt" | "md" | "log" | "ini" | "cfg" => (icon::FILE_TEXT, gray),
        _ => (icon::FILE, gray),
    }
}
