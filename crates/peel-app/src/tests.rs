//! Interaction tests: drive the real Studio UI frame by frame with
//! scripted pointer input against a silent engine.

use peel_document::{ClipContent, Time};
use peel_session::{PlayMode, Session, template};
use peel_ui::{App, Id as W, Rect, Ui, Vec2, WindowControl, vec2};

use crate::studio::Studio;
use crate::workspace::DockTab;

struct Harness {
    ui: Ui,
    studio: Studio,
    win: WindowControl,
    time: f64,
    size: Vec2,
}

impl Harness {
    fn new() -> Harness {
        let session = Session::new_silent(template::beat_and_melody());
        let mut h = Harness {
            ui: Ui::new(),
            studio: Studio::new(session),
            win: WindowControl::headless(),
            time: 0.0,
            size: vec2(1440.0, 900.0),
        };
        h.frames(2);
        h
    }

    fn frame(&mut self) {
        self.time += 1.0 / 60.0;
        self.ui.begin_frame(
            Rect {
                x: 0.0,
                y: 0.0,
                w: self.size.x,
                h: self.size.y,
            },
            1.0,
            self.time,
        );
        self.studio.update(&mut self.ui, &self.win);
        self.ui.end_frame();
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame();
        }
    }

    fn rect(&self, id: W) -> Rect {
        self.ui
            .widget_rect(id)
            .unwrap_or_else(|| panic!("widget {id:?} not on screen"))
    }

    fn move_to(&mut self, p: Vec2) {
        let old = self.ui.input.pointer.unwrap_or(p);
        self.ui.input.pointer = Some(p);
        self.ui.input.pointer_delta = p - old;
        self.ui.input.had_event = true;
        self.frame();
    }

    fn press(&mut self, button: usize) {
        self.ui.input.down[button] = true;
        self.ui.input.pressed[button] = true;
        self.ui.input.press_pos[button] = self.ui.input.pointer.unwrap_or_default();
        self.frame();
    }

    fn release(&mut self, button: usize) {
        self.ui.input.down[button] = false;
        self.ui.input.released[button] = true;
        self.frame();
    }

    fn click_at(&mut self, p: Vec2) {
        self.move_to(p);
        self.move_to(p);
        self.press(0);
        self.release(0);
    }

    fn click(&mut self, id: W) {
        let c = self.rect(id).center();
        self.click_at(c);
    }

    fn drag(&mut self, from: Vec2, to: Vec2, steps: usize) {
        self.move_to(from);
        self.move_to(from);
        self.press(0);
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            self.move_to(from + (to - from) * t);
        }
        self.release(0);
    }

    fn session(&self) -> &Session {
        &self.studio.session
    }
}

#[test]
fn clicking_a_step_adds_and_removes_a_note() {
    let mut h = Harness::new();
    let kick = h.session().project().channels[0].id;
    let pid = h.session().selected_pattern();
    let count = |h: &Harness| {
        h.session()
            .project()
            .pattern(pid)
            .unwrap()
            .notes_for(kick)
            .count()
    };
    assert_eq!(count(&h), 4);
    h.click(W::new(("step", kick, 2usize)));
    assert_eq!(count(&h), 5);
    let note = *h
        .session()
        .project()
        .pattern(pid)
        .unwrap()
        .notes_for(kick)
        .find(|n| n.start == Time::new(1, 2))
        .unwrap();
    assert_eq!(note.length, Time::new(1, 4));
    h.click(W::new(("step", kick, 2usize)));
    assert_eq!(count(&h), 4);
    // Undo brings the step back; redo removes it again.
    h.studio.session.doc.undo();
    h.frame();
    assert_eq!(count(&h), 5);
    h.studio.session.doc.redo();
    h.frame();
    assert_eq!(count(&h), 4);
}

#[test]
fn dragging_across_steps_paints_one_undo_step() {
    let mut h = Harness::new();
    let snare = h
        .session()
        .project()
        .channels
        .iter()
        .find(|c| c.name == "Snare")
        .unwrap()
        .id;
    let pid = h.session().selected_pattern();
    let before = h
        .session()
        .project()
        .pattern(pid)
        .unwrap()
        .notes_for(snare)
        .count();
    let a = h.rect(W::new(("step", snare, 0usize))).center();
    let b = h.rect(W::new(("step", snare, 3usize))).center();
    let undo_before = h.session().doc.history_labels().count();
    h.drag(a, b, 12);
    let after = h
        .session()
        .project()
        .pattern(pid)
        .unwrap()
        .notes_for(snare)
        .count();
    assert_eq!(after, before + 4, "four steps painted");
    assert_eq!(
        h.session().doc.history_labels().count(),
        undo_before + 1,
        "one history entry"
    );
}

#[test]
fn play_button_starts_the_transport() {
    let mut h = Harness::new();
    h.click(W::new("play"));
    assert!(h.session().is_playing());
    std::thread::sleep(std::time::Duration::from_millis(150));
    h.frame();
    assert!(h.session().position() > 0.0, "silent clock advances");
    h.click(W::new("stop"));
    assert!(!h.session().is_playing());
}

#[test]
fn piano_roll_draws_a_note_where_clicked() {
    let mut h = Harness::new();
    h.click(W::new(("dock-tab", "Piano roll")));
    assert_eq!(h.studio.ws.dock, DockTab::PianoRoll);
    h.frame();
    let ch = h.studio.ws.selected_channel.unwrap();
    let pid = h.session().selected_pattern();
    let before = h
        .session()
        .project()
        .pattern(pid)
        .unwrap()
        .notes_for(ch)
        .count();
    let canvas = h.rect(W::new("roll-canvas"));
    h.click_at(vec2(canvas.x + 40.0, canvas.y + 40.0));
    let notes: Vec<_> = h
        .session()
        .project()
        .pattern(pid)
        .unwrap()
        .notes_for(ch)
        .copied()
        .collect();
    assert_eq!(notes.len(), before + 1);
    // Drag the new note's right edge to lengthen it.
    let new = notes
        .iter()
        .find(|n| h.studio.ws.roll.selection.contains(&n.id))
        .copied()
        .unwrap();
    let len_before = new.length;
    let canvas = h.rect(W::new("roll-canvas"));
    let zoom = h.studio.ws.roll.zoom_x;
    let x_end = canvas.x + (new.end().as_f64() as f32 - h.studio.ws.roll.scroll_beats) * zoom - 3.0;
    let row_y =
        canvas.y + (h.studio.ws.roll.top_key - new.key as f32 + 0.5) * h.studio.ws.roll.row_h;
    h.drag(vec2(x_end, row_y), vec2(x_end + zoom, row_y), 8);
    let resized = h
        .session()
        .project()
        .pattern(pid)
        .unwrap()
        .notes
        .iter()
        .find(|n| n.id == new.id)
        .copied()
        .unwrap();
    assert!(
        resized.length > len_before,
        "{:?} -> {:?}",
        len_before,
        resized.length
    );
}

#[test]
fn mixer_fader_changes_track_gain() {
    let mut h = Harness::new();
    h.click(W::new(("dock-tab", "Mixer")));
    h.frame();
    let track = h.session().project().mixer.tracks[1].clone();
    let fader = h.rect(W::new(("fader", track.id)));
    let c = fader.center();
    h.drag(c, c + vec2(0.0, 60.0), 10);
    let after = h.session().project().mixer.track(track.id).unwrap().gain_db;
    assert!(
        after < track.gain_db - 3.0,
        "{} -> {}",
        track.gain_db,
        after
    );
}

#[test]
fn clicking_an_empty_lane_paints_the_selected_pattern() {
    let mut h = Harness::new();
    let lane = h.session().project().arrangement().tracks[5].id;
    let before = h.session().project().arrangement().clips.len();
    let canvas = h.rect(W::new("pl-canvas"));
    let lane_h = h.studio.ws.playlist.lane_h;
    h.click_at(vec2(canvas.x + 100.0, canvas.y + lane_h * 5.5));
    let arr = h.session().project().arrangement();
    assert_eq!(arr.clips.len(), before + 1);
    let clip = arr.clips.last().unwrap();
    assert_eq!(clip.track, lane);
    assert!(
        matches!(clip.content, ClipContent::Pattern { pattern } if pattern == h.session().selected_pattern())
    );
}

#[test]
fn mode_switch_and_pattern_selection() {
    let mut h = Harness::new();
    let song = h.rect(W::new("mode").with(1usize)).center();
    h.click_at(song);
    assert_eq!(h.session().mode(), PlayMode::Song);
    let chords = h.session().project().patterns[1].id;
    h.studio.session.select_pattern(chords);
    h.frame();
    assert_eq!(h.session().selected_pattern(), chords);
    assert_eq!(
        h.session().mode(),
        PlayMode::Song,
        "selecting a pattern does not leave song mode"
    );
}

fn command_key(h: &mut Harness, ch: &str, code: peel_ui::KeyCode) {
    let mods = peel_ui::Modifiers {
        logo: cfg!(target_os = "macos"),
        ctrl: !cfg!(target_os = "macos"),
        ..Default::default()
    };
    h.ui.input.modifiers = mods;
    h.ui.input.keys.push(peel_ui::input::KeyPress {
        key: peel_ui::Key::Character(ch.into()),
        code: Some(code),
        repeat: false,
        modifiers: mods,
        consumed: false,
    });
    h.frame();
    h.ui.input.modifiers = peel_ui::Modifiers::default();
}

#[test]
fn pattern_and_playlist_lengths_follow_seven_eight() {
    let mut h = Harness::new();
    h.click(W::new("sig"));
    h.click(W::new("sig-menu").with(("item", 4usize)));
    h.click(W::new("pattern-add"));
    let pid = h.session().selected_pattern();
    let length = |h: &Harness| h.session().project().pattern(pid).unwrap().length;
    let bar = Time::new(7, 2);
    assert_eq!(length(&h), bar);
    assert_eq!(
        crate::util::format_bars(bar, h.session().project().time_signature),
        "1 bar"
    );
    h.click(W::new("rack-len-plus"));
    assert_eq!(length(&h), bar.mul_int(2));
    h.click(W::new("rack-len-minus"));
    assert_eq!(length(&h), bar);
    h.click(W::new("pl-snap"));
    h.click(W::new("pl-snap-menu").with(("item", 0usize)));
    let canvas = h.rect(W::new("pl-canvas"));
    let lane = canvas.y + h.studio.ws.playlist.lane_h * 4.5;
    h.click_at(vec2(canvas.x + h.studio.ws.playlist.zoom_x * 4.25, lane));
    let clip = h.session().project().arrangement().clips.last().unwrap();
    assert_eq!((clip.start, clip.length), (bar, bar));
    let channel = h.session().project().channels[0].id;
    h.studio.ws.selected_channel = Some(channel);
    h.click(W::new(("dock-tab", "Piano roll")));
    h.studio.ws.clipboard = vec![peel_document::Note::new(
        channel,
        Time::ZERO,
        Time::beats(4),
        60,
        0.8,
    )];
    let roll = h.rect(W::new("roll-canvas"));
    h.move_to(vec2(roll.x + 5.0, roll.y + 5.0));
    command_key(&mut h, "v", peel_ui::KeyCode::KeyV);
    assert_eq!(length(&h), bar.mul_int(2));
    h.studio.session.doc.undo();
    assert_eq!(length(&h), bar);
}

#[test]
fn make_unique_gives_a_clip_its_own_pattern() {
    let mut h = Harness::new();
    // Paint a second Beat clip so the pattern is shared.
    let canvas = h.rect(W::new("pl-canvas"));
    let lane_h = h.studio.ws.playlist.lane_h;
    h.click_at(vec2(canvas.x + 60.0, canvas.y + lane_h * 4.5));
    let beat = h.session().project().patterns[0].id;
    assert_eq!(h.session().project().pattern_usage(beat), 2);
    let clip = h
        .session()
        .project()
        .arrangement()
        .clips
        .last()
        .unwrap()
        .clone();
    // Right click the new clip and choose Make unique.
    let p = vec2(canvas.x + 70.0, canvas.y + lane_h * 4.5);
    h.move_to(p);
    h.move_to(p);
    h.press(1);
    h.release(1);
    h.frame();
    h.click(W::new("pl-clip-menu").with(("item", 1usize)));
    let after = h
        .session()
        .project()
        .arrangement()
        .clips
        .iter()
        .find(|c| c.id == clip.id)
        .unwrap()
        .clone();
    let ClipContent::Pattern { pattern } = after.content else {
        panic!()
    };
    assert_ne!(pattern, beat);
    assert_eq!(h.session().project().pattern_usage(beat), 1);
    assert_eq!(
        h.session().project().pattern(pattern).unwrap().notes.len(),
        h.session().project().pattern(beat).unwrap().notes.len()
    );
    assert_eq!(h.session().selected_pattern(), pattern);
}

#[test]
fn piano_roll_copy_paste_and_quantize() {
    let mut h = Harness::new();
    let chords = h.session().project().patterns[1].id;
    h.studio.session.select_pattern(chords);
    let piano = h
        .session()
        .project()
        .channels
        .iter()
        .find(|c| c.name == "Piano")
        .unwrap()
        .id;
    h.studio.ws.selected_channel = Some(piano);
    h.click(W::new(("dock-tab", "Piano roll")));
    h.frame();
    let count = |h: &Harness| {
        h.session()
            .project()
            .pattern(chords)
            .unwrap()
            .notes_for(piano)
            .count()
    };
    let before = count(&h);
    h.studio.ws.roll.selection = h
        .session()
        .project()
        .pattern(chords)
        .unwrap()
        .notes_for(piano)
        .take(3)
        .map(|n| n.id)
        .collect();
    h.move_to(vec2(5.0, 5.0));
    command_key(&mut h, "c", peel_ui::KeyCode::KeyC);
    command_key(&mut h, "v", peel_ui::KeyCode::KeyV);
    assert_eq!(count(&h), before + 3);
    // Nudge a note off the grid, then quantize everything.
    let off = h
        .session()
        .project()
        .pattern(chords)
        .unwrap()
        .notes_for(piano)
        .next()
        .unwrap()
        .id;
    h.studio.session.doc.edit("nudge", |p| {
        if let Some(pt) = p.pattern_mut(chords)
            && let Some(n) = pt.notes.iter_mut().find(|n| n.id == off)
        {
            n.start = Time::new(1, 17);
        }
    });
    h.studio.ws.roll.selection.clear();
    h.frame();
    h.click(W::new("roll-quantize"));
    let n = h
        .session()
        .project()
        .pattern(chords)
        .unwrap()
        .notes
        .iter()
        .find(|n| n.id == off)
        .copied()
        .unwrap();
    assert!(
        n.start.rem_euclid(h.studio.ws.roll.snap).is_zero(),
        "{:?}",
        n.start
    );
}

#[test]
fn chord_stamp_places_a_diatonic_triad() {
    let mut h = Harness::new();
    h.click(W::new(("dock-tab", "Piano roll")));
    h.frame();
    h.studio.ws.roll.scale = Some(crate::harmony::Scale { root: 9, kind: 1 }); // A minor
    h.studio.ws.roll.chord.select(1); // triad in scale
    let ch = h.studio.ws.selected_channel.unwrap();
    let pid = h.session().selected_pattern();
    let before: Vec<_> = h
        .session()
        .project()
        .pattern(pid)
        .unwrap()
        .notes_for(ch)
        .map(|n| n.id)
        .collect();
    h.frame();
    let canvas = h.rect(W::new("roll-canvas"));
    h.click_at(vec2(canvas.x + 30.0, canvas.y + 50.0));
    let mut added: Vec<u8> = h
        .session()
        .project()
        .pattern(pid)
        .unwrap()
        .notes_for(ch)
        .filter(|n| !before.contains(&n.id))
        .map(|n| n.key)
        .collect();
    added.sort();
    assert_eq!(added.len(), 3, "{added:?}");
    let sc = crate::harmony::Scale { root: 9, kind: 1 };
    assert!(added.iter().all(|k| sc.contains(*k)), "{added:?}");
    assert_eq!(h.session().doc.undo_label(), Some("Add chord"));
}

#[test]
fn playlist_marquee_selects_and_moves_a_group() {
    let mut h = Harness::new();
    h.studio.ws.playlist.tool = crate::workspace::Tool::Select;
    h.frame();
    let canvas = h.rect(W::new("pl-canvas"));
    let lane_h = h.studio.ws.playlist.lane_h;
    // Marquee from an empty lane up across the first two lanes.
    h.drag(
        vec2(canvas.x + 60.0, canvas.y + lane_h * 3.5),
        vec2(canvas.x + 5.0, canvas.y + lane_h * 0.5),
        6,
    );
    assert_eq!(
        h.studio.ws.playlist.selection.len(),
        2,
        "beat and chords clips selected"
    );
    let before: Vec<_> = h
        .session()
        .project()
        .arrangement()
        .clips
        .iter()
        .filter(|c| h.studio.ws.playlist.selection.contains(&c.id))
        .map(|c| (c.id, c.start))
        .collect();
    // Drag the group four beats to the right.
    let zoom = h.studio.ws.playlist.zoom_x;
    let from = vec2(canvas.x + 30.0, canvas.y + lane_h * 0.5);
    h.drag(from, from + vec2(zoom * 4.0, 0.0), 8);
    for (id, start) in before {
        let now = h
            .session()
            .project()
            .arrangement()
            .clips
            .iter()
            .find(|c| c.id == id)
            .unwrap()
            .start;
        assert_eq!(now, start + Time::beats(4));
    }
    assert_eq!(h.session().doc.undo_label(), Some("Move 2 clips"));
}

/// Open a clip's header menu without triggering an automation-point edit.
fn clip_menu(h: &mut Harness, clip: &peel_document::Clip) {
    h.frame();
    let canvas = h.rect(W::new("pl-canvas"));
    let lane = h
        .session()
        .project()
        .arrangement()
        .tracks
        .iter()
        .position(|t| t.id == clip.track)
        .unwrap();
    let p = vec2(
        canvas.x
            + (clip.start.as_f64() as f32 - h.studio.ws.playlist.scroll_beats)
                * h.studio.ws.playlist.zoom_x
            + 12.0,
        canvas.y + lane as f32 * h.studio.ws.playlist.lane_h - h.studio.ws.playlist.scroll_y + 8.0,
    );
    h.move_to(p);
    h.move_to(p);
    h.press(1);
    h.release(1);
    h.frame();
}

#[test]
fn playlist_duplicate_shortcut_repeats_a_group_without_changing_its_timing() {
    let mut h = Harness::new();
    h.studio.ws.playlist.fit = 0;
    h.studio.session.doc.edit("Stagger clips", |p| {
        let clips = &mut p.arrangement_mut().clips;
        clips[0].start = Time::new(3, 2);
        clips[0].length = Time::beats(3);
        clips[1].start = Time::beats(7);
        clips[1].length = Time::new(5, 2);
        clips[1].offset = Time::new(1, 2);
        clips[1].muted = true;
    });
    let originals = h.session().project().arrangement().clips.clone();
    h.studio.ws.playlist.selection = originals.iter().take(2).map(|c| c.id).collect();
    let canvas = h.rect(W::new("pl-canvas"));
    h.move_to(canvas.center());
    let history = h.session().doc.history_labels().count();
    command_key(&mut h, "d", peel_ui::KeyCode::KeyD);
    let copies = h.session().project().arrangement().clips[originals.len()..].to_vec();
    assert_eq!(copies.len(), 2);
    for (source, copy) in originals.iter().zip(&copies) {
        assert_ne!(copy.id, source.id);
        let mut expected = source.clone();
        expected.id = copy.id;
        expected.start += Time::beats(8);
        assert_eq!(
            *copy, expected,
            "source settings and relative timing survive"
        );
        assert!(h.studio.ws.playlist.selection.contains(&copy.id));
        assert!(!h.studio.ws.playlist.selection.contains(&source.id));
    }
    assert_eq!(h.session().doc.history_labels().count(), history + 1);
    assert_eq!(
        &h.session().project().arrangement().clips[..originals.len()],
        originals
    );
    command_key(&mut h, "d", peel_ui::KeyCode::KeyD);
    let next = &h.session().project().arrangement().clips[originals.len() + 2..];
    assert_eq!(next[0].start, copies[0].start + Time::beats(8));
    assert_eq!(next[1].start, copies[1].start + Time::beats(8));
    h.studio.session.doc.undo();
    h.studio.session.doc.undo();
    assert_eq!(h.session().project().arrangement().clips, originals);
    h.studio.session.doc.redo();
    assert_eq!(
        &h.session().project().arrangement().clips[originals.len()..],
        copies
    );
}

#[test]
fn playlist_clip_menus_duplicate_every_content_type() {
    use peel_document::{AutomationPoint, AutomationTarget, Id};
    for kind in 0..3 {
        let mut h = Harness::new();
        h.studio.ws.playlist.fit = 0;
        let track = h.session().project().mixer.master().id;
        h.studio.session.doc.edit("Clip settings", |p| {
            let c = &mut p.arrangement_mut().clips[0];
            c.length = Time::new(7, 2);
            c.offset = Time::new(1, 2);
            c.muted = true;
            match kind {
                1 => {
                    c.content = ClipContent::Audio {
                        // Copying an offline clip must preserve its reference too.
                        asset: Id::new(),
                        track,
                        gain_db: -3.0,
                        reversed: true,
                        fade_in: Time::new(1, 4),
                        fade_out: Time::new(3, 4),
                        source_bpm: Some(98.0),
                        take: None,
                        pitch: Vec::new(),
                    }
                }
                2 => {
                    c.content = ClipContent::Automation {
                        target: AutomationTarget::TrackGain { track },
                        points: vec![
                            AutomationPoint {
                                position: Time::ZERO,
                                value: 0.6,
                                tension: -0.4,
                            },
                            AutomationPoint::new(Time::beats(4), 0.9),
                        ],
                    }
                }
                _ => {}
            }
        });
        let before = h.session().project().arrangement().clips.clone();
        let source = before[0].clone();
        clip_menu(&mut h, &source);
        let index: usize = match kind {
            0 => 7,
            1 => 7,
            _ => 4,
        };
        h.click(W::new("pl-clip-menu").with(("item", index)));
        let clips = &h.session().project().arrangement().clips;
        assert_eq!(clips.len(), before.len() + 1);
        let copy = clips.last().unwrap().clone();
        let mut expected = source.clone();
        expected.id = copy.id;
        expected.start = source.end();
        assert_eq!(copy, expected);
        assert_ne!(copy.id, source.id);
        assert_eq!(
            h.studio.ws.playlist.selection,
            [copy.id].into_iter().collect()
        );
        h.studio.session.doc.undo();
        assert_eq!(h.session().project().arrangement().clips, before);
        h.studio.session.doc.redo();
        assert_eq!(
            h.session().project().arrangement().clips.last(),
            Some(&copy)
        );
        // Clipboard shortcuts also work while a block menu is open.
        clip_menu(&mut h, &copy);
        command_key(&mut h, "c", peel_ui::KeyCode::KeyC);
        assert!(!h.ui.any_popup());
        let canvas = h.rect(W::new("pl-canvas"));
        h.move_to(vec2(
            canvas.x + h.studio.ws.playlist.zoom_x * 8.7,
            canvas.y + h.studio.ws.playlist.lane_h * 4.5,
        ));
        command_key(&mut h, "v", peel_ui::KeyCode::KeyV);
        let pasted = h.session().project().arrangement().clips.last().unwrap();
        let mut expected = copy.clone();
        expected.id = pasted.id;
        expected.track = h.session().project().arrangement().tracks[4].id;
        expected.start = Time::beats(8);
        assert_eq!(*pasted, expected);
    }
}

#[test]
fn playlist_group_menu_preserves_selection_and_edits_the_group() {
    let mut h = Harness::new();
    let originals = h.session().project().arrangement().clips.clone();
    let selection = originals.iter().take(2).map(|c| c.id).collect();
    h.studio.ws.playlist.selection = selection;
    clip_menu(&mut h, &originals[0]);
    assert_eq!(h.studio.ws.playlist.selection.len(), 2);
    h.click(W::new("pl-clip-menu").with(("item", 4usize)));
    assert_eq!(
        h.session().project().arrangement().clips.len(),
        originals.len() + 2
    );
    let copies = h.session().project().arrangement().clips[originals.len()..].to_vec();
    clip_menu(&mut h, &copies[0]);
    h.click(W::new("pl-clip-menu").with(("item", 0usize)));
    assert!(
        h.session()
            .project()
            .arrangement()
            .clips
            .iter()
            .filter(|c| h.studio.ws.playlist.selection.contains(&c.id))
            .all(|c| c.muted)
    );
    clip_menu(&mut h, &copies[0]);
    h.click(W::new("pl-clip-menu").with(("item", 5usize)));
    assert_eq!(h.session().project().arrangement().clips, originals);
    assert!(h.studio.ws.playlist.selection.is_empty());
    h.studio.session.doc.undo();
    assert_eq!(
        h.session().project().arrangement().clips.len(),
        originals.len() + 2
    );
    // Right-clicking an unselected clip switches the menu target to that clip.
    clip_menu(&mut h, &originals[0]);
    assert_eq!(
        h.studio.ws.playlist.selection,
        [originals[0].id].into_iter().collect()
    );
}

#[test]
fn playlist_clipboard_pastes_a_group_at_the_pointer_and_can_be_reused() {
    let mut h = Harness::new();
    h.studio.ws.playlist.fit = 0;
    h.studio.session.doc.edit("Stagger group", |p| {
        let clips = &mut p.arrangement_mut().clips;
        clips[0].start = Time::beats(1);
        clips[0].length = Time::beats(2);
        clips[1].start = Time::new(7, 2);
        clips[1].offset = Time::new(1, 2);
        clips[1].muted = true;
    });
    let before = h.session().project().arrangement().clips.clone();
    h.studio.ws.playlist.selection = before.iter().take(2).map(|c| c.id).collect();
    let canvas = h.rect(W::new("pl-canvas"));
    h.move_to(canvas.center());
    let history = h.session().doc.history_labels().count();
    command_key(&mut h, "c", peel_ui::KeyCode::KeyC);
    assert_eq!(
        h.session().doc.history_labels().count(),
        history,
        "copy is not an edit"
    );
    // A clip clipboard is independent of the piano roll's note clipboard.
    assert!(h.studio.ws.clipboard.is_empty());
    assert_eq!(h.studio.ws.playlist.clipboard.len(), 2);
    h.studio.ws.playlist.selection.clear();
    h.move_to(vec2(
        canvas.x + h.studio.ws.playlist.zoom_x * 5.7,
        canvas.y + h.studio.ws.playlist.lane_h * 4.5,
    ));
    command_key(&mut h, "v", peel_ui::KeyCode::KeyV);
    let clips = h.session().project().arrangement().clips.clone();
    let pasted = &clips[before.len()..];
    assert_eq!(pasted.len(), 2);
    let tracks = &h.session().project().arrangement().tracks;
    for (i, c) in pasted.iter().enumerate() {
        let mut expected = before[i].clone();
        expected.id = c.id;
        expected.track = tracks[4 + i].id;
        expected.start += Time::beats(4);
        assert_eq!(*c, expected);
        assert_ne!(c.id, before[i].id);
    }
    assert_eq!(h.session().doc.history_labels().count(), history + 1);
    assert_eq!(
        h.studio.ws.playlist.selection,
        pasted.iter().map(|c| c.id).collect()
    );
    h.studio.session.doc.undo();
    assert_eq!(h.session().project().arrangement().clips, before);
    h.studio.session.doc.redo();
    assert_eq!(h.session().project().arrangement().clips, clips);
    command_key(&mut h, "v", peel_ui::KeyCode::KeyV);
    let next = &h.session().project().arrangement().clips[clips.len()..];
    assert_eq!(next.len(), 2);
    assert!(next.iter().all(|c| !clips.iter().any(|old| old.id == c.id)));
}

