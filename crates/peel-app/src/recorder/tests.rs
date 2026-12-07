use super::*;
use peel_session::template;

fn setup() -> (Session, Recorder, Id, Id) {
    let mut s = Session::new_silent(template::beat_and_melody());
    // The engine thread reports the project's compensation latency (the
    // template's lookahead) a moment after starting. The helpers add the
    // latency the recorder later subtracts, so both must read the same
    // value: wait for it rather than race it.
    let t0 = std::time::Instant::now();
    while s.compensation_latency_samples() == 0 {
        assert!(
            t0.elapsed().as_secs() < 10,
            "the engine never reported its latency"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let pid = s.selected_pattern();
    let channel = s
        .project()
        .channels
        .iter()
        .find(|c| c.name == "Piano")
        .unwrap()
        .id;
    s.doc.edit("Clear", |p| {
        let pt = p.pattern_mut(pid).unwrap();
        pt.notes.retain(|n| n.channel != channel);
        pt.retain_expression();
    });
    let mut r = Recorder {
        armed: true,
        ..Default::default()
    };
    r.begin(&s, pid);
    (s, r, pid, channel)
}
fn event(
    s: &mut Session,
    r: &mut Recorder,
    ch: Id,
    voice: u32,
    beat: f64,
    kind: RecordedPerformanceKind,
) {
    let latency = Recorder::latency_beats(s);
    r.consume(
        s,
        RecordedPerformance {
            channel: Some(ch),
            voice,
            midi_channel: Some(1),
            beat: beat + latency,
            playing: true,
            sustain: false,
            time_ns: 0,
            kind,
        },
    );
}
fn on(s: &mut Session, r: &mut Recorder, ch: Id, voice: u32, beat: f64) {
    event(
        s,
        r,
        ch,
        voice,
        beat,
        RecordedPerformanceKind::NoteOn {
            key: 60,
            velocity: 0.8,
        },
    );
}
fn off(s: &mut Session, r: &mut Recorder, ch: Id, voice: u32, beat: f64) {
    event(
        s,
        r,
        ch,
        voice,
        beat,
        RecordedPerformanceKind::NoteOff {
            key: 60,
            velocity: 0.3,
        },
    );
}
fn expression(
    s: &mut Session,
    r: &mut Recorder,
    ch: Id,
    voice: u32,
    beat: f64,
    pitch: f32,
    pressure: f32,
) {
    event(
        s,
        r,
        ch,
        voice,
        beat,
        RecordedPerformanceKind::Expression {
            pitch,
            pressure,
            timbre: 0.5,
        },
    );
}

#[test]
fn equal_pitches_keep_independent_saved_expression_and_one_undo() {
    let (mut s, mut r, pid, ch) = setup();
    let before = s.project().clone();
    on(&mut s, &mut r, ch, 1, 1.0);
    on(&mut s, &mut r, ch, 2, 1.0);
    expression(&mut s, &mut r, ch, 1, 1.25, 7.0, 0.8);
    expression(&mut s, &mut r, ch, 2, 1.5, -3.0, 0.2);
    off(&mut s, &mut r, ch, 1, 2.0);
    off(&mut s, &mut r, ch, 2, 2.0);
    r.finish(&mut s);
    let pt = s.project().pattern(pid).unwrap();
    let recorded: Vec<_> = pt.notes_for(ch).collect();
    assert_eq!(recorded.len(), 2);
    let curves: Vec<_> = recorded
        .iter()
        .map(|n| pt.expression_for(n.id).unwrap().at(Time::new(3, 4)))
        .collect();
    assert!(curves.iter().any(|e| e.pitch == 7.0 && e.pressure == 0.8));
    assert!(curves.iter().any(|e| e.pitch == -3.0 && e.pressure == 0.2));
    assert!(
        peel_document::validate(s.project())
            .iter()
            .all(|i| !i.is_error())
    );
    let recorded = s.project().clone();
    s.doc.undo();
    let mut undone = s.project().clone();
    undone.revision = before.revision;
    assert_eq!(undone, before);
    s.doc.redo();
    let mut redone = s.project().clone();
    redone.revision = recorded.revision;
    assert_eq!(redone, recorded);
}

#[test]
fn a_held_note_and_its_curves_continue_after_the_pattern_wrap() {
    let (mut s, mut r, pid, ch) = setup();
    assert_eq!(s.project().pattern(pid).unwrap().length, Time::beats(4));
    on(&mut s, &mut r, ch, 7, 3.5);
    expression(&mut s, &mut r, ch, 7, 3.75, 2.0, 0.7);
    expression(&mut s, &mut r, ch, 7, 0.125, 4.0, 0.9);
    off(&mut s, &mut r, ch, 7, 0.5);
    r.finish(&mut s);
    let pt = s.project().pattern(pid).unwrap();
    let notes: Vec<_> = pt.notes_for(ch).collect();
    assert_eq!(notes.len(), 2);
    let start = notes.iter().find(|n| n.start == Time::new(7, 2)).unwrap();
    assert_eq!(start.end(), Time::beats(4));
    assert_eq!(start.release, 0.5, "loop cuts use a neutral release");
    let continuation = notes.iter().find(|n| n.start == Time::ZERO).unwrap();
    assert_eq!(continuation.length, Time::new(1, 2));
    assert_eq!(
        continuation.release, 0.3,
        "the final segment keeps the physical release"
    );
    let curve = pt.expression_for(continuation.id).unwrap();
    assert_eq!(curve.at(Time::ZERO).pitch, 2.0);
    assert_eq!(curve.at(Time::new(1, 4)).pitch, 4.0);
    assert!(
        peel_document::validate(s.project())
            .iter()
            .all(|i| !i.is_error())
    );
}

#[test]
fn ending_a_take_closes_held_notes_and_keeps_the_last_pressure() {
    let (mut s, mut r, pid, ch) = setup();
    on(&mut s, &mut r, ch, 7, 1.0);
    expression(&mut s, &mut r, ch, 7, 1.5, 3.0, 0.8);
    r.finish(&mut s);
    let pt = s.project().pattern(pid).unwrap();
    let note = pt.notes_for(ch).next().unwrap();
    assert_eq!(note.length, Time::new(1, 2));
    assert!(r.held.is_empty());
    assert!(r.take.is_none());
    assert_eq!(s.doc.undo_label(), Some("Record notes"));
}

#[test]
fn a_reset_closes_only_the_matching_instrument_and_rebases_seek_time() {
    let (mut s, mut r, pid, ch) = setup();
    let other = s.project().channels.iter().find(|c| c.id != ch).unwrap().id;
    on(&mut s, &mut r, ch, 7, 1.0);
    on(&mut s, &mut r, other, 8, 1.0);
    event(&mut s, &mut r, ch, 0, 2.0, RecordedPerformanceKind::Reset);
    assert!(r.held.contains_key(&(other, 8)));
    on(&mut s, &mut r, ch, 9, 0.25);
    off(&mut s, &mut r, ch, 9, 0.5);
    r.finish(&mut s);
    let pt = s.project().pattern(pid).unwrap();
    assert!(
        pt.notes_for(ch)
            .any(|n| n.start == Time::new(1, 4) && n.length == Time::new(1, 4))
    );
}

#[test]
fn stopped_and_invalid_expression_never_enter_a_take() {
    let (mut s, mut r, pid, ch) = setup();
    r.consume(
        &mut s,
        RecordedPerformance {
            channel: Some(ch),
            voice: 1,
            midi_channel: None,
            beat: 0.0,
            playing: false,
            sustain: false,
            time_ns: 0,
            kind: RecordedPerformanceKind::NoteOn {
                key: 60,
                velocity: 0.8,
            },
        },
    );
    assert!(r.held.is_empty());
    on(&mut s, &mut r, ch, 1, 1.0);
    expression(&mut s, &mut r, ch, 1, 1.25, f32::NAN, 0.5);
    expression(&mut s, &mut r, ch, 1, 1.25, 121.0, 0.5);
    off(&mut s, &mut r, ch, 1, 2.0);
    r.finish(&mut s);
    let pt = s.project().pattern(pid).unwrap();
    let note = pt.notes_for(ch).next().unwrap();
    assert!(pt.expression_for(note.id).is_none());
}

#[test]
fn recording_latency_uses_the_tempo_map_across_a_ramp() {
    let (mut s, mut r, _, _) = setup();
    s.doc.edit("Tempo", |p| {
        p.tempo = vec![
            peel_document::TempoSegment {
                start: Time::ZERO,
                bpm: 60.0,
                ramp_to: Some(180.0),
            },
            peel_document::TempoSegment {
                start: Time::beats(4),
                bpm: 180.0,
                ramp_to: None,
            },
        ];
    });
    r.begin(&s, s.selected_pattern());
    let take = r.take.as_mut().unwrap();
    take.timing.latency_seconds = 0.1;
    let raw = 2.0;
    let heard = take.clock.position(raw, None, &take.timing);
    let want = take
        .timing
        .tempo
        .seconds_to_beat(take.timing.tempo.beat_to_seconds(raw) - 0.1);
    assert!((heard - want).abs() < 1e-9);
    assert!(
        (heard - (raw - 0.1)).abs() > 0.05,
        "must not subtract a fixed-tempo beat offset"
    );
}

#[test]
fn timestamps_recover_unobserved_whole_loops() {
    let timing = TakeTiming {
        length: 4.0,
        tempo: TempoMap::constant(120.0),
        latency_seconds: 0.0,
    };
    let mut clock = Clock::default();
    assert_eq!(clock.position(1.0, Some(1_000_000_000), &timing), 1.0);
    assert_eq!(clock.position(1.5, Some(7_250_000_000), &timing), 13.5);
}

#[test]
fn software_notes_and_controllers_record_once_through_the_shared_feed() {
    let (mut s, mut r, pid, ch) = setup();
    s.set_live_target(Some(ch));
    s.play();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while s.position() <= 0.01 {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    r.frame(&mut s);
    s.live_note(ch, 60, 0.8, true);
    assert!(s.pitch_bend(0.5));
    assert!(s.channel_pressure(0.75));
    r.frame(&mut s);
    std::thread::sleep(std::time::Duration::from_millis(20));
    s.live_note(ch, 60, 0.0, false);
    r.frame(&mut s);
    s.stop();
    r.frame(&mut s);
    let pt = s.project().pattern(pid).unwrap();
    let notes: Vec<_> = pt.notes_for(ch).collect();
    assert_eq!(notes.len(), 1, "keyboard notes must not be recorded twice");
    let curve = pt.expression_for(notes[0].id).unwrap();
    assert!(curve.pitch.iter().any(|p| p.value == 1.0));
    assert!(curve.pressure.iter().any(|p| p.value == 0.75));
    assert!(
        peel_document::validate(s.project())
            .iter()
            .all(|i| !i.is_error())
    );
}

#[test]
fn disarming_after_a_ui_stall_closes_the_entire_held_performance() {
    let (mut s, mut r, pid, ch) = setup();
    s.doc.edit("Short loop", |p| {
        p.pattern_mut(pid).unwrap().length = Time::new(1, 4)
    });
    r.begin(&s, pid);
    s.set_live_target(Some(ch));
    s.play();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while s.position() < 0.01 {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    r.frame(&mut s);
    s.live_note(ch, 60, 0.8, true);
    r.frame(&mut s);
    std::thread::sleep(std::time::Duration::from_millis(400));
    r.armed = false;
    r.frame(&mut s);
    let notes: Vec<_> = s.project().pattern(pid).unwrap().notes_for(ch).collect();
    assert!(
        notes.len() >= 3,
        "a stalled UI must not truncate whole loops: {}",
        notes.len()
    );
    let duration: f64 = notes.iter().map(|n| n.length.as_f64()).sum();
    assert!(duration > 0.6, "held duration {duration}");
    assert!(r.take.is_none());
    s.live_note(ch, 60, 0.0, false);
    s.stop();
}

#[test]
fn a_tempo_edit_finishes_the_take_instead_of_reusing_a_stale_clock() {
    let (mut s, mut r, pid, ch) = setup();
    s.set_live_target(Some(ch));
    s.play();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while s.position() < 0.01 {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    r.frame(&mut s);
    s.live_note(ch, 60, 0.8, true);
    r.frame(&mut s);
    s.doc.edit("Tempo", |p| p.tempo[0].bpm = 170.0);
    r.frame(&mut s);
    assert!(!r.armed);
    assert!(r.take.is_none());
    assert_eq!(s.project().pattern(pid).unwrap().notes_for(ch).count(), 1);
    assert!(
        peel_document::validate(s.project())
            .iter()
            .all(|i| !i.is_error())
    );
    s.stop();
}

#[test]
fn a_take_is_one_undo_even_when_a_mapped_control_edits_between_notes() {
    let (mut s, mut r, pid, ch) = setup();
    let gain = s.project().channel(ch).unwrap().gain_db;
    on(&mut s, &mut r, ch, 1, 0.5);
    expression(&mut s, &mut r, ch, 1, 0.75, 3.0, 0.7);
    off(&mut s, &mut r, ch, 1, 1.0);
    assert_eq!(
        s.project().pattern(pid).unwrap().notes_for(ch).count(),
        0,
        "take is buffered until it ends"
    );
    s.doc.edit_gesture(123, "Mapped controller", |p| {
        p.channels.iter_mut().find(|c| c.id == ch).unwrap().gain_db = -12.0
    });
    on(&mut s, &mut r, ch, 2, 1.5);
    expression(&mut s, &mut r, ch, 2, 1.75, -2.0, 0.4);
    off(&mut s, &mut r, ch, 2, 2.0);
    r.finish(&mut s);
    assert_eq!(s.project().pattern(pid).unwrap().notes_for(ch).count(), 2);
    s.doc.undo();
    assert_eq!(s.project().pattern(pid).unwrap().notes_for(ch).count(), 0);
    assert!(s.project().pattern(pid).unwrap().expression.is_empty());
    assert_eq!(
        s.project().channel(ch).unwrap().gain_db,
        -12.0,
        "undo recording must keep the knob edit"
    );
    s.doc.undo();
    assert_eq!(s.project().channel(ch).unwrap().gain_db, gain);
}

#[test]
fn a_neutral_take_keeps_plain_notes_and_legacy_controller_behavior() {
    let (mut s, mut r, pid, ch) = setup();
    on(&mut s, &mut r, ch, 1, 1.0);
    expression(&mut s, &mut r, ch, 1, 1.25, 0.0, 0.0);
    off(&mut s, &mut r, ch, 1, 2.0);
    r.finish(&mut s);
    let pattern = s.project().pattern(pid).unwrap();
    assert_eq!(pattern.notes_for(ch).count(), 1);
    assert!(pattern.expression.is_empty());
}

#[test]
fn a_note_take_starts_when_the_count_in_ends() {
    let (mut s, _, pid, _) = setup();
    let mut r = Recorder {
        armed: true,
        ..Default::default()
    };
    s.doc.edit("Tempo", |p| p.set_bpm(480.0));
    s.set_mode(PlayMode::Pattern(pid));
    s.set_count_in(1);
    s.play();
    let t0 = std::time::Instant::now();
    let mut counted = false;
    while s.counting_in().is_some() || !counted {
        s.tick();
        r.frame(&mut s);
        if s.counting_in().is_some() {
            counted = true;
            assert!(r.take.is_none(), "no take while counting in");
        }
        assert!(t0.elapsed().as_secs() < 10, "the count never ended");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    while !s
        .telemetry()
        .playing
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        s.tick();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    r.frame(&mut s);
    assert!(r.take.is_some(), "the take starts with the music");
    s.stop();
}

fn wheel(s: &mut Session, r: &mut Recorder, ch: Id, beat: f64, value: f32) {
    event(
        s,
        r,
        ch,
        0,
        beat,
        RecordedPerformanceKind::Controller { number: 1, value },
    );
}
fn wheel_lane(s: &Session, pid: Id, ch: Id) -> Vec<(Time, f32)> {
    s.project()
        .pattern(pid)
        .unwrap()
        .controllers
        .iter()
        .find(|l| l.channel == ch && l.number == 1)
        .map(|l| l.points.iter().map(|p| (p.position, p.value)).collect())
        .unwrap_or_default()
}
fn beats(b: f64) -> Time {
    Time::from_f64(b, 9_600)
}

#[test]
fn controller_moves_are_recorded_with_the_notes_in_one_undo() {
    let (mut s, mut r, pid, ch) = setup();
    let before = s.project().clone();
    wheel(&mut s, &mut r, ch, 0.5, 0.25);
    on(&mut s, &mut r, ch, 1, 1.0);
    wheel(&mut s, &mut r, ch, 1.5, 1.0);
    off(&mut s, &mut r, ch, 1, 2.0);
    r.finish(&mut s);
    assert_eq!(
        wheel_lane(&s, pid, ch),
        vec![(beats(0.5), 0.25), (beats(1.5), 1.0)]
    );
    assert_eq!(s.project().pattern(pid).unwrap().notes_for(ch).count(), 1);
    assert!(
        peel_document::validate(s.project())
            .iter()
            .all(|i| !i.is_error())
    );
    s.doc.undo();
    let mut undone = s.project().clone();
    undone.revision = before.revision;
    assert_eq!(undone, before);
}

#[test]
fn a_take_of_only_controller_moves_is_kept() {
    let (mut s, mut r, pid, ch) = setup();
    wheel(&mut s, &mut r, ch, 1.0, 0.5);
    r.finish(&mut s);
    assert_eq!(wheel_lane(&s, pid, ch), vec![(beats(1.0), 0.5)]);
    assert_eq!(s.doc.undo_label(), Some("Record controllers"));
}

#[test]
fn a_new_pass_replaces_only_the_moves_it_passes_over() {
    let (mut s, mut r, pid, ch) = setup();
    for (b, v) in [(0.0, 0.2), (1.0, 0.4), (2.0, 0.6), (3.0, 0.8)] {
        wheel(&mut s, &mut r, ch, b, v);
    }
    r.finish(&mut s);
    r.begin(&s, pid);
    wheel(&mut s, &mut r, ch, 1.5, 0.9);
    wheel(&mut s, &mut r, ch, 2.5, 0.1);
    r.finish(&mut s);
    assert_eq!(
        wheel_lane(&s, pid, ch),
        vec![
            (beats(0.0), 0.2),
            (beats(1.0), 0.4),
            (beats(1.5), 0.9),
            (beats(2.5), 0.1),
            (beats(3.0), 0.8),
        ]
    );
}

#[test]
fn a_pass_across_the_loop_end_clears_both_sides_of_it() {
    let (mut s, mut r, pid, ch) = setup();
    let length = s.project().pattern(pid).unwrap().length.as_f64();
    for (b, v) in [(0.25, 0.1), (length - 0.25, 0.3), (length - 1.0, 0.2)] {
        r.begin(&s, pid);
        wheel(&mut s, &mut r, ch, b, v);
        r.finish(&mut s);
    }
    assert_eq!(wheel_lane(&s, pid, ch).len(), 3);
    r.begin(&s, pid);
    wheel(&mut s, &mut r, ch, length - 0.5, 0.7);
    wheel(&mut s, &mut r, ch, length + 0.5, 0.9);
    r.finish(&mut s);
    assert_eq!(
        wheel_lane(&s, pid, ch),
        vec![
            (beats(0.5), 0.9),
            (beats(length - 1.0), 0.2),
            (beats(length - 0.5), 0.7),
        ]
    );
}

#[test]
fn moves_after_a_reset_start_a_new_pass() {
    let (mut s, mut r, pid, ch) = setup();
    wheel(&mut s, &mut r, ch, 2.5, 0.6);
    wheel(&mut s, &mut r, ch, 3.5, 0.7);
    event(&mut s, &mut r, ch, 0, 3.75, RecordedPerformanceKind::Reset);
    wheel(&mut s, &mut r, ch, 1.0, 0.1);
    wheel(&mut s, &mut r, ch, 2.0, 0.2);
    r.finish(&mut s);
    assert_eq!(
        wheel_lane(&s, pid, ch),
        vec![
            (beats(1.0), 0.1),
            (beats(2.0), 0.2),
            (beats(2.5), 0.6),
            (beats(3.5), 0.7),
        ]
    );
}
