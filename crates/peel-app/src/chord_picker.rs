//! Chord stamps use the same key layout for listening and writing notes.

use peel_document::{Channel, Id, Note};
use peel_session::Session;
use peel_ui::{Align, CursorIcon, Id as W, NamedKey, Rect, Semantics, Ui, icons};

use crate::harmony::CHORDS;
use crate::instrument_editor::{key_at, piano_layout};
use crate::util::{col, ink_on, note_name};
use crate::workspace::RollView;

const PANEL: W = W(0x6368_6f72_6473);

#[derive(Default)]
struct Preview {
    root: u8,
    channel: Option<Id>,
    held: Vec<u8>,
    until: Option<f64>,
}

impl Preview {
    fn release(&mut self, s: &mut Session) {
        if let Some(channel) = self.channel.take() {
            for key in self.held.drain(..) {
                s.audition_key(channel, key, 0.0, false);
            }
        }
        self.until = None;
    }

    fn play(&mut self, s: &mut Session, channel: Id, keys: &[u8], until: Option<f64>) {
        self.release(s);
        self.channel = Some(channel);
        self.until = until;
        for &key in keys {
            if s.audition_key(channel, key, 0.8, true) {
                self.held.push(key);
            }
        }
    }
}

/// Release the actual channel played, even if the roll is no longer drawn.
pub fn reconcile(ui: &mut Ui, s: &mut Session, visible: bool, channel: Option<Id>) {
    if ui.is_popup_open(PANEL) && (!visible || ui.input.take_named(NamedKey::Escape)) {
        ui.close_popup();
    }
    let closed = !ui.is_popup_open(PANEL) || ui.input.focus_lost;
    let down = ui.input.down[0];
    let now = ui.time();
    let state = ui.state::<Preview>(PANEL);
    if state.channel.is_some()
        && (closed || state.channel != channel || state.until.map_or(!down, |end| now >= end))
    {
        state.release(s);
    } else if let Some(end) = state.until {
        ui.request_repaint_at(end);
    }
}

pub fn button(ui: &mut Ui, r: Rect, roll: &mut RollView, compact: bool) {
    let on = roll.chord.shape != 0;
    let label = if on { roll.chord.name() } else { "Chord" };
    let resp = ui.value_button(
        W::new("roll-chord"),
        r,
        icons::MUSIC_NOTES,
        if compact { "" } else { label },
        "Chord stamp",
        on,
    );
    ui.value_text(&resp, label);
    let shot = std::env::var("PEEL_CHORDS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&i| {
            i < CHORDS.len() && !std::mem::replace(ui.state::<bool>(PANEL.with("shot")), true)
        });
    if let Some(i) = shot {
        roll.chord.select(i);
    }
    if resp.clicked || shot.is_some() {
        let base = roll.scale.map_or(60, |sc| 60 + sc.root);
        ui.state::<Preview>(PANEL).root = base;
        ui.open_popup(PANEL, r);
    }
}

fn option(ui: &mut Ui, id: W, r: Rect, label: &str, on: bool) -> bool {
    let t = ui.theme.clone();
    let hit = ui.interact_button(id, r, label);
    ui.describe_node(id, Semantics::patch().toggled(on));
    let bg = if on {
        t.accent
    } else if hit.hovered {
        t.control_hover
    } else {
        t.panel_alt
    };
    ui.scene.rect(r, t.radius_m, bg);
    ui.text(
        r,
        label,
        t.label,
        if on { t.text_on_accent } else { t.text },
        Align::Center,
    );
    ui.focus_ring(id, r, t.radius_m);
    if hit.hovered {
        ui.set_cursor(CursorIcon::Pointer);
    }
    hit.clicked
}

