mod fixture;

use fixture::{BLOCK, SR, info, infos};
use peel_dsp::{Device, DeviceEvent, EventKind, ProcessContext};
use peel_host_vst3::Vst3Device;

fn run(dev: &mut Vst3Device, events: &[DeviceEvent], input: f32) -> (Vec<f32>, Vec<f32>) {
    let mut l = vec![input; BLOCK];
    let mut r = vec![input; BLOCK];
    dev.process(&ProcessContext::new(SR), events, &mut l, &mut r);
    (l, r)
}

#[test]
fn a_scan_lists_plugins_but_not_their_controllers() {
    let names: Vec<_> = infos()
        .iter()
        .map(|p| (p.name.as_str(), p.instrument))
        .collect();
    assert_eq!(names, [("Peel Test Gain", false), ("Peel Test Sine", true)]);
    let gain = info("Peel Test Gain");
    assert_eq!(gain.vendor, "Peel Test");
    assert_eq!(gain.subcategories, "Fx|Dynamics");
    assert_eq!(gain.id.len(), 32);
}

#[test]
fn a_separate_controller_is_connected_and_hidden_params_stay_out() {
    let mut dev = Vst3Device::load(info("Peel Test Gain"), SR, BLOCK).expect("load");
    let d = dev.descriptor();
    assert_eq!(d.type_id, format!("vst3:{}", info("Peel Test Gain").id));
    assert_eq!(d.params.len(), 1, "the hidden parameter is left out");
    assert_eq!(d.params[0].name, "Gain");
    // Unity at the default; the plugin only applies gain once connected.
    dev.set_param(0, 0.25);
    let (l, r) = run(&mut dev, &[], 0.5);
    assert!(
        (l[100] - 0.25).abs() < 1e-6 && (r[100] - 0.25).abs() < 1e-6,
        "{}",
        l[100]
    );
    // A sample-accurate change through an event.
    let (l, _) = run(
        &mut dev,
        &[DeviceEvent {
            offset: 0,
            kind: EventKind::Param { id: 0, value: 1.0 },
        }],
        0.5,
    );
    assert!((l[10] - 1.0).abs() < 1e-6, "{}", l[10]);
    assert_eq!(dev.param(0), 1.0);
    let handle = dev.handle();
    assert_eq!(handle.param_text(0, 0.5).as_deref(), Some("1.00x"));
}

#[test]
fn the_controller_hears_host_changes_and_state_carries_both_halves() {
    let mut dev = Vst3Device::load(info("Peel Test Gain"), SR, BLOCK).expect("load");
    let handle = dev.handle();
    dev.set_param(0, 0.75);
    run(&mut dev, &[], 0.0);
    handle.idle();
    // The controller now holds 0.75: its state round trip shows it.
    let state = handle.save_state().expect("save");
    let mut other = Vst3Device::load(info("Peel Test Gain"), SR, BLOCK).expect("load");
    other.load_state(&state).expect("restore");
    assert_eq!(
        other.param(0),
        0.75,
        "the controller hears the processor's state"
    );
    let (l, _) = run(&mut other, &[], 0.5);
    assert!(
        (l[0] - 0.75).abs() < 1e-6,
        "the processor took the state: {}",
        l[0]
    );
}

#[test]
fn state_that_is_not_ours_is_refused() {
    let dev = Vst3Device::load(info("Peel Test Gain"), SR, BLOCK).expect("load");
    assert!(dev.load_state(b"something else").is_err());
}

#[test]
fn an_instrument_plays_the_notes_it_is_sent() {
    let mut dev = Vst3Device::load(info("Peel Test Sine"), SR, BLOCK).expect("load");
    let (l, _) = run(&mut dev, &[], 0.0);
    assert!(l.iter().all(|v| *v == 0.0), "silent with no note");
    let on = DeviceEvent {
        offset: 256,
        kind: EventKind::NoteOn {
            key: 69,
            velocity: 1.0,
            voice: 1,
        },
    };
    let (l, r) = run(&mut dev, &[on], 0.0);
    assert!(
        l[..256].iter().all(|v| *v == 0.0),
        "the note starts on time"
    );
    assert!(l[256..].iter().any(|v| v.abs() > 0.3));
    assert_eq!(l, r);
    let off = DeviceEvent {
        offset: 0,
        kind: EventKind::NoteOff {
            key: 69,
            velocity: 0.0,
            voice: 1,
        },
    };
    let (l, _) = run(&mut dev, &[off], 0.0);
    assert!(l.iter().all(|v| *v == 0.0));
}

