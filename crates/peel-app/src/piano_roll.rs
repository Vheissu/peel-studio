//! Piano Roll: edits one channel's notes in the selected pattern, with
//! other channels shown as ghost notes for harmonic context.

use std::collections::{HashMap, HashSet};

use peel_document::{Channel, ExpressionPoint, Id, Note, Pattern, Time};
use peel_session::{PlayMode, Session};
use peel_ui::Id as W;
use peel_ui::{Align, Button, Color, CursorIcon, Key, MenuItem, NamedKey, Rect, Ui, icons, vec2};

use crate::note_expr::{Lane, PITCH_RANGES, fit_range, points, set_curve};
use crate::studio::current_pattern;
use crate::util::{SCROLLBAR, col, format_length, ink_on, is_black_key, note_name};
use crate::workspace::{
    DOTTED, NoteLength, RollView, STRAIGHT, TRIPLETS, Tool, Workspace, rhythm_of,
};

const KEYS_W: f32 = 58.0;
const RULER_H: f32 = 22.0;
const VEL_H: f32 = 86.0;
const EDGE: f32 = 7.0;
/// Narrowest grid cell, in pixels, a newly chosen grid leaves to click in.
/// Picking a finer grid zooms in (once) to keep cells at least this wide.
const MIN_CELL: f32 = 8.0;
/// Pointer travel before a press on a note becomes a move or resize, so
/// clicking a note never re-times it.
const DRAG_SLOP: f32 = 3.0;

#[derive(Clone, Copy, PartialEq)]
enum DragKind {
    None,
    Move,
    Resize,
    Marquee,
    Erase,
}

#[derive(Clone)]
struct DragState {
    kind: DragKind,
    anchor: Id,
    start_beat: f64,
    start_key: i32,
    origin: Vec<Note>,
    /// Expression of `origin` when the drag began (resizing prunes from it).
    origin_expr: Vec<peel_document::NoteExpression>,
    gesture: u64,
    last_key: u8,
    marquee_from: (f64, f32),
    /// Where the press landed.
    press: peel_ui::Vec2,
    /// The pointer has travelled past `DRAG_SLOP` since the press.
    moved: bool,
    stamping: bool,
}

impl Default for DragState {
    fn default() -> Self {
        DragState {
            kind: DragKind::None,
            anchor: Id::NIL,
            start_beat: 0.0,
            start_key: 0,
            origin: Vec::new(),
            origin_expr: Vec::new(),
            gesture: 0,
            last_key: 0,
            marquee_from: (0.0, 0.0),
            press: peel_ui::Vec2::ZERO,
            moved: false,
            stamping: false,
        }
    }
}

#[derive(Default)]
struct RollMemo {
    channel: Option<Id>,
    held_key: Option<u8>,
}

struct View {
    canvas: Rect,
    zoom_x: f32,
    row_h: f32,
    scroll: f32,
    top_key: f32,
}

impl View {
    fn x(&self, beat: f64) -> f32 {
        self.canvas.x + (beat as f32 - self.scroll) * self.zoom_x
    }

    fn beat(&self, x: f32) -> f64 {
        ((x - self.canvas.x) / self.zoom_x + self.scroll) as f64
    }

    fn row_top(&self, key: i32) -> f32 {
        self.canvas.y + (self.top_key - key as f32) * self.row_h
    }

    fn key(&self, y: f32) -> i32 {
        (self.top_key - (y - self.canvas.y) / self.row_h).ceil() as i32
    }
}

pub fn draw(ui: &mut Ui, r: Rect, tools: Rect, s: &mut Session, ws: &mut Workspace) {
    let t = ui.theme.clone();
    let pid = current_pattern(s);
    let Some(pattern) = s.playback_pattern(pid).cloned() else {
        return;
    };
    let Some(channel) = ws
        .selected_channel
        .and_then(|c| s.project().channel(c).cloned())
        .or_else(|| s.project().channels.first().cloned())
    else {
        ui.text(
            r,
            "Add an instrument to start writing notes",
            t.body,
            t.text_faint,
            Align::Center,
        );
        return;
    };
    ws.selected_channel = Some(channel.id);

    // The corner over the keyboard, left of the ruler.
    let corner = Rect {
        x: r.x,
        y: r.y,
        w: KEYS_W,
        h: RULER_H,
    };
    let mut actions = header(ui, tools, corner, &channel, ws);
    let quantize = actions.quantize;
    // `PEEL_NOTE_TOOLS=<tool index>` opens the note tools for screenshots.
    if let Ok(v) = std::env::var("PEEL_NOTE_TOOLS")
        && !std::mem::replace(ui.state::<bool>(W::new("debug-note-tools")), true)
    {
        crate::note_tools::select(ui, v.parse().unwrap_or(0));
        actions.note_tools = ui.widget_rect(W::new("roll-note-tools"));
    }

    // The editor runs edge to edge in the dock: keys, canvas and the
    // velocity lane meet at separators rather than sitting in boxes.
    let mut area = r;
    let vel_r = area.cut_bottom(VEL_H);
    area.cut_bottom(1.0);
    let hbar_row = area.cut_bottom(SCROLLBAR);
    let vbar_col = area.cut_right(SCROLLBAR);
    let mut top = area.cut_top(RULER_H);
    let keys_r = area.cut_left(KEYS_W);
    top.cut_left(KEYS_W);
    let canvas = area;

    // Recenter on the channel's notes when switching channels.
    let memo_id = W::new("roll-memo");
    let switched = ui.state::<RollMemo>(memo_id).channel != Some(channel.id);
    if switched {
        ui.state::<RollMemo>(memo_id).channel = Some(channel.id);
        ws.roll.selection.clear();
        let keys: Vec<u8> = pattern.notes_for(channel.id).map(|n| n.key).collect();
        let center = if keys.is_empty() {
            channel.root_key as f32
        } else {
            keys.iter().map(|&k| k as f32).sum::<f32>() / keys.len() as f32
        };
        ws.roll.top_key = center + canvas.h / ws.roll.row_h * 0.5;
    }

    // Navigation: wheel scrolls keys, Shift+wheel or trackpad x scrolls
    // time, Cmd/Ctrl+wheel zooms time, Alt+wheel zooms keys.
    let nav_r = Rect {
        x: keys_r.x,
        y: top.y,
        w: canvas.right() - keys_r.x,
        h: canvas.bottom() - top.y,
    };
    if ui.pointer_in(nav_r) {
        let sc = ui.input.scroll;
        let m = ui.input.modifiers;
        if sc != peel_ui::Vec2::ZERO || ui.input.zoom != 0.0 {
            if m.command() || ui.input.zoom != 0.0 {
                let p = ui.pointer().unwrap_or_default();
                let before = (p.x - canvas.x) / ws.roll.zoom_x + ws.roll.scroll_beats;
                let f = if ui.input.zoom != 0.0 {
                    1.0 + ui.input.zoom
                } else {
                    (1.0f32 + sc.y * 0.004).clamp(0.5, 2.0)
                };
                ws.roll.zoom_x = (ws.roll.zoom_x * f).clamp(16.0, 640.0);
                ws.roll.scroll_beats = before - (p.x - canvas.x) / ws.roll.zoom_x;
            } else if m.alt {
                ws.roll.row_h = (ws.roll.row_h * (1.0 + sc.y * 0.004)).clamp(8.0, 36.0);
            } else {
                let (dx, dy) = if m.shift && sc.x == 0.0 {
                    (sc.y, 0.0)
                } else {
                    (sc.x, sc.y)
                };
                ws.roll.scroll_beats -= dx / ws.roll.zoom_x;
                ws.roll.top_key += dy / ws.roll.row_h;
            }
            ui.input.scroll = peel_ui::Vec2::ZERO;
            ui.input.zoom = 0.0;
        }
    }
    let len_beats = pattern.length.as_f64() as f32;
    ws.roll.scroll_beats = ws
        .roll
        .scroll_beats
        .clamp(0.0, (len_beats + 8.0 - canvas.w / ws.roll.zoom_x).max(0.0));
    ws.roll.top_key = ws.roll.top_key.clamp(canvas.h / ws.roll.row_h, 128.0);
    let view_beats = canvas.w / ws.roll.zoom_x;
    let mut scroll = ws.roll.scroll_beats;
    ui.scrollbar(
        W::new("roll-hbar"),
        Rect {
            x: canvas.x,
            w: canvas.w,
            ..hbar_row
        },
        true,
        &mut scroll,
        view_beats,
        (len_beats + 8.0).max(view_beats),
    );
    ws.roll.scroll_beats = scroll;
    // Keys run top to bottom from 128, in pixels.
    let mut key_px = (128.0 - ws.roll.top_key) * ws.roll.row_h;
    if ui.scrollbar(
        W::new("roll-vbar"),
        Rect {
            y: canvas.y,
            h: canvas.h,
            ..vbar_col
        },
        false,
        &mut key_px,
        canvas.h,
        128.0 * ws.roll.row_h,
    ) {
        ws.roll.top_key = 128.0 - key_px / ws.roll.row_h;
    }
    let v = View {
        canvas,
        zoom_x: ws.roll.zoom_x,
        row_h: ws.roll.row_h,
        scroll: ws.roll.scroll_beats,
        top_key: ws.roll.top_key,
    };

    grid(ui, &v, &pattern, s, ws.roll.scale, ws.roll.snap);
    ruler(ui, top, &v, &pattern, s, pid);
    keyboard(ui, keys_r, &v, &channel, s, memo_id);

    // Ghost notes from other channels.
    ui.scene.push_clip(canvas);
    if ws.roll.ghosts {
        let channels = &s.project().channels;
        for n in pattern.notes.iter().filter(|n| n.channel != channel.id) {
            let c = channels
                .iter()
                .find(|c| c.id == n.channel)
                .map_or(t.text_faint, |c| col(c.color));
            let nr = note_rect(&v, n);
            if nr.intersects(&canvas) {
                ui.scene.rect(nr, 2.0, c.alpha(0.16));
            }
        }
    }
    ui.scene.pop_clip();

    let notes: Vec<Note> = pattern.notes_for(channel.id).copied().collect();
    edit_canvas(ui, &v, &notes, &channel, s, ws, pid, &pattern);
    lower_lane(ui, vel_r, &v, &notes, &channel, s, ws, pid);
    let paste_at = ui
        .pointer()
        .filter(|p| canvas.contains(*p))
        .map(|p| Time::from_f64(v.beat(p.x).max(0.0), 960).floor_to(ws.roll.snap));
    keyboard_shortcuts(
        ui, s, ws, pid, &channel, &notes, &pattern, paste_at, quantize,
    );
    crate::chord_picker::panel(ui, s, &mut ws.roll, &channel, &notes);
    if let Some(anchor) = actions.note_tools {
        let mut targets: Vec<_> = notes
            .iter()
            .filter(|n| ws.roll.selection.contains(&n.id))
            .copied()
            .collect();
        if targets.is_empty() {
            targets = notes;
        }
        crate::note_tools::open(ui, anchor, s, ws, pid, targets);
    }
    crate::note_tools::panel(ui, s, ws);

    // Playhead.
    if s.is_playing() && matches!(s.mode(), PlayMode::Pattern(p) if p == pid) {
        let b = s.position().rem_euclid(pattern.length.as_f64());
        let x = v.x(b);
        // Follow playback the same way the Playlist does.
        let last = std::mem::replace(ui.state::<f64>(W::new("roll-follow-last")), b);
        let wrapped = b + 1e-6 < last;
        let out = x < canvas.x || x > canvas.right() - 40.0;
        if (x > canvas.right() - 40.0 && x <= canvas.right() + 40.0) || (wrapped && out) {
            ws.roll.scroll_beats = (b as f32 - 1.0).max(0.0);
        }
        if x >= canvas.x && x <= canvas.right() {
            ui.with_layer(peel_ui::LayerId::ABOVE, |ui| {
                ui.scene.push_clip(Rect {
                    y: top.y,
                    h: canvas.bottom() - top.y,
                    ..canvas
                });
                ui.scene.rect(
                    Rect {
                        x: x - 1.0,
                        y: top.y,
                        w: 2.0,
                        h: canvas.bottom() - top.y,
                    },
                    1.0,
                    t.accent,
                );
                ui.scene.triangle(
                    Rect {
                        x: x - 6.0,
                        y: top.y,
                        w: 12.0,
                        h: 8.0,
                    },
                    peel_ui::Dir::Down,
                    0.5,
                    t.accent,
                );
                ui.scene.pop_clip();
            });
        }
    }
}

fn note_rect(v: &View, n: &Note) -> Rect {
    key_rect(v, n.start, n.length, n.key)
}

fn key_rect(v: &View, start: Time, length: Time, key: u8) -> Rect {
    let x0 = v.x(start.as_f64());
    let x1 = v.x((start + length).as_f64());
    let y = v.row_top(key as i32);
    Rect {
        x: x0 + 0.5,
        y: y + 1.0,
        w: (x1 - x0 - 1.0).max(3.0),
        h: (v.row_h - 2.0).max(3.0),
    }
}

