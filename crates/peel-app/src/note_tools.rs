//! Piano Roll note tools.
//!
//! The panel previews the chosen tool on the selected notes (or every note
//! of the channel when nothing is selected) and re-applies it to the
//! original notes whenever a setting changes, so the result can be heard
//! while it is shaped. Only Apply writes the preview to the project.

use std::collections::HashSet;
use std::sync::Arc;

use peel_compose::{ArpOrder, Quantize, QuantizeTarget, StrumDirection, Tool};
use peel_document::{Id, Note, Time};
use peel_session::Session;
use peel_ui::{Align, Id as W, Rect, Ui};

use crate::inspector::knob_cell;
use crate::workspace::{Rhythm, STRAIGHT, TRIPLETS, Workspace};

const PANEL: W = W(0x6e07_e700_0015);
const QUANTIZE: usize = 10;
const TOOLS: [&str; 11] = [
    "Legato",
    "Articulate",
    "Chop",
    "Arpeggiate",
    "Strum",
    "Flam",
    "Humanize",
    "Velocity",
    "Flip",
    "Tidy",
    "Quantize",
];
const DIVISIONS: [Rhythm; 6] = [
    STRAIGHT[5],
    STRAIGHT[4],
    STRAIGHT[3],
    STRAIGHT[2],
    TRIPLETS[2],
    TRIPLETS[1],
];

/// Tool settings, kept between uses.
#[derive(Clone, PartialEq)]
struct Settings {
    tool: usize,
    grid: Time,
    target: usize,
    strength: f32,
    swing: f32,
    gap: usize,
    gate: f32,
    chop_division: usize,
    chop_gate: f32,
    arp_step: usize,
    arp_order: usize,
    arp_octaves: usize,
    arp_gate: f32,
    strum_spread: f32,
    strum_direction: usize,
    strum_velocity: f32,
    flam_count: usize,
    flam_spacing: usize,
    flam_velocity: f32,
    humanize_timing: f32,
    humanize_velocity: f32,
    humanize_length: f32,
    seed: u64,
    multiply: f32,
    offset: f32,
    flip: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            tool: 0,
            grid: STRAIGHT[4].len,
            target: 0,
            strength: 1.0,
            swing: 0.0,
            gap: 0,
            gate: 0.5,
            chop_division: 1,
            chop_gate: 0.8,
            arp_step: 1,
            arp_order: 0,
            arp_octaves: 0,
            arp_gate: 0.9,
            strum_spread: 0.125,
            strum_direction: 0,
            strum_velocity: 0.2,
            flam_count: 0,
            flam_spacing: 0,
            flam_velocity: 0.5,
            humanize_timing: 0.02,
            humanize_velocity: 0.08,
            humanize_length: 0.1,
            seed: 1,
            multiply: 1.0,
            offset: 0.0,
            flip: 0,
        }
    }
}

fn division(i: usize) -> Time {
    DIVISIONS[i].len
}

impl Settings {
    fn tool(&self, loop_end: Time) -> Tool {
        match self.tool {
            0 => Tool::Legato {
                gap: if self.gap == 0 {
                    Time::ZERO
                } else {
                    division(self.gap - 1)
                },
            },
            1 => Tool::Gate { amount: self.gate },
            2 => Tool::Chop {
                division: division(self.chop_division),
                gate: self.chop_gate,
            },
            3 => Tool::Arpeggiate {
                step: division(self.arp_step),
                order: [
                    ArpOrder::Up,
                    ArpOrder::Down,
                    ArpOrder::UpDown,
                    ArpOrder::Random,
                ][self.arp_order.min(3)],
                octaves: self.arp_octaves as u8 + 1,
                gate: self.arp_gate,
                seed: self.seed,
            },
            4 => Tool::Strum {
                spread: Time::from_f64(self.strum_spread as f64, 960),
                direction: [
                    StrumDirection::Up,
                    StrumDirection::Down,
                    StrumDirection::Alternate,
                ][self.strum_direction.min(2)],
                velocity: self.strum_velocity,
            },
            5 => Tool::Flam {
                count: self.flam_count as u8 + 1,
                spacing: division(self.flam_spacing),
                velocity: self.flam_velocity,
            },
            6 => Tool::Humanize {
                timing: Time::from_f64(self.humanize_timing as f64, 960),
                velocity: self.humanize_velocity,
                length: self.humanize_length,
                seed: self.seed,
            },
            7 => Tool::Levels {
                multiply: self.multiply,
                offset: self.offset,
            },
            8 => Tool::Flip {
                time: self.flip != 1,
                pitch: self.flip != 0,
            },
            QUANTIZE => Tool::Quantize(Quantize {
                loop_end,
                grid: self.grid,
                strength: self.strength,
                swing: self.swing,
                target: [
                    QuantizeTarget::Starts,
                    QuantizeTarget::Lengths,
                    QuantizeTarget::Both,
                ][self.target],
            }),
            _ => Tool::Tidy,
        }
    }
}

