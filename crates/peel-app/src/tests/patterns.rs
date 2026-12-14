use super::*;
use peel_document::{Clip, ControllerLane, ControllerPoint, Id, LaunchMode, PadNote, PadTarget};

/// Three uses of the beat, the first two selected.
fn repeated() -> (Harness, Id, Vec<Clip>) {
    let mut h = Harness::new();
    let source = h.session().selected_pattern();
    let clips = h.studio.session.doc.edit("Repeat beat", |p| {
        let arr = p.arrangement_mut();
        let mut clip = arr.clips[0].clone();
        assert_eq!(clip.content, ClipContent::Pattern { pattern: source });
        let mut clips = vec![clip.clone()];
        for start in [16, 24] {
            clip.id = Id::new();
            clip.start = Time::beats(start);
            clip.offset = Time::new(1, 2);
            clip.length = Time::beats(7);
            clip.muted = true;
            clips.push(clip.clone());
            arr.clips.push(clip.clone());
        }
        let lane = clip.track;
        let mut launch = arr.launch_for(lane, source);
        launch.mode = LaunchMode::Gate;
        arr.set_launch(launch);
        arr.set_pad(
            PadTarget::Slot { lane, source },
            Some(PadNote {
                channel: 1,
                key: 60,
            }),
        );
        clips
    });
    h.studio.ws.playlist.selection = clips[..2].iter().map(|c| c.id).collect();
    h.frames(2);
    (h, source, clips)
}

#[test]
fn make_selection_unique_keeps_the_selected_clips_linked() {
    let (mut h, source, clips) = repeated();
    let before = h.session().project().clone();
    clip_menu(&mut h, &clips[0]);
    h.click(W::new("pl-clip-menu").with(("item", 8usize)));
    let p = h.session().project();
    let new = h.session().selected_pattern();
    assert_ne!(new, source);
    assert_eq!(p.pattern_usage(source), 1);
    assert_eq!(p.pattern_usage(new), 2);
    let lane = clips[0].track;
    assert_eq!(p.arrangement().launch_for(lane, new).mode, LaunchMode::Gate);
    assert_eq!(p.arrangement().pads, before.arrangement().pads);
    assert_eq!(h.session().doc.undo_label(), Some("Make unique"));
    h.studio.session.doc.undo();
    assert_eq!(h.session().project().arrangements, before.arrangements);
    assert_eq!(h.session().project().patterns, before.patterns);
}

