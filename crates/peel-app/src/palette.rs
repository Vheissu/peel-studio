//! Find an existing command or jump to a project item by name.

use peel_document::{Id, Time, TimeSignature};
use peel_session::PlayMode;
use peel_ui::{Align, Color, Id as W, MenuEntry, NamedKey, Rect, Semantics, Ui, icons};

use crate::menus::{self, Command};
use crate::search::{self, Search};
use crate::studio::Studio;
use crate::util::{col, format_bars, format_position};
use crate::workspace::DockTab;

const ROW: f32 = 31.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Target {
    Menu(u32),
    Pattern(Id),
    Channel(Id),
    Instrument(Id),
    Track(Id),
    Insert(Id, Id),
    Marker(Id),
    Position(Time),
}

struct ResultRow {
    label: String,
    scope: String,
    detail: String,
    target: Target,
    colour: Option<Color>,
    enabled: bool,
    checked: Option<bool>,
}

impl ResultRow {
    fn project(label: &str, scope: &str, detail: &str, target: Target, colour: Color) -> Self {
        Self {
            label: label.into(),
            scope: scope.into(),
            detail: detail.into(),
            target,
            colour: Some(colour),
            enabled: true,
            checked: None,
        }
    }

    /// A full name outranks a prefix, then a match inside a name. Words
    /// can also narrow by scope and destination, e.g. "reverb piano".
    fn rank(&self, query: &str) -> Option<u8> {
        let name = self.label.trim_end_matches('…').to_lowercase();
        let terms = format!("{name} {} {}", self.scope, self.detail).to_lowercase();
        if !query.split_whitespace().all(|word| terms.contains(word)) {
            return None;
        }
        Some(if name == query {
            0
        } else if name.starts_with(query) {
            1
        } else if name.contains(query) {
            2
        } else {
            3
        })
    }
}

/// Parse the one-based bar.beat.subdivision readout. Bare numbers are
/// searchable names (808, for example), so a jump starts with "bar ".
fn position(query: &str, sig: TimeSignature) -> Option<Time> {
    let mut fields = query.strip_prefix("bar ")?.trim().split('.');
    let bar = fields.next()?.parse::<u16>().ok()?.checked_sub(1)?;
    let beat = fields
        .next()
        .unwrap_or("1")
        .parse::<u8>()
        .ok()?
        .checked_sub(1)?;
    let sub = fields
        .next()
        .unwrap_or("1")
        .parse::<u8>()
        .ok()?
        .checked_sub(1)?;
    if fields.next().is_some() || beat >= sig.numerator || sub >= 4 {
        return None;
    }
    Some(
        sig.bar_length().mul_int(i64::from(bar))
            + sig.beat_length().mul_int(i64::from(beat))
            + sig.beat_length().div_int(4).mul_int(i64::from(sub)),
    )
}

/// Read live labels, bindings, toggles and enabled states from the same
/// menus the platform uses. Skip the palette's own entry.
fn commands(menu: &peel_ui::Menu, rows: &mut Vec<ResultRow>) {
    for entry in &menu.entries {
        match entry {
            MenuEntry::Command(c) if c.id != Command::Palette.id() => {
                rows.push(ResultRow {
                    label: c.label.clone(),
                    scope: menu.title.clone(),
                    detail: c.shortcut.map(|s| s.label()).unwrap_or_default(),
                    target: Target::Menu(c.id),
                    colour: None,
                    enabled: c.enabled,
                    checked: c.checked,
                });
            }
            MenuEntry::Submenu {
                menu,
                enabled: true,
                ..
            } => commands(menu, rows),
            _ => {}
        }
    }
}

fn project_items(studio: &Studio, rows: &mut Vec<ResultRow>) {
    let p = studio.session.project();
    for pat in &p.patterns {
        rows.push(ResultRow::project(
            &pat.name,
            "Pattern",
            &format_bars(pat.length, p.time_signature),
            Target::Pattern(pat.id),
            col(pat.color),
        ));
    }
    for channel in &p.channels {
        let device = &channel.device;
        let name =
            peel_devices::descriptor(&device.type_id).map_or(device.type_id.as_str(), |d| d.name);
        rows.push(ResultRow::project(
            &channel.name,
            "Channel",
            name,
            Target::Channel(channel.id),
            col(channel.color),
        ));
        rows.push(ResultRow::project(
            name,
            "Instrument",
            &channel.name,
            Target::Instrument(channel.id),
            col(channel.color),
        ));
    }
    for track in &p.mixer.tracks {
        rows.push(ResultRow::project(
            &track.name,
            "Mixer",
            "",
            Target::Track(track.id),
            col(track.color),
        ));
        for (i, effect) in track.inserts.iter().enumerate() {
            let name = peel_devices::descriptor(&effect.type_id)
                .map_or(effect.type_id.as_str(), |d| d.name);
            let label = format!("{} · {}", track.name, i + 1);
            rows.push(ResultRow::project(
                name,
                "Effect",
                &label,
                Target::Insert(track.id, effect.id),
                col(track.color),
            ));
        }
    }
    for marker in &p.arrangement().markers {
        rows.push(ResultRow::project(
            &marker.name,
            "Marker",
            &format_position(marker.position.as_f64(), p.time_signature),
            Target::Marker(marker.id),
            Color::WHITE,
        ));
    }
}