/// A panel session: what the tool works on.
struct Active {
    source: Arc<peel_document::Pattern>,
    original: Vec<Note>,
    original_expr: Vec<peel_document::NoteExpression>,
    selection: HashSet<Id>,
}

#[derive(Default)]
struct State {
    settings: Settings,
    active: Option<Active>,
}

/// Opens the panel for `targets` in pattern `pattern`.
pub fn open(
    ui: &mut Ui,
    anchor: Rect,
    s: &mut Session,
    ws: &mut Workspace,
    pattern: Id,
    targets: Vec<Note>,
) {
    if targets.is_empty() {
        s.notify("Add some notes first", true);
        return;
    }
    let Some(source) = s.project().pattern(pattern).cloned() else {
        return;
    };
    ui.state::<State>(PANEL).active = Some(Active {
        original_expr: crate::note_expr::gather(&source, targets.iter().map(|n| n.id)),
        source,
        original: targets,
        selection: ws.roll.selection.clone(),
    });
    let screen = ui.screen();
    let r = Rect {
        x: (anchor.right() - 480.0).max(screen.x + 8.0),
        y: (anchor.bottom() + 6.0)
            .min(screen.bottom() - 324.0)
            .max(8.0),
        w: 480.0,
        h: 316.0,
    };
    ui.open_popup(PANEL, r);
    preview(ui, s, ws);
}

/// Chooses the tool the panel opens with.
pub fn select(ui: &mut Ui, tool: usize) {
    ui.state::<State>(PANEL).settings.tool = tool.min(TOOLS.len() - 1);
}

pub fn select_quantize(ui: &mut Ui, grid: Time) {
    let settings = &mut ui.state::<State>(PANEL).settings;
    settings.tool = QUANTIZE;
    settings.grid = grid;
}

pub fn is_open(ui: &Ui) -> bool {
    ui.is_popup_open(PANEL)
}

fn preview(ui: &mut Ui, s: &mut Session, ws: &mut Workspace) {
    let st = ui.state::<State>(PANEL);
    let Some(a) = st.active.as_ref() else { return };
    let tool = st.settings.tool(a.source.length);
    let (notes, curves) = peel_compose::apply_with_expression(&a.original, &a.original_expr, &tool);
    let gone: HashSet<Id> = a.original.iter().map(|n| n.id).collect();
    let mut pt = (*a.source).clone();
    pt.notes.retain(|n| !gone.contains(&n.id));
    pt.expression.retain(|e| !gone.contains(&e.note));
    ws.roll.selection = notes.iter().map(|n| n.id).collect();
    pt.notes.extend(notes);
    pt.sort_notes();
    pt.expression.extend(curves);
    pt.retain_expression();
    s.preview_notes(a.source.clone(), pt);
    ui.request_repaint();
}

fn finish(ui: &mut Ui, s: &mut Session, ws: &mut Workspace, keep: bool) {
    let state = ui.state::<State>(PANEL);
    let Some(a) = state.active.take() else { return };
    s.finish_note_preview(keep.then(|| state.settings.tool(a.source.length).name()));
    if !keep && a.source.id == s.selected_pattern() {
        ws.roll.selection = a.selection;
    }
    if is_open(ui) {
        ui.close_popup();
    }
    ui.request_repaint();
}

/// Runs even if the Piano Roll disappeared. Never overwrite a newer edit.
pub fn reconcile(ui: &mut Ui, s: &mut Session, ws: &mut Workspace, visible: bool) {
    let Some(active) = ui.state::<State>(PANEL).active.as_ref() else {
        return;
    };
    let id = active.source.id;
    let channel = active.original[0].channel;
    let stale = s
        .project()
        .pattern(id)
        .is_none_or(|pt| !Arc::ptr_eq(pt, &active.source));
    if stale
        || !visible
        || !is_open(ui)
        || id != s.selected_pattern()
        || ws.selected_channel != Some(channel)
        || ui.input.take_named(peel_ui::NamedKey::Escape)
    {
        finish(ui, s, ws, false);
        if stale && id == s.selected_pattern() {
            s.notify(
                "Pattern changed. Reopen Note tools to preview it again.",
                false,
            );
        }
    }
}