/// What the header asked for this frame.
struct HeaderActions {
    quantize: bool,
    /// The note tools button was clicked (its rect anchors the panel).
    note_tools: Option<Rect>,
}

fn header(
    ui: &mut Ui,
    tools: Rect,
    corner: Rect,
    ch: &Channel,
    ws: &mut Workspace,
) -> HeaderActions {
    let t = ui.theme.clone();
    let mut row = tools;
    // Narrow docks drop the chord and scale names (icons stay, tinted when
    // active) before anything else.
    let compact = row.w < 600.0;
    // Tighter still (the minimum window): the channel moves out of the
    // toolbar to the corner over the keyboard, so grid and note length
    // keep their room.
    let tight = row.w < 470.0;
    // Cell width of the icon controls.
    let cw = if tight { 28.0 } else { 30.0 };
    // The channel being edited: swatch and name, quiet.
    let chip = if tight {
        corner.shrink2(6.0, 0.0)
    } else {
        let w = (ui.measure(&ch.name, t.label).x + 26.0).min(if compact { 96.0 } else { 140.0 });
        row.cut_right(w)
    };
    let mut cr = chip;
    let sw = cr.cut_left(10.0);
    ui.scene.rect(
        Rect::from_center(sw.center(), 10.0, 10.0),
        3.0,
        col(ch.color),
    );
    cr.cut_left(if tight { 6.0 } else { 8.0 });
    let style = if tight { t.caption } else { t.label };
    let name = ui.fit_text(&ch.name, style, cr.w);
    ui.text(cr, &name, style, t.text, Align::Start);
    let resp = ui.interact(W::new("roll-channel-chip"), chip);
    ui.tooltip(&resp, &format!("Editing {}", ch.name));
    ui.describe_label(W::new("roll-channel"), chip, &ch.name);
    if !tight {
        row.cut_right(8.0);
        ui.divider_v(row.cut_right(1.0));
        row.cut_right(6.0);
    }

    // Ghosts, grid, chord stamp and scale.
    let g = ui.icon_button(
        W::new("roll-ghost"),
        row.cut_right(cw),
        icons::SQUARES,
        ws.roll.ghosts,
        None,
    );
    ui.name(&g, "Show other channels");
    ui.tooltip(&g, "Show other channels");
    if g.clicked {
        ws.roll.ghosts = !ws.roll.ghosts;
    }
    row.cut_right(2.0);
    // Note length, then the grid to its left: separate settings, so a
    // finer grid never changes how long new notes are.
    length_button(ui, &mut row, ws, tight);
    row.cut_right(2.0);
    grid_button(ui, &mut row, ws, tight);
    row.cut_right(2.0);
    // Chord stamp.
    let chord_r = row.cut_right(if compact { cw } else { 88.0 });
    crate::chord_picker::button(ui, chord_r, &mut ws.roll, compact);
    row.cut_right(2.0);
    // Scale.
    let on = ws.roll.scale.is_some();
    let scale_label = ws
        .roll
        .scale
        .map(|s| s.name())
        .unwrap_or_else(|| "Scale".into());
    let scale_r = row.cut_right(if compact { cw } else { 112.0 });
    let sresp = ui.value_button(
        W::new("roll-scale"),
        scale_r,
        icons::PIANO_KEYS,
        if compact { "" } else { &scale_label },
        "Highlight a scale and snap notes to it",
        on,
    );
    ui.value_text(&sresp, &scale_label);
    if sresp.clicked {
        ui.open_popup(W::new("roll-scale-menu"), scale_r);
    }
    let mut items = vec![MenuItem::new("No scale").checked(ws.roll.scale.is_none())];
    for (i, (name, _)) in crate::harmony::SCALES.iter().enumerate() {
        items.push(MenuItem::new(*name).checked(ws.roll.scale.is_some_and(|s| s.kind == i)));
    }
    items.push(MenuItem::Separator);
    items.push(MenuItem::Heading("Root".into()));
    let root_base = items.len();
    for (i, n) in crate::harmony::NOTE_NAMES.iter().enumerate() {
        items.push(MenuItem::new(*n).checked(ws.roll.scale.is_some_and(|s| s.root as usize == i)));
    }
    if let Some(i) = ui.menu(
        W::new("roll-scale-menu"),
        vec2(scale_r.x, scale_r.bottom() + 4.0),
        &items,
    ) {
        let current = ws
            .roll
            .scale
            .unwrap_or(crate::harmony::Scale { root: 0, kind: 0 });
        if i == 0 {
            ws.roll.scale = None;
        } else if i <= crate::harmony::SCALES.len() {
            ws.roll.scale = Some(crate::harmony::Scale {
                kind: i - 1,
                ..current
            });
        } else if i >= root_base {
            ws.roll.scale = Some(crate::harmony::Scale {
                root: (i - root_base) as u8,
                ..current
            });
        }
    }
    if tight {
        row.cut_right(4.0);
    } else {
        row.cut_right(6.0);
        ui.divider_v(row.cut_right(1.0));
        row.cut_right(6.0);
    }

    // Note actions, then the editing tools in a well.
    let nt = ui.icon_button(
        W::new("roll-note-tools"),
        row.cut_right(cw),
        icons::SPARKLE,
        crate::note_tools::is_open(ui),
        None,
    );
    ui.name(&nt, "Note tools");
    ui.tooltip(&nt, "Note tools: legato, chop, arpeggiate, strum and more");
    let q = ui.icon_button(
        W::new("roll-quantize"),
        row.cut_right(cw),
        icons::GRID,
        false,
        None,
    );
    ui.name(&q, "Quantize");
    ui.tooltip(&q, "Quantize to grid · Right-click for strength and swing");
    if q.secondary_clicked {
        crate::note_tools::select_quantize(ui, ws.roll.snap);
    }
    row.cut_right(if tight { 4.0 } else { 6.0 });
    let tools = [
        (Tool::Draw, icons::PENCIL, "Draw"),
        (Tool::Select, icons::CURSOR, "Select"),
        (Tool::Erase, icons::ERASER, "Erase"),
    ];
    let well = row.cut_right(tools.len() as f32 * cw + 4.0);
    ui.well(well);
    let mut cells = well.shrink(2.0);
    for (tool, icon, tip) in tools {
        let b = ui.tool_button(
            W::new(("roll-tool", tip)),
            cells.cut_left(cw),
            icon,
            tip,
            ws.roll.tool == tool,
        );
        if b.clicked {
            ws.roll.tool = tool;
        }
    }
    HeaderActions {
        quantize: q.clicked,
        note_tools: if q.secondary_clicked {
            Some(q.rect)
        } else {
            nt.clicked.then_some(nt.rect)
        },
    }
}

/// Short form of a rhythmic value for the toolbar.
fn short(t: Time) -> String {
    rhythm_of(t).map_or_else(|| format_length(t), |r| r.short.to_string())
}

/// A toolbar menu button: the icon and value, or the value alone when
/// tight (its name stays in the tooltip and accessible label).
#[allow(clippy::too_many_arguments)]
fn picker_button(
    ui: &mut Ui,
    id: W,
    r: Rect,
    icon: &str,
    value: &str,
    name: &str,
    on: bool,
    tight: bool,
) -> peel_ui::Response {
    let resp = if tight {
        let open = ui.is_popup_open(id.with("menu"));
        let b = ui.quiet_button(id, r, None, value, false, open);
        ui.name(&b, name);
        ui.value_text(&b, value);
        b
    } else {
        ui.value_button(id, r, icon, value, name, on)
    };
    if resp.clicked {
        ui.open_popup(id.with("menu"), r);
    }
    resp
}

/// Grid menu items and the grid each one picks.
fn grid_menu(snap: Time) -> (Vec<MenuItem>, Vec<Option<Time>>) {
    let mut items = vec![MenuItem::Heading("Grid".into())];
    let mut map = vec![None];
    for (i, list) in [&STRAIGHT[..], &TRIPLETS[..]].iter().enumerate() {
        if i > 0 {
            items.push(MenuItem::Separator);
            map.push(None);
        }
        for r in list.iter() {
            items.push(
                MenuItem::new(r.name)
                    .shortcut(r.short)
                    .checked(r.len == snap),
            );
            map.push(Some(r.len));
        }
    }
    (items, map)
}

/// The grid: where clicks, moves and resizes land.
fn grid_button(ui: &mut Ui, row: &mut Rect, ws: &mut Workspace, tight: bool) {
    let r = row.cut_right(if tight { 48.0 } else { 66.0 });
    let id = W::new("roll-snap");
    let value = short(ws.roll.snap);
    let resp = picker_button(ui, id, r, icons::MAGNET, &value, "Grid", false, tight);
    let name = rhythm_of(ws.roll.snap).map_or("custom", |r| r.name);
    ui.tooltip(
        &resp,
        &format!("Grid: {} ({value}). Notes land on it", name.to_lowercase()),
    );
    let (items, map) = grid_menu(ws.roll.snap);
    if let Some(i) = ui.menu(id.with("menu"), vec2(r.x, r.bottom() + 4.0), &items)
        && let Some(Some(snap)) = map.get(i)
    {
        set_grid(&mut ws.roll, *snap);
    }
}

/// Changes the grid alone. When its cells would be too narrow to click at
/// the current zoom, zooms in once so they are not (the left edge stays).
pub(crate) fn set_grid(roll: &mut RollView, snap: Time) {
    roll.snap = snap;
    let cell = roll.zoom_x * snap.as_f64() as f32;
    if cell < MIN_CELL {
        roll.zoom_x = (MIN_CELL / snap.as_f64() as f32).clamp(16.0, 640.0);
    }
}

/// Note length menu items and the setting each one picks.
fn length_menu(roll: &RollView) -> (Vec<MenuItem>, Vec<Option<NoteLength>>) {
    let mut items = vec![
        MenuItem::new("Follow grid")
            .shortcut(short(roll.snap))
            .checked(roll.length == NoteLength::Grid),
        MenuItem::new("Last note used")
            .shortcut(short(roll.note_len))
            .checked(roll.length == NoteLength::Last),
    ];
    let mut map = vec![Some(NoteLength::Grid), Some(NoteLength::Last)];
    for (heading, list) in [
        (None, &STRAIGHT[..]),
        (Some("Triplets"), &TRIPLETS[..]),
        (Some("Dotted"), &DOTTED[..]),
    ] {
        items.push(MenuItem::Separator);
        map.push(None);
        if let Some(h) = heading {
            items.push(MenuItem::Heading(h.into()));
            map.push(None);
        }
        for r in list {
            items.push(
                MenuItem::new(r.name)
                    .shortcut(r.short)
                    .checked(roll.length == NoteLength::Fixed(r.len)),
            );
            map.push(Some(NoteLength::Fixed(r.len)));
        }
    }
    (items, map)
}

/// How long new notes are: one grid cell, the last note used, or a value
/// of its own.
fn length_button(ui: &mut Ui, row: &mut Rect, ws: &mut Workspace, tight: bool) {
    let r = row.cut_right(if tight { 48.0 } else { 66.0 });
    let id = W::new("roll-len");
    let value = match ws.roll.length {
        NoteLength::Grid => "Grid".to_string(),
        NoteLength::Last => short(ws.roll.note_len),
        NoteLength::Fixed(t) => short(t),
    };
    let on = ws.roll.length != NoteLength::Grid;
    let resp = picker_button(
        ui,
        id,
        r,
        icons::MUSIC_NOTE,
        &value,
        "Note length",
        on,
        tight,
    );
    let len = ws.roll.draw_length();
    let named = rhythm_of(len).map_or_else(|| short(len), |r| r.name.to_lowercase());
    let tip = match ws.roll.length {
        NoteLength::Grid => format!("Note length: follows the grid ({named})"),
        NoteLength::Last => format!("Note length: the last note used ({named})"),
        NoteLength::Fixed(_) => format!("Note length: {named}, whatever the grid"),
    };
    ui.tooltip(&resp, &tip);
    let (items, map) = length_menu(&ws.roll);
    if let Some(i) = ui.menu(id.with("menu"), vec2(r.x, r.bottom() + 4.0), &items)
        && let Some(Some(l)) = map.get(i)
    {
        ws.roll.length = *l;
    }
}

/// The finest grid line spacing that stays readable at `zoom_x`: the grid
/// itself, or coarser multiples that still divide a beat, then beats.
fn line_spacing(snap: Time, zoom_x: f32) -> Time {
    let beat = Time::beats(1);
    let mut g = snap.min(beat);
    while g < beat && (g.as_f64() as f32) * zoom_x < 6.0 {
        let twice = g.mul_int(2);
        g = if beat.rem_euclid(twice).is_zero() {
            twice
        } else {
            beat
        };
    }
    g
}

