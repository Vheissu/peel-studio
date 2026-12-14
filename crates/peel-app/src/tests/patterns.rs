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