pub fn panel(ui: &mut Ui, s: &mut Session, ws: &mut Workspace) {
    if !is_open(ui) {
        return;
    }
    let r = ui.popup_rect().unwrap_or_default();
    let t = ui.theme.clone();
    let mut settings = ui.state::<State>(PANEL).settings.clone();
    let before = settings.clone();
    let mut decision: Option<bool> = None;
    let count = ui
        .state::<State>(PANEL)
        .active
        .as_ref()
        .map_or(0, |a| a.original.len());
    ui.popup_panel(PANEL, r, |ui, r| {
        let mut body = r.shrink(14.0);
        // Tool list.
        let mut list = body.cut_left(124.0);
        body.cut_left(14.0);
        for (i, name) in TOOLS.iter().enumerate() {
            let row = list.cut_top(26.0);
            let id = W::new(("note-tool", i));
            let resp = ui.interact_button(id, row, name);
            let on = settings.tool == i;
            if on || resp.hovered {
                ui.scene.rect(
                    row,
                    t.radius_m,
                    if on { t.control } else { t.control.alpha(0.5) },
                );
            }
            if on {
                ui.scene.rect(
                    Rect {
                        w: 3.0,
                        ..row.shrink2(0.0, 6.0)
                    },
                    1.5,
                    t.accent,
                );
            }
            ui.text(
                row.shrink2(12.0, 0.0),
                name,
                t.label,
                if on { t.text } else { t.text_dim },
                Align::Start,
            );
            if resp.clicked {
                settings.tool = i;
            }
        }
        // Buttons.
        let mut buttons = body.cut_bottom(32.0);
        body.cut_bottom(10.0);
        let apply_r = buttons.cut_right(96.0);
        buttons.cut_right(8.0);
        let cancel_r = buttons.cut_right(88.0);
        if ui
            .button_primary(W::new("note-tool-apply"), apply_r, "Apply")
            .clicked
        {
            decision = Some(true);
        }
        if ui
            .button(W::new("note-tool-cancel"), cancel_r, "Cancel")
            .clicked
        {
            decision = Some(false);
        }
        let what = format!("{count} note{}", if count == 1 { "" } else { "s" });
        ui.text(buttons, &what, t.caption, t.text_faint, Align::Start);
        // Settings for the chosen tool.
        ui.text(
            body.cut_top(24.0),
            TOOLS[settings.tool],
            t.heading,
            t.text,
            Align::Start,
        );
        body.cut_top(8.0);
        tool_settings(ui, body, &mut settings);
    });
    let changed = settings != before;
    ui.state::<State>(PANEL).settings = settings;
    if changed {
        preview(ui, s, ws);
    }
    if let Some(keep) = decision {
        finish(ui, s, ws, keep);
    }
}

/// A labelled segmented row.
fn choice(
    ui: &mut Ui,
    body: &mut Rect,
    id: &str,
    label: &str,
    options: &[&str],
    value: &mut usize,
) {
    let t = ui.theme.clone();
    let mut row = body.cut_top(30.0);
    body.cut_top(8.0);
    ui.text(
        row.cut_left(72.0),
        label,
        t.caption,
        t.text_dim,
        Align::Start,
    );
    ui.segmented(W::new(("note-tool-choice", id)), row, options, value);
}

/// Switching to triplets keeps the note value where possible. Triplets
/// run from quarters to thirty-seconds, a subset of the straight values.
fn quantize_grid(ui: &mut Ui, body: &mut Rect, grid: &mut Time) {
    let triplet = TRIPLETS.iter().position(|r| r.len == *grid);
    let mut kind = usize::from(triplet.is_some());
    let mut index = triplet.map_or_else(
        || STRAIGHT.iter().position(|r| r.len == *grid).unwrap_or(4),
        |i| i + 2,
    );
    choice(
        ui,
        body,
        "quant-kind",
        "Grid",
        &["Straight", "Triplet"],
        &mut kind,
    );
    if kind == 0 {
        choice(
            ui,
            body,
            "quant-straight",
            "Step",
            &STRAIGHT.map(|r| r.short),
            &mut index,
        );
        *grid = STRAIGHT[index].len;
    } else {
        index = index.saturating_sub(2).min(TRIPLETS.len() - 1);
        choice(
            ui,
            body,
            "quant-triplet",
            "Step",
            &TRIPLETS.map(|r| r.short),
            &mut index,
        );
        *grid = TRIPLETS[index].len;
    }
}