#[test]
fn playlist_menu_cut_and_paste_remember_the_clicked_grid_position() {
    let mut h = Harness::new();
    h.studio.ws.playlist.fit = 0;
    let before = h.session().project().arrangement().clips.clone();
    clip_menu(&mut h, &before[0]);
    h.click(W::new("pl-clip-menu").with(("item", 6usize))); // Cut
    assert_eq!(
        h.session().project().arrangement().clips.len(),
        before.len() - 1
    );
    assert_eq!(h.session().doc.undo_label(), Some("Cut clips"));
    assert!(h.studio.ws.playlist.selection.is_empty());
    let canvas = h.rect(W::new("pl-canvas"));
    let target = vec2(
        canvas.x + h.studio.ws.playlist.zoom_x * 6.8,
        canvas.y + h.studio.ws.playlist.lane_h * 4.5,
    );
    h.move_to(target);
    h.move_to(target);
    h.press(1);
    h.release(1);
    h.frame();
    // Clicking the menu moves the pointer away from the desired insertion point.
    h.click(W::new("pl-canvas-menu").with(("item", 0usize)));
    let pasted = h.session().project().arrangement().clips.last().unwrap();
    assert_eq!(pasted.start, Time::beats(6));
    assert_eq!(
        pasted.track,
        h.session().project().arrangement().tracks[4].id
    );
    assert_eq!(pasted.content, before[0].content);
    assert_ne!(pasted.id, before[0].id);
    assert_eq!(h.session().doc.undo_label(), Some("Paste clips"));
    h.studio.session.doc.undo();
    h.studio.session.doc.undo();
    assert_eq!(h.session().project().arrangement().clips, before);
}

#[test]
fn playlist_select_all_and_cut_do_not_edit_piano_roll_notes() {
    let mut h = Harness::new();
    h.studio.ws.dock = DockTab::PianoRoll;
    h.frame();
    let pattern = h.session().project().patterns[0].clone();
    h.studio.ws.roll.selection = pattern.notes.iter().map(|n| n.id).collect();
    let originals = h.session().project().arrangement().clips.clone();
    let canvas = h.rect(W::new("pl-canvas"));
    h.move_to(canvas.center());
    command_key(&mut h, "a", peel_ui::KeyCode::KeyA);
    assert_eq!(h.studio.ws.playlist.selection.len(), originals.len());
    command_key(&mut h, "x", peel_ui::KeyCode::KeyX);
    assert!(h.session().project().arrangement().clips.is_empty());
    assert_eq!(h.studio.ws.playlist.clipboard.len(), originals.len());
    assert_eq!(h.session().project().patterns[0], pattern);
    // Empty clip selections and clipboards also consume arrangement commands.
    h.studio.ws.playlist.clipboard.clear();
    let history = h.session().doc.history_labels().count();
    command_key(&mut h, "d", peel_ui::KeyCode::KeyD);
    command_key(&mut h, "v", peel_ui::KeyCode::KeyV);
    command_key(&mut h, "c", peel_ui::KeyCode::KeyC);
    assert_eq!(h.session().doc.history_labels().count(), history);
    assert_eq!(h.session().project().patterns[0], pattern);
    assert!(h.studio.ws.clipboard.is_empty());
}

#[test]
fn playlist_paste_keeps_lane_gaps_at_the_bottom_and_in_other_arrangements() {
    let mut h = Harness::new();
    h.studio.ws.playlist.fit = 0;
    h.studio.session.doc.edit("Lane gap", |p| {
        let lane = p.arrangement().tracks[3].id;
        p.arrangement_mut().clips[1].track = lane;
    });
    let before = h.session().project().arrangement().clips.clone();
    h.studio.ws.playlist.selection = before.iter().take(2).map(|c| c.id).collect();
    clip_menu(&mut h, &before[0]);
    h.click(W::new("pl-clip-menu").with(("item", 2usize))); // Copy group
    h.click(W::new("arrangement-picker"));
    h.frame();
    h.click(W::new("arrangement-menu").with(("item", 2usize))); // New
    h.frame();
    let canvas = h.rect(W::new("pl-canvas"));
    let tracks = h.session().project().arrangement().tracks.clone();
    let last = tracks.len() - 1;
    h.move_to(vec2(
        canvas.x + 30.0,
        canvas.y + h.studio.ws.playlist.lane_h * (last as f32 + 0.5),
    ));
    command_key(&mut h, "v", peel_ui::KeyCode::KeyV);
    let clips = &h.session().project().arrangement().clips;
    assert_eq!(clips.len(), 2);
    assert_eq!(clips[0].track, tracks[last - 3].id);
    assert_eq!(clips[1].track, tracks[last].id);
    assert_eq!(
        clips[1].start - clips[0].start,
        before[1].start - before[0].start
    );
    assert!(
        peel_document::validate(h.session().project())
            .iter()
            .all(|i| !i.is_error())
    );
    // Too few lanes cannot silently flatten a copied group onto one lane.
    h.studio.session.doc.edit("Fewer lanes", |p| {
        p.arrangement_mut().clips.clear();
        p.arrangement_mut().tracks.truncate(2);
    });
    h.frame();
    h.move_to(h.rect(W::new("pl-canvas")).center());
    let history = h.session().doc.history_labels().count();
    command_key(&mut h, "v", peel_ui::KeyCode::KeyV);
    assert!(h.session().project().arrangement().clips.is_empty());
    assert_eq!(h.session().doc.history_labels().count(), history);
}

#[test]
fn playlist_clipboard_does_not_restore_deleted_pattern_references() {
    let mut h = Harness::new();
    let original = h.session().project().arrangement().clips[0].clone();
    let ClipContent::Pattern { pattern } = original.content else {
        unreachable!()
    };
    h.studio.ws.playlist.selection.insert(original.id);
    let canvas = h.rect(W::new("pl-canvas"));
    h.move_to(canvas.center());
    command_key(&mut h, "c", peel_ui::KeyCode::KeyC);
    h.studio.session.doc.edit("Remove source", |p| {
        p.patterns.retain(|p| p.id != pattern);
        p.arrangement_mut().clips.retain(|c| c.id != original.id);
    });
    let history = h.session().doc.history_labels().count();
    let before = h.session().project().arrangement().clips.clone();
    command_key(&mut h, "v", peel_ui::KeyCode::KeyV);
    assert_eq!(h.session().doc.history_labels().count(), history);
    assert_eq!(h.session().project().arrangement().clips, before);
    assert!(
        peel_document::validate(h.session().project())
            .iter()
            .all(|i| !i.is_error())
    );
}

#[test]
fn browser_presets_add_configured_channels() {
    let mut h = Harness::new();
    let n = h.session().project().channels.len();
    h.click(W::new(("browser-dev", "peel.synth.bass")).with("caret"));
    h.frame();
    // A click plays the preset and adds nothing.
    let acid = W::new(("browser-preset", "peel.synth.bass", "Acid"));
    h.click(acid);
    assert_eq!(h.session().project().channels.len(), n);
    // Its add button adds it.
    h.click(acid.with("add"));
    let p = h.session().project();
    assert_eq!(p.channels.len(), n + 1);
    let ch = p.channels.last().unwrap();
    assert_eq!(ch.name, "Acid");
    assert_eq!(ch.device.preset.as_deref(), Some("Acid"));
    let preset = peel_devices::presets("peel.synth.bass")
        .iter()
        .find(|p| p.name == "Acid")
        .unwrap();
    for (k, v) in preset.params {
        assert_eq!(ch.device.params.get(*k), Some(v), "{k}");
    }
    assert_eq!(h.studio.ws.selected_channel, Some(ch.id));
}

#[test]
fn browser_instruments_add_on_a_double_click_only() {
    let mut h = Harness::new();
    let n = h.session().project().channels.len();
    let row = W::new(("browser-dev", "peel.keys.tine"));
    h.click(row);
    h.click(row);
    assert_eq!(h.session().project().channels.len(), n, "clicks only play");
    let c = h.rect(row).center();
    h.move_to(c);
    h.ui.input.double_clicked = true;
    h.press(0);
    h.release(0);
    h.frame();
    let p = h.session().project();
    assert_eq!(p.channels.len(), n + 1, "one channel, not one per click");
    assert_eq!(p.channels.last().unwrap().device.type_id, "peel.keys.tine");
}

#[test]
fn duplicating_a_channel_copies_its_sound_effects_and_notes() {
    let mut h = Harness::new();
    let (src, track, pid) = {
        let p = h.session().project();
        let ch = p.channels.iter().find(|c| c.name == "Kick").unwrap();
        (ch.id, ch.track, p.patterns[0].id)
    };
    h.studio.session.doc.edit("Set up", |p| {
        p.channel_mut(src).unwrap().gain_db = -4.0;
        let fx = template::device("peel.fx.compressor", None);
        p.mixer.track_mut(track).unwrap().inserts.push(fx);
        std::sync::Arc::make_mut(&mut p.patterns[0])
            .controllers
            .push(peel_document::ControllerLane {
                channel: src,
                number: 1,
                points: vec![peel_document::ControllerPoint {
                    position: Time::ZERO,
                    value: 0.5,
                }],
            });
    });
    let before = h.session().project().clone();
    let lanes = |p: &peel_document::Project, ch| {
        p.pattern(pid)
            .unwrap()
            .controllers
            .iter()
            .filter(|l| l.channel == ch)
            .count()
    };
    let notes = |p: &peel_document::Project, ch| -> Vec<(Time, u8)> {
        p.pattern(pid)
            .unwrap()
            .notes_for(ch)
            .map(|n| (n.start, n.key))
            .collect()
    };
    let copy =
        crate::rack::duplicate_channel(&mut h.studio.session, &mut h.studio.ws, src, true).unwrap();
    let p = h.session().project().clone();
    let at = p.channels.iter().position(|c| c.id == src).unwrap();
    let ch = &p.channels[at + 1];
    assert_eq!(ch.id, copy, "the copy follows the original");
    assert_eq!(ch.name, "Kick 2");
    assert_eq!(ch.gain_db, -4.0);
    let original = p.channel(src).unwrap();
    assert_eq!(ch.device.params, original.device.params);
    assert_ne!(ch.device.id, original.device.id);
    // Its own track, with a copy of the effect.
    assert_ne!(ch.track, track);
    let (a, b) = (
        p.mixer.track(track).unwrap(),
        p.mixer.track(ch.track).unwrap(),
    );
    assert_eq!(b.inserts.len(), 1);
    assert_eq!(b.inserts[0].type_id, a.inserts[0].type_id);
    assert_ne!(b.inserts[0].id, a.inserts[0].id);
    assert!(!notes(&p, src).is_empty());
    assert_eq!(notes(&p, copy), notes(&p, src));
    assert_eq!((lanes(&p, src), lanes(&p, copy)), (1, 1));
    assert_eq!(h.studio.ws.selected_channel, Some(copy));
    assert!(peel_document::validate(&p).iter().all(|i| !i.is_error()));
    // The next copy counts on, and can leave the notes behind.
    let third =
        crate::rack::duplicate_channel(&mut h.studio.session, &mut h.studio.ws, copy, false)
            .unwrap();
    let p = h.session().project().clone();
    assert_eq!(p.channel(third).unwrap().name, "Kick 3");
    assert!(notes(&p, third).is_empty());
    assert_eq!(lanes(&p, third), 0);
    // Deleting a channel takes its controller moves with it.
    crate::rack::delete_channel(&mut h.studio.session, &mut h.studio.ws, copy);
    let p = h.session().project().clone();
    assert_eq!((lanes(&p, src), lanes(&p, copy)), (1, 0));
    assert!(peel_document::validate(&p).iter().all(|i| !i.is_error()));
    h.studio.session.doc.undo();
    // One undo step each.
    h.studio.session.doc.undo();
    h.studio.session.doc.undo();
    assert_eq!(h.session().project().channels, before.channels);
    assert_eq!(h.session().project().mixer, before.mixer);
}

#[test]
fn dropping_a_sample_on_a_lane_adds_an_audio_clip() {
    let dir = std::env::temp_dir().join(format!("peel-app-audio-{}", peel_document::Id::new()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("tone.wav");
    let sr = 48_000u32;
    let tone: Vec<f32> = (0..sr)
        .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / sr as f32).sin() * 0.5)
        .collect();
    peel_media::write_wav(&path, &[&tone, &tone], sr, peel_media::WavFormat::PCM24).unwrap();

    let mut h = Harness::new();
    let lane = h.session().project().arrangement().tracks[4].id;
    let canvas = h.rect(W::new("pl-canvas"));
    let lane_h = h.studio.ws.playlist.lane_h;
    h.ui.start_drag(peel_ui::DragPayload {
        data: Box::new(crate::browser::BrowserItem::Sample(path.clone())),
        label: "tone".into(),
        color: peel_ui::Color::WHITE,
    });
    h.ui.input.down[0] = true;
    let p = vec2(canvas.x + 50.0, canvas.y + lane_h * 4.5);
    h.move_to(p);
    h.release(0);
    let clip = h
        .session()
        .project()
        .arrangement()
        .clips
        .iter()
        .find(|c| matches!(c.content, ClipContent::Audio { .. }))
        .cloned()
        .expect("audio clip");
    assert_eq!(clip.track, lane);
    // One second at 118 BPM is just under two beats.
    assert!(
        clip.length >= Time::new(15, 8) && clip.length <= Time::beats(2),
        "{:?}",
        clip.length
    );
    let ClipContent::Audio { asset, .. } = clip.content else {
        unreachable!()
    };
    // The decode runs on the loader thread; peaks appear once it finishes.
    let mut ok = false;
    for _ in 0..200 {
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.frame();
        if h.session().audio_peaks(asset).is_some() {
            ok = true;
            break;
        }
    }
    assert!(ok, "peaks computed");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn dragging_a_clip_left_edge_trims_its_start() {
    let mut h = Harness::new();
    let beat_clip = h.session().project().arrangement().clips[0].clone();
    let canvas = h.rect(W::new("pl-canvas"));
    let zoom = h.studio.ws.playlist.zoom_x;
    let lane_h = h.studio.ws.playlist.lane_h;
    let from = vec2(canvas.x + 3.0, canvas.y + lane_h * 0.6);
    h.drag(from, from + vec2(zoom * 4.0, 0.0), 8);
    let c = h
        .session()
        .project()
        .arrangement()
        .clips
        .iter()
        .find(|c| c.id == beat_clip.id)
        .cloned()
        .unwrap();
    assert_eq!(c.start, Time::beats(4));
    assert_eq!(c.offset, Time::beats(4));
    assert_eq!(c.length, beat_clip.length - Time::beats(4));
    assert_eq!(c.end(), beat_clip.end(), "the end stays put");
}

#[test]
fn automating_a_fader_creates_an_editable_clip() {
    let mut h = Harness::new();
    h.click(W::new(("dock-tab", "Mixer")));
    h.frame();
    let track = h.session().project().mixer.tracks[1].id;
    let fader = h.rect(W::new(("fader", track)));
    h.move_to(fader.center());
    h.move_to(fader.center());
    h.press(1);
    h.release(1);
    h.frame();
    h.click(
        W::new(("fader", track))
            .with("automate")
            .with(("item", 0usize)),
    );
    let clip = h
        .session()
        .project()
        .arrangement()
        .clips
        .iter()
        .find(|c| matches!(&c.content, ClipContent::Automation { target: peel_document::AutomationTarget::TrackGain { track: t }, .. } if *t == track))
        .cloned()
        .expect("automation clip");
    let ClipContent::Automation { points, .. } = &clip.content else {
        unreachable!()
    };
    assert_eq!(points.len(), 2);
    // Click inside the envelope to add a breakpoint.
    h.frame();
    let canvas = h.rect(W::new("pl-canvas"));
    let lane = h
        .session()
        .project()
        .arrangement()
        .tracks
        .iter()
        .position(|t| t.id == clip.track)
        .unwrap();
    let lane_h = h.studio.ws.playlist.lane_h;
    let zoom = h.studio.ws.playlist.zoom_x;
    let p = vec2(
        canvas.x + zoom * 6.0,
        canvas.y + lane_h * lane as f32 + lane_h * 0.75,
    );
    h.click_at(p);
    let after = h
        .session()
        .project()
        .arrangement()
        .clips
        .iter()
        .find(|c| c.id == clip.id)
        .cloned()
        .unwrap();
    let ClipContent::Automation { points, .. } = &after.content else {
        unreachable!()
    };
    assert_eq!(points.len(), 3, "{points:?}");
    assert!(points.windows(2).all(|w| w[0].position <= w[1].position));
}

#[test]
fn history_panel_jumps_back_several_steps() {
    let mut h = Harness::new();
    for bpm in [100.0, 110.0, 120.0] {
        h.studio
            .session
            .doc
            .edit(format!("Tempo {bpm}"), |p| p.set_bpm(bpm));
    }
    h.frame();
    let undo = h.rect(W::new("undo")).center();
    h.move_to(undo);
    h.move_to(undo);
    h.press(1);
    h.release(1);
    h.frame();
    // Click the second entry (two steps back).
    h.click(W::new(("history-undo", 1usize)));
    assert_eq!(h.session().project().bpm(), 100.0);
    assert_eq!(h.session().doc.redo_label(), Some("Tempo 110"));
}

#[test]
fn adding_a_send_routes_a_track_to_a_bus() {
    let mut h = Harness::new();
    // Make a bus and focus the Piano track.
    h.studio.session.doc.edit("Add bus", |p| {
        p.mixer.tracks.push(peel_document::MixerTrack {
            id: peel_document::Id::new(),
            name: "Verb".into(),
            color: peel_document::PALETTE[7],
            gain_db: 0.0,
            pan: 0.0,
            muted: false,
            solo: false,
            inserts: vec![],
            output: None,
            sends: vec![],
        })
    });
    let piano = h
        .session()
        .project()
        .mixer
        .tracks
        .iter()
        .find(|t| t.name == "Piano")
        .unwrap()
        .id;
    let bus = h.session().project().mixer.tracks.last().unwrap().id;
    h.studio.ws.focus = Some(crate::workspace::Focus::Track(piano));
    h.frame();
    h.click(W::new(("send-add", piano)));
    h.frame();
    // The bus is the only valid target besides other channel tracks; pick it by name.
    let targets: Vec<String> = h
        .session()
        .project()
        .mixer
        .tracks
        .iter()
        .skip(1)
        .filter(|t| t.id != piano)
        .map(|t| t.name.clone())
        .collect();
    let idx = targets.iter().position(|n| n == "Verb").unwrap();
    h.click(W::new(("send-menu", piano)).with(("item", idx)));
    let t = h.session().project().mixer.track(piano).unwrap().clone();
    assert_eq!(t.sends.len(), 1);
    assert_eq!(t.sends[0].target, bus);
    // The bus can no longer send back to the piano track (that would loop).
    assert!(super::inspector_reaches(h.session().project(), piano, bus));
}

#[test]
fn deleting_a_mixer_track_reroutes_its_channel() {
    let mut h = Harness::new();
    h.click(W::new(("dock-tab", "Mixer")));
    h.frame();
    let kick_track = h
        .session()
        .project()
        .mixer
        .tracks
        .iter()
        .find(|t| t.name == "Kick")
        .unwrap()
        .id;
    let name = h.rect(W::new(("strip-name", kick_track))).center();
    h.move_to(name);
    h.move_to(name);
    h.press(1);
    h.release(1);
    h.frame();
    let delete_index = 2 + 1 + peel_document::PALETTE.len() + 1;
    h.click(W::new(("strip-menu", kick_track)).with(("item", delete_index)));
    let p = h.session().project();
    assert!(p.mixer.track(kick_track).is_none());
    let kick = p.channels.iter().find(|c| c.name == "Kick").unwrap();
    assert_eq!(
        kick.track, p.mixer.tracks[0].id,
        "kick now plays through the master"
    );
    assert!(peel_document::validate(p).iter().all(|i| !i.is_error()));
}

#[test]
fn tapping_the_bpm_label_sets_the_tempo() {
    let mut h = Harness::new();
    let label = h.rect(W::new("tap-tempo")).center();
    for _ in 0..4 {
        h.click_at(label);
        h.frames(26); // 4 + 26 frames = half a second per tap
    }
    let bpm = h.session().project().bpm();
    assert!((bpm - 120.0).abs() < 0.6, "{bpm}");
    assert_eq!(
        h.session()
            .doc
            .history_labels()
            .filter(|l| *l == "Tap tempo")
            .count(),
        1
    );
}

#[test]
fn lane_menu_inserts_and_deletes_lanes() {
    let mut h = Harness::new();
    let lanes = h.session().project().arrangement().tracks.clone();
    let drums = lanes[0].id;
    let open_menu = |h: &mut Harness, lane: peel_document::Id| {
        let r = h.rect(W::new(("pl-lane-name", lane))).center();
        h.move_to(r);
        h.move_to(r);
        h.press(1);
        h.release(1);
        h.frame();
    };
    open_menu(&mut h, drums);
    h.click(W::new(("pl-lane-menu", drums)).with(("item", 1usize)));
    assert_eq!(
        h.session().project().arrangement().tracks.len(),
        lanes.len() + 1
    );
    assert_ne!(
        h.session().project().arrangement().tracks[0].id,
        drums,
        "new lane above"
    );
    h.frame();
    open_menu(&mut h, drums);
    h.click(W::new(("pl-lane-menu", drums)).with(("item", 5usize)));
    let arr = h.session().project().arrangement();
    assert!(arr.tracks.iter().all(|t| t.id != drums));
    assert!(
        arr.clips.iter().all(|c| c.track != drums),
        "its clips went with it"
    );
}

/// Random input across the whole window must never panic or leave the
/// project invalid. Seeded so failures reproduce.
#[test]
fn monkey_input_keeps_the_project_valid() {
    monkey(&[1u64, 7, 42, 3, 99]);
}

/// Many more seeds; run with `cargo test -p peel-app -- --ignored monkey_long`.
#[test]
#[ignore = "long"]
fn monkey_long() {
    let seeds: Vec<u64> = (100..160).collect();
    monkey(&seeds);
}

fn monkey(seeds: &[u64]) {
    for &seed in seeds {
        let mut h = Harness::new();
        // Later seeds work on the House project with the tempo strip open.
        if seed % 2 == 1 && seed != 1 && seed != 7 {
            h.studio
                .session
                .replace_project(peel_session::template::house());
            h.studio.ws.playlist.show_tempo = true;
            h.frames(2);
        }
        let mut state = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let mut rnd = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as f32 / (1u64 << 31) as f32
        };
        let keys = [
            peel_ui::NamedKey::Delete,
            peel_ui::NamedKey::ArrowUp,
            peel_ui::NamedKey::ArrowDown,
            peel_ui::NamedKey::Escape,
            peel_ui::NamedKey::F6,
            peel_ui::NamedKey::F7,
            peel_ui::NamedKey::F9,
            peel_ui::NamedKey::F10,
        ];
        for step in 0..600 {
            let p = vec2(rnd() * 1440.0, rnd() * 900.0);
            match (rnd() * 10.0) as u32 {
                0..=3 => h.click_at(p),
                4 => {
                    let to = vec2(rnd() * 1440.0, rnd() * 900.0);
                    h.drag(p, to, 4);
                }
                5 => {
                    h.move_to(p);
                    h.press(1);
                    h.release(1);
                }
                6 => {
                    h.move_to(p);
                    h.ui.input.scroll = vec2(0.0, (rnd() - 0.5) * 200.0);
                    h.frame();
                }
                7 => {
                    let k = keys[(rnd() * keys.len() as f32) as usize % keys.len()];
                    h.ui.input.keys.push(peel_ui::input::KeyPress {
                        key: peel_ui::Key::Named(k),
                        code: None,
                        repeat: false,
                        modifiers: Default::default(),
                        consumed: false,
                    });
                    h.frame();
                }
                8 => {
                    h.studio.session.doc.undo();
                    h.frame();
                }
                9 if rnd() < 0.5 => {
                    h.move_to(p);
                    h.move_to(p);
                    h.ui.input.double_clicked = true;
                    h.press(0);
                    h.release(0);
                }
                _ => h.frames(2),
            }
            if step % 100 == 0 {
                let issues = peel_document::validate(h.session().project());
                assert!(
                    issues.iter().all(|i| !i.is_error()),
                    "seed {seed} step {step}: {issues:?}"
                );
            }
        }
        let issues = peel_document::validate(h.session().project());
        assert!(
            issues.iter().all(|i| !i.is_error()),
            "seed {seed}: {issues:?}"
        );
    }
}

#[test]
fn slicing_a_clip_keeps_the_music_identical() {
    use std::collections::HashMap;
    let mut h = Harness::new();
    let notes = |h: &Harness| -> Vec<(u64, u8)> {
        let p = h.session().project();
        let slots: HashMap<_, _> = p
            .channels
            .iter()
            .enumerate()
            .map(|(i, c)| (c.device.id, i as u32))
            .collect();
        let meters: HashMap<_, _> = p
            .mixer
            .tracks
            .iter()
            .enumerate()
            .map(|(i, t)| (t.id, i as u16))
            .collect();
        let samples = HashMap::new();
        let ctx = peel_session::CompileContext {
            mode: PlayMode::Song,
            slots: &slots,
            meters: &meters,
            samples: &samples,
        };
        let (plan, _) = peel_session::compile(p, &ctx);
        let mut v: Vec<(u64, u8)> = plan
            .sequence
            .iter()
            .filter_map(|e| match e.kind {
                peel_engine::SeqKind::NoteOn { key, .. } => {
                    Some(((e.beat * 960.0).round() as u64, key))
                }
                _ => None,
            })
            .collect();
        v.sort();
        v
    };
    let before = notes(&h);
    let clips_before = h.session().project().arrangement().clips.len();
    // Slice the Beat clip at bar 3 and the Chords clip at a beat inside a chord.
    let beat = h.session().project().arrangement().clips[0].clone();
    crate::playlist::slice_clip(&mut h.studio.session, &beat, Time::beats(8));
    let chords = h.session().project().arrangement().clips[1].clone();
    crate::playlist::slice_clip(&mut h.studio.session, &chords, Time::beats(6));
    assert_eq!(
        h.session().project().arrangement().clips.len(),
        clips_before + 2
    );
    let after = notes(&h);
    // Every original onset survives; chords sounding across the cut are
    // chased (restarted at the cut) so they keep sounding.
    // Multiset difference: after minus before.
    let mut extra = after.clone();
    for n in &before {
        let i = extra
            .iter()
            .position(|x| x == n)
            .unwrap_or_else(|| panic!("lost {n:?}"));
        extra.remove(i);
    }
    assert!(
        extra.iter().all(|(t, _)| *t == 6 * 960),
        "only chased notes at the cut: {extra:?}"
    );
    assert_eq!(extra.len(), 6, "three piano and three pad notes chased");
}

#[test]
fn duplicating_an_arrangement_shares_patterns() {
    let mut h = Harness::new();
    let original = h.session().project().arrangement().as_ref().clone();
    h.click(W::new("arrangement-picker"));
    h.frame();
    // Items: one arrangement, separator, then New, Duplicate, ...
    h.click(W::new("arrangement-menu").with(("item", 3usize)));
    let p = h.session().project();
    assert_eq!(p.arrangements.len(), 2);
    let copy = p.arrangement();
    assert_ne!(copy.id, original.id, "the copy is active");
    assert_eq!(copy.clips.len(), original.clips.len());
    assert!(
        copy.clips
            .iter()
            .all(|c| original.clips.iter().all(|o| o.id != c.id)),
        "new clip ids"
    );
    let beat = p.patterns[0].id;
    assert_eq!(
        p.pattern_usage(beat),
        2,
        "both arrangements use the same Beat pattern"
    );
    assert!(peel_document::validate(p).iter().all(|i| !i.is_error()));
}

