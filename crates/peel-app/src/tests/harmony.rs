use super::*;
use peel_ui::{KeyCode, NamedKey};

fn roll() -> Harness {
    let mut h = Harness::new();
    h.size = vec2(1200.0, 720.0);
    h.frames(2);
    h.click(W::new(("dock-tab", "Piano roll")));
    h.frames(3);
    assert_eq!(h.studio.ws.dock, DockTab::PianoRoll);
    h
}

fn at(h: &Harness, key: u8, beat: f32) -> Vec2 {
    let rect = h.rect(W::new("roll-canvas"));
    let roll = &h.studio.ws.roll;
    let pt = vec2(
        rect.x + beat * roll.zoom_x + 1.0,
        rect.y + (roll.top_key - f32::from(key) + 0.5) * roll.row_h,
    );
    assert!(rect.contains(pt));
    pt
}

fn keys(h: &Harness) -> Vec<u8> {
    let s = h.session();
    let pt = s.project().pattern(s.selected_pattern()).unwrap();
    let mut keys: Vec<_> = pt
        .notes
        .iter()
        .filter(|n| h.studio.ws.roll.selection.contains(&n.id))
        .map(|n| n.key)
        .collect();
    keys.sort_unstable();
    keys
}

#[test]
fn stamp_audition_then_capture_and_transpose_an_open_voicing() {
    let mut h = roll();
    let rev = h.session().doc.revision();
    h.click(W::new("roll-chord"));
    h.frame();
    h.click(W::new(("chord-shape", 4usize)));
    h.frame();
    h.click(W::new("chord-inversion").with(1usize));
    h.click(W::new("chord-spread").with(1usize));
    h.click(W::new("chord-listen"));
    let piano = h.rect(W::new("chord-piano"));
    h.drag(piano.center(), piano.center() + vec2(45.0, 0.0), 5);
    h.click(W::new("chord-done"));
    assert_eq!(h.session().doc.revision(), rev);
    h.click_at(at(&h, 60, 0.0));
    assert_eq!(keys(&h), [64, 72, 79]);
    h.click(W::new("roll-chord"));
    h.frame();
    h.click(W::new("chord-capture"));
    h.click(W::new("chord-done"));
    h.click_at(at(&h, 62, 1.0));
    assert_eq!(keys(&h), [62, 70, 77]);
    assert_eq!(h.session().doc.history_labels().count(), 2);
    h.studio.session.doc.undo();
    assert_eq!(
        h.session()
            .project()
            .pattern(h.session().selected_pattern())
            .unwrap()
            .notes_for(h.studio.ws.selected_channel.unwrap())
            .count(),
        3
    );
}

#[test]
fn dragging_a_diatonic_stamp_rebuilds_its_intervals_and_alt_moves_scale_steps() {
    let mut h = roll();
    h.studio.ws.roll.scale = Some(crate::harmony::Scale { root: 0, kind: 0 });
    h.studio.ws.roll.chord.select(1);
    h.drag(at(&h, 60, 0.0), at(&h, 62, 1.0), 5);
    assert_eq!(keys(&h), [62, 65, 69]);
    assert_eq!(h.session().doc.history_labels().count(), 1);
    h.ui.input.modifiers.alt = true;
    named_key(&mut h, NamedKey::ArrowUp, KeyCode::ArrowUp);
    h.ui.input.modifiers.alt = false;
    assert_eq!(keys(&h), [64, 67, 71]);
    h.studio.session.doc.undo();
    assert_eq!(keys(&h), [62, 65, 69]);
}

#[test]
fn right_click_quantize_previews_only_the_selection_and_escape_discards_it() {
    let mut h = roll();
    h.click_at(at(&h, 62, 2.0));
    let other = *h.studio.ws.roll.selection.iter().next().unwrap();
    h.click_at(at(&h, 60, 0.0));
    let pid = h.session().selected_pattern();
    let note = *h.studio.ws.roll.selection.iter().next().unwrap();
    h.studio.session.doc.edit("Off grid", |p| {
        for n in &mut p.pattern_mut(pid).unwrap().notes {
            if n.id == note || n.id == other {
                n.start += Time::new(1, 20);
                n.length = Time::new(3, 8);
            }
        }
    });
    let before = h.session().project().clone();
    h.move_to(h.rect(W::new("roll-quantize")).center());
    h.press(1);
    h.release(1);
    h.frames(2);
    let preview = h
        .session()
        .playback_pattern(pid)
        .unwrap()
        .notes
        .iter()
        .find(|n| n.id == note)
        .unwrap();
    assert_eq!(
        (preview.start, preview.length),
        (Time::ZERO, Time::new(3, 8))
    );
    h.click(W::new(("note-tool-choice", "quant-target")).with(2usize));
    let preview = h
        .session()
        .playback_pattern(pid)
        .unwrap()
        .notes
        .iter()
        .find(|n| n.id == note)
        .unwrap();
    assert_eq!(preview.length, Time::new(1, 2));
    let untouched = h
        .session()
        .playback_pattern(pid)
        .unwrap()
        .notes
        .iter()
        .find(|n| n.id == other)
        .unwrap();
    assert_eq!(
        (untouched.start, untouched.length),
        (Time::new(41, 20), Time::new(3, 8))
    );
    let length = |h: &Harness| {
        h.session()
            .playback_pattern(pid)
            .unwrap()
            .notes
            .iter()
            .find(|n| n.id == note)
            .unwrap()
            .length
    };
    h.click(W::new(("note-tool-choice", "quant-kind")).with(1usize));
    assert_eq!(length(&h), Time::new(1, 3));
    h.frame();
    h.click(W::new(("note-tool-choice", "quant-triplet")).with(0usize));
    assert_eq!(length(&h), Time::new(2, 3));
    named_key(&mut h, NamedKey::Escape, KeyCode::Escape);
    assert_eq!(h.session().project(), &before);
    assert_eq!(h.session().playback_pattern(pid), before.pattern(pid));

    h.studio.ws.roll.snap = Time::new(2, 3);
    h.move_to(h.rect(W::new("roll-quantize")).center());
    h.press(1);
    h.release(1);
    h.frames(2);
    assert_eq!(length(&h), Time::new(2, 3));
    h.click(W::new("note-tool-apply"));
    assert_eq!(length(&h), Time::new(2, 3));
    assert_eq!(h.session().doc.revision(), before.revision + 1);
    h.studio.session.doc.undo();
    assert_eq!(h.session().project().pattern(pid), before.pattern(pid));
}