fn grid(
    ui: &mut Ui,
    v: &View,
    pattern: &Pattern,
    s: &Session,
    scale: Option<crate::harmony::Scale>,
    snap: Time,
) {
    let t = ui.theme.clone();
    let c = v.canvas;
    ui.scene.push_clip(c);
    ui.scene.rect(c, 0.0, t.panel_alt);
    let lo = v.key(c.bottom()) - 1;
    let hi = v.key(c.y) + 1;
    for k in lo.max(0)..=hi.min(127) {
        let y = v.row_top(k);
        let row = Rect {
            x: c.x,
            y,
            w: c.w,
            h: v.row_h,
        };
        match scale {
            Some(sc) => {
                if !sc.contains(k as u8) {
                    ui.scene.rect(row, 0.0, t.bg.mix(t.panel, 0.25));
                } else if (k - sc.root as i32).rem_euclid(12) == 0 {
                    ui.scene.rect(row, 0.0, t.accent.alpha(0.07));
                }
            }
            None => {
                if is_black_key(k as u8) {
                    ui.scene.rect(row, 0.0, t.bg.mix(t.panel, 0.35));
                }
            }
        }
        if k % 12 == 0 {
            ui.scene.hline(c.x, c.right(), y + v.row_h, t.grid_bar);
        } else if v.row_h >= 8.0 {
            ui.scene.hline(c.x, c.right(), y + v.row_h, t.grid_step);
        }
    }
    // Vertical lines follow the grid (thinned out when zoomed far out),
    // walked in exact time so triplet lines never drift: bars strongest,
    // then beats, then grid lines.
    crate::util::grid_lines(
        s.project().time_signature,
        v.scroll,
        v.beat(c.right()),
        v.zoom_x,
        line_spacing(snap, v.zoom_x),
        |pos, line| {
            let color = match line {
                crate::util::GridLine::Bar(_) => t.grid_bar,
                crate::util::GridLine::Beat => t.grid_beat,
                crate::util::GridLine::Step => t.grid_step,
            };
            ui.scene.vline(v.x(pos), c.y, c.bottom(), color);
        },
    );
    // Shade beyond the pattern end.
    let xe = v.x(pattern.length.as_f64());
    if xe < c.right() {
        ui.scene.rect(
            Rect {
                x: xe,
                y: c.y,
                w: c.right() - xe,
                h: c.h,
            },
            0.0,
            t.bg.alpha(0.55),
        );
        ui.scene.vline(xe, c.y, c.bottom(), t.accent.alpha(0.5));
    }
    ui.scene.pop_clip();
}

fn ruler(ui: &mut Ui, r: Rect, v: &View, pattern: &Pattern, s: &mut Session, pid: Id) {
    let t = ui.theme.clone();
    ui.scene.rect(r, 0.0, t.panel);
    ui.scene.push_clip(r);
    let bar = s.project().time_signature.bar_length().as_f64();
    let mut b = (v.scroll as f64 / bar).floor() * bar;
    while v.x(b) < r.right() {
        let x = v.x(b);
        ui.scene
            .vline(x, r.y + 10.0, r.bottom(), t.text_faint.alpha(0.5));
        ui.text_at(
            vec2(x + 4.0, r.y + 2.0),
            &format!("{}", (b / bar) as i64 + 1),
            t.caption,
            t.text_dim,
        );
        b += bar;
    }
    // Pattern length handle.
    let xe = v.x(pattern.length.as_f64());
    let handle = Rect {
        x: xe - 6.0,
        y: r.y,
        w: 12.0,
        h: r.h,
    };
    let id = W::new("roll-len-handle");
    let resp = ui.interact(id, handle);
    ui.scene.triangle(
        Rect {
            x: xe - 6.0,
            y: r.bottom() - 9.0,
            w: 12.0,
            h: 9.0,
        },
        peel_ui::Dir::Down,
        0.5,
        if resp.hovered || resp.active {
            t.accent
        } else {
            t.accent.alpha(0.6)
        },
    );
    if resp.hovered || resp.active {
        ui.set_cursor(CursorIcon::EwResize);
    }
    ui.tooltip(&resp, "Drag to change the pattern length");
    if resp.dragging
        && let Some(p) = ui.pointer()
    {
        let beat = v.beat(p.x).max(0.25);
        let pulse = s.project().time_signature.beat_length();
        let len = Time::from_f64(beat, 960).round_to(pulse).max(pulse);
        if len != pattern.length {
            s.doc.edit_gesture(id.0, "Change pattern length", |p| {
                if let Some(pt) = p.pattern_mut(pid) {
                    pt.length = len;
                }
            });
        }
    }
    if resp.released {
        s.doc.end_gesture();
    }
    ui.scene.pop_clip();
}

fn keyboard(ui: &mut Ui, r: Rect, v: &View, ch: &Channel, s: &mut Session, memo_id: W) {
    let t = ui.theme.clone();
    ui.scene.push_clip(r);
    ui.scene.rect(r, 0.0, t.panel);
    let lo = v.key(r.bottom()) - 1;
    let hi = v.key(r.y) + 1;
    let held = ui.state::<RollMemo>(memo_id).held_key;
    for k in lo.max(0)..=hi.min(127) {
        let y = v.row_top(k);
        let black = is_black_key(k as u8);
        let pressed = held == Some(k as u8);
        let key_r = if black {
            Rect {
                x: r.x,
                y,
                w: r.w * 0.62,
                h: v.row_h,
            }
        } else {
            Rect {
                x: r.x,
                y,
                w: r.w - 1.0,
                h: v.row_h,
            }
        };
        let fill = if pressed {
            col(ch.color)
        } else if black {
            t.key_black
        } else {
            t.key_white
        };
        if black {
            // The neighbouring white keys continue behind the black one,
            // so the keyboard reads as one instrument rather than strips.
            ui.scene.rect(
                Rect {
                    x: r.x,
                    y,
                    w: r.w - 1.0,
                    h: v.row_h,
                },
                0.0,
                t.key_white,
            );
        }
        ui.scene.rect_ex(
            key_r.shrink2(0.0, 0.5),
            [0.0, 1.5, 1.5, 0.0],
            fill,
            0.0,
            Color::TRANSPARENT,
        );
        if k % 12 == 0 && v.row_h >= 10.0 {
            ui.text(
                Rect {
                    x: r.x,
                    w: r.w - 6.0,
                    ..key_r
                },
                &note_name(k as u8),
                t.caption.size(10.5),
                Color::hex(0x4A4A4A),
                Align::End,
            );
        }
    }
    ui.scene.pop_clip();
    let id = W::new("roll-keys");
    let resp = ui.interact(id, r);
    if resp.hovered {
        ui.set_cursor(CursorIcon::Pointer);
    }
    if (resp.pressed || resp.dragging)
        && let Some(p) = ui.pointer()
    {
        let k = v.key(p.y).clamp(0, 127) as u8;
        let memo = ui.state::<RollMemo>(memo_id);
        if memo.held_key != Some(k) {
            let prev = memo.held_key.replace(k);
            if let Some(pk) = prev {
                s.live_note(ch.id, pk, 0.0, false);
            }
            s.live_note(ch.id, k, 0.85, true);
        }
    }
    if (resp.released || (!ui.input.down[0] && held.is_some()))
        && let Some(pk) = ui.state::<RollMemo>(memo_id).held_key.take()
    {
        s.live_note(ch.id, pk, 0.0, false);
    }
}