fn results(studio: &Studio, query: &str, scope: usize) -> Vec<ResultRow> {
    let query = query.trim().to_lowercase();
    let mut rows = Vec::new();
    if scope != 2 {
        for menu in &menus::bar(studio, false).menus {
            commands(menu, &mut rows);
        }
    }
    if scope != 1 {
        project_items(studio, &mut rows);
    }
    if query.is_empty() {
        // Keep everyday editor actions ahead of project changes and files.
        let first = [
            Command::Patterns,
            Command::Dock(DockTab::PianoRoll),
            Command::Dock(DockTab::Rack),
            Command::Dock(DockTab::Mixer),
            Command::Dock(DockTab::Perform),
            Command::Audio,
            Command::ExportAudio,
            Command::Settings,
            Command::Keys,
        ]
        .map(|cmd| Target::Menu(cmd.id()));
        rows.sort_by_key(|row| {
            first
                .iter()
                .position(|&target| row.target == target)
                .unwrap_or(first.len())
        });
        return rows;
    }
    let mut ranked: Vec<_> = rows
        .into_iter()
        .filter_map(|row| row.rank(&query).map(|rank| (rank, row)))
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    let mut rows: Vec<_> = ranked.into_iter().map(|(_, row)| row).collect();
    let meter = studio.session.project().time_signature;
    if scope != 1
        && let Some(at) = position(&query, meter)
    {
        let pos = format_position(at.as_f64(), meter);
        rows.insert(
            0,
            ResultRow::project(
                &format!("Go to {pos}"),
                "Playlist",
                "",
                Target::Position(at),
                Color::WHITE,
            ),
        );
    }
    rows
}

#[derive(Default)]
struct State {
    search: Search,
    scope: usize,
    announced: Option<Target>,
}

fn bounds(ui: &Ui) -> Rect {
    search::panel(ui, 548.0, 56.0 + ROW * 10.0)
}

pub fn open(ui: &mut Ui) {
    let id = W::new("command-palette");
    *ui.state::<State>(id) = State::default();
    ui.open_popup(id, bounds(ui));
    ui.focus_text_edit(id.with("field"), false);
}

pub fn draw(ui: &mut Ui, studio: &mut Studio) {
    let id = W::new("command-palette");
    let field = id.with("field");
    if !ui.is_popup_open(id) {
        if ui.has_focus(field) {
            ui.clear_focus();
        }
        return;
    }
    if ui.input.take_named(NamedKey::Escape) {
        ui.clear_focus();
        ui.close_popup();
        return;
    }
    let mut state = std::mem::take(ui.state::<State>(id));
    let mut chosen = None;
    let t = ui.theme.clone();
    ui.popup_panel(id, bounds(ui), |ui, panel| {
        let mut body = panel.shrink(10.0);
        let mut head = body.cut_top(28.0);
        body.cut_top(8.0);
        let filter = head.cut_right(204.0);
        head.cut_right(10.0);
        let enter =
            state
                .search
                .field(ui, field, head, "Search commands, project or type “bar 12”");
        if ui.segmented(
            id.with("scope"),
            filter,
            &["All", "Commands", "Project"],
            &mut state.scope,
        ) {
            state.search.select(0);
            ui.focus_text_edit(field, false);
        }
        let rows = results(studio, &state.search.query, state.scope);
        let range = state
            .search
            .visible(ui, id.with("scroll"), body, rows.len(), ROW);
        ui.scene.rect(
            Rect {
                w: body.w - 8.0,
                ..body
            },
            t.radius_m,
            t.panel,
        );
        if let Some(current) = rows.get(state.search.cursor) {
            if state.announced != Some(current.target) {
                ui.announce(format!(
                    "{}, {}, {}",
                    current.label, current.scope, current.detail
                ));
                state.announced = Some(current.target);
            }
            if enter && current.enabled {
                chosen = Some(current.target);
            }
        } else {
            state.announced = None;
            ui.text(
                body.shrink(10.0).cut_top(20.0),
                "No matches",
                t.body,
                t.text_dim,
                Align::Start,
            );
        }
        ui.with_clip(body, |ui| {
            for i in range {
                let rect = state.search.row(body, i, ROW);
                if result_row(ui, rect, &rows[i], i == state.search.cursor) {
                    chosen = Some(rows[i].target);
                }
            }
        });
    });
    *ui.state::<State>(id) = state;
    if let Some(choice) = chosen {
        ui.close_popup();
        ui.clear_focus();
        run(ui, studio, choice);
    }
}

