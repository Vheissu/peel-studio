//! Searchable sources for the rack, Piano Roll and Playlist paint tool.

use std::sync::Arc;

use peel_document::{ClipContent, Id, PALETTE, Pattern, Project};
use peel_session::Session;
use peel_ui::{Align, Id as W, MenuItem, NamedKey, Rect, Ui, icons};

use crate::patterns;
use crate::search::{self, Search};
use crate::studio::Studio;
use crate::util::{COLOR_NAMES, col, format_bars};

/// The pattern being edited, with its menu and a new-pattern button; sits
/// in the dock header beside the Channels and Piano roll editors.
pub fn button(ui: &mut Ui, row: &mut Rect, studio: &mut Studio, width: f32) {
    let t = ui.theme.clone();
    let pid = studio.current_pattern();
    let Some(pat) = studio.session.project().pattern(pid).cloned() else {
        return;
    };
    let r = row.cut_left(width);
    let id = W::new("pattern-picker");
    let resp = ui.interact_button(id, r, "Pattern");
    ui.describe_node(id, peel_ui::Semantics::patch().value(pat.name.as_str()));
    let hot = ui.animate_bool(id, resp.hovered);
    ui.scene
        .rect(r, t.radius_m, t.control.mix(t.control_hover, hot));
    ui.focus_ring(id, r, t.radius_m);
    // Narrow docks show only the swatch and caret; the name stays in the
    // tooltip and the accessible value.
    let compact = width < 80.0;
    let mut inner = r.shrink2(if compact { 8.0 } else { 10.0 }, 0.0);
    let sw = inner.cut_left(12.0);
    ui.scene.rect(
        Rect::from_center(sw.center(), 10.0, 10.0),
        1.0,
        col(pat.color),
    );
    let caret = inner.cut_right(if compact { 12.0 } else { 16.0 });
    ui.icon(caret, icons::CARET_DOWN, 13.0, t.text_dim);
    if compact {
        ui.tooltip(&resp, &format!("Pattern being edited: {}", pat.name));
    } else {
        inner.cut_left(8.0);
        let name = ui.fit_text(&pat.name, t.label, inner.w);
        ui.text(inner, &name, t.label, t.text, Align::Start);
        ui.tooltip(&resp, "Pattern being edited");
    }
    if resp.clicked {
        open(ui, &studio.session);
    }
    if resp.hovered {
        ui.set_cursor(peel_ui::CursorIcon::Pointer);
    }
    row.cut_left(if compact { 4.0 } else { 8.0 });
    let add = ui.icon_button(
        W::new("pattern-add"),
        row.cut_left(30.0),
        icons::PLUS,
        false,
        None,
    );
    ui.tooltip(&add, "New pattern");
    if add.clicked {
        patterns::add(&mut studio.session, None);
    }
}

const ROW: f32 = 42.0;

#[derive(Default)]
struct Picker {
    project: Id,
    revision: Option<u64>,
    entries: Vec<Entry>,
    search: Search,
    filter: usize,
    target: Id,
    anchor: Rect,
}

struct Entry {
    names: String,
    terms: String,
    count: usize,
}

