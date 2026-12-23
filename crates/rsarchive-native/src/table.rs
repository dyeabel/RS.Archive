//! A table of files where rows are selected like in Explorer: for archives and for the disk.

use super::*;
use egui_extras::{Column, TableBuilder};
use std::collections::BTreeSet;
use theme::icon;

/// Typed letters that belong to one name.
const TYPING: f64 = 1.0;
const PAGE: usize = 15;

#[derive(Default)]
pub struct Selection {
    rows: BTreeSet<usize>,
    anchor: usize,
    /// Where the arrow keys go on from.
    cursor: usize,
    /// A row that has to be visible.
    pub scroll_to: Option<usize>,
    /// The start of a name, and when its last letter came.
    typed: (String, f64),
}

impl Selection {
    pub fn click(&mut self, row: usize, modifiers: egui::Modifiers) {
        self.cursor = row;
        if modifiers.shift {
            let range = self.anchor.min(row)..=self.anchor.max(row);
            if !modifiers.command {
                self.rows.clear();
            }
            self.rows.extend(range);
            return;
        }
        if !modifiers.command {
            self.rows.clear();
        }
        if !self.rows.remove(&row) {
            self.rows.insert(row);
        }
        self.anchor = row;
    }

    /// Before a menu or a drag: keep a selection that the row belongs to.
    pub fn include(&mut self, row: usize) {
        if !self.rows.contains(&row) {
            self.only(row);
        }
    }

    pub fn only(&mut self, row: usize) {
        self.click(row, egui::Modifiers::NONE);
    }

    /// Select these rows and show the first of them.
    pub fn set(&mut self, rows: impl IntoIterator<Item = usize>) {
        self.clear();
        self.rows.extend(rows);
        if let Some(&first) = self.rows.first() {
            (self.anchor, self.cursor) = (first, first);
            self.scroll_to = Some(first);
        }
    }

    /// The rows have moved: these are selected, and the arrow keys go on from `cursor`.
    pub fn moved(&mut self, rows: impl IntoIterator<Item = usize>, cursor: Option<usize>) {
        self.clear();
        self.rows.extend(rows);
        let at = cursor.or(self.rows.first().copied()).unwrap_or(0);
        (self.anchor, self.cursor) = (at, at);
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn clear(&mut self) {
        self.rows.clear();
        (self.anchor, self.cursor) = (0, 0);
    }

    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.rows.iter().copied()
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn single(&self) -> Option<usize> {
        self.rows.first().copied().filter(|_| self.rows.len() == 1)
    }

    /// Take over the clicks of the user.
    pub fn apply<A>(&mut self, ui: &egui::Ui, out: &Outcome<A>) {
        if let Some(row) = out.clicked {
            // Also takes the keyboard away from the filter box.
            ui.memory_mut(|m| m.stop_text_input());
            self.click(row, ui.input(|i| i.modifiers));
        }
        if let Some(row) = out.on {
            self.include(row);
        }
    }

    /// Everything with Ctrl+A, nothing with Escape, and moving with the arrows or by typing the
    /// start of a name.
    pub fn keys<'a>(&mut self, ctx: &egui::Context, count: usize, name: impl Fn(usize) -> &'a str) {
        use egui::{Key, Modifiers};
        let key = |modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        if key(Modifiers::COMMAND, Key::A) {
            self.rows = (0..count).collect();
        }
        if key(Modifiers::NONE, Key::Escape) {
            self.clear();
        }
        let Some(last) = count.checked_sub(1) else {
            return;
        };
        let mut to = None;
        let from = self.cursor;
        for (pressed, row) in [
            // The first press selects the row that the next ones start from.
            (Key::ArrowDown, if self.rows.is_empty() { from } else { from + 1 }),
            (Key::ArrowUp, from.saturating_sub(1)),
            (Key::PageDown, from + PAGE),
            (Key::PageUp, from.saturating_sub(PAGE)),
            (Key::Home, 0),
            (Key::End, last),
        ] {
            if key(Modifiers::NONE, pressed) {
                to = Some(row.min(last));
            }
        }
        let shift = ctx.input(|i| i.modifiers.shift);
        if let Some(row) = to {
            self.click(row, if shift { Modifiers::SHIFT } else { Modifiers::NONE });
            self.scroll_to = Some(row);
        }
        let (text, now) = ctx.input(|i| {
            let text = |e: &egui::Event| match e {
                egui::Event::Text(text) if !i.modifiers.command && !i.modifiers.alt => Some(text.to_lowercase()),
                _ => None,
            };
            (i.events.iter().filter_map(text).collect::<String>(), i.time)
        });
        if text.is_empty() {
            return;
        }
        if now - self.typed.1 > TYPING {
            self.typed.0.clear();
        }
        self.typed.0.push_str(&text);
        self.typed.1 = now;
        // One letter again and again walks through the names that start with it.
        let start = &self.typed.0;
        let first = start.chars().next().unwrap_or_default();
        let repeated = start.chars().all(|c| c == first);
        let wanted = if repeated { first.to_string() } else { start.clone() };
        let skip = usize::from(repeated && !self.rows.is_empty());
        let found = (0..count)
            .map(|n| (self.cursor + skip + n) % count)
            .find(|&row| name(row).to_lowercase().starts_with(&wanted));
        if let Some(row) = found {
            self.only(row);
            self.scroll_to = Some(row);
        }
    }
}