/// A knob for `value` in `lo..=hi`.
#[allow(clippy::too_many_arguments)]
fn knob(
    ui: &mut Ui,
    cell: Rect,
    id: &str,
    label: &str,
    value: &mut f32,
    lo: f32,
    hi: f32,
    default: f32,
    text: &str,
) {
    let t = ui.theme.clone();
    let mut norm = (*value - lo) / (hi - lo);
    let d = (default - lo) / (hi - lo);
    let resp = knob_cell(
        ui,
        W::new(("note-tool-knob", id)),
        cell,
        &mut norm,
        d,
        t.accent,
        lo < 0.0 && hi > 0.0,
        label,
        text,
    );
    if resp.changed {
        *value = lo + norm.clamp(0.0, 1.0) * (hi - lo);
    }
}

fn knob_row(body: &mut Rect, n: usize) -> Vec<Rect> {
    let row = body.cut_top(70.0);
    (0..n)
        .map(|i| Rect {
            x: row.x + i as f32 * 82.0,
            w: 82.0,
            ..row
        })
        .collect()
}

fn pct(v: f32) -> String {
    format!("{:.0}%", v * 100.0)
}

fn beats(v: f32) -> String {
    // In sixteenths, the unit the grid shows.
    format!("{:.2} / 16", v * 4.0)
}

fn tool_settings(ui: &mut Ui, mut body: Rect, s: &mut Settings) {
    let t = ui.theme.clone();
    let divisions = DIVISIONS.map(|r| r.short);
    match s.tool {
        0 => {
            choice(
                ui,
                &mut body,
                "gap",
                "Gap",
                &["None", "1/32", "1/16", "1/8"],
                &mut s.gap,
            );
            hint(ui, body, "Each note lasts until the next one starts.");
        }
        1 => {
            let c = knob_row(&mut body, 1);
            let v = s.gate;
            knob(
                ui,
                c[0],
                "gate",
                "Length",
                &mut s.gate,
                0.1,
                2.0,
                1.0,
                &pct(v),
            );
            hint(ui, body, "Shorter for staccato, longer to overlap.");
        }
        2 => {
            choice(
                ui,
                &mut body,
                "chop",
                "Every",
                &divisions,
                &mut s.chop_division,
            );
            let c = knob_row(&mut body, 1);
            let v = s.chop_gate;
            knob(
                ui,
                c[0],
                "chop-gate",
                "Gate",
                &mut s.chop_gate,
                0.1,
                1.0,
                0.8,
                &pct(v),
            );
        }
        3 => {
            choice(
                ui,
                &mut body,
                "arp-step",
                "Step",
                &divisions,
                &mut s.arp_step,
            );
            choice(
                ui,
                &mut body,
                "arp-order",
                "Order",
                &["Up", "Down", "Up-down", "Random"],
                &mut s.arp_order,
            );
            choice(
                ui,
                &mut body,
                "arp-oct",
                "Octaves",
                &["1", "2", "3"],
                &mut s.arp_octaves,
            );
            let c = knob_row(&mut body, 1);
            let v = s.arp_gate;
            knob(
                ui,
                c[0],
                "arp-gate",
                "Gate",
                &mut s.arp_gate,
                0.1,
                1.0,
                0.9,
                &pct(v),
            );
            if s.arp_order == 3 {
                reseed(ui, c[0].translate(peel_ui::vec2(90.0, 18.0)), s);
            }
        }
        4 => {
            choice(
                ui,
                &mut body,
                "strum-dir",
                "Direction",
                &["Up", "Down", "Alternate"],
                &mut s.strum_direction,
            );
            let c = knob_row(&mut body, 2);
            let (a, b) = (s.strum_spread, s.strum_velocity);
            knob(
                ui,
                c[0],
                "strum-spread",
                "Spread",
                &mut s.strum_spread,
                0.0,
                0.5,
                0.125,
                &beats(a),
            );
            knob(
                ui,
                c[1],
                "strum-vel",
                "Fade",
                &mut s.strum_velocity,
                0.0,
                1.0,
                0.2,
                &pct(b),
            );
        }
        5 => {
            choice(
                ui,
                &mut body,
                "flam-count",
                "Hits",
                &["1", "2", "3"],
                &mut s.flam_count,
            );
            choice(
                ui,
                &mut body,
                "flam-space",
                "Spacing",
                &divisions[..3],
                &mut s.flam_spacing,
            );
            let c = knob_row(&mut body, 1);
            let v = s.flam_velocity;
            knob(
                ui,
                c[0],
                "flam-vel",
                "Velocity",
                &mut s.flam_velocity,
                0.05,
                1.0,
                0.5,
                &pct(v),
            );
        }
        6 => {
            let c = knob_row(&mut body, 3);
            let (a, b, d) = (s.humanize_timing, s.humanize_velocity, s.humanize_length);
            knob(
                ui,
                c[0],
                "hum-time",
                "Timing",
                &mut s.humanize_timing,
                0.0,
                0.125,
                0.02,
                &beats(a),
            );
            knob(
                ui,
                c[1],
                "hum-vel",
                "Velocity",
                &mut s.humanize_velocity,
                0.0,
                0.3,
                0.08,
                &pct(b),
            );
            knob(
                ui,
                c[2],
                "hum-len",
                "Length",
                &mut s.humanize_length,
                0.0,
                0.5,
                0.1,
                &pct(d),
            );
            body.cut_top(6.0);
            reseed(ui, body.cut_top(30.0).with_w(140.0), s);
        }
        7 => {
            let c = knob_row(&mut body, 2);
            let (a, b) = (s.multiply, s.offset);
            knob(
                ui,
                c[0],
                "lev-mul",
                "Scale",
                &mut s.multiply,
                0.0,
                2.0,
                1.0,
                &pct(a),
            );
            knob(
                ui,
                c[1],
                "lev-off",
                "Offset",
                &mut s.offset,
                -0.5,
                0.5,
                0.0,
                &format!("{:+.0}", b * 100.0),
            );
            hint(ui, body, "Scales every velocity, then adds the offset.");
        }
        8 => {
            choice(
                ui,
                &mut body,
                "flip",
                "Flip",
                &["Time", "Pitch", "Both"],
                &mut s.flip,
            );
            hint(
                ui,
                body,
                "Time plays the notes backwards; pitch mirrors them around their middle.",
            );
        }
        QUANTIZE => {
            quantize_grid(ui, &mut body, &mut s.grid);
            choice(
                ui,
                &mut body,
                "quant-target",
                "Adjust",
                &["Starts", "Lengths", "Both"],
                &mut s.target,
            );
            let cells = knob_row(&mut body, 2);
            let (strength, swing) = (pct(s.strength), pct(s.swing));
            knob(
                ui,
                cells[0],
                "strength",
                "Strength",
                &mut s.strength,
                0.0,
                1.0,
                1.0,
                &strength,
            );
            if s.target != 1 {
                knob(
                    ui,
                    cells[1],
                    "swing",
                    "Swing",
                    &mut s.swing,
                    0.0,
                    1.0,
                    0.0,
                    &swing,
                );
                hint(
                    ui,
                    body,
                    "Swing delays every second step. At 100% the first step lasts twice as long.",
                );
            }
        }
        _ => {
            ui.text_wrapped(
                body.min(),
                body.w,
                "Removes notes that repeat another at the same pitch and time, and shortens same-pitch notes that run into the next.",
                t.body,
                t.text_dim,
            );
        }
    }
}

