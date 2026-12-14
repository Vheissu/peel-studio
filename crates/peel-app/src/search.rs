//! Search and keyboard navigation shared by the workspace pickers.

use std::ops::Range;

use peel_ui::{Align, Id as W, NamedKey, Rect, Ui, icons, vec2};

#[derive(Default)]
pub struct Search {
    pub query: String,
    pub cursor: usize,
    scroll: f32,
    reveal: bool,
    delta: isize,
}

impl Search {
    pub fn select(&mut self, row: usize) {
        self.cursor = row;
        self.reveal = true;
    }

    /// Take list navigation before the text editor consumes the keys. An
    /// outside press or Tab also commits a text field, but never a result.
    pub fn field(&mut self, ui: &mut Ui, id: W, r: Rect, hint: &str) -> bool {
        let mut field = r;
        ui.icon(field.cut_left(26.0), icons::SEARCH, 16.0, ui.theme.text_dim);
        if !ui.text_focus() && ui.kb_focus().is_none() && !ui.input.down[0] {
            ui.focus_text_edit(id, false);
        }
        let editing = ui.has_focus(id);
        let enter = editing && ui.input.take_named(NamedKey::Enter);
        self.delta = if !editing {
            0
        } else if ui.input.take_named(NamedKey::ArrowUp) {
            -1
        } else if ui.input.take_named(NamedKey::ArrowDown) {
            1
        } else if ui.input.take_named(NamedKey::PageUp) {
            -8
        } else if ui.input.take_named(NamedKey::PageDown) {
            8
        } else {
            0
        };
        let old = self.query.clone();
        ui.with_clip(field, |ui| {
            ui.text_edit(id, field, &mut self.query, hint);
        });
        if ui.has_focus(id) && self.query.is_empty() {
            ui.text(
                field.shrink2(12.0, 0.0),
                hint,
                ui.theme.body,
                ui.theme.text_faint,
                Align::Start,
            );
        }
        if self.query != old {
            self.select(0);
        }
        enter
    }

    /// Reveal only on navigation, so a wheel scroll can leave the current
    /// result behind. Only visible rows need widgets and previews.
    pub fn visible(&mut self, ui: &mut Ui, id: W, r: Rect, len: usize, row_h: f32) -> Range<usize> {
        if self.delta != 0 {
            self.select(self.cursor.saturating_add_signed(self.delta));
        }
        self.cursor = self.cursor.min(len.saturating_sub(1));
        if std::mem::take(&mut self.reveal) {
            let top = self.cursor as f32 * row_h;
            self.scroll = self.scroll.min(top).max(top + row_h - r.h);
        }
        let mut offset = vec2(0.0, self.scroll);
        ui.scroll_area(id, r, vec2(r.w, len as f32 * row_h), &mut offset);
        self.scroll = offset.y;
        let first = (self.scroll / row_h).floor() as usize;
        let end = ((self.scroll + r.h) / row_h).ceil() as usize;
        first..end.min(len)
    }

    pub fn row(&self, r: Rect, i: usize, height: f32) -> Rect {
        Rect {
            x: r.x,
            y: r.y + i as f32 * height - self.scroll,
            w: r.w - 8.0,
            h: height,
        }
    }
}

/// A short list stays near the top of the workspace. The search field
/// doesn't move as the query narrows the list.
pub fn panel(ui: &Ui, width: f32, height: f32) -> Rect {
    let screen = ui.screen();
    let w = width.min(screen.w - 16.0);
    let h = height.min(screen.h - 24.0);
    Rect {
        x: (screen.center().x - w * 0.5).round(),
        y: screen.y + ((screen.h - h) * 0.32).round(),
        w,
        h,
    }
}