/// What a row shows. The first text stands next to the icon.
pub struct Line {
    pub icon: (&'static str, Color32),
    pub locked: bool,
    pub texts: Vec<String>,
}

pub struct Table<'a> {
    pub id: &'static str,
    /// Titles and widths. The first column gets the space that the others leave.
    pub columns: &'a [(&'static str, f32)],
    /// The more important columns, for a narrow window.
    pub narrow: &'a [usize],
    /// Column, and whether it is reversed.
    pub sort: (usize, bool),
    pub rows: usize,
    pub scroll_to: Option<usize>,
}

/// What the user did with the table.
pub struct Outcome<A> {
    pub clicked: Option<usize>,
    pub opened: Option<usize>,
    /// The row that a menu was opened on, or a drag was started on.
    pub on: Option<usize>,
    pub dragged: bool,
    pub sort: Option<usize>,
    pub action: Option<A>,
}

impl Table<'_> {
    pub fn show<A>(
        self,
        ui: &mut egui::Ui,
        selection: &Selection,
        line: impl Fn(usize) -> Line,
        menu: impl Fn(&mut egui::Ui) -> Option<A>,
    ) -> Outcome<A> {
        let mut out = Outcome { clicked: None, opened: None, on: None, dragged: false, sort: None, action: None };
        let sense = if cfg!(windows) {
            egui::Sense::click_and_drag()
        } else {
            egui::Sense::click()
        };
        ui.style_mut().interaction.selectable_labels = false;
        // Lines between the columns only show up under the mouse.
        ui.visuals_mut().widgets.noninteractive.bg_stroke = Stroke::NONE;
        ui.spacing_mut().item_spacing = egui::vec2(10.0, 1.0);
        let p = theme::palette(ui);
        let all: Vec<usize> = (0..self.columns.len()).collect();
        let shown = if ui.available_width() < 860.0 { self.narrow } else { &all };
        let widths_id = egui::Id::new((self.id, "column widths", shown.len()));
        let others: f32 = ui
            .data(|d| d.get_temp::<Vec<f32>>(widths_id))
            .unwrap_or_else(|| shown.iter().map(|&c| self.columns[c].1).collect())[1..]
            .iter()
            .sum();
        let spacing = ui.spacing();
        let gaps = spacing.item_spacing.x * (shown.len() - 1) as f32 + spacing.scroll.allocated_width();
        let name_width = (ui.available_width() - others - gaps - 1.0).max(180.0);
        ScrollArea::horizontal().id_salt(self.id).auto_shrink([false; 2]).show(ui, |ui| {
            let mut table = TableBuilder::new(ui)
                .id_salt((self.id, shown.len()))
                .striped(false)
                .resizable(true)
                .sense(sense)
                .drag_to_scroll(false)
                .auto_shrink([false; 2])
                .cell_layout(Layout::left_to_right(Align::Center))
                .column(Column::exact(name_width).resizable(false));
            for &column in &shown[1..] {
                table = table.column(Column::initial(self.columns[column].1).at_least(40.0).clip(true));
            }
            if let Some(row) = self.scroll_to {
                table = table.scroll_to_row(row, None);
            }
            table
                .header(30.0, |mut header| {
                    for &column in shown {
                        let arrow = match self.sort {
                            (c, false) if c == column => icon::CARET_UP,
                            (c, true) if c == column => icon::CARET_DOWN,
                            _ => "",
                        };
                        header.col(|ui| {
                            let title = theme::muted(ui, format!("{} {arrow}", self.columns[column].0));
                            if ui.add(egui::Button::new(title).frame(false)).clicked() {
                                out.sort = Some(column);
                            }
                        });
                    }
                })
                .body(|mut body| {
                    let widths = body.widths().to_vec();
                    body.ui_mut().data_mut(|d| d.insert_temp(widths_id, widths));
                    body.rows(30.0, self.rows, |mut row| {
                        let index = row.index();
                        let selected = selection.rows.contains(&index);
                        row.set_selected(selected);
                        let line = line(index);
                        for &column in shown {
                            row.col(|ui| {
                                if column == 0 {
                                    ui.add_space(4.0);
                                    theme::show_icon(ui, line.icon.0, 18.0, line.icon.1, true);
                                    if line.locked {
                                        theme::show_icon(ui, icon::LOCK_SIMPLE, 13.0, p.warn, true);
                                    }
                                }
                                let color = if column == 0 || selected { p.text } else { p.muted };
                                ui.add(egui::Label::new(RichText::new(&line.texts[column]).color(color)).truncate());
                            });
                        }
                        let response = row.response();
                        if response.clicked() {
                            out.clicked = Some(index);
                        }
                        if response.double_clicked() {
                            out.opened = Some(index);
                        }
                        if response.secondary_clicked() {
                            out.on = Some(index);
                        }
                        if response.drag_started_by(egui::PointerButton::Primary) {
                            out.on = Some(index);
                            out.dragged = true;
                        }
                        response.context_menu(|ui| {
                            if let Some(action) = menu(ui) {
                                out.action = Some(action);
                            }
                        });
                    });
                });
        });
        out
    }
}