#[test]
fn split_keeps_timing_curves_controller_only_parts_and_alternate_arrangements() {
    let (mut h, source, clips) = repeated();
    let wheel = h.session().project().channels[4].id;
    h.studio.session.doc.edit("Performance", |p| {
        let beat = p.pattern_mut(source).unwrap();
        beat.expression.push(peel_document::NoteExpression {
            note: beat.notes[0].id,
            pitch: vec![peel_document::ExpressionPoint {
                offset: Time::ZERO,
                value: 1.0,
            }],
            ..Default::default()
        });
        beat.controllers.push(ControllerLane {
            channel: wheel,
            number: 1,
            points: vec![ControllerPoint {
                position: Time::ZERO,
                value: 0.7,
            }],
        });
        let mut alt = p.arrangement().as_ref().clone();
        alt.id = Id::new();
        alt.clips = vec![Clip {
            id: Id::new(),
            ..clips[0].clone()
        }];
        for track in &mut alt.tracks {
            track.id = Id::new();
        }
        alt.clips[0].track = alt.tracks[0].id;
        alt.launch.clear();
        alt.pads.clear();
        p.arrangements.push(alt.into());
    });
    let before = h.session().project().clone();
    let history = h.session().doc.history_labels().count();
    clip_menu(&mut h, &clips[0]);
    h.click(W::new("pl-clip-menu").with(("item", 9usize)));
    let p = h.session().project();
    let parts = &p.patterns[before.patterns.len()..];
    assert_eq!(parts.len(), 5);
    assert_eq!(p.pattern(source), before.pattern(source));
    assert_eq!(p.arrangements[1], before.arrangements[1]);
    let arr = p.arrangement();
    assert_eq!(arr.tracks.len(), before.arrangement().tracks.len() + 4);
    assert!(arr.clips.contains(&clips[2]));
    assert_eq!(h.studio.ws.playlist.selection.len(), 10);
    for (i, part) in parts.iter().enumerate() {
        let channel = p.channels[i].id;
        assert!(part.uses_channel(channel));
        assert!(part.notes.iter().all(|n| n.channel == channel));
        assert_eq!(part.length, before.patterns[0].length);
        let split: Vec<_> = arr
            .clips
            .iter()
            .filter(|c| c.content == ClipContent::Pattern { pattern: part.id })
            .collect();
        assert_eq!(split.len(), 2);
        for (c, orig) in split.iter().zip(&clips) {
            assert_eq!(c.track, arr.tracks[i].id);
            assert_eq!(
                (c.start, c.offset, c.length, c.muted),
                (orig.start, orig.offset, orig.length, orig.muted)
            );
            assert!(h.studio.ws.playlist.selection.contains(&c.id));
        }
    }
    assert_eq!(parts[0].expression[0].note, parts[0].notes[0].id);
    assert_ne!(parts[0].notes[0].id, before.patterns[0].notes[0].id);
    assert_eq!(parts[4].controllers, before.patterns[0].controllers);
    assert_eq!(parts.iter().map(|p| p.controllers.len()).sum::<usize>(), 1);
    assert_eq!(h.session().doc.history_labels().count(), history + 1);
    assert!(h.session().doc.validate().is_empty());
    h.studio.session.doc.undo();
    assert_eq!(h.session().project().arrangements, before.arrangements);
    assert_eq!(h.session().project().patterns, before.patterns);
    h.studio.session.doc.redo();
    assert!(h.session().doc.validate().is_empty());
}

#[test]
fn selecting_linked_clips_finds_muted_uses_and_does_not_edit() {
    let (mut h, source, clips) = repeated();
    let revision = h.session().doc.revision();
    clip_menu(&mut h, &clips[0]);
    h.click(W::new("pl-clip-menu").with(("item", 7usize)));
    assert_eq!(
        h.studio.ws.playlist.selection,
        clips.iter().map(|c| c.id).collect()
    );
    assert_eq!(h.session().doc.revision(), revision);
    assert_eq!(h.session().selected_pattern(), source);
}

use peel_ui::{KeyCode, NamedKey};

fn open(h: &mut Harness) {
    command_key(h, "p", KeyCode::KeyP);
    h.frame();
    assert!(h.ui.has_focus(W::new("pattern-search")));
}

fn edit(h: &mut Harness, pid: Id, item: usize) {
    open(h);
    h.click(W::new(("pattern-more", pid)));
    h.frame();
    h.click(W::new("pattern-actions").with(("item", item)));
    h.frame();
}

#[test]
fn picker_finds_channels_and_does_not_play_typed_letters() {
    let mut h = Harness::new();
    let chords = h.session().project().patterns[1].id;
    let before = h.session().doc.revision();
    h.studio.session.set_mode(PlayMode::Song);
    open(&mut h);
    h.ui.input.text = "pia CHO".into();
    h.ui.input.keys.push(peel_ui::input::KeyPress {
        key: peel_ui::Key::Character("a".into()),
        code: Some(KeyCode::KeyA),
        repeat: false,
        modifiers: Default::default(),
        consumed: false,
    });
    // Widget lookups include the previous frame.
    h.frames(2);
    assert!(h.ui.widget_rect(W::new(("pattern-row", chords))).is_some());
    assert!(
        h.ui.widget_rect(W::new(("pattern-row", h.session().selected_pattern())))
            .is_none()
    );
    named_key(&mut h, NamedKey::Enter, KeyCode::Enter);
    assert_eq!(h.session().selected_pattern(), chords);
    assert_eq!(h.session().mode(), PlayMode::Song);
    assert!(h.studio.ws.held.is_empty());
    assert_eq!(h.session().doc.revision(), before);
    assert!(!h.ui.text_focus() && !h.ui.any_popup());
    h.click(W::new("pl-paint-pattern"));
    h.frame();
    assert!(h.ui.is_popup_open(W::new("pattern-list")));
    named_key(&mut h, NamedKey::Escape, KeyCode::Escape);
    assert!(!h.ui.any_popup() && !h.ui.text_focus());
}