#[test]
fn markers_jump_move_and_get_added() {
    let mut h = Harness::new();
    let markers = |h: &Harness| h.session().project().arrangement().markers.clone();
    let drop = markers(&h)[1].clone();
    assert_eq!(drop.name, "Drop");
    // Click: the playhead jumps there in Song mode.
    h.click(W::new(("marker", drop.id)));
    assert_eq!(h.session().mode(), PlayMode::Song);
    assert!(
        (h.session().start_position() - 16.0).abs() < 1e-6,
        "{}",
        h.session().start_position()
    );
    // Drag four bars right.
    let r = h.rect(W::new(("marker", drop.id)));
    let bar_px = {
        let a = h.rect(W::new(("marker", markers(&h)[0].id)));
        (r.x - a.x) / 4.0
    };
    let from = vec2(r.x + 6.0, r.center().y);
    h.drag(from, from + vec2(bar_px * 4.0, 0.0), 8);
    let moved = markers(&h).into_iter().find(|m| m.id == drop.id).unwrap();
    assert_eq!(moved.position, Time::beats(32));
    assert_eq!(h.session().doc.undo_label(), Some("Move marker"));
    // Right-click the ruler: Add marker.
    let ruler = h.rect(W::new("pl-ruler"));
    h.move_to(vec2(ruler.x + bar_px * 2.0 + 2.0, ruler.y + 6.0));
    h.press(1);
    h.release(1);
    h.click(W::new("pl-ruler").with("menu").with(("item", 0usize)));
    let all = markers(&h);
    assert_eq!(all.len(), 3);
    assert!(
        all.windows(2).all(|w| w[0].position <= w[1].position),
        "kept in order"
    );
    assert_eq!(all[1].position, Time::beats(8));
}