fn result_row(ui: &mut Ui, r: Rect, result: &ResultRow, selected: bool) -> bool {
    let t = ui.theme.clone();
    let id = W::new(("command-result", result.target));
    let label = format!("{} · {} {}", result.scope, result.label, result.detail);
    let resp = ui.interact_button(id, r, &label);
    ui.describe_node(
        id,
        Semantics::patch()
            .disabled(!result.enabled)
            .selected(selected),
    );
    if selected || resp.hovered {
        ui.scene.rect(
            r,
            0.0,
            if selected {
                t.control_active
            } else {
                t.control
            },
        );
    }
    let mut cells = r.shrink2(10.0, 0.0);
    let icon = cells.cut_left(18.0);
    if let Some(c) = result.colour {
        ui.scene
            .rect(Rect::from_center(icon.center(), 10.0, 10.0), t.radius_s, c);
    } else if let Some(on) = result.checked {
        ui.scene.circle(
            icon.center(),
            3.0,
            if on {
                t.accent
            } else {
                t.text_faint.alpha(0.45)
            },
        );
        ui.describe_node(id, Semantics::patch().toggled(on));
    } else {
        ui.icon(icon, icons::CARET_RIGHT, 13.0, t.text_faint);
    }
    cells.cut_left(6.0);
    let scope_r = cells.cut_left(100.0);
    let scope = ui.fit_text(&result.scope, t.caption, scope_r.w - 6.0);
    ui.text(scope_r, &scope, t.caption, t.text_dim, Align::Start);
    let detail = if result.enabled {
        &result.detail
    } else {
        "Unavailable"
    };
    let right = cells.cut_right(ui.measure(detail, t.caption).x.min(146.0) + 4.0);
    let detail = ui.fit_text(detail, t.caption, right.w);
    ui.text(right, &detail, t.caption, t.text_dim, Align::End);
    let name = ui.fit_text(&result.label, t.label, cells.w - 6.0);
    ui.text(
        cells,
        &name,
        t.label,
        if result.enabled { t.text } else { t.text_faint },
        Align::Start,
    );
    ui.focus_ring(id, r, t.radius_s);
    resp.clicked && result.enabled
}

fn run(ui: &mut Ui, studio: &mut Studio, target: Target) {
    if !matches!(target, Target::Menu(_)) {
        studio.close_editors();
    }
    let s = &mut studio.session;
    let ws = &mut studio.ws;
    match target {
        Target::Pattern(id) => {
            s.select_pattern(id);
            let tab = if ws.dock == DockTab::PianoRoll {
                ws.dock
            } else {
                DockTab::Rack
            };
            crate::layout::dock_tab(studio, tab, false);
        }
        Target::Channel(id) => {
            crate::rack::reveal(s, ws, id);
            crate::layout::dock_tab(studio, DockTab::Rack, false);
        }
        Target::Instrument(id) => crate::instrument_editor::open(s, ws, id),
        Target::Track(id) => {
            crate::mixer::reveal(s, ws, id);
            crate::layout::dock_tab(studio, DockTab::Mixer, false);
        }
        Target::Insert(track, id) => {
            crate::mixer::reveal(s, ws, track);
            ws.fx.open(track, id);
        }
        Target::Marker(id) => {
            if let Some(marker) = s
                .project()
                .arrangement()
                .markers
                .iter()
                .find(|m| m.id == id)
            {
                let at = marker.position;
                jump(studio, at);
            }
        }
        Target::Position(at) => jump(studio, at),
        Target::Menu(id) => {
            if let Some(cmd) = Command::from_id(id) {
                if matches!(cmd, Command::Dock(_) | Command::Patterns) {
                    studio.close_editors();
                }
                menus::run(ui, studio, cmd);
            }
        }
    }
}

fn jump(studio: &mut Studio, at: Time) {
    let s = &mut studio.session;
    s.set_mode(PlayMode::Song);
    s.seek(at.as_f64());
    studio.ws.mixer_restore_h = None;
    let view = &mut studio.ws.playlist;
    view.fit = 0;
    view.scroll_beats = (at.as_f64() as f32 - 24.0 / view.zoom_x).max(0.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_musical_positions() {
        let sig = TimeSignature {
            numerator: 6,
            denominator: 8,
        };
        assert_eq!(position("bar 1", sig), Some(Time::ZERO));
        assert_eq!(position("bar 2.2", sig), Some(Time::new(7, 2)));
        assert_eq!(position("bar 2.6.4", sig), Some(Time::new(47, 8)));
        for bad in [
            "808",
            "bar",
            "bar 0",
            "bar 1.7",
            "bar 1.0.1",
            "bar 1.2.0",
            "bar 2.1.5",
            "bar 3.4.1.1",
        ] {
            assert_eq!(position(bad, sig), None, "{bad}");
        }
    }
}
