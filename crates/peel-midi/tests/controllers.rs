mod common;

use std::sync::Arc;

use midly::{Format, MidiMessage, Smf, TrackEventKind};
use peel_document::{
    Channel, Clip, ClipContent, ControllerLane, ControllerPoint, DeviceInstance, Id, Note, PALETTE,
    Pattern, Project, Time,
};
use peel_midi::{ExportOptions, ImportOptions, export_arrangement, export_pattern, import_smf};

use common::{TrackBuilder, smf};

fn channel(project: &mut Project, name: &str) -> Id {
    let id = Id::new();
    project.channels.push(Channel {
        id,
        name: name.into(),
        color: PALETTE[0],
        device: DeviceInstance::new("peel.synth.poly", 1),
        track: project.mixer.master().id,
        gain_db: 0.0,
        pan: 0.0,
        muted: false,
        root_key: 60,
    });
    id
}

fn lane(channel: Id, number: u8, points: &[(Time, f32)]) -> ControllerLane {
    ControllerLane {
        channel,
        number,
        points: points
            .iter()
            .map(|&(position, value)| ControllerPoint { position, value })
            .collect(),
    }
}

fn add_pattern(project: &mut Project, notes: Vec<Note>, controllers: Vec<ControllerLane>) -> Id {
    let p = Pattern {
        id: Id::new(),
        name: "P".into(),
        color: PALETTE[1],
        length: Time::beats(4),
        notes,
        expression: Vec::new(),
        controllers,
    };
    let id = p.id;
    project.patterns.push(Arc::new(p));
    id
}

/// (tick, channel, controller, value) of every control change in a file,
/// leaving out the MPE setup a file may start with.
fn control_changes(bytes: &[u8]) -> Vec<(u64, u8, u8, u8)> {
    let smf = Smf::parse(bytes).unwrap();
    let mut out = Vec::new();
    for track in &smf.tracks {
        let mut tick = 0u64;
        for e in track {
            tick += u64::from(e.delta.as_int());
            if let TrackEventKind::Midi {
                channel,
                message: MidiMessage::Controller { controller, value },
            } = e.kind
            {
                out.push((tick, channel.as_int(), controller.as_int(), value.as_int()));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn clips_export_the_moves_they_play_with_the_value_in_force_at_their_start() {
    let mut p = Project::empty("Controllers");
    let synth = channel(&mut p, "Synth");
    let quiet = channel(&mut p, "Quiet");
    p.channels[1].muted = true;
    let pat = add_pattern(
        &mut p,
        vec![Note::new(synth, Time::ZERO, Time::BEAT, 60, 0.8)],
        vec![
            lane(synth, 1, &[(Time::BEAT, 1.0), (Time::beats(3), 0.5)]),
            lane(quiet, 11, &[(Time::BEAT, 1.0)]),
        ],
    );
    let track = p.arrangement().tracks[0].id;
    let clip = |start: Time, length: Time, offset: Time| Clip {
        id: Id::new(),
        track,
        start,
        length,
        offset,
        muted: false,
        content: ClipContent::Pattern { pattern: pat },
    };
    let arr = p.arrangement_mut();
    // Two loops, then a clip entering the pattern at beat 2.
    arr.clips.push(clip(Time::ZERO, Time::beats(8), Time::ZERO));
    arr.clips
        .push(clip(Time::beats(8), Time::beats(4), Time::beats(2)));
    let out = export_arrangement(&p, &ExportOptions::default()).unwrap();
    let q = 960;
    assert_eq!(
        control_changes(&out.bytes),
        vec![
            (q, 0, 1, 127),
            (3 * q, 0, 1, 64),
            (5 * q, 0, 1, 127),
            (7 * q, 0, 1, 64),
            // Beat 2 of the pattern is still under the beat 1 move.
            (8 * q, 0, 1, 127),
            (9 * q, 0, 1, 64),
            (11 * q, 0, 1, 127),
        ]
    );
    assert_eq!(out.report.controller_moves, 7);
}

#[test]
fn a_channel_with_only_controller_moves_still_gets_a_track() {
    let mut p = Project::empty("Controllers");
    let synth = channel(&mut p, "Synth");
    let pat = add_pattern(
        &mut p,
        Vec::new(),
        vec![lane(synth, 7, &[(Time::ZERO, 0.0)])],
    );
    let out = export_pattern(&p, pat, &ExportOptions::default()).unwrap();
    assert_eq!(control_changes(&out.bytes), vec![(0, 0, 7, 0)]);
}

#[test]
fn controller_moves_survive_a_round_trip() {
    let mut p = Project::empty("Controllers");
    let synth = channel(&mut p, "Synth");
    let moves = [
        (Time::ZERO, 0.0),
        (Time::new(1, 4), 32.0 / 127.0),
        (Time::new(7, 3), 1.0),
    ];
    let pat = add_pattern(
        &mut p,
        vec![Note::new(synth, Time::ZERO, Time::beats(4), 60, 0.8)],
        vec![
            lane(synth, 1, &moves),
            lane(synth, 74 + 1, &[(Time::BEAT, 0.5)]),
        ],
    );
    let out = export_pattern(&p, pat, &ExportOptions::default()).unwrap();
    let import = import_smf(&out.bytes, &ImportOptions::default()).unwrap();
    let pattern = &import.patterns[0];
    let channel = import.channels[0].channel.id;
    assert_eq!(pattern.controllers.len(), 2);
    let wheel = &pattern.controllers[0];
    assert_eq!((wheel.channel, wheel.number), (channel, 1));
    assert_eq!(
        wheel.points,
        lane(channel, 1, &moves).points,
        "positions and values come back exactly"
    );
    let other = &pattern.controllers[1];
    assert_eq!(other.number, 75);
    assert_eq!(other.points[0].value, 64.0 / 127.0);
    assert_eq!(import.report.controller_moves, 4);
}

#[test]
fn imported_changes_join_the_channel_playing_on_their_midi_channel() {
    let ppq = 96;
    // A type 1 file whose controller changes sit in a track of their own,
    // after the notes end. Channel 2 has no notes, so its change is
    // reported instead.
    let notes = TrackBuilder::new()
        .name(0, "Lead")
        .note(0, 96, 0, 60, 100)
        .build(Some(4 * 96));
    let controls = TrackBuilder::new()
        .cc(0, 0, 1, 10)
        .cc(48, 0, 1, 20)
        .cc(48, 0, 1, 30) // the last change at an instant wins
        .cc(96, 0, 1, 30) // repeats the value in force
        .cc(6 * 96, 0, 1, 127)
        .cc(0, 1, 11, 100)
        .build(None);
    let bytes = smf(Format::Parallel, ppq, vec![notes, controls]);
    let import = import_smf(&bytes, &ImportOptions::default()).unwrap();
    assert_eq!(import.patterns.len(), 1);
    let pattern = &import.patterns[0];
    let lead = import.channels[0].channel.id;
    assert_eq!(
        pattern.controllers,
        vec![lane(
            lead,
            1,
            &[
                (Time::ZERO, 10.0 / 127.0),
                (Time::new(1, 2), 30.0 / 127.0),
                (Time::beats(6), 1.0),
            ]
        )]
    );
    // The pattern grows to a whole bar past its last move so it plays.
    assert_eq!(pattern.length, Time::beats(8));
    let skipped = import
        .report
        .unsupported
        .iter()
        .find(|u| u.description.starts_with("Control Change 11"))
        .expect("the change on a channel without notes is reported");
    assert_eq!(skipped.count, 1);
    assert!(skipped.description.ends_with("(no notes on its channel)"));
}
