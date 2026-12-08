//! Automation lanes drive track gain and device parameters while playing.

mod common;

use std::sync::Arc;

use common::*;
use peel_dsp::SampleBuffer;
use peel_engine::{AUTOMATION_UNSET, AudioRegion, AutomationLane, AutomationTarget, EngineCommand};
use peel_time::TempoMap;

/// One beat at 120 BPM and 48 kHz.
const BEAT: usize = 24_000;

fn dc_region(frames: usize) -> AudioRegion {
    AudioRegion {
        track: 0,
        sample: Arc::new(SampleBuffer::new("dc", SR, vec![vec![0.5; frames]])),
        start_beat: 0.0,
        end_beat: 16.0,
        source_start_seconds: 0.0,
        gain: 1.0,
        reversed: false,
        fade_in_beats: 0.0,
        fade_out_beats: 0.0,
    }
}

fn lane(target: AutomationTarget, points: Vec<(f64, f32)>, start: f64, end: f64) -> AutomationLane {
    AutomationLane {
        target,
        start,
        end,
        points,
        last: AUTOMATION_UNSET,
    }
}

#[test]
fn value_at_interpolates_and_holds() {
    let l = lane(
        AutomationTarget::TrackGain(0),
        vec![(1.0, 0.0), (3.0, 1.0)],
        0.0,
        4.0,
    );
    assert_eq!(l.value_at(0.5), Some(0.0), "holds before the first point");
    assert_eq!(l.value_at(2.0), Some(0.5));
    assert_eq!(l.value_at(3.5), Some(1.0), "holds after the last point");
    assert_eq!(l.value_at(4.0), None, "inactive at the end");
    assert_eq!(l.value_at(-0.1), None);
}

#[test]
fn track_gain_follows_the_envelope() {
    let mut p = plan(TempoMap::constant(120.0), &[], 0, None, 16.0);
    p.audio = vec![dc_region(BEAT * 20)];
    // Ramp the track's gain from 1 down to 0 over beats 2..4.
    p.automation = vec![lane(
        AutomationTarget::TrackGain(0),
        vec![(2.0, 1.0), (4.0, 0.0)],
        0.0,
        8.0,
    )];
    let mut off = rig(p, None);
    off.send(EngineCommand::Play);
    let (left, _) = render_blocks(&mut off, BEAT * 6, 256);
    let level = |beat: f64| left[(beat * BEAT as f64) as usize].abs();
    assert!(
        (level(1.0) - 0.5).abs() < 0.02,
        "full level before the ramp: {}",
        level(1.0)
    );
    assert!(
        (level(3.0) - 0.25).abs() < 0.03,
        "halfway down the ramp: {}",
        level(3.0)
    );
    assert!(level(5.0) < 0.01, "silent after the ramp: {}", level(5.0));
}

#[test]
fn many_lanes_render_cleanly() {
    let mut p = plan(TempoMap::constant(120.0), &[], 0, None, 16.0);
    p.automation = (0..32)
        .map(|i| {
            lane(
                AutomationTarget::TrackPan(0),
                vec![(0.0, -1.0), (8.0 + i as f64, 1.0)],
                0.0,
                16.0,
            )
        })
        .collect();
    let mut off = rig(p, None);
    off.send(EngineCommand::Play);
    let (left, _) = render_blocks(&mut off, BEAT * 2, 256);
    assert!(left.iter().all(|x| x.is_finite()));
}

fn controller_log(p: peel_engine::RenderPlan, frames: usize) -> Vec<(u64, f32)> {
    let log: Log = Default::default();
    let mut off = rig(p, Some(log.clone()));
    off.send(EngineCommand::Play);
    render_blocks(&mut off, frames, 256);
    log.lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e.kind {
            peel_dsp::EventKind::Controller { number: 1, value } => Some((e.abs(), value)),
            _ => None,
        })
        .collect()
}

