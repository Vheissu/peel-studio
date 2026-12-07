//! Pitch bend, pressure and note expression reaching a VST3 instrument.

mod fixture;

use fixture::{BLOCK, SR, info};
use peel_dsp::{Device, DeviceEvent, EventKind, ProcessContext};
use peel_host_vst3::Vst3Device;

fn at(offset: u32, kind: EventKind) -> DeviceEvent {
    DeviceEvent { offset, kind }
}

fn on(key: u8, voice: u32) -> DeviceEvent {
    at(
        0,
        EventKind::NoteOn {
            key,
            velocity: 1.0,
            voice,
        },
    )
}

fn off(key: u8, voice: u32) -> DeviceEvent {
    at(
        0,
        EventKind::NoteOff {
            key,
            velocity: 0.0,
            voice,
        },
    )
}

/// Renders a block with `events`, then enough more to measure: the
/// frequency (from upward zero crossings) and peak of the last 0.25 s.
fn measure(dev: &mut Vst3Device, events: &[DeviceEvent]) -> (f32, f32) {
    let ctx = ProcessContext::new(SR);
    let mut out = Vec::new();
    for b in 0..(SR as usize / 4 / BLOCK + 2) {
        let mut l = vec![0.0; BLOCK];
        let mut r = vec![0.0; BLOCK];
        dev.process(&ctx, if b == 0 { events } else { &[] }, &mut l, &mut r);
        if b >= 2 {
            out.extend_from_slice(&l);
        }
    }
    let ups: Vec<usize> = (1..out.len())
        .filter(|&i| out[i - 1] < 0.0 && out[i] >= 0.0)
        .collect();
    let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    if ups.len() < 2 {
        return (0.0, peak);
    }
    let periods = (ups.len() - 1) as f32;
    let hz = periods * SR / (ups[ups.len() - 1] - ups[0]) as f32;
    (hz, peak)
}

fn semitones(hz: f32) -> f32 {
    12.0 * (hz / 440.0).log2()
}

fn near(got: f32, want: f32, what: &str) {
    assert!((got - want).abs() < 0.05, "{what}: {got} (wanted {want})");
}

fn sine() -> Vst3Device {
    Vst3Device::load(info("Peel Test Sine"), SR, BLOCK).expect("load")
}

#[test]
fn channel_bend_moves_the_wheel_within_the_bend_range() {
    let mut dev = sine();
    let (hz, _) = measure(&mut dev, &[on(69, 1)]);
    near(semitones(hz), 0.0, "unbent");
    // One semitone of a two-semitone range: half the wheel.
    let (hz, _) = measure(&mut dev, &[at(0, EventKind::PitchBend { semitones: 1.0 })]);
    near(semitones(hz), 1.0, "bent up");
    // With a range of 12 the same bend is a twelfth of the wheel, and the
    // plugin's own ±2 makes that a sixth of a semitone.
    let (hz, _) = measure(
        &mut dev,
        &[at(0, EventKind::PitchBendRange { semitones: 12.0 })],
    );
    near(semitones(hz), 1.0 / 6.0, "wider range");
    let (hz, _) = measure(&mut dev, &[at(0, EventKind::ResetExpression)]);
    near(semitones(hz), 0.0, "reset");
}

#[test]
fn bend_and_pressure_come_back_after_a_restart() {
    let mut dev = sine();
    measure(
        &mut dev,
        &[
            at(0, EventKind::PitchBend { semitones: -2.0 }),
            at(0, EventKind::ChannelPressure { value: 1.0 }),
        ],
    );
    dev.prepare(SR, BLOCK);
    let (hz, peak) = measure(&mut dev, &[on(69, 1)]);
    near(semitones(hz), -2.0, "bend kept");
    near(peak, 0.25, "pressure kept");
    // A panic forgets them.
    measure(&mut dev, &[at(0, EventKind::AllSoundOff)]);
    let (hz, peak) = measure(&mut dev, &[on(69, 2)]);
    near(semitones(hz), 0.0, "bend cleared");
    near(peak, 0.5, "pressure cleared");
}

#[test]
fn pressure_reaches_the_note_by_its_id() {
    let mut dev = sine();
    let (_, peak) = measure(&mut dev, &[on(60, 7)]);
    near(peak, 0.5, "no pressure");
    let (_, peak) = measure(
        &mut dev,
        &[at(
            0,
            EventKind::PolyPressure {
                key: 60,
                value: 1.0,
            },
        )],
    );
    near(peak, 0.25, "poly pressure on its key");
    let (_, peak) = measure(
        &mut dev,
        &[at(
            0,
            EventKind::PolyPressure {
                key: 61,
                value: 0.0,
            },
        )],
    );
    near(peak, 0.25, "another key's pressure does not touch it");
    let (_, peak) = measure(
        &mut dev,
        &[at(0, EventKind::ChannelPressure { value: 0.5 })],
    );
    near(peak, 0.25, "the larger of channel and note pressure");
}

#[test]
fn a_voice_keeps_its_own_pitch_over_the_channel_bend() {
    let mut dev = sine();
    measure(&mut dev, &[on(69, 3)]);
    let voice = |pitch: f32, pressure: f32| {
        at(
            0,
            EventKind::VoiceExpression {
                voice: 3,
                pitch,
                pressure,
                timbre: 0.5,
            },
        )
    };
    let (hz, peak) = measure(&mut dev, &[voice(5.0, 1.0)]);
    near(semitones(hz), 5.0, "the voice's pitch");
    near(peak, 0.25, "the voice's pressure");
    // The channel bend changes; the voice's pitch is its own and stays.
    let (hz, _) = measure(&mut dev, &[at(0, EventKind::PitchBend { semitones: 1.5 })]);
    near(semitones(hz), 5.0, "still the voice's pitch");
    // Let go of the override: the channel bend applies again.
    let (hz, peak) = measure(
        &mut dev,
        &[at(0, EventKind::ClearVoiceExpression { voice: 3 })],
    );
    near(semitones(hz), 1.5, "back to the channel bend");
    near(peak, 0.5, "and the key's own pressure (none)");
}

#[test]
fn note_offs_carry_the_notes_id() {
    let mut dev = sine();
    // Two notes on one key; letting go of the first leaves the second.
    measure(&mut dev, &[on(64, 10)]);
    let (_, peak) = measure(&mut dev, &[on(64, 11), off(64, 10)]);
    assert!(peak > 0.4, "the second note still sounds: {peak}");
    let (_, peak) = measure(&mut dev, &[off(64, 11)]);
    assert_eq!(peak, 0.0);
    // All notes off lets go of each by its id.
    measure(&mut dev, &[on(67, 12)]);
    let (_, peak) = measure(&mut dev, &[at(0, EventKind::AllNotesOff)]);
    assert_eq!(peak, 0.0);
}

#[test]
fn a_controller_reaches_the_parameter_the_plugin_assigns_it() {
    let mut dev = sine();
    let (_, peak) = measure(&mut dev, &[on(69, 1)]);
    near(peak, 0.5, "the wheel at rest");
    let wheel = |number, value| at(0, EventKind::Controller { number, value });
    let (_, peak) = measure(&mut dev, &[wheel(1, 1.0)]);
    near(peak, 0.25, "the wheel up");
    // Controllers the plugin does not assign change nothing.
    let (_, peak) = measure(&mut dev, &[wheel(2, 0.0), wheel(74, 0.0)]);
    near(peak, 0.25, "other controllers");
    let (_, peak) = measure(&mut dev, &[wheel(1, 0.0)]);
    near(peak, 0.5, "the wheel back down");
}