pub fn panel(ui: &mut Ui, s: &mut Session, roll: &mut RollView, ch: &Channel, notes: &[Note]) {
    if !ui.is_popup_open(PANEL) {
        return;
    }
    let t = ui.theme.clone();
    let bounds = Rect::from_center(ui.screen().center(), 520.0, 428.0);
    let mut state = std::mem::take(ui.state::<Preview>(PANEL));
    ui.popup_panel(PANEL, bounds, |ui, r| {
        let mut body = r.shrink(14.0);
        let mut head = body.cut_top(26.0);
        let done = head.cut_right(66.0);
        ui.text(
            head.cut_left(104.0),
            "Chord stamp",
            t.heading,
            t.text,
            Align::Start,
        );
        let scale = roll
            .scale
            .map(|sc| sc.name())
            .unwrap_or_else(|| "No scale".into());
        let name = ui.fit_text(&format!("{}  ·  {scale}", ch.name), t.body, head.w - 10.0);
        ui.text(head, &name, t.body, t.text_dim, Align::Start);
        if ui.button(W::new("chord-done"), done, "Done").clicked {
            state.release(s);
            ui.close_popup();
        }
        body.cut_top(10.0);
        let stamp = &mut roll.chord;
        let mut changed = false;
        for (row, group) in CHORDS.chunks(4).enumerate() {
            let cells = body.cut_top(26.0).columns(4, 3.0);
            for (column, ((label, _), cell)) in group.iter().zip(cells).enumerate() {
                let i = row * 4 + column;
                if option(
                    ui,
                    W::new(("chord-shape", i)),
                    cell,
                    label,
                    stamp.shape == i,
                ) {
                    stamp.select(i);
                    changed = true;
                }
            }
            body.cut_top(3.0);
        }
        body.cut_top(6.0);
        let mut voicing = body.cut_top(26.0);
        let spread = voicing.cut_right(144.0);
        voicing.cut_right(14.0);
        ui.text(
            voicing.cut_left(68.0),
            "Inversion",
            t.caption,
            t.text_dim,
            Align::Start,
        );
        let names = ["Root", "1st", "2nd", "3rd", "4th"];
        let available = stamp.size().min(names.len());
        if available > 1 {
            changed |= ui.segmented(
                W::new("chord-inversion"),
                voicing,
                &names[..available],
                &mut stamp.inversion,
            );
        } else {
            ui.text(voicing, "Root", t.body, t.text_faint, Align::Start);
        }
        if stamp.size() >= 3 {
            changed |= ui.segmented(
                W::new("chord-spread"),
                spread,
                &["Close", "Open"],
                &mut stamp.spread,
            );
        }
        body.cut_top(10.0);
        let mut actions = body.cut_top(26.0);
        let capture = actions.cut_left(120.0);
        actions.cut_left(4.0);
        let mut pitches: Vec<_> = notes
            .iter()
            .filter(|n| roll.selection.contains(&n.id))
            .map(|n| n.key)
            .collect();
        pitches.sort_unstable();
        pitches.dedup();
        if pitches.len() >= 2 {
            if ui
                .button(W::new("chord-capture"), capture, "Use selection")
                .clicked
            {
                state.root = pitches[0];
                stamp.capture(pitches);
                changed = true;
            }
        } else {
            ui.text(
                capture,
                "Use selection",
                t.body,
                t.text_faint,
                Align::Center,
            );
        }
        if !stamp.custom.is_empty()
            && option(
                ui,
                W::new("chord-custom"),
                actions.cut_left(90.0),
                "Custom",
                stamp.shape == CHORDS.len(),
            )
        {
            stamp.select(CHORDS.len());
            changed = true;
        }
        let play = ui.quiet_button(
            W::new("chord-listen"),
            actions.cut_right(90.0),
            Some(icons::PLAY),
            "Listen",
            false,
            state.channel.is_some(),
        );
        body.cut_top(8.0);
        let label = body.cut_top(22.0);
        body.cut_top(4.0);
        let keys = piano_layout(body, 48, 4);
        let piano = ui.interact(W::new("chord-piano"), body);
        let hover = ui.pointer().and_then(|p| key_at(&keys, p));
        if piano.hovered {
            ui.set_cursor(CursorIcon::Pointer);
        }
        let pressed = piano.active && ui.input.down[0];
        if pressed && let Some(k) = hover {
            state.root = k;
        }
        let chord = stamp.keys(i32::from(state.root), roll.scale);
        if pressed {
            if hover.is_none() {
                state.release(s);
            } else if piano.pressed || chord != state.held {
                state.play(s, ch.id, &chord, None);
            }
        } else if play.clicked || changed {
            let end = ui.time() + 0.65;
            state.play(s, ch.id, &chord, Some(end));
            ui.request_repaint_at(end);
        }
        let name = chord
            .iter()
            .map(|&k| note_name(k))
            .collect::<Vec<_>>()
            .join("   ");
        let name = ui.fit_text(&name, t.label, label.w);
        ui.text(label, &name, t.label, t.text, Align::Start);
        ui.describe_label(W::new("chord-notes"), label, &name);
        for key in keys {
            let on = chord.contains(&key.key);
            let fill = if on {
                col(ch.color)
            } else if key.black {
                t.key_black
            } else {
                t.key_white
            };
            ui.scene.rect(key.rect.shrink(0.5), t.radius_s, fill);
            if key.key % 12 == 0 {
                let mut r = key.rect;
                ui.text(
                    r.cut_bottom(18.0),
                    &note_name(key.key),
                    t.caption,
                    ink_on(fill),
                    Align::Center,
                );
            }
        }
    });
    *ui.state::<Preview>(PANEL) = state;
}