/// The next order after a click on the title of a column.
pub fn sort_by((current, reversed): (usize, bool), column: usize) -> (usize, bool) {
    (column, column == current && !reversed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Key, Modifiers};

    fn selected(s: &Selection) -> Vec<usize> {
        s.iter().collect()
    }

    #[test]
    fn clicks_select_like_in_explorer() {
        let mut s = Selection::default();
        let (none, ctrl, shift) = (Modifiers::NONE, Modifiers::COMMAND, Modifiers::SHIFT);
        s.click(2, none);
        s.click(5, shift);
        assert_eq!(selected(&s), [2, 3, 4, 5]);
        s.click(1, shift);
        assert_eq!(selected(&s), [1, 2]);
        s.click(7, ctrl);
        s.click(1, ctrl);
        assert_eq!(selected(&s), [2, 7]);
        s.include(7);
        assert_eq!(selected(&s), [2, 7]);
        s.include(9);
        assert_eq!(selected(&s), [9]);
        s.click(9, none);
        assert_eq!(selected(&s), [9]);
    }

    #[test]
    fn keys_move_the_selection() {
        let ctx = egui::Context::default();
        let names = ["apple", "Banana", "berry", "cherry"];
        let mut s = Selection::default();
        let mut time = 0.0;
        let mut send = |s: &mut Selection, events: Vec<egui::Event>, modifiers| {
            time += 0.1;
            let input = egui::RawInput { time: Some(time), events, modifiers, ..Default::default() };
            let _ = ctx.run(input, |ctx| s.keys(ctx, names.len(), |row| names[row]));
            selected(s)
        };
        let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        let none = Modifiers::NONE;
        assert_eq!(send(&mut s, vec![key(Key::ArrowDown, none)], none), [0]);
        assert_eq!(send(&mut s, vec![key(Key::ArrowDown, none)], none), [1]);
        let shift = Modifiers::SHIFT;
        assert_eq!(send(&mut s, vec![key(Key::ArrowDown, shift)], shift), [1, 2]);
        assert_eq!(send(&mut s, vec![key(Key::End, none)], none), [3]);
        assert_eq!(send(&mut s, vec![key(Key::ArrowDown, none)], none), [3]);
        assert_eq!(send(&mut s, vec![key(Key::Home, none)], none), [0]);
        let text = |t: &str| vec![egui::Event::Text(t.to_owned())];
        assert_eq!(send(&mut s, text("b"), none), [1]);
        assert_eq!(send(&mut s, text("b"), none), [2]);
        assert_eq!(send(&mut s, vec![], none), [2]);
        for _ in 0..12 {
            send(&mut s, vec![], none);
        }
        assert_eq!(send(&mut s, text("b"), none), [1]);
        assert_eq!(send(&mut s, text("e"), none), [2]);
        assert_eq!(send(&mut s, vec![key(Key::Escape, none)], none), [0; 0]);
    }
}
