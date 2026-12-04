//! Performance view: launch lanes and scenes.

use peel_document::{Follow, FollowAction, Id, LaunchMode, PadNote, PadTarget};
use peel_session::{PerformSlot as Slot, Session, SlotState};
use peel_ui::{Align, CursorIcon, Id as W, MenuItem, Rect, Ui, icons, vec2};

use crate::util::{col, ink_on};
use crate::workspace::Workspace;

const CELL_H: f32 = 54.0;
const SCENE_W: f32 = 52.0;

pub fn draw(ui: &mut Ui, r: Rect, tools: Rect, s: &mut Session, _ws: &mut Workspace) {
    let t = ui.theme.clone();
    // Header tools: capture and stop.
    let mut row = tools;
    let stop = ui.quiet_button(
        W::new("perform-stop"),
        row.cut_right(84.0),
        Some(icons::STOP),
        "Stop all",
        false,
        false,
    );
    if stop.clicked {
        s.stop_performance();
    }
    row.cut_right(8.0);
    let capturing = s.performance_capturing();
    let cap = ui.icon_button_fill(
        W::new("perform-capture"),
        row.cut_right(34.0),
        icons::RECORD,
        capturing,
        t.record,
        14.0,
    );
    ui.tooltip(
        &cap,
        if capturing {
            "Stop capturing: the take becomes an arrangement"
        } else {
            "Capture the performance as a new arrangement"
        },
    );
    if cap.clicked {
        s.set_performance_capture(!capturing);
    }
    row.cut_right(10.0);
    // Usage hint: inline when hints are on, a mark with a tooltip if not.
    let hint = if s.performing() {
        "Launches start on the next bar"
    } else {
        "Click a clip to launch it"
    };
    if crate::util::help(ui) {
        ui.text(row, hint, t.caption, t.text_faint, Align::End);
    } else {
        let mark = Rect {
            x: row.right() - 18.0,
            y: row.center().y - 9.0,
            w: 18.0,
            h: 18.0,
        };
        crate::util::hint(ui, W::new("perform-hint"), mark, hint);
    }

    let lanes: Vec<(Id, String, Vec<peel_session::PerformSlot>)> = {
        let names: std::collections::HashMap<Id, String> = s
            .project()
            .arrangement()
            .tracks
            .iter()
            .map(|t| (t.id, t.name.clone()))
            .collect();
        s.performance_slots()
            .into_iter()
            .filter(|(_, slots)| !slots.is_empty())
            .map(|(lane, slots)| (lane, names.get(&lane).cloned().unwrap_or_default(), slots))
            .collect()
    };
    let mut body = r.shrink2(12.0, 8.0);
    if lanes.is_empty() {
        ui.text(
            body.with_h(60.0),
            "Put patterns or audio on Playlist lanes to launch them here",
            t.body,
            t.text_faint,
            Align::Center,
        );
        return;
    }
    let scenes = lanes.iter().map(|l| l.2.len()).max().unwrap_or(0);
    let head = body.cut_top(28.0);
    body.cut_top(6.0);
    let mut cols = body;
    let scene_col = cols.cut_left(SCENE_W);
    cols.cut_left(8.0);
    let col_w =
        ((cols.w - 8.0 * (lanes.len() as f32 - 1.0)) / lanes.len() as f32).clamp(110.0, 220.0);
    let pulse = 0.5 + 0.5 * (ui.time() as f32 * 6.0).sin();

    // Scene launchers.
    for i in 0..scenes {
        let cell = Rect {
            y: scene_col.y + i as f32 * (CELL_H + 6.0),
            h: CELL_H,
            ..scene_col
        };
        if cell.bottom() > body.bottom() {
            break;
        }
        let resp = ui.interact_button(
            W::new(("perform-scene", i)),
            cell,
            &format!("Scene {}", i + 1),
        );
        ui.scene.rect(
            cell,
            t.radius_m,
            if resp.hovered {
                t.control_hover
            } else {
                t.control
            },
        );
        let target = PadTarget::Scene { index: i as u32 };
        learn_frame(ui, s, target, cell, pulse);
        let mut inner = cell.shrink2(8.0, 0.0);
        ui.icon(inner.cut_left(14.0), icons::PLAY, 11.0, t.text_dim);
        ui.text(inner, &format!("{}", i + 1), t.label, t.text, Align::Center);
        if let Some(note) = s.project().arrangement().pad_for(target) {
            let tag = Rect {
                y: cell.bottom() - 16.0,
                h: 14.0,
                ..cell
            };
            ui.text(
                tag,
                &note_label(note),
                t.caption,
                t.text_faint,
                Align::Center,
            );
        }
        ui.tooltip(&resp, "Launch this row. Right-click to learn a pad.");
        if resp.clicked {
            s.launch_scene(i);
        }
        let menu = W::new(("perform-scene-menu", i));
        if resp.secondary_clicked {
            ui.open_popup(menu, cell);
        }
        pad_menu(ui, menu, cell, target, s);
    }

    for (li, (lane, name, slots)) in lanes.iter().enumerate() {
        let x = cols.x + li as f32 * (col_w + 8.0);
        if x + col_w > cols.right() + 1.0 {
            break;
        }
        // Lane header with its stop button.
        let mut h = Rect {
            x,
            w: col_w,
            ..head
        };
        let stop_r = h.cut_right(26.0);
        let st = ui.icon_button(
            W::new(("perform-lane-stop", *lane)),
            stop_r,
            icons::STOP,
            false,
            None,
        );
        ui.tooltip(&st, "Stop this lane");
        if st.clicked {
            s.stop_lane(*lane);
        }
        let shown = ui.fit_text(name, t.label, h.w);
        ui.text(h, &shown, t.label, t.text_dim, Align::Start);

        for (i, slot) in slots.iter().enumerate() {
            let cell = Rect {
                x,
                y: body.y + i as f32 * (CELL_H + 6.0),
                w: col_w,
                h: CELL_H,
            };
            if cell.bottom() > body.bottom() {
                break;
            }
            let state = s.slot_state(*lane, slot.clip);
            let id = W::new(("perform-slot", slot.clip));
            let resp = ui.interact_button(id, cell, &slot.name);
            // Clips keep their own color like in the playlist, a step
            // darker until they play; the playing one is full and framed.
            let c = col(slot.color);
            let resting = c.mix(t.panel_alt, 0.38);
            let fill = match state {
                SlotState::Playing => c,
                SlotState::Stopping => resting.mix(c, pulse),
                SlotState::Queued | SlotState::Idle => resting,
            };
            let fill = if resp.hovered {
                fill.lighten(0.06)
            } else {
                fill
            };
            let ink = ink_on(fill);
            ui.scene.rect(cell, t.radius_m, fill);
            match state {
                SlotState::Playing => ui.scene.outline(cell, t.radius_m, 2.0, t.text),
                SlotState::Queued => {
                    ui.scene
                        .outline(cell, t.radius_m, 2.0, t.text.alpha(0.35 + 0.55 * pulse))
                }
                _ => {}
            }
            let mut inner = cell.shrink2(10.0, 0.0);
            let icon = match state {
                SlotState::Playing | SlotState::Stopping => icons::SQUARES,
                _ => icons::PLAY,
            };
            ui.icon(inner.cut_left(16.0), icon, 12.0, ink);
            inner.cut_left(6.0);
            let pad_target = s.slot_pad_target(*lane, slot.clip);
            if let Some(target) = pad_target {
                learn_frame(ui, s, target, cell, pulse);
            }
            let mut tag = launch_tag(slot);
            if let Some(note) = pad_target.and_then(|tg| s.project().arrangement().pad_for(tg)) {
                if !tag.is_empty() {
                    tag.push_str(" · ");
                }
                tag.push_str(&note_label(note));
            }
            if !tag.is_empty() && inner.w > 120.0 {
                let w = ui.measure(&tag, t.caption).x + 4.0;
                let tag_r = inner.cut_right(w);
                ui.text(tag_r, &tag, t.caption, ink.alpha(0.7), Align::End);
                inner.cut_right(6.0);
            }
            let shown = ui.fit_text(&slot.name, t.label, inner.w);
            ui.text(inner, &shown, t.label, ink, Align::Start);
            if state == SlotState::Playing {
                // Where in the bar the performance is.
                let bar = s.project().time_signature.bar_length().as_f64();
                let f = (s.position().max(0.0) % bar / bar) as f32;
                let track = Rect {
                    y: cell.bottom() - 5.0,
                    h: 3.0,
                    ..cell.shrink2(8.0, 0.0)
                };
                ui.scene.rect(track, 1.5, ink.alpha(0.25));
                ui.scene
                    .rect(track.with_w(track.w * f), 1.5, ink.alpha(0.8));
            }
            if resp.hovered {
                ui.set_cursor(CursorIcon::Pointer);
            }
            if slot.mode == LaunchMode::Gate {
                // A gate plays while held.
                if resp.pressed {
                    s.launch(*lane, slot.clip);
                }
                if resp.released {
                    s.release_gate(*lane, slot.clip);
                } else if resp.clicked {
                    // Keyboard activation cannot hold, so it toggles.
                    match state {
                        SlotState::Playing => s.stop_lane(*lane),
                        _ => s.launch(*lane, slot.clip),
                    }
                }
            } else if resp.clicked {
                match state {
                    SlotState::Playing => s.stop_lane(*lane),
                    _ => s.launch(*lane, slot.clip),
                }
            }
            let menu = W::new(("perform-slot-menu", slot.clip));
            if resp.secondary_clicked {
                ui.open_popup(menu, cell);
            }
            ui.tooltip(&resp, "Right-click for launch and follow options");
            slot_menu(ui, menu, cell, *lane, slot, s);
        }
    }
    let _ = vec2;
}