#[allow(clippy::too_many_arguments)]
fn edit_canvas(
    ui: &mut Ui,
    v: &View,
    notes: &[Note],
    ch: &Channel,
    s: &mut Session,
    ws: &mut Workspace,
    pid: Id,
    pattern: &Pattern,
) {
    let t = ui.theme.clone();
    let c = v.canvas;
    let color = col(ch.color);
    let id = W::new("roll-canvas");
    let resp = ui.interact(id, c);
    ui.describe(
        id,
        peel_ui::Role::Canvas,
        &format!("Piano roll, {}", ch.name),
        &format!("{} notes", notes.len()),
    );
    let drag_id = W::new("roll-drag");
    let pointer = ui.pointer();

    // Hit test topmost note under the pointer.
    let hit = pointer.filter(|p| c.contains(*p)).and_then(|p| {
        notes
            .iter()
            .rev()
            .find(|n| note_rect(v, n).contains(p))
            .map(|n| {
                let nr = note_rect(v, n);
                (*n, p.x > nr.right() - EDGE.min(nr.w * 0.35))
            })
    });

    // Cursor feedback.
    if resp.hovered && ui.state::<DragState>(drag_id).kind == DragKind::None {
        match (ws.roll.tool, hit) {
            (Tool::Erase, _) => ui.set_cursor(CursorIcon::Crosshair),
            (_, Some((_, true))) => ui.set_cursor(CursorIcon::EwResize),
            (_, Some(_)) => ui.set_cursor(CursorIcon::Grab),
            (Tool::Select, None) => ui.set_cursor(CursorIcon::Crosshair),
            _ => ui.set_cursor(CursorIcon::Default),
        }
    }

    let snap = ws.roll.snap;
    if resp.pressed
        && let Some(p) = pointer
    {
        let beat = v.beat(p.x).max(0.0);
        let key = v.key(p.y).clamp(0, 127);
        let marquee = ws.roll.tool == Tool::Select && hit.is_none()
            || (hit.is_none() && ui.input.modifiers.command());
        let mut st = DragState {
            start_beat: beat,
            start_key: key,
            gesture: id.0 ^ (ui.time() * 1000.0) as u64,
            press: p,
            ..Default::default()
        };
        if ws.roll.tool == Tool::Erase {
            st.kind = DragKind::Erase;
        } else if marquee {
            st.kind = DragKind::Marquee;
            st.marquee_from = (beat, p.y);
            if !ui.input.modifiers.shift {
                ws.roll.selection.clear();
            }
        } else if let Some((n, edge)) = hit {
            if !ws.roll.selection.contains(&n.id) {
                if !ui.input.modifiers.shift {
                    ws.roll.selection.clear();
                }
                ws.roll.selection.insert(n.id);
            }
            ws.roll.focus_note = Some(n.id);
            st.kind = if edge {
                DragKind::Resize
            } else {
                DragKind::Move
            };
            st.anchor = n.id;
            st.last_key = n.key;
            st.origin = notes
                .iter()
                .filter(|x| ws.roll.selection.contains(&x.id))
                .copied()
                .collect();
            st.origin_expr = crate::note_expr::gather(pattern, st.origin.iter().map(|x| x.id));
            ws.roll.note_len = n.length;
            if !edge {
                s.audition_key(ch.id, n.key, n.velocity, true);
                s.audition_key(ch.id, n.key, 0.0, false);
            }
        } else if ws.roll.tool == Tool::Draw || ws.roll.tool == Tool::Paint {
            // Create a note (or a stamped chord) and keep dragging it.
            let start = Time::from_f64(beat, 960).floor_to(snap);
            let keys = ws.roll.chord.keys(key, ws.roll.scale);
            st.stamping = keys.len() > 1;
            let notes: Vec<Note> = keys
                .iter()
                .map(|&k| Note::new(ch.id, start, ws.roll.draw_length(), k, 0.8))
                .collect();
            let Some(anchor) = notes.first().copied() else {
                return;
            };
            let label = if notes.len() > 1 {
                "Add chord"
            } else {
                "Add note"
            };
            s.doc.edit_gesture(st.gesture, label, |p| {
                insert_notes(p, pid, notes.clone(), Vec::new());
            });
            ws.roll.selection = notes.iter().map(|n| n.id).collect();
            ws.roll.focus_note = Some(anchor.id);
            st.kind = DragKind::Move;
            st.anchor = anchor.id;
            st.last_key = anchor.key;
            st.origin = notes.clone();
            ws.roll.note_len = anchor.length;
            for n in &notes {
                s.audition_key(ch.id, n.key, 0.8, true);
            }
            for n in &notes {
                s.audition_key(ch.id, n.key, 0.0, false);
            }
        }
        *ui.state::<DragState>(drag_id) = st;
    }

    // Right button erases (click or drag).
    if ui.input.down[Button::Right as usize]
        && resp.hovered
        && let Some((n, _)) = hit
    {
        let gid = id.0 ^ 0xe7a5e;
        s.doc.edit_gesture(gid, "Delete notes", |p| {
            if let Some(pt) = p.pattern_mut(pid) {
                pt.notes.retain(|x| x.id != n.id);
                crate::note_expr::prune(pt);
            }
        });
        ws.roll.selection.remove(&n.id);
    }
    if ui.input.released(Button::Right) {
        s.doc.end_gesture();
    }

    let mut st = ui.state::<DragState>(drag_id).clone();
    if st.kind != DragKind::None && ui.input.down[0] {
        // A press on a note edits nothing until the pointer really moves.
        if let Some(p) = pointer
            && !st.moved
            && ((p.x - st.press.x).abs() >= DRAG_SLOP || (p.y - st.press.y).abs() >= DRAG_SLOP)
        {
            st.moved = true;
            ui.state::<DragState>(drag_id).moved = true;
        }
        let still = !st.moved && matches!(st.kind, DragKind::Move | DragKind::Resize);
        if let Some(p) = pointer.filter(|_| !still) {
            let beat = v.beat(p.x);
            match st.kind {
                DragKind::Move => {
                    if let Some(anchor) = st.origin.iter().find(|n| n.id == st.anchor) {
                        let raw = anchor.start.as_f64() + (beat - st.start_beat);
                        let new_start = Time::from_f64(raw.max(0.0), 960).round_to(snap);
                        let dt = new_start - anchor.start;
                        let key = v.key(p.y).clamp(0, 127);
                        let voices = st.stamping.then(|| ws.roll.chord.keys(key, ws.roll.scale));
                        let mut dk = key - st.start_key;
                        if let Some(sc) = ws.roll.scale {
                            dk = sc.snap(anchor.key as i32 + dk) - anchor.key as i32;
                        }
                        let origin = st.origin.clone();
                        let min_start = origin.iter().map(|n| n.start).min().unwrap_or(Time::ZERO);
                        let dt = if min_start + dt < Time::ZERO {
                            -min_start
                        } else {
                            dt
                        };
                        let pitch = |i: usize, n: &Note| match &voices {
                            Some(keys) => keys.get(i).copied().unwrap_or(n.key),
                            None => (n.key as i32 + dk).clamp(0, 127) as u8,
                        };
                        let key_now = pitch(0, anchor);
                        s.doc.edit_gesture(
                            st.gesture,
                            format!(
                                "Move {} note{}",
                                origin.len(),
                                if origin.len() == 1 { "" } else { "s" }
                            ),
                            |p| {
                                if let Some(pt) = p.pattern_mut(pid) {
                                    for (i, o) in origin.iter().enumerate() {
                                        if let Some(n) = pt.notes.iter_mut().find(|n| n.id == o.id)
                                        {
                                            n.start = o.start + dt;
                                            n.key = pitch(i, o);
                                        }
                                    }
                                    pt.sort_notes();
                                }
                            },
                        );
                        if key_now != st.last_key {
                            s.audition_key(ch.id, key_now, 0.75, true);
                            s.audition_key(ch.id, key_now, 0.0, false);
                            ui.state::<DragState>(drag_id).last_key = key_now;
                        }
                        ui.set_cursor(CursorIcon::Grabbing);
                    }
                }
                DragKind::Resize => {
                    if let Some(anchor) = st.origin.iter().find(|n| n.id == st.anchor) {
                        let raw_end = anchor.end().as_f64() + (beat - st.start_beat);
                        let new_end = Time::from_f64(raw_end, 960).round_to(snap);
                        let dl = new_end - anchor.end();
                        let origin = st.origin.clone();
                        let origin_expr = st.origin_expr.clone();
                        let mut last_len = anchor.length;
                        s.doc.edit_gesture(st.gesture, "Resize notes", |p| {
                            if let Some(pt) = p.pattern_mut(pid) {
                                for o in &origin {
                                    if let Some(n) = pt.notes.iter_mut().find(|n| n.id == o.id) {
                                        // Never longer than the drag asks
                                        // for: short notes may stay short.
                                        n.length = (o.length + dl).max(snap.min(o.length));
                                        if o.id == anchor.id {
                                            last_len = n.length;
                                        }
                                    }
                                }
                                // Shortening trims a curve; lengthening
                                // again in the same drag brings it back.
                                crate::note_expr::insert(pt, origin_expr);
                            }
                        });
                        ws.roll.note_len = last_len;
                        ui.set_cursor(CursorIcon::EwResize);
                    }
                }
                DragKind::Erase => {
                    if let Some((n, _)) = hit {
                        s.doc.edit_gesture(st.gesture, "Delete notes", |p| {
                            if let Some(pt) = p.pattern_mut(pid) {
                                pt.notes.retain(|x| x.id != n.id);
                                crate::note_expr::prune(pt);
                            }
                        });
                    }
                }
                DragKind::Marquee => {
                    let (b0, y0) = st.marquee_from;
                    let x0 = v.x(b0);
                    let mr = Rect::from_min_max(
                        vec2(x0.min(p.x), y0.min(p.y)),
                        vec2(x0.max(p.x), y0.max(p.y)),
                    );
                    ui.with_layer(peel_ui::LayerId::ABOVE, |ui| {
                        ui.scene.push_clip(c);
                        ui.scene
                            .rect_stroke(mr, 2.0, t.focus.alpha(0.12), 1.0, t.focus.alpha(0.8));
                        ui.scene.pop_clip();
                    });
                    let inside: HashSet<Id> = notes
                        .iter()
                        .filter(|n| note_rect(v, n).intersects(&mr))
                        .map(|n| n.id)
                        .collect();
                    if !ui.input.modifiers.shift {
                        ws.roll.selection = inside;
                    } else {
                        ws.roll.selection.extend(inside);
                    }
                }
                _ => {}
            }
        }
    } else if st.kind != DragKind::None {
        // Drag finished: a plain click on a note with the draw tool keeps it
        // selected; a click on an empty spot made a note.
        ui.state::<DragState>(drag_id).kind = DragKind::None;
        s.doc.end_gesture();
    }

    // Draw notes (after edits so they reflect this frame's changes).
    let fresh: Vec<Note> = s
        .playback_pattern(pid)
        .map(|pt| pt.notes_for(ch.id).copied().collect())
        .unwrap_or_default();
    ui.scene.push_clip(c);
    for n in &fresh {
        let nr = note_rect(v, n);
        if !nr.intersects(&c) {
            continue;
        }
        let sel = ws.roll.selection.contains(&n.id);
        let fill = color.mix(t.panel_alt, (1.0 - n.velocity) * 0.45);
        let hovered = hit.is_some_and(|(h, _)| h.id == n.id);
        let fill = if sel {
            fill.lighten(0.18)
        } else if hovered {
            fill.lighten(0.08)
        } else {
            fill
        };
        ui.scene.rect_stroke(
            nr,
            1.5,
            fill,
            1.0,
            if sel { t.text } else { color.darken(0.45) },
        );
        // Velocity tick on the left edge.
        ui.scene.rect(
            Rect {
                x: nr.x + 2.0,
                y: nr.y + 2.0,
                w: 1.5,
                h: (nr.h - 4.0).max(1.0),
            },
            0.0,
            ink_on(fill).alpha(0.3),
        );
        if nr.w > 30.0 && v.row_h >= 13.0 {
            ui.text(
                Rect {
                    x: nr.x + 7.0,
                    w: nr.w - 9.0,
                    ..nr
                },
                &note_name(n.key),
                t.caption.size(10.5),
                ink_on(fill).alpha(0.8),
                Align::Start,
            );
        }
    }
    // The stamp outline and the committed notes use identical geometry.
    if resp.hovered
        && !ui.any_active()
        && !ui.any_popup()
        && hit.is_none()
        && ws.roll.chord.shape != 0
        && !ui.input.modifiers.command()
        && matches!(ws.roll.tool, Tool::Draw | Tool::Paint)
        && let Some(p) = pointer
    {
        let start = Time::from_f64(v.beat(p.x).max(0.0), 960).floor_to(snap);
        for key in ws.roll.chord.keys(v.key(p.y).clamp(0, 127), ws.roll.scale) {
            let rect = key_rect(v, start, ws.roll.draw_length(), key);
            ui.scene
                .rect_stroke(rect, 1.5, color.alpha(0.25), 1.0, color);
        }
    }
    // Slides: where a mono instrument glides between overlapping notes.
    if let Some(secs) = slide_time(ch) {
        let beats = f64::from(secs) * s.project().bpm() / 60.0;
        let mid = |key: u8| v.row_top(i32::from(key)) + v.row_h * 0.5;
        for (at, from, to) in slides(&fresh) {
            let a = vec2(v.x(at.as_f64()), mid(from));
            let b = vec2(v.x(at.as_f64() + beats), mid(to));
            ui.scene.line(a, b, 3.5, t.bg.alpha(0.7));
            ui.scene.line(a, b, 1.5, t.text);
            ui.scene.circle(a, 2.5, t.text);
        }
    }
    ui.scene.pop_clip();
}

/// How long the channel's instrument takes to slide from one overlapping
/// note to the next, if it slides at all: the 808 with Glide on, and Bass
/// in Legato or Slide mode with some glide.
pub(crate) fn slide_time(ch: &Channel) -> Option<f32> {
    let p = |key: &str, default: f32| ch.device.params.get(key).copied().unwrap_or(default);
    let secs = match ch.device.type_id.as_str() {
        "peel.bass.808" if p("glide.mode", 1.0) >= 0.5 => p("glide.time", 0.08),
        "peel.synth.bass" if p("voice.mode", 1.0) >= 0.5 => p("voice.glide", 0.0),
        _ => return None,
    };
    (secs > 0.0).then_some(secs)
}

/// Every slide a last-note-priority instrument makes playing `notes`, as
/// `(when, from key, to key)`: onto a note that starts while another is
/// held, and back to the held note when the top one ends first.
pub(crate) fn slides(notes: &[Note]) -> Vec<(Time, u8, u8)> {
    let mut out = Vec::new();
    // The newest of the notes sounding across `at`, other than `skip`.
    let held = |at: Time, skip: Id| {
        notes
            .iter()
            .filter(|n| n.id != skip && n.start < at && n.end() > at)
            .max_by_key(|n| n.start)
    };
    for n in notes {
        if let Some(under) = held(n.start, n.id)
            && under.key != n.key
        {
            out.push((n.start, under.key, n.key));
        }
        // The note ends while an older one is still down, and nothing
        // newer has taken over: back to the older one.
        if let Some(back) = held(n.end(), n.id)
            && back.start <= n.start
            && back.key != n.key
        {
            out.push((n.end(), n.key, back.key));
        }
    }
    out
}

/// The lane under the notes: the lane picker in the label column, then
/// velocity bars or the chosen expression curve.
#[allow(clippy::too_many_arguments)]
fn lower_lane(
    ui: &mut Ui,
    r: Rect,
    v: &View,
    notes: &[Note],
    ch: &Channel,
    s: &mut Session,
    ws: &mut Workspace,
    pid: Id,
) {
    let t = ui.theme.clone();
    let label = Rect {
        x: r.x,
        w: KEYS_W,
        ..r
    };
    ui.scene.rect(r, 0.0, t.panel_alt);
    ui.scene.rect(label, 0.0, t.panel);
    ui.scene.vline(label.right() - 0.5, r.y, r.bottom(), t.line);
    lane_picker(ui, label, ws);
    if ws.roll.lane == Lane::Velocity {
        velocity_lane(ui, r, v, notes, ch, s, ws, pid);
    } else if ws.roll.lane == Lane::Controllers {
        controller_lane(ui, r, v, ch, s, ws, pid);
    } else {
        expression_lane(ui, r, v, notes, ch, s, ws, pid);
    }
}

#[allow(clippy::too_many_arguments)]
fn velocity_lane(
    ui: &mut Ui,
    r: Rect,
    v: &View,
    notes: &[Note],
    ch: &Channel,
    s: &mut Session,
    ws: &mut Workspace,
    pid: Id,
) {
    let lane = Rect {
        x: v.canvas.x,
        w: v.canvas.w,
        ..r
    };
    let color = col(ch.color);
    ui.scene.push_clip(lane);
    let inner = lane.shrink2(0.0, 8.0);
    for n in notes {
        let x = v.x(n.start.as_f64());
        if x < lane.x - 4.0 || x > lane.right() + 4.0 {
            continue;
        }
        let h = inner.h * n.velocity;
        let sel = ws.roll.selection.contains(&n.id);
        let c = if sel { color.lighten(0.25) } else { color };
        ui.scene.rect(
            Rect {
                x: x - 1.0,
                y: inner.bottom() - h,
                w: 2.0,
                h,
            },
            1.0,
            c.alpha(0.8),
        );
        ui.scene.circle(vec2(x, inner.bottom() - h), 3.5, c);
    }
    ui.scene.pop_clip();
    let id = W::new("roll-vel");
    let resp = ui.interact(id, lane);
    if resp.hovered {
        ui.set_cursor(CursorIcon::Crosshair);
    }
    if (resp.pressed || resp.dragging)
        && let Some(p) = ui.pointer()
    {
        let vel = ((inner.bottom() - p.y) / inner.h).clamp(0.02, 1.0);
        let only_sel = !ws.roll.selection.is_empty();
        let targets: Vec<Id> = notes
            .iter()
            .filter(|n| (v.x(n.start.as_f64()) - p.x).abs() <= 5.0)
            .filter(|n| !only_sel || ws.roll.selection.contains(&n.id))
            .map(|n| n.id)
            .collect();
        if !targets.is_empty() {
            s.doc.edit_gesture(id.0, "Change velocity", |p| {
                if let Some(pt) = p.pattern_mut(pid) {
                    for n in pt.notes.iter_mut().filter(|n| targets.contains(&n.id)) {
                        n.velocity = vel;
                    }
                }
            });
        }
    }
    if resp.released {
        s.doc.end_gesture();
    }
}