/// A held-step controller lane, as the session compiles recorded moves.
fn steps(moves: &[(f64, f32)]) -> Vec<(f64, f32)> {
    let mut points = Vec::new();
    for (i, &(at, v)) in moves.iter().enumerate() {
        if i > 0 {
            points.push((at, moves[i - 1].1));
        }
        points.push((at, v));
    }
    points
}

#[test]
fn controller_moves_land_on_their_own_sample() {
    let mut p = plan(TempoMap::constant(120.0), &[], 1, None, 16.0);
    // Off the block grid (blocks are 256 frames).
    let moves = [(0.25, 0.1), (1.0101, 0.5), (1.0102, 0.6), (2.7, 0.9)];
    p.automation = vec![lane(
        AutomationTarget::Controller { slot: 0, number: 1 },
        steps(&moves),
        0.0,
        8.0,
    )];
    let got = controller_log(p, BEAT * 3);
    let want: Vec<(u64, f32)> = moves
        .iter()
        .map(|&(b, v)| ((b * BEAT as f64).round() as u64, v))
        .collect();
    assert_eq!(got.len(), want.len(), "{got:?}");
    for ((at, v), (wat, wv)) in got.iter().zip(&want) {
        assert!(at.abs_diff(*wat) <= 1, "{got:?} against {want:?}");
        assert_eq!(v, wv);
    }
}

#[test]
fn a_loop_sends_the_controller_held_at_its_start() {
    // Loop beats 0..2; the lane moves at 0.5 and 1.5.
    let mut p = plan(TempoMap::constant(120.0), &[], 1, Some((0.0, 2.0)), 16.0);
    p.automation = vec![lane(
        AutomationTarget::Controller { slot: 0, number: 1 },
        steps(&[(0.0, 0.2), (0.5, 0.4), (1.5, 0.8)]),
        0.0,
        8.0,
    )];
    let got = controller_log(p, BEAT * 3);
    let beat = |b: f64| (b * BEAT as f64).round() as u64;
    let want = [
        (0, 0.2),
        (beat(0.5), 0.4),
        (beat(1.5), 0.8),
        // The wrap at beat 2 goes back to the value held at 0.
        (beat(2.0), 0.2),
        (beat(2.5), 0.4),
    ];
    assert_eq!(got.len(), want.len(), "{got:?}");
    for ((at, v), (wat, wv)) in got.iter().zip(&want) {
        assert!(at.abs_diff(*wat) <= 1, "{got:?} against {want:?}");
        assert_eq!(v, wv);
    }
}

#[test]
fn dense_controllers_leave_room_for_notes() {
    // Eight notes at the end of the second block, under four lanes that
    // each move on nearly every sample before them.
    let notes: Vec<Note> = (0..8u32)
        .map(|i| Note {
            key: 60 + i as u8,
            ..note(500.0 / BEAT as f64, 0.1, i)
        })
        .collect();
    let mut p = plan(TempoMap::constant(120.0), &notes, 1, None, 16.0);
    for number in 1..=4u8 {
        let moves: Vec<(f64, f32)> = (0..500)
            .map(|i| (i as f64 / BEAT as f64, (i % 100) as f32 / 100.0))
            .collect();
        p.automation.push(lane(
            AutomationTarget::Controller { slot: 0, number },
            steps(&moves),
            0.0,
            8.0,
        ));
    }
    let log: Log = Default::default();
    let mut off = rig(p, Some(log.clone()));
    off.send(EngineCommand::Play);
    render_blocks(&mut off, 2048, 256);
    let log = log.lock().unwrap();
    let ons = log
        .iter()
        .filter(|e| matches!(e.kind, peel_dsp::EventKind::NoteOn { .. }))
        .count();
    assert_eq!(ons, 8, "every note plays");
    // The lanes still end on their last value.
    for number in 1..=4u8 {
        let last = log.iter().rev().find_map(|e| match e.kind {
            peel_dsp::EventKind::Controller { number: n, value } if n == number => Some(value),
            _ => None,
        });
        assert_eq!(last, Some(0.99), "lane {number}");
    }
}