/// A slot's launch mode and follow action in a few words ("Once · Next 4").
fn launch_tag(slot: &Slot) -> String {
    let mut parts = Vec::new();
    match slot.mode {
        LaunchMode::Trigger => {}
        LaunchMode::Gate => parts.push("Gate".to_string()),
        LaunchMode::OneShot => parts.push("Once".to_string()),
    }
    if let Some(f) = slot.follow {
        parts.push(format!("{} {}", action_name(f.action), f.after_bars));
    }
    parts.join(" · ")
}

fn action_name(a: FollowAction) -> &'static str {
    match a {
        FollowAction::Next => "Next",
        FollowAction::Previous => "Previous",
        FollowAction::First => "First",
        FollowAction::Random => "Random",
        FollowAction::Other => "Other",
        FollowAction::Stop => "Stop",
    }
}

enum SlotChoice {
    Mode(LaunchMode),
    Action(Option<FollowAction>),
    Bars(u32),
    LearnPad,
    ClearPad,
}

/// A pad note as a player reads it: note name with the channel counted
/// from 1 ("C1 ch 10").
fn note_label(n: PadNote) -> String {
    format!("{} ch {}", crate::util::note_name(n.key), n.channel + 1)
}

/// A pulsing frame on whatever is waiting for a pad note.
fn learn_frame(ui: &mut Ui, s: &Session, target: PadTarget, cell: Rect, pulse: f32) {
    if s.pad_learning() == Some(target) {
        let t = ui.theme.clone();
        // Outside the cell, so it reads next to a playing slot's frame.
        ui.scene.outline(
            cell.shrink(-3.0),
            t.radius_m + 3.0,
            2.0,
            t.focus.alpha(0.4 + 0.6 * pulse),
        );
    }
}