#[test]
fn recording_audio_onto_an_armed_lane() {
    use peel_document::ClipContent;
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("peel-app-rec-{}", peel_document::Id::new()));
    h.studio.session.set_recordings_dir(Some(dir.clone()));
    let mut input = h.studio.session.open_injected_input(48_000, 1);
    let lane = h.session().project().arrangement().tracks[4].id;
    // The arm button shows on hover.
    let head = h.rect(W::new(("pl-lane-name", lane)));
    h.move_to(head.center());
    h.click(W::new(("pl-arm", lane)));
    assert!(h.session().is_lane_armed(lane));
    h.studio.session.set_mode(PlayMode::Song);
    h.click(W::new("rec"));
    h.studio.session.play();
    h.frame();
    assert!(
        h.session().is_recording(),
        "Record + Play in Song mode starts a take"
    );
    let tone: Vec<f32> = (0..24_000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
    for chunk in tone.chunks(512) {
        input.push(chunk);
        std::thread::sleep(std::time::Duration::from_millis(4));
        h.frame();
    }
    h.studio.session.stop();
    let start = std::time::Instant::now();
    let on_lane = |h: &Harness| {
        h.session()
            .project()
            .arrangement()
            .clips
            .iter()
            .filter(|c| c.track == lane && matches!(c.content, ClipContent::Audio { .. }))
            .count()
    };
    while on_lane(&h) == 0 {
        assert!(start.elapsed().as_secs() < 10, "the take became a clip");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame();
    }
    assert_eq!(on_lane(&h), 1);
    assert_eq!(h.session().doc.undo_label(), Some("Record audio"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_inspector_edits_a_selected_audio_clip() {
    let dir = std::env::temp_dir().join(format!("peel-app-clip-{}", peel_document::Id::new()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("quiet.wav");
    let sr = 48_000u32;
    // Peaks at 0.25 (-12 dB).
    let tone: Vec<f32> = (0..sr)
        .map(|i| (i as f32 * 220.0 * std::f32::consts::TAU / sr as f32).sin() * 0.25)
        .collect();
    peel_media::write_wav(&path, &[&tone, &tone], sr, peel_media::WavFormat::FLOAT32).unwrap();
    let mut h = Harness::new();
    let lane = h.session().project().arrangement().tracks[4].id;
    h.studio
        .session
        .add_audio_clip(lane, Time::beats(1), &path)
        .expect("add clip");
    let clip = |h: &Harness| {
        h.session()
            .project()
            .arrangement()
            .clips
            .iter()
            .find(|c| c.track == lane)
            .cloned()
            .expect("clip")
    };
    let id = clip(&h).id;
    let ClipContent::Audio { asset, .. } = clip(&h).content else {
        unreachable!()
    };
    for _ in 0..300 {
        if h.session().sample(asset).is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.frame();
    }
    // Clicking the clip shows it in the inspector.
    let canvas = h.rect(W::new("pl-canvas"));
    let (zoom, lane_h) = (h.studio.ws.playlist.zoom_x, h.studio.ws.playlist.lane_h);
    h.click_at(vec2(canvas.x + zoom * 1.5, canvas.y + lane_h * 4.6));
    assert_eq!(h.studio.ws.focus, Some(crate::workspace::Focus::Clip(id)));
    h.frame();
    h.click(W::new(("clip-rev", id)));
    h.click(W::new(("clip-normalize", id)));
    let ClipContent::Audio {
        gain_db, reversed, ..
    } = clip(&h).content
    else {
        unreachable!()
    };
    assert!(reversed, "reversed");
    assert!(
        (gain_db - 12.04).abs() < 0.1,
        "normalized to 0 dB: {gain_db}"
    );
    // Route to the Drums mixer track.
    let drums = h.session().project().mixer.tracks[1].id;
    h.click(W::new(("clip-output", id)));
    h.click(
        W::new(("clip-output", id))
            .with("menu")
            .with(("item", 1usize)),
    );
    let ClipContent::Audio { track, .. } = clip(&h).content else {
        unreachable!()
    };
    assert_eq!(track, drums);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_tempo_strip_adds_drags_and_ramps_tempo_changes() {
    let mut h = Harness::new();
    h.click(W::new("pl-tempo"));
    assert!(h.studio.ws.playlist.show_tempo);
    h.frame();
    let lane = h.rect(W::new("tempo-lane"));
    let zoom = h.studio.ws.playlist.zoom_x;
    let tempo = |h: &Harness| h.session().project().tempo.clone();
    // Double-click at bar 5.
    let p = vec2(lane.x + zoom * 16.0, lane.center().y);
    h.move_to(p);
    h.move_to(p);
    h.ui.input.double_clicked = true;
    h.press(0);
    h.release(0);
    assert_eq!(tempo(&h).len(), 2);
    assert_eq!(tempo(&h)[1].start, Time::beats(16));
    assert_eq!(tempo(&h)[1].bpm, 118.0);
    // Drag it up a little: faster, same place, and no runaway.
    let pt = h.rect(W::new(("tempo-pt", 1usize))).center();
    h.drag(pt, pt - vec2(0.0, 10.0), 10);
    let fast = tempo(&h)[1].bpm;
    assert!(fast > 118.0 && fast < 135.0, "{fast}");
    assert_eq!(tempo(&h)[1].start, Time::beats(16));
    assert_eq!(h.session().doc.undo_label(), Some("Change tempo"));
    // Ramp from the start into it.
    let first = h.rect(W::new(("tempo-pt", 0usize))).center();
    h.move_to(first);
    h.press(1);
    h.release(1);
    h.click(
        W::new(("tempo-pt", 0usize))
            .with("menu")
            .with(("item", 0usize)),
    );
    assert_eq!(tempo(&h)[0].ramp_to, Some(fast));
    let map = peel_time::TempoMap::from_segments(&tempo(&h));
    let mid = map.bpm_at(8.0);
    assert!(mid > 118.0 && mid < fast, "{mid}");
}

#[test]
fn dragging_a_tension_handle_bends_an_automation_segment() {
    use peel_document::{AutomationPoint, AutomationTarget};
    let mut h = Harness::new();
    let track = h.session().project().mixer.tracks[1].id;
    let id = crate::playlist::create_automation(
        &mut h.studio.session,
        &mut h.studio.ws,
        AutomationTarget::TrackGain { track },
        0.5,
    );
    h.studio.session.doc.edit("Shape", |p| {
        if let Some(c) = p.arrangement_mut().clips.iter_mut().find(|c| c.id == id)
            && let ClipContent::Automation { points, .. } = &mut c.content
        {
            *points = vec![
                AutomationPoint::new(Time::ZERO, 0.2),
                AutomationPoint::new(Time::beats(16), 0.8),
            ];
        }
    });
    h.frame();
    let canvas = h.rect(W::new("pl-canvas"));
    let handle = crate::playlist::tension_handle_at(canvas, &h.studio.ws, h.session(), id, 0)
        .expect("a rising segment has a handle");
    // Pull the middle down: the segment starts slowly (positive tension).
    h.drag(handle, handle + vec2(0.0, 30.0), 6);
    let points = |h: &Harness| match &h
        .session()
        .project()
        .arrangement()
        .clips
        .iter()
        .find(|c| c.id == id)
        .unwrap()
        .content
    {
        ClipContent::Automation { points, .. } => points.clone(),
        _ => unreachable!(),
    };
    let k = points(&h)[0].tension;
    assert!(k > 0.2, "bent: {k}");
    assert_eq!(points(&h).len(), 2, "no point added");
    assert_eq!(h.session().doc.undo_label(), Some("Bend automation"));
    let mid = peel_document::automation_value(&points(&h), Time::beats(8)).unwrap();
    assert!(mid < 0.5, "the middle is lower than a straight line: {mid}");
    // Double-click straightens it.
    let handle =
        crate::playlist::tension_handle_at(canvas, &h.studio.ws, h.session(), id, 0).unwrap();
    h.move_to(handle);
    h.move_to(handle);
    h.ui.input.double_clicked = true;
    h.press(0);
    h.release(0);
    assert_eq!(points(&h)[0].tension, 0.0);
}

#[test]
fn note_tools_preview_cancel_and_apply() {
    let mut h = Harness::new();
    let p = h.session().project().clone();
    let chords = p.patterns.iter().find(|x| x.name == "Chords").unwrap().id;
    let piano = p.channels.iter().find(|c| c.name == "Piano").unwrap().id;
    h.studio.session.select_pattern(chords);
    h.studio.ws.selected_channel = Some(piano);
    h.click(W::new(("dock-tab", "Piano roll")));
    h.frame();
    let shape = |h: &Harness| {
        let mut v: Vec<(Time, u8, Time)> = h
            .session()
            .playback_pattern(chords)
            .unwrap()
            .notes_for(piano)
            .map(|n| (n.start, n.key, n.length))
            .collect();
        v.sort();
        v
    };
    h.studio.session.doc.edit("Set tempo", |p| p.set_bpm(90.0));
    h.studio.session.doc.undo();
    h.studio.session.doc.mark_saved();
    let p = h.session().project().clone();
    let original = shape(&h);
    let undo_before = h.session().doc.undo_label().map(str::to_string);
    // Open: the first tool previews at once.
    h.click(W::new("roll-note-tools"));
    assert!(crate::note_tools::is_open(&h.ui));
    // Arpeggiate turns each chord into a run of single notes.
    h.click(W::new(("note-tool", 3usize)));
    assert_eq!(h.session().project(), &p);
    assert!(!h.session().doc.is_dirty());
    let arp = shape(&h);
    assert!(
        arp.len() > original.len(),
        "{} vs {}",
        arp.len(),
        original.len()
    );
    let mut onsets: Vec<Time> = arp.iter().map(|x| x.0).collect();
    onsets.dedup();
    assert_eq!(onsets.len(), arp.len(), "one note at a time");
    // Cancel restores exactly, with no undo step left behind.
    h.click(W::new("note-tool-cancel"));
    assert!(!crate::note_tools::is_open(&h.ui));
    assert_eq!(shape(&h), original);
    assert_eq!(
        h.session().doc.undo_label().map(str::to_string),
        undo_before
    );
    assert_eq!(h.session().doc.redo_label(), Some("Set tempo"));
    assert!(h.studio.ws.roll.selection.is_empty());
    assert!(!h.session().doc.is_dirty());
    h.click(W::new("roll-note-tools"));
    named_key(&mut h, peel_ui::NamedKey::Escape, peel_ui::KeyCode::Escape);
    assert_eq!(shape(&h), original);
    assert!(!crate::note_tools::is_open(&h.ui));

    // Chop and apply: one undo step that restores the original.
    h.click(W::new("roll-note-tools"));
    h.click(W::new(("note-tool", 2usize)));
    h.click(W::new("note-tool-apply"));
    let chopped = shape(&h);
    assert!(chopped.len() > original.len());
    assert_eq!(h.session().doc.undo_label(), Some("Chop"));
    h.studio.session.doc.undo();
    assert_eq!(shape(&h), original);
}

#[test]
fn the_welcome_screen_starts_a_house_project() {
    let mut h = Harness::new();
    h.studio.welcome = true;
    h.frame();
    h.click(W::new(("welcome-template", 2usize)));
    assert!(!h.studio.welcome);
    assert_eq!(h.session().project().bpm(), 124.0);
    assert!(
        h.session()
            .project()
            .channels
            .iter()
            .any(|c| c.name == "Pad")
    );
}

#[test]
fn the_perform_view_launches_and_stops_clips() {
    let mut h = Harness::new();
    h.click(W::new(("dock-tab", "Perform")));
    h.frame();
    let slots = h.session().performance_slots();
    let (lane, beat) = (slots[0].0, slots[0].1[0].clip);
    h.click(W::new(("perform-slot", beat)));
    assert!(h.session().performing() && h.session().is_playing());
    assert_eq!(
        h.session().slot_state(lane, beat),
        peel_session::SlotState::Playing
    );
    // A scene launch queues the other lanes; Stop all ends the performance.
    h.click(W::new(("perform-scene", 0usize)));
    h.click(W::new("perform-stop"));
    assert!(!h.session().performing() && !h.session().is_playing());
}

#[test]
fn chopping_an_audio_clip_cuts_it_at_each_hit() {
    let dir = std::env::temp_dir().join(format!("peel-app-chop-{}", peel_document::Id::new()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("hits.wav");
    let sr = 48_000u32;
    // Four hits half a second apart.
    let mut x = vec![0.0f32; sr as usize * 2];
    for k in 0..4 {
        let at = k * sr as usize / 2;
        for i in 0..400 {
            x[at + i] = (1.0 - i as f32 / 400.0) * if i % 2 == 0 { 0.8 } else { -0.8 };
        }
    }
    peel_media::write_wav(&path, &[&x, &x], sr, peel_media::WavFormat::FLOAT32).unwrap();
    let mut h = Harness::new();
    let lane = h.session().project().arrangement().tracks[4].id;
    h.studio
        .session
        .add_audio_clip(lane, Time::beats(4), &path)
        .unwrap();
    let clip = h
        .session()
        .project()
        .arrangement()
        .clips
        .iter()
        .find(|c| c.track == lane)
        .unwrap()
        .clone();
    let ClipContent::Audio { asset, .. } = clip.content else {
        unreachable!()
    };
    for _ in 0..300 {
        if h.session().sample(asset).is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.frame();
    }
    assert_eq!(
        crate::playlist::chop_at_hits(&mut h.studio.session, &clip),
        Some(4)
    );
    let mut pieces: Vec<_> = h
        .session()
        .project()
        .arrangement()
        .clips
        .iter()
        .filter(|c| c.track == lane)
        .cloned()
        .collect();
    pieces.sort_by_key(|c| c.start);
    assert_eq!(pieces.len(), 4);
    let beat = 118.0 / 60.0 * 0.5;
    for (k, p) in pieces.iter().enumerate() {
        let want = 4.0 + k as f64 * beat;
        assert!(
            (p.start.as_f64() - want).abs() < 0.03,
            "piece {k} at {} not {want}",
            p.start.as_f64()
        );
        // Each piece reads the file where it sits.
        assert_eq!(p.offset, clip.offset + (p.start - clip.start));
    }
    assert_eq!(pieces.last().unwrap().end(), clip.end());
    assert_eq!(h.session().doc.undo_label(), Some("Chop at hits"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn export_controls_follow_the_codec_and_keep_valid_settings() {
    use peel_media::AudioFormat;
    let mut h = Harness::new();
    h.studio.export();
    h.frames(2);
    h.click(W::new("export-bits").with(2usize));
    h.click(W::new("export-rate").with(3usize));
    assert_eq!(h.studio.ws.export_bits, 32);
    assert_eq!(h.studio.ws.export_rate, 96_000);
    h.click(W::new("export-format").with(1usize));
    h.frames(2);
    assert_eq!(h.studio.ws.export_format, AudioFormat::Mp3);
    assert_eq!(h.studio.ws.export_rate, 48_000);
    assert_eq!(h.studio.ws.export_bits, 24);
    assert!(
        h.ui.widget_rect(W::new("export-bits").with(0usize))
            .is_none()
    );
    assert!(
        h.ui.widget_rect(W::new("export-dither").with(0usize))
            .is_none()
    );
    h.click(W::new("export-bitrate").with(1usize));
    assert_eq!(h.studio.ws.export_bitrate, 192);
    h.click(W::new("export-channels").with(1usize));
    h.click(W::new("export-normalize").with(1usize));
    h.click(W::new("export-stems").with(1usize));
    assert!(h.studio.ws.export_mono && h.studio.ws.export_normalize && h.studio.ws.export_stems);
    h.click(W::new("export-format").with(2usize));
    h.frames(2);
    assert_eq!(h.studio.ws.export_format, AudioFormat::Flac);
    assert!(
        h.ui.widget_rect(W::new("export-bits").with(2usize))
            .is_none()
    );
    assert!(
        h.ui.widget_rect(W::new("export-dither").with(0usize))
            .is_some()
    );
    assert!(
        h.ui.widget_rect(W::new("export-bitrate").with(0usize))
            .is_none()
    );
    let export = h.rect(W::new("export-audio"));
    assert!(export.bottom() <= 900.0);
    assert!(export.right() <= 1440.0);
}

fn named_key(h: &mut Harness, key: peel_ui::NamedKey, code: peel_ui::KeyCode) {
    h.ui.input.keys.push(peel_ui::input::KeyPress {
        key: peel_ui::Key::Named(key),
        code: Some(code),
        repeat: false,
        modifiers: peel_ui::Modifiers::default(),
        consumed: false,
    });
    h.frame();
}

fn temp_scripts_dir(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("peel-app-{tag}-{}", peel_document::Id::new()))
}

/// Frames until the running script finishes, for at most ten seconds.
fn wait_for_script(h: &mut Harness) {
    let start = std::time::Instant::now();
    while h.studio.scripts.is_running() {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(10),
            "the script finished within its deadline"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame();
    }
}

#[test]
fn f8_and_the_rail_show_scripts_in_place_of_the_inspector() {
    use crate::scripts::PANEL;
    use peel_ui::{KeyCode, NamedKey};
    let mut h = Harness::new();
    h.studio.scripts = crate::scripts::Scripts::with_dir(temp_scripts_dir("scripts-open"));
    assert!(!h.studio.prefs.show_scripts);
    assert!(h.studio.prefs.show_inspector);
    h.rect(W::new("inspector-hide"));
    named_key(&mut h, NamedKey::F8, KeyCode::F8);
    h.frame();
    assert!(h.studio.prefs.show_scripts, "F8 shows Scripts");
    assert!(!h.studio.prefs.show_inspector, "in place of the Inspector");
    assert!(
        h.ui.widget_rect(W::new("inspector-hide")).is_none(),
        "the Inspector is not drawn under it"
    );
    assert!(
        !h.studio.scripts.factory.is_empty(),
        "factory scripts are listed"
    );
    let run = h.rect(W::new("scripts-run"));
    // Not modal: the editors beside it keep working.
    let snap = h.rect(W::new("pl-snap"));
    assert!(
        snap.right() <= run.x,
        "the column sits right of the playlist"
    );
    assert!(!h.ui.any_popup(), "no popup holds the input");
    h.click(W::new(("pl-tool", "Select")));
    assert_eq!(h.studio.ws.playlist.tool, crate::workspace::Tool::Select);
    named_key(&mut h, NamedKey::F8, KeyCode::F8);
    h.frame();
    assert!(!h.studio.prefs.show_scripts, "F8 hides it again");
    assert!(h.studio.prefs.show_inspector, "and the Inspector returns");
    h.click(W::new("scripts-open"));
    h.frame();
    assert!(h.studio.prefs.show_scripts, "the rail entry shows it");
    h.click(PANEL.with("close"));
    h.frame();
    assert!(!h.studio.prefs.show_scripts);
    assert!(h.studio.prefs.show_inspector);
    // Hidden Inspector stays hidden after Scripts closes.
    h.click(W::new("rail-inspector"));
    assert!(!h.studio.prefs.show_right());
    h.click(W::new("scripts-open"));
    h.frame();
    h.click(PANEL.with("close"));
    h.frame();
    assert!(!h.studio.prefs.show_right(), "the column stays hidden");
}

#[test]
fn the_scripts_column_fits_a_small_window() {
    let mut h = Harness::new();
    h.studio.scripts = crate::scripts::Scripts::with_dir(temp_scripts_dir("scripts-fit"));
    h.size = vec2(1024.0, 700.0);
    // A long notice must not push the column's controls around.
    h.studio.session.notify("x".repeat(400), true);
    h.frames(2);
    let button = h.rect(W::new("scripts-open"));
    let keys = h.rect(W::new("keys-help"));
    assert!(
        button.bottom() <= keys.y,
        "Scripts sits above the shortcuts entry"
    );
    assert!(button.x >= 0.0 && button.right() <= 1024.0 && keys.bottom() <= 700.0 - 24.0);
    h.click(W::new("scripts-open"));
    h.frame();
    assert!(h.studio.prefs.show_scripts);
    for id in ["scripts-run", "scripts-add", "scripts-refresh"] {
        let r = h.rect(W::new(id));
        assert!(
            r.x >= 0.0 && r.right() <= 1024.0 && r.y >= 0.0 && r.bottom() <= 700.0 - 24.0,
            "{id} is inside the window above the status bar: {r:?}"
        );
    }
}

#[test]
fn running_a_factory_script_shows_its_result_after_closing() {
    use crate::scripts::PANEL;
    let mut h = Harness::new();
    h.studio.scripts = crate::scripts::Scripts::with_dir(temp_scripts_dir("scripts-run"));
    // Select the kick's notes so the transpose action has input.
    let pid = h.session().selected_pattern();
    let kick = h.session().project().channels[0].id;
    let ids: Vec<_> = h
        .session()
        .project()
        .pattern(pid)
        .unwrap()
        .notes_for(kick)
        .map(|n| n.id)
        .collect();
    assert!(!ids.is_empty());
    h.studio.ws.selected_channel = Some(kick);
    h.studio.ws.roll.selection.extend(ids);
    h.click(W::new("scripts-open"));
    h.frame();
    use crate::scripts::Pick;
    assert!(h.studio.scripts.factory.len() > 1);
    h.click(W::new(("script-factory", 1usize)));
    assert_eq!(h.studio.scripts.selected, Some(Pick::Factory(1)));
    h.click(W::new(("script-factory", 0usize)));
    assert_eq!(h.studio.scripts.selected, Some(Pick::Factory(0)));
    let name = h.studio.scripts.factory[0].name.clone();
    assert!(!h.studio.scripts.is_running(), "nothing runs until Run");
    h.click(W::new("scripts-run"));
    assert!(h.studio.scripts.is_running());
    let again = h
        .studio
        .scripts
        .run_selected(&h.studio.session, &h.studio.ws, false);
    assert!(again.is_err(), "one script at a time");
    // Closing the column neither stops the job nor loses its result.
    h.click(PANEL.with("close"));
    assert!(!h.studio.prefs.show_scripts);
    wait_for_script(&mut h);
    let out = h.studio.scripts.last.clone().expect("an outcome");
    assert_eq!(
        out.result,
        Ok("Applied".to_string()),
        "{name}: {:?}",
        out.logs
    );
    assert_eq!(
        h.session().doc.undo_label(),
        Some(format!("Script: {name}").as_str())
    );
    h.click(W::new("scripts-open"));
    h.frame();
    assert!(h.studio.prefs.show_scripts);
    assert!(h.studio.scripts.last.is_some(), "the result is still shown");
}

#[test]
fn cancelling_a_script_applies_nothing() {
    let mut h = Harness::new();
    h.studio.scripts = crate::scripts::Scripts::with_dir(temp_scripts_dir("scripts-cancel"));
    h.click(W::new("scripts-open"));
    h.frame();
    let revision = h.session().doc.revision();
    h.click(W::new("scripts-run"));
    assert!(h.studio.scripts.is_running());
    // Cancel before the next poll so a fast script cannot finish first.
    h.studio.scripts.cancel();
    h.frame();
    if h.studio.scripts.is_running() {
        assert!(
            h.ui.widget_rect(W::new("scripts-cancel")).is_some(),
            "Cancel shows while a script runs"
        );
    }
    wait_for_script(&mut h);
    let out = h.studio.scripts.last.clone().expect("an outcome");
    assert!(out.result.is_err(), "a cancelled run reports it");
    assert_eq!(h.session().doc.revision(), revision);
}

#[test]
fn scripts_do_not_run_while_recording() {
    let mut h = Harness::new();
    h.studio.scripts = crate::scripts::Scripts::with_dir(temp_scripts_dir("scripts-rec"));
    h.click(W::new("scripts-open"));
    h.frame();
    h.studio.recorder.armed = true;
    h.studio.session.play();
    h.frame();
    h.click(W::new("scripts-run"));
    assert!(!h.studio.scripts.is_running());
    let refused = h
        .studio
        .scripts
        .run_selected(&h.studio.session, &h.studio.ws, true);
    assert!(refused.is_err());
    h.studio.session.stop();
}

#[test]
fn adding_script_files_never_overwrites() {
    let dir = temp_scripts_dir("scripts-add");
    let src_dir = temp_scripts_dir("scripts-src");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&src_dir).unwrap();
    let mut s = crate::scripts::Scripts::with_dir(dir.clone());
    let txt = src_dir.join("notes.txt");
    std::fs::write(&txt, "x").unwrap();
    assert!(s.add_file(&txt).is_err(), "only .js and .lua");
    std::fs::write(dir.join("taken.lua"), "-- installed").unwrap();
    let src = src_dir.join("taken.lua");
    std::fs::write(&src, "-- new").unwrap();
    let err = s.add_file(&src).unwrap_err();
    assert!(err.contains("already installed"), "{err}");
    assert_eq!(
        std::fs::read_to_string(dir.join("taken.lua")).unwrap(),
        "-- installed"
    );
    // Refresh lists folder files (loaded or not) and ignores other types.
    std::fs::write(dir.join("readme.md"), "x").unwrap();
    s.refresh();
    assert_eq!(s.local.len() + s.broken.len(), 1);
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&src_dir).ok();
}

#[test]
fn python_action_shows_interpreter_controls_and_installs_py_files() {
    use crate::scripts::Pick;
    let mut h = Harness::new();
    h.size = vec2(1024.0, 700.0);
    h.frames(2);
    let dir = temp_scripts_dir("python-ui");
    h.studio.scripts = crate::scripts::Scripts::with_dir(dir.clone());
    h.click(W::new("scripts-open"));
    h.frame();
    let index = h
        .studio
        .scripts
        .factory
        .iter()
        .position(|s| s.language == peel_extensions::Language::Python)
        .unwrap();
    h.click(W::new(("script-factory", index)));
    h.frame();
    assert_eq!(h.studio.scripts.selected, Some(Pick::Factory(index)));
    h.rect(W::new("scripts-run"));
    h.rect(W::new("scripts-python-warning"));
    // One interpreter control; its menu holds the choices.
    let menu = W::new("scripts-python-menu");
    h.click(W::new("scripts-python"));
    assert!(h.ui.is_popup_open(menu));
    h.rect(menu.with(("item", 1usize)));
    // Bundled is already in use, so choosing it does nothing.
    h.click(menu.with(("item", 0usize)));
    assert!(h.studio.scripts.python.is_none());
    if h.ui.is_popup_open(menu) {
        h.ui.close_popup();
    }
    // With another interpreter set, Bundled Python switches back.
    let custom = std::path::PathBuf::from("/opt/custom/python3");
    h.studio.scripts.python = Some(custom.clone());
    h.studio.prefs.python = Some(custom);
    h.frames(2);
    h.click(W::new("scripts-python"));
    h.click(menu.with(("item", 0usize)));
    assert!(
        h.studio.scripts.python.is_none(),
        "back to the bundled Python"
    );
    assert!(h.studio.prefs.python.is_none());
    h.frames(2);
    h.rect(W::new("scripts-python-warning"));
    let source_dir = temp_scripts_dir("python-source");
    std::fs::create_dir_all(&source_dir).unwrap();
    let source = source_dir.join("summary.py");
    std::fs::write(&source, "peel.log('installed')").unwrap();
    h.studio.scripts.add_file(&source).unwrap();
    assert_eq!(
        h.studio.scripts.selected_script().unwrap().language,
        peel_extensions::Language::Python
    );
    assert!(!h.studio.scripts.is_running());
    std::fs::remove_dir_all(dir).ok();
    std::fs::remove_dir_all(source_dir).ok();
}

#[test]
fn scripts_control_the_live_session_and_workspace_on_the_ui_thread() {
    let mut h = Harness::new();
    h.studio.scripts.ensure_scanned();
    let patterns = h.studio.session.project().patterns.len();
    let index = h.studio.scripts.factory.len();
    h.studio.scripts.factory.push(peel_extensions::Script {
        name: "Live session".into(), language: peel_extensions::Language::JavaScript,
        source: "const state = peel.call('status', {}); if (!state) throw Error('no status'); peel.call('transport', {command:'play'}); peel.call('ui.set', {dock:'mixer',panels:{browser:false,help:true}}); peel.call('add_pattern', {name:'Script Pattern',length:'4'}); peel.log('done');".into(),
    });
    h.studio.scripts.selected = Some(crate::scripts::Pick::Factory(index));
    h.studio
        .scripts
        .run_selected(&h.studio.session, &h.studio.ws, false)
        .unwrap();
    wait_for_script(&mut h);
    assert!(h.studio.scripts.last.as_ref().unwrap().result.is_ok());
    assert!(h.studio.session.is_playing());
    assert_eq!(h.studio.ws.dock, DockTab::Mixer);
    assert!(!h.studio.prefs.show_browser);
    assert!(h.studio.prefs.show_help);
    assert_eq!(h.studio.session.project().patterns.len(), patterns + 1);
    h.studio.session.doc.undo();
    assert_eq!(h.studio.session.project().patterns.len(), patterns);
    h.studio.session.stop();
}

/// Presses Cmd/Ctrl + Option/Alt + a letter key (matched by physical key).
fn layout_key(h: &mut Harness, code: peel_ui::KeyCode, ch: &str) {
    let mods = peel_ui::Modifiers {
        alt: true,
        logo: cfg!(target_os = "macos"),
        ctrl: !cfg!(target_os = "macos"),
        shift: false,
    };
    h.ui.input.keys.push(peel_ui::input::KeyPress {
        // Option changes the character on macOS; only the code is reliable.
        key: peel_ui::Key::Character(ch.into()),
        code: Some(code),
        repeat: false,
        modifiers: mods,
        consumed: false,
    });
    h.frame();
    h.frame();
}

#[test]
fn panes_hide_from_their_headers_and_return_from_rails_and_shortcuts() {
    use peel_ui::KeyCode;
    let mut h = Harness::new();
    let lanes = h.rect(W::new("pl-snap"));
    let wide_before = h.rect(W::new("dock-toggle")).right() - lanes.x;
    // Browser: hide from its header, back from the rail.
    h.click(W::new("browser-hide"));
    assert!(!h.studio.prefs.show_browser);
    h.frames(2);
    assert!(h.ui.widget_rect(W::new("browser-search")).is_none());
    let lanes_after = h.rect(W::new("pl-snap"));
    assert!(lanes_after.x < lanes.x, "the playlist takes the room");
    h.click(W::new(("browser-tab", "Samples")));
    assert!(h.studio.prefs.show_browser);
    assert_eq!(
        h.studio.ws.browser_tab,
        crate::workspace::BrowserTab::Samples
    );
    // Clicking the showing tab hides it again.
    h.click(W::new(("browser-tab", "Samples")));
    assert!(!h.studio.prefs.show_browser);
    layout_key(&mut h, KeyCode::KeyB, "∫");
    assert!(h.studio.prefs.show_browser, "Cmd Opt B shows it");
    // Inspector: header, then shortcut.
    h.click(W::new("inspector-hide"));
    assert!(!h.studio.prefs.show_right());
    h.frames(2);
    let wide_after = h.rect(W::new("dock-toggle")).right() - h.rect(W::new("pl-snap")).x;
    assert!(wide_after > wide_before);
    layout_key(&mut h, KeyCode::KeyI, "ˆ");
    assert!(h.studio.prefs.show_inspector);
    // Editor: the dock collapses to its header, tabs and F-keys reveal it.
    let session_before = h.session().doc.revision();
    layout_key(&mut h, KeyCode::KeyE, "´");
    assert!(!h.studio.prefs.show_editor, "Cmd Opt E hides the editor");
    h.frame();
    assert_eq!(h.session().doc.revision(), session_before, "not an export");
    assert!(!h.studio.ws.export_panel, "the export panel did not open");
    h.frame();
    assert!(h.ui.widget_rect(W::new("rack-len-plus")).is_none());
    h.rect(W::new(("dock-tab", "Mixer")));
    named_key(&mut h, peel_ui::NamedKey::F7, KeyCode::F7);
    assert!(h.studio.prefs.show_editor, "F7 reveals the editor");
    assert_eq!(h.studio.ws.dock, DockTab::PianoRoll);
    h.frames(2);
    h.click(W::new("dock-toggle"));
    assert!(!h.studio.prefs.show_editor);
    h.frames(2);
    h.click(W::new(("dock-tab", "Channels")));
    assert!(h.studio.prefs.show_editor, "a tab reveals it");
    assert_eq!(h.studio.ws.dock, DockTab::Rack);
}

#[test]
fn the_view_menu_lists_and_toggles_every_choice() {
    use crate::layout::VIEW_MENU;
    let mut h = Harness::new();
    let item = |i: usize| VIEW_MENU.with(("item", i));
    h.click(W::new("view"));
    assert!(h.ui.is_popup_open(VIEW_MENU));
    h.click(item(3));
    assert!(!h.studio.prefs.show_editor, "Editor");
    h.click(W::new("view"));
    h.click(item(2));
    assert!(h.studio.prefs.show_scripts, "Scripts");
    assert!(!h.studio.prefs.show_inspector, "replaces the Inspector");
    h.click(W::new("view"));
    h.click(item(1));
    assert!(h.studio.prefs.show_inspector && !h.studio.prefs.show_scripts);
    h.click(W::new("view"));
    h.click(item(0));
    assert!(!h.studio.prefs.show_browser, "Browser");
    h.click(W::new("view"));
    h.click(item(6));
    assert!(!h.studio.prefs.show_meter, "Master meter");
    h.frames(2);
    assert!(h.ui.widget_rect(W::new("load")).is_none());
    h.click(W::new("view"));
    h.click(item(8));
    assert!(h.studio.prefs.show_help, "Usage hints");
    h.click(W::new("view"));
    let tempo = h.studio.ws.playlist.show_tempo;
    h.click(item(5));
    assert_ne!(h.studio.ws.playlist.show_tempo, tempo, "Tempo lane");
    // Reset puts everything back.
    h.studio.ws.browser_w = 400.0;
    h.click(W::new("view"));
    h.click(item(10));
    let d = crate::prefs::Prefs::default();
    let p = &h.studio.prefs;
    assert_eq!(
        (
            p.show_browser,
            p.show_inspector,
            p.show_scripts,
            p.show_editor,
            p.show_help,
            p.show_meter
        ),
        (
            d.show_browser,
            d.show_inspector,
            d.show_scripts,
            d.show_editor,
            d.show_help,
            d.show_meter
        )
    );
    assert_eq!(h.studio.ws.browser_w, crate::workspace::BROWSER_W);
}

#[test]
fn hints_are_optional_but_warnings_and_names_stay() {
    let mut h = Harness::new();
    assert!(!h.studio.prefs.show_help, "quiet by default");
    h.studio.ws.focus = None;
    h.frames(2);
    // With hints off the usage text is a mark that still carries it.
    h.rect(W::new("inspector-empty-hint"));
    h.click(W::new("rail-help"));
    assert!(h.studio.prefs.show_help);
    h.frames(2);
    assert!(h.ui.widget_rect(W::new("inspector-empty-hint")).is_none());
    // The Python file-access warning is not a hint.
    h.click(W::new("rail-help"));
    assert!(!h.studio.prefs.show_help);
    h.studio.scripts = crate::scripts::Scripts::with_dir(temp_scripts_dir("hints-python"));
    h.click(W::new("scripts-open"));
    let index = h
        .studio
        .scripts
        .factory
        .iter()
        .position(|s| s.language == peel_extensions::Language::Python)
        .unwrap();
    h.click(W::new(("script-factory", index)));
    h.frame();
    h.rect(W::new("scripts-python"));
    assert!(h.studio.prefs.show_scripts && !h.studio.prefs.show_help);
}

#[test]
fn layout_preferences_round_trip_and_survive_new_projects() {
    use crate::prefs::Prefs;
    use crate::workspace::BrowserTab;
    // Older preference files without layout fields still load.
    let old: Prefs = serde_json::from_str(r#"{"recent":[],"show_welcome":false}"#).unwrap();
    assert!(old.show_browser && old.show_inspector && old.show_editor && !old.show_help);
    assert!(old.show_meter && old.show_status_details && old.browser_w.is_none());

    let mut h = Harness::new();
    h.studio.ws.browser_w = 320.0;
    h.studio.ws.inspector_w = 360.0;
    h.studio.ws.dock_h = 300.0;
    h.frames(2);
    h.click(W::new(("dock-tab", "Mixer")));
    h.click(W::new(("browser-tab", "Effects")));
    h.studio.prefs.show_meter = false;
    h.frame();
    assert_eq!(h.studio.prefs.browser_w, Some(320.0));
    assert_eq!(h.studio.prefs.inspector_w, Some(360.0));
    assert_eq!(h.studio.prefs.dock_h, Some(300.0));
    assert_eq!(h.studio.prefs.dock_tab, Some(DockTab::Mixer));
    assert_eq!(h.studio.prefs.browser_tab, Some(BrowserTab::Effects));

    // Saved and loaded again, the same layout comes back.
    let json = serde_json::to_string(&h.studio.prefs).unwrap();
    let back: Prefs = serde_json::from_str(&json).unwrap();
    let mut ws = crate::workspace::Workspace::default();
    back.apply_layout(&mut ws);
    assert_eq!(
        (ws.browser_w, ws.inspector_w, ws.dock_h),
        (320.0, 360.0, 300.0)
    );
    assert_eq!(ws.dock, DockTab::Mixer);
    assert_eq!(ws.browser_tab, BrowserTab::Effects);
    assert!(!back.show_meter);

    // A new project keeps the user's layout.
    let mods = peel_ui::Modifiers {
        logo: cfg!(target_os = "macos"),
        ctrl: !cfg!(target_os = "macos"),
        ..Default::default()
    };
    h.ui.input.keys.push(peel_ui::input::KeyPress {
        key: peel_ui::Key::Character("n".into()),
        code: Some(peel_ui::KeyCode::KeyN),
        repeat: false,
        modifiers: mods,
        consumed: false,
    });
    h.frames(2);
    assert_eq!(h.studio.ws.browser_w, 320.0);
    assert_eq!(h.studio.ws.dock, DockTab::Mixer);
    assert_eq!(h.studio.ws.browser_tab, BrowserTab::Effects);
}

#[test]
fn small_windows_keep_the_top_bar_and_panes_inside() {
    let mut h = Harness::new();
    h.size = vec2(1024.0, 700.0);
    h.frames(2);
    for id in [
        "view", "undo", "redo", "play", "stop", "rec", "bpm", "export", "save", "open",
    ] {
        let r =
            h.ui.widget_rect(W::new(id))
                .unwrap_or_else(|| panic!("{id} is on screen"));
        assert!(
            r.x >= 0.0 && r.right() <= 1024.0 && r.bottom() <= 44.0,
            "{id}: {r:?}"
        );
    }
    // Controls in the top bar never overlap.
    let order = [
        "view",
        "redo",
        "to-start",
        "loop",
        "metronome",
        "open",
        "save",
        "export",
    ];
    for w in order.windows(2) {
        let (a, b) = (h.rect(W::new(w[0])), h.rect(W::new(w[1])));
        assert!(a.right() <= b.x + 0.5, "{} before {}", w[0], w[1]);
    }
    let lanes = h.rect(W::new("pl-snap"));
    assert!(lanes.x > 0.0 && lanes.right() < 1024.0);
}

#[test]
fn open_requests_and_script_panel_changes_apply_on_the_next_frame() {
    let mut h = Harness::new();
    h.studio.scripts = crate::scripts::Scripts::with_dir(temp_scripts_dir("scripts-request"));
    // `PEEL_SCRIPTS` sets this flag; it must still show the column.
    h.studio.scripts.open_requested = true;
    h.frames(2);
    assert!(h.studio.prefs.show_scripts && !h.studio.prefs.show_inspector);
    h.rect(W::new("scripts-run"));
    // A script hiding panes through `ui.set` changes the very next frame.
    let st = &mut h.studio;
    crate::script_host::execute(
        &mut st.session,
        &mut st.ws,
        &mut st.prefs,
        &mut peel_mcp::Control::default(),
        "ui.set",
        serde_json::json!({
            "panels": {"browser": false, "scripts": false, "inspector": false, "editor": false}
        }),
    )
    .unwrap();
    h.frames(2);
    assert!(h.ui.widget_rect(W::new("browser-search")).is_none());
    assert!(h.ui.widget_rect(W::new("scripts-run")).is_none());
    assert!(h.ui.widget_rect(W::new("inspector-hide")).is_none());
    assert!(h.ui.widget_rect(W::new("rack-len-plus")).is_none());
    h.rect(W::new(("dock-tab", "Channels")));
}

#[test]
fn the_channels_toolbar_never_overlaps_at_small_sizes() {
    // 1200 x 720 is the window's minimum; 1024 x 700 is the harness floor.
    for (w, h_px, label_expected) in [(1200.0, 720.0, true), (1024.0, 700.0, false)] {
        let mut h = Harness::new();
        h.size = vec2(w, h_px);
        h.frames(3);
        assert_eq!(h.studio.ws.dock, DockTab::Rack);
        let label = h.ui.widget_rect(W::new("rack-swing-label"));
        if label_expected {
            assert!(
                label.is_some(),
                "{w}: the Swing label shows at the minimum window"
            );
        }
        let mut ids = vec!["pattern-picker", "pattern-add", "rack-graph"];
        if label.is_some() {
            ids.push("rack-swing-label");
        }
        ids.extend([
            "rack-swing",
            "rack-len-minus",
            "rack-len-plus",
            "dock-toggle",
        ]);
        let rects: Vec<(&str, Rect)> = ids
            .iter()
            .map(|id| {
                let r = h.ui.widget_rect(W::new(*id));
                (
                    *id,
                    r.unwrap_or_else(|| panic!("{w}x{h_px}: {id} is on screen")),
                )
            })
            .collect();
        for pair in rects.windows(2) {
            let ((a, ra), (b, rb)) = (pair[0], pair[1]);
            assert!(
                ra.right() <= rb.x + 0.01,
                "{w}x{h_px}: {a} {ra:?} overlaps {b} {rb:?}"
            );
        }
        let dock_right = h.rect(W::new("dock-toggle")).right();
        let right_col = h.rect(W::new("inspector-hide")).x;
        assert!(
            dock_right < right_col,
            "{w}: the dock header stays inside the dock"
        );
    }
}

#[test]
fn the_piano_roll_toolbar_never_overlaps_down_to_the_minimum_window() {
    // 1200 x 720 is the smallest window the app allows.
    for (w, h_px) in [(1440.0, 900.0), (1200.0, 720.0)] {
        let mut h = Harness::new();
        h.size = vec2(w, h_px);
        h.frames(2);
        h.click(W::new(("dock-tab", "Piano roll")));
        h.frames(2);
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
            W::new("roll-ghost"),
            W::new("dock-toggle"),
        ];
        let rects: Vec<Rect> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| {
                h.ui.widget_rect(*id)
                    .unwrap_or_else(|| panic!("{w}x{h_px}: control {i} is on screen"))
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
    }
}

#[test]
fn inspector_knob_labels_fit_at_the_default_width() {
    let mut h = Harness::new();
    h.frames(2);
    let crate::workspace::Focus::Channel(id) = h.studio.ws.focus.unwrap() else {
        panic!("a channel is focused");
    };
    let dev = h.session().project().channel(id).unwrap().device.clone();
    let desc = peel_devices::descriptor(&dev.type_id).unwrap();
    // Knob centers in the first row give the cell width.
    let knobs: Vec<Rect> = desc
        .params
        .iter()
        .filter(|p| !p.is_choice())
        .filter_map(|p| h.ui.widget_rect(W::new(("param", dev.id, p.id))))
        .collect();
    assert!(knobs.len() >= 2);
    let cell = knobs[1].center().x - knobs[0].center().x;
    assert!(cell >= 76.0, "cells are at least the minimum: {cell}");
    let caption = h.ui.theme.caption;
    for p in desc.params.iter().filter(|p| !p.is_choice()) {
        let w = h.ui.measure(p.name, caption).x;
        assert!(
            w <= cell - 2.0,
            "{} ({w:.0} px) fits a {cell:.0} px cell",
            p.name
        );
    }
}

// ---- mixer, effect editor, EQ and Mastering ----

use crate::workspace::{Focus, MixerSize};

impl Harness {
    fn open_mixer(&mut self) {
        self.studio.ws.dock = DockTab::Mixer;
        self.frames(4);
    }

    fn master(&self) -> peel_document::Id {
        self.session().project().mixer.tracks[0].id
    }

    fn add_device(&mut self, track: peel_document::Id, type_id: &str) -> peel_document::Id {
        let dev = template::device(type_id, None);
        let id = dev.id;
        self.studio.session.doc.edit("Add device", |p| {
            p.mixer.track_mut(track).unwrap().inserts.push(dev)
        });
        self.frames(2);
        id
    }

    fn param(&self, device: peel_document::Id, key: &str) -> f32 {
        let d = peel_session::find_device(self.session().project(), device).unwrap();
        d.params.get(key).copied().unwrap_or_else(|| {
            peel_devices::descriptor(&d.type_id)
                .and_then(|x| x.param_by_key(key))
                .map_or(0.0, |p| p.default)
        })
    }
}

/// Every strip control sits inside the dock at both window sizes and every
/// strip size, and the fader keeps a usable length.
#[test]
fn mixer_strips_fit_the_dock_at_both_window_sizes() {
    for size in [vec2(1200.0, 720.0), vec2(1440.0, 900.0)] {
        for mixer_size in MixerSize::ALL {
            let mut h = Harness::new();
            h.size = size;
            h.studio.ws.mixer_size = mixer_size;
            h.open_mixer();
            h.frames(3);
            let tracks = h.session().project().mixer.tracks.clone();
            let master = tracks[0].id;
            let screen = Rect {
                x: 0.0,
                y: 0.0,
                w: size.x,
                h: size.y,
            };
            for tr in [&tracks[1], &tracks[0]] {
                let fader = h.rect(W::new(("fader", tr.id)));
                assert!(
                    fader.h >= 80.0,
                    "{size:?} {mixer_size:?}: fader {}",
                    fader.h
                );
                for id in [
                    W::new(("mute", tr.id)),
                    W::new(("strip-pan", tr.id)),
                    W::new(("peak-reset", tr.id)),
                ] {
                    let r = h.rect(id);
                    assert!(
                        screen.contains(r.min()) && screen.contains(vec2(r.right(), r.bottom())),
                        "{size:?} {mixer_size:?}: {id:?} {r:?}"
                    );
                    assert!(r.bottom() <= fader.bottom() + 120.0);
                }
                // Mute sits below the fader, not over it.
                assert!(h.rect(W::new(("mute", tr.id))).y >= fader.bottom() - 1.0);
            }
            // Master is pinned to the right of every other strip.
            let m = h.rect(W::new(("fader", master)));
            let first = h.rect(W::new(("fader", tracks[1].id)));
            assert!(m.x > first.x);
            assert!(m.right() <= size.x);
        }
    }
}

#[test]
fn strip_size_changes_width() {
    let mut h = Harness::new();
    h.open_mixer();
    let id = h.session().project().mixer.tracks[1].id;
    let mut widths = Vec::new();
    for size in MixerSize::ALL {
        h.studio.ws.mixer_size = size;
        h.frames(2);
        widths.push(h.rect(W::new(("strip-bg", id))).w);
    }
    assert!(widths[0] < widths[1] && widths[1] < widths[2], "{widths:?}");
}

#[test]
fn mute_and_solo_toggle_and_undo() {
    let mut h = Harness::new();
    h.open_mixer();
    let id = h.session().project().mixer.tracks[1].id;
    h.click(W::new(("mute", id)));
    assert!(h.session().project().mixer.track(id).unwrap().muted);
    h.click(W::new(("solo", id)));
    assert!(h.session().project().mixer.track(id).unwrap().solo);
    h.studio.session.doc.undo();
    assert!(!h.session().project().mixer.track(id).unwrap().solo);
    h.studio.session.doc.undo();
    assert!(!h.session().project().mixer.track(id).unwrap().muted);
}

#[test]
fn a_fader_drag_is_one_undo_step() {
    let mut h = Harness::new();
    h.open_mixer();
    let id = h.session().project().mixer.tracks[1].id;
    let before = h.session().project().mixer.track(id).unwrap().gain_db;
    let c = h.rect(W::new(("fader", id))).center();
    h.drag(c, c + vec2(0.0, 40.0), 12);
    assert!(h.session().project().mixer.track(id).unwrap().gain_db < before - 2.0);
    h.studio.session.doc.undo();
    assert_eq!(
        h.session().project().mixer.track(id).unwrap().gain_db,
        before
    );
}

#[test]
fn clicking_a_peak_readout_clears_its_clip_lamp() {
    let mut h = Harness::new();
    h.open_mixer();
    let id = h.session().project().mixer.tracks[1].id;
    let key = W::new(("peak-hold", id));
    {
        let hold = h.ui.state::<crate::mixer::PeakHold>(key);
        hold.clipped = true;
        hold.max = 1.3;
    }
    h.frame();
    h.click(W::new(("peak-reset", id)));
    let hold = h.ui.state::<crate::mixer::PeakHold>(key);
    assert!(!hold.clipped && hold.max == 0.0);
}

#[test]
fn every_insert_is_reachable_by_scrolling_the_chain() {
    let mut h = Harness::new();
    h.studio.ws.mixer_size = MixerSize::Expanded;
    h.open_mixer();
    let id = h.session().project().mixer.tracks[1].id;
    for _ in 0..8 {
        h.add_device(id, "peel.fx.limiter");
    }
    let n = h.session().project().mixer.track(id).unwrap().inserts.len();
    assert!(n >= 8);
    let last = W::new(("insert", id, n - 1));
    let visible = |h: &Harness| {
        let strip = h.rect(W::new(("strip-bg", id)));
        h.ui.widget_rect(last)
            .is_some_and(|r| r.y >= strip.y && r.bottom() <= strip.bottom())
    };
    assert!(
        !visible(&h),
        "the last insert starts below the visible rows"
    );
    let at = h.rect(W::new(("insert", id, 0usize))).center();
    h.move_to(at);
    for _ in 0..12 {
        h.ui.input.scroll = vec2(0.0, -60.0);
        h.ui.input.had_event = true;
        h.frame();
    }
    assert!(visible(&h), "scrolling reaches the last insert");
}

#[test]
fn clicking_an_insert_opens_its_editor_and_escape_closes_it() {
    let mut h = Harness::new();
    h.open_mixer();
    let id = h.session().project().mixer.tracks[1].id;
    let eq = h.add_device(id, "peel.fx.eq");
    let comp = h.add_device(id, "peel.fx.compressor");
    let eq_slot = h
        .session()
        .project()
        .mixer
        .track(id)
        .unwrap()
        .inserts
        .iter()
        .position(|d| d.id == eq)
        .unwrap();
    let comp_slot = h
        .session()
        .project()
        .mixer
        .track(id)
        .unwrap()
        .inserts
        .iter()
        .position(|d| d.id == comp)
        .unwrap();
    h.click(W::new(("insert", id, eq_slot)));
    let t = h.studio.ws.fx.target.expect("editor open");
    assert_eq!((t.track, t.device), (id, eq));
    assert_eq!(h.studio.ws.focus, Some(Focus::Track(id)));
    // Chain chips switch the open effect.
    h.click(W::new(("fx-chip", comp)));
    assert_eq!(h.studio.ws.fx.target.unwrap().device, comp);
    let _ = comp_slot;
    h.ui.input.keys.push(escape());
    h.ui.input.had_event = true;
    h.frames(2);
    assert!(h.studio.ws.fx.target.is_none());
}

fn escape() -> peel_ui::input::KeyPress {
    peel_ui::input::KeyPress {
        key: peel_ui::Key::Named(peel_ui::NamedKey::Escape),
        code: None,
        repeat: false,
        modifiers: Default::default(),
        consumed: false,
    }
}

#[test]
fn the_effect_editor_fits_inside_both_window_sizes() {
    for size in [vec2(1200.0, 720.0), vec2(1440.0, 900.0)] {
        let area = Rect {
            x: 0.0,
            y: 44.0,
            w: size.x,
            h: size.y - 44.0 - 24.0,
        };
        let sheet = crate::fx_editor::sheet_rect(area);
        assert!(
            sheet.x >= area.x && sheet.right() <= area.right(),
            "{size:?} {sheet:?}"
        );
        assert!(
            sheet.y >= area.y && sheet.bottom() <= area.bottom(),
            "{size:?} {sheet:?}"
        );
        assert!(sheet.w >= 900.0 && sheet.h >= 560.0);
    }
}

#[test]
fn the_editor_follows_a_moved_device_and_closes_when_it_is_removed() {
    let mut h = Harness::new();
    h.open_mixer();
    let a = h.session().project().mixer.tracks[1].id;
    let b = h.session().project().mixer.tracks[2].id;
    let eq = h.add_device(a, "peel.fx.eq");
    h.studio.ws.fx.open(a, eq);
    h.frames(2);
    h.studio.session.doc.edit("Move", |p| {
        let d = p.mixer.track_mut(a).unwrap().inserts.pop().unwrap();
        p.mixer.track_mut(b).unwrap().inserts.push(d);
    });
    h.frames(3);
    assert_eq!(h.studio.ws.fx.target.map(|t| t.track), Some(b));
    h.studio
        .session
        .doc
        .edit("Remove", |p| p.mixer.track_mut(b).unwrap().inserts.clear());
    h.frames(3);
    assert!(h.studio.ws.fx.target.is_none());
}

#[test]
fn the_mastering_button_adds_the_effect_once_and_opens_it() {
    let mut h = Harness::new();
    h.open_mixer();
    let master = h.master();
    let count = |h: &Harness| {
        h.session().project().mixer.tracks[0]
            .inserts
            .iter()
            .filter(|d| d.type_id == "peel.fx.mastering")
            .count()
    };
    assert_eq!(count(&h), 0);
    h.click(W::new("master-mastering"));
    assert_eq!(count(&h), 1);
    let dev = h.studio.ws.fx.target.expect("opened").device;
    h.studio.ws.fx.close();
    h.frames(2);
    h.click(W::new("master-mastering"));
    assert_eq!(count(&h), 1, "second click opens rather than adds");
    assert_eq!(h.studio.ws.fx.target.unwrap().device, dev);
    assert_eq!(h.studio.ws.focus, Some(Focus::Track(master)));
}

#[test]
fn mastering_modes_show_the_same_values() {
    let mut h = Harness::new();
    h.open_mixer();
    crate::mixer::open_mastering(&mut h.studio.session, &mut h.studio.ws);
    h.frames(3);
    let dev = h.studio.ws.fx.target.unwrap().device;
    h.click(W::new(("master-preset", dev, 4usize)));
    let before = peel_session::find_device(h.session().project(), dev)
        .unwrap()
        .params
        .clone();
    assert!(
        before.get("input").copied().unwrap_or(0.0) > 1.0,
        "Loud preset applied"
    );
    let revision = h.session().doc.revision();
    h.click(W::new("master-mode").with(1usize));
    assert!(h.studio.ws.fx.mastering.advanced);
    h.click(W::new("master-mode").with(0usize));
    assert!(!h.studio.ws.fx.mastering.advanced);
    let after = peel_session::find_device(h.session().project(), dev)
        .unwrap()
        .params
        .clone();
    assert_eq!(before, after, "switching views never edits the sound");
    assert_eq!(revision, h.session().doc.revision());
}

#[test]
fn a_mastering_knob_drag_is_one_undo_step() {
    let mut h = Harness::new();
    h.open_mixer();
    crate::mixer::open_mastering(&mut h.studio.session, &mut h.studio.ws);
    h.frames(3);
    let dev = h.studio.ws.fx.target.unwrap().device;
    let desc = peel_devices::descriptor("peel.fx.mastering").unwrap();
    let id = desc.param_by_key("input").unwrap().id;
    let c = h.rect(W::new(("mknob", dev, id))).center();
    h.drag(c, c + vec2(0.0, -40.0), 10);
    assert!(h.param(dev, "input") > 2.0);
    h.studio.session.doc.undo();
    assert_eq!(h.param(dev, "input"), 0.0);
}

fn open_eq(h: &mut Harness) -> peel_document::Id {
    h.open_mixer();
    let master = h.master();
    let eq = h.add_device(master, "peel.fx.eq");
    h.studio.ws.fx.open(master, eq);
    h.frames(4);
    eq
}

#[test]
fn dragging_an_eq_node_edits_frequency_and_gain_in_one_undo_step() {
    let mut h = Harness::new();
    let eq = open_eq(&mut h);
    let (f0, g0) = (h.param(eq, "band3.freq"), h.param(eq, "band3.gain"));
    let c = h.rect(W::new(("eq-node", eq, 3usize))).center();
    h.drag(c, c + vec2(-60.0, -40.0), 12);
    let (f1, g1) = (h.param(eq, "band3.freq"), h.param(eq, "band3.gain"));
    assert!(f1 < f0 * 0.8, "{f0} -> {f1}");
    assert!(g1 > g0 + 2.0, "{g0} -> {g1}");
    assert_eq!(h.studio.ws.fx.eq.band, 3, "dragging selects the band");
    h.studio.session.doc.undo();
    assert_eq!(h.param(eq, "band3.freq"), f0);
    assert_eq!(h.param(eq, "band3.gain"), g0);
}

#[test]
fn scrolling_over_a_node_changes_q_and_double_click_toggles_it() {
    let mut h = Harness::new();
    let eq = open_eq(&mut h);
    let c = h.rect(W::new(("eq-node", eq, 2usize))).center();
    let q0 = h.param(eq, "band2.q");
    h.move_to(c);
    h.ui.input.scroll = vec2(0.0, 80.0);
    h.ui.input.had_event = true;
    h.frame();
    assert!(h.param(eq, "band2.q") > q0);
    let on = h.param(eq, "band2.enable");
    h.move_to(c);
    h.move_to(c);
    h.ui.input.double_clicked = true;
    h.press(0);
    h.release(0);
    assert_ne!(h.param(eq, "band2.enable"), on);
}

#[test]
fn eq_presets_reset_and_compare_use_real_parameters() {
    let mut h = Harness::new();
    let eq = open_eq(&mut h);
    let presets = peel_devices::presets("peel.fx.eq");
    let air = presets.iter().position(|p| p.name == "Air").unwrap();
    h.click(W::new(("eq-preset", eq)));
    h.frames(2);
    h.click(W::new(("eq-preset", eq)).with("menu").with(("item", air)));
    assert_eq!(h.param(eq, "band4.gain"), 4.0);
    // B starts as a copy; change it, flip back to A and the preset returns.
    h.click(W::new(("eq-ab", eq)).with(1usize));
    assert_eq!(h.param(eq, "band4.gain"), 4.0);
    h.studio.session.doc.edit("tweak", |p| {
        peel_session::find_device_mut(p, eq)
            .unwrap()
            .params
            .insert("band4.gain".into(), -3.0);
    });
    h.frames(2);
    h.click(W::new(("eq-ab", eq)).with(0usize));
    assert_eq!(h.param(eq, "band4.gain"), 4.0, "A kept the preset");
    h.click(W::new(("eq-reset", eq)));
    assert_eq!(h.param(eq, "band4.gain"), 0.0);
}

fn candidate(freq: f32) -> peel_engine::analysis::Resonance {
    peel_engine::analysis::Resonance {
        frequency_hz: freq,
        q: 6.0,
        cut_db: -3.0,
        prominence_db: 8.0,
    }
}

#[test]
fn resonance_cuts_use_a_free_bell_and_replacing_needs_a_second_click() {
    let mut h = Harness::new();
    let eq = open_eq(&mut h);
    h.studio.ws.fx.eq.tab = crate::eq_editor::Tab::Resonance;
    h.studio.ws.fx.eq.band = 1;
    h.studio
        .ws
        .fx
        .held
        .insert(eq, vec![candidate(1800.0), candidate(5200.0)]);
    h.frames(3);
    // Band 3 is free (flat) after Band 2 is given a cut: use Band 2 first.
    h.studio.session.doc.edit("busy", |p| {
        let d = peel_session::find_device_mut(p, eq).unwrap();
        d.params.insert("band2.enable".into(), 1.0);
        d.params.insert("band2.gain".into(), -4.0);
        d.params.insert("band3.enable".into(), 0.0);
    });
    h.frames(3);
    h.click(W::new(("eq-apply", 0usize)));
    assert_eq!(h.param(eq, "band3.freq"), 1800.0);
    assert_eq!(h.param(eq, "band3.gain"), -3.0);
    assert_eq!(h.param(eq, "band3.enable"), 1.0);
    assert_eq!(
        h.param(eq, "band2.gain"),
        -4.0,
        "the user's band is untouched"
    );
    // Both bells are now in use: the next cut must be confirmed.
    h.frames(2);
    h.click(W::new(("eq-apply", 1usize)));
    assert_eq!(
        h.param(eq, "band2.freq"),
        400.0,
        "first click only arms the replacement"
    );
    assert!(h.studio.ws.fx.eq.confirm.is_some());
    h.frames(2);
    h.click(W::new(("eq-apply", 1usize)));
    assert_eq!(h.param(eq, "band2.freq"), 5200.0);
    assert!(h.studio.ws.fx.eq.confirm.is_none());
}

#[test]
fn silence_gives_no_suggestions() {
    let mut h = Harness::new();
    let eq = open_eq(&mut h);
    h.studio.ws.fx.eq.tab = crate::eq_editor::Tab::Resonance;
    h.frames(2);
    h.click(W::new("eq-listen"));
    h.frames(30);
    assert_eq!(h.studio.ws.fx.eq.learn, crate::eq_editor::Learn::Listening);
    assert!(crate::eq_resonance::candidates(&h.studio.ws, eq).is_empty());
    assert!(h.ui.widget_rect(W::new(("eq-apply", 0usize))).is_none());
}

#[test]
fn editors_fit_with_every_pane_hidden() {
    let mut h = Harness::new();
    h.size = vec2(1200.0, 720.0);
    h.studio.prefs.show_browser = false;
    h.studio.prefs.set_inspector(false);
    h.studio.prefs.show_editor = false;
    let eq = open_eq(&mut h);
    let r = h.rect(W::new(("eq-node", eq, 2usize)));
    assert!(r.x > 0.0 && r.right() < 1200.0 && r.bottom() < 720.0);
}

// ---- instrument editor ----

fn open_instrument(h: &mut Harness) -> peel_document::Id {
    let ch = h
        .session()
        .project()
        .channels
        .iter()
        .find(|c| c.name == "Piano")
        .unwrap()
        .id;
    crate::instrument_editor::open(&mut h.studio.session, &mut h.studio.ws, ch);
    h.frames(3);
    ch
}

fn piano_keys(h: &Harness) -> Vec<crate::instrument_editor::PianoKey> {
    let r = h.rect(W::new("inst-piano"));
    let base = ((h.studio.ws.octave + 1) * 12) as u8;
    crate::instrument_editor::piano_layout(r, base, if r.w >= 900.0 { 4 } else { 3 })
}

#[test]
fn the_inspector_opens_the_instrument_without_changing_the_project() {
    let mut h = Harness::new();
    let ch = h
        .session()
        .project()
        .channels
        .iter()
        .find(|c| c.name == "Piano")
        .unwrap()
        .id;
    let revision = h.session().doc.revision();
    h.click(W::new(("insp-open-instrument", ch)));
    assert_eq!(h.studio.ws.inst.target, Some(ch));
    assert_eq!(h.studio.ws.selected_channel, Some(ch));
    assert_eq!(
        h.session().doc.revision(),
        revision,
        "opening is not an edit"
    );
    h.ui.input.keys.push(escape());
    h.ui.input.had_event = true;
    h.frames(2);
    assert!(h.studio.ws.inst.target.is_none());
}

#[test]
fn mouse_notes_glide_across_keys_and_always_release() {
    let mut h = Harness::new();
    open_instrument(&mut h);
    let keys = piano_keys(&h);
    let white: Vec<_> = keys.iter().filter(|k| !k.black).collect();
    let low = vec2(white[0].rect.center().x, white[0].rect.bottom() - 10.0);
    let high = vec2(white[3].rect.center().x, white[3].rect.bottom() - 10.0);
    h.move_to(low);
    h.move_to(low);
    h.press(0);
    assert_eq!(h.studio.ws.inst.mouse_key, Some(white[0].key));
    h.move_to(high);
    assert_eq!(
        h.studio.ws.inst.mouse_key,
        Some(white[3].key),
        "glissando follows the pointer"
    );
    h.release(0);
    h.frame();
    assert_eq!(h.studio.ws.inst.mouse_key, None);
}

#[test]
fn losing_focus_or_closing_releases_mouse_notes_and_sustain() {
    let mut h = Harness::new();
    open_instrument(&mut h);
    let keys = piano_keys(&h);
    let k = keys.iter().find(|k| !k.black).unwrap();
    h.click(W::new("inst-sustain"));
    assert!(h.studio.ws.inst.sustain);
    let p = vec2(k.rect.center().x, k.rect.bottom() - 10.0);
    h.move_to(p);
    h.move_to(p);
    h.press(0);
    assert!(h.studio.ws.inst.mouse_key.is_some());
    // The window loses focus with the button down: no release event comes.
    h.ui.input.down[0] = false;
    h.ui.input.focus_lost = true;
    h.frames(2);
    assert_eq!(h.studio.ws.inst.mouse_key, None);
    assert!(!h.studio.ws.inst.sustain, "sustain is let go too");
    // Closing releases as well.
    h.click(W::new("inst-sustain"));
    assert!(h.studio.ws.inst.sustain);
    crate::instrument_editor::close(&mut h.studio.session, &mut h.studio.ws);
    assert!(!h.studio.ws.inst.sustain);
}

#[test]
fn computer_keys_play_only_while_enabled_and_release_on_focus_loss() {
    let mut h = Harness::new();
    let ch = open_instrument(&mut h);
    let press = |h: &mut Harness| {
        h.ui.input.keys.push(peel_ui::input::KeyPress {
            key: peel_ui::Key::Character("z".into()),
            code: Some(peel_ui::KeyCode::KeyZ),
            repeat: false,
            modifiers: Default::default(),
            consumed: false,
        });
        h.frame();
    };
    press(&mut h);
    assert_eq!(
        h.studio.ws.held.len(),
        1,
        "Z plays a note on the selected channel"
    );
    assert_eq!(h.studio.ws.held.values().next().map(|(c, _)| *c), Some(ch));
    h.ui.input.focus_lost = true;
    h.frames(2);
    assert!(h.studio.ws.held.is_empty(), "focus loss ends held keys");
    h.click(W::new("inst-keys"));
    assert!(!h.studio.ws.keys_enabled);
    press(&mut h);
    assert!(
        h.studio.ws.held.is_empty(),
        "the toggle silences the computer keyboard"
    );
}

#[test]
fn switching_instruments_releases_the_old_target() {
    let mut h = Harness::new();
    let ch = open_instrument(&mut h);
    let other = h
        .session()
        .project()
        .channels
        .iter()
        .find(|c| c.id != ch)
        .unwrap()
        .id;
    h.studio.ws.inst.mouse_key = Some(60);
    h.click(W::new(("inst-chip", other)));
    assert_eq!(h.studio.ws.inst.target, Some(other));
    assert_eq!(h.studio.ws.inst.mouse_key, None);
    assert_eq!(h.studio.ws.selected_channel, Some(other));
}

#[test]
fn the_mapper_offers_only_this_instruments_parameters_and_learn_waits() {
    let mut h = Harness::new();
    let ch = open_instrument(&mut h);
    let dev = h.session().project().channel(ch).unwrap().device.id;
    h.studio.ws.inst.pick = Some("tone".into());
    h.frames(2);
    // Whatever the key, Learn with a real parameter starts waiting.
    let keys: Vec<_> =
        peel_devices::descriptor(&h.session().project().channel(ch).unwrap().device.type_id)
            .unwrap()
            .params
            .iter()
            .filter(|p| p.automatable)
            .map(|p| p.key)
            .collect();
    h.studio.ws.inst.pick = Some(keys[0].to_string());
    h.frames(2);
    h.click(W::new("inst-learn"));
    h.frames(2);
    assert!(matches!(
        h.session().midi_learn_status(),
        peel_session::MidiLearnStatus::Waiting { target: peel_session::MidiControlTarget::DeviceParam { device, .. } } if *device == dev
    ));
    h.click(W::new("inst-learn-cancel"));
    assert!(matches!(
        h.session().midi_learn_status(),
        peel_session::MidiLearnStatus::Idle
    ));
}

#[test]
fn an_expanded_mixer_takes_the_whole_workspace_and_restores() {
    let mut h = Harness::new();
    h.open_mixer();
    let id = h.session().project().mixer.tracks[1].id;
    let before = h.rect(W::new(("fader", id))).h;
    h.click(W::new("mixer-fill"));
    h.frames(3);
    let after = h.rect(W::new(("fader", id))).h;
    assert!(after > before + 150.0, "{before} -> {after}");
    h.studio.ws.mixer_size = MixerSize::Full;
    h.frames(3);
    assert!(
        h.ui.widget_rect(W::new(("send-add", id))).is_some(),
        "the full send list fits"
    );
    h.click(W::new("mixer-fill"));
    h.frames(3);
    assert_eq!(
        h.rect(W::new(("fader", id))).h,
        before.min(h.rect(W::new(("fader", id))).h)
    );
    assert!(h.studio.ws.mixer_restore_h.is_none());
}

// ---- audio input, recording and routing sheet ----

#[test]
fn the_audio_sheet_opens_from_the_status_bar_and_closes_with_escape() {
    let mut h = Harness::new();
    h.click(W::new("audio-open"));
    assert!(h.studio.ws.io_open);
    h.frames(2);
    assert!(h.ui.widget_rect(W::new("io-record")).is_some());
    h.ui.input.keys.push(escape());
    h.ui.input.had_event = true;
    h.frames(2);
    assert!(!h.studio.ws.io_open);
    // Opening an instrument closes it, and the other way round.
    h.studio.ws.io_open = true;
    open_instrument(&mut h);
    assert!(!h.studio.ws.io_open);
}

#[test]
fn a_new_lane_is_armed_and_record_stays_blocked_until_an_input_is_open() {
    let mut h = Harness::new();
    h.studio.ws.io_open = true;
    h.frames(3);
    let lanes = h.session().project().arrangement().tracks.len();
    h.click(W::new("io-lane"));
    h.frames(2);
    h.click(W::new("io-lane").with("menu").with(("item", lanes + 1)));
    h.frames(2);
    assert_eq!(h.session().project().arrangement().tracks.len(), lanes + 1);
    assert_eq!(h.session().armed_lanes().len(), 1);
    // The silent test engine has no input: the reason is shown, nothing starts.
    assert!(h.session().record_blocker().is_some());
    h.click(W::new("io-record"));
    assert!(!h.studio.recorder.armed);
    assert!(!h.session().is_recording());
}

#[test]
fn extra_outputs_report_why_they_cannot_start_and_save_nothing() {
    let mut h = Harness::new();
    h.studio.ws.io_open = true;
    h.frames(3);
    if h.ui.widget_rect(W::new("io-route-add")).is_none() {
        return;
    }
    h.click(W::new("io-route-add"));
    h.frames(2);
    // A silent session has no hardware to route to: the refusal is kept
    // and neither the session nor the preferences change.
    assert!(h.session().output_routes().is_empty());
    assert!(h.studio.prefs.output_routes.is_empty());
}

#[test]
fn the_midi_channel_choice_reaches_the_session_and_preferences() {
    let mut h = Harness::new();
    open_instrument(&mut h);
    h.click(W::new("inst-midi-channel"));
    h.frames(2);
    h.click(
        W::new("inst-midi-channel")
            .with("menu")
            .with(("item", 4usize)),
    );
    assert_eq!(h.session().midi_channel_filter(), Some(3));
    assert_eq!(h.studio.prefs.midi_channel, Some(3));
    // All channels again.
    h.click(W::new("inst-midi-channel"));
    h.frames(2);
    h.click(
        W::new("inst-midi-channel")
            .with("menu")
            .with(("item", 0usize)),
    );
    assert_eq!(h.session().midi_channel_filter(), None);
}

#[test]
fn saved_mappings_for_another_project_are_skipped_with_a_notice() {
    let mut h = Harness::new();
    h.studio.prefs.midi_mappings = vec![peel_session::MidiMapping {
        controller: 21,
        channel: None,
        target: peel_session::MidiControlTarget::TrackGain {
            track: peel_document::Id::new(),
        },
        min: -60.0,
        max: 12.0,
    }];
    h.studio.apply_io_prefs();
    assert!(h.session().midi_control_mappings().is_empty());
    assert!(
        h.session()
            .notice()
            .is_some_and(|n| n.text.contains("another project")),
        "{:?}",
        h.session().notice()
    );
    assert_eq!(
        h.studio.prefs.midi_mappings.len(),
        1,
        "kept for the project it belongs to"
    );
}

// ---- final review pass ----

#[test]
fn learn_stays_inert_until_a_parameter_is_chosen() {
    let mut h = Harness::new();
    open_instrument(&mut h);
    h.studio.ws.inst.pick = None;
    h.frames(2);
    h.click(W::new("inst-learn"));
    h.frames(2);
    assert!(matches!(
        h.session().midi_learn_status(),
        peel_session::MidiLearnStatus::Idle
    ));
}

#[test]
fn the_mixer_refuses_a_track_past_the_engine_capacity() {
    let mut h = Harness::new();
    h.open_mixer();
    h.studio.session.doc.edit("Fill", |p| {
        while p.mixer.tracks.len() < peel_engine::MAX_TRACKS {
            let n = p.mixer.tracks.len();
            p.mixer.tracks.push(peel_document::MixerTrack {
                id: peel_document::Id::new(),
                name: format!("T{n}"),
                color: peel_document::PALETTE[0],
                gain_db: 0.0,
                pan: 0.0,
                muted: false,
                solo: false,
                inserts: vec![],
                output: None,
                sends: vec![],
            });
        }
    });
    h.frames(3);
    let before = h.session().project().mixer.tracks.len();
    // Scroll to the end of the strips so the add button is on screen.
    h.studio.ws.mixer_scroll = 1.0e6;
    h.frames(3);
    if h.ui.widget_rect(W::new("mixer-add")).is_some() {
        h.click(W::new("mixer-add"));
    }
    assert_eq!(h.session().project().mixer.tracks.len(), before);
    assert!(crate::util::mixer_full(&mut h.studio.session));
    assert!(
        h.session()
            .notice()
            .is_some_and(|n| n.text.contains("mixer is full"))
    );
}

#[test]
fn simple_mastering_keeps_to_six_controls_and_advanced_reaches_the_rest() {
    let mut h = Harness::new();
    h.open_mixer();
    crate::mixer::open_mastering(&mut h.studio.session, &mut h.studio.ws);
    h.frames(3);
    let dev = h.studio.ws.fx.target.unwrap().device;
    let desc = peel_devices::descriptor("peel.fx.mastering").unwrap();
    let knob = |h: &Harness, key: &str| {
        h.ui.widget_rect(W::new(("mknob", dev, desc.param_by_key(key).unwrap().id)))
            .is_some()
    };
    for key in ["input", "low", "high", "threshold", "width", "ceiling"] {
        assert!(knob(&h, key), "{key} is in Simple");
    }
    for key in ["mid", "makeup", "ratio", "attack", "release"] {
        assert!(!knob(&h, key), "{key} waits for Advanced");
    }
    h.click(W::new("master-mode").with(1usize));
    h.frames(2);
    h.click(W::new(("master-stage", dev, 1usize)));
    h.frames(2);
    assert!(h.studio.ws.fx.mastering.advanced);
    assert!(knob(&h, "mid"), "Body is on the Tone stage");
    h.click(W::new(("master-stage", dev, 2usize)));
    h.frames(2);
    for key in ["makeup", "ratio", "attack", "release"] {
        assert!(knob(&h, key), "{key} is on the Compress stage");
    }
}

#[test]
fn the_recordings_folder_shows_its_name_and_a_choose_button() {
    let mut h = Harness::new();
    h.studio.ws.io_open = true;
    h.frames(3);
    assert!(h.ui.widget_rect(W::new("io-folder")).is_some());
    assert!(h.ui.widget_rect(W::new("io-folder-path")).is_some());
    // Cancelling the dialog (tests never open one) changes nothing.
    let before = h.session().recordings_dir();
    h.click(W::new("io-folder"));
    assert_eq!(h.session().recordings_dir(), before);
    assert!(h.studio.prefs.recordings_dir.is_none());
}

fn held_at(h: &mut Harness, id: &str, frac: f32) {
    let r = h.rect(W::new(id));
    let p = vec2(r.x + 5.0 + (r.w - 10.0) * frac, r.center().y);
    h.move_to(p);
    h.move_to(p);
    h.press(0);
    h.frame();
}

#[test]
fn the_pitch_control_bends_the_instrument_and_springs_back() {
    let mut h = Harness::new();
    open_instrument(&mut h);
    let revision = h.session().doc.revision();
    held_at(&mut h, "inst-pitch", 1.0);
    assert!(h.studio.ws.inst.expr.bend.held);
    assert!(
        h.session().pitch_bend_value() > 0.95,
        "full right is a full bend up"
    );
    h.release(0);
    h.frame();
    assert_eq!(h.session().pitch_bend_value(), 0.0, "release centres it");
    assert!(!h.studio.ws.inst.expr.bend.held);
    assert_eq!(
        h.session().doc.revision(),
        revision,
        "expression is never an edit"
    );
}

#[test]
fn pressure_follows_the_mouse_and_losing_focus_releases_everything() {
    let mut h = Harness::new();
    open_instrument(&mut h);
    held_at(&mut h, "inst-pressure", 0.5);
    let v = h.session().channel_pressure_value();
    assert!((v - 0.5).abs() < 0.1, "pressure {v}");
    h.release(0);
    h.frame();
    assert_eq!(h.session().channel_pressure_value(), 0.0);
    // Held pitch and pressure, then the window loses focus mid-drag.
    held_at(&mut h, "inst-pitch", 0.0);
    assert!(h.session().pitch_bend_value() < -0.9);
    h.ui.input.down[0] = false;
    h.ui.input.focus_lost = true;
    h.frames(2);
    assert_eq!(h.session().pitch_bend_value(), 0.0);
    assert!(!h.studio.ws.inst.expr.bend.held);
}

#[test]
fn closing_or_switching_the_editor_centres_held_expression() {
    let mut h = Harness::new();
    let ch = open_instrument(&mut h);
    held_at(&mut h, "inst-pitch", 1.0);
    held_at(&mut h, "inst-pressure", 1.0);
    assert!(h.session().pitch_bend_value() > 0.9);
    let other = h
        .session()
        .project()
        .channels
        .iter()
        .find(|c| c.id != ch)
        .unwrap()
        .id;
    crate::instrument_editor::open(&mut h.studio.session, &mut h.studio.ws, other);
    assert_eq!(h.session().pitch_bend_value(), 0.0);
    assert_eq!(h.session().channel_pressure_value(), 0.0);
    held_at(&mut h, "inst-pitch", 1.0);
    crate::instrument_editor::close(&mut h.studio.session, &mut h.studio.ws);
    assert_eq!(h.session().pitch_bend_value(), 0.0);
}

#[test]
fn hardware_expression_shows_and_is_not_overwritten_by_an_idle_control() {
    let mut h = Harness::new();
    open_instrument(&mut h);
    assert!(h.studio.session.pitch_bend(0.5));
    assert!(h.studio.session.channel_pressure(0.25));
    h.frames(4);
    assert!(
        (h.session().pitch_bend_value() - 0.5).abs() < 1.0e-6,
        "the open editor must not send a stale centre"
    );
    assert!((h.session().channel_pressure_value() - 0.25).abs() < 1.0e-6);
    assert!(!h.studio.ws.inst.expr.bend.held);
}

#[test]
fn the_bend_range_picker_reaches_the_session_and_preferences() {
    let mut h = Harness::new();
    open_instrument(&mut h);
    assert_eq!(h.session().pitch_bend_range(), 2.0);
    h.click(W::new("inst-bend-range"));
    h.frames(2);
    // Off, ±1, ±2, ±3, ±5, ±7, ±12 ...: item 5 is ±7.
    h.click(
        W::new("inst-bend-range")
            .with("menu")
            .with(("item", 5usize)),
    );
    assert_eq!(h.session().pitch_bend_range(), 7.0);
    assert_eq!(h.studio.prefs.pitch_bend_range, 7.0);
    // A new session picks the saved range up again.
    h.studio.session.set_pitch_bend_range(2.0).unwrap();
    h.studio.apply_io_prefs();
    assert_eq!(h.session().pitch_bend_range(), 7.0);
}

/// Fills the live expression queue until the session refuses more.
fn fill_expression_queue(s: &mut Session) {
    for _ in 0..200_000 {
        if !s.poly_pressure(1, 0.5) {
            return;
        }
    }
    panic!("the live queue never filled");
}

fn wait_for(h: &mut Harness, mut done: impl FnMut(&Harness) -> bool) {
    for _ in 0..200 {
        h.frame();
        if done(h) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the engine never drained the live queue");
}

/// Bends with the mouse, fills the live queue and lets go, retrying the
/// scenario if the engine drained the queue first. Leaves a refused reset
/// owed.
fn release_into_a_full_queue(h: &mut Harness) {
    for _ in 0..50 {
        held_at(h, "inst-pitch", 1.0);
        wait_for(h, |h| h.session().pitch_bend_value() > 0.9);
        fill_expression_queue(&mut h.studio.session);
        h.release(0);
        if h.studio.ws.inst.expr.bend.neutral_due() {
            return;
        }
        wait_for(h, |h| h.session().pitch_bend_value() == 0.0);
    }
    panic!("never caught the queue full on release");
}

#[test]
fn a_refused_release_stays_owed_and_is_retried_until_it_lands() {
    let mut h = Harness::new();
    open_instrument(&mut h);
    // The queue is full when the mouse lets go: the neutral is refused.
    release_into_a_full_queue(&mut h);
    assert!(
        h.session().pitch_bend_value() > 0.9,
        "nothing was centred yet"
    );
    // Closing the editor does not drop it; the per-frame retry lands it.
    crate::instrument_editor::close(&mut h.studio.session, &mut h.studio.ws);
    wait_for(&mut h, |h| h.session().pitch_bend_value() == 0.0);
    assert!(!h.studio.ws.inst.expr.bend.neutral_due());
}

#[test]
fn a_refused_drag_is_retried_while_the_mouse_holds() {
    let mut h = Harness::new();
    open_instrument(&mut h);
    fill_expression_queue(&mut h.studio.session);
    held_at(&mut h, "inst-pitch", 1.0);
    assert!(h.studio.ws.inst.expr.bend.held, "still held");
    wait_for(&mut h, |h| h.session().pitch_bend_value() > 0.9);
    h.release(0);
    wait_for(&mut h, |h| h.session().pitch_bend_value() == 0.0);
}

#[test]
fn a_pending_reset_does_not_neutralize_a_new_target() {
    let mut h = Harness::new();
    let ch = open_instrument(&mut h);
    release_into_a_full_queue(&mut h);
    // Another instrument becomes the target, and its hardware wheel moves.
    let other = h
        .session()
        .project()
        .channels
        .iter()
        .find(|c| c.id != ch)
        .unwrap()
        .id;
    crate::instrument_editor::open(&mut h.studio.session, &mut h.studio.ws, other);
    h.frame();
    assert_eq!(h.session().live_target(), Some(other));
    let mut accepted = false;
    for _ in 0..200 {
        if h.studio.session.pitch_bend(0.5) {
            accepted = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(accepted);
    h.frames(30);
    assert!(
        !h.studio.ws.inst.expr.bend.neutral_due(),
        "owed reset dropped"
    );
    assert!((h.session().pitch_bend_value() - 0.5).abs() < 1.0e-6);
}

#[test]
fn nearby_marker_names_never_overlap() {
    // Two long names two bars apart in a narrow window, stored out of
    // position order: each tag must end before the next marker's line.
    let mut h = Harness::new();
    h.size = vec2(1200.0, 720.0);
    let bar = h.session().project().time_signature.bar_length();
    let late = peel_document::Marker {
        id: peel_document::Id::new(),
        position: bar.mul_int(6),
        name: "Second long section name".into(),
    };
    let early = peel_document::Marker {
        id: peel_document::Id::new(),
        position: bar.mul_int(4),
        name: "First long section name".into(),
    };
    let same = peel_document::Marker {
        id: peel_document::Id::new(),
        position: bar.mul_int(6),
        name: "Same spot".into(),
    };
    let stored = vec![late.clone(), early.clone(), same.clone()];
    let markers = stored.clone();
    h.studio
        .session
        .doc
        .edit("Markers", |p| p.arrangement_mut().markers = markers);
    h.frames(3);

    let a = h.rect(W::new(("marker", early.id)));
    let b = h.rect(W::new(("marker", late.id)));
    let c = h.rect(W::new(("marker", same.id)));
    let natural = h.ui.measure(&early.name, h.ui.theme.caption).x;
    assert!(a.w < natural, "the first name is cut to fit: {a:?}");
    assert!(a.right() <= b.x - 2.0, "{a:?} runs into {b:?}");
    // Of two markers on the same spot, the later stored one gets the room
    // and the other keeps a flag-sized hit target.
    assert_eq!(b.x, c.x);
    assert!(b.w < c.w && b.w > 0.0, "{b:?} vs {c:?}");
    // Laying out never reorders the document.
    let ids: Vec<_> = h
        .session()
        .project()
        .arrangement()
        .markers
        .iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(ids, stored.iter().map(|m| m.id).collect::<Vec<_>>());
}

#[test]
fn marker_tags_stop_before_the_next_marker_and_the_edge() {
    use crate::playlist::marker_tags;
    // Unsorted input: widths follow position order, not input order.
    let tags = marker_tags(&[300.0, 100.0, 140.0], &[200.0, 200.0, 200.0], 400.0);
    assert!(100.0 + tags[1].0 <= 140.0, "{tags:?}");
    assert!(tags[1].1, "40 px is room for a name: {tags:?}");
    assert!(140.0 + tags[2].0 <= 300.0, "{tags:?}");
    assert!(300.0 + tags[0].0 <= 400.0, "{tags:?}");
    // Too close for a name: a flag only.
    let tags = marker_tags(&[100.0, 110.0], &[80.0, 80.0], 400.0);
    assert!(!tags[0].1 && 100.0 + tags[0].0 <= 110.0, "{tags:?}");
}

// ---- Project lifecycle and menus ----

mod lifecycle {
    use super::*;
    use crate::menus::Command;
    use crate::project::{Change, Choice};

    fn menu(h: &mut Harness, c: Command) {
        h.ui.queue_menu_command(c.id());
        h.frame();
    }

    /// An undoable edit, so the project has unsaved work.
    fn edit(h: &mut Harness) {
        h.studio
            .session
            .doc
            .edit("Rename project", |p| p.meta.title = "Edited".into());
        h.frame();
        assert!(h.session().doc.is_dirty());
    }

    fn assert_blank(h: &Harness) {
        let p = h.session().project();
        assert!(p.channels.is_empty(), "channels: {:?}", p.channels.len());
        assert!(p.arrangement().clips.is_empty());
        assert!(p.patterns.iter().all(|pt| pt.notes.is_empty()));
        assert!(
            p.mixer.tracks.iter().all(|t| t.inserts.is_empty()),
            "a blank project has no effects"
        );
        assert!(h.session().path.is_none());
        assert!(!h.session().doc.is_dirty());
        assert!(h.session().doc.undo_label().is_none());
        assert!(!h.session().is_playing());
    }

    fn style(name: &str) -> usize {
        template::templates()
            .iter()
            .position(|(n, _)| *n == name)
            .unwrap()
    }

    #[test]
    fn the_app_starts_blank() {
        let mut h = Harness {
            ui: Ui::new(),
            studio: Studio::new(Session::new_silent(template::empty())),
            win: WindowControl::headless(),
            time: 0.0,
            size: vec2(1440.0, 900.0),
        };
        h.frames(2);
        assert_blank(&h);
        assert_eq!(h.session().project().meta.title, "Untitled");
        // Nothing to lose: quitting does not ask.
        assert!(h.studio.close_requested());
    }

    #[test]
    fn new_project_from_a_clean_project_is_blank_without_asking() {
        let mut h = Harness::new();
        let old = h.session().project().id;
        h.studio.session.play();
        h.frame();
        command_key(&mut h, "n", peel_ui::KeyCode::KeyN);
        assert!(h.studio.pending.is_none());
        assert_ne!(h.session().project().id, old);
        assert_blank(&h);
        assert!(!h.studio.welcome);
    }

    #[test]
    fn unsaved_work_asks_and_cancel_keeps_everything() {
        let mut h = Harness::new();
        edit(&mut h);
        let id = h.session().project().id;
        command_key(&mut h, "n", peel_ui::KeyCode::KeyN);
        assert_eq!(h.studio.pending, Some(Change::New));
        assert_eq!(h.session().project().id, id, "nothing changes yet");
        h.frame();
        h.click(W::new("save-prompt-cancel"));
        assert!(h.studio.pending.is_none());
        assert_eq!(h.session().project().id, id);
        assert_eq!(h.session().project().meta.title, "Edited");
        assert!(h.session().doc.is_dirty());
        assert_eq!(h.session().doc.undo_label(), Some("Rename project"));
    }

    #[test]
    fn escape_cancels_the_prompt_and_typing_keys_stay_silent() {
        let mut h = Harness::new();
        edit(&mut h);
        menu(&mut h, Command::Close);
        assert_eq!(h.studio.pending, Some(Change::Close));
        named_key(&mut h, peel_ui::NamedKey::Escape, peel_ui::KeyCode::Escape);
        assert!(h.studio.pending.is_none());
        assert!(!h.studio.welcome);
        assert_eq!(h.session().project().meta.title, "Edited");
    }

    #[test]
    fn dont_save_discards_and_starts_blank() {
        let mut h = Harness::new();
        edit(&mut h);
        menu(&mut h, Command::NewProject);
        h.frame();
        h.click(W::new("save-prompt-discard"));
        assert!(h.studio.pending.is_none());
        assert_blank(&h);
    }

    #[test]
    fn the_save_prompt_owns_editor_shortcuts() {
        let mut h = Harness::new();
        h.studio.ws.dock = DockTab::PianoRoll;
        h.studio.ws.roll.selection = h.session().project().patterns[0]
            .notes
            .iter()
            .map(|n| n.id)
            .collect();
        edit(&mut h);
        let before = h.session().project().clone();
        // A native menu command and editor key can arrive in one batch.
        h.ui.input.keys.push(peel_ui::input::KeyPress {
            key: peel_ui::Key::Named(peel_ui::NamedKey::Delete),
            code: Some(peel_ui::KeyCode::Delete),
            repeat: false,
            modifiers: Default::default(),
            consumed: false,
        });
        menu(&mut h, Command::Close);
        assert_eq!(
            h.session().project(),
            &before,
            "the first frame is modal too"
        );
        named_key(&mut h, peel_ui::NamedKey::Delete, peel_ui::KeyCode::Delete);
        assert_eq!(
            h.session().project(),
            &before,
            "the modal blocks note deletion"
        );
        assert_eq!(h.studio.pending, Some(Change::Close));
        command_key(&mut h, "d", peel_ui::KeyCode::KeyD);
        assert!(h.studio.pending.is_none(), "Don't save owns Cmd/Ctrl+D");
        assert_blank(&h);
        assert!(h.studio.welcome);
    }

    #[test]
    fn a_cancelled_save_as_cancels_the_change() {
        let mut h = Harness::new();
        edit(&mut h);
        let id = h.session().project().id;
        menu(&mut h, Command::Close);
        h.frame();
        // No file yet: Save asks where, and tests answer Cancel.
        h.click(W::new("save-prompt-save"));
        assert!(h.studio.pending.is_none());
        assert_eq!(h.session().project().id, id);
        assert!(h.session().doc.is_dirty());
        assert!(!h.studio.welcome);
    }

    #[test]
    fn a_failed_save_cancels_the_change() {
        let mut h = Harness::new();
        edit(&mut h);
        let id = h.session().project().id;
        // A folder where the file should go: the save fails.
        let blocked = std::env::temp_dir()
            .join(format!("peel-blocked-{}", peel_document::Id::new()))
            .join("song.peelproj");
        std::fs::create_dir_all(&blocked).unwrap();
        h.studio.session.path = Some(blocked.clone());
        h.studio.request(Change::New);
        h.studio.resolve(Choice::Save);
        h.frame();
        assert_eq!(h.session().project().id, id);
        assert!(h.session().doc.is_dirty());
        assert!(h.session().notice().is_some_and(|n| n.error));
        let _ = std::fs::remove_dir_all(blocked.parent().unwrap());
    }

    #[test]
    fn save_then_close_returns_to_the_start_screen() {
        let mut h = Harness::new();
        edit(&mut h);
        let dir = std::env::temp_dir().join(format!("peel-close-{}", peel_document::Id::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("song.peelproj");
        h.studio.session.path = Some(file.clone());
        command_key(&mut h, "w", peel_ui::KeyCode::KeyW);
        assert_eq!(h.studio.pending, Some(Change::Close));
        h.frame();
        h.click(W::new("save-prompt-save"));
        assert!(file.exists(), "saved before closing");
        assert!(h.studio.welcome);
        assert_blank(&h);
        // Closing again with nothing to lose does not ask.
        h.studio.welcome = false;
        command_key(&mut h, "w", peel_ui::KeyCode::KeyW);
        assert!(h.studio.pending.is_none());
        assert!(h.studio.welcome);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn closing_the_window_asks_first() {
        let mut h = Harness::new();
        edit(&mut h);
        assert!(!h.studio.close_requested(), "the window stays open");
        assert_eq!(h.studio.pending, Some(Change::Quit));
        h.frame();
        h.click(W::new("save-prompt-cancel"));
        assert!(!h.win.exit_requested());
        // Quit from the menu, then Don't save: the window closes.
        menu(&mut h, Command::Quit);
        assert_eq!(h.studio.pending, Some(Change::Quit));
        h.frame();
        h.click(W::new("save-prompt-discard"));
        h.frame();
        assert!(h.win.exit_requested());
    }

    #[test]
    fn templates_open_by_style_and_a_bad_index_changes_nothing() {
        let mut h = Harness::new();
        menu(&mut h, Command::Template(style("House")));
        assert_eq!(h.session().project().bpm(), 124.0);
        assert!(!h.session().doc.is_dirty());
        let id = h.session().project().id;
        menu(&mut h, Command::Template(999));
        assert_eq!(h.session().project().id, id, "no fallback project");
        assert!(h.session().notice().is_some_and(|n| n.error));
        // Every style in the catalog starts from the menu.
        for (i, name) in crate::project::styles() {
            menu(&mut h, Command::Template(i));
            assert!(
                !h.session().project().channels.is_empty(),
                "{name} has channels"
            );
        }
    }

    #[test]
    fn rock_metal_opens_on_its_double_kick_groove() {
        let mut h = Harness::new();
        h.studio.ws.dock = DockTab::Mixer;
        h.studio.prefs.show_editor = false;
        h.studio.ws.browser_w = 311.0;
        h.frame();
        assert_eq!(h.studio.prefs.browser_w, Some(311.0));
        menu(&mut h, Command::Template(style("Rock / Metal")));
        h.frame();

        let p = h.session().project();
        let pattern = p.pattern(h.session().selected_pattern()).unwrap();
        assert_eq!(pattern.name, "Double kick");
        assert_eq!(pattern.id, p.patterns[0].id);
        let kick = p.channels.iter().find(|c| c.name == "Kick").unwrap().id;
        assert_eq!(h.studio.ws.selected_channel, Some(kick));
        assert_eq!(h.studio.ws.rack_step, Time::new(1, 6));
        assert_eq!(h.studio.ws.roll.snap, Time::new(1, 6));
        assert_eq!(h.studio.ws.dock, DockTab::Rack, "Channels shows it");
        assert!(h.studio.prefs.show_editor);
        assert_eq!(h.studio.ws.browser_w, 311.0, "pane sizes stay the user's");
        assert_eq!(h.session().mode(), PlayMode::Song, "the song still plays");
        assert!(h.session().path.is_none());
        assert!(!h.session().doc.is_dirty());
        assert!(h.session().doc.undo_label().is_none());

        // Other templates open on the default grid.
        menu(&mut h, Command::Template(style("Synthwave")));
        assert_eq!(h.studio.ws.rack_step, Time::new(1, 4));
        assert_eq!(h.studio.ws.roll.snap, Time::new(1, 4));
    }

    #[test]
    fn the_start_screen_offers_blank_styles_and_the_demo() {
        let mut h = Harness::new();
        h.studio.welcome = true;
        h.frame();
        // Every style shows as its own button; the demo stands apart.
        for (i, _) in crate::project::styles() {
            h.rect(W::new(("welcome-template", i)));
        }
        if let Some(demo) = crate::project::demo_index() {
            assert!(
                h.ui.widget_rect(W::new(("welcome-template", demo)))
                    .is_none()
            );
        }
        h.click(W::new(("welcome-btn", 0usize)));
        assert!(!h.studio.welcome);
        assert_blank(&h);
        h.studio.welcome = true;
        h.frame();
        h.click(W::new("welcome-demo"));
        assert!(!h.session().project().arrangement().clips.is_empty());
        assert!(!h.studio.welcome);
    }

    #[test]
    fn every_demo_song_opens_from_the_start_screen_and_the_file_menu() {
        let demos = template::demos();
        assert!(!demos.is_empty());
        for (i, demo) in demos.iter().enumerate() {
            // Its row on the start screen, inside the sheet.
            let mut h = Harness::new();
            h.size = vec2(1200.0, 720.0);
            h.studio.welcome = true;
            h.frame();
            let row = if i == 0 {
                W::new("welcome-demo")
            } else {
                W::new(("welcome-demo", i))
            };
            let panel = h.rect(W::new("welcome-panel"));
            let r = h.rect(row);
            assert!(
                r.y >= panel.y && r.bottom() <= panel.bottom(),
                "{} overflows",
                demo.title
            );
            h.click(row);
            assert!(!h.studio.welcome, "{}", demo.title);
            let opened = h.session().project().clone();
            assert!(!opened.arrangement().clips.is_empty(), "{}", demo.title);
            assert!(!h.session().doc.is_dirty());

            // The same song from File > Demo songs.
            let c = Command::Demo(i);
            assert_eq!(Command::from_id(c.id()), Some(c));
            let mut h = Harness::new();
            menu(&mut h, c);
            let p = h.session().project();
            assert_eq!(p.meta.title, opened.meta.title);
            assert_eq!(p.channels.len(), opened.channels.len());
            assert_eq!(
                p.arrangement().clips.len(),
                opened.arrangement().clips.len()
            );
        }
        // An index past the catalog is refused and the project stays.
        let mut h = Harness::new();
        let before = h.session().project().id;
        h.studio.request(Change::Demo(demos.len()));
        assert_eq!(h.session().project().id, before);
    }

    #[test]
    fn the_start_screen_fits_a_small_window() {
        let mut h = Harness::new();
        h.size = vec2(1200.0, 720.0);
        h.studio.welcome = true;
        h.frame();
        let panel = h.rect(W::new("welcome-panel"));
        for (i, _) in crate::project::styles() {
            let r = h.rect(W::new(("welcome-template", i)));
            assert!(r.bottom() <= panel.bottom(), "template {i} overflows");
        }
    }

    #[test]
    fn the_in_window_file_menu_starts_a_new_project() {
        let mut h = Harness::new();
        assert!(!h.win.has_native_menu());
        // File is the strip's first menu.
        h.click(crate::menus::STRIP.with(("title", 0usize)));
        assert!(h.ui.is_popup_open(crate::menus::STRIP.with(("menu", 0usize))));
        h.click(
            crate::menus::STRIP
                .with(("menu", 0usize))
                .with(("item", 0usize)),
        );
        h.frame();
        assert_blank(&h);
    }

    #[test]
    fn the_menu_lists_every_style_and_recent_project() {
        let mut h = Harness::new();
        let dir = std::env::temp_dir().join(format!("peel-recent-{}", peel_document::Id::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Recent song.peelproj");
        h.studio.session.save(Some(file.clone())).unwrap();
        h.studio.prefs.add_recent(&file);
        let bar = crate::menus::bar(&h.studio, true);
        let labels: Vec<_> = bar.commands().iter().map(|c| c.label.clone()).collect();
        for (_, name) in crate::project::styles() {
            assert!(labels.iter().any(|l| l == name), "{name}");
        }
        assert!(labels.iter().any(|l| l == "Recent song"));
        assert!(labels.iter().all(|l| l != "New beat"));
        // Opening a recent project from the menu.
        menu(&mut h, Command::NewProject);
        menu(&mut h, Command::Recent(0));
        assert_eq!(h.session().path.as_deref(), Some(file.as_path()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn opening_a_file_of_another_kind_keeps_the_project() {
        let mut h = Harness::new();
        edit(&mut h);
        h.studio.open_path("notes.txt".into());
        assert!(h.studio.pending.is_none());
        assert_eq!(h.session().project().meta.title, "Edited");
    }

    #[test]
    fn shortcuts_and_menus_share_one_action() {
        let mut h = Harness::new();
        // Pane toggles from the keyboard and the menu.
        let shown = h.studio.prefs.show_browser;
        let mods = peel_ui::Modifiers {
            logo: cfg!(target_os = "macos"),
            ctrl: !cfg!(target_os = "macos"),
            alt: true,
            ..Default::default()
        };
        h.ui.input.keys.push(peel_ui::input::KeyPress {
            key: peel_ui::Key::Character("∫".into()),
            code: Some(peel_ui::KeyCode::KeyB),
            repeat: false,
            modifiers: mods,
            consumed: false,
        });
        h.frame();
        assert_ne!(h.studio.prefs.show_browser, shown);
        menu(&mut h, Command::Browser);
        assert_eq!(h.studio.prefs.show_browser, shown);
        // Transport.
        named_key(&mut h, peel_ui::NamedKey::Space, peel_ui::KeyCode::Space);
        assert!(h.session().is_playing());
        menu(&mut h, Command::PlayStop);
        assert!(!h.session().is_playing());
        // Undo from the menu.
        edit(&mut h);
        menu(&mut h, Command::Undo);
        assert_ne!(h.session().project().meta.title, "Edited");
        menu(&mut h, Command::Redo);
        assert_eq!(h.session().project().meta.title, "Edited");
    }

    #[test]
    fn a_take_in_progress_joins_the_project_before_it_closes() {
        let mut h = Harness::new();
        let ch = h.session().project().channels[0].id;
        h.studio.ws.selected_channel = Some(ch);
        let pid = h.session().selected_pattern();
        let count = |h: &Harness| {
            h.session()
                .project()
                .pattern(pid)
                .unwrap()
                .notes_for(ch)
                .count()
        };
        let before = count(&h);
        h.studio.session.set_mode(PlayMode::Pattern(pid));
        h.studio.recorder.armed = true;
        h.studio.session.play();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while h.session().position() <= 0.05 {
            assert!(
                std::time::Instant::now() < deadline,
                "transport never started"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
            h.frame();
        }
        h.studio.session.live_note(ch, 62, 0.8, true);
        std::thread::sleep(std::time::Duration::from_millis(30));
        h.frame();
        h.studio.session.live_note(ch, 62, 0.0, false);
        h.frame();
        // Still recording when the user asks for a new project.
        menu(&mut h, Command::NewProject);
        assert_eq!(
            h.studio.pending,
            Some(Change::New),
            "the take is unsaved work"
        );
        assert!(!h.studio.recorder.armed);
        assert!(count(&h) > before, "the recorded note is in the pattern");
        h.studio.resolve(Choice::Cancel);
        h.frame();
        assert!(count(&h) > before);
    }

    mod my_templates {
        use super::*;
        use crate::user_templates::{FIELD, Library};

        fn library(h: &mut Harness, tag: &str) -> std::path::PathBuf {
            let dir = std::env::temp_dir()
                .join(format!("peel-app-tpl-{tag}-{}", peel_document::Id::new()));
            h.studio.templates = Library::open(dir.clone());
            dir
        }

        fn files(dir: &std::path::Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
            let mut out = Vec::new();
            let mut stack = vec![dir.to_path_buf()];
            while let Some(d) = stack.pop() {
                for e in std::fs::read_dir(&d).unwrap().flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else {
                        out.push((p.clone(), std::fs::read(&p).unwrap()));
                    }
                }
            }
            out.sort();
            out
        }

        fn type_text(h: &mut Harness, text: &str) {
            h.ui.input.text = text.into();
            h.frame();
        }

        fn slot(h: &Harness, name: &str) -> usize {
            h.studio
                .templates
                .entries()
                .find(|(_, e)| e.name == name)
                .map(|(s, _)| s)
                .unwrap_or_else(|| panic!("{name} not listed"))
        }

        #[test]
        fn save_as_template_names_a_copy_and_keeps_the_project() {
            let mut h = Harness::new();
            let dir = library(&mut h, "save");
            edit(&mut h);
            let id = h.session().project().id;
            let revision = h.session().doc.revision();
            menu(&mut h, Command::SaveTemplate);
            h.frame();
            let d = h.studio.template_dialog.as_ref().expect("dialog open");
            assert_eq!(d.name, "Edited", "named after the project");
            assert!(h.ui.has_focus(FIELD), "the name field has the keyboard");
            let field = h.rect(FIELD);
            assert!(h.rect(W::new("template-dialog")).contains(field.center()));

            // Typing replaces the selected name and plays no notes.
            type_text(&mut h, "My kit");
            assert_eq!(h.studio.template_dialog.as_ref().unwrap().name, "My kit");
            assert!(h.studio.ws.held.is_empty());
            named_key(&mut h, peel_ui::NamedKey::Enter, peel_ui::KeyCode::Enter);
            assert!(h.studio.template_dialog.is_none());
            assert!(dir.join("My kit.peelproj").is_file());

            // The project is exactly as it was: same id, no file, still
            // unsaved, same history.
            assert_eq!(h.session().project().id, id);
            assert!(h.session().path.is_none());
            assert_eq!(h.session().project().meta.title, "Edited");
            assert_eq!(h.session().doc.revision(), revision);
            assert!(h.session().doc.is_dirty());
            assert_eq!(h.session().doc.undo_label(), Some("Rename project"));

            // It shows under My templates at once.
            let bar = crate::menus::bar(&h.studio, true);
            let file = &bar.menus[1];
            let mine = file
                .entries
                .iter()
                .find_map(|e| match e {
                    peel_ui::MenuEntry::Submenu { menu, .. }
                        if menu.title == "New from template" =>
                    {
                        menu.entries.iter().find_map(|e| match e {
                            peel_ui::MenuEntry::Submenu { menu, enabled, .. }
                                if menu.title == "My templates" =>
                            {
                                Some((menu.clone(), *enabled))
                            }
                            _ => None,
                        })
                    }
                    _ => None,
                })
                .expect("My templates submenu");
            assert!(mine.1);
            assert_eq!(mine.0.commands().len(), 1);
            assert_eq!(mine.0.commands()[0].label, "My kit");
            // Factory styles keep their ids.
            for (i, name) in crate::project::styles() {
                assert!(
                    bar.commands()
                        .iter()
                        .any(|c| c.id == Command::Template(i).id() && c.label == name)
                );
            }
            let _ = std::fs::remove_dir_all(dir);
        }

        #[test]
        fn bad_or_taken_names_are_refused_in_the_dialog() {
            let mut h = Harness::new();
            let dir = library(&mut h, "names");
            h.studio.save_template("Kit").unwrap();
            let before = files(&dir);
            for (name, error) in [
                ("kit", "A template named kit already exists"),
                ("   ", "Enter a name"),
                ("../Kit", "Names can't use /"),
            ] {
                menu(&mut h, Command::SaveTemplate);
                h.studio.template_dialog.as_mut().unwrap().name = name.into();
                h.frame();
                h.click(W::new("template-save"));
                let d = h.studio.template_dialog.as_ref().expect("stays open");
                assert_eq!(d.error.as_deref(), Some(error));
                named_key(&mut h, peel_ui::NamedKey::Escape, peel_ui::KeyCode::Escape);
                assert!(h.studio.template_dialog.is_none(), "Escape cancels");
            }
            assert_eq!(files(&dir), before, "nothing overwritten or added");
            assert!(!dir.parent().unwrap().join("Kit.peelproj").exists());
            // Cancel by button too.
            menu(&mut h, Command::SaveTemplate);
            h.frame();
            type_text(&mut h, "Cancelled kit");
            h.click(W::new("template-cancel"));
            assert!(h.studio.template_dialog.is_none());
            assert_eq!(files(&dir), before, "Cancel never saves a valid name");
            let _ = std::fs::remove_dir_all(dir);
        }

        #[test]
        fn leaving_the_name_field_does_not_submit_the_dialog() {
            let mut h = Harness::new();
            let dir = library(&mut h, "blur");
            menu(&mut h, Command::SaveTemplate);
            type_text(&mut h, "Still editing");
            named_key(&mut h, peel_ui::NamedKey::Tab, peel_ui::KeyCode::Tab);
            assert!(h.studio.template_dialog.is_some(), "Tab only moves focus");
            assert!(!dir.exists(), "Tab writes no template");
            h.studio.template_dialog = None;
            menu(&mut h, Command::SaveTemplate);
            type_text(&mut h, "Still editing");
            let panel = h.rect(W::new("template-dialog"));
            h.click_at(vec2(panel.x + 10.0, panel.y + 10.0));
            assert!(
                h.studio.template_dialog.is_some(),
                "a background click only blurs"
            );
            assert!(!dir.exists(), "focus loss writes no template");
        }

        #[test]
        fn the_dialog_is_modal() {
            let mut h = Harness::new();
            let dir = library(&mut h, "modal");
            let before = h.session().project().clone();
            menu(&mut h, Command::SaveTemplate);
            // Menu commands and editor keys wait while it is open.
            menu(&mut h, Command::NewProject);
            named_key(&mut h, peel_ui::NamedKey::Space, peel_ui::KeyCode::Space);
            assert!(!h.session().is_playing());
            assert_eq!(h.session().project(), &before);
            assert!(h.studio.pending.is_none());
            named_key(&mut h, peel_ui::NamedKey::Escape, peel_ui::KeyCode::Escape);
            assert!(h.studio.template_dialog.is_none());
            assert!(!dir.exists(), "cancel writes nothing");
        }

        #[test]
        fn a_template_starts_an_independent_untitled_project() {
            let mut h = Harness::new();
            let dir = library(&mut h, "start");
            let source = h.session().project().clone();
            h.studio.save_template("Beat").unwrap();
            let library_files = files(&dir);

            // Unsaved work asks first; Cancel keeps it.
            edit(&mut h);
            let id = h.session().project().id;
            {
                let s = slot(&h, "Beat");
                menu(&mut h, Command::UserTemplate(s));
            }
            assert!(matches!(h.studio.pending, Some(Change::UserTemplate(_))));
            h.frame();
            h.click(W::new("save-prompt-cancel"));
            assert_eq!(h.session().project().id, id);
            assert_eq!(h.session().project().meta.title, "Edited");

            // Don't save: a new project from the template.
            {
                let s = slot(&h, "Beat");
                menu(&mut h, Command::UserTemplate(s));
            }
            h.frame();
            h.click(W::new("save-prompt-discard"));
            let p = h.session().project();
            assert_ne!(p.id, id);
            assert_ne!(p.id, source.id);
            assert_eq!(p.meta.title, "Untitled");
            assert_eq!(p.channels, source.channels, "instruments and routing");
            assert_eq!(p.patterns, source.patterns);
            assert_eq!(p.mixer, source.mixer);
            assert_eq!(p.arrangements, source.arrangements);
            assert!(h.session().path.is_none());
            assert!(!h.session().doc.is_dirty());
            assert!(h.session().doc.undo_label().is_none());
            assert!(!h.studio.welcome);

            // Save asks for a new file (tests answer Cancel); the template
            // is never written.
            edit(&mut h);
            assert!(!h.studio.save());
            assert!(h.session().path.is_none());
            assert_eq!(files(&dir), library_files);
            let _ = std::fs::remove_dir_all(dir);
        }

        #[test]
        fn the_catalog_survives_restarts_and_keeps_its_ids() {
            let mut h = Harness::new();
            let dir = library(&mut h, "restart");
            h.studio.save_template("Zed").unwrap();
            let zed = slot(&h, "Zed");
            h.studio.save_template("Alpha").unwrap();
            assert_eq!(slot(&h, "Zed"), zed, "a new template does not move ids");
            let names: Vec<_> = h
                .studio
                .templates
                .entries()
                .map(|(_, e)| e.name.clone())
                .collect();
            assert_eq!(names, ["Alpha", "Zed"]);

            // A later run finds both.
            let mut again = Harness::new();
            again.studio.templates = Library::open(dir.clone());
            assert_eq!(again.studio.templates.len(), 2);

            // A template removed behind the app's back keeps its id empty:
            // its command reports it and changes nothing.
            std::fs::remove_file(dir.join("Zed.peelproj")).unwrap();
            let id = h.session().project().id;
            menu(&mut h, Command::UserTemplate(zed));
            assert_eq!(h.session().project().id, id);
            assert!(h.session().notice().is_some_and(|n| n.error));
            h.studio.templates.refresh();
            assert!(h.studio.templates.get(zed).is_none());
            h.studio.save_template("Beta").unwrap();
            assert_ne!(slot(&h, "Beta"), zed, "an empty slot is not reused early");
            let _ = std::fs::remove_dir_all(dir);
        }

        #[test]
        fn a_damaged_template_keeps_the_current_project() {
            let mut h = Harness::new();
            let dir = library(&mut h, "damaged");
            h.studio.save_template("Broken").unwrap();
            std::fs::remove_dir_all(dir.join("Broken.peeldata").join("objects")).unwrap();
            edit(&mut h);
            let before = h.session().project().clone();
            {
                let s = slot(&h, "Broken");
                menu(&mut h, Command::UserTemplate(s));
            }
            h.frame();
            h.click(W::new("save-prompt-discard"));
            assert_eq!(h.session().project(), &before);
            assert!(h.session().doc.is_dirty());
            assert!(
                h.session()
                    .notice()
                    .is_some_and(|n| n.error && n.text.starts_with("Could not open template"))
            );
            let _ = std::fs::remove_dir_all(dir);
        }

        #[test]
        fn a_template_missing_its_audio_keeps_the_current_project() {
            let mut h = Harness::new();
            let dir = library(&mut h, "no-audio");
            // A saved project with a managed sample on its first channel.
            let song = dir.with_extension("song").join("Song.peelproj");
            std::fs::create_dir_all(song.parent().unwrap()).unwrap();
            let wav = song.with_file_name("hit.wav");
            std::fs::write(&wav, vec![3u8; 2048]).unwrap();
            let asset = peel_project::import_asset(&song, &wav).unwrap();
            h.studio.session.doc.edit("Add sample", |p| {
                p.channels[0].device.sample = Some(asset.id);
                p.assets.push(asset);
            });
            h.studio.session.save(Some(song.clone())).unwrap();
            h.studio.save_template("Hits").unwrap();
            // The template's own copy of the sample goes missing.
            std::fs::remove_dir_all(dir.join("Hits.peeldata").join("media")).unwrap();

            edit(&mut h);
            let before = h.session().project().clone();
            let undo = h.session().doc.undo_label().map(str::to_string);
            {
                let s = slot(&h, "Hits");
                menu(&mut h, Command::UserTemplate(s));
            }
            h.frame();
            h.click(W::new("save-prompt-discard"));
            assert_eq!(h.session().project(), &before, "same project and id");
            assert_eq!(h.session().path.as_deref(), Some(song.as_path()));
            assert!(h.session().doc.is_dirty());
            assert_eq!(h.session().doc.undo_label().map(str::to_string), undo);
            let notice = h.session().notice().expect("a notice").clone();
            assert!(notice.error);
            assert!(
                notice.text.starts_with(
                    "Could not open template: This template is missing audio: hit.wav"
                ),
                "{}",
                notice.text
            );
            let _ = std::fs::remove_dir_all(dir);
            let _ = std::fs::remove_dir_all(song.parent().unwrap());
        }

        #[test]
        fn a_buffered_take_joins_the_project_and_the_template() {
            let mut h = Harness::new();
            let dir = library(&mut h, "take");
            let ch = h.session().project().channels[0].id;
            h.studio.ws.selected_channel = Some(ch);
            let pid = h.session().selected_pattern();
            let count = |p: &peel_document::Project| p.pattern(pid).unwrap().notes_for(ch).count();
            let before = count(h.session().project());
            h.studio.session.set_mode(PlayMode::Pattern(pid));
            h.studio.recorder.armed = true;
            h.studio.session.play();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while h.session().position() <= 0.05 {
                assert!(
                    std::time::Instant::now() < deadline,
                    "transport never started"
                );
                std::thread::sleep(std::time::Duration::from_millis(2));
                h.frame();
            }
            h.studio.session.live_note(ch, 62, 0.8, true);
            std::thread::sleep(std::time::Duration::from_millis(30));
            h.frame();
            h.studio.session.live_note(ch, 62, 0.0, false);
            h.frame();
            let path = h.studio.save_template("Take").unwrap();
            assert!(!h.studio.recorder.armed);
            assert!(
                count(h.session().project()) > before,
                "the take is in the project"
            );
            let stored = peel_project::load_template(&path).unwrap().project;
            assert_eq!(count(&stored), count(h.session().project()));
            let _ = std::fs::remove_dir_all(dir);
        }

        #[test]
        fn the_start_screen_lists_many_templates_in_a_small_window() {
            let mut h = Harness::new();
            let dir = library(&mut h, "welcome");
            h.size = vec2(1200.0, 720.0);
            h.studio.welcome = true;
            h.frame();
            assert!(
                h.ui.widget_rect(W::new("welcome-my-templates")).is_none(),
                "nothing to show yet"
            );
            for i in 0..40 {
                h.studio.save_template(&format!("Setup {i:02}")).unwrap();
            }
            h.frame();
            let panel = h.rect(W::new("welcome-panel"));
            for (i, _) in crate::project::styles() {
                let r = h.rect(W::new(("welcome-template", i)));
                assert!(r.bottom() <= panel.bottom(), "template {i} overflows");
            }
            let mine = h.rect(W::new("welcome-my-templates"));
            let demo = h.rect(W::new("welcome-demo"));
            let toggle = h.rect(W::new("welcome-startup"));
            assert!(panel.contains(mine.center()) && mine.bottom() <= toggle.y);
            assert!(
                panel.contains(demo.center()) && demo.x > mine.right(),
                "demo songs have their own column"
            );

            h.click(W::new("welcome-my-templates"));
            let list = h.ui.popup_rect().expect("list open");
            let screen = h.ui.screen();
            assert!(list.y >= screen.y && list.bottom() <= screen.bottom());
            assert!(list.h <= 8.0 * 30.0 + 12.0, "scrolls instead of growing");
            let first = slot(&h, "Setup 00");
            let last = slot(&h, "Setup 39");
            assert!(
                h.ui.widget_rect(W::new(("welcome-user-template", last)))
                    .is_none()
            );
            // Scrolling brings the last into view.
            h.move_to(list.center());
            for _ in 0..20 {
                h.ui.input.scroll = vec2(0.0, -200.0);
                h.frame();
            }
            let r = h.rect(W::new(("welcome-user-template", last)));
            assert!(r.bottom() <= list.bottom() + 0.5);
            // Escape closes the list, not the start screen.
            named_key(&mut h, peel_ui::NamedKey::Escape, peel_ui::KeyCode::Escape);
            assert!(!h.ui.any_popup());
            assert!(h.studio.welcome);

            h.click(W::new("welcome-my-templates"));
            h.click(W::new(("welcome-user-template", first)));
            assert!(!h.studio.welcome);
            assert_eq!(h.session().project().meta.title, "Untitled");
            assert!(h.session().path.is_none());
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

#[test]
fn a_take_stack_clicks_as_its_shown_take_and_its_menu_picks_another() {
    let mut h = Harness::new();
    h.studio.ws.playlist.fit = 0;
    let lane = h.session().project().arrangement().tracks[0].id;
    let track = h.session().project().mixer.master().id;
    let (asset, group) = (peel_document::Id::new(), peel_document::Id::new());
    let takes: Vec<peel_document::Clip> = (1..=3u32)
        .map(|n| {
            let mut content = ClipContent::audio(asset, track);
            if let ClipContent::Audio { take, .. } = &mut content {
                *take = Some(peel_document::Take {
                    group,
                    number: n,
                    active: n == 3,
                    comp: None,
                });
            }
            peel_document::Clip {
                id: peel_document::Id::new(),
                track: lane,
                start: Time::beats(40),
                length: Time::beats(4),
                offset: Time::beats(4 * (n as i64 - 1)),
                muted: n != 3,
                content,
            }
        })
        .collect();
    let ids: Vec<_> = takes.iter().map(|c| c.id).collect();
    h.studio
        .session
        .doc
        .edit("Takes", |p| p.arrangement_mut().clips.extend(takes.clone()));
    h.studio.ws.playlist.scroll_beats = 36.0;
    h.frames(2);
    // A click lands on the shown take only.
    clip_menu(&mut h, &takes[2]);
    assert_eq!(
        h.studio.ws.playlist.selection,
        [ids[2]].into_iter().collect()
    );
    // Edit audio, Edit pitch, Reverse, a separator, then Take 1..3.
    h.click(W::new("pl-clip-menu").with(("item", 4usize)));
    let arr = h.session().project().arrangement();
    let take1 = arr.clips.iter().find(|c| c.id == ids[0]).unwrap();
    assert_eq!(take1.content.take().map(|t| t.active), Some(true));
    assert!(!take1.muted);
    assert!(arr.clips.iter().find(|c| c.id == ids[2]).unwrap().muted);
    assert_eq!(h.session().doc.undo_label(), Some("Pick take 1"));
    assert_eq!(
        h.studio.ws.playlist.selection,
        [ids[0]].into_iter().collect()
    );
    h.frames(1);
}

#[test]
fn the_pitch_editor_retunes_a_dragged_note() {
    let mut h = Harness::new();
    h.studio.ws.playlist.fit = 0;
    let dir = temp_scripts_dir("pitch");
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("voice.wav");
    let x: Vec<f32> = (0..48_000)
        .map(|i| {
            let t = i as f64 / 48_000.0;
            (1..=10)
                .map(|k| 0.2 / k as f64 * (std::f64::consts::TAU * 220.0 * k as f64 * t).sin())
                .sum::<f64>() as f32
        })
        .collect();
    peel_media::write_wav(&wav, &[&x], 48_000, peel_media::WavFormat::FLOAT32).unwrap();
    let lane = h.session().project().arrangement().tracks[0].id;
    let id = h
        .studio
        .session
        .add_audio_clip(lane, Time::beats(40), &wav)
        .unwrap();
    h.studio.ws.playlist.scroll_beats = 36.0;
    h.frames(2);
    let clip = h
        .session()
        .project()
        .arrangement()
        .clips
        .iter()
        .find(|c| c.id == id)
        .cloned()
        .unwrap();
    clip_menu(&mut h, &clip);
    h.click(W::new("pl-clip-menu").with(("item", 1usize)));
    assert_eq!(h.studio.ws.pitch.clip, Some(id));

    // The notes arrive from a background analysis.
    let note = W::new(("pe-note", id, 0usize));
    let t0 = std::time::Instant::now();
    while h.ui.widget_rect(note).is_none() {
        assert!(t0.elapsed().as_secs() < 10, "no notes shown");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame();
    }
    let r = h.rect(note);
    let row_h = r.h / 0.84;
    h.drag(r.center(), r.center() - vec2(0.0, 2.0 * row_h), 6);
    let edits = h
        .session()
        .project()
        .arrangement()
        .clips
        .iter()
        .find(|c| c.id == id)
        .unwrap()
        .content
        .pitch_edits()
        .to_vec();
    assert_eq!(edits.len(), 1, "{edits:?}");
    assert!(
        ((edits[0].centre + edits[0].shift) - 59.0).abs() < 1e-3,
        "{edits:?}"
    );
    assert_eq!(h.session().doc.undo_label(), Some("Move note"));

    named_key(&mut h, peel_ui::NamedKey::Escape, peel_ui::KeyCode::Escape);
    assert!(!h.studio.ws.pitch.is_open());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_comp_editor_swipes_a_take_into_a_range() {
    let mut h = Harness::new();
    h.studio.ws.playlist.fit = 0;
    let lane = h.session().project().arrangement().tracks[0].id;
    let track = h.session().project().mixer.master().id;
    let (asset, group) = (peel_document::Id::new(), peel_document::Id::new());
    let takes: Vec<peel_document::Clip> = (1..=3u32)
        .map(|n| {
            let mut content = ClipContent::audio(asset, track);
            if let ClipContent::Audio { take, .. } = &mut content {
                *take = Some(peel_document::Take {
                    group,
                    number: n,
                    active: n == 3,
                    comp: None,
                });
            }
            peel_document::Clip {
                id: peel_document::Id::new(),
                track: lane,
                start: Time::beats(40),
                length: Time::beats(4),
                offset: Time::beats(4 * (n as i64 - 1)),
                muted: n != 3,
                content,
            }
        })
        .collect();
    h.studio
        .session
        .doc
        .edit("Takes", |p| p.arrangement_mut().clips.extend(takes.clone()));
    h.studio.ws.playlist.scroll_beats = 36.0;
    h.frames(2);
    clip_menu(&mut h, &takes[2]);
    // Edit audio, Edit pitch, Reverse, a separator, Take 1..3, then Comp
    // takes.
    h.click(W::new("pl-clip-menu").with(("item", 7usize)));
    assert_eq!(h.studio.ws.comp.clip, Some(takes[2].id));
    h.frames(1);
    let row = h.rect(W::new(("comp-row", takes[2].id, 1u32)));
    let x = |b: f32| row.x + (b - 40.0) / 4.0 * row.w;
    h.drag(
        vec2(x(41.0), row.center().y),
        vec2(x(43.0), row.center().y),
        5,
    );
    assert_eq!(h.session().doc.undo_label(), Some("Comp take 1"));
    let arr = h.session().project().arrangement();
    let hidden = arr.hidden_takes();
    let mut playing: Vec<(f64, u32)> = arr
        .clips
        .iter()
        .filter(|c| c.content.take().is_some() && !hidden.contains(&c.id))
        .map(|c| (c.start.as_f64(), c.content.take().unwrap().number))
        .collect();
    playing.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(playing, vec![(40.0, 3), (41.0, 1), (43.0, 3)]);
    // Clicking a segment that already plays changes nothing and adds no
    // undo step.
    let rev = h.session().doc.revision();
    h.click_at(vec2(x(41.5), row.center().y));
    assert_eq!(h.session().doc.revision(), rev);
    // Space plays from inside the sheet.
    named_key(&mut h, peel_ui::NamedKey::Space, peel_ui::KeyCode::Space);
    assert!(h.session().is_playing());
    named_key(&mut h, peel_ui::NamedKey::Space, peel_ui::KeyCode::Space);
    // Solo plays one take across the comp without editing it.
    let rev = h.session().doc.revision();
    h.click(W::new(("comp-solo", takes[2].id, 2u32)));
    assert_eq!(h.session().take_audition(), Some((takes[2].id, 2)));
    assert_eq!(h.session().doc.revision(), rev);
    h.click(W::new(("comp-solo", takes[2].id, 2u32)));
    assert_eq!(h.session().take_audition(), None);
    h.click(W::new(("comp-solo", takes[2].id, 1u32)));
    named_key(&mut h, peel_ui::NamedKey::Escape, peel_ui::KeyCode::Escape);
    assert!(!h.studio.ws.comp.is_open());
    h.frame();
    assert_eq!(h.session().take_audition(), None, "closing ends the solo");
}

#[test]
fn a_perform_slot_menu_sets_gate_and_follow_and_a_gate_plays_while_held() {
    let mut h = Harness::new();
    h.click(W::new(("dock-tab", "Perform")));
    h.frame();
    let slots = h.session().performance_slots();
    let (lane, beat) = (slots[0].0, slots[0].1[0].clip);
    let cell = h.rect(W::new(("perform-slot", beat))).center();
    let open_menu = |h: &mut Harness| {
        h.move_to(cell);
        h.move_to(cell);
        h.press(1);
        h.release(1);
        h.frame();
    };
    let menu = W::new(("perform-slot-menu", beat));
    // Launch heading, Trigger, Gate, One shot, separator, Follow heading,
    // None, Next ...
    open_menu(&mut h);
    h.click(menu.with(("item", 7usize)));
    let slot = h.session().performance_slots()[0].1[0].clone();
    assert_eq!(
        slot.follow,
        Some(peel_document::Follow {
            after_bars: 4,
            action: peel_document::FollowAction::Next
        })
    );
    open_menu(&mut h);
    h.click(menu.with(("item", 2usize)));
    let slot = h.session().performance_slots()[0].1[0].clone();
    assert_eq!(slot.mode, peel_document::LaunchMode::Gate);
    assert!(slot.follow.is_some(), "the follow action is kept");

    // Holding the gate launches; letting go stops it within a beat.
    h.move_to(cell);
    h.press(0);
    assert!(h.session().performing());
    let state = h.session().slot_state(lane, beat);
    assert!(matches!(
        state,
        peel_session::SlotState::Playing | peel_session::SlotState::Queued
    ));
    h.release(0);
    h.frame();
    assert_ne!(
        h.session().slot_state(lane, beat),
        peel_session::SlotState::Playing
    );
}

#[test]
fn a_scene_learns_a_pad_from_its_menu_and_escape_cancels_learning() {
    let mut h = Harness::new();
    h.click(W::new(("dock-tab", "Perform")));
    h.frame();
    let cell = h.rect(W::new(("perform-scene", 0usize))).center();
    h.move_to(cell);
    h.move_to(cell);
    h.press(1);
    h.release(1);
    h.frame();
    h.click(W::new(("perform-scene-menu", 0usize)).with(("item", 0usize)));
    let target = peel_document::PadTarget::Scene { index: 0 };
    assert_eq!(h.session().pad_learning(), Some(target));
    named_key(&mut h, peel_ui::NamedKey::Escape, peel_ui::KeyCode::Escape);
    assert_eq!(h.session().pad_learning(), None);
    // Learn again and send a note: the scene gets it.
    h.studio.session.learn_pad(target);
    h.studio
        .session
        .handle_midi_event(peel_session::MidiEvent::NoteOn {
            channel: 0,
            key: 48,
            velocity: 90,
        });
    h.frame();
    assert_eq!(
        h.session().project().arrangement().pad_for(target),
        Some(peel_document::PadNote {
            channel: 0,
            key: 48
        })
    );
}

#[test]
fn the_audio_editor_silences_a_dragged_selection() {
    let mut h = Harness::new();
    h.studio.ws.playlist.fit = 0;
    let dir = temp_scripts_dir("sample-edit");
    std::fs::create_dir_all(&dir).unwrap();
    // Edits go to the scratch folder, never the user's recordings.
    h.studio.session.set_recordings_dir(Some(dir.join("edits")));
    let wav = dir.join("tone.wav");
    let x: Vec<f32> = (0..48_000)
        .map(|i| 0.4 * (std::f32::consts::TAU * 220.0 * i as f32 / 48_000.0).sin())
        .collect();
    peel_media::write_wav(&wav, &[&x], 48_000, peel_media::WavFormat::FLOAT32).unwrap();
    let lane = h.session().project().arrangement().tracks[0].id;
    let id = h
        .studio
        .session
        .add_audio_clip(lane, Time::beats(40), &wav)
        .unwrap();
    h.studio.ws.playlist.scroll_beats = 36.0;
    h.frames(2);
    let clip = h
        .session()
        .project()
        .arrangement()
        .clips
        .iter()
        .find(|c| c.id == id)
        .cloned()
        .unwrap();
    let old = match clip.content {
        peel_document::ClipContent::Audio { asset, .. } => asset,
        _ => unreachable!(),
    };
    clip_menu(&mut h, &clip);
    h.click(W::new("pl-clip-menu").with(("item", 0usize)));
    assert_eq!(h.studio.ws.sample.clip, Some(id));
    // Wait for the waveform, then select the middle of the file.
    let t0 = std::time::Instant::now();
    while h.session().audio_peaks(old).is_none() {
        assert!(t0.elapsed().as_secs() < 10, "audio never loaded");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame();
    }
    let plot = h.rect(W::new(("sample-plot", id)));
    let y = plot.center().y;
    h.drag(
        vec2(plot.x + plot.w * 0.25, y),
        vec2(plot.x + plot.w * 0.5, y),
        6,
    );
    let (a, b) = h.studio.ws.sample.selection.expect("a selection");
    assert!((a - 0.25).abs() < 0.02 && (b - 0.5).abs() < 0.02, "{a} {b}");
    // A double-click selects the clip's part, and it survives the frames
    // after the second press while the button is still down.
    let c = vec2(plot.x + plot.w * 0.7, y);
    h.move_to(c);
    h.move_to(c);
    h.press(0);
    h.release(0);
    h.ui.input.double_clicked = true;
    h.press(0);
    h.frames(3);
    h.release(0);
    h.frames(2);
    let whole = h.studio.ws.sample.selection.expect("the clip's part");
    assert!(whole.0 < 0.01 && whole.1 > 0.99, "{whole:?}");
    h.drag(
        vec2(plot.x + plot.w * 0.25, y),
        vec2(plot.x + plot.w * 0.5, y),
        6,
    );
    // Cmd+wheel zooms in around the pointer; Fit shows the whole file.
    h.move_to(vec2(plot.x + plot.w * 0.5, y));
    h.ui.input.modifiers = peel_ui::Modifiers {
        logo: cfg!(target_os = "macos"),
        ctrl: !cfg!(target_os = "macos"),
        ..Default::default()
    };
    h.ui.input.scroll = vec2(0.0, 120.0);
    h.frame();
    h.ui.input.modifiers = Default::default();
    let (v0, v1) = h.studio.ws.sample.view.expect("zoomed in");
    assert!(v1 - v0 < 0.9 && v0 < 0.5 && v1 > 0.5, "{v0} {v1}");
    h.click(W::new(("sample-fit", id)));
    assert_eq!(h.studio.ws.sample.view, None);
    // Play auditions the selection until it is stopped.
    h.click(W::new(("sample-play", id)));
    h.frame();
    assert!(h.studio.ws.sample.audition.is_some(), "auditioning");
    h.click(W::new(("sample-play", id)));
    assert!(h.studio.ws.sample.audition.is_none(), "stopped");
    h.click(W::new(("sample-edit", 5usize)));
    assert!(h.session().audio_edit_busy(), "Silence started");
    let t0 = std::time::Instant::now();
    while h.session().audio_edit_busy() {
        assert!(t0.elapsed().as_secs() < 10, "edit never finished");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame();
    }
    assert_eq!(h.session().doc.undo_label(), Some("Silence"));
    let new = match h
        .session()
        .project()
        .arrangement()
        .clips
        .iter()
        .find(|c| c.id == id)
        .unwrap()
        .content
    {
        peel_document::ClipContent::Audio { asset, .. } => asset,
        _ => unreachable!(),
    };
    assert_ne!(new, old);
    // The editor stays open on the clip, now showing the new file.
    h.frame();
    assert_eq!(h.studio.ws.sample.clip, Some(id));
    // Delete removes a selection and the clip closes up; selected notes
    // in the piano roll behind the sheet are left alone.
    let (pid, channel) = h
        .session()
        .project()
        .patterns
        .iter()
        .find_map(|p| p.notes.first().map(|n| (p.id, n.channel)))
        .expect("a pattern with notes");
    h.studio.session.select_pattern(pid);
    h.studio.ws.selected_channel = Some(channel);
    h.studio.ws.dock = crate::workspace::DockTab::PianoRoll;
    h.frame();
    let notes_before = h.session().project().pattern(pid).map(|p| p.notes.len());
    if let Some(p) = h.session().project().pattern(pid) {
        h.studio.ws.roll.selection = p.notes_for(channel).map(|n| n.id).collect();
    }
    assert!(!h.studio.ws.roll.selection.is_empty(), "notes to protect");
    let length = |h: &Harness| {
        h.session()
            .project()
            .arrangement()
            .clips
            .iter()
            .find(|c| c.id == id)
            .unwrap()
            .length
    };
    let before = length(&h);
    h.drag(
        vec2(plot.x + plot.w * 0.6, y),
        vec2(plot.x + plot.w * 0.8, y),
        6,
    );
    assert!(h.studio.ws.sample.selection.is_some());
    named_key(&mut h, peel_ui::NamedKey::Delete, peel_ui::KeyCode::Delete);
    assert!(h.session().audio_edit_busy(), "Delete started");
    assert_eq!(
        h.studio.ws.sample.selection, None,
        "the selection went with it"
    );
    let t0 = std::time::Instant::now();
    while h.session().audio_edit_busy() {
        assert!(t0.elapsed().as_secs() < 10, "delete never finished");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame();
    }
    assert_eq!(h.session().doc.undo_label(), Some("Delete audio"));
    assert_eq!(
        h.session().project().pattern(pid).map(|p| p.notes.len()),
        notes_before,
        "the notes behind the sheet stay"
    );
    assert!(length(&h) < before, "shorter by the cut");
    assert!(
        h.session()
            .project()
            .arrangement()
            .clips
            .iter()
            .any(|c| c.id == id),
        "the clip itself stays"
    );
    // Copy a selection, click to place the cursor, and paste it in there:
    // the clip grows by the copy. The piano roll behind keeps its notes.
    h.drag(
        vec2(plot.x + plot.w * 0.1, y),
        vec2(plot.x + plot.w * 0.2, y),
        6,
    );
    command_key(&mut h, "c", peel_ui::KeyCode::KeyC);
    let copied = h.session().audio_clipboard_seconds().expect("copied");
    assert!(copied > 0.05, "{copied}");
    h.click_at(vec2(plot.x + plot.w * 0.3, y));
    assert!(h.studio.ws.sample.selection.is_none());
    assert!(
        h.studio.ws.sample.cursor.is_some(),
        "a click places the cursor"
    );
    let before = length(&h);
    command_key(&mut h, "v", peel_ui::KeyCode::KeyV);
    assert!(h.session().audio_edit_busy(), "Paste started");
    let t0 = std::time::Instant::now();
    while h.session().audio_edit_busy() {
        assert!(t0.elapsed().as_secs() < 10, "paste never finished");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame();
    }
    assert_eq!(h.session().doc.undo_label(), Some("Paste audio"));
    assert!(length(&h) > before, "longer by the copy");
    // Cmd+X copies and deletes; the Paste button puts it back over a
    // selection, and the Copy button copies.
    h.drag(
        vec2(plot.x + plot.w * 0.4, y),
        vec2(plot.x + plot.w * 0.5, y),
        6,
    );
    let before = length(&h);
    command_key(&mut h, "x", peel_ui::KeyCode::KeyX);
    assert!(h.session().audio_edit_busy(), "Cut started");
    let t0 = std::time::Instant::now();
    while h.session().audio_edit_busy() {
        assert!(t0.elapsed().as_secs() < 10, "cut never finished");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame();
    }
    assert_eq!(h.session().doc.undo_label(), Some("Delete audio"));
    assert!(length(&h) < before, "the cut is gone");
    let cut_len = h.session().audio_clipboard_seconds().unwrap();
    assert!(
        (cut_len - copied).abs() > 1e-3,
        "the cut is what was copied"
    );
    h.drag(
        vec2(plot.x + plot.w * 0.6, y),
        vec2(plot.x + plot.w * 0.7, y),
        6,
    );
    h.click(W::new(("sample-clip", 1)));
    assert!(h.session().audio_edit_busy(), "the Paste button pastes");
    let t0 = std::time::Instant::now();
    while h.session().audio_edit_busy() {
        assert!(t0.elapsed().as_secs() < 10, "paste never finished");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame();
    }
    assert_eq!(h.session().doc.undo_label(), Some("Paste audio"));
    h.drag(
        vec2(plot.x + plot.w * 0.1, y),
        vec2(plot.x + plot.w * 0.15, y),
        6,
    );
    h.click(W::new(("sample-clip", 0)));
    let again = h.session().audio_clipboard_seconds().unwrap();
    assert!((again - cut_len).abs() > 1e-3, "the Copy button copies");
    assert_eq!(
        h.session().project().pattern(pid).map(|p| p.notes.len()),
        notes_before,
        "the piano roll did not paste"
    );
    named_key(&mut h, peel_ui::NamedKey::Escape, peel_ui::KeyCode::Escape);
    assert!(!h.studio.ws.sample.is_open());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_inspector_waveform_opens_the_audio_editor() {
    let mut h = Harness::new();
    let dir = temp_scripts_dir("inspector-wave");
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("tone.wav");
    peel_media::write_wav(
        &wav,
        &[&vec![0.1f32; 4_800]],
        48_000,
        peel_media::WavFormat::FLOAT32,
    )
    .unwrap();
    let lane = h.session().project().arrangement().tracks[0].id;
    let id = h
        .studio
        .session
        .add_audio_clip(lane, Time::beats(40), &wav)
        .unwrap();
    h.studio.ws.focus = Some(crate::workspace::Focus::Clip(id));
    h.frames(2);
    h.click(W::new(("clip-wave", id)));
    assert_eq!(h.studio.ws.sample.clip, Some(id));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_audio_editor_menu_swaps_channels_and_trims_silence() {
    let mut h = Harness::new();
    let dir = temp_scripts_dir("sample-more");
    std::fs::create_dir_all(&dir).unwrap();
    h.studio.session.set_recordings_dir(Some(dir.join("edits")));
    // Stereo, a quarter second of silence at each end.
    let wav = dir.join("stereo.wav");
    let sound = |v: f32| -> Vec<f32> {
        (0..48_000)
            .map(|i| {
                if (12_000..36_000).contains(&i) {
                    v
                } else {
                    0.0
                }
            })
            .collect()
    };
    let (l, r) = (sound(0.2), sound(0.6));
    peel_media::write_wav(&wav, &[&l, &r], 48_000, peel_media::WavFormat::FLOAT32).unwrap();
    let lane = h.session().project().arrangement().tracks[0].id;
    let id = h
        .studio
        .session
        .add_audio_clip(lane, Time::beats(40), &wav)
        .unwrap();
    let asset_of = |h: &Harness| match h
        .session()
        .project()
        .arrangement()
        .clips
        .iter()
        .find(|c| c.id == id)
        .unwrap()
        .content
    {
        peel_document::ClipContent::Audio { asset, .. } => asset,
        _ => unreachable!(),
    };
    let t0 = std::time::Instant::now();
    while h.session().sample(asset_of(&h)).is_none() {
        assert!(t0.elapsed().as_secs() < 10, "audio never loaded");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame();
    }
    crate::sample_editor::open(&mut h.studio.ws, id);
    h.frames(2);
    let finish = |h: &mut Harness| {
        let t0 = std::time::Instant::now();
        while h.session().audio_edit_busy() {
            assert!(t0.elapsed().as_secs() < 10, "edit never finished");
            std::thread::sleep(std::time::Duration::from_millis(5));
            h.frame();
        }
    };
    let menu = W::new(("sample-more-menu", id));
    let regions = W::new(("sample-regions-menu", id));
    // Reverse and Mix to mono on an off-centre stretch (the file is
    // symmetric), each undone again.
    h.studio.ws.sample.selection = Some((0.2, 0.5));
    for (item, label) in [(0usize, "Reverse audio"), (2, "Mix to mono")] {
        h.click(W::new(("sample-more", id)));
        h.click(menu.with(("item", item)));
        finish(&mut h);
        assert_eq!(h.session().doc.undo_label(), Some(label));
        h.studio.session.doc.undo();
        h.frame();
    }
    h.studio.ws.sample.selection = None;
    h.click(W::new(("sample-more", id)));
    h.click(menu.with(("item", 1usize)));
    finish(&mut h);
    assert_eq!(h.session().doc.undo_label(), Some("Swap channels"));
    let t0 = std::time::Instant::now();
    while h.session().sample(asset_of(&h)).is_none() {
        assert!(t0.elapsed().as_secs() < 10, "new audio never loaded");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame();
    }
    let buf = h.session().sample(asset_of(&h)).unwrap();
    assert!(
        (buf.channels[0][24_000] - 0.6).abs() < 1e-6,
        "left is the old right"
    );

    let before = h
        .session()
        .project()
        .arrangement()
        .clips
        .iter()
        .find(|c| c.id == id)
        .unwrap()
        .clone();
    h.click(W::new(("sample-more", id)));
    h.click(menu.with(("item", 4usize)));
    finish(&mut h);
    assert_eq!(h.session().doc.undo_label(), Some("Crop audio"));
    let after = h
        .session()
        .project()
        .arrangement()
        .clips
        .iter()
        .find(|c| c.id == id)
        .unwrap()
        .clone();
    // The half second of sound stays where it played.
    let tempo = peel_time::TempoMap::from_segments(&h.session().project().tempo);
    let s0 = tempo.beat_to_seconds(before.start.as_f64());
    let sec = |t: Time| tempo.beat_to_seconds(t.as_f64()) - s0;
    assert!(
        (sec(after.start) - 0.25).abs() < 1e-6,
        "{}",
        sec(after.start)
    );
    assert!(
        (sec(after.end()) - 0.75).abs() < 1e-6,
        "{}",
        sec(after.end())
    );
    // A selection becomes a clip of its own on the same lane.
    let clips = h.session().project().arrangement().clips.len();
    h.studio.ws.sample.selection = Some((0.1, 0.2));
    h.click(W::new(("sample-more", id)));
    h.click(menu.with(("item", 6usize)));
    assert_eq!(h.session().project().arrangement().clips.len(), clips + 1);
    assert_eq!(
        h.session().doc.undo_label(),
        Some("New clip from selection")
    );

    // M adds a marker at the cursor, or a region over a selection.
    let press_m = |h: &mut Harness| {
        h.ui.input.keys.push(peel_ui::input::KeyPress {
            key: peel_ui::Key::Character("m".into()),
            code: Some(peel_ui::KeyCode::KeyM),
            repeat: false,
            modifiers: peel_ui::Modifiers::default(),
            consumed: false,
        });
        h.frame();
    };
    let marks = |h: &Harness| {
        h.session()
            .project()
            .asset(asset_of(h))
            .map(|a| a.markers.clone())
            .unwrap_or_default()
    };
    h.studio.ws.sample.selection = None;
    h.studio.ws.sample.cursor = Some(0.1);
    press_m(&mut h);
    assert_eq!(h.session().doc.undo_label(), Some("Add marker"));
    h.studio.ws.sample.selection = Some((0.2, 0.3));
    press_m(&mut h);
    assert_eq!(h.session().doc.undo_label(), Some("Add region"));
    let m = marks(&h);
    assert_eq!(m.len(), 2);
    let region = m.iter().find(|m| m.end.is_some()).unwrap().clone();
    // Clicking the region in the marker lane selects it.
    h.studio.ws.sample.selection = None;
    h.frame();
    h.click(W::new(("sample-mark", region.id)));
    assert_eq!(
        h.studio.ws.sample.selection,
        Some((region.start, region.end.unwrap()))
    );
    // A click makes no undo step, even an unsteady one held a while, on
    // the region or off centre on its edge.
    assert_eq!(h.session().doc.undo_label(), Some("Add region"));
    let before = marks(&h);
    let body = h.rect(W::new(("sample-mark", region.id))).center();
    let edge = h
        .rect(W::new(("sample-mark-edge", region.id, 1u8)))
        .center();
    for (at, selects) in [(body, true), (edge + vec2(3.0, 0.0), false)] {
        h.studio.ws.sample.selection = None;
        h.move_to(at);
        h.move_to(at);
        h.press(0);
        h.frame();
        h.move_to(at + vec2(1.0, 0.0));
        h.frame();
        h.release(0);
        h.frame();
        assert_eq!(h.session().doc.undo_label(), Some("Add region"));
        assert_eq!(marks(&h), before, "nothing moved");
        if selects {
            assert_eq!(
                h.studio.ws.sample.selection,
                Some((region.start, region.end.unwrap())),
                "the click on the region still selects it"
            );
        }
    }
    h.studio.ws.sample.selection = None;
    // Dragging the region's end edge moves it.
    let edge = h
        .rect(W::new(("sample-mark-edge", region.id, 1u8)))
        .center();
    h.drag(edge, edge + vec2(40.0, 0.0), 4);
    h.frame();
    assert_eq!(h.session().doc.undo_label(), Some("Move region"));
    let moved = marks(&h).into_iter().find(|m| m.id == region.id).unwrap();
    assert_eq!(moved.start, region.start);
    assert!(moved.end.unwrap() > region.end.unwrap() + 0.01, "{moved:?}");
    // Dragged whole, it keeps its length.
    let body = h.rect(W::new(("sample-mark", region.id))).center();
    h.drag(body, body - vec2(30.0, 0.0), 4);
    h.frame();
    let whole = marks(&h).into_iter().find(|m| m.id == region.id).unwrap();
    assert!(whole.start < moved.start - 0.01, "{whole:?}");
    let len = |m: &peel_document::AudioMarker| m.end.unwrap() - m.start;
    assert!((len(&whole) - len(&moved)).abs() < 1e-9);
    h.studio.session.doc.undo();
    h.studio.session.doc.undo();
    h.frame();
    // Regions to clips.
    let clips = h.session().project().arrangement().clips.len();
    h.click(W::new(("sample-regions", id)));
    h.click(regions.with(("item", 3usize)));
    assert_eq!(h.session().project().arrangement().clips.len(), clips + 1);
    // Regions to samplers: a Sampler channel per region.
    let channels = h.session().project().channels.len();
    h.click(W::new(("sample-regions", id)));
    h.click(regions.with(("item", 4usize)));
    let t0 = std::time::Instant::now();
    while h.session().region_job_busy() {
        assert!(t0.elapsed().as_secs() < 10, "regions never written");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame();
    }
    assert_eq!(h.session().project().channels.len(), channels + 1);
    assert_eq!(h.session().doc.undo_label(), Some("Regions to samplers"));
    // Slices to pattern: the channels and a pattern playing them.
    let patterns = h.session().project().patterns.len();
    h.click(W::new(("sample-regions", id)));
    let channels = h.session().project().channels.len();
    h.click(regions.with(("item", 5usize)));
    assert_eq!(h.session().doc.undo_label(), Some("Regions to pattern"));
    assert_eq!(h.session().project().patterns.len(), patterns + 1);
    // One Sampler in slice mode, not a channel per region.
    let p = h.session().project();
    assert_eq!(p.channels.len(), channels + 1);
    let sliced = p.channels.last().unwrap();
    assert_eq!(sliced.device.params.get("sample.slice"), Some(&1.0));
    // A preset changes the sound but keeps slice mode.
    let dev = sliced.device.id;
    let desc = peel_devices::descriptor("peel.sampler").unwrap();
    let preset = &peel_devices::presets("peel.sampler")[0];
    crate::device_layout::load_preset(&mut h.studio.session, dev, desc, preset);
    let after = peel_session::find_device(h.session().project(), dev).unwrap();
    assert_eq!(after.params.get("sample.slice"), Some(&1.0));
    assert_eq!(
        after.params.get("sample.mode"),
        Some(&1.0),
        "One-Shot loaded"
    );
    // Right-click, Rename: the field takes the new name.
    let point = m.iter().find(|m| m.end.is_none()).unwrap().clone();
    let mark_menu = W::new(("sample-mark-menu", id));
    let right_click = |h: &mut Harness, mark: peel_document::Id| {
        let at = h.rect(W::new(("sample-mark", mark))).center();
        h.move_to(at);
        h.move_to(at);
        h.press(1);
        h.release(1);
        h.frame();
    };
    right_click(&mut h, point.id);
    h.click(mark_menu.with(("item", 0usize)));
    h.ui.input.text = "Verse".into();
    h.frame();
    named_key(&mut h, peel_ui::NamedKey::Enter, peel_ui::KeyCode::Enter);
    h.frame();
    assert!(
        marks(&h)
            .iter()
            .any(|m| m.id == point.id && m.name == "Verse"),
        "{:?}",
        marks(&h)
    );
    // Right-click, Remove.
    right_click(&mut h, point.id);
    h.click(mark_menu.with(("item", 1usize)));
    assert!(marks(&h).iter().all(|m| m.id != point.id), "removed");
    // A region's note, typed: Set note…, then Clear note.
    right_click(&mut h, region.id);
    h.click(mark_menu.with(("item", 3usize)));
    h.ui.input.text = "G2".into();
    h.frame();
    named_key(&mut h, peel_ui::NamedKey::Enter, peel_ui::KeyCode::Enter);
    h.frame();
    let note = |h: &Harness| {
        marks(h)
            .into_iter()
            .find(|m| m.id == region.id)
            .unwrap()
            .pitch
    };
    assert_eq!(note(&h), Some(43.0));
    assert_eq!(h.session().doc.undo_label(), Some("Set note"));
    right_click(&mut h, region.id);
    h.click(mark_menu.with(("item", 4usize)));
    assert_eq!(note(&h), None);
    assert_eq!(h.session().doc.undo_label(), Some("Clear note"));
    // The Regions menu adds a marker at the cursor too.
    h.studio.ws.sample.selection = None;
    h.studio.ws.sample.cursor = Some(0.05);
    let before = marks(&h).len();
    h.click(W::new(("sample-regions", id)));
    h.click(regions.with(("item", 0usize)));
    assert_eq!(h.session().doc.undo_label(), Some("Add marker"));
    assert_eq!(marks(&h).len(), before + 1);
    // Regions to instrument: this file's flat blocks have no pitch, so
    // nothing is added.
    let channels = h.session().project().channels.len();
    h.click(W::new(("sample-regions", id)));
    h.click(regions.with(("item", 6usize)));
    let t0 = std::time::Instant::now();
    while h.session().instrument_busy() {
        assert!(t0.elapsed().as_secs() < 10, "pitches never found");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame();
    }
    assert_eq!(h.session().project().channels.len(), channels);
    assert_eq!(h.session().doc.undo_label(), Some("Add marker"));
    // Export regions writes a file per region to the chosen folder.
    let out = dir.join("exported");
    std::fs::create_dir_all(&out).unwrap();
    crate::dialogs::TEST_FOLDER.with(|f| *f.borrow_mut() = Some(out.clone()));
    h.click(W::new(("sample-regions", id)));
    h.click(regions.with(("item", 7usize)));
    let t0 = std::time::Instant::now();
    while h.session().region_job_busy() {
        assert!(t0.elapsed().as_secs() < 10, "regions never written");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame();
    }
    let regions_now = marks(&h).iter().filter(|m| m.end.is_some()).count();
    let written = std::fs::read_dir(&out).unwrap().count();
    assert!(written > 0);
    assert_eq!(written, regions_now, "a file per region");
    // Slice at transients: the file's one burst becomes a slice.
    h.studio.ws.sample.selection = None;
    h.click(W::new(("sample-regions", id)));
    h.click(regions.with(("item", 1usize)));
    assert_eq!(h.session().doc.undo_label(), Some("Slice at transients"));
    assert!(marks(&h).iter().any(|m| m.name == "Slice 1"));
    // A dragged edge lands on a hit within a few pixels of it; with Alt
    // it goes where the pointer is.
    h.studio.session.doc.undo();
    let asset = asset_of(&h);
    let hit = *h.session().audio_hits(asset).unwrap().last().unwrap();
    let region = h
        .studio
        .session
        .add_audio_marker(asset, hit + 0.05, Some(hit + 0.1))
        .unwrap();
    h.frame();
    let grip = W::new(("sample-mark-edge", region, 0u8));
    let start = |h: &Harness| marks(h).into_iter().find(|m| m.id == region).unwrap().start;
    // Pixels per second, from the two edges' grips.
    let end_x = h.rect(W::new(("sample-mark-edge", region, 1u8))).center().x;
    let from = h.rect(grip).center();
    let px_per_s = (end_x - from.x) / 0.05;
    let near = vec2(from.x - 0.05 * px_per_s + 4.0, from.y);
    h.drag(from, near, 4);
    h.frame();
    assert_eq!(start(&h), hit, "snapped to the hit");
    h.studio.session.doc.undo();
    h.frame();
    h.ui.input.modifiers.alt = true;
    h.drag(from, near, 4);
    h.ui.input.modifiers.alt = false;
    h.frame();
    let free = start(&h);
    assert!(free > hit + 1.0 / f64::from(px_per_s), "{free} vs {hit}");
    // Another region's edge is a snap target too: a second region's start
    // dragged near the first's end joins them exactly.
    let second = h
        .studio
        .session
        .add_audio_marker(asset, hit + 0.15, Some(hit + 0.2))
        .unwrap();
    h.frame();
    let first_end = marks(&h)
        .into_iter()
        .find(|m| m.id == region)
        .unwrap()
        .end
        .unwrap();
    let grip2 = h.rect(W::new(("sample-mark-edge", second, 0u8))).center();
    let target = vec2(grip2.x - (0.05 * f64::from(px_per_s)) as f32 + 3.0, grip2.y);
    h.drag(grip2, target, 4);
    h.frame();
    let s2 = marks(&h)
        .into_iter()
        .find(|m| m.id == second)
        .unwrap()
        .start;
    assert_eq!(s2, first_end, "joined to its neighbour");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dropping_several_files_on_the_rack_offers_one_instrument() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("peel-app-drop-{}", peel_document::Id::new()));
    h.studio.session.set_recordings_dir(Some(dir.clone()));
    let src =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/strings/recorded");
    let files: Vec<_> = [41, 44, 47]
        .iter()
        .map(|r| src.join(format!("bass-pick-{r}-1-1.wav")))
        .collect();
    let channels = h.session().project().channels.len();
    let kick = h.session().project().channels[0].id;
    let at = h.rect(W::new(("step", kick, 2usize))).center();
    h.move_to(at);
    h.ui.input.dropped_files = files.clone();
    h.frame();
    let menu = W::new("rack-drop-menu");
    assert!(h.ui.is_popup_open(menu), "asks what to make");
    assert_eq!(h.session().project().channels.len(), channels);
    h.click(menu.with(("item", 1usize)));
    let t0 = std::time::Instant::now();
    while h.session().instrument_busy() {
        assert!(t0.elapsed().as_secs() < 20, "pitches never found");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame();
    }
    h.frames(2);
    let p = h.session().project();
    assert_eq!(
        p.channels.len(),
        channels + 1,
        "{:?}",
        h.session().notice().map(|n| n.text.clone())
    );
    let ch = p.channels.last().unwrap();
    assert_eq!(h.studio.ws.selected_channel, Some(ch.id), "selected");
    let marks = &p.asset(ch.device.sample.unwrap()).unwrap().markers;
    let pitches: Vec<_> = marks.iter().map(|m| m.pitch.map(f32::round)).collect();
    assert_eq!(pitches, [Some(41.0), Some(44.0), Some(47.0)]);
    // A channel each is still there.
    let n = h.session().project().channels.len();
    h.move_to(at);
    h.ui.input.dropped_files = files;
    h.frame();
    h.click(menu.with(("item", 0usize)));
    assert_eq!(h.session().project().channels.len(), n + 3);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_box_dragged_in_the_spectrum_reduces_that_band() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("peel-spectrum-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    h.studio.session.set_recordings_dir(Some(dir.join("edits")));
    let wav = dir.join("tones.wav");
    let x: Vec<f32> = (0..48_000)
        .map(|i| {
            let t = i as f32 / 48_000.0;
            0.3 * (std::f32::consts::TAU * 200.0 * t).sin()
                + 0.3 * (std::f32::consts::TAU * 4_000.0 * t).sin()
        })
        .collect();
    peel_media::write_wav(&wav, &[&x], 48_000, peel_media::WavFormat::FLOAT32).unwrap();
    let lane = h.session().project().arrangement().tracks[0].id;
    let id = h
        .studio
        .session
        .add_audio_clip(lane, Time::beats(40), &wav)
        .unwrap();
    let t0 = std::time::Instant::now();
    let asset = match h
        .session()
        .project()
        .arrangement()
        .clips
        .iter()
        .find(|c| c.id == id)
        .unwrap()
        .content
    {
        ClipContent::Audio { asset, .. } => asset,
        _ => unreachable!(),
    };
    while h.session().sample(asset).is_none() {
        assert!(t0.elapsed().as_secs() < 10, "audio never loaded");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame();
    }
    crate::sample_editor::open(&mut h.studio.ws, id);
    h.frames(2);
    h.click(W::new(("sample-view", 1usize)));
    assert!(h.studio.ws.sample.spectrum);
    // A box from a quarter to three quarters of the file, around 4 kHz.
    let plot = h.rect(W::new(("sample-plot", id)));
    let octaves = (24_000.0f32 / 30.0).ln();
    let y_of = |hz: f32| plot.bottom() - (hz / 30.0).ln() / octaves * plot.h;
    h.drag(
        vec2(plot.x + plot.w * 0.25, y_of(3_000.0)),
        vec2(plot.x + plot.w * 0.75, y_of(5_500.0)),
        6,
    );
    let (lo, hi) = h.studio.ws.sample.band.expect("a band");
    assert!(
        (2_800.0..3_200.0).contains(&lo) && (5_200.0..5_800.0).contains(&hi),
        "{lo}-{hi}"
    );
    let (a, b) = h.studio.ws.sample.selection.expect("a stretch");
    assert!(
        (a - 0.25).abs() < 0.02 && (b - 0.75).abs() < 0.02,
        "{a}-{b}"
    );
    let menu = W::new(("sample-more-menu", id));
    h.click(W::new(("sample-more", id)));
    h.click(menu.with(("item", 11usize)));
    let t0 = std::time::Instant::now();
    while h.session().audio_edit_busy() {
        assert!(t0.elapsed().as_secs() < 10, "edit never finished");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame();
    }
    let label = h.session().doc.undo_label().unwrap_or_default().to_string();
    assert!(
        label.starts_with("Reduce") && label.ends_with("by 60 dB"),
        "{label}"
    );
    // Back to the waveform: the band goes.
    h.click(W::new(("sample-view", 0usize)));
    assert!(!h.studio.ws.sample.spectrum && h.studio.ws.sample.band.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

mod harmony;
mod palette;
mod patterns;