#[test]
fn preparing_again_keeps_it_playing() {
    let mut dev = Vst3Device::load(info("Peel Test Gain"), SR, BLOCK).expect("load");
    dev.set_param(0, 1.0);
    dev.prepare(44_100.0, 256);
    let mut l = vec![0.25; 256];
    let mut r = vec![0.25; 256];
    dev.process(&ProcessContext::new(44_100.0), &[], &mut l, &mut r);
    assert!((l[0] - 0.5).abs() < 1e-6, "{}", l[0]);
}

#[test]
fn an_edit_in_the_controller_reaches_the_processor() {
    let mut dev = Vst3Device::load(info("Peel Test Gain"), SR, BLOCK).expect("load");
    let handle = dev.handle();
    assert_eq!(handle.idle(), Default::default());
    // Processor state 0.5, controller state the byte that makes it edit.
    let mut blob = b"PV3S".to_vec();
    blob.extend_from_slice(&8u32.to_le_bytes());
    blob.extend_from_slice(&0.5f64.to_le_bytes());
    blob.extend_from_slice(&1u32.to_le_bytes());
    blob.push(7);
    handle.load_state(&blob).expect("restore");
    let idle = handle.idle();
    assert!(idle.params_changed && idle.state_dirty, "{idle:?}");
    assert_eq!(dev.param(0), 0.125);
    let (l, _) = run(&mut dev, &[], 1.0);
    assert!((l[0] - 0.25).abs() < 1e-6, "{}", l[0]);
}

#[test]
fn all_notes_off_lets_go_of_every_held_key() {
    let mut dev = Vst3Device::load(info("Peel Test Sine"), SR, BLOCK).expect("load");
    let on = |key| DeviceEvent {
        offset: 0,
        kind: EventKind::NoteOn {
            key,
            velocity: 1.0,
            voice: u32::from(key),
        },
    };
    let (l, _) = run(&mut dev, &[on(60), on(64)], 0.0);
    assert!(l.iter().any(|v| v.abs() > 0.3));
    let all_off = DeviceEvent {
        offset: 0,
        kind: EventKind::AllNotesOff,
    };
    let (l, _) = run(&mut dev, &[all_off], 0.0);
    assert!(l.iter().all(|v| *v == 0.0), "a note kept playing");
}

/// A stand-in for a native view: the test plugin never draws into it.
#[cfg(any(target_os = "macos", windows))]
fn fake_window() -> peel_host_vst3::Vst3Window {
    let p = std::ptr::NonNull::<u8>::dangling().as_ptr().cast();
    if cfg!(windows) {
        peel_host_vst3::Vst3Window::Win32(p)
    } else {
        peel_host_vst3::Vst3Window::Cocoa(p)
    }
}

#[test]
#[cfg(any(target_os = "macos", windows))]
fn an_editor_opens_resizes_and_closes_before_its_plugin() {
    // Whether there is an editor is only known once one is asked for.
    let sine = Vst3Device::load(info("Peel Test Sine"), SR, BLOCK).expect("load");
    assert!(sine.handle().has_editor());
    let err = sine.handle().open_editor(fake_window(), 1.0).unwrap_err();
    assert!(err.to_string().contains("has no window"), "{err}");
    assert!(!sine.handle().has_editor(), "the sine has no editor");

    let mut dev = Vst3Device::load(info("Peel Test Gain"), SR, BLOCK).expect("load");
    let handle = dev.handle();
    assert!(handle.has_editor());
    assert!(!handle.editor_is_open());
    let size = handle.open_editor(fake_window(), 2.0).expect("open");
    // The size it asked for while attaching, not the one it had before.
    assert_eq!((size.width, size.height, size.resizable), (420, 320, true));
    assert_eq!(handle.idle().gui_resize, None, "already taken");
    assert!(handle.open_editor(fake_window(), 2.0).is_err(), "open once");

    // The user drags the window: the editor keeps within its limits.
    assert_eq!(handle.set_editor_size(1000, 100), Some((800, 150)));
    assert_eq!(handle.editor_size(), Some((800, 150)));

    // The editor resizes itself; the window is told on the next idle.
    dev.set_param(0, 0.625);
    assert_eq!(handle.idle().gui_resize, Some((600, 400)));
    assert_eq!(handle.editor_size(), Some((600, 400)));
    assert_eq!(handle.idle().gui_resize, None);

    handle.close_editor();
    assert!(!handle.editor_is_open());
    assert_eq!(handle.editor_size(), None);
    handle.open_editor(fake_window(), 1.0).expect("opens again");
    // Dropping the plugin with its editor open closes the editor first; the
    // test plugin aborts otherwise.
    drop(handle);
    drop(dev);
}