#[test]
fn long_picker_scrolls_to_the_cursor_and_filters_unused_sources() {
    let mut h = Harness::new();
    h.size = vec2(1200.0, 720.0);
    h.studio.session.doc.edit("More patterns", |p| {
        for i in 0..52 {
            let copy = p.patterns[0].duplicate(format!("Test {i}"));
            p.patterns.push(copy.into());
        }
    });
    let last = h.session().project().patterns.last().unwrap().id;
    let previous = h
        .session()
        .project()
        .patterns
        .iter()
        .rev()
        .nth(1)
        .unwrap()
        .id;
    h.studio.session.select_pattern(last);
    open(&mut h);
    assert!(h.rect(W::new(("pattern-row", last))).bottom() < 720.0);
    named_key(&mut h, NamedKey::ArrowUp, KeyCode::ArrowUp);
    named_key(&mut h, NamedKey::Enter, KeyCode::Enter);
    assert_eq!(h.session().selected_pattern(), previous);
    h.click(W::new("pattern-picker"));
    h.frame();
    h.click(W::new("pattern-filter").with(2usize));
    h.frame();
    let used = h.session().project().patterns[0].id;
    assert!(h.ui.widget_rect(W::new(("pattern-row", used))).is_none());
    named_key(&mut h, NamedKey::Enter, KeyCode::Enter);
    assert_eq!(
        h.session()
            .project()
            .pattern_usage(h.session().selected_pattern()),
        0
    );
}

#[test]
fn editing_sources_uses_stable_ids_and_deletion_requires_confirmation() {
    let (mut h, pid, _) = repeated();
    let before = h.session().project().clone();
    edit(&mut h, pid, 0);
    let copy = h.session().selected_pattern();
    assert_ne!(copy, pid);
    assert_eq!(h.session().project().pattern_usage(copy), 0);
    edit(&mut h, copy, 1);
    h.ui.input.text = "Break".into();
    h.frame();
    named_key(&mut h, NamedKey::Enter, KeyCode::Enter);
    assert_eq!(h.session().project().pattern(copy).unwrap().name, "Break");
    edit(&mut h, copy, 2);
    h.click(W::new("pattern-colour").with(("item", 5usize)));
    assert_eq!(
        h.session().project().pattern(copy).unwrap().color,
        peel_document::PALETTE[5]
    );
    edit(&mut h, pid, 5);
    assert_eq!(h.session().project().patterns[1].id, pid);
    let n = h.session().doc.history_labels().count();
    edit(&mut h, pid, 7);
    h.click(W::new("pattern-delete").with("cancel"));
    assert_eq!(h.session().doc.history_labels().count(), n);
    edit(&mut h, pid, 7);
    h.click(W::new("pattern-delete").with("confirm"));
    assert_eq!(h.session().doc.history_labels().count(), n + 1);
    assert!(h.session().project().pattern(pid).is_none());
    assert_eq!(h.session().selected_pattern(), copy);
    assert_eq!(h.session().project().pattern_usage(pid), 0);
    assert!(h.session().project().arrangement().pads.is_empty());
    assert!(h.session().project().arrangement().launch.is_empty());
    assert!(h.session().doc.validate().is_empty());
    h.studio.session.doc.undo();
    assert_eq!(h.session().project().arrangements, before.arrangements);
}

