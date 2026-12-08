//! Loads Apple's own Audio Units, which ship with macOS. No other vendor's
//! unit is ever created here.
#![cfg(target_os = "macos")]

use peel_dsp::{Device, DeviceEvent, DeviceKind, EventKind, ProcessContext};
use peel_host_au::{AuDevice, AuPluginInfo, MANUFACTURER_APPLE};

const RATE: f32 = 48_000.0;
const BLOCK: usize = 512;

fn apple(id: &str) -> AuPluginInfo {
    peel_host_au::list_manufacturer(MANUFACTURER_APPLE)
        .into_iter()
        .find(|u| u.id == id)
        .unwrap_or_else(|| panic!("{id} ships with macOS"))
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// Runs `blocks` blocks of a sine at `freq` through `d`; returns the
/// output's RMS over the last half.
fn sine_through(d: &mut AuDevice, freq: f32, blocks: usize) -> f32 {
    let ctx = ProcessContext::new(RATE);
    let mut out = Vec::new();
    let mut t = 0usize;
    for _ in 0..blocks {
        let mut l: Vec<f32> = (0..BLOCK)
            .map(|i| (std::f32::consts::TAU * freq * (t + i) as f32 / RATE).sin() * 0.5)
            .collect();
        let mut r = l.clone();
        d.process(&ctx, &[], &mut l, &mut r);
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
        out.extend_from_slice(&l);
        t += BLOCK;
    }
    rms(&out[out.len() / 2..])
}

fn param_named(d: &AuDevice, part: &str) -> u32 {
    d.descriptor()
        .params
        .iter()
        .find(|p| p.name.to_lowercase().contains(part))
        .unwrap_or_else(|| {
            let names: Vec<_> = d.descriptor().params.iter().map(|p| p.name).collect();
            panic!("no {part} parameter in {names:?}")
        })
        .id
}

#[test]
fn a_lowpass_effect_filters_and_reports_its_parameters() {
    let info = apple("aufx/lpas/appl");
    let mut d = AuDevice::load(&info, RATE, BLOCK).expect("load AULowpass");
    let desc = d.descriptor();
    assert_eq!(desc.type_id, "au:aufx/lpas/appl");
    assert_eq!(desc.kind, DeviceKind::Effect);
    assert_eq!(desc.category, "Audio Unit");
    let cutoff = param_named(&d, "cutoff");
    d.set_param(cutoff, 500.0);
    assert!((d.param(cutoff) - 500.0).abs() < 1.0, "{}", d.param(cutoff));
    let low = sine_through(&mut d, 100.0, 40);
    d.reset();
    let high = sine_through(&mut d, 12_000.0, 40);
    assert!(low > 0.25, "100 Hz passes: {low}");
    assert!(high < low * 0.05, "12 kHz is cut: {high} against {low}");
    let text = d.handle().param_text(cutoff, 500.0).unwrap();
    assert!(text.contains("Hz"), "{text}");
    assert_eq!(d.render_errors(), 0);
    // A block larger than the unit was set up for is split.
    let mut l = vec![0.1f32; BLOCK * 3];
    let mut r = l.clone();
    d.process(&ProcessContext::new(RATE), &[], &mut l, &mut r);
    assert_eq!(d.render_errors(), 0);
    // Re-preparing at another rate keeps it working.
    d.prepare(44_100.0, 256);
    assert!(sine_through(&mut d, 100.0, 40) > 0.25);
    // Not every unit has an offline mode; it renders either way.
    d.set_offline_render(true);
    assert!(sine_through(&mut d, 100.0, 40) > 0.25);
    assert_eq!(d.render_errors(), 0);
}

#[test]
fn state_comes_back_after_a_change() {
    let info = apple("aufx/dely/appl");
    let mut d = AuDevice::load(&info, RATE, BLOCK).expect("load AUDelay");
    let feedback = param_named(&d, "feedback");
    d.set_param(feedback, 12.0);
    let saved = d.handle().save_state().expect("state");
    assert!(!saved.is_empty());
    d.set_param(feedback, 40.0);
    assert!((d.param(feedback) - 40.0).abs() < 1e-3);
    d.handle().load_state(&saved).expect("restore");
    assert!(
        (d.param(feedback) - 12.0).abs() < 1e-3,
        "{}",
        d.param(feedback)
    );
    // A second instance takes the state too.
    let other = AuDevice::load(&info, RATE, BLOCK).unwrap();
    other.load_state(&saved).unwrap();
    assert!((other.param(feedback) - 12.0).abs() < 1e-3);
    assert!(d.handle().load_state(b"not a plist").is_err());
    assert!(
        d.tail_seconds().is_some_and(|t| t > 0.0),
        "{:?}",
        d.tail_seconds()
    );
}

#[test]
fn an_instrument_plays_notes_and_takes_controllers() {
    let info = apple("aumu/dls /appl");
    let mut d = AuDevice::load(&info, RATE, BLOCK).expect("load DLSMusicDevice");
    assert_eq!(d.descriptor().kind, DeviceKind::Instrument);
    let ctx = ProcessContext::new(RATE);
    let level = |d: &mut AuDevice, events: &[DeviceEvent], blocks: usize| {
        let mut out = Vec::new();
        for b in 0..blocks {
            let mut l = vec![0.0f32; BLOCK];
            let mut r = vec![0.0f32; BLOCK];
            d.process(&ctx, if b == 0 { events } else { &[] }, &mut l, &mut r);
            out.extend_from_slice(&l);
            out.extend_from_slice(&r);
        }
        rms(&out)
    };
    let silent = level(&mut d, &[], 4);
    assert_eq!(silent, 0.0);
    let on = |key| DeviceEvent {
        offset: 100,
        kind: EventKind::NoteOn {
            key,
            velocity: 0.9,
            voice: u32::from(key),
        },
    };
    let loud = level(&mut d, &[on(60)], 20);
    assert!(loud > 0.005, "the note sounds: {loud}");
    let off = DeviceEvent {
        offset: 0,
        kind: EventKind::NoteOff {
            key: 60,
            velocity: 0.5,
            voice: 60,
        },
    };
    level(&mut d, &[off], 200);
    let after = level(&mut d, &[], 4);
    assert!(after < loud * 0.01, "it ends: {after}");
    // Channel volume (CC 7) at 0 quiets the next note.
    d.reset();
    let quiet = DeviceEvent {
        offset: 0,
        kind: EventKind::Controller {
            number: 7,
            value: 0.0,
        },
    };
    let muted = level(&mut d, &[quiet, on(64)], 20);
    assert!(muted < loud * 0.05, "{muted} against {loud}");
    assert_eq!(d.render_errors(), 0);
}

#[test]
fn parameters_survive_a_new_block_size_and_offline_mode() {
    let info = apple("aufx/lpas/appl");
    let mut d = AuDevice::load(&info, RATE, BLOCK).unwrap();
    let cutoff = param_named(&d, "cutoff");
    d.set_param(cutoff, 150.0);
    d.set_offline_render(true);
    eprintln!("after offline {}", d.param(cutoff));
    d.prepare(RATE, 1024);
    eprintln!("after prepare {}", d.param(cutoff));
    assert!((d.param(cutoff) - 150.0).abs() < 1.0);
}