/// How a tool's settings work: inline with hints on, else an info mark.
fn hint(ui: &mut Ui, body: Rect, text: &str) {
    let r = Rect {
        y: body.y + 4.0,
        ..body
    };
    crate::util::hint(ui, W::new(("note-tool-hint", text)), r, text);
}

fn reseed(ui: &mut Ui, r: Rect, s: &mut Settings) {
    if ui
        .button(W::new("note-tool-seed"), r, "New variation")
        .clicked
    {
        s.seed = s
            .seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quantize_preserves_every_piano_roll_grid() {
        let mut ui = Ui::new();
        let screen = Rect {
            x: 0.0,
            y: 0.0,
            w: 320.0,
            h: 230.0,
        };
        for (i, step) in STRAIGHT.into_iter().chain(TRIPLETS).enumerate() {
            ui.begin_frame(screen, 1.0, i as f64);
            select_quantize(&mut ui, step.len);
            let mut settings = ui.state::<State>(PANEL).settings.clone();
            tool_settings(&mut ui, screen, &mut settings);
            let Tool::Quantize(q) = settings.tool(Time::beats(4)) else {
                panic!()
            };
            assert_eq!(q.grid, step.len, "{}", step.short);
            ui.end_frame();
        }
    }

    #[test]
    fn repeat_rates_are_note_values_in_quarter_note_time() {
        let notes = [Note::new(Id::new(), Time::ZERO, Time::beats(1), 60, 0.7)];
        for (grid, expected) in [8, 4, 2, 1, 6, 3].into_iter().enumerate() {
            for tool in [2, 3] {
                let settings = Settings {
                    tool,
                    chop_division: grid,
                    arp_step: grid,
                    ..Default::default()
                };
                let out = peel_compose::apply(&notes, &settings.tool(Time::beats(4)));
                assert_eq!(
                    out.len(),
                    expected,
                    "{} {}",
                    TOOLS[tool],
                    DIVISIONS[grid].short
                );
            }
        }
    }
}
