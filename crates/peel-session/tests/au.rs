//! Audio Units inside a session, using only Apple's own units, which ship
//! with macOS.
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use peel_document::{DeviceInstance, Id};
use peel_host_au::{AuPluginInfo, MANUFACTURER_APPLE};
use peel_session::{ExportSettings, PluginFormat, Session, template};

const LOWPASS: &str = "au:aufx/lpas/appl";
const DELAY: &str = "au:aufx/dely/appl";
const DLS: &str = "au:aumu/dls /appl";

fn apple() -> Vec<AuPluginInfo> {
    peel_host_au::list_manufacturer(MANUFACTURER_APPLE)
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("peel-au-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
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
    s.set_au_plugins(apple());
    s.tick();
    assert!(s.missing_devices().is_empty(), "{:?}", s.missing_devices());
    (s, dev)
}

fn param_id(s: &Session, dev: Id, part: &str) -> u32 {
    s.plugin_handle(dev)
        .expect("live")
        .descriptor()
        .params
        .iter()
        .find(|p| p.name.to_lowercase().contains(part))
        .expect(part)
        .id
}

#[test]
fn audio_units_are_listed_with_their_format() {
    let mut s = Session::new_silent(template::beat_and_melody());
    s.set_au_plugins(apple());
    let delay = s
        .plugins()
        .iter()
        .find(|p| p.type_id() == DELAY)
        .expect("AUDelay listed");
    assert_eq!(delay.format, PluginFormat::Au);
    assert!(delay.is_effect() && delay.has_gui);
    assert!(
        s.plugins()
            .iter()
            .any(|p| p.type_id() == DLS && p.is_instrument())
    );
    assert_eq!(PluginFormat::of(DLS), Some(PluginFormat::Au));
}

#[test]
fn an_audio_unit_insert_renders_in_exports() {
    let dir = temp_dir("export");
    let mut plain = Session::new_silent(template::beat_and_melody());
    let reference = export(&mut plain, &dir.join("plain.wav"));
    let (mut s, dev) = session_with(DeviceInstance::new(LOWPASS, 1));
    let cutoff = param_id(&s, dev, "cutoff");
    s.set_param(dev, &cutoff.to_string(), 150.0, 1);
    s.doc.end_gesture();
    // The change reaches the live unit through the engine.
    let start = Instant::now();
    loop {
        s.tick();
        let live = s.plugin_handle(dev).and_then(|h| h.param(cutoff));
        if live.is_some_and(|v| (v - 150.0).abs() < 1.0) {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "live cutoff {live:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let filtered = export(&mut s, &dir.join("lowpass.wav"));
    assert_eq!(reference.len(), filtered.len());
    // The first difference weighs high frequencies, which the filter cuts;
    // most of this mix's level is kick and bass below the cutoff.
    let highs = |x: &[f32]| rms(&x.windows(2).map(|w| w[1] - w[0]).collect::<Vec<_>>());
    let span = 48_000..48_000 * 8;
    let ratio = highs(&filtered[span.clone()]) / highs(&reference[span]);
    // About 0.19 at 150 Hz, against 0.67 at the 6.9 kHz default.
    assert!(ratio < 0.35, "a 150 Hz lowpass leaves {ratio} of the highs");
    assert!(rms(&filtered) > 0.01);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn audio_unit_state_is_saved_and_restored() {
    let dir = temp_dir("state");
    let (mut s, dev) = session_with(DeviceInstance::new(DELAY, 1));
    let feedback = param_id(&s, dev, "feedback");
    s.set_param(dev, &feedback.to_string(), 33.0, 1);
    s.doc.end_gesture();
    s.tick();
    let path = s.save(Some(dir.join("song.peelproj"))).expect("save");
    let saved = peel_project::load(&path).expect("load").project;
    let inst = saved.mixer.tracks[0]
        .inserts
        .iter()
        .find(|d| d.id == dev)
        .expect("insert saved");
    assert!(inst.state.as_deref().is_some_and(|b| !b.is_empty()));

    let mut reopened = Session::new_silent(template::beat_and_melody());
    reopened.set_au_plugins(apple());
    reopened.open(&path).expect("open");
    reopened.tick();
    assert!(
        reopened.missing_devices().is_empty(),
        "{:?}",
        reopened.missing_devices()
    );
    let value = reopened.plugin_handle(dev).and_then(|h| h.param(feedback));
    assert!(value.is_some_and(|v| (v - 33.0).abs() < 1e-3), "{value:?}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_missing_audio_unit_is_reported_not_fatal() {
    // Case matters: this is not AUDelay.
    let id = "au:aufx/DELY/appl";
    let mut project = template::beat_and_melody();
    project.mixer.tracks[0]
        .inserts
        .push(DeviceInstance::new(id, 1));
    let mut s = Session::new_silent(project);
    s.set_au_plugins(apple());
    s.tick();
    assert_eq!(s.missing_devices(), [id]);
}

#[test]
fn an_audio_unit_instrument_plays_its_channel_in_exports() {
    let dir = temp_dir("instrument");
    let mut project = template::beat_and_melody();
    for ch in &mut project.channels {
        if ch.name == "Piano" {
            ch.device = DeviceInstance::new(DLS, 1);
        } else {
            ch.muted = true;
        }
    }
    let mut s = Session::new_silent(project);
    s.set_au_plugins(apple());
    s.tick();
    assert!(s.missing_devices().is_empty(), "{:?}", s.missing_devices());
    let played = export(&mut s, &dir.join("dls.wav"));
    assert!(
        rms(&played) > 0.005,
        "the instrument was silent: {}",
        rms(&played)
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn audio_unit_editors_embed() {
    let (s, dev) = session_with(DeviceInstance::new(DELAY, 1));
    let handle = s.plugin_handle(dev).expect("loaded");
    let support = handle.window_support();
    assert!(support.embedded && !support.floating);
    assert!(
        handle.open_window(None, 1.0, "Delay").is_err(),
        "only embeds"
    );
    // Off the main thread (as tests run) it says so instead of opening.
    let view = std::ptr::NonNull::<u8>::dangling().as_ptr().cast();
    let err = handle
        .open_window(Some(peel_host_clap::ClapWindow::Cocoa(view)), 1.0, "Delay")
        .expect_err("not the main thread");
    assert!(err.contains("main thread"), "{err}");
    assert_eq!(handle.window_size(), None);
}
