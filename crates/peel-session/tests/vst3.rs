//! VST3 plugins inside a session: playback devices, export, saved state.

#[path = "../../peel-host-vst3/tests/fixture/mod.rs"]
mod fixture;

use std::path::Path;
use std::time::{Duration, Instant};

use peel_document::{DeviceInstance, Id};
use peel_session::{ExportSettings, PluginFormat, Session, template};

fn gain_type() -> String {
    fixture::info("Peel Test Gain").type_id()
}

fn export(s: &mut Session, out: &Path) -> Vec<f32> {
    let job = s.export(ExportSettings {
        path: out.to_path_buf(),
        sample_rate: 48_000,
        bits: 32,
        tail_seconds: 0.0,
    });
    let start = Instant::now();
    loop {
        job.idle();
        if let Some(r) = job.take_result() {
            r.expect("export");
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "export timed out"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    peel_media::decode_file(out)
        .expect("decode")
        .left()
        .to_vec()
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

fn session_with(inst: DeviceInstance) -> (Session, Id) {
    let mut project = template::beat_and_melody();
    let dev = inst.id;
    project.mixer.tracks[0].inserts.push(inst);
    let mut s = Session::new_silent(project);
    s.set_vst3_plugins(fixture::infos().to_vec());
    s.tick();
    assert!(s.missing_devices().is_empty(), "{:?}", s.missing_devices());
    (s, dev)
}

fn session_with_gain(gain: f32) -> (Session, Id) {
    let mut inst = DeviceInstance::new(gain_type(), 1);
    inst.params.insert("0".into(), gain);
    session_with(inst)
}

#[test]
fn vst3_plugins_are_listed_beside_clap_ones() {
    let mut s = Session::new_silent(template::beat_and_melody());
    s.set_vst3_plugins(fixture::infos().to_vec());
    let listed: Vec<_> = s
        .plugins()
        .iter()
        .map(|p| (p.name.as_str(), p.format, p.is_instrument()))
        .collect();
    assert_eq!(
        listed,
        [
            ("Peel Test Gain", PluginFormat::Vst3, false),
            ("Peel Test Sine", PluginFormat::Vst3, true)
        ]
    );
    assert!(s.plugins().iter().all(|p| !p.has_gui));
}

#[test]
fn a_vst3_insert_renders_in_exports() {
    let dir = fixture::temp_dir("session-export");
    let mut plain = Session::new_silent(template::beat_and_melody());
    let reference = export(&mut plain, &dir.join("plain.wav"));
    // 0.25 normalised is a gain of 0.5.
    let (mut s, _) = session_with_gain(0.25);
    let halved = export(&mut s, &dir.join("half.wav"));
    assert_eq!(reference.len(), halved.len());
    let ratio = rms(&halved[48_000..48_000 * 8]) / rms(&reference[48_000..48_000 * 8]);
    assert!((ratio - 0.5).abs() < 0.01, "plugin gain 0.5 gives {ratio}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn vst3_state_is_saved_and_restored() {
    let dir = fixture::temp_dir("session-state");
    let (mut s, dev) = session_with_gain(0.5);
    s.set_param(dev, "0", 0.75, 1);
    s.doc.end_gesture();
    s.tick();
    let path = s.save(Some(dir.join("song.peelproj"))).expect("save");
    let saved = peel_project::load(&path).expect("load").project;
    let inst = saved.mixer.tracks[0]
        .inserts
        .iter()
        .find(|d| d.id == dev)
        .expect("insert saved");
    assert!(
        inst.state.as_deref().is_some_and(|b| !b.is_empty()),
        "plugin state saved"
    );
    assert_eq!(inst.params.get("0"), Some(&0.75));

    let mut reopened = Session::new_silent(template::beat_and_melody());
    reopened.set_vst3_plugins(fixture::infos().to_vec());
    reopened.open(&path).expect("open");
    reopened.tick();
    assert!(
        reopened.missing_devices().is_empty(),
        "{:?}",
        reopened.missing_devices()
    );
    assert_eq!(
        reopened.plugin_handle(dev).and_then(|h| h.param(0)),
        Some(0.75)
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_missing_vst3_plugin_is_reported_not_fatal() {
    let id = "vst3:00000000000000000000000000000001";
    let (s, _) = {
        let mut project = template::beat_and_melody();
        project.mixer.tracks[0]
            .inserts
            .push(DeviceInstance::new(id, 1));
        let mut s = Session::new_silent(project);
        s.set_vst3_plugins(fixture::infos().to_vec());
        s.tick();
        (s, ())
    };
    assert_eq!(s.missing_devices(), [id]);
}

#[test]
fn vst3_parameters_use_the_plugins_own_text() {
    let (s, dev) = session_with_gain(0.5);
    let desc = peel_devices::descriptor(&gain_type()).expect("descriptor once loaded");
    let gain = desc.param_by_key("0").expect("gain param");
    assert_eq!(s.param_text(dev, gain, 0.5), "1.00x");
}

#[test]
fn a_change_made_in_the_controller_reaches_the_project_and_survives_a_reopen() {
    let dir = fixture::temp_dir("session-plugin-edit");
    let (mut s, dev) = session_with_gain(0.5);
    let path = s.save(Some(dir.join("song.peelproj"))).expect("save");
    // 0.875 makes the test plugin's controller turn its own knob to 0.375.
    s.set_param(dev, "0", 0.875, 1);
    s.doc.end_gesture();
    s.play();
    let stored = |s: &Session| {
        s.doc.project().mixer.tracks[0]
            .inserts
            .iter()
            .find(|d| d.id == dev)
            .and_then(|d| d.params.get("0").copied())
    };
    let start = Instant::now();
    while stored(&s) != Some(0.375) {
        s.tick();
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the controller's value never reached the project: {:?}",
            stored(&s)
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    s.stop();
    assert_eq!(s.doc.undo_label(), Some("Change Peel Test Gain"));
    assert!(s.doc.is_dirty());
    s.save(Some(path.clone())).expect("save");
    let mut reopened = Session::new_silent(template::beat_and_melody());
    reopened.set_vst3_plugins(fixture::infos().to_vec());
    reopened.open(&path).expect("open");
    reopened.tick();
    assert_eq!(
        reopened.plugin_handle(dev).and_then(|h| h.param(0)),
        Some(0.375)
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_vst3_instrument_plays_its_channel_in_exports() {
    let dir = fixture::temp_dir("session-instrument");
    let mut project = template::beat_and_melody();
    // Only the piano plays, on the test sine.
    for ch in &mut project.channels {
        if ch.name == "Piano" {
            ch.device = DeviceInstance::new(fixture::info("Peel Test Sine").type_id(), 1);
        } else {
            ch.muted = true;
        }
    }
    let mut silent = project.clone();
    for ch in &mut silent.channels {
        ch.muted = true;
    }
    let mut s = Session::new_silent(project);
    s.set_vst3_plugins(fixture::infos().to_vec());
    s.tick();
    assert!(s.missing_devices().is_empty(), "{:?}", s.missing_devices());
    let played = export(&mut s, &dir.join("sine.wav"));
    let mut quiet = Session::new_silent(silent);
    quiet.set_vst3_plugins(fixture::infos().to_vec());
    quiet.tick();
    let none = export(&mut quiet, &dir.join("none.wav"));
    assert!(
        rms(&played) > 0.01,
        "the instrument was silent: {}",
        rms(&played)
    );
    assert!(rms(&none) < 1e-4, "{}", rms(&none));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[cfg(any(target_os = "macos", windows))]
fn a_vst3_editor_opens_and_its_resizes_reach_the_window() {
    use peel_host_clap::ClapWindow;
    let (mut s, dev) = session_with_gain(0.5);
    let handle = s.plugin_handle(dev).expect("loaded").clone();
    let support = handle.window_support();
    assert!(support.embedded && !support.floating);
    assert!(
        handle.open_window(None, 1.0, "Gain").is_err(),
        "VST3 editors only embed"
    );
    let view = std::ptr::NonNull::<u8>::dangling().as_ptr().cast();
    let parent = if cfg!(windows) {
        ClapWindow::Win32(view)
    } else {
        ClapWindow::Cocoa(view)
    };
    let size = handle.open_window(Some(parent), 1.0, "Gain").expect("open");
    assert_eq!((size.width, size.height, size.floating), (420, 320, false));
    // The editor resizes itself (the test plugin does at a gain of 0.625).
    s.set_param(dev, "0", 0.625, 1);
    s.doc.end_gesture();
    s.play();
    let mut events = Vec::new();
    let start = Instant::now();
    while events.is_empty() && start.elapsed() < Duration::from_secs(10) {
        s.tick();
        events.extend(s.take_plugin_window_events());
        std::thread::sleep(Duration::from_millis(5));
    }
    s.stop();
    assert!(
        events
            .iter()
            .any(|(d, e)| *d == dev && *e == peel_session::PluginWindowEvent::Resize(600, 400)),
        "{events:?}"
    );
    handle.close_window();
    assert_eq!(handle.window_size(), None);
}

/// Upward zero crossings: twice the pitch, about twice as many.
fn crossings(x: &[f32]) -> usize {
    (1..x.len())
        .filter(|&i| x[i - 1] < 0.0 && x[i] >= 0.0)
        .count()
}

#[test]
fn recorded_note_pitch_reaches_a_vst3_instrument_in_exports() {
    use peel_document::{ExpressionPoint, NoteExpression, Time};
    let dir = fixture::temp_dir("session-expression");
    let mut project = template::beat_and_melody();
    let mut piano = None;
    for ch in &mut project.channels {
        if ch.name == "Piano" {
            ch.device = DeviceInstance::new(fixture::info("Peel Test Sine").type_id(), 1);
            piano = Some(ch.id);
        } else {
            ch.muted = true;
        }
    }
    let piano = piano.expect("a piano channel");
    let plain = project.clone();
    // Every piano note an octave up through its own recorded pitch.
    for pattern in &mut project.patterns {
        let pattern = std::sync::Arc::make_mut(pattern);
        let notes: Vec<_> = pattern
            .notes
            .iter()
            .filter(|n| n.channel == piano)
            .map(|n| n.id)
            .collect();
        for note in notes {
            pattern.expression.push(NoteExpression {
                note,
                pitch: vec![ExpressionPoint {
                    offset: Time::ZERO,
                    value: 12.0,
                }],
                ..Default::default()
            });
        }
    }
    let render = |project, name: &str| {
        let mut s = Session::new_silent(project);
        s.set_vst3_plugins(fixture::infos().to_vec());
        s.tick();
        assert!(s.missing_devices().is_empty(), "{:?}", s.missing_devices());
        export(&mut s, &dir.join(name))
    };
    let low = render(plain, "plain.wav");
    let high = render(project, "octave.wav");
    let ratio = crossings(&high) as f32 / crossings(&low).max(1) as f32;
    assert!(
        (1.9..2.1).contains(&ratio),
        "an octave up should double the crossings: {ratio}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn an_unmapped_controller_plays_the_instrument_and_a_mapped_one_does_not() {
    use peel_midi_io::MidiEvent;
    use peel_session::{MidiControlTarget, MidiMapping};
    let mut project = template::beat_and_melody();
    let mut piano = None;
    let mut other = None;
    for ch in &mut project.channels {
        if ch.name == "Piano" {
            ch.device = DeviceInstance::new(fixture::info("Peel Test Sine").type_id(), 1);
            piano = Some(ch.id);
        } else {
            other.get_or_insert(ch.id);
        }
    }
    let (piano, other) = (piano.unwrap(), other.unwrap());
    // Levels through the mixer as they are, without the template's effects.
    for track in &mut project.mixer.tracks {
        track.inserts.clear();
    }
    let mut s = Session::new_silent(project);
    s.set_vst3_plugins(fixture::infos().to_vec());
    s.tick();
    assert!(s.missing_devices().is_empty(), "{:?}", s.missing_devices());
    let master = s.project().mixer.tracks[0].id;
    s.set_live_target(Some(piano));
    // The master's peak over the next window that has sound in it.
    let level = |s: &mut Session| {
        let start = Instant::now();
        loop {
            let window = Instant::now();
            while window.elapsed() < Duration::from_millis(60) {
                s.tick();
                std::thread::sleep(Duration::from_millis(5));
            }
            let peak = s.take_track_meter(master).0;
            if peak > 0.0 || start.elapsed() > Duration::from_secs(10) {
                return peak;
            }
        }
    };
    // Waits until the level settles where `want` says, and returns it.
    let settle = |s: &mut Session, what: &str, want: &dyn Fn(f32) -> bool| {
        let start = Instant::now();
        loop {
            let peak = level(s);
            if want(peak) {
                return peak;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "{what}: {peak}");
        }
    };
    s.handle_midi_event(MidiEvent::NoteOn {
        channel: 0,
        key: 69,
        velocity: 127,
    });
    let held = settle(&mut s, "the note sounds", &|p| p > 0.05);
    // Past the attack, two windows agree.
    let held = settle(&mut s, "the note holds", &|p| (p / held - 1.0).abs() < 0.02);
    // The mod wheel, mapped to nothing here, reaches the plugin.
    s.handle_midi_event(MidiEvent::ModWheel {
        channel: 0,
        value: 127,
    });
    let wheel = settle(&mut s, "the wheel halves the level", &|p| {
        (p / held - 0.5).abs() < 0.05
    });
    // Mapped, it moves its target instead and the plugin keeps the wheel up.
    s.add_midi_control_mapping(MidiMapping {
        controller: 1,
        channel: None,
        target: MidiControlTarget::ChannelGain { channel: other },
        min: -60.0,
        max: 12.0,
    })
    .unwrap();
    s.handle_midi_event(MidiEvent::ControlChange {
        channel: 0,
        controller: 1,
        value: 0,
    });
    for _ in 0..4 {
        let mapped = level(&mut s);
        assert!((mapped / wheel - 1.0).abs() < 0.05, "{wheel} then {mapped}");
    }
    // The unmapped moves reach the recording feed once each; the mapped
    // one does not.
    let recorded = s.take_recorded_performance();
    let moves: Vec<_> = recorded
        .iter()
        .filter_map(|e| match e.kind {
            peel_session::RecordedPerformanceKind::Controller { number, value } => {
                Some((e.channel, number, value))
            }
            _ => None,
        })
        .collect();
    assert_eq!(moves, vec![(Some(piano), 1, 1.0)], "{recorded:?}");
}

#[test]
fn recorded_controller_moves_reach_a_vst3_instrument_in_exports() {
    use peel_document::{ControllerLane, ControllerPoint, Time};
    let dir = fixture::temp_dir("session-controllers");
    let mut project = template::beat_and_melody();
    let mut piano = None;
    for ch in &mut project.channels {
        if ch.name == "Piano" {
            ch.device = DeviceInstance::new(fixture::info("Peel Test Sine").type_id(), 1);
            piano = Some(ch.id);
        } else {
            ch.muted = true;
        }
    }
    for track in &mut project.mixer.tracks {
        track.inserts.clear();
    }
    let piano = piano.expect("a piano channel");
    let plain = project.clone();
    // The mod wheel fully up from the top of every pattern the piano plays.
    let mut lanes = 0;
    for pattern in &mut project.patterns {
        let pattern = std::sync::Arc::make_mut(pattern);
        if pattern.notes.iter().any(|n| n.channel == piano) {
            pattern.controllers.push(ControllerLane {
                channel: piano,
                number: 1,
                points: vec![ControllerPoint {
                    position: Time::ZERO,
                    value: 1.0,
                }],
            });
            lanes += 1;
        }
    }
    assert!(lanes > 0);
    let render = |project, name: &str| {
        let mut s = Session::new_silent(project);
        s.set_vst3_plugins(fixture::infos().to_vec());
        s.tick();
        assert!(s.missing_devices().is_empty(), "{:?}", s.missing_devices());
        export(&mut s, &dir.join(name))
    };
    let full = rms(&render(plain, "plain.wav"));
    let wheel = rms(&render(project, "wheel.wav"));
    assert!(full > 0.01, "the piano plays: {full}");
    // Every lane holds the wheel up, so every note is at half level. (This
    // cannot see block-level timing: the plugin keeps the value between
    // clips.)
    assert!(
        (wheel / full - 0.5).abs() < 0.01,
        "the wheel should halve the level: {full} then {wheel}"
    );
    std::fs::remove_dir_all(&dir).ok();
}