#[test]
fn clip_count_can_reveal_a_use_in_another_arrangement() {
    let mut h = Harness::new();
    let pid = h.session().selected_pattern();
    let first = h.session().project().active_arrangement;
    let alt = h.studio.session.doc.edit("Add alternate", |p| {
        let mut arr = peel_document::Project::empty("Alt")
            .arrangement()
            .as_ref()
            .clone();
        arr.name = "Alternate".into();
        arr.clips.push(Clip {
            id: Id::new(),
            track: arr.tracks[6].id,
            start: Time::beats(48),
            ..p.arrangement().clips[0].clone()
        });
        let ids = (arr.id, arr.clips[0].id);
        p.arrangements.push(arr.into());
        ids
    });
    open(&mut h);
    h.click(W::new(("pattern-find", pid)));
    h.frame();
    h.click(W::new("pattern-uses").with(("item", 1usize)));
    assert_eq!(h.session().project().active_arrangement, alt.0);
    assert_eq!(
        h.studio.ws.playlist.selection,
        [alt.1].into_iter().collect()
    );
    assert!(h.studio.ws.playlist.scroll_beats > 0.0);
    h.studio.session.doc.undo();
    assert_eq!(h.session().project().active_arrangement, first);
}

#[test]
fn no_match_or_an_outside_click_never_selects_a_result_or_traps_text_focus() {
    let mut h = Harness::new();
    let pid = h.session().selected_pattern();
    open(&mut h);
    h.ui.input.text = "No such pattern".into();
    h.frame();
    named_key(&mut h, NamedKey::Enter, KeyCode::Enter);
    assert!(h.ui.is_popup_open(W::new("pattern-list")));
    h.click_at(vec2(3.0, 830.0));
    assert!(!h.ui.text_focus() && !h.ui.any_popup());
    assert_eq!(h.session().selected_pattern(), pid);
}

#[test]
fn splitting_a_trimmed_loop_preserves_the_render_after_reopening() {
    let mut h = Harness::new();
    let source = h.session().selected_pattern();
    let clip = h.studio.session.doc.edit("Trim beat", |p| {
        let arr = p.arrangement_mut();
        arr.clips.truncate(1);
        let c = &mut arr.clips[0];
        c.offset = Time::new(1, 2);
        c.length = Time::new(13, 2);
        c.id
    });
    let before = h.session().project().clone();
    h.studio.ws.playlist.selection.insert(clip);
    crate::patterns::vary_selection(
        &mut h.studio.session,
        &mut h.studio.ws,
        source,
        crate::patterns::Variation::Split,
    );
    assert_eq!(h.studio.ws.playlist.selection.len(), 4);

    let dir = std::env::temp_dir().join(format!("peel-split-{}", Id::new()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("split.peelproj");
    peel_project::save(h.session().project(), &path).unwrap();
    let loaded = peel_project::load(&path).unwrap();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    let render = |p, name: &str| {
        let settings = peel_session::ExportSettings {
            path: dir.join(name),
            bits: 32,
            tail_seconds: 0.0,
            ..Default::default()
        };
        let wav = peel_session::render_to_wav(
            p,
            &Default::default(),
            &settings,
            &Default::default(),
            &Default::default(),
        )
        .unwrap();
        peel_media::decode_file(wav).unwrap()
    };
    let original = render(&before, "original.wav");
    let split = render(&loaded.project, "split.wav");
    std::fs::remove_dir_all(dir).unwrap();
    assert!(original.left().iter().any(|v| v.abs() > 0.01));
    assert_eq!(original.frames(), split.frames());
    assert_eq!(original.channel_count(), split.channel_count());
    for (a, b) in original.channels.iter().zip(&split.channels) {
        let difference = a
            .iter()
            .zip(b.iter())
            .map(|(l, r)| (l - r).abs())
            .fold(0.0, f32::max);
        assert!(difference < 1e-6, "peak difference {difference}");
    }
}