impl Picker {
    /// Editing the query, scrolling or playing the song doesn't require
    /// another pass over all notes and clips.
    fn refresh(&mut self, p: &Project) {
        if self.revision == Some(p.revision) {
            return;
        }
        let counts = patterns::usage(p);
        self.entries = p
            .patterns
            .iter()
            .map(|pat| {
                let used = patterns::channels(pat);
                let names = p
                    .channels
                    .iter()
                    .filter(|c| used.contains(&c.id))
                    .map(|c| c.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                Entry {
                    terms: format!("{} {names}", pat.name).to_lowercase(),
                    names,
                    count: counts.get(&pat.id).copied().unwrap_or(0),
                }
            })
            .collect();
        self.revision = Some(p.revision);
    }
}

pub fn open(ui: &mut Ui, s: &Session) {
    let mut state = Picker {
        project: s.project().id,
        ..Default::default()
    };
    let current = s.selected_pattern();
    if let Some(i) = s.project().patterns.iter().position(|p| p.id == current) {
        state.search.select(i);
    }
    *ui.state::<Picker>(W::new("pattern-list-state")) = state;
    ui.open_popup(W::new("pattern-list"), panel(ui, s.project()));
    ui.focus_text_edit(W::new("pattern-search"), false);
}

fn panel(ui: &Ui, p: &Project) -> Rect {
    let rows = p.patterns.len().clamp(3, 9);
    search::panel(ui, 530.0, 56.0 + ROW * rows as f32)
}

#[derive(Clone, Copy)]
enum Action {
    New,
    Select(Id),
    Popup(W, Id, Rect),
}

pub fn draw(ui: &mut Ui, studio: &mut Studio) {
    let s = &mut studio.session;
    let list = W::new("pattern-list");
    let field = W::new("pattern-search");
    if !ui.is_popup_open(list) && ui.has_focus(field) {
        ui.clear_focus();
    }
    let rename = W::new("rename-pattern");
    if !ui.is_popup_open(rename) && ui.has_focus(rename.with("field")) {
        ui.clear_focus();
    }
    if !ui.any_popup() {
        return;
    }
    let state_id = W::new("pattern-list-state");
    let manage = W::new("pattern-actions");
    let uses = W::new("pattern-uses");
    let colour = W::new("pattern-colour");
    let delete = W::new("pattern-delete");
    if ![list, manage, uses, rename, colour, delete]
        .iter()
        .any(|&id| ui.is_popup_open(id))
    {
        return;
    }
    let mut state = std::mem::take(ui.state::<Picker>(state_id));
    if state.project != s.project().id || ui.input.take_named(NamedKey::Escape) {
        ui.clear_focus();
        ui.close_popup();
        return;
    }
    if ui.is_popup_open(list) {
        if let Some(action) = list_panel(ui, s, &mut state) {
            ui.clear_focus();
            ui.close_popup();
            match action {
                Action::Select(id) => s.select_pattern(id),
                Action::New => patterns::add(s, None),
                Action::Popup(popup, id, r) => {
                    state.target = id;
                    state.anchor = r;
                    ui.open_popup(popup, r);
                }
            }
        }
    } else if s.project().pattern(state.target).is_none() {
        ui.clear_focus();
        ui.close_popup();
    } else if ui.is_popup_open(uses) {
        find_clips(ui, studio, state.target, state.anchor);
    } else {
        edit(ui, studio, state.target, state.anchor);
    }
    *ui.state::<Picker>(state_id) = state;
}

fn list_panel(ui: &mut Ui, s: &Session, state: &mut Picker) -> Option<Action> {
    let t = ui.theme.clone();
    let p = s.project();
    let mut action = None;
    let current = s.selected_pattern();
    let id = W::new("pattern-list");
    let field = W::new("pattern-search");
    ui.popup_panel(id, panel(ui, p), |ui, bounds| {
        let mut body = bounds.shrink(10.0);
        let mut head = body.cut_top(28.0);
        body.cut_top(8.0);
        let add = head.cut_right(56.0);
        head.cut_right(10.0);
        let filter = head.cut_right(168.0);
        head.cut_right(10.0);
        let enter = state
            .search
            .field(ui, field, head, "Search patterns or channels");
        if ui.segmented(
            W::new("pattern-filter"),
            filter,
            &["All", "In use", "Unused"],
            &mut state.filter,
        ) {
            state.search.select(0);
            ui.focus_text_edit(field, false);
        }
        if ui.button(W::new("pattern-new"), add, "New").clicked {
            action = Some(Action::New);
        }
        let query = state.search.query.trim().to_lowercase();
        state.refresh(p);
        let results: Vec<_> = p
            .patterns
            .iter()
            .zip(&state.entries)
            .filter(|(_, entry)| {
                let allowed = match state.filter {
                    1 => entry.count > 0,
                    2 => entry.count == 0,
                    _ => true,
                };
                allowed
                    && query
                        .split_whitespace()
                        .all(|word| entry.terms.contains(word))
            })
            .collect();
        ui.scene.rect(body, t.radius_m, t.panel);
        if results.is_empty() {
            ui.text(
                body.shrink(10.0).cut_top(20.0),
                "No matching patterns",
                t.body,
                t.text_dim,
                Align::Start,
            );
        }
        let range = state
            .search
            .visible(ui, id.with("scroll"), body, results.len(), ROW);
        if enter && let Some((pat, _)) = results.get(state.search.cursor) {
            action = Some(Action::Select(pat.id));
        }
        ui.with_clip(body, |ui| {
            for i in range {
                let (pat, entry) = results[i];
                let row = state.search.row(body, i, ROW);
                if let Some(clicked) =
                    pattern_row(ui, row, p, pat, entry, current, i == state.search.cursor)
                {
                    action = Some(clicked);
                }
            }
        });
    });
    action
}

fn pattern_row(
    ui: &mut Ui,
    row: Rect,
    p: &Project,
    pat: &Pattern,
    entry: &Entry,
    current: Id,
    selected: bool,
) -> Option<Action> {
    let t = ui.theme.clone();
    let Entry { names, count, .. } = entry;
    let mut action = None;
    let mut cells = row.shrink2(6.0, 5.0);
    let dots = cells.cut_right(28.0).shrink2(0.0, 3.0);
    let usage = cells.cut_right(68.0).shrink2(1.0, 3.0);
    let length = format_bars(pat.length, p.time_signature);
    let name = format!("{} · {} · {}", pat.name, names, length);
    let pick = ui.interact_button(W::new(("pattern-row", pat.id)), cells, &name);
    if selected || pick.hovered {
        ui.scene.rect(
            row,
            0.0,
            if selected {
                t.control_active
            } else {
                t.control
            },
        );
    }
    if pick.clicked {
        action = Some(Action::Select(pat.id));
    }
    if pick.secondary_clicked {
        action = Some(Action::Popup(W::new("pattern-actions"), pat.id, dots));
    }
    ui.focus_ring(pick.id, cells, t.radius_s);
    ui.scene
        .rect(cells.cut_left(4.0), t.radius_s, col(pat.color));
    cells.cut_left(10.0);
    let len = cells.cut_right(62.0);
    ui.text(len, &length, t.caption, t.text_dim, Align::Center);
    let preview = cells.cut_right(132.0).shrink2(0.0, 1.0);
    thumbnail(ui, preview, p, pat);
    cells.cut_right(12.0);
    let title = ui.fit_text(&pat.name, t.heading, cells.w);
    let colour = if pat.id == current { t.accent } else { t.text };
    ui.text(cells.cut_top(17.0), &title, t.heading, colour, Align::Start);
    let detail = if names.is_empty() {
        "Empty"
    } else {
        names.as_str()
    };
    let detail = ui.fit_text(detail, t.caption, cells.w);
    ui.text(cells, &detail, t.caption, t.text_dim, Align::Start);
    if *count == 0 {
        ui.text(usage, "Unused", t.caption, t.text_faint, Align::Center);
    } else {
        let label = clip_count(*count);
        let show = ui.interact_button(
            W::new(("pattern-find", pat.id)),
            usage,
            &format!("Find {label} for {}", pat.name),
        );
        if show.hovered {
            ui.scene.rect(usage, t.radius_m, t.control_hover);
        }
        let shown = ui.fit_text(&label, t.body, usage.w - 18.0);
        ui.text(
            usage.shrink2(6.0, 0.0),
            &shown,
            t.body,
            t.text,
            Align::Start,
        );
        ui.icon(
            usage.shrink2(4.0, 0.0).cut_right(12.0),
            icons::CARET_RIGHT,
            12.0,
            t.text_dim,
        );
        ui.focus_ring(show.id, usage, t.radius_m);
        if show.clicked {
            action = Some(Action::Popup(W::new("pattern-uses"), pat.id, usage));
        }
    }
    let more = ui.icon_button(
        W::new(("pattern-more", pat.id)),
        dots,
        icons::DOTS,
        false,
        None,
    );
    ui.name(&more, &format!("Edit {}", pat.name));
    if more.clicked {
        action = Some(Action::Popup(W::new("pattern-actions"), pat.id, dots));
    }

    action
}

fn thumbnail(ui: &mut Ui, rect: Rect, p: &Project, pt: &Pattern) {
    let t = ui.theme.clone();
    ui.scene.rect(rect, t.radius_s, t.well);
    let area = rect.shrink(3.0);
    let width = area.w / pt.length.as_f64() as f32;
    let bar = width * p.time_signature.bar_length().as_f64() as f32;
    if bar > 5.0 {
        let mut x = area.x + bar;
        while x < area.right() {
            ui.scene.vline(x, rect.y, rect.bottom(), t.grid_bar);
            x += bar;
        }
    }
    let rows = crate::pattern_preview::Rows::new(p, pt);
    let h = rows.height(area.h);
    let ink = col(pt.color);
    ui.with_clip(rect, |ui| {
        for note in pt.notes.iter().filter(|n| n.start < pt.length) {
            let x = area.x + note.start.as_f64() as f32 * width;
            let w = (note.length.as_f64() as f32 * width - 0.5).max(1.5);
            let y = area.y + rows.y(note) * area.h - h * 0.5;
            let alpha = if note.muted {
                0.2
            } else {
                0.45 + 0.55 * note.velocity
            };
            ui.scene.rect(Rect { x, y, w, h }, 0.0, ink.alpha(alpha));
        }
        if pt.notes.is_empty()
            && let Some(lane) = pt.controllers.first()
        {
            ui.text(
                area,
                &crate::note_expr::controller_name(lane.number),
                t.caption,
                ink,
                Align::Center,
            );
        }
    });
}

fn clip_count(count: usize) -> String {
    if count == 1 {
        "1 clip".into()
    } else {
        format!("{count} clips")
    }
}

fn find_clips(ui: &mut Ui, studio: &mut Studio, source: Id, anchor: Rect) {
    let s = &mut studio.session;
    let p = s.project();
    let uses: Vec<_> = p
        .arrangements
        .iter()
        .filter_map(|arr| {
            let count = arr
                .clips
                .iter()
                .filter(|c| c.content == ClipContent::Pattern { pattern: source })
                .count();
            (count > 0).then(|| {
                (
                    arr.id,
                    MenuItem::new(&arr.name)
                        .shortcut(clip_count(count))
                        .checked(arr.id == p.active_arrangement),
                )
            })
        })
        .collect();
    let id = W::new("pattern-uses");
    let target = if uses.is_empty() {
        ui.close_popup();
        return;
    } else if uses.len() == 1 && uses[0].0 == p.active_arrangement {
        ui.close_popup();
        p.active_arrangement
    } else {
        let (ids, items): (Vec<_>, Vec<_>) = uses.into_iter().unzip();
        let Some(i) = ui.menu(id, Ui::below(anchor), &items) else {
            return;
        };
        ids[i]
    };
    if target != p.active_arrangement {
        s.doc
            .edit("Switch arrangement", |p| p.active_arrangement = target);
    }
    s.select_pattern(source);
    patterns::select_clips(s, &mut studio.ws, source);
    if let Some(h) = studio.ws.mixer_restore_h.take() {
        studio.ws.dock_h = h;
    }
}

fn edit(ui: &mut Ui, studio: &mut Studio, pid: Id, anchor: Rect) {
    let s = &mut studio.session;
    let p = s.project();
    let Some(index) = p.patterns.iter().position(|p| p.id == pid) else {
        return;
    };
    let pt = &p.patterns[index];
    let menu = W::new("pattern-actions");
    let rename = W::new("rename-pattern");
    let colour = W::new("pattern-colour");
    let delete = W::new("pattern-delete");
    if ui.is_popup_open(menu) {
        let actions = [
            MenuItem::new("Duplicate pattern"),
            MenuItem::new("Rename pattern…"),
            MenuItem::new("Colour…").swatch(col(pt.color)),
            MenuItem::Separator,
            MenuItem::new("Move up").enabled(index > 0),
            MenuItem::new("Move down").enabled(index + 1 < p.patterns.len()),
            MenuItem::Separator,
            MenuItem::new("Delete pattern…")
                .enabled(p.patterns.len() > 1 && !s.pattern_recording_active()),
        ];
        match ui.menu(menu, Ui::below(anchor), &actions) {
            Some(0) => patterns::add(s, Some(pid)),
            Some(1) => crate::rename::open(ui, rename, anchor, &pt.name),
            Some(2) => ui.open_popup(colour, anchor),
            Some(i @ (4 | 5)) => {
                let to = if i == 4 { index - 1 } else { index + 1 };
                s.doc.edit("Move pattern", |p| p.patterns.swap(index, to));
            }
            Some(7) => ui.open_popup(delete, anchor),
            _ => {}
        }
    } else if let Some(name) = crate::rename::show(ui, rename) {
        if name != pt.name {
            s.doc.edit("Rename pattern", |p| {
                Arc::make_mut(&mut p.patterns[index]).name = name
            });
        }
    } else if ui.is_popup_open(colour) {
        let items = PALETTE
            .iter()
            .zip(COLOR_NAMES)
            .map(|(&color, name)| {
                MenuItem::new(name)
                    .swatch(col(color))
                    .checked(pt.color == color)
            })
            .collect::<Vec<_>>();
        if let Some(i) = ui.menu(colour, Ui::below(anchor), &items)
            && pt.color != PALETTE[i]
        {
            s.doc.edit("Change pattern colour", |p| {
                Arc::make_mut(&mut p.patterns[index]).color = PALETTE[i]
            });
        }
    } else if ui.is_popup_open(delete) {
        let count = p.pattern_usage(pid);
        let msg = match count {
            0 => "This pattern has no clips.".to_string(),
            _ => format!(
                "This removes {} across all arrangements.",
                clip_count(count)
            ),
        };
        let t = ui.theme.clone();
        let mut confirm = false;
        ui.popup_panel(delete, search::panel(ui, 360.0, 118.0), |ui, r| {
            let mut body = r.shrink(14.0);
            let label = ui.fit_text(&format!("Delete “{}”?", pt.name), t.heading, body.w);
            ui.text(body.cut_top(22.0), &label, t.heading, t.text, Align::Start);
            ui.text(body.cut_top(22.0), &msg, t.body, t.text_dim, Align::Start);
            let mut row = body.cut_bottom(26.0);
            let remove = row.cut_right(80.0);
            row.cut_right(6.0);
            if ui
                .button(delete.with("cancel"), row.cut_right(80.0), "Cancel")
                .clicked
            {
                ui.close_popup();
            }
            confirm = ui.button(delete.with("confirm"), remove, "Delete").clicked;
        });
        if confirm {
            patterns::remove(s, &mut studio.ws, pid);
            ui.close_popup();
        }
    }
}