/// Drawing, pasting and duplicating all extend a loop to a whole bar.
fn insert_notes(
    project: &mut peel_document::Project,
    pid: Id,
    notes: Vec<Note>,
    curves: Vec<peel_document::NoteExpression>,
) {
    let bar = project.time_signature.bar_length();
    if let Some(pt) = project.pattern_mut(pid) {
        if let Some(end) = notes.iter().map(Note::end).max()
            && end > pt.length
        {
            pt.length = end.ceil_to(bar);
        }
        pt.notes.extend(notes);
        pt.sort_notes();
        if !curves.is_empty() {
            crate::note_expr::insert(pt, curves);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn keyboard_shortcuts(
    ui: &mut Ui,
    s: &mut Session,
    ws: &mut Workspace,
    pid: Id,
    ch: &Channel,
    notes: &[Note],
    pattern: &Pattern,
    paste_at: Option<Time>,
    quantize: bool,
) {
    if ui.text_focus() || ws.sheet_open() || ui.any_popup() {
        return;
    }
    let sel: Vec<Note> = notes
        .iter()
        .filter(|n| ws.roll.selection.contains(&n.id))
        .copied()
        .collect();
    if ui.input.take_command("a", false) {
        ws.roll.selection = notes.iter().map(|n| n.id).collect();
    }
    // Paste works without a selection.
    if ui.input.take_command("v", false) && !ws.clipboard.is_empty() {
        let first = ws
            .clipboard
            .iter()
            .map(|n| n.start)
            .min()
            .unwrap_or(Time::ZERO);
        let last = ws
            .clipboard
            .iter()
            .map(|n| n.end())
            .max()
            .unwrap_or(Time::ZERO);
        let at = paste_at
            .unwrap_or_else(|| (first + (last - first).ceil_to(ws.roll.snap)).max(Time::ZERO));
        let mut map = HashMap::new();
        let copies: Vec<Note> = ws
            .clipboard
            .iter()
            .map(|n| {
                let id = Id::new();
                map.insert(n.id, id);
                Note {
                    id,
                    channel: ch.id,
                    start: at + (n.start - first),
                    ..*n
                }
            })
            .collect();
        let curves = crate::note_expr::remap(&ws.clipboard_expr, &map);
        ws.roll.selection = copies.iter().map(|n| n.id).collect();
        s.doc.edit(format!("Paste {} notes", copies.len()), |p| {
            insert_notes(p, pid, copies, curves);
        });
        return;
    }
    if quantize {
        let targets: HashSet<Id> = if sel.is_empty() {
            notes.iter().map(|n| n.id).collect()
        } else {
            sel.iter().map(|n| n.id).collect()
        };
        let quantize = peel_compose::Quantize {
            grid: ws.roll.snap,
            target: peel_compose::QuantizeTarget::Both,
            strength: 1.0,
            swing: 0.0,
            loop_end: pattern.length,
        };
        s.doc.edit("Quantize notes", |p| {
            if let Some(pt) = p.pattern_mut(pid) {
                for n in pt.notes.iter_mut().filter(|n| targets.contains(&n.id)) {
                    quantize.apply(n);
                }
                pt.sort_notes();
                crate::note_expr::prune(pt);
            }
        });
    }
    if sel.is_empty() {
        return;
    }
    let copy = ui.input.take_command("c", false);
    let cut = ui.input.take_command("x", false);
    if copy || cut {
        ws.clipboard = sel.clone();
        ws.clipboard_expr = crate::note_expr::gather(pattern, sel.iter().map(|n| n.id));
    }
    if cut {
        let ids: HashSet<Id> = sel.iter().map(|n| n.id).collect();
        s.doc.edit(format!("Cut {} notes", sel.len()), |p| {
            if let Some(pt) = p.pattern_mut(pid) {
                pt.notes.retain(|n| !ids.contains(&n.id));
                crate::note_expr::prune(pt);
            }
        });
        ws.roll.selection.clear();
        return;
    }
    let ids: HashSet<Id> = sel.iter().map(|n| n.id).collect();
    if ui.input.take_named(NamedKey::Delete) || ui.input.take_named(NamedKey::Backspace) {
        s.doc.edit(
            format!(
                "Delete {} note{}",
                sel.len(),
                if sel.len() == 1 { "" } else { "s" }
            ),
            |p| {
                if let Some(pt) = p.pattern_mut(pid) {
                    pt.notes.retain(|n| !ids.contains(&n.id));
                    crate::note_expr::prune(pt);
                }
            },
        );
        ws.roll.selection.clear();
        return;
    }
    let up = ui
        .input
        .take_key(&Key::Named(NamedKey::ArrowUp), false, None);
    let down = ui
        .input
        .take_key(&Key::Named(NamedKey::ArrowDown), false, None);
    if up || down {
        let octave = ui.input.modifiers.shift;
        let d: i32 = if octave { 12 } else { 1 } * if up { 1 } else { -1 };
        let scale = ws.roll.scale.filter(|_| ui.input.modifiers.alt && !octave);
        let transpose = |key: u8| {
            scale.map_or_else(
                || (i32::from(key) + d).clamp(0, 127) as u8,
                |sc| sc.neighbour(key, up),
            )
        };
        if sel.iter().all(|n| transpose(n.key) == n.key) {
            return;
        }
        s.doc.edit("Transpose notes", |p| {
            if let Some(pt) = p.pattern_mut(pid) {
                for n in pt.notes.iter_mut().filter(|n| ids.contains(&n.id)) {
                    n.key = transpose(n.key);
                }
                pt.sort_notes();
            }
        });
        if let Some(n) = sel.first() {
            let k = transpose(n.key);
            s.audition_key(ch.id, k, 0.7, true);
            s.audition_key(ch.id, k, 0.0, false);
        }
    }
    if ui.input.take_command("d", false) {
        let start = sel.iter().map(|n| n.start).min().unwrap_or(Time::ZERO);
        let end = sel.iter().map(|n| n.end()).max().unwrap_or(Time::ZERO);
        let span = (end - start).ceil_to(ws.roll.snap).max(ws.roll.snap);
        let mut map = HashMap::new();
        let copies: Vec<Note> = sel
            .iter()
            .map(|n| {
                let id = Id::new();
                map.insert(n.id, id);
                Note {
                    id,
                    start: n.start + span,
                    ..*n
                }
            })
            .collect();
        let curves = crate::note_expr::remap(
            &crate::note_expr::gather(pattern, sel.iter().map(|n| n.id)),
            &map,
        );
        let new_ids: HashSet<Id> = copies.iter().map(|n| n.id).collect();
        s.doc.edit("Duplicate notes", |p| {
            insert_notes(p, pid, copies, curves);
        });
        ws.roll.selection = new_ids;
    }
}

/// The note the expression lanes edit: the only selected note, else the
/// last note clicked while it is still selected (or nothing is), else the
/// earliest selected note.
fn focus_note(ws: &Workspace, notes: &[Note]) -> Option<Note> {
    let pick = |id: Id| notes.iter().find(|n| n.id == id).copied();
    let sel = &ws.roll.selection;
    if sel.len() == 1
        && let Some(n) = sel.iter().next().and_then(|id| pick(*id))
    {
        return Some(n);
    }
    if let Some(n) = ws.roll.focus_note.and_then(pick)
        && (sel.is_empty() || sel.contains(&n.id))
    {
        return Some(n);
    }
    notes.iter().find(|n| sel.contains(&n.id)).copied()
}

/// The lane picker in the label column.
fn lane_picker(ui: &mut Ui, label: Rect, ws: &mut Workspace) {
    let mut sel = Lane::ALL
        .iter()
        .position(|l| *l == ws.roll.lane)
        .unwrap_or(0);
    let names: Vec<&str> = Lane::ALL.iter().map(|l| l.name()).collect();
    if ui.segmented_column(W::new("roll-lane"), label.shrink(2.0), &names, &mut sel) {
        ws.roll.lane = Lane::ALL[sel];
    }
}

#[derive(Clone, Default)]
struct PointDrag {
    note: Option<Id>,
    /// Index of the dragged point in `origin` after insertion.
    index: usize,
    origin: Vec<ExpressionPoint>,
    gesture: u64,
    label: String,
    /// Range the lane had when the drag began, so it does not rescale
    /// under the pointer.
    range: f32,
}

/// Value to lane y and back for one lane.
#[derive(Clone, Copy)]
struct Scale {
    lane: Lane,
    top: f32,
    h: f32,
    range: f32,
}

impl Scale {
    fn y(&self, v: f32) -> f32 {
        match self.lane {
            Lane::Pitch => self.top + self.h * 0.5 * (1.0 - v / self.range),
            _ => self.top + self.h * (1.0 - v),
        }
    }

    fn value(&self, y: f32) -> f32 {
        let u = ((y - self.top) / self.h.max(1.0)).clamp(0.0, 1.0);
        match self.lane {
            Lane::Pitch => {
                let v = (1.0 - 2.0 * u) * self.range;
                // A small dead zone makes zero easy to hit.
                if v.abs() < self.range * 0.02 { 0.0 } else { v }
            }
            _ => 1.0 - u,
        }
    }
}

/// Held-value curve of one note: flat from each point to the next, so the
/// drawing shows exactly what plays (no invented ramps).
#[allow(clippy::too_many_arguments)]
fn draw_steps(
    ui: &mut Ui,
    v: &View,
    sc: &Scale,
    n: &Note,
    points: &[ExpressionPoint],
    color: Color,
    width: f32,
    lead: Color,
) {
    let x0 = v.x(n.start.as_f64());
    let x1 = v.x(n.end().as_f64());
    let x_at = |p: &ExpressionPoint| v.x((n.start + p.offset).as_f64());
    let neutral = sc.y(sc.lane.neutral());
    // Before the first point the note plays the neutral value.
    let first = points.first().map_or(x1, x_at);
    if first > x0 {
        ui.scene
            .line(vec2(x0, neutral), vec2(first, neutral), 1.0, lead);
    }
    let mut prev_y = neutral;
    for (i, p) in points.iter().enumerate() {
        let x = x_at(p);
        let y = sc.y(p.value);
        let next = points.get(i + 1).map_or(x1, x_at);
        if (y - prev_y).abs() > 0.5 {
            ui.scene.line(vec2(x, prev_y), vec2(x, y), width, color);
        }
        ui.scene
            .line(vec2(x, y), vec2(next.max(x), y), width, color);
        prev_y = y;
    }
}

/// The channel's recorded controller moves in this pattern, one controller
/// at a time: a stepped line over the pattern, with Clear.
/// Controllers offered by the CC lane's Add menu.
const ADD_CONTROLLERS: [u8; 8] = [1, 2, 4, 7, 10, 11, 71, 74];

/// A controller point being placed or moved.
#[derive(Clone, Default)]
struct CcDrag {
    active: bool,
    number: u8,
    /// Index of the dragged point in `origin`.
    index: usize,
    origin: Vec<peel_document::ControllerPoint>,
    gesture: u64,
    label: String,
}

/// Replaces one lane's moves; no moves removes the lane.
fn set_lane(pt: &mut Pattern, channel: Id, number: u8, moves: &[peel_document::ControllerPoint]) {
    let at = pt
        .controllers
        .iter()
        .position(|l| l.channel == channel && l.number == number);
    match (at, moves.is_empty()) {
        (Some(i), true) => {
            pt.controllers.remove(i);
        }
        (Some(i), false) => pt.controllers[i].points = moves.to_vec(),
        (None, false) => pt.controllers.push(peel_document::ControllerLane {
            channel,
            number,
            points: moves.to_vec(),
        }),
        (None, true) => {}
    }
}

/// A 0..=1 value on the 7-bit MIDI scale.
fn cc_step(value: f32) -> f32 {
    (value.clamp(0.0, 1.0) * 127.0).round() / 127.0
}

fn controller_lane(
    ui: &mut Ui,
    r: Rect,
    v: &View,
    ch: &Channel,
    s: &mut Session,
    ws: &mut Workspace,
    pid: Id,
) {
    let t = ui.theme.clone();
    let lane = Rect {
        x: v.canvas.x,
        w: v.canvas.w,
        ..r
    };
    let inner = lane.shrink2(0.0, 8.0);
    let color = col(ch.color);
    let Some(pattern) = s.playback_pattern(pid).cloned() else {
        return;
    };
    let mut lanes: Vec<&peel_document::ControllerLane> = pattern
        .controllers
        .iter()
        .filter(|l| l.channel == ch.id)
        .collect();
    lanes.sort_by_key(|l| l.number);
    // The controller drawn into: the chosen one, even before it has moves,
    // else the lowest recorded, else the mod wheel.
    let target = ws
        .roll
        .controller
        .or_else(|| lanes.first().map(|l| l.number))
        .unwrap_or(1);
    let current = lanes.iter().copied().find(|l| l.number == target);
    let moves: Vec<peel_document::ControllerPoint> =
        current.map_or_else(Vec::new, |l| l.points.clone());
    let target_name = crate::note_expr::controller_name(target);
    let y = |value: f32| inner.bottom() - value.clamp(0.0, 1.0) * inner.h;
    let value_at = |py: f32| cc_step((inner.bottom() - py) / inner.h.max(1.0));
    let id = W::new("roll-cc");
    let drag_id = id.with("drag");
    // Registered before the controls drawn over it, so they take the clicks.
    let resp = ui.interact(id, lane);
    ui.describe(
        id,
        peel_ui::Role::Canvas,
        "Controller lane",
        &format!("{target_name}, {} moves", moves.len()),
    );

    // Reference lines at the bottom and middle of the range.
    ui.scene
        .hline(lane.x, lane.right(), y(0.0).round() + 0.5, t.line_strong);
    ui.scene
        .hline(lane.x, lane.right(), y(0.5).round() + 0.5, t.line);
    let pointer = ui.pointer().filter(|p| lane.contains(*p));
    let hot_point = pointer.and_then(|p| {
        moves.iter().position(|m| {
            let c = vec2(v.x(m.position.as_f64()), y(m.value));
            (c.x - p.x).abs() <= 6.0 && (c.y - p.y).abs() <= 6.0
        })
    });
    let active = ui.state::<CcDrag>(drag_id).clone();
    ui.scene.push_clip(lane);
    {
        // Each value holds to the next move; the last to the pattern's end.
        let end = v.x(pattern.length.as_f64());
        let mut prev: Option<f32> = None;
        for (i, p) in moves.iter().enumerate() {
            let x0 = v.x(p.position.as_f64());
            let x1 = moves
                .get(i + 1)
                .map_or(end, |n| v.x(n.position.as_f64()))
                .max(x0);
            let py = y(p.value);
            if x1 >= lane.x && x0 <= lane.right() {
                ui.scene.rect(
                    Rect {
                        x: x0,
                        y: py,
                        w: (x1 - x0).max(1.0),
                        h: (inner.bottom() - py).max(0.0),
                    },
                    0.0,
                    color.alpha(0.12),
                );
                if let Some(prev) = prev {
                    ui.scene.line(vec2(x0, y(prev)), vec2(x0, py), 2.0, color);
                }
                ui.scene.line(vec2(x0, py), vec2(x1, py), 2.0, color);
            }
            prev = Some(p.value);
        }
        // Sparse lanes show every handle; a dense recording shows the line
        // alone and only the handle under the pointer or being dragged.
        let span = (end - v.x(0.0)).max(1.0);
        let sparse = span / moves.len().max(1) as f32 >= 10.0;
        for (i, m) in moves.iter().enumerate() {
            let on = hot_point == Some(i)
                || (active.active && active.number == target && active.index == i);
            if !sparse && !on {
                continue;
            }
            let c = vec2(v.x(m.position.as_f64()), y(m.value));
            ui.scene.circle(
                c,
                if on { 4.5 } else { 3.5 },
                if on { color.lighten(0.3) } else { color },
            );
            ui.scene.circle(c, 1.5, t.panel_alt);
        }
    }
    ui.scene.pop_clip();

    // Top-left: which controller, and Add for another.
    let mut numbers: Vec<u8> = lanes.iter().map(|l| l.number).collect();
    if !numbers.contains(&target) {
        numbers.push(target);
        numbers.sort_unstable();
    }
    let names: Vec<String> = numbers
        .iter()
        .map(|n| crate::note_expr::controller_name(*n))
        .collect();
    let mut left = Rect {
        x: lane.x + 6.0,
        y: lane.y + 3.0,
        w: (lane.w - 200.0).max(60.0),
        h: 18.0,
    };
    let add = left.cut_left(46.0);
    ui.scene
        .rect(add.expand(2.0), t.radius_s, t.panel_alt.alpha(0.9));
    let add_id = W::new("roll-cc-add");
    let add_resp = ui.button(add_id, add, "Add");
    ui.tooltip(&add_resp, "Draw another controller");
    if add_resp.clicked {
        ui.open_popup(add_id.with("menu"), add);
    }
    let offered: Vec<u8> = ADD_CONTROLLERS
        .into_iter()
        .filter(|n| !numbers.contains(n))
        .collect();
    let items: Vec<MenuItem> = std::iter::once(MenuItem::Heading("Controller".into()))
        .chain(offered.iter().map(|n| {
            MenuItem::new(format!(
                "{} (CC {n})",
                crate::note_expr::controller_name(*n)
            ))
        }))
        .collect();
    if let Some(i) = ui.menu(add_id.with("menu"), vec2(add.x, add.bottom() + 4.0), &items)
        && let Some(n) = i.checked_sub(1).and_then(|i| offered.get(i))
    {
        ws.roll.controller = Some(*n);
    }
    left.cut_left(8.0);
    if numbers.len() > 1 {
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let w = refs
            .iter()
            .map(|n| ui.measure(n, t.caption).x + 16.0)
            .sum::<f32>()
            .min(left.w)
            .max(60.0);
        let mut sel = numbers.iter().position(|n| *n == target).unwrap_or(0);
        let at = left.with_w(w);
        ui.scene
            .rect(at.expand(2.0), t.radius_s, t.panel_alt.alpha(0.9));
        if ui.segmented(W::new("roll-cc-pick"), at, &refs, &mut sel) {
            ws.roll.controller = numbers.get(sel).copied();
        }
    } else {
        let text = if moves.is_empty() {
            format!("{target_name}: click to draw moves")
        } else {
            target_name.clone()
        };
        ui.text(left, &text, t.caption, t.text_faint, Align::Start);
    }

    // Top-right: the scale and Clear.
    let scale_text = "0–127";
    let text_w = ui.measure(scale_text, t.caption).x;
    let clear_w = if moves.is_empty() { 0.0 } else { 52.0 };
    let mut bar = Rect {
        x: lane.right() - 10.0 - clear_w - text_w,
        y: lane.y + 3.0,
        w: 6.0 + clear_w + text_w,
        h: 18.0,
    };
    ui.scene
        .rect(bar.expand(2.0), t.radius_s, t.panel_alt.alpha(0.9));
    if !moves.is_empty() {
        let clear = ui.button(W::new("roll-cc-clear"), bar.cut_right(46.0), "Clear");
        ui.tooltip(
            &clear,
            &format!("Remove the {} moves", target_name.to_lowercase()),
        );
        if clear.clicked {
            let channel = ch.id;
            s.doc
                .edit(format!("Clear {}", target_name.to_lowercase()), |p| {
                    if let Some(pt) = p.pattern_mut(pid) {
                        set_lane(pt, channel, target, &[]);
                    }
                });
            ws.roll.controller = None;
        }
        bar.cut_right(6.0);
    }
    ui.text(bar, scale_text, t.caption, t.text_faint, Align::End);

    // Editing: click to add a move and drag it, drag a handle to move it,
    // right-click or Delete to remove it. Alt places off the grid.
    let snap = ws.roll.snap;
    let tick = Time::new(1, 960);
    let last = (pattern.length - tick).max(Time::ZERO);
    let position_at = |x: f32, free: bool| -> Time {
        let abs = Time::from_f64(v.beat(x).max(0.0), 960);
        let abs = if free { abs } else { abs.round_to(snap) };
        abs.max(Time::ZERO).min(last)
    };
    if resp.hovered {
        ui.set_cursor(if hot_point.is_some() {
            CursorIcon::Grab
        } else {
            CursorIcon::Crosshair
        });
    }
    let name = target_name.to_lowercase();
    if resp.pressed
        && let Some(p) = ui.pointer()
    {
        let gesture = id.0 ^ (ui.time() * 1000.0) as u64;
        if let Some(i) = hot_point {
            *ui.state::<CcDrag>(drag_id) = CcDrag {
                active: true,
                number: target,
                index: i,
                origin: moves.clone(),
                gesture,
                label: format!("Move {name}"),
            };
        } else {
            let new = peel_document::ControllerPoint {
                position: position_at(p.x, ui.input.modifiers.alt),
                value: value_at(p.y),
            };
            let mut origin: Vec<_> = moves
                .iter()
                .copied()
                .filter(|m| m.position != new.position)
                .collect();
            let index = origin.partition_point(|m| m.position < new.position);
            origin.insert(index, new);
            let label = format!("Add {name} move");
            let (channel, pts) = (ch.id, origin.clone());
            s.doc.edit_gesture(gesture, label.clone(), |doc| {
                if let Some(pt) = doc.pattern_mut(pid) {
                    set_lane(pt, channel, target, &pts);
                }
            });
            ws.roll.controller = Some(target);
            *ui.state::<CcDrag>(drag_id) = CcDrag {
                active: true,
                number: target,
                index,
                origin,
                gesture,
                label,
            };
        }
    }

    let st = ui.state::<CcDrag>(drag_id).clone();
    if st.active {
        if ui.input.down[0] {
            if let Some(p) = ui.pointer() {
                let lo = if st.index == 0 {
                    Time::ZERO
                } else {
                    st.origin[st.index - 1].position + tick
                };
                let hi = st
                    .origin
                    .get(st.index + 1)
                    .map_or(last, |m| m.position - tick);
                let position = position_at(p.x, ui.input.modifiers.alt)
                    .max(lo)
                    .min(hi.max(lo));
                let value = value_at(p.y);
                let mut pts = st.origin.clone();
                pts[st.index] = peel_document::ControllerPoint { position, value };
                let channel = ch.id;
                let number = st.number;
                s.doc.edit_gesture(st.gesture, st.label.clone(), |doc| {
                    if let Some(pt) = doc.pattern_mut(pid) {
                        set_lane(pt, channel, number, &pts);
                    }
                });
                // Value tag beside the point while it moves.
                let at = vec2(v.x(position.as_f64()), y(value));
                let text = format!("{}", (value * 127.0).round() as i32);
                ui.with_layer(peel_ui::LayerId::ABOVE, |ui| {
                    let w = 40.0;
                    let tag = Rect {
                        x: (at.x + 8.0).min(lane.right() - w),
                        y: (at.y - 20.0).max(lane.y),
                        w,
                        h: 16.0,
                    };
                    ui.scene.rect(tag, t.radius_s, t.raised);
                    ui.text(tag, &text, t.readout_small, t.text, Align::Center);
                });
                ui.set_cursor(CursorIcon::Grabbing);
            }
        } else {
            *ui.state::<CcDrag>(drag_id) = CcDrag::default();
            s.doc.end_gesture();
        }
    } else if let Some(i) = hot_point {
        let m = moves[i];
        let r = Rect {
            x: v.x(m.position.as_f64()) - 6.0,
            y: y(m.value) - 6.0,
            w: 12.0,
            h: 12.0,
        };
        let hover = peel_ui::Response {
            id: id.with(("pt", i)),
            rect: r,
            hovered: true,
            ..resp
        };
        ui.tooltip(
            &hover,
            &format!(
                "{} at {:.2} beats",
                (m.value * 127.0).round() as i32,
                m.position.as_f64()
            ),
        );
        let delete = resp.secondary_clicked
            || (!ws.sheet_open()
                && (ui.input.take_named(NamedKey::Delete)
                    || ui.input.take_named(NamedKey::Backspace)));
        if delete {
            let mut pts = moves.clone();
            pts.remove(i);
            let channel = ch.id;
            s.doc.edit(format!("Delete {name} move"), |doc| {
                if let Some(pt) = doc.pattern_mut(pid) {
                    set_lane(pt, channel, target, &pts);
                }
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn expression_lane(
    ui: &mut Ui,
    r: Rect,
    v: &View,
    notes: &[Note],
    ch: &Channel,
    s: &mut Session,
    ws: &mut Workspace,
    pid: Id,
) {
    let t = ui.theme.clone();
    let lane_kind = ws.roll.lane;
    let lane = Rect {
        x: v.canvas.x,
        w: v.canvas.w,
        ..r
    };
    let inner = lane.shrink2(0.0, 8.0);
    let color = col(ch.color);
    let Some(pattern) = s.playback_pattern(pid).cloned() else {
        return;
    };
    let id = W::new("roll-expr");
    let drag_id = id.with("drag");
    let focus = focus_note(ws, notes);
    let focus_points = focus.map_or_else(Vec::new, |n| points(&pattern, n.id, lane_kind));
    let dragging = ui.state::<PointDrag>(drag_id).note.is_some();
    let range = match lane_kind {
        Lane::Pitch if dragging => ui.state::<PointDrag>(drag_id).range,
        Lane::Pitch => ws
            .roll
            .pitch_range
            .unwrap_or_else(|| fit_range(&focus_points)),
        _ => 1.0,
    };
    let sc = Scale {
        lane: lane_kind,
        top: inner.y,
        h: inner.h,
        range,
    };

    // Reference line at the neutral value (centre for pitch and timbre).
    if lane_kind != Lane::Pressure {
        ui.scene.hline(
            lane.x,
            lane.right(),
            sc.y(lane_kind.neutral()).round() + 0.5,
            t.line_strong,
        );
    }

    ui.scene.push_clip(lane);
    // Other notes' curves, faint, for context.
    for n in notes.iter().filter(|n| Some(n.id) != focus.map(|f| f.id)) {
        let pts = points(&pattern, n.id, lane_kind);
        if pts.is_empty() {
            continue;
        }
        let (x0, x1) = (v.x(n.start.as_f64()), v.x(n.end().as_f64()));
        if x1 < lane.x || x0 > lane.right() {
            continue;
        }
        draw_steps(
            ui,
            v,
            &sc,
            n,
            &pts,
            color.alpha(0.35),
            1.0,
            Color::TRANSPARENT,
        );
    }
    // The focus note: its span, its curve and its points.
    let pointer = ui.pointer().filter(|p| lane.contains(*p));
    let mut hot_point = None;
    if let Some(n) = focus {
        let (x0, x1) = (v.x(n.start.as_f64()), v.x(n.end().as_f64()));
        ui.scene.rect(
            Rect {
                x: x0,
                y: lane.y,
                w: (x1 - x0).max(1.0),
                h: lane.h,
            },
            0.0,
            color.alpha(0.07),
        );
        ui.scene
            .vline(x0.round() + 0.5, lane.y, lane.bottom(), color.alpha(0.5));
        ui.scene
            .vline(x1.round() - 0.5, lane.y, lane.bottom(), color.alpha(0.25));
        draw_steps(ui, v, &sc, &n, &focus_points, color, 2.0, color.alpha(0.45));
        hot_point = pointer.and_then(|p| {
            focus_points.iter().position(|pt| {
                let c = vec2(v.x((n.start + pt.offset).as_f64()), sc.y(pt.value));
                (c.x - p.x).abs() <= 6.0 && (c.y - p.y).abs() <= 6.0
            })
        });
        let active = ui.state::<PointDrag>(drag_id).clone();
        // Sparse curves show every handle; a dense recorded take shows the
        // line alone and only the handle under the pointer or being dragged.
        let span = (x1 - x0).max(1.0);
        let sparse = span / focus_points.len().max(1) as f32 >= 10.0;
        for (i, pt) in focus_points.iter().enumerate() {
            let on = hot_point == Some(i) || (active.note == Some(n.id) && active.index == i);
            if !sparse && !on {
                continue;
            }
            let c = vec2(v.x((n.start + pt.offset).as_f64()), sc.y(pt.value));
            ui.scene.circle(
                c,
                if on { 4.5 } else { 3.5 },
                if on { color.lighten(0.3) } else { color },
            );
            ui.scene.circle(c, 1.5, t.panel_alt);
        }
    }
    ui.scene.pop_clip();

    // Registered before Clear, so the button over the lane takes its clicks.
    let resp = ui.interact(id, lane);

    // Top-right: the lane's scale and Clear, on a backdrop so a curve
    // running under them never crosses the text.
    let scale_text = match lane_kind {
        Lane::Pitch => format!("±{} st", range.round() as i32),
        _ => "0–100%".to_string(),
    };
    let text_w = ui.measure(&scale_text, t.caption).x;
    let clear_w = if focus_points.is_empty() { 0.0 } else { 52.0 };
    let mut bar = Rect {
        x: lane.right() - 10.0 - clear_w - text_w,
        y: lane.y + 3.0,
        w: 6.0 + clear_w + text_w,
        h: 18.0,
    };
    ui.scene
        .rect(bar.expand(2.0), t.radius_s, t.panel_alt.alpha(0.9));
    if !focus_points.is_empty() {
        let clear = ui.button(W::new("roll-expr-clear"), bar.cut_right(46.0), "Clear");
        ui.tooltip(
            &clear,
            &format!(
                "Remove this note's {} curve",
                lane_kind.name().to_lowercase()
            ),
        );
        if clear.clicked
            && let Some(n) = focus
        {
            let kind = lane_kind;
            s.doc
                .edit(format!("Clear {}", kind.name().to_lowercase()), |p| {
                    if let Some(pt) = p.pattern_mut(pid) {
                        set_curve(pt, n.id, kind, &[]);
                    }
                });
        }
        bar.cut_right(6.0);
    }
    ui.text(bar, &scale_text, t.caption, t.text_faint, Align::End);

    // One quiet line when there is nothing to show.
    let empty = match focus {
        None => Some("Select a note to edit its expression".to_string()),
        Some(_) if focus_points.is_empty() => Some(format!(
            "No {} recorded for this note",
            lane_kind.name().to_lowercase()
        )),
        _ => None,
    };
    if let Some(text) = empty {
        ui.text(
            Rect {
                x: lane.x + 8.0,
                y: lane.y + 3.0,
                w: (lane.w - 180.0).max(40.0),
                h: 18.0,
            },
            &text,
            t.caption,
            t.text_faint,
            Align::Start,
        );
    }

    ui.describe(
        id,
        peel_ui::Role::Canvas,
        &format!("{} lane", lane_kind.name()),
        &focus.map_or("No note".to_string(), |n| {
            format!("{}, {} points", note_name(n.key), focus_points.len())
        }),
    );
    // Scroll changes the pitch range.
    if lane_kind == Lane::Pitch && resp.hovered && ui.input.scroll.y != 0.0 && !dragging {
        let i = PITCH_RANGES
            .iter()
            .position(|r| (*r - range).abs() < 0.5)
            .unwrap_or(0) as i32;
        let step = if ui.input.scroll.y > 0.0 { -1 } else { 1 };
        let j = (i + step).clamp(0, PITCH_RANGES.len() as i32 - 1) as usize;
        ws.roll.pitch_range = Some(PITCH_RANGES[j]);
        ui.input.scroll = peel_ui::Vec2::ZERO;
    }

    // Which note's span the pointer is over (for picking another note).
    let over_note = |x: f32| -> Option<Note> {
        let beat = v.beat(x);
        let mut under = notes
            .iter()
            .filter(|n| n.start.as_f64() <= beat && beat < n.end().as_f64());
        let first = under.clone().next().copied();
        under
            .find(|n| !points(&pattern, n.id, lane_kind).is_empty())
            .copied()
            .or(first)
    };
    let snap = ws.roll.snap;
    let offset_at = |n: &Note, x: f32, free: bool| -> Time {
        let beat = v.beat(x).max(0.0);
        let abs = Time::from_f64(beat, 960);
        let abs = if free { abs } else { abs.round_to(snap) };
        (abs - n.start).max(Time::ZERO).min(n.length)
    };

    if resp.hovered {
        let in_focus = pointer.zip(focus).is_some_and(|(p, n)| {
            v.beat(p.x) >= n.start.as_f64() && v.beat(p.x) < n.end().as_f64()
        });
        ui.set_cursor(if hot_point.is_some() {
            CursorIcon::Grab
        } else if in_focus {
            CursorIcon::Crosshair
        } else {
            CursorIcon::Default
        });
    }

    if resp.pressed
        && let Some(p) = ui.pointer()
    {
        let free = ui.input.modifiers.alt;
        let gesture = id.0 ^ (ui.time() * 1000.0) as u64;
        let name = lane_kind.name().to_lowercase();
        match (focus, hot_point) {
            (Some(n), Some(i)) => {
                *ui.state::<PointDrag>(drag_id) = PointDrag {
                    note: Some(n.id),
                    index: i,
                    origin: focus_points.clone(),
                    gesture,
                    label: format!("Move {name} point"),
                    range,
                };
            }
            (Some(n), None)
                if v.beat(p.x) >= n.start.as_f64() && v.beat(p.x) < n.end().as_f64() =>
            {
                // Insert a point and keep dragging it.
                let new = ExpressionPoint {
                    offset: offset_at(&n, p.x, free),
                    value: sc.value(p.y),
                };
                let mut origin: Vec<ExpressionPoint> = focus_points
                    .iter()
                    .copied()
                    .filter(|q| q.offset != new.offset)
                    .collect();
                let index = origin.partition_point(|q| q.offset < new.offset);
                origin.insert(index, new);
                let label = format!("Add {name} point");
                let pts = origin.clone();
                s.doc.edit_gesture(gesture, label.clone(), |doc| {
                    if let Some(pt) = doc.pattern_mut(pid) {
                        set_curve(pt, n.id, lane_kind, &pts);
                    }
                });
                *ui.state::<PointDrag>(drag_id) = PointDrag {
                    note: Some(n.id),
                    index,
                    origin,
                    gesture,
                    label,
                    range,
                };
            }
            _ => {
                // Pick the note under the pointer to edit it.
                if let Some(n) = over_note(p.x) {
                    ws.roll.focus_note = Some(n.id);
                    ws.roll.selection = std::iter::once(n.id).collect();
                }
            }
        }
    }

    let st = ui.state::<PointDrag>(drag_id).clone();
    if let Some(note) = st.note {
        if ui.input.down[0] {
            if let (Some(p), Some(n)) = (ui.pointer(), notes.iter().find(|n| n.id == note)) {
                let free = ui.input.modifiers.alt;
                let tick = Time::new(1, 960);
                let lo = if st.index == 0 {
                    Time::ZERO
                } else {
                    st.origin[st.index - 1].offset + tick
                };
                let hi = st
                    .origin
                    .get(st.index + 1)
                    .map_or(n.length, |q| q.offset - tick);
                let offset = offset_at(n, p.x, free).max(lo).min(hi.max(lo));
                let s2 = Scale {
                    range: st.range,
                    ..sc
                };
                let value = s2.value(p.y);
                let mut pts = st.origin.clone();
                pts[st.index] = ExpressionPoint { offset, value };
                s.doc.edit_gesture(st.gesture, st.label.clone(), |doc| {
                    if let Some(pt) = doc.pattern_mut(pid) {
                        set_curve(pt, note, lane_kind, &pts);
                    }
                });
                // Value tag beside the point while it moves.
                let at = vec2(v.x((n.start + offset).as_f64()), s2.y(value));
                let text = lane_kind.format(value);
                ui.with_layer(peel_ui::LayerId::ABOVE, |ui| {
                    let w = 58.0;
                    let tag = Rect {
                        x: (at.x + 8.0).min(lane.right() - w),
                        y: (at.y - 20.0).max(lane.y),
                        w,
                        h: 16.0,
                    };
                    ui.scene.rect(tag, t.radius_s, t.raised);
                    ui.text(tag, &text, t.readout_small, t.text, Align::Center);
                });
                ui.set_cursor(CursorIcon::Grabbing);
            }
        } else {
            *ui.state::<PointDrag>(drag_id) = PointDrag::default();
            s.doc.end_gesture();
        }
    } else if let (Some(i), Some(n), Some(p)) = (hot_point, focus, pointer) {
        // Hover readout for a point.
        let pt = focus_points[i];
        let _ = p;
        let tip = format!(
            "{} at {:.2} beats into the note",
            lane_kind.format(pt.value),
            pt.offset.as_f64()
        );
        let r = Rect {
            x: v.x((n.start + pt.offset).as_f64()) - 6.0,
            y: sc.y(pt.value) - 6.0,
            w: 12.0,
            h: 12.0,
        };
        let hover = peel_ui::Response {
            id: id.with(("pt", i)),
            rect: r,
            hovered: true,
            ..resp
        };
        ui.tooltip(&hover, &tip);
        // Right-click or Delete removes the point; an open sheet keeps the
        // keys.
        let delete = resp.secondary_clicked
            || (!ws.sheet_open()
                && (ui.input.take_named(NamedKey::Delete)
                    || ui.input.take_named(NamedKey::Backspace)));
        if delete {
            let mut pts = focus_points.clone();
            pts.remove(i);
            let kind = lane_kind;
            s.doc.edit(
                format!("Delete {} point", kind.name().to_lowercase()),
                |doc| {
                    if let Some(pt) = doc.pattern_mut(pid) {
                        set_curve(pt, n.id, kind, &pts);
                    }
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    //! Grid and note length, driven through the real toolbar and canvas.

    use peel_document::{Id, Note, Time};
    use peel_ui::{Id as W, Rect, Vec2, vec2};

    use super::{MIN_CELL, grid_menu, length_menu, line_spacing};
    use crate::rack::tests::Harness;
    use crate::workspace::{DockTab, NoteLength};

    const KEY: u8 = 64;

    #[test]
    fn slides_follow_the_newest_held_note() {
        let ch = Id::new();
        let n = |start: i64, len: i64, key: u8| {
            Note::new(ch, Time::new(start, 4), Time::new(len, 4), key, 0.8)
        };
        // Separate notes never slide, nor do notes that only touch.
        let apart = [n(0, 4, 36), n(4, 4, 43), n(12, 2, 36)];
        assert!(super::slides(&apart).is_empty());
        // A note over a held one slides up at its start; ending first, it
        // slides back down to the note still held.
        let over = [n(0, 16, 36), n(8, 4, 48)];
        assert_eq!(
            super::slides(&over),
            [(Time::new(8, 4), 36, 48), (Time::new(12, 4), 48, 36)]
        );
        // Outlasting the held note, it only slides up.
        let last = [n(0, 8, 36), n(6, 8, 43)];
        assert_eq!(super::slides(&last), [(Time::new(6, 4), 36, 43)]);
        // A third note takes over before the second ends: the second's
        // end changes nothing, and each slide starts from the note on top.
        let three = [n(0, 16, 36), n(4, 6, 40), n(8, 4, 43)];
        assert_eq!(
            super::slides(&three),
            [
                (Time::new(4, 4), 36, 40),
                (Time::new(8, 4), 40, 43),
                (Time::new(12, 4), 43, 36),
            ]
        );
        // The same key again is a restrike or a tie, not a slide.
        assert!(super::slides(&[n(0, 8, 36), n(4, 8, 36)]).is_empty());
    }

    #[test]
    fn only_gliding_mono_instruments_show_slides() {
        use peel_session::template::{add_channel, device};
        let mut p = peel_session::template::empty();
        let mut ch = |type_id: &str, set: &[(&str, f32)]| {
            let mut dev = device(type_id, None);
            for (k, v) in set {
                dev.params.insert((*k).to_string(), *v);
            }
            let id = add_channel(&mut p, "X", 0, dev, 36);
            p.channel(id).unwrap().clone()
        };
        // Bass slides in Legato and Slide mode once it has some glide.
        assert_eq!(super::slide_time(&ch("peel.synth.bass", &[])), None);
        let legato = ch("peel.synth.bass", &[("voice.glide", 0.12)]);
        assert_eq!(super::slide_time(&legato), Some(0.12));
        let retrigger = ch(
            "peel.synth.bass",
            &[("voice.glide", 0.12), ("voice.mode", 0.0)],
        );
        assert_eq!(super::slide_time(&retrigger), None);
        // The 808 slides unless Glide is off.
        let sub = ch("peel.bass.808", &[]);
        let time = sub.device.params["glide.time"];
        assert!(time > 0.0);
        assert_eq!(super::slide_time(&sub), Some(time));
        let off = ch("peel.bass.808", &[("glide.mode", 0.0)]);
        assert_eq!(super::slide_time(&off), None);
        // Polyphonic instruments never do.
        assert_eq!(super::slide_time(&ch("peel.synth.poly", &[])), None);
    }

    fn open(h: &mut Harness) -> Id {
        let kick = h.channel("Kick");
        h.studio.ws.selected_channel = Some(kick);
        h.click(W::new(("dock-tab", "Piano roll")));
        h.frames(2);
        assert_eq!(h.studio.ws.dock, DockTab::PianoRoll);
        kick
    }

    /// Screen point at `beat` in `key`'s row.
    fn at(h: &Harness, beat: f64, key: u8) -> Vec2 {
        let c = h.rect(W::new("roll-canvas"));
        let r = &h.studio.ws.roll;
        vec2(
            c.x + (beat as f32 - r.scroll_beats) * r.zoom_x,
            c.y + (r.top_key - key as f32 + 0.5) * r.row_h,
        )
    }

    fn pick_grid(h: &mut Harness, snap: Time) {
        h.click(W::new("roll-snap"));
        h.frame();
        let (_, map) = grid_menu(h.studio.ws.roll.snap);
        let i = map.iter().position(|m| *m == Some(snap)).unwrap();
        h.click(W::new("roll-snap").with("menu").with(("item", i)));
        h.frame();
        assert_eq!(h.studio.ws.roll.snap, snap);
    }

    fn pick_length(h: &mut Harness, len: NoteLength) {
        h.click(W::new("roll-len"));
        h.frame();
        let (_, map) = length_menu(&h.studio.ws.roll);
        let i = map.iter().position(|m| *m == Some(len)).unwrap();
        h.click(W::new("roll-len").with("menu").with(("item", i)));
        h.frame();
        assert_eq!(h.studio.ws.roll.length, len);
    }

    fn row(h: &Harness, ch: Id) -> Vec<Note> {
        let mut v: Vec<Note> = h.notes(ch).into_iter().filter(|n| n.key == KEY).collect();
        v.sort_by_key(|n| n.start);
        v
    }

    #[test]
    fn a_fine_grid_takes_close_notes_and_length_is_its_own_setting() {
        let mut h = Harness::new();
        let ch = open(&mut h);
        assert!(row(&h, ch).is_empty());
        let sixty_fourth = Time::new(1, 16);
        pick_grid(&mut h, sixty_fourth);
        let cell = h.studio.ws.roll.zoom_x * sixty_fourth.as_f64() as f32;
        assert!(cell >= MIN_CELL, "cells stay clickable: {cell}px");
        assert_eq!(h.studio.ws.roll.length, NoteLength::Grid);

        // Four sixty-fourths back to back, one click (and undo step) each.
        let undo = h.history();
        for k in 1..=4 {
            let p = at(&h, (k as f64 + 0.5) / 16.0, KEY);
            h.click_at(p);
        }
        let notes = row(&h, ch);
        assert_eq!(
            notes
                .iter()
                .map(|n| (n.start, n.length))
                .collect::<Vec<_>>(),
            (1..=4)
                .map(|k| (Time::new(k, 16), sixty_fourth))
                .collect::<Vec<_>>()
        );
        assert_eq!(h.history(), undo + 4);

        // Each stays its own target: drag the third up a key.
        let third = notes[2];
        let from = at(&h, third.start.as_f64() + 1.0 / 64.0, KEY);
        let to = from - vec2(0.0, h.studio.ws.roll.row_h);
        h.drag(from, to, 4);
        let moved = h.notes(ch);
        let get = |id| moved.iter().find(|n| n.id == id).copied().unwrap();
        assert_eq!(get(third.id).key, KEY + 1);
        assert_eq!(get(third.id).start, third.start, "moved only in pitch");
        for n in [notes[0], notes[1], notes[3]] {
            assert_eq!(get(n.id), n, "neighbours untouched");
        }
        h.studio.session.doc.undo();
        h.frame();

        // Lengthen the last by its right edge, two cells.
        let last = notes[3];
        let c = h.rect(W::new("roll-canvas"));
        let r = &h.studio.ws.roll;
        let edge = c.x + (last.end().as_f64() as f32 - r.scroll_beats) * r.zoom_x - 1.5;
        let y = at(&h, 0.0, KEY).y;
        let cell = h.studio.ws.roll.zoom_x / 16.0;
        h.drag(vec2(edge, y), vec2(edge + cell * 2.0, y), 4);
        let n = row(&h, ch).into_iter().find(|n| n.id == last.id).unwrap();
        assert_eq!(n.length, Time::new(3, 16));
        assert_eq!(n.start, last.start);

        // Quarter notes on the fine grid.
        pick_length(&mut h, NoteLength::Fixed(Time::beats(1)));
        h.click_at(at(&h, 9.5 / 16.0, KEY));
        let q = row(&h, ch)
            .into_iter()
            .find(|n| n.start == Time::new(9, 16))
            .unwrap();
        assert_eq!(q.length, Time::beats(1));

        // A grid change keeps the chosen length and edits nothing.
        let before = h.pattern();
        pick_grid(&mut h, Time::new(1, 6));
        assert_eq!(h.studio.ws.roll.length, NoteLength::Fixed(Time::beats(1)));
        assert_eq!(h.pattern(), before);
        h.click_at(at(&h, 2.0 + 1.5 / 6.0, KEY));
        let t = row(&h, ch)
            .into_iter()
            .find(|n| n.start == Time::new(13, 6))
            .expect("exact sixteenth-triplet start");
        assert_eq!(t.length, Time::beats(1));

        // Short notes on a coarser grid.
        pick_length(&mut h, NoteLength::Fixed(Time::new(1, 8)));
        h.click_at(at(&h, 1.0 + 4.5 / 6.0, KEY));
        let s = row(&h, ch)
            .into_iter()
            .find(|n| n.start == Time::new(5, 3))
            .unwrap();
        assert_eq!(s.length, Time::new(1, 8));

        // Back to following the grid.
        pick_length(&mut h, NoteLength::Grid);
        h.click_at(at(&h, 1.0 + 5.5 / 6.0, KEY));
        let g = row(&h, ch)
            .into_iter()
            .find(|n| n.start == Time::new(11, 6))
            .unwrap();
        assert_eq!(g.length, Time::new(1, 6));
    }

    #[test]
    fn clicking_an_off_grid_note_does_not_retime_it() {
        let mut h = Harness::new();
        let ch = open(&mut h);
        let pid = h.session().selected_pattern();
        let off = Note::new(ch, Time::new(5, 12), Time::new(1, 12), KEY, 0.6);
        h.studio.session.doc.edit("setup", |p| {
            let pt = p.pattern_mut(pid).unwrap();
            pt.notes.push(off);
            pt.sort_notes();
        });
        // Wide enough to hit comfortably at the default sixteenth grid.
        h.studio.ws.roll.zoom_x = 192.0;
        h.studio.ws.roll.scroll_beats = 0.0;
        h.frame();
        let undo = h.history();
        let p = at(&h, (5.0 / 12.0) + 1.0 / 48.0, KEY);
        h.click_at(p);
        assert_eq!(row(&h, ch), vec![off], "a click selects, nothing more");
        assert_eq!(h.history(), undo);
        assert!(h.studio.ws.roll.selection.contains(&off.id));
        // Dragging it is a deliberate move onto the grid.
        h.drag(p, p + vec2(h.studio.ws.roll.zoom_x, 0.0), 6);
        let n = row(&h, ch)[0];
        assert!(
            n.start.rem_euclid(Time::new(1, 4)).is_zero(),
            "{:?}",
            n.start
        );
        assert_eq!(n.length, off.length, "a move keeps the length");
    }

    #[test]
    fn grid_lines_follow_the_grid_in_exact_time() {
        // Fine enough to show: the grid itself.
        assert_eq!(line_spacing(Time::new(1, 12), 96.0), Time::new(1, 12));
        // Zoomed out, triplets thin to coarser triplets, then to beats.
        assert_eq!(line_spacing(Time::new(1, 12), 40.0), Time::new(1, 6));
        assert_eq!(line_spacing(Time::new(1, 12), 20.0), Time::new(1, 3));
        assert_eq!(line_spacing(Time::new(1, 3), 12.0), Time::beats(1));
        assert_eq!(line_spacing(Time::new(1, 16), 40.0), Time::new(1, 4));
        // Coarser than a beat still draws beats.
        assert_eq!(line_spacing(Time::beats(4), 96.0), Time::beats(1));
    }

    #[test]
    fn the_toolbar_fits_grid_and_length_at_both_window_sizes() {
        for (w, h_px) in [(1440.0, 900.0), (1200.0, 720.0)] {
            let mut h = Harness::sized(w, h_px);
            open(&mut h);
            let ids = [
                W::new("pattern-add"),
                W::new(("roll-tool", "Draw")),
                W::new(("roll-tool", "Select")),
                W::new(("roll-tool", "Erase")),
                W::new("roll-quantize"),
                W::new("roll-note-tools"),
                W::new("roll-scale"),
                W::new("roll-chord"),
                W::new("roll-snap"),
                W::new("roll-len"),
                W::new("roll-ghost"),
                W::new("dock-toggle"),
            ];
            let rects: Vec<Rect> = ids
                .iter()
                .enumerate()
                .map(|(i, id)| {
                    h.ui.widget_rect(*id)
                        .unwrap_or_else(|| panic!("{w}x{h_px}: control {i} on screen"))
                })
                .collect();
            for (i, pair) in rects.windows(2).enumerate() {
                assert!(
                    pair[0].right() <= pair[1].x + 0.01,
                    "{w}x{h_px}: control {i} {:?} overlaps {:?}",
                    pair[0],
                    pair[1]
                );
            }
            h.ui.set_accessibility_active(true);
            h.frames(2);
            assert_eq!(h.label(W::new("roll-snap")), "Grid");
            assert_eq!(h.value(W::new("roll-snap")), "1/16");
            assert_eq!(h.label(W::new("roll-len")), "Note length");
            assert_eq!(h.value(W::new("roll-len")), "Grid");
        }
    }
}