/// A scene button's menu: learn or clear its pad.
fn pad_menu(ui: &mut Ui, menu: W, cell: Rect, target: PadTarget, s: &mut Session) {
    let mapped = s.project().arrangement().pad_for(target);
    let items = [
        MenuItem::new("Learn pad"),
        MenuItem::new(match mapped {
            Some(n) => format!("Clear pad ({})", note_label(n)),
            None => "Clear pad".to_string(),
        })
        .enabled(mapped.is_some()),
    ];
    match ui.menu(menu, vec2(cell.x, cell.bottom() + 4.0), &items) {
        Some(0) => s.learn_pad(target),
        Some(1) => s.clear_pad(target),
        _ => {}
    }
}

const ACTIONS: [FollowAction; 6] = [
    FollowAction::Next,
    FollowAction::Previous,
    FollowAction::First,
    FollowAction::Random,
    FollowAction::Other,
    FollowAction::Stop,
];
const BARS: [u32; 6] = [1, 2, 4, 8, 16, 32];

/// The slot's right-click menu: launch mode, follow action and its time.
fn slot_menu(ui: &mut Ui, menu: W, cell: Rect, lane: Id, slot: &Slot, s: &mut Session) {
    let mut entries: Vec<(MenuItem, Option<SlotChoice>)> =
        vec![(MenuItem::Heading("Launch".into()), None)];
    for (m, name) in [
        (LaunchMode::Trigger, "Trigger"),
        (LaunchMode::Gate, "Gate"),
        (LaunchMode::OneShot, "One shot"),
    ] {
        entries.push((
            MenuItem::new(name).checked(slot.mode == m),
            Some(SlotChoice::Mode(m)),
        ));
    }
    entries.push((MenuItem::Separator, None));
    entries.push((MenuItem::Heading("Follow".into()), None));
    entries.push((
        MenuItem::new("None").checked(slot.follow.is_none()),
        Some(SlotChoice::Action(None)),
    ));
    for a in ACTIONS {
        entries.push((
            MenuItem::new(action_name(a)).checked(slot.follow.is_some_and(|f| f.action == a)),
            Some(SlotChoice::Action(Some(a))),
        ));
    }
    entries.push((MenuItem::Separator, None));
    entries.push((MenuItem::Heading("Follow after".into()), None));
    let after = slot.follow.map_or(4, |f| f.after_bars);
    for b in BARS {
        entries.push((
            MenuItem::new(if b == 1 {
                "1 bar".to_string()
            } else {
                format!("{b} bars")
            })
            .checked(slot.follow.is_some() && after == b)
            .enabled(slot.follow.is_some()),
            Some(SlotChoice::Bars(b)),
        ));
    }
    let pad = s.slot_pad_target(lane, slot.clip);
    let mapped = pad.and_then(|tg| s.project().arrangement().pad_for(tg));
    entries.push((MenuItem::Separator, None));
    entries.push((
        MenuItem::new("Learn pad").enabled(pad.is_some()),
        Some(SlotChoice::LearnPad),
    ));
    entries.push((
        MenuItem::new(match mapped {
            Some(n) => format!("Clear pad ({})", note_label(n)),
            None => "Clear pad".to_string(),
        })
        .enabled(mapped.is_some()),
        Some(SlotChoice::ClearPad),
    ));
    let items: Vec<MenuItem> = entries.iter().map(|(m, _)| m.clone()).collect();
    let Some(i) = ui.menu(menu, vec2(cell.x, cell.bottom() + 4.0), &items) else {
        return;
    };
    match (&entries[i].1, pad) {
        (Some(SlotChoice::LearnPad), Some(tg)) => {
            s.learn_pad(tg);
            return;
        }
        (Some(SlotChoice::ClearPad), Some(tg)) => {
            s.clear_pad(tg);
            return;
        }
        (Some(SlotChoice::LearnPad | SlotChoice::ClearPad), None) => return,
        _ => {}
    }
    let (mut mode, mut follow) = (slot.mode, slot.follow);
    match &entries[i].1 {
        Some(SlotChoice::Mode(m)) => mode = *m,
        Some(SlotChoice::Action(None)) => follow = None,
        Some(SlotChoice::Action(Some(a))) => {
            follow = Some(Follow {
                after_bars: after,
                action: *a,
            })
        }
        Some(SlotChoice::Bars(b)) => {
            if let Some(f) = follow.as_mut() {
                f.after_bars = *b;
            }
        }
        Some(SlotChoice::LearnPad | SlotChoice::ClearPad) | None => return,
    }
    s.set_slot_launch(lane, slot.clip, mode, follow);
}
