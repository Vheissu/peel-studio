//! Session-level tests for audio clips, using WAV files written on the fly.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use peel_document::{AudioAsset, Project, TempoSegment};
use peel_dsp::util::db_to_gain;
use peel_media::{WavFormat, write_wav};

use super::*;
use crate::{ExportSettings, PlayMode};

/// A scratch directory removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "peel-session-audio-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `data[i] = i * 1e-5`, which float WAV stores exactly.
fn ramp_data(frames: usize) -> Vec<f32> {
    (0..frames).map(|i| i as f32 * 1e-5).collect()
}

fn write_ramp(path: &Path, rate: u32, frames: usize) {
    write_wav(path, &[&ramp_data(frames)], rate, WavFormat::FLOAT32).unwrap();
}

fn session() -> Session {
    Session::new_silent(Project::empty("audio"))
}

fn lane(s: &Session, i: usize) -> Id {
    s.project().arrangement().tracks[i].id
}

/// Ticks the session until `done` holds, failing after ten seconds.
fn wait(s: &mut Session, what: &str, mut done: impl FnMut(&mut Session) -> bool) {
    let t0 = Instant::now();
    loop {
        s.tick();
        if done(s) {
            return;
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn export_to(s: &mut Session, path: &Path, rate: u32) -> Result<PathBuf, String> {
    let job = s.export(ExportSettings {
        path: path.to_path_buf(),
        sample_rate: rate,
        bits: 32,
        tail_seconds: 0.1,
    });
    let t0 = Instant::now();
    loop {
        if let Some(result) = job.take_result() {
            return result;
        }
        assert!(t0.elapsed() < Duration::from_secs(20), "export timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn first_clip(s: &Session) -> Clip {
    s.project().arrangement().clips[0].clone()
}

fn clip_parts(clip: &Clip) -> (Id, Id) {
    match clip.content {
        ClipContent::Audio { asset, track, .. } => (asset, track),
        _ => panic!("not an audio clip"),
    }
}

// ---------------------------------------------------------------------
// Adding clips
// ---------------------------------------------------------------------

#[test]
fn adding_a_clip_is_one_undoable_step() {
    let dir = Scratch::new();
    let wav = dir.path("hit.wav");
    write_ramp(&wav, 48_000, 14_400); // 0.3 s = 0.6 beats at 120 BPM
    let mut s = session();
    let lane0 = lane(&s, 0);
    let before = s.project().clone();

    let id = s.add_audio_clip(lane0, Time::beats(2), &wav).unwrap();

    let p = s.project();
    assert_eq!(p.assets.len(), 1);
    let asset = &p.assets[0];
    assert_eq!(asset.name, "hit.wav");
    assert_eq!(
        (asset.sample_rate, asset.channels, asset.frames),
        (48_000, 1, 14_400)
    );
    assert!(!asset.managed);
    // A mixer track named after the lane, feeding the master.
    assert_eq!(p.mixer.tracks.len(), 2);
    let mixer = &p.mixer.tracks[1];
    assert_eq!(mixer.name, "Track 1");
    assert_eq!(mixer.output, None);
    // One clip: starts where asked, covers the file rounded up to a 16th.
    let clip = &p.arrangement().clips[0];
    assert_eq!(clip.id, id);
    assert_eq!(clip.track, lane0);
    assert_eq!(clip.start, Time::beats(2));
    assert_eq!(clip.length, Time::new(3, 4));
    assert_eq!(clip.offset, Time::ZERO);
    assert!(!clip.muted);
    assert_eq!(clip.content, ClipContent::audio(asset.id, mixer.id));
    assert!(s.doc.validate().iter().all(|i| !i.is_error()));
    assert_eq!(s.doc.undo_label(), Some("Add audio clip"));

    // Undo removes the clip, the asset and the mixer track together.
    s.doc.undo();
    assert_eq!(s.project().assets, before.assets);
    assert_eq!(s.project().mixer, before.mixer);
    assert!(s.project().arrangement().clips.is_empty());
    s.doc.redo();
    assert_eq!(s.project().assets.len(), 1);
    assert_eq!(s.project().mixer.tracks.len(), 2);
    assert_eq!(s.project().arrangement().clips.len(), 1);
}

#[test]
fn a_lane_keeps_one_mixer_track_and_a_file_is_one_asset() {
    let dir = Scratch::new();
    let (a, b) = (dir.path("a.wav"), dir.path("b.wav"));
    write_ramp(&a, 48_000, 24_000);
    write_ramp(&b, 48_000, 30_000);
    let mut s = session();
    let (l0, l1) = (lane(&s, 0), lane(&s, 1));

    s.add_audio_clip(l0, Time::ZERO, &a).unwrap();
    s.add_audio_clip(l0, Time::beats(4), &a).unwrap();
    s.add_audio_clip(l0, Time::beats(8), &b).unwrap();
    assert_eq!(s.project().assets.len(), 2, "the same file is one asset");
    assert_eq!(
        s.project().mixer.tracks.len(),
        2,
        "one mixer track per lane"
    );
    let tracks: Vec<Id> = s
        .project()
        .arrangement()
        .clips
        .iter()
        .map(|c| clip_parts(c).1)
        .collect();
    assert!(tracks.iter().all(|t| *t == tracks[0]));

    s.add_audio_clip(l1, Time::ZERO, &a).unwrap();
    assert_eq!(s.project().mixer.tracks.len(), 3);
    assert_eq!(s.project().mixer.tracks[2].name, "Track 2");
    assert_ne!(clip_parts(&s.project().arrangement().clips[3]).1, tracks[0]);
}

#[test]
fn a_lane_adopts_an_unused_mixer_track_of_the_same_name() {
    let dir = Scratch::new();
    let wav = dir.path("a.wav");
    write_ramp(&wav, 48_000, 24_000);
    let mut s = session();
    let l0 = lane(&s, 0);
    let clip = s.add_audio_clip(l0, Time::ZERO, &wav).unwrap();
    // Deleting the clip leaves the lane's track behind; the next clip on the
    // lane reuses it instead of piling up tracks.
    s.doc.edit("Delete clip", |p| {
        p.arrangement_mut().clips.retain(|c| c.id != clip);
    });
    s.add_audio_clip(l0, Time::ZERO, &wav).unwrap();
    assert_eq!(s.project().mixer.tracks.len(), 2);
}

#[test]
fn bad_requests_fail_without_touching_the_project() {
    let dir = Scratch::new();
    let wav = dir.path("a.wav");
    write_ramp(&wav, 48_000, 24_000);
    let text = dir.path("notes.wav");
    std::fs::write(&text, "this is not audio").unwrap();
    let mut s = session();
    let l0 = lane(&s, 0);
    let revision = s.doc.revision();

    assert!(s.add_audio_clip(Id::new(), Time::ZERO, &wav).is_err());
    assert!(s.add_audio_clip(l0, Time::ZERO, &text).is_err());
    assert!(
        s.add_audio_clip(l0, Time::ZERO, &dir.path("missing.wav"))
            .is_err()
    );
    assert_eq!(s.doc.revision(), revision);
    assert!(!s.doc.can_undo());
    assert!(s.project().assets.is_empty());
}

#[test]
fn clip_length_follows_the_tempo_and_rounds_up_to_a_sixteenth() {
    let t120 = TempoMap::constant(120.0);
    assert_eq!(clip_length(&t120, Time::ZERO, 1.0), Time::beats(2));
    assert_eq!(clip_length(&t120, Time::ZERO, 1.01), Time::new(9, 4));
    assert_eq!(clip_length(&t120, Time::ZERO, 0.001), Time::new(1, 4));
    assert_eq!(
        clip_length(&TempoMap::constant(90.0), Time::ZERO, 1.0),
        Time::new(3, 2)
    );
    // The tempo at the clip's own position decides.
    let changing = TempoMap::from_segments(&[
        TempoSegment {
            start: Time::ZERO,
            bpm: 120.0,
            ramp_to: None,
        },
        TempoSegment {
            start: Time::beats(8),
            bpm: 60.0,
            ramp_to: None,
        },
    ]);
    assert_eq!(clip_length(&changing, Time::beats(8), 1.0), Time::beats(1));
    assert_eq!(clip_length(&changing, Time::beats(4), 1.0), Time::beats(2));
}

// ---------------------------------------------------------------------
// Loading and the plan
// ---------------------------------------------------------------------

#[test]
fn audio_reaches_the_plan_and_peaks_when_decoding_finishes() {
    let dir = Scratch::new();
    let wav = dir.path("loop.wav");
    write_ramp(&wav, 48_000, 48_000);
    let mut s = session();
    s.set_mode(PlayMode::Song);
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::beats(1), &wav).unwrap();
    let (asset, _) = clip_parts(&s.project().arrangement().clips[0]);
    assert_eq!(s.project().arrangement().clips[0].id, id);

    // Not decoded yet: the clip is silent and nothing is cached.
    assert!(s.audio_peaks(asset).is_none());
    assert!(s.plan.as_ref().unwrap().audio.is_empty());
    assert!(s.audio_loading(asset));
    assert_eq!(s.asset_duration_seconds(asset), Some(1.0));
    let revision = s.doc.revision();

    wait(&mut s, "audio decoded", |s| s.audio_peaks(asset).is_some());

    assert_eq!(s.doc.revision(), revision, "no document edit was needed");
    assert!(!s.audio_loading(asset));
    let peaks = s.audio_peaks(asset).unwrap();
    assert_eq!(peaks.frames(), 48_000);
    // Frame 0 is silent and the ramp climbs: the last column peaks highest.
    let cols: Vec<(f32, f32)> = peaks.query(0, 48_000, 4).collect();
    assert!(cols[3].1 > cols[0].1);

    let plan = s.plan.as_ref().unwrap();
    assert_eq!(plan.audio.len(), 1);
    let r = &plan.audio[0];
    assert_eq!((r.start_beat, r.end_beat), (1.0, 3.0));
    assert!(Arc::ptr_eq(&r.sample, &s.sample(asset).unwrap()));
    assert_eq!(r.track as usize, plan.tracks.len() - 2, "the lane's track");
    assert_eq!(s.asset_duration_seconds(asset), Some(1.0));
}

#[test]
fn pattern_mode_ignores_clips_but_still_decodes_them() {
    let dir = Scratch::new();
    let wav = dir.path("loop.wav");
    write_ramp(&wav, 48_000, 24_000);
    let mut s = session();
    let l0 = lane(&s, 0);
    s.add_audio_clip(l0, Time::ZERO, &wav).unwrap();
    let (asset, _) = clip_parts(&first_clip(&s));
    // Waveforms are needed whatever the transport plays.
    wait(&mut s, "audio decoded", |s| s.audio_peaks(asset).is_some());
    assert!(matches!(s.mode(), PlayMode::Pattern(_)));
    assert!(s.plan.as_ref().unwrap().audio.is_empty());
    s.set_mode(PlayMode::Song);
    s.tick();
    assert_eq!(s.plan.as_ref().unwrap().audio.len(), 1);
}

#[test]
fn a_file_that_cannot_be_decoded_is_reported_once_and_not_retried() {
    let dir = Scratch::new();
    let broken = dir.path("broken.wav");
    std::fs::write(&broken, "garbage").unwrap();
    let mut s = session();
    s.set_mode(PlayMode::Song);
    // A project that already references a damaged file.
    let asset = Id::new();
    let (lane0, master) = (lane(&s, 0), s.project().mixer.tracks[0].id);
    s.doc.edit("Add broken clip", |p| {
        p.assets.push(AudioAsset {
            id: asset,
            hash: "00".into(),
            name: "broken.wav".into(),
            path: broken.to_string_lossy().into_owned(),
            managed: false,
            sample_rate: 48_000,
            channels: 1,
            frames: 48_000,
            markers: Vec::new(),
            history: Vec::new(),
        });
        p.arrangement_mut().clips.push(Clip {
            id: Id::new(),
            track: lane0,
            start: Time::ZERO,
            length: Time::beats(2),
            offset: Time::ZERO,
            muted: false,
            content: ClipContent::audio(asset, master),
        });
    });
    s.tick();
    assert!(s.audio_loading(asset));

    wait(&mut s, "failure reported", |s| {
        s.audio.failed.contains(&asset)
    });
    assert!(s.notice().is_some_and(|n| n.error));
    assert!(s.audio_peaks(asset).is_none());
    assert!(!s.audio_loading(asset));
    assert!(s.plan.as_ref().unwrap().audio.is_empty());
    // Editing does not queue the broken file again.
    s.doc.edit("Move", |p| {
        p.arrangement_mut().clips[0].start = Time::beats(1);
    });
    s.tick();
    assert!(!s.audio_loading(asset));
}

// ---------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------

/// Project with one audio clip at beat 2, one beat long, starting half a
/// beat into a one second ramp file.
fn clip_session(dir: &Scratch) -> (Session, Id) {
    let wav = dir.path("ramp.wav");
    write_ramp(&wav, 48_000, 48_000);
    let mut s = session();
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::beats(2), &wav).unwrap();
    s.doc.edit("Trim", |p| {
        let clip = &mut p.arrangement_mut().clips[0];
        clip.length = Time::beats(1);
        clip.offset = Time::new(1, 2);
    });
    (s, id)
}

fn read_wav(path: &Path) -> Vec<f32> {
    peel_media::decode_file(path).unwrap().channels.remove(0)
}

#[test]
fn export_places_trimmed_audio_at_the_right_samples() {
    let dir = Scratch::new();
    // Not decoded when the export starts: the export loads it itself.
    let (mut s, _) = clip_session(&dir);
    let out = dir.path("mix.wav");
    export_to(&mut s, &out, 48_000).unwrap();
    let mix = read_wav(&out);

    let ramp = ramp_data(48_000);
    // Beat 2 at 120 BPM is sample 48000; half a beat of offset is 12000
    // frames into the file; the clip is one beat (24000 frames) long.
    let (start, offset, len) = (48_000usize, 12_000usize, 24_000usize);
    assert!(mix[..start].iter().all(|&x| x == 0.0), "silent before");
    for k in 64..len - 64 {
        assert_eq!(mix[start + k], ramp[offset + k], "frame {k}");
    }
    assert!(mix[start] != 0.0, "the first frame is already audible");
    assert!(mix[start + len - 1] != 0.0);
    assert!(mix[start + len..].iter().all(|&x| x == 0.0), "silent after");
}

#[test]
fn export_resamples_decoded_audio_to_the_export_rate() {
    let dir = Scratch::new();
    let (mut s, id) = clip_session(&dir);
    let (asset, _) = clip_parts(&s.project().arrangement().clips[0]);
    assert_eq!(s.project().arrangement().clips[0].id, id);
    // Decoded at the engine's 48 kHz, exported at 44.1 kHz.
    wait(&mut s, "audio decoded", |s| s.audio_peaks(asset).is_some());
    let out = dir.path("mix.wav");
    export_to(&mut s, &out, 44_100).unwrap();
    let mix = read_wav(&out);

    // Beat 2 is sample 44100 at this rate.
    let start = 44_100usize;
    assert!(mix[..start].iter().all(|&x| x == 0.0));
    assert!(mix[start] != 0.0);
    for k in [200usize, 5_000, 12_000, 20_000] {
        // Output frame k is k * 48000/44100 source frames past the offset.
        let want = (12_000.0 + k as f64 * 48_000.0 / 44_100.0) * 1e-5;
        assert!(
            (mix[start + k] as f64 - want).abs() < 1e-3,
            "frame {k}: {} vs {want}",
            mix[start + k]
        );
    }
    let len = 22_050usize;
    assert!(mix[start + len + 10..].iter().all(|&x| x == 0.0));
}

#[test]
fn a_muted_clip_is_not_exported_and_needs_no_file() {
    let dir = Scratch::new();
    let (mut s, _) = clip_session(&dir);
    s.doc
        .edit("Mute", |p| p.arrangement_mut().clips[0].muted = true);
    std::fs::remove_file(dir.path("ramp.wav")).unwrap();
    let out = dir.path("mix.wav");
    export_to(&mut s, &out, 48_000).unwrap();
    assert!(read_wav(&out).iter().all(|&x| x == 0.0));
}

#[test]
fn a_clip_whose_file_is_missing_fails_the_export_by_name() {
    let dir = Scratch::new();
    let (mut s, _) = clip_session(&dir);
    std::fs::remove_file(dir.path("ramp.wav")).unwrap();
    let err = export_to(&mut s, &dir.path("mix.wav"), 48_000).unwrap_err();
    assert!(err.contains("ramp.wav"), "{err}");
    assert!(!dir.path("mix.wav").exists());
}

#[test]
fn the_cli_style_render_includes_clips_too() {
    // `render` is the entry the command-line tool uses: it gets a decoded
    // sample map and no session.
    let dir = Scratch::new();
    let wav = dir.path("ramp.wav");
    write_ramp(&wav, 48_000, 48_000);
    let mut p = Project::empty("cli");
    let master = p.mixer.tracks[0].id;
    let lane = p.arrangement().tracks[0].id;
    let asset = Id::new();
    p.assets.push(AudioAsset {
        id: asset,
        hash: "00".into(),
        name: "ramp.wav".into(),
        path: wav.to_string_lossy().into_owned(),
        managed: false,
        sample_rate: 48_000,
        channels: 1,
        frames: 48_000,
        markers: Vec::new(),
        history: Vec::new(),
    });
    p.arrangement_mut().clips.push(Clip {
        id: Id::new(),
        track: lane,
        start: Time::beats(1),
        length: Time::beats(2),
        offset: Time::ZERO,
        muted: false,
        content: ClipContent::Audio {
            asset,
            gain_db: -6.0,
            reversed: true,
            track: master,
            fade_in: Time::ZERO,
            fade_out: Time::ZERO,
            source_bpm: None,
            take: None,
            pitch: Vec::new(),
        },
    });
    let samples = HashMap::from([(
        asset,
        Arc::new(peel_media::load_for_engine(&wav, 48_000.0).unwrap()),
    )]);
    let out = dir.path("mix.wav");
    let settings = ExportSettings {
        path: out.clone(),
        sample_rate: 48_000,
        bits: 32,
        tail_seconds: 0.0,
    };
    crate::render_to_wav(
        &p,
        &samples,
        &settings,
        &AtomicU32::new(0),
        &AtomicBool::new(false),
    )
    .unwrap();
    let mix = read_wav(&out);
    // Reversed: the first output frame of the clip is the last frame of the
    // two-beat (48000 frame) window, which here is the whole file.
    let gain = db_to_gain(-6.0);
    let ramp = ramp_data(48_000);
    let start = 24_000usize;
    for k in [100usize, 1_000, 30_000, 47_000] {
        let want = ramp[48_000 - 1 - k] * gain;
        assert!(
            (mix[start + k] - want).abs() < 1e-6,
            "frame {k}: {} vs {want}",
            mix[start + k]
        );
    }
}

// ---------------------------------------------------------------------
// Pitch edits
// ---------------------------------------------------------------------

/// A one-second voice-like A3 (MIDI 57).
fn write_voice(path: &Path) {
    let x: Vec<f32> = (0..48_000)
        .map(|i| {
            let t = i as f64 / 48_000.0;
            (1..=10)
                .map(|h| 0.2 / h as f64 * (std::f64::consts::TAU * 220.0 * h as f64 * t).sin())
                .sum::<f64>() as f32
        })
        .collect();
    write_wav(path, &[&x], 48_000, WavFormat::FLOAT32).unwrap();
}

/// Median pitch (MIDI) heard in `x` between two times in seconds.
fn heard_midi(x: &[f32], from: f64, to: f64) -> f32 {
    let t = peel_effects::melody::analyze(x, 48_000.0);
    let mut v: Vec<f32> = t
        .times
        .iter()
        .zip(&t.midi)
        .filter(|(time, m)| {
            let s = **time as f64 / 48_000.0;
            s >= from && s <= to && m.is_finite()
        })
        .map(|(_, m)| *m)
        .collect();
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

fn raise_a_tone(s: &mut Session) {
    s.doc.edit("Pitch", |p| {
        if let ClipContent::Audio { pitch, .. } = &mut p.arrangement_mut().clips[0].content {
            pitch.push(peel_document::PitchEdit {
                start: 0.1,
                end: 0.9,
                shift: 2.0,
                flatten: 0.0,
                centre: 57.0,
            });
        }
    });
}

#[test]
fn a_pitch_edit_plays_a_tuned_copy_and_undo_restores_the_original() {
    let dir = Scratch::new();
    let wav = dir.path("voice.wav");
    write_voice(&wav);
    let mut s = session();
    s.set_mode(PlayMode::Song);
    let l0 = lane(&s, 0);
    s.add_audio_clip(l0, Time::ZERO, &wav).unwrap();
    let (asset, _) = clip_parts(&first_clip(&s));
    wait(&mut s, "decoded", |s| {
        !s.plan.as_ref().unwrap().audio.is_empty()
    });
    let original = s.sample(asset).unwrap();
    let plays = |s: &Session| s.plan.as_ref().unwrap().audio[0].sample.clone();
    assert!(
        Arc::ptr_eq(&plays(&s), &original),
        "no edits: the asset itself"
    );

    raise_a_tone(&mut s);
    // Until the render lands the clip keeps sounding.
    assert_eq!(s.plan.as_ref().unwrap().audio.len(), 1);
    wait(&mut s, "tuned", |s| !Arc::ptr_eq(&plays(s), &original));
    let tuned = plays(&s);
    let midi = heard_midi(&tuned.channels[0], 0.3, 0.7);
    assert!((midi - 59.0).abs() < 0.1, "tuned to {midi}");

    s.doc.undo();
    s.tick();
    assert!(
        Arc::ptr_eq(&plays(&s), &original),
        "undo plays the original"
    );
}

#[test]
fn export_includes_pitch_edits() {
    let dir = Scratch::new();
    let wav = dir.path("voice.wav");
    write_voice(&wav);
    let mut s = session();
    let l0 = lane(&s, 0);
    s.add_audio_clip(l0, Time::ZERO, &wav).unwrap();
    raise_a_tone(&mut s);
    let out = dir.path("mix.wav");
    export_to(&mut s, &out, 48_000).unwrap();
    let mix = read_wav(&out);
    let midi = heard_midi(&mix, 0.3, 0.7);
    assert!((midi - 59.0).abs() < 0.1, "exported at {midi}");
}

#[test]
fn the_pitch_editor_gets_the_notes_of_a_clip() {
    let dir = Scratch::new();
    let wav = dir.path("voice.wav");
    write_voice(&wav);
    let mut s = session();
    let l0 = lane(&s, 0);
    s.add_audio_clip(l0, Time::ZERO, &wav).unwrap();
    let (asset, _) = clip_parts(&first_clip(&s));
    wait(&mut s, "analysed", |s| s.pitch_analysis(asset).is_some());
    let a = s.pitch_analysis(asset).unwrap();
    assert_eq!(a.notes.len(), 1, "{:?}", a.notes);
    assert!((a.notes[0].centre - 57.0).abs() < 0.1);
}

#[test]
fn a_comp_join_between_takes_crossfades_without_a_dip() {
    let dir = Scratch::new();
    let wav = dir.path("steady.wav");
    // A steady level: any dip at a join shows directly.
    write_wav(
        &wav,
        &[&vec![0.5f32; 48_000 * 4]],
        48_000,
        WavFormat::FLOAT32,
    )
    .unwrap();
    let mut s = session();
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::ZERO, &wav).unwrap();
    let group = Id::new();
    s.doc.edit("Takes", |p| {
        let arr = p.arrangement_mut();
        let base = arr.clips[0].clone();
        arr.clips.clear();
        for n in 1..=2u32 {
            let mut c = base.clone();
            if n == 2 {
                c.id = Id::new();
            }
            c.length = Time::beats(8);
            c.muted = n != 2;
            if let ClipContent::Audio { take, .. } = &mut c.content {
                *take = Some(peel_document::Take {
                    group,
                    number: n,
                    active: n == 2,
                    comp: None,
                });
            }
            arr.clips.push(c);
        }
        assert!(arr.comp_take(
            id,
            Time::beats(2),
            Time::beats(4),
            1,
            &TempoMap::constant(120.0)
        ));
    });
    let out = dir.path("mix.wav");
    export_to(&mut s, &out, 48_000).unwrap();
    let mix = read_wav(&out);
    let steady = mix[30_000];
    assert!(steady > 0.3, "the clip sounds: {steady}");
    // Joins at beats 2 and 4 (samples 48000 and 96000).
    for join in [48_000usize, 96_000] {
        let low = mix[join - 4_000..join + 4_000]
            .iter()
            .fold(f32::MAX, |a, &b| a.min(b));
        assert!(low > steady * 0.95, "dip at {join}: {low} vs {steady}");
    }
}

#[test]
fn an_audio_edit_makes_a_new_file_and_undo_goes_back() {
    let dir = Scratch::new();
    let wav = dir.path("steady.wav");
    write_wav(&wav, &[&vec![0.25f32; 48_000]], 48_000, WavFormat::FLOAT32).unwrap();
    let mut s = session();
    s.set_recordings_dir(Some(dir.path("edits")));
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::ZERO, &wav).unwrap();
    let before = first_clip(&s);
    let (old, _) = clip_parts(&before);
    s.edit_audio(id, Some((0.25, 0.5)), crate::AudioEdit::Silence)
        .unwrap();
    assert!(s.audio_edit_busy());
    assert!(
        s.edit_audio(id, None, crate::AudioEdit::Invert).is_err(),
        "one edit at a time"
    );
    wait(&mut s, "edit", |s| !s.audio_edit_busy());
    let after = first_clip(&s);
    let (new, _) = clip_parts(&after);
    assert_ne!(new, old, "the clip plays a new file");
    assert_eq!(s.doc.undo_label(), Some("Silence"));
    // Only the asset changed.
    let mut same = after.clone();
    same.content = before.content.clone();
    assert_eq!(same, before);
    // The new file holds the edit; the source is untouched.
    let asset = s.project().asset(new).unwrap().clone();
    let edited = peel_media::decode_file(s.asset_path(&asset)).unwrap();
    assert_eq!(edited.channels[0].len(), 48_000);
    assert_eq!(edited.channels[0][100], 0.25);
    assert_eq!(edited.channels[0][18_000], 0.0);
    assert_eq!(read_wav(&wav)[18_000], 0.25);
    // Its buffer was ready before the switch, so nothing waits to load.
    assert!(s.sample(new).is_some());
    s.doc.undo();
    assert_eq!(clip_parts(&first_clip(&s)).0, old);
    s.doc.redo();
    assert_eq!(clip_parts(&first_clip(&s)).0, new);
    // An edit that changes nothing adds no undo step.
    let rev = s.doc.revision();
    s.edit_audio(id, Some((0.25, 0.5)), crate::AudioEdit::Gain(0.0))
        .unwrap();
    wait(&mut s, "no-op edit", |s| !s.audio_edit_busy());
    assert_eq!(s.doc.revision(), rev);
}

#[test]
fn a_band_reduction_makes_a_new_file_without_that_band() {
    let dir = Scratch::new();
    let wav = dir.path("tones.wav");
    let rate = 48_000usize;
    let tone =
        |hz: f32, i: usize| 0.3 * (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin();
    let x: Vec<f32> = (0..rate)
        .map(|i| tone(200.0, i) + tone(4_000.0, i))
        .collect();
    write_wav(&wav, &[&x], rate as u32, WavFormat::FLOAT32).unwrap();
    let mut s = session();
    s.set_recordings_dir(Some(dir.path("edits")));
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::ZERO, &wav).unwrap();
    assert!(
        s.edit_audio(id, None, crate::AudioEdit::Repair(None))
            .is_err(),
        "needs a selection"
    );
    assert!(
        s.edit_audio(id, Some((0.0, 1.0)), crate::AudioEdit::Repair(None))
            .is_err(),
        "needs sound beside the selection"
    );
    let edit = crate::AudioEdit::ReduceBand((3_000.0, 5_000.0), 60.0);
    s.edit_audio(id, Some((0.25, 0.75)), edit).unwrap();
    wait(&mut s, "edit", |s| !s.audio_edit_busy());
    assert_eq!(s.doc.undo_label(), Some("Reduce 3.0–5.0 kHz by 60 dB"));
    let (new, _) = clip_parts(&first_clip(&s));
    let asset = s.project().asset(new).unwrap().clone();
    let out = peel_media::decode_file(s.asset_path(&asset)).unwrap();
    let residue: f32 = (18_000..30_000)
        .map(|i| (out.channels[0][i] - tone(200.0, i)).powi(2))
        .sum::<f32>()
        / 12_000.0;
    assert!(
        residue.sqrt() < 0.01,
        "the high tone is gone: {}",
        residue.sqrt()
    );
    assert_eq!(out.channels[0][1_000], x[1_000], "outside is untouched");
}

#[test]
fn edits_are_recorded_and_the_audio_can_go_back_to_an_earlier_version() {
    let dir = Scratch::new();
    let wav = dir.path("steady.wav");
    write_wav(&wav, &[&vec![0.25f32; 48_000]], 48_000, WavFormat::FLOAT32).unwrap();
    let mut s = session();
    s.set_recordings_dir(Some(dir.path("edits")));
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::ZERO, &wav).unwrap();
    let original = clip_parts(&first_clip(&s)).0;
    let run = |s: &mut Session, range, edit| {
        s.edit_audio(id, range, edit).unwrap();
        wait(s, "edit", |s| !s.audio_edit_busy());
        clip_parts(&first_clip(s)).0
    };
    let gained = run(&mut s, None, crate::AudioEdit::Gain(-6.0));
    let silenced = run(&mut s, Some((0.25, 0.5)), crate::AudioEdit::Silence);
    let history = s.project().asset(silenced).unwrap().history.clone();
    let labels: Vec<_> = history.iter().map(|h| h.label.as_str()).collect();
    assert_eq!(labels, ["Gain -6.0 dB", "Silence"]);
    assert_eq!(history[0].from, original);
    assert_eq!(history[1].from, gained);
    assert_eq!(history[1].range, Some((0.25, 0.5)));
    assert!(history.iter().all(|h| !h.reshapes));
    assert!(s.audio_version_refusal(id, 2).is_some(), "already there");

    // A marker added since the edits stays.
    let marker = s.add_audio_marker(silenced, 0.75, None).unwrap();
    s.restore_audio_version(id, 1).unwrap();
    assert_eq!(clip_parts(&first_clip(&s)).0, gained);
    assert_eq!(s.doc.undo_label(), Some("Restore audio after Gain -6.0 dB"));
    let back = s.project().asset(gained).unwrap();
    assert!(back.markers.iter().any(|m| m.id == marker));
    assert_eq!(back.history.len(), 1, "its own history");
    s.restore_audio_version(id, 0).unwrap();
    assert_eq!(clip_parts(&first_clip(&s)).0, original);
    s.doc.undo();
    s.doc.undo();
    assert_eq!(clip_parts(&first_clip(&s)).0, silenced);

    // A cut changes the length: clips cannot simply go back past it.
    let cut = run(&mut s, Some((0.1, 0.2)), crate::AudioEdit::Delete);
    let history = &s.project().asset(cut).unwrap().history;
    assert!(history[2].reshapes);
    let why = s.audio_version_refusal(id, 1).expect("refused");
    assert!(why.contains("Delete audio"), "{why}");
    assert!(s.restore_audio_version(id, 0).is_err());
}

#[test]
fn going_back_leaves_the_marks_of_a_file_another_clip_plays() {
    let dir = Scratch::new();
    let wav = dir.path("steady.wav");
    write_wav(&wav, &[&vec![0.25f32; 48_000]], 48_000, WavFormat::FLOAT32).unwrap();
    let mut s = session();
    s.set_recordings_dir(Some(dir.path("edits")));
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::ZERO, &wav).unwrap();
    let original = clip_parts(&first_clip(&s)).0;
    s.add_audio_clip(l0, Time::beats(16), &wav).unwrap();
    let kept = s.add_audio_marker(original, 0.1, None).unwrap();
    s.edit_audio(id, None, crate::AudioEdit::Gain(-6.0))
        .unwrap();
    wait(&mut s, "edit", |s| !s.audio_edit_busy());
    let edited = clip_parts(&first_clip(&s)).0;
    s.add_audio_marker(edited, 0.5, None).unwrap();
    s.restore_audio_version(id, 0).unwrap();
    let marks: Vec<Id> = s
        .project()
        .asset(original)
        .unwrap()
        .markers
        .iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(marks, [kept], "the other clip's file keeps its own marks");
}

#[test]
fn an_earlier_version_still_plays_after_saving_and_reopening() {
    let dir = Scratch::new();
    let wav = dir.path("steady.wav");
    write_wav(&wav, &[&vec![0.25f32; 48_000]], 48_000, WavFormat::FLOAT32).unwrap();
    let project = dir.path("song.peel");
    let mut s = session();
    s.set_recordings_dir(Some(dir.path("edits")));
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::ZERO, &wav).unwrap();
    // Edited before the first save: the files start as working files.
    for edit in [crate::AudioEdit::Gain(-6.0), crate::AudioEdit::Normalize] {
        s.edit_audio(id, None, edit).unwrap();
        wait(&mut s, "edit", |s| !s.audio_edit_busy());
    }
    let project = s.save(Some(project.clone())).expect("save");
    drop(s);
    let mut s = session();
    s.set_recordings_dir(Some(dir.path("edits")));
    s.open(&project).expect("reopen");
    let id = first_clip(&s).id;
    for version in [1, 0] {
        assert_eq!(
            s.audio_version_refusal(id, version),
            None,
            "version {version}"
        );
        s.restore_audio_version(id, version).unwrap();
        let asset = clip_parts(&first_clip(&s)).0;
        wait(&mut s, "load", |s| s.sample(asset).is_some());
    }
}

#[test]
fn an_audio_edit_moves_a_whole_comp_to_the_new_file() {
    let dir = Scratch::new();
    let wav = dir.path("takes.wav");
    write_wav(
        &wav,
        &[&vec![0.5f32; 48_000 * 4]],
        48_000,
        WavFormat::FLOAT32,
    )
    .unwrap();
    let mut s = session();
    s.set_recordings_dir(Some(dir.path("edits")));
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::ZERO, &wav).unwrap();
    let other = s.add_audio_clip(l0, Time::beats(32), &wav).unwrap();
    let group = Id::new();
    s.doc.edit("Takes", |p| {
        let arr = p.arrangement_mut();
        let base = arr.clips.iter().find(|c| c.id == id).unwrap().clone();
        arr.clips.retain(|c| c.id != id);
        for n in 1..=2u32 {
            let mut c = base.clone();
            if n == 2 {
                c.id = Id::new();
            }
            c.length = Time::beats(8);
            c.muted = n != 2;
            if let ClipContent::Audio { take, .. } = &mut c.content {
                *take = Some(peel_document::Take {
                    group,
                    number: n,
                    active: n == 2,
                    comp: None,
                });
            }
            arr.clips.push(c);
        }
        assert!(arr.comp_take(
            id,
            Time::beats(2),
            Time::beats(4),
            1,
            &TempoMap::constant(120.0)
        ));
    });
    let targets = s.audio_edit_targets(id);
    assert!(targets.len() >= 4, "every take piece: {}", targets.len());
    assert!(
        !targets.contains(&other),
        "a separate use keeps the original"
    );
    s.edit_audio(id, None, crate::AudioEdit::Gain(-6.0))
        .unwrap();
    wait(&mut s, "edit", |s| !s.audio_edit_busy());
    let arr = s.project().arrangement();
    let asset_of = |c: Id| match arr.clips.iter().find(|x| x.id == c).unwrap().content {
        ClipContent::Audio { asset, .. } => asset,
        _ => unreachable!(),
    };
    let new = asset_of(id);
    assert!(targets.iter().all(|t| asset_of(*t) == new));
    assert_ne!(asset_of(other), new);
}

#[test]
fn an_audio_edit_in_a_saved_project_is_managed_and_reopens() {
    let dir = Scratch::new();
    let wav = dir.path("steady.wav");
    write_wav(&wav, &[&vec![0.25f32; 48_000]], 48_000, WavFormat::FLOAT32).unwrap();
    let project = dir.path("song.peel");
    let mut s = session();
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::ZERO, &wav).unwrap();
    s.save(Some(project.clone())).expect("save");
    s.edit_audio(id, None, crate::AudioEdit::Gain(-6.0))
        .unwrap();
    wait(&mut s, "edit", |s| !s.audio_edit_busy());
    let (new, _) = clip_parts(&first_clip(&s));
    let asset = s.project().asset(new).unwrap().clone();
    assert!(asset.managed, "copied into the project's media");
    let path = s.asset_path(&asset);
    assert!(path.exists());
    // The working file went once the managed copy was made.
    let leftovers: Vec<_> = std::fs::read_dir(s.recordings_dir())
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    assert!(
        leftovers
            .iter()
            .all(|p| !p.to_string_lossy().contains("edit-")),
        "{leftovers:?}"
    );
    s.doc.undo();
    s.doc.redo();
    let saved = s.save(None).expect("save again");
    let mut t = session();
    t.open(&saved).expect("reopen");
    let (reopened, _) = clip_parts(&first_clip(&t));
    assert_eq!(reopened, new);
    let a = t.project().asset(new).unwrap().clone();
    let got = peel_media::decode_file(t.asset_path(&a)).unwrap();
    assert!((got.channels[0][100] - 0.25 * db_to_gain(-6.0)).abs() < 1e-6);
}

#[test]
fn a_crop_and_a_delete_keep_what_is_heard_in_place() {
    let dir = Scratch::new();
    let wav = dir.path("ramp.wav");
    // Two seconds (four beats at 120) of a ramp: every sample is distinct,
    // so a misplaced sample shows.
    write_ramp(&wav, 48_000, 96_000);
    let mut s = session();
    s.set_recordings_dir(Some(dir.path("edits")));
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::beats(2), &wav).unwrap();
    let before = read_wav(&export_to(&mut s, &dir.path("a.wav"), 48_000).unwrap());

    // Crop to 0.5..1.5 s of the file: song time 1.5..2.5 s keeps its audio.
    s.edit_audio(id, Some((0.5, 1.5)), crate::AudioEdit::Crop)
        .unwrap();
    wait(&mut s, "crop", |s| !s.audio_edit_busy());
    assert_eq!(s.doc.undo_label(), Some("Crop audio"));
    let after = read_wav(&export_to(&mut s, &dir.path("b.wav"), 48_000).unwrap());
    // Clip starts at 1 s (beat 2); file 0.5 s sounds at 1.5 s = sample 72000.
    for i in [73_000usize, 96_000, 118_000] {
        assert!(
            (after[i] - before[i]).abs() < 1e-6,
            "sample {i}: {} vs {}",
            after[i],
            before[i]
        );
    }
    assert!(after[60_000].abs() < 1e-9, "the trimmed front is gone");
    assert!(after[124_000].abs() < 1e-9, "the trimmed end is gone");

    // Undo, then delete 0.5..1.0 s: what followed moves half a second
    // earlier.
    s.doc.undo();
    s.edit_audio(id, Some((0.5, 1.0)), crate::AudioEdit::Delete)
        .unwrap();
    wait(&mut s, "delete", |s| !s.audio_edit_busy());
    let cut = read_wav(&export_to(&mut s, &dir.path("c.wav"), 48_000).unwrap());
    assert!(
        (cut[60_000] - before[60_000]).abs() < 1e-6,
        "before the cut"
    );
    assert!(
        (cut[100_000] - before[124_000]).abs() < 1e-6,
        "after the cut"
    );
    let c = first_clip(&s);
    assert_eq!(c.start, Time::beats(2));
    assert_eq!(c.length, Time::beats(3));

    // Refusals: no selection, or a selection outside the clip's part.
    assert!(s.edit_audio(id, None, crate::AudioEdit::Crop).is_err());
    assert!(
        s.edit_audio(id, Some((1.6, 1.9)), crate::AudioEdit::Crop)
            .is_err()
    );
}

#[test]
fn a_cropped_clip_reopens_at_the_same_times() {
    let dir = Scratch::new();
    let wav = dir.path("ramp.wav");
    write_ramp(&wav, 48_000, 96_000);
    let mut s = session();
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::beats(2), &wav).unwrap();
    s.save(Some(dir.path("song.peelproj"))).expect("save");
    // An odd stretch, so the new start and offset are off any grid.
    s.edit_audio(id, Some((0.3131, 1.4747)), crate::AudioEdit::Crop)
        .unwrap();
    wait(&mut s, "crop", |s| !s.audio_edit_busy());
    let cropped = first_clip(&s);
    assert_ne!(cropped.start, Time::beats(2));
    let saved = s.save(None).expect("save again");
    let mut t = session();
    t.open(&saved).expect("reopen");
    let back = first_clip(&t);
    assert_eq!(
        (back.start, back.offset, back.length),
        (cropped.start, cropped.offset, cropped.length)
    );
}

#[test]
fn a_crop_on_a_clip_following_the_tempo_keeps_its_audio_in_place() {
    let dir = Scratch::new();
    let wav = dir.path("burst.wav");
    // Two seconds: quiet, a 440 Hz burst at 1.0..1.5 s, quiet.
    let rate = 48_000usize;
    let data: Vec<f32> = (0..2 * rate)
        .map(|i| {
            let t = i as f32 / rate as f32;
            if (1.0..1.5).contains(&t) {
                0.5 * (t * 440.0 * std::f32::consts::TAU).sin()
            } else {
                0.0
            }
        })
        .collect();
    write_wav(&wav, &[&data], rate as u32, WavFormat::FLOAT32).unwrap();
    let mut s = session();
    s.set_recordings_dir(Some(dir.path("edits")));
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::beats(2), &wav).unwrap();
    // Recorded at 60 bpm: at 120 the whole file sounds in one second, so
    // the burst plays at 1.5..1.75 s of the song.
    s.doc.edit("Follow", |p| {
        let c = p
            .arrangement_mut()
            .clips
            .iter_mut()
            .find(|c| c.id == id)
            .unwrap();
        c.length = Time::beats(2);
        if let ClipContent::Audio { source_bpm, .. } = &mut c.content {
            *source_bpm = Some(60.0);
        }
    });
    let rms = |x: &[f32], a: f64, b: f64| {
        let j = ((b * rate as f64) as usize).min(x.len());
        let i = ((a * rate as f64) as usize).min(j - 1);
        (x[i..j].iter().map(|v| v * v).sum::<f32>() / (j - i) as f32).sqrt()
    };
    let before = read_wav(&export_to(&mut s, &dir.path("a.wav"), 48_000).unwrap());
    assert!(rms(&before, 1.55, 1.7) > 0.2, "the burst plays");
    assert_eq!(
        s.cut_refusal(id, (0.75, 1.75), crate::AudioEdit::Crop),
        None
    );
    s.edit_audio(id, Some((0.75, 1.75)), crate::AudioEdit::Crop)
        .unwrap();
    wait(&mut s, "crop", |s| !s.audio_edit_busy());
    let c = first_clip(&s);
    assert_eq!(c.start, Time::new(11, 4), "file 0.75 s sat at song 1.375 s");
    assert_eq!(c.length, Time::beats(1));
    let after = read_wav(&export_to(&mut s, &dir.path("b.wav"), 48_000).unwrap());
    assert!(rms(&after, 1.55, 1.7) > 0.2, "the burst still plays there");
    assert!(rms(&after, 1.0, 1.24) < 1e-6, "the front is gone");
    assert!(rms(&after, 1.88, 2.0) < 1e-6, "the end is gone");
}

#[test]
fn copied_audio_pastes_in_at_a_point_or_over_a_selection() {
    let dir = Scratch::new();
    let wav = dir.path("ramp.wav");
    write_ramp(&wav, 48_000, 96_000);
    let mut s = session();
    s.set_recordings_dir(Some(dir.path("edits")));
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::beats(2), &wav).unwrap();
    wait(&mut s, "decode", |s| {
        let a = match first_clip(s).content {
            ClipContent::Audio { asset, .. } => asset,
            _ => unreachable!(),
        };
        s.sample(a).is_some()
    });
    let before = read_wav(&export_to(&mut s, &dir.path("a.wav"), 48_000).unwrap());
    assert!(
        s.edit_audio(id, Some((1.0, 1.0)), crate::AudioEdit::Paste)
            .is_err(),
        "nothing copied yet"
    );
    s.copy_audio(id, (0.25, 0.5)).unwrap();
    assert_eq!(s.audio_clipboard_seconds(), Some(0.25));

    // In at file 1.0 s: the clip grows by half a beat and what followed
    // moves a quarter second later.
    s.edit_audio(id, Some((1.0, 1.0)), crate::AudioEdit::Paste)
        .unwrap();
    wait(&mut s, "paste", |s| !s.audio_edit_busy());
    assert_eq!(s.doc.undo_label(), Some("Paste audio"));
    let c = first_clip(&s);
    assert_eq!((c.start, c.length), (Time::beats(2), Time::new(9, 2)));
    let after = read_wav(&export_to(&mut s, &dir.path("b.wav"), 48_000).unwrap());
    // Clip at 1 s: file 1.0 s sat at 2.0 s (sample 96 000).
    assert!(
        (after[90_000] - before[90_000]).abs() < 1e-6,
        "before the paste"
    );
    assert!(
        (after[96_000 + 12_000 + 2_000] - before[96_000 + 2_000]).abs() < 1e-6,
        "after it, a quarter second later"
    );
    assert!(
        (after[96_000 + 6_000] - before[48_000 + 12_000 + 6_000]).abs() < 1e-6,
        "the copy in the gap"
    );

    // Undo, then paste over 1.0..1.5 s: a quarter second shorter.
    s.doc.undo();
    s.edit_audio(id, Some((1.0, 1.5)), crate::AudioEdit::Paste)
        .unwrap();
    wait(&mut s, "replace", |s| !s.audio_edit_busy());
    assert_eq!(first_clip(&s).length, Time::new(7, 2));
}

#[test]
fn a_crop_and_a_delete_on_a_reversed_clip_keep_what_is_heard_in_place() {
    let dir = Scratch::new();
    let wav = dir.path("ramp.wav");
    write_ramp(&wav, 48_000, 96_000);
    let mut s = session();
    s.set_recordings_dir(Some(dir.path("edits")));
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::beats(2), &wav).unwrap();
    s.doc.edit("Reverse", |p| {
        let c = p
            .arrangement_mut()
            .clips
            .iter_mut()
            .find(|c| c.id == id)
            .unwrap();
        if let ClipContent::Audio { reversed, .. } = &mut c.content {
            *reversed = true;
        }
    });
    // Song 1..3 s plays the file from 2 s back to 0.
    let before = read_wav(&export_to(&mut s, &dir.path("a.wav"), 48_000).unwrap());

    // Crop to file 0.5..1.5 s: it played at song 1.5..2.5 s and still does.
    assert_eq!(s.cut_refusal(id, (0.5, 1.5), crate::AudioEdit::Crop), None);
    s.edit_audio(id, Some((0.5, 1.5)), crate::AudioEdit::Crop)
        .unwrap();
    wait(&mut s, "crop", |s| !s.audio_edit_busy());
    assert_eq!(first_clip(&s).start, Time::beats(3));
    let after = read_wav(&export_to(&mut s, &dir.path("b.wav"), 48_000).unwrap());
    for i in [73_000usize, 96_000, 118_000] {
        assert!(
            (after[i] - before[i]).abs() < 1e-6,
            "sample {i}: {} vs {}",
            after[i],
            before[i]
        );
    }
    assert!(after[60_000].abs() < 1e-9, "the end of the file is gone");

    // Undo, then delete file 0.5..1.0 s (song 2.0..2.5 s): what played
    // before it stays, what came after moves half a second earlier.
    s.doc.undo();
    s.edit_audio(id, Some((0.5, 1.0)), crate::AudioEdit::Delete)
        .unwrap();
    wait(&mut s, "delete", |s| !s.audio_edit_busy());
    let cut = read_wav(&export_to(&mut s, &dir.path("c.wav"), 48_000).unwrap());
    assert!(
        (cut[60_000] - before[60_000]).abs() < 1e-6,
        "before the cut"
    );
    assert!(
        (cut[100_000] - before[124_000]).abs() < 1e-6,
        "after the cut"
    );
    let c = first_clip(&s);
    assert_eq!((c.start, c.length), (Time::beats(2), Time::beats(3)));
}

#[test]
fn a_paste_over_the_clips_whole_part_becomes_the_clip() {
    let dir = Scratch::new();
    let wav = dir.path("odd.wav");
    // 44.1 kHz, an odd number of frames: not a whole number of beats.
    write_ramp(&wav, 44_100, 88_201);
    let mut s = session();
    s.set_recordings_dir(Some(dir.path("edits")));
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::beats(2), &wav).unwrap();
    wait(&mut s, "decode", |s| {
        let a = match first_clip(s).content {
            ClipContent::Audio { asset, .. } => asset,
            _ => unreachable!(),
        };
        s.sample(a).is_some()
    });
    s.copy_audio(id, (0.5, 0.75)).unwrap();
    let whole = (0.0, 88_201.0 / 44_100.0);
    assert_eq!(s.cut_refusal(id, whole, crate::AudioEdit::Paste), None);
    s.edit_audio(id, Some(whole), crate::AudioEdit::Paste)
        .unwrap();
    wait(&mut s, "paste", |s| !s.audio_edit_busy());
    assert_eq!(s.doc.undo_label(), Some("Paste audio"));
    let c = first_clip(&s);
    assert_eq!(c.start, Time::beats(2));
    // A quarter second at 120 bpm is half a beat; the clip also keeps the
    // silence it ran on past the file's end (it was placed a whole number
    // of quarter beats long).
    let overhang = 17.0 / 4.0 - 2.0 * 88_201.0 / 44_100.0;
    assert!(
        (c.length.as_f64() - (0.5 + overhang)).abs() < 1e-3,
        "{:?}",
        c.length
    );
}

#[test]
fn a_selection_becomes_a_new_clip_after_the_clip() {
    let dir = Scratch::new();
    let wav = dir.path("ramp.wav");
    write_ramp(&wav, 48_000, 96_000);
    let mut s = session();
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::beats(2), &wav).unwrap();
    // Something in the way on the next bar.
    s.add_audio_clip(l0, Time::beats(8), &wav).unwrap();
    assert!(s.clip_from_audio(id, (0.5, 0.5)).is_err(), "no selection");
    let new = s.clip_from_audio(id, (0.5, 1.0)).unwrap();
    assert_eq!(s.doc.undo_label(), Some("New clip from selection"));
    let c = s
        .project()
        .arrangement()
        .clips
        .iter()
        .find(|c| c.id == new)
        .unwrap()
        .clone();
    assert_eq!(c.track, l0);
    assert_eq!(
        (c.start, c.length, c.offset),
        (Time::beats(12), Time::beats(1), Time::beats(1))
    );
    // Song 6.2 s plays file 0.7 s.
    let out = read_wav(&export_to(&mut s, &dir.path("a.wav"), 48_000).unwrap());
    let i = (6.2 * 48_000.0) as usize;
    assert!(
        (out[i] - ramp_data(96_000)[33_600]).abs() < 1e-6,
        "{}",
        out[i]
    );
}

#[test]
fn reverse_turns_the_clips_part_around_and_its_pitch_edits_with_it() {
    let dir = Scratch::new();
    let wav = dir.path("ramp.wav");
    write_ramp(&wav, 48_000, 96_000);
    let mut s = session();
    s.set_recordings_dir(Some(dir.path("edits")));
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::beats(2), &wav).unwrap();
    let edit = |start: f64, end: f64| peel_document::PitchEdit {
        start,
        end,
        shift: 1.0,
        flatten: 0.0,
        centre: 60.0,
    };
    // Plays file 0.5..1.5 s, with an edit inside and one across its end.
    s.doc.edit("Setup", |p| {
        let c = p
            .arrangement_mut()
            .clips
            .iter_mut()
            .find(|c| c.id == id)
            .unwrap();
        c.offset = Time::beats(1);
        c.length = Time::beats(2);
        if let ClipContent::Audio { pitch, .. } = &mut c.content {
            *pitch = vec![edit(0.6, 0.7), edit(1.4, 1.6)];
        }
    });
    assert_eq!(s.clip_file_window(id), Some((0.5, 1.5)));
    s.edit_audio(id, None, crate::AudioEdit::Reverse).unwrap();
    wait(&mut s, "reverse", |s| !s.audio_edit_busy());
    assert_eq!(s.doc.undo_label(), Some("Reverse audio"));
    let c = first_clip(&s);
    assert_eq!((c.offset, c.length), (Time::beats(1), Time::beats(2)));
    let ClipContent::Audio { asset, pitch, .. } = &c.content else {
        unreachable!()
    };
    assert_eq!(pitch.len(), 1, "the straddling edit goes: {pitch:?}");
    assert!((pitch[0].start - 1.3).abs() < 1e-9 && (pitch[0].end - 1.4).abs() < 1e-9);
    // Only the clip's part of the file turned around.
    let asset = *asset;
    wait(&mut s, "decode", |s| s.sample(asset).is_some());
    let buf = s.sample(asset).unwrap();
    let ramp = ramp_data(96_000);
    assert_eq!(buf.channels[0][10_000], ramp[10_000], "before the part");
    assert_eq!(buf.channels[0][90_000], ramp[90_000], "after it");
    assert!(
        (buf.channels[0][48_000] - ramp[47_999]).abs() < 1e-6,
        "the middle"
    );
}

#[test]
fn markers_and_regions_save_follow_edits_and_become_clips() {
    let dir = Scratch::new();
    let wav = dir.path("ramp.wav");
    write_ramp(&wav, 48_000, 96_000);
    let mut s = session();
    s.set_recordings_dir(Some(dir.path("edits")));
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::beats(2), &wav).unwrap();
    let asset = |s: &Session| match first_clip(s).content {
        ClipContent::Audio { asset, .. } => asset,
        _ => unreachable!(),
    };
    let a = asset(&s);
    let m = s.add_audio_marker(a, 0.25, None).unwrap();
    assert_eq!(s.doc.undo_label(), Some("Add marker"));
    s.add_audio_marker(a, 1.5, Some(1.0)).unwrap();
    s.add_audio_marker(a, 0.5, Some(0.75)).unwrap();
    assert!(
        s.add_audio_marker(a, 0.5, Some(0.5)).is_err(),
        "an empty region"
    );
    // After a removal the next name is not a repeat.
    let gone = s.add_audio_marker(a, 0.1, None).unwrap();
    s.remove_audio_marker(a, m);
    let next = s.add_audio_marker(a, 0.3, None).unwrap();
    let name = |s: &Session, id| {
        s.project()
            .asset(a)
            .unwrap()
            .markers
            .iter()
            .find(|m| m.id == id)
            .unwrap()
            .name
            .clone()
    };
    assert_eq!(
        (name(&s, gone), name(&s, next)),
        ("Marker 2".to_string(), "Marker 3".to_string())
    );
    s.remove_audio_marker(a, gone);
    let m = next;
    s.rename_audio_marker(a, m, "Downbeat");
    let names: Vec<String> = s
        .project()
        .asset(a)
        .unwrap()
        .markers
        .iter()
        .map(|m| m.name.clone())
        .collect();
    assert_eq!(names, ["Downbeat", "Region 2", "Region 1"], "in file order");

    // Two regions, two clips, one undo step.
    let before = s.project().arrangement().clips.len();
    assert_eq!(s.regions_to_clips(id), Ok(2));
    assert_eq!(s.doc.undo_label(), Some("Regions to clips"));
    assert_eq!(s.project().arrangement().clips.len(), before + 2);
    s.doc.undo();

    // A crop to 0.4..1.6 s keeps the regions, shifted; the marker before
    // goes.
    s.edit_audio(id, Some((0.4, 1.6)), crate::AudioEdit::Crop)
        .unwrap();
    wait(&mut s, "crop", |s| !s.audio_edit_busy());
    let b = asset(&s);
    assert_ne!(a, b);
    let spans: Vec<(f64, Option<f64>)> = s
        .project()
        .asset(b)
        .unwrap()
        .markers
        .iter()
        .map(|m| {
            (
                (m.start * 1e6).round() / 1e6,
                m.end.map(|e| (e * 1e6).round() / 1e6),
            )
        })
        .collect();
    assert_eq!(spans, [(0.1, Some(0.35)), (0.6, Some(1.1))]);
    assert_eq!(
        s.project().asset(a).unwrap().markers.len(),
        3,
        "the original keeps its own"
    );

    // Saved, they come back, and the file says it needs a newer reader.
    let saved = s.save(Some(dir.path("song.peelproj"))).expect("save");
    let manifest = peel_project::read_manifest(&saved).expect("manifest");
    assert_eq!(manifest.schema, peel_document::AUDIO_MARKERS_SCHEMA);
    assert!(
        manifest
            .required_capabilities
            .iter()
            .any(|c| c == "audio_markers")
    );
    let mut t = session();
    t.open(&saved).expect("reopen");
    // Both files come back with exactly their own markers.
    let sig = |s: &Session| {
        let mut v: Vec<Vec<(String, f64, Option<f64>)>> = s
            .project()
            .assets
            .iter()
            .map(|a| {
                a.markers
                    .iter()
                    .map(|m| (m.name.clone(), m.start, m.end))
                    .collect()
            })
            .collect();
        v.sort_by_key(|m| m.len());
        v
    };
    assert_eq!(sig(&t), sig(&s));
    assert_eq!(sig(&t).iter().map(Vec::len).collect::<Vec<_>>(), [2, 3]);
}

#[test]
fn regions_export_as_files_and_become_samplers() {
    let dir = Scratch::new();
    let wav = dir.path("ramp.wav");
    write_ramp(&wav, 48_000, 96_000);
    let mut s = session();
    s.set_recordings_dir(Some(dir.path("edits")));
    let l0 = lane(&s, 0);
    s.add_audio_clip(l0, Time::beats(2), &wav).unwrap();
    let a = match first_clip(&s).content {
        ClipContent::Audio { asset, .. } => asset,
        _ => unreachable!(),
    };
    assert!(
        s.export_regions(a, &dir.path("out")).is_err(),
        "no regions yet"
    );
    s.add_audio_marker(a, 0.25, Some(0.5)).unwrap();
    s.add_audio_marker(a, 1.0, Some(1.5)).unwrap();
    s.add_audio_marker(a, 0.1, None).unwrap();

    s.export_regions(a, &dir.path("out")).unwrap();
    wait(&mut s, "export", |s| !s.region_job_busy());
    let first = dir.path("out").join("ramp - Region 1.wav");
    let got = read_wav(&first);
    assert_eq!(got.len(), 12_000);
    assert_eq!(
        got[0],
        ramp_data(96_000)[12_000],
        "starts where the region does"
    );
    assert!(dir.path("out").join("ramp - Region 2.wav").exists());
    assert_eq!(
        std::fs::read_dir(dir.path("out")).unwrap().count(),
        2,
        "points are not files"
    );
    // Again: new names, nothing overwritten.
    s.export_regions(a, &dir.path("out")).unwrap();
    wait(&mut s, "export again", |s| !s.region_job_busy());
    assert!(dir.path("out").join("ramp - Region 1 (2).wav").exists());

    // The source is credited: the region files carry its credit.
    const CREDITS: &str = "peel.guitar-techs.audio-hashes";
    let hash = s.project().asset(a).unwrap().hash.clone();
    s.doc.edit("Credit", |p| {
        p.extensions
            .insert(CREDITS.into(), serde_json::json!([hash]));
    });
    // Saved, the new files are managed and outlive a reopen.
    let saved = s.save(Some(dir.path("song.peelproj"))).expect("save");
    let channels = s.project().channels.len();
    s.regions_to_samplers(a).unwrap();
    wait(&mut s, "samplers", |s| !s.region_job_busy());
    assert_eq!(s.doc.undo_label(), Some("Regions to samplers"));
    let p = s.project();
    assert_eq!(p.channels.len(), channels + 2);
    let last = p.channels.last().unwrap().clone();
    assert_eq!(last.name, "Region 2");
    assert_eq!(last.device.type_id, "peel.sampler");
    let sample = p.asset(last.device.sample.unwrap()).unwrap().clone();
    assert_eq!(sample.frames, 24_000);
    assert!(sample.managed, "managed in a saved project");
    let credited = p.extensions[CREDITS].as_array().unwrap().clone();
    assert!(
        credited.iter().any(|h| h.as_str() == Some(&sample.hash)),
        "credit carried"
    );
    assert_eq!(
        std::fs::read_dir(dir.path("edits")).map_or(0, |d| d.count()),
        0,
        "no working files left"
    );
    // The Sampler's sample loads.
    wait(&mut s, "sample loads", |s| s.sample(sample.id).is_some());
    assert_eq!(s.sample(sample.id).unwrap().frames(), 24_000);
    let saved = s.save(Some(saved)).expect("save again");
    let mut t = session();
    t.open(&saved).expect("reopen");
    let back = t.project().asset(sample.id).expect("asset reopens").clone();
    wait(&mut t, "sample reloads", |t| t.sample(back.id).is_some());
    s.doc.undo();
    assert_eq!(s.project().channels.len(), channels);

    // A job still running when the project changes lands nowhere.
    s.regions_to_samplers(a).unwrap();
    s.replace_project(Project::empty("other"));
    assert!(!s.region_job_busy());
    let before = s.project().channels.len();
    for _ in 0..50 {
        s.tick();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(s.project().channels.len(), before);
    // ...and its working files go once written.
    let t0 = Instant::now();
    while std::fs::read_dir(dir.path("edits")).map_or(0, |d| d.count()) > 0 {
        assert!(t0.elapsed().as_secs() < 10, "working files left behind");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn slicing_at_transients_makes_a_region_per_hit() {
    let dir = Scratch::new();
    let wav = dir.path("hits.wav");
    // Four decaying bursts, half a second apart.
    let rate = 48_000usize;
    let mut x = vec![0.0f32; 2 * rate];
    for start in [0.1, 0.6, 1.1, 1.6] {
        let i0 = (start * rate as f64) as usize;
        for k in 0..12_000 {
            let decay = (-(k as f32) / 2_000.0).exp();
            x[i0 + k] = 0.8 * decay * (k as f32 * 0.3).sin();
        }
    }
    write_wav(&wav, &[&x], rate as u32, WavFormat::FLOAT32).unwrap();
    let mut s = session();
    let l0 = lane(&s, 0);
    s.add_audio_clip(l0, Time::beats(2), &wav).unwrap();
    let a = match first_clip(&s).content {
        ClipContent::Audio { asset, .. } => asset,
        _ => unreachable!(),
    };
    wait(&mut s, "decode", |s| s.sample(a).is_some());
    assert_eq!(s.slice_at_transients(a, None), Ok(4));
    assert_eq!(s.doc.undo_label(), Some("Slice at transients"));
    let m = s.project().asset(a).unwrap().markers.clone();
    let starts: Vec<f64> = m.iter().map(|m| m.start).collect();
    for (got, want) in starts.iter().zip([0.1, 0.6, 1.1, 1.6]) {
        assert!((got - want).abs() < 0.006, "{starts:?}");
    }
    assert_eq!(m[3].end, Some(2.0), "the last runs to the end");
    assert_eq!(m[0].end, Some(m[1].start), "each runs to the next");
    assert_eq!(m[0].name, "Slice 1");
    // Slicing again replaces the slices; a region of the user's stays.
    s.add_audio_marker(a, 0.2, Some(0.4)).unwrap();
    assert_eq!(s.slice_at_transients(a, None), Ok(4));
    let again = s.project().asset(a).unwrap().markers.clone();
    assert_eq!(again.len(), 5, "{again:?}");
    assert!(
        again
            .iter()
            .any(|m| m.name == "Region 1" && m.end == Some(0.4)),
        "the user region stays, numbered among regions only"
    );
    assert_eq!(again.iter().filter(|m| m.name == "Slice 1").count(), 1);
    s.doc.undo();
    s.doc.undo();
    // Within a selection: only the hits inside it.
    s.doc.undo();
    assert_eq!(s.slice_at_transients(a, Some((0.5, 1.5))), Ok(2));
    // The slices as Sampler channels, and a pattern playing them back in
    // place: half a second apart is a beat apart at 120 bpm.
    s.doc.undo();
    s.set_recordings_dir(Some(dir.path("edits")));
    assert_eq!(s.slice_at_transients(a, None), Ok(4));
    let channels = s.project().channels.len();
    let clip = first_clip(&s).id;
    let pid = s.regions_to_pattern(clip).unwrap();
    assert_eq!(s.selected_pattern(), pid);
    assert_eq!(s.doc.undo_label(), Some("Regions to pattern"));
    let p = s.project();
    // One Sampler, in slice mode, playing the clip's own file.
    assert_eq!(p.channels.len(), channels + 1);
    let sampler = p.channels.last().unwrap();
    assert_eq!(sampler.name, "hits slices");
    assert_eq!(sampler.device.sample, Some(a));
    assert_eq!(sampler.device.params.get("sample.slice"), Some(&1.0));
    // Gate, so a slice lasts as long as its note; steps play the first.
    assert_eq!(sampler.device.params.get("sample.mode"), Some(&0.0));
    assert_eq!(sampler.root_key, 36);
    let pat = p.pattern(pid).unwrap();
    assert_eq!(pat.name, "hits slices");
    assert_eq!(pat.length, Time::beats(4));
    let starts: Vec<f64> = pat.notes.iter().map(|n| n.start.as_f64()).collect();
    for (got, want) in starts.iter().zip([0.0, 1.0, 2.0, 3.0]) {
        assert!((got - want).abs() < 0.02, "{starts:?}");
    }
    let keys: Vec<u8> = pat.notes.iter().map(|n| n.key).collect();
    assert_eq!(keys, [36, 37, 38, 39]);
    assert!(pat.notes.iter().all(|n| n.channel == sampler.id));
    // Live, too, the slices follow the file's regions: the last key sounds,
    // stops sounding once its region is removed, and sounds after undo.
    let ch = sampler.id;
    let hears = |s: &mut Session, key: u8| {
        // Let the last one-shot ring out first.
        wait(s, "silence", |s| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            s.take_channel_activity(ch) < 1e-4
        });
        s.live_note(ch, key, 1.0, true);
        let t0 = Instant::now();
        let mut heard = 0.0f32;
        while t0.elapsed() < std::time::Duration::from_millis(150) {
            s.tick();
            heard = heard.max(s.take_channel_activity(ch));
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        s.live_note(ch, key, 0.0, false);
        heard > 0.01
    };
    assert!(hears(&mut s, 39), "the fourth slice plays");
    assert!(!hears(&mut s, 40), "no fifth slice");
    let last = s.project().asset(a).unwrap().markers.last().unwrap().id;
    s.remove_audio_marker(a, last);
    assert!(!hears(&mut s, 39), "its region is gone");
    s.doc.undo();
    assert!(hears(&mut s, 39), "and back");
    // An edit gives the clip a new file; the sliced Sampler follows it.
    // Deleting the first slice's span takes its hit and its region.
    let first = s.project().asset(a).unwrap().markers[0].clone();
    let span = (first.start, first.end.unwrap());
    s.edit_audio(clip, Some(span), crate::AudioEdit::Delete)
        .unwrap();
    wait(&mut s, "edit", |s| !s.audio_edit_busy());
    let edited = match first_clip(&s).content {
        ClipContent::Audio { asset, .. } => asset,
        _ => unreachable!(),
    };
    assert_ne!(edited, a);
    assert_eq!(s.project().channel(ch).unwrap().device.sample, Some(edited));
    assert_eq!(s.project().asset(edited).unwrap().markers.len(), 3);
    assert!(hears(&mut s, 38), "the third slice of the edited file");
    assert!(!hears(&mut s, 39), "and no fourth");
    s.doc.undo();
    assert_eq!(s.project().channel(ch).unwrap().device.sample, Some(a));
    assert!(hears(&mut s, 39), "undo brings the four slices back");
    // With another clip still playing the file, an edit to one leaves the
    // Sampler on the file the other plays.
    assert_eq!(s.regions_to_clips(clip), Ok(4));
    let other = s
        .project()
        .arrangement()
        .clips
        .iter()
        .find(|c| {
            c.id != clip && matches!(c.content, ClipContent::Audio { asset, .. } if asset == a)
        })
        .expect("a clip of a region")
        .id;
    s.edit_audio(other, None, crate::AudioEdit::FadeIn).unwrap();
    wait(&mut s, "edit", |s| !s.audio_edit_busy());
    assert_eq!(s.doc.undo_label(), Some("Fade in"));
    assert_eq!(s.project().channel(ch).unwrap().device.sample, Some(a));
    assert!(hears(&mut s, 39), "the Sampler keeps its four slices");
    s.doc.undo();
    s.doc.undo();
    // Dragging the edge between the third and fourth slices moves both:
    // past the last hit, the fourth slice is the silent tail.
    let spans = |s: &Session| -> Vec<(f64, f64)> { crate::asset_regions(s.project(), Some(a)) };
    let before = spans(&s);
    let third = s.project().asset(a).unwrap().markers[2].id;
    let g = 0xD2A6;
    for to in [1.7, 1.8, 1.9] {
        s.drag_audio_marker(a, third, crate::MarkerEdge::End, to, g);
    }
    s.doc.end_gesture();
    // Dragging to where it already is makes no undo step.
    s.drag_audio_marker(a, third, crate::MarkerEdge::End, 1.9, g + 9);
    s.doc.end_gesture();
    let after = spans(&s);
    assert_eq!(after[2], (before[2].0, 1.9));
    assert_eq!(after[3], (1.9, before[3].1), "the next slice follows");
    assert!(!hears(&mut s, 39), "the tail is silent");
    assert!(hears(&mut s, 38));
    assert_eq!(s.doc.undo_label(), Some("Move region"));
    s.doc.undo();
    assert_eq!(spans(&s), before, "one undo step");
    assert!(hears(&mut s, 39));
    // An edge stops short of its neighbour's far edge, and a region moved
    // whole keeps its length inside the file.
    s.drag_audio_marker(a, third, crate::MarkerEdge::Start, 0.0, g + 1);
    s.doc.end_gesture();
    let clamped = spans(&s);
    assert!(
        (clamped[2].0 - (before[1].0 + 1e-3)).abs() < 1e-9,
        "{clamped:?}"
    );
    assert!((clamped[1].1 - clamped[2].0).abs() < 1e-12, "still joined");
    s.doc.undo();
    let first = s.project().asset(a).unwrap().markers[0].id;
    s.drag_audio_marker(a, first, crate::MarkerEdge::Whole, 5.0, g + 2);
    s.doc.end_gesture();
    assert_eq!(s.doc.undo_label(), Some("Move region"));
    let m = s.project().asset(a).unwrap().markers.clone();
    let m = m.iter().find(|m| m.id == first).unwrap();
    let moved = (m.start, m.end.unwrap());
    let len = before[0].1 - before[0].0;
    assert!((moved.1 - 2.0).abs() < 1e-9 && (moved.1 - moved.0 - len).abs() < 1e-9);
    s.doc.undo();
    assert_eq!(spans(&s), before);
    // Saved and reopened, the Sampler gets its slices once the file loads.
    let saved = s.save(Some(dir.path("sliced.peelproj"))).expect("save");
    let mut t = session();
    t.open(&saved).expect("reopen");
    let ch2 = t.project().channels.last().unwrap().id;
    assert_eq!(ch2, ch);
    let sample = t.project().channel(ch).unwrap().device.sample.unwrap();
    wait(&mut t, "the file loads", |t| t.sample(sample).is_some());
    assert!(hears(&mut t, 39), "the fourth slice plays after a reopen");
    assert!(!hears(&mut t, 40), "and there is no fifth");
    drop(t);
    // Played from the Playlist (the original clip muted), the hits come
    // back on their beats: the pattern at beat 2 puts them at 1.0, 1.5,
    // 2.0 and 2.5 s.
    let lane1 = lane(&s, 1);
    s.doc.edit("Place", |p| {
        let arr = p.arrangement_mut();
        for c in &mut arr.clips {
            c.muted = true;
        }
        arr.clips.push(Clip {
            id: Id::new(),
            track: lane1,
            start: Time::beats(2),
            length: Time::beats(4),
            offset: Time::ZERO,
            muted: false,
            content: ClipContent::Pattern { pattern: pid },
        });
    });
    let out = read_wav(&export_to(&mut s, &dir.path("slices.wav"), 48_000).unwrap());
    let rms = |a: f64, b: f64| {
        let (i, j) = ((a * 48_000.0) as usize, (b * 48_000.0) as usize);
        (out[i..j].iter().map(|v| v * v).sum::<f32>() / (j - i) as f32).sqrt()
    };
    for t in [1.0, 1.5, 2.0, 2.5] {
        assert!(
            rms(t - 0.05, t - 0.01) < 0.05,
            "quiet before {t}: {}",
            rms(t - 0.05, t - 0.01)
        );
        assert!(rms(t, t + 0.04) > 0.2, "a hit at {t}: {}", rms(t, t + 0.04));
    }
    // The slices are the file's regions: removing the last silences its key.
    let last = s.project().asset(a).unwrap().markers.last().unwrap().id;
    s.remove_audio_marker(a, last);
    let out = read_wav(&export_to(&mut s, &dir.path("three.wav"), 48_000).unwrap());
    let rms = |a: f64, b: f64| {
        let (i, j) = ((a * 48_000.0) as usize, (b * 48_000.0) as usize);
        (out[i..j].iter().map(|v| v * v).sum::<f32>() / (j - i) as f32).sqrt()
    };
    assert!(rms(2.0, 2.04) > 0.2 && rms(2.5, 2.54) < 0.01);
    s.doc.undo();
    s.doc.undo();
    s.doc.undo();
    assert_eq!(s.project().channels.len(), channels);

    // A clip following the song's tempo from a 60 bpm file plays twice as
    // fast at 120: its hits sound half a beat apart, and so do the notes.
    s.doc.edit("Follow", |p| {
        for c in &mut p.arrangement_mut().clips {
            if let ClipContent::Audio { source_bpm, .. } = &mut c.content {
                *source_bpm = Some(60.0);
            }
        }
    });
    let out = read_wav(&export_to(&mut s, &dir.path("stretched.wav"), 48_000).unwrap());
    let loud = |t: f64| {
        let i = (t * 48_000.0) as usize;
        (out[i..i + 960].iter().map(|v| v * v).sum::<f32>() / 960.0).sqrt() > 0.1
    };
    // The clip starts at beat 2 (1 s); file second 0.1 is beat 2.1.
    for t in [1.05, 1.3, 1.55, 1.8] {
        assert!(loud(t + 0.005) && !loud(t - 0.03), "the clip's hit at {t}");
    }
    let pid = s.regions_to_pattern(clip).unwrap();
    let pat = s.project().pattern(pid).unwrap().clone();
    let starts: Vec<f64> = pat.notes.iter().map(|n| n.start.as_f64()).collect();
    for (got, want) in starts.iter().zip([0.0, 0.5, 1.0, 1.5]) {
        assert!((got - want).abs() < 0.01, "{starts:?}");
    }
    s.doc.undo();
    s.doc.undo();

    // A clip that keeps its own speed goes by the tempo where it starts:
    // at 60 bpm (from beat 1), hits half a second apart are half a beat.
    s.doc.edit("Tempo", |p| {
        p.tempo = vec![
            peel_document::TempoSegment {
                start: Time::ZERO,
                bpm: 120.0,
                ramp_to: None,
            },
            peel_document::TempoSegment {
                start: Time::beats(1),
                bpm: 60.0,
                ramp_to: None,
            },
        ];
    });
    let pid = s.regions_to_pattern(clip).unwrap();
    let pat = s.project().pattern(pid).unwrap().clone();
    let starts: Vec<f64> = pat.notes.iter().map(|n| n.start.as_f64()).collect();
    for (got, want) in starts.iter().zip([0.0, 0.5, 1.0, 1.5]) {
        assert!((got - want).abs() < 0.01, "{starts:?}");
    }
    s.doc.undo();
    s.doc.undo();
    // A reversed clip plays its window backwards: the last region sounds
    // first, from the mirror of its end, and the Sampler plays it reversed.
    s.doc.edit("Reverse", |p| {
        for c in &mut p.arrangement_mut().clips {
            if let ClipContent::Audio { reversed, .. } = &mut c.content {
                *reversed = true;
            }
        }
    });
    let pid = s.regions_to_pattern(clip).unwrap();
    let p = s.project();
    let sampler = p.channels.last().unwrap();
    assert_eq!(sampler.device.params.get("sample.reverse"), Some(&1.0));
    let pat = p.pattern(pid).unwrap();
    let keys: Vec<u8> = pat.notes.iter().map(|n| n.key).collect();
    assert_eq!(keys, [39, 38, 37, 36]);
    // Heard from 0, 0.4, 0.9 and 1.4 s of the 2 s window: at 120 bpm.
    let starts: Vec<f64> = pat.notes.iter().map(|n| n.start.as_f64()).collect();
    for (got, want) in starts.iter().zip([0.0, 0.8, 1.8, 2.8]) {
        assert!((got - want).abs() < 0.02, "{starts:?}");
    }
    // Heard: the reversed clip at beat 2 swells into each hit's mirror
    // (1.4, 1.9, 2.4 and 2.9 s) and stops; the pattern does the same.
    let swells = |out: &[f32]| {
        let rms = |a: f64, b: f64| {
            let (i, j) = ((a * 48_000.0) as usize, (b * 48_000.0) as usize);
            (out[i..j].iter().map(|v| v * v).sum::<f32>() / (j - i) as f32).sqrt()
        };
        [1.4, 1.9, 2.4, 2.9]
            .iter()
            .all(|&t| rms(t - 0.03, t - 0.005) > 0.2 && rms(t + 0.01, t + 0.05) < 0.02)
    };
    let clip_out = read_wav(&export_to(&mut s, &dir.path("rev-clip.wav"), 48_000).unwrap());
    assert!(swells(&clip_out), "the reversed clip");
    s.doc.edit("Place", |p| {
        let arr = p.arrangement_mut();
        for c in &mut arr.clips {
            c.muted = true;
        }
        arr.clips.push(Clip {
            id: Id::new(),
            track: lane1,
            start: Time::beats(2),
            length: Time::beats(4),
            offset: Time::ZERO,
            muted: false,
            content: ClipContent::Pattern { pattern: pid },
        });
    });
    let pat_out = read_wav(&export_to(&mut s, &dir.path("rev-pat.wav"), 48_000).unwrap());
    assert!(swells(&pat_out), "the pattern of its slices");
    s.doc.undo();
    s.doc.undo();
    // Reversed and following the tempo from a 60 bpm file: a second of the
    // file is a beat.
    s.doc.edit("Follow", |p| {
        for c in &mut p.arrangement_mut().clips {
            if let ClipContent::Audio { source_bpm, .. } = &mut c.content {
                *source_bpm = Some(60.0);
            }
        }
    });
    let pid = s.regions_to_pattern(clip).unwrap();
    let pat = s.project().pattern(pid).unwrap().clone();
    let starts: Vec<f64> = pat.notes.iter().map(|n| n.start.as_f64()).collect();
    for (got, want) in starts.iter().zip([0.0, 0.4, 0.9, 1.4]) {
        assert!((got - want).abs() < 0.02, "{starts:?}");
    }
    s.doc.undo();
    s.doc.undo();
    s.doc.undo();
    // A selection starting on a hit counts its start.
    s.doc.undo();
    assert_eq!(s.slice_at_transients(a, Some((0.1, 1.5))), Ok(3));
    let first = s.project().asset(a).unwrap().markers[0].start;
    assert!((first - 0.1).abs() < 1e-6, "{first}");
}

#[test]
fn regions_become_an_instrument_played_by_pitch() {
    let dir = Scratch::new();
    let wav = dir.path("notes.wav");
    // Three plucked notes, 0.7 s apart: C3, G3 twenty cents sharp and E4;
    // then a burst of noise.
    let rate = 48_000usize;
    let mut x = vec![0.0f32; (rate as f64 * 2.8) as usize];
    let note = |x: &mut [f32], at: f64, midi: f64| {
        let hz = 440.0 * 2f64.powf((midi - 69.0) / 12.0);
        let i0 = (at * rate as f64) as usize;
        for k in 0..(rate as f64 * 0.6) as usize {
            let t = k as f64 / rate as f64;
            let v: f64 = (1..=6)
                .map(|h| (std::f64::consts::TAU * hz * h as f64 * t).sin() / h as f64)
                .sum();
            x[i0 + k] = (0.4 * v * (-t * 3.0).exp()) as f32;
        }
    };
    note(&mut x, 0.0, 48.0);
    note(&mut x, 0.7, 55.2);
    note(&mut x, 1.4, 64.0);
    let mut seed = 1u32;
    for k in 0..(rate as f64 * 0.6) as usize {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let n = (seed >> 9) as f32 / (1u32 << 23) as f32 * 2.0 - 1.0;
        x[(2.1 * rate as f64) as usize + k] = 0.5 * n * (-(k as f32) / 4_000.0).exp();
    }
    write_wav(&wav, &[&x], rate as u32, WavFormat::FLOAT32).unwrap();
    let mut s = session();
    let l0 = lane(&s, 0);
    let clip = s.add_audio_clip(l0, Time::beats(2), &wav).unwrap();
    let a = match first_clip(&s).content {
        ClipContent::Audio { asset, .. } => asset,
        _ => unreachable!(),
    };
    wait(&mut s, "decode", |s| s.sample(a).is_some());
    // Only the burst: nothing pitched, so nothing is added.
    let burst = s.add_audio_marker(a, 2.1, Some(2.7)).unwrap();
    let channels = s.project().channels.len();
    let r = s.regions_to_instrument(clip);
    if r == Ok(None) {
        wait(&mut s, "pitches", |s| !s.instrument_busy());
    } else {
        assert!(r.is_err(), "{r:?}");
    }
    assert_eq!(s.project().channels.len(), channels);
    assert_eq!(s.doc.undo_label(), Some("Add region"));
    // The notes as regions: each gets its pitch, the burst none.
    for at in [0.0, 0.7, 1.4] {
        s.add_audio_marker(a, at, Some(at + 0.6)).unwrap();
    }
    let ch = s
        .regions_to_instrument(clip)
        .unwrap()
        .expect("analysed already");
    assert_eq!(s.doc.undo_label(), Some("Regions to instrument"));
    let marks = s.project().asset(a).unwrap().markers.clone();
    let pitch = |at: f64| marks.iter().find(|m| m.start == at).unwrap().pitch;
    for (at, want) in [(0.0, 48.0), (0.7, 55.2), (1.4, 64.0)] {
        let got = pitch(at).expect("pitched");
        assert!((got - want).abs() < 0.08, "{at}: {got} vs {want}");
    }
    assert_eq!(marks.iter().find(|m| m.id == burst).unwrap().pitch, None);
    let c = s.project().channel(ch).unwrap();
    assert_eq!(c.device.params.get("sample.slice"), Some(&2.0));
    assert_eq!(c.device.sample, Some(a));
    assert_eq!(c.root_key, 64, "the step key is the zone nearest C4");
    // Played from a pattern, E3 (52) comes from the sharp G3 retuned down to
    // exactly 52, and C5 (72) from E4 up.
    let pid = Id::new();
    let lane1 = lane(&s, 1);
    s.doc.edit("Place", |p| {
        let arr = p.arrangement_mut();
        for c in &mut arr.clips {
            c.muted = true;
        }
        arr.clips.push(Clip {
            id: Id::new(),
            track: lane1,
            start: Time::ZERO,
            length: Time::beats(4),
            offset: Time::ZERO,
            muted: false,
            content: ClipContent::Pattern { pattern: pid },
        });
        p.patterns.push(Arc::new(peel_document::Pattern {
            id: pid,
            name: "Played".into(),
            color: peel_document::PALETTE[0],
            length: Time::beats(4),
            notes: vec![
                peel_document::Note::new(ch, Time::ZERO, Time::beats(1), 52, 1.0),
                peel_document::Note::new(ch, Time::beats(2), Time::beats(1), 72, 1.0),
            ],
            expression: Vec::new(),
            controllers: Vec::new(),
        }));
    });
    let heard_pitches = |s: &mut Session, name: &str| {
        let out = read_wav(&export_to(s, &dir.path(name), 48_000).unwrap());
        let buf = SampleBuffer::new("out", 48_000.0, vec![out]);
        let track = crate::export::pitch_track(&buf);
        (
            crate::regions::region_pitch(&track, &buf, 0.0, 0.45),
            crate::regions::region_pitch(&track, &buf, 1.0, 1.45),
        )
    };
    let (low, high) = heard_pitches(&mut s, "played.wav");
    assert!((low.unwrap() - 52.0).abs() < 0.08, "{low:?}");
    assert!((high.unwrap() - 72.0).abs() < 0.08, "{high:?}");
    // Saved and reopened, the pitches and the instrument come back.
    let saved = s.save(Some(dir.path("inst.peelproj"))).expect("save");
    let mut t = session();
    t.open(&saved).expect("reopen");
    let back = t.project().asset(a).unwrap().markers.clone();
    assert_eq!(back.iter().filter(|m| m.pitch.is_some()).count(), 3);
    wait(&mut t, "the file loads", |t| t.sample(a).is_some());
    let (low, _) = heard_pitches(&mut t, "reopened.wav");
    assert!((low.unwrap() - 52.0).abs() < 0.08, "{low:?}");
    // Before the file is analysed, the command waits and the Sampler comes
    // with a notice, ready for the editor to select once. The file already
    // has its instrument, so a hand-set note is found afresh on that
    // Sampler rather than a second one being added.
    let first = back.iter().find(|m| m.start == 0.0).unwrap().id;
    t.set_region_pitch(a, first, Some(60.0));
    let before = t.project().channels.len();
    assert_eq!(t.regions_to_instrument(clip), Ok(None));
    assert!(t.instrument_busy());
    wait(&mut t, "pitches", |t| !t.instrument_busy());
    let late = t.take_new_instrument().expect("the Sampler, to select");
    assert_eq!(late, ch, "the same Sampler");
    assert_eq!(t.project().channels.len(), before);
    assert_eq!(t.doc.undo_label(), Some("Update notes"));
    let again = t.project().asset(a).unwrap().markers.clone();
    let p0 = again.iter().find(|m| m.id == first).unwrap().pitch.unwrap();
    assert!((p0 - 48.0).abs() < 0.08, "{p0}");
    assert_eq!(t.take_new_instrument(), None);
    assert!(t.instrument_reused());
    // Again with nothing changed: the same Sampler, and no empty undo step.
    let steps = t.doc.history_labels().count();
    assert_eq!(t.regions_to_instrument(clip), Ok(Some(ch)));
    assert!(t.instrument_reused());
    assert_eq!(t.doc.history_labels().count(), steps);
    // One undo removes the instrument and the pitches.
    s.doc.undo();
    s.doc.undo();
    assert!(s.project().channel(ch).is_none());
    assert!(
        s.project()
            .asset(a)
            .unwrap()
            .markers
            .iter()
            .all(|m| m.pitch.is_none())
    );
}

#[test]
fn region_pitch_handles_short_notes_and_the_detector_range() {
    let rate = 48_000.0f64;
    let pluck = |midi: f64, secs: f64, total: f64| -> Vec<f32> {
        let hz = 440.0 * 2f64.powf((midi - 69.0) / 12.0);
        (0..(total * rate) as usize)
            .map(|k| {
                let t = k as f64 / rate;
                if t >= secs {
                    return 0.0;
                }
                let v: f64 = (1..=6)
                    .map(|h| (std::f64::consts::TAU * hz * h as f64 * t).sin() / h as f64)
                    .sum();
                (0.4 * v * (-t * 6.0).exp()) as f32
            })
            .collect()
    };
    let pitch_of = |x: Vec<f32>| {
        let total = x.len() as f64 / rate;
        let buf = SampleBuffer::new("n", rate as f32, vec![x]);
        let track = crate::export::pitch_track(&buf);
        crate::regions::region_pitch(&track, &buf, 0.0, total)
    };
    // A short pluck, then a rest, in one region (as slicing makes them).
    let short = pitch_of(pluck(52.0, 0.15, 0.95));
    assert!(short.is_some_and(|p| (p - 52.0).abs() < 0.1), "{short:?}");
    // Below the voice detector's range: found from the whole region.
    let low = pitch_of(pluck(33.0, 0.6, 0.6));
    assert!(low.is_some_and(|p| (p - 33.0).abs() < 0.1), "{low:?}");
    // Above it (the detector reads it an octave low): found from the
    // signal; and a real note just inside it stays where it is.
    let high = pitch_of(pluck(86.0, 0.6, 0.6));
    assert!(high.is_some_and(|p| (p - 86.0).abs() < 0.1), "{high:?}");
    let inside = pitch_of(pluck(74.0, 0.6, 0.6));
    assert!(inside.is_some_and(|p| (p - 74.0).abs() < 0.1), "{inside:?}");
}

#[test]
fn slices_carry_each_regions_peak_for_velocity_layers() {
    // Two half-second stretches, the second louder and on the right only.
    let left: Vec<f32> = (0..48_000)
        .map(|i| if i < 24_000 { 0.25 } else { 0.0 })
        .collect();
    let right: Vec<f32> = (0..48_000)
        .map(|i| if i < 24_000 { 0.0 } else { -0.75 })
        .collect();
    let buf = SampleBuffer::new("two", 48_000.0, vec![left, right]);
    let slices = crate::slices_for(
        &[(0.0, 0.5, Some(48.0)), (0.5, 1.0, Some(48.0))],
        &buf,
        &mut |a, b| crate::peak(&buf, a, b),
    )
    .unwrap();
    assert_eq!(slices[0].level, 0.25);
    assert_eq!(slices[1].level, 0.75, "the loudest sample of any channel");
    assert_eq!((slices[1].start, slices[1].end), (24_000, 48_000));
}

#[test]
fn region_pitch_finds_real_guitar_and_bass_notes() {
    // Recorded notes shipped with the app, named by their sounding MIDI
    // note: from a five-string bass's low B (31 Hz) to the guitar's C#6.
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/strings/recorded");
    for (kind, root, take) in [
        ("bass-pick", 23u8, "1-1"),
        ("bass-pick", 32, "1-1"),
        // The voice detector heard these low takes wrong over their whole
        // length (it starts at 80 Hz).
        ("bass-pick", 32, "1-2"),
        ("bass-pick", 32, "2-1"),
        ("bass-pick", 38, "1-3"),
        ("bass-pick", 41, "1-1"),
        ("bass-pick", 62, "1-1"),
        ("guitar-sustain", 40, "1-1"),
        ("guitar-sustain", 64, "1-1"),
        ("guitar-sustain", 76, "1-1"),
        ("guitar-sustain", 85, "1-1"),
    ] {
        let buf = peel_media::decode_file(dir.join(format!("{kind}-{root}-{take}.wav"))).unwrap();
        let secs = buf.frames() as f64 / f64::from(buf.sample_rate);
        let track = crate::export::pitch_track(&buf);
        let got = crate::regions::region_pitch(&track, &buf, 0.0, secs);
        assert!(
            got.is_some_and(|p| (p - f32::from(root)).abs() < 0.1),
            "{kind} {root} {take}: {got:?}"
        );
    }
}

#[test]
fn files_join_into_an_instrument_with_layers_and_round_robins() {
    // The shipped bass: two notes, each two strengths of three takes.
    let dir = Scratch::new();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/strings/recorded");
    let mut paths = Vec::new();
    for root in [41, 44] {
        for strength in [1, 2] {
            for take in [1, 2, 3] {
                paths.push(src.join(format!("bass-pick-{root}-{strength}-{take}.wav")));
            }
        }
    }
    let mut s = session();
    s.set_recordings_dir(Some(dir.path("rec")));
    let channels = s.project().channels.len();
    let r = s.files_to_instrument(&paths).unwrap();
    assert_eq!(r, None, "waits for the pitches");
    wait(&mut s, "pitches", |s| !s.instrument_busy());
    let ch = s.take_new_instrument().expect("a Sampler");
    assert_eq!(s.project().channels.len(), channels + 1);
    assert_eq!(s.doc.undo_label(), Some("Files to instrument"));
    let dev = s.project().channel(ch).unwrap().device.clone();
    let a = dev.sample.unwrap();
    let marks = s.project().asset(a).unwrap().markers.clone();
    assert_eq!(marks.len(), 12);
    assert_eq!(marks[0].name, "bass-pick-41-1-1");
    let c = s.project().channel(ch).unwrap();
    assert_eq!(c.name, "bass-pick instrument");
    for m in &marks {
        let want: f32 = if m.name.contains("-41-") { 41.0 } else { 44.0 };
        assert!(
            m.pitch.is_some_and(|p| (p - want).abs() < 0.15),
            "{}: {:?}",
            m.name,
            m.pitch
        );
    }
    // Three takes per strength.
    s.set_param(dev.id, "sample.rr", 2.0, 1);
    s.doc.end_gesture();
    // Four soft B1s (41) a beat apart, then one hard.
    let pid = Id::new();
    let lane0 = lane(&s, 0);
    let note = |beat: i64, vel: f32| {
        peel_document::Note::new(ch, Time::beats(beat), Time::new(1, 2), 41, vel)
    };
    s.doc.edit("Place", |p| {
        let arr = p.arrangement_mut();
        arr.clips.clear();
        arr.clips.push(Clip {
            id: Id::new(),
            track: lane0,
            start: Time::ZERO,
            length: Time::beats(8),
            offset: Time::ZERO,
            muted: false,
            content: ClipContent::Pattern { pattern: pid },
        });
        p.patterns.push(Arc::new(peel_document::Pattern {
            id: pid,
            name: "Bass".into(),
            color: peel_document::PALETTE[0],
            length: Time::beats(8),
            notes: vec![
                note(0, 0.3),
                note(1, 0.3),
                note(2, 0.3),
                note(3, 0.3),
                note(4, 1.0),
            ],
            expression: Vec::new(),
            controllers: Vec::new(),
        }));
    });
    let out = read_wav(&export_to(&mut s, &dir.path("bass.wav"), 48_000).unwrap());
    // Each note's first 0.2 s (a beat is 0.5 s at 120 bpm).
    let seg = |k: usize| &out[k * 24_000..k * 24_000 + 9_600];
    let diff = |x: &[f32], y: &[f32]| {
        let d: f32 = x.iter().zip(y).map(|(a, b)| (a - b).powi(2)).sum();
        let e: f32 = x.iter().map(|a| a * a).sum();
        d / e.max(1e-12)
    };
    let peak = |x: &[f32]| x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    assert!(peak(seg(0)) > 0.01, "the notes sound");
    assert!(
        diff(seg(0), seg(1)) > 0.01,
        "the second soft note is another take"
    );
    assert!(diff(seg(1), seg(2)) > 0.01, "and the third another");
    assert!(
        diff(seg(0), seg(3)) < 1e-6,
        "the fourth comes back to the first"
    );
    // The hard note is from the louder strength.
    assert!(
        peak(seg(4)) > peak(seg(0)) * 1.2,
        "{} vs {}",
        peak(seg(4)),
        peak(seg(0))
    );
}

#[test]
fn joined_drum_hits_become_a_kit_on_keys_from_c2() {
    let dir = Scratch::new();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/drums/big-rusty");
    // The rack tom and crash ring at a pitch; the rest of a kit doesn't.
    let paths: Vec<_> = [
        "kick-1-1",
        "snare-1-1",
        "closed-hat-2-1",
        "rack-tom-1-1",
        "crash-1-1",
    ]
    .iter()
    .map(|n| src.join(format!("{n}.wav")))
    .collect();
    let mut s = session();
    s.set_recordings_dir(Some(dir.path("rec")));
    let _ = s.files_to_instrument(&paths).unwrap();
    wait(&mut s, "pitches", |s| !s.instrument_busy());
    let ch = s.take_new_instrument().expect("a Sampler");
    let c = s.project().channel(ch).unwrap();
    assert_eq!(c.name, "big-rusty kit");
    assert_eq!(c.device.params.get("sample.slice"), Some(&1.0));
    let marks = &s.project().asset(c.device.sample.unwrap()).unwrap().markers;
    assert_eq!(marks.len(), 5);
    assert_eq!(s.doc.undo_label(), Some("Files to instrument"));
    // One undo takes away both the kit and its joined file.
    let a = c.device.sample.unwrap();
    s.doc.undo();
    assert!(s.project().channel(ch).is_none());
    assert!(s.project().asset(a).is_none());
}

#[test]
fn joining_runs_in_the_background_and_drops_a_late_result() {
    let dir = Scratch::new();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/strings/recorded");
    let paths = [
        src.join("guitar-sustain-52-1-1.wav"),
        src.join("guitar-sustain-52-1-2.wav"),
    ];
    let mut s = session();
    let rec = dir.path("rec");
    s.set_recordings_dir(Some(rec.clone()));
    assert_eq!(s.files_to_instrument(&paths).unwrap(), None);
    assert!(s.instrument_busy());
    assert!(s.files_to_instrument(&paths).is_err(), "one at a time");
    // Another project opens before the join lands: nothing is added and
    // the joined file is removed.
    s.replace_project(crate::template::beat_and_melody());
    let assets = s.project().assets.len();
    wait(&mut s, "join", |s| !s.instrument_busy());
    assert_eq!(s.project().assets.len(), assets);
    assert!(s.take_new_instrument().is_none());
    let left = std::fs::read_dir(&rec).map_or(0, |d| d.count());
    assert_eq!(left, 0, "the late file is removed");
}

#[test]
fn a_joined_guitar_plays_in_tune_louder_when_harder_and_without_clicks() {
    // Stands in for listening: guitar notes three semitones apart at a soft
    // and a hard strength, played on and between the sampled roots.
    let dir = Scratch::new();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/strings/recorded");
    let mut paths = Vec::new();
    for root in [40, 43, 46, 49] {
        for strength in [1, 3] {
            paths.push(src.join(format!("guitar-sustain-{root}-{strength}-1.wav")));
        }
    }
    let mut s = session();
    s.set_recordings_dir(Some(dir.path("rec")));
    let _ = s.files_to_instrument(&paths).unwrap();
    wait(&mut s, "pitches", |s| !s.instrument_busy());
    let ch = s.take_new_instrument().expect("a Sampler");
    // No velocity scaling: only the choice of layer can make hard notes
    // louder.
    let d = s.project().channel(ch).unwrap().device.id;
    s.set_param(d, "out.velocity", 0.0, 1);
    s.doc.end_gesture();
    let keys = [40u8, 41, 42, 45, 47];
    let pid = Id::new();
    let lane0 = lane(&s, 0);
    let mut notes = Vec::new();
    for (i, &key) in keys.iter().enumerate() {
        for (j, vel) in [0.3f32, 1.0].into_iter().enumerate() {
            // A note every two beats (a second), each one beat long.
            let beat = (i * 2 + j) as i64 * 2;
            notes.push(peel_document::Note::new(
                ch,
                Time::beats(beat),
                Time::beats(1),
                key,
                vel,
            ));
        }
    }
    let len = Time::beats(notes.len() as i64 * 2);
    s.doc.edit("Place", |p| {
        let arr = p.arrangement_mut();
        arr.clips.clear();
        arr.clips.push(Clip {
            id: Id::new(),
            track: lane0,
            start: Time::ZERO,
            length: len,
            offset: Time::ZERO,
            muted: false,
            content: ClipContent::Pattern { pattern: pid },
        });
        p.patterns.push(Arc::new(peel_document::Pattern {
            id: pid,
            name: "Guitar".into(),
            color: peel_document::PALETTE[0],
            length: len,
            notes,
            expression: Vec::new(),
            controllers: Vec::new(),
        }));
    });
    let out = read_wav(&export_to(&mut s, &dir.path("guitar.wav"), 48_000).unwrap());
    let sr = 48_000usize;
    let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
    let steepest = |x: &[f32]| x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
    // The check catches a real click: a low E cut off mid-wave.
    let cut: Vec<f32> = (0..sr)
        .map(|n| {
            let v = (n as f32 * 82.4 * std::f32::consts::TAU / sr as f32).sin() * 0.5;
            if n < sr / 2 + 150 { v } else { 0.0 }
        })
        .collect();
    assert!(steepest(&cut[sr / 2 - 10..sr / 2 + sr / 50]) > steepest(&cut[sr / 10..sr / 2]) * 1.05);
    for (i, &key) in keys.iter().enumerate() {
        let mut level = [0.0f32; 2];
        for (j, level) in level.iter_mut().enumerate() {
            let at = (i * 2 + j) * sr;
            let held = &out[at..at + sr / 2];
            let buf = SampleBuffer::new("note", sr as f32, vec![held.to_vec()]);
            let track = crate::export::pitch_track(&buf);
            let p = crate::regions::region_pitch(&track, &buf, 0.0, 0.5);
            assert!(
                p.is_some_and(|p| (p - f32::from(key)).abs() < 0.12),
                "key {key} vel {j}: {p:?}"
            );
            *level = rms(&held[sr / 20..]);
            // Gate mode: the note ends half a second in. Its release is no
            // steeper than the note itself (no click).
            let end = &out[at + sr / 2 - 10..at + sr / 2 + sr / 50];
            let body = steepest(&held[sr / 10..]);
            assert!(
                steepest(end) <= body * 1.05,
                "key {key} vel {j}: end {} vs body {body}",
                steepest(end)
            );
        }
        assert!(level[1] > level[0] * 1.5, "key {key}: {level:?}");
    }
}

#[test]
fn joining_in_a_saved_project_imports_the_file() {
    let dir = Scratch::new();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/strings/recorded");
    let paths = [
        src.join("guitar-sustain-52-1-1.wav"),
        src.join("guitar-sustain-55-1-1.wav"),
    ];
    let mut s = session();
    let rec = dir.path("rec");
    s.set_recordings_dir(Some(rec.clone()));
    let saved = s.save(Some(dir.path("join.peelproj"))).expect("save");
    let _ = s.files_to_instrument(&paths).unwrap();
    wait(&mut s, "pitches", |s| !s.instrument_busy());
    let ch = s.take_new_instrument().expect("a Sampler");
    let a = s.project().channel(ch).unwrap().device.sample.unwrap();
    let asset = s.project().asset(a).unwrap().clone();
    assert!(asset.managed, "imported into the project");
    assert_eq!(asset.name, "guitar-sustain.wav");
    let left = std::fs::read_dir(&rec).map_or(0, |d| d.count());
    assert_eq!(left, 0, "the working file is gone");
    s.save(None).expect("save again");
    let mut t = session();
    t.open(&saved).expect("reopen");
    wait(&mut t, "the file loads", |t| t.sample(a).is_some());
    let back = t.project().asset(a).unwrap();
    assert_eq!(back.markers.iter().filter(|m| m.pitch.is_some()).count(), 2);
}

/// A stack of three takes on one file, a pass of two seconds each: every
/// pass holds 0.1 × its number, except a burst of 0.9 from 0.5 to 1 s
/// into it. Returns the session, the takes in order and the file.
fn three_takes(dir: &Scratch, bpm: f64) -> (Session, Vec<Id>) {
    let rate = 48_000usize;
    let mut x = Vec::with_capacity(rate * 6);
    for n in 1..=3 {
        for i in 0..rate * 2 {
            let t = i as f64 / rate as f64;
            x.push(if (0.5..1.0).contains(&t) {
                0.9
            } else {
                0.1 * n as f32
            });
        }
    }
    let wav = dir.path("loop.wav");
    write_wav(&wav, &[&x], rate as u32, WavFormat::FLOAT32).unwrap();
    let mut s = session();
    s.set_recordings_dir(Some(dir.path("edits")));
    s.doc.edit("Tempo", |p| {
        p.tempo = vec![TempoSegment {
            start: Time::ZERO,
            bpm,
            ramp_to: None,
        }]
    });
    let l0 = lane(&s, 0);
    let id = s.add_audio_clip(l0, Time::beats(4), &wav).unwrap();
    let group = Id::new();
    let mut ids = Vec::new();
    s.doc.edit("Takes", |p| {
        let arr = p.arrangement_mut();
        let base = arr.clips.iter().find(|c| c.id == id).unwrap().clone();
        arr.clips.retain(|c| c.id != id);
        for n in 1..=3u32 {
            let mut c = base.clone();
            c.id = Id::new();
            c.length = Time::from_f64(2.0 * bpm / 60.0, 1 << 22);
            c.offset = Time::from_f64(2.0 * f64::from(n - 1) * bpm / 60.0, 1 << 22);
            c.muted = n != 3;
            if let ClipContent::Audio { take, .. } = &mut c.content {
                *take = Some(peel_document::Take {
                    group,
                    number: n,
                    active: n == 3,
                    comp: None,
                });
            }
            ids.push(c.id);
            arr.clips.push(c);
        }
    });
    (s, ids)
}

/// The samples each take plays, from the file its clip now uses.
fn take_audio(s: &Session, takes: &[Id]) -> Vec<Vec<f32>> {
    let clip = |id: Id| {
        s.project()
            .arrangement()
            .clips
            .iter()
            .find(|c| c.id == id)
            .unwrap()
            .clone()
    };
    let (asset, _) = clip_parts(&clip(takes[0]));
    let a = s.project().asset(asset).unwrap().clone();
    let buf = peel_media::decode_file(s.asset_path(&a)).unwrap();
    let rate = f64::from(buf.sample_rate);
    takes
        .iter()
        .map(|&id| {
            assert_eq!(clip_parts(&clip(id)).0, asset, "every take moved");
            let (w0, w1) = s.clip_file_window(id).unwrap();
            let (i, j) = ((w0 * rate).round() as usize, (w1 * rate).round() as usize);
            buf.channels[0][i..j.min(buf.channels[0].len())].to_vec()
        })
        .collect()
}

#[test]
fn a_delete_on_a_take_cuts_the_same_part_from_every_pass() {
    let dir = Scratch::new();
    let (mut s, takes) = three_takes(&dir, 120.0);
    let before: Vec<Clip> = s.project().arrangement().clips.clone();
    // Selected in the second take's pass: file 2.5 to 3 s.
    assert_eq!(
        s.cut_refusal(takes[1], (2.5, 3.0), crate::AudioEdit::Delete),
        None
    );
    s.edit_audio(takes[1], Some((2.5, 3.0)), crate::AudioEdit::Delete)
        .unwrap();
    wait(&mut s, "delete", |s| !s.audio_edit_busy());
    let arr = s.project().arrangement();
    let clips: Vec<&Clip> = takes
        .iter()
        .map(|t| arr.clips.iter().find(|c| c.id == *t).unwrap())
        .collect();
    for c in &clips {
        assert_eq!(c.start, Time::beats(4), "a delete keeps the start");
        assert_eq!((c.length, c.muted), (clips[0].length, c.muted));
    }
    let bpm = TempoMap::from_segments(&s.project().tempo).bpm_at(4.0);
    assert!((clips[0].length.as_f64() - 1.5 * bpm / 60.0).abs() < 1e-6);
    for (n, audio) in take_audio(&s, &takes).iter().enumerate() {
        let want = 0.1 * (n + 1) as f32;
        assert!((audio.len() as i64 - 72_000).abs() <= 2, "{}", audio.len());
        assert!(
            audio.iter().all(|v| *v < 0.85),
            "take {} lost its burst",
            n + 1
        );
        // Away from the crossfaded joins, each take is its own pass.
        let edge = 480;
        let ok = audio[edge..audio.len() - edge]
            .iter()
            .enumerate()
            .filter(|(i, _)| (i + edge).abs_diff(24_000) > edge)
            .all(|(_, v)| (*v - want).abs() < 1e-6);
        assert!(ok, "take {} plays pass {}", n + 1, n + 1);
    }
    // One undo step puts every take back.
    s.doc.undo();
    assert_eq!(s.project().arrangement().clips, before);
}

#[test]
fn a_crop_on_a_take_keeps_the_same_part_of_every_pass_in_place() {
    let dir = Scratch::new();
    let (mut s, takes) = three_takes(&dir, 120.0);
    s.edit_audio(takes[0], Some((0.5, 1.0)), crate::AudioEdit::Crop)
        .unwrap();
    wait(&mut s, "crop", |s| !s.audio_edit_busy());
    let bpm = TempoMap::from_segments(&s.project().tempo).bpm_at(4.0);
    for &t in &takes {
        let c = s
            .project()
            .arrangement()
            .clips
            .iter()
            .find(|c| c.id == t)
            .unwrap()
            .clone();
        assert!(
            (c.start.as_f64() - (4.0 + 0.5 * bpm / 60.0)).abs() < 1e-6,
            "what is left stays where it played"
        );
        assert!((c.length.as_f64() - 0.5 * bpm / 60.0).abs() < 1e-6);
    }
    for audio in take_audio(&s, &takes) {
        assert!((audio.len() as i64 - 24_000).abs() <= 2);
        // Each take eases in from and out to silence, as a crop does.
        let (first, last) = (audio[0], audio[audio.len() - 1]);
        assert!(first.abs() < 0.01 && last.abs() < 0.01, "{first} … {last}");
        assert!(audio.iter().all(|v| *v <= 0.9 + 1e-6));
        let inner = &audio[240..audio.len() - 240];
        assert!(
            inner.iter().all(|v| (*v - 0.9).abs() < 1e-6),
            "only the burst is left"
        );
    }
}

#[test]
fn takes_stay_in_line_through_a_crop_and_a_second_cut_at_an_odd_tempo() {
    let dir = Scratch::new();
    // A pass is no whole number of samples of song time here.
    let (mut s, takes) = three_takes(&dir, 130.0);
    let (w0, _) = s.clip_file_window(takes[1]).unwrap();
    s.edit_audio(
        takes[1],
        Some((w0 + 0.123_456_7, w0 + 0.987_654_3)),
        crate::AudioEdit::Crop,
    )
    .unwrap();
    wait(&mut s, "crop", |s| !s.audio_edit_busy());
    let starts = |s: &Session| -> Vec<Time> {
        takes
            .iter()
            .map(|t| {
                s.project()
                    .arrangement()
                    .clips
                    .iter()
                    .find(|c| c.id == *t)
                    .unwrap()
                    .start
            })
            .collect()
    };
    let st = starts(&s);
    assert!(st.iter().all(|x| *x == st[0]), "{st:?}");
    let (w0, _) = s.clip_file_window(takes[2]).unwrap();
    let cut = (w0 + 0.1, w0 + 0.2);
    assert_eq!(s.cut_refusal(takes[2], cut, crate::AudioEdit::Delete), None);
    s.edit_audio(takes[2], Some(cut), crate::AudioEdit::Delete)
        .unwrap();
    wait(&mut s, "delete", |s| !s.audio_edit_busy());
    let st = starts(&s);
    assert!(st.iter().all(|x| *x == st[0]), "{st:?}");
    assert_eq!(s.doc.undo_label(), Some("Delete audio"));
}

#[test]
fn cuts_refuse_comps_mixed_stacks_and_paste_on_takes() {
    let dir = Scratch::new();
    let (mut s, takes) = three_takes(&dir, 120.0);
    let refusal = |s: &Session, edit| s.cut_refusal(takes[0], (0.5, 1.0), edit);
    assert!(refusal(&s, crate::AudioEdit::Paste).is_some());
    assert!(
        s.cut_refusal(takes[0], (3.0, 3.5), crate::AudioEdit::Delete)
            .is_some(),
        "outside the take's pass"
    );
    // A take moved out of line.
    s.doc.edit("Nudge", |p| {
        let c = p
            .arrangement_mut()
            .clips
            .iter_mut()
            .find(|c| c.id == takes[2])
            .unwrap();
        c.start = Time::beats(5);
    });
    assert!(refusal(&s, crate::AudioEdit::Delete).is_some());
    s.doc.undo();
    assert_eq!(refusal(&s, crate::AudioEdit::Delete), None);
    // A comp can be cut, but not once it plays reversed.
    s.doc.edit("Comp", |p| {
        assert!(p.arrangement_mut().comp_take(
            takes[0],
            Time::beats(4),
            Time::beats(5),
            1,
            &TempoMap::constant(120.0)
        ));
    });
    assert_eq!(refusal(&s, crate::AudioEdit::Delete), None);
    s.doc.edit("Reverse", |p| {
        for c in &mut p.arrangement_mut().clips {
            if let ClipContent::Audio { reversed, .. } = &mut c.content {
                *reversed = true;
            }
        }
    });
    assert!(refusal(&s, crate::AudioEdit::Delete).is_some());
    assert!(
        s.edit_audio(takes[0], Some((0.5, 1.0)), crate::AudioEdit::Delete)
            .is_err()
    );
}

#[test]
fn a_cut_is_refused_when_a_take_plays_on_into_another_pass() {
    let dir = Scratch::new();
    let (mut s, takes) = three_takes(&dir, 120.0);
    // Take 1 runs half a second into pass 2.
    s.doc.edit("Stretch", |p| {
        let c = p
            .arrangement_mut()
            .clips
            .iter_mut()
            .find(|c| c.id == takes[0])
            .unwrap();
        c.length = Time::beats(5);
    });
    // Pass 2 would lose 0.2 to 0.3 s of itself, which take 1 plays.
    let why = s
        .cut_refusal(takes[1], (2.2, 2.3), crate::AudioEdit::Delete)
        .expect("refused");
    assert!(why.contains("plays on into"), "{why}");
    // A cut later in the passes reaches nothing take 1 plays.
    assert_eq!(
        s.cut_refusal(takes[1], (3.5, 3.6), crate::AudioEdit::Delete),
        None
    );
}

/// Three takes comped so that take 1 plays from 3.0 to 3.5 s of the song
/// and take 3 the rest (2.0 to 4.0 s), under `tempo`. Each take is two
/// seconds of song time whatever the tempo.
fn comped_takes(dir: &Scratch, tempo: Vec<TempoSegment>) -> (Session, Vec<Id>) {
    comped_takes_at(dir, tempo, (3.0, 3.5))
}

/// [`comped_takes`] with take 1 playing over song seconds `comp`.
fn comped_takes_at(
    dir: &Scratch,
    tempo: Vec<TempoSegment>,
    comp: (f64, f64),
) -> (Session, Vec<Id>) {
    let (mut s, takes) = three_takes(dir, 120.0);
    s.doc.edit("Tempo", |p| {
        p.tempo = tempo;
        let map = TempoMap::from_segments(&p.tempo);
        let start = Time::from_f64(map.seconds_to_beat(2.0), 1 << 22);
        let bpm = map.bpm_at(start.as_f64());
        for c in &mut p.arrangement_mut().clips {
            // The offset is in beats of the tempo where the clip starts.
            let offset = c.offset.as_f64() * 60.0 / 120.0;
            c.start = start;
            c.offset = Time::from_f64(offset * bpm / 60.0, 1 << 22);
            c.length = Time::from_f64(map.seconds_to_beat(2.0 + 2.0), 1 << 22) - start;
        }
    });
    let map = TempoMap::from_segments(&s.project().tempo);
    let at = |sec: f64| Time::from_f64(map.seconds_to_beat(sec), 1 << 22);
    s.doc.edit("Comp", |p| {
        assert!(
            p.arrangement_mut()
                .comp_take(takes[2], at(comp.0), at(comp.1), 1, &map)
        );
    });
    (s, takes)
}

fn takes_start(s: &Session) -> f64 {
    s.project()
        .arrangement()
        .clips
        .iter()
        .map(|c| c.start)
        .min()
        .unwrap()
        .as_f64()
}

/// The mean level of `mix` over song seconds `a..b`.
fn level(mix: &[f32], a: f64, b: f64) -> f32 {
    let (i, j) = ((a * 48_000.0) as usize, (b * 48_000.0) as usize);
    assert!(
        j <= mix.len(),
        "the mix ends at {} s",
        mix.len() as f64 / 48_000.0
    );
    mix[i..j].iter().sum::<f32>() / (j - i) as f32
}

/// The playing clips of the lane in order, checked to meet exactly.
fn playing_segments(s: &Session) -> Vec<Clip> {
    let hidden = s.project().arrangement().hidden_takes();
    let mut v: Vec<Clip> = s
        .project()
        .arrangement()
        .clips
        .iter()
        .filter(|c| !c.muted && !hidden.contains(&c.id))
        .cloned()
        .collect();
    v.sort_by_key(|c| c.start);
    for w in v.windows(2) {
        assert_eq!(w[0].end(), w[1].start, "segments meet exactly");
    }
    v
}

fn comp_tempos() -> Vec<(&'static str, Vec<TempoSegment>)> {
    let seg = |beat: i64, bpm: f64| TempoSegment {
        start: Time::beats(beat),
        bpm,
        ramp_to: None,
    };
    vec![
        ("120", vec![seg(0, 120.0)]),
        ("130", vec![seg(0, 130.0)]),
        // A change inside the comp, which the delete closes up across.
        ("120 then 90", vec![seg(0, 120.0), seg(7, 90.0)]),
    ]
}

#[test]
fn a_delete_on_a_comp_cuts_across_its_joins_and_closes_up() {
    for (name, tempo) in comp_tempos() {
        let dir = Scratch::new();
        let (mut s, takes) = comped_takes(&dir, tempo.clone());
        // Rebase the comp's song times on the clip start, which the tempo
        // moves.
        let map = TempoMap::from_segments(&tempo);
        let t0 = map.beat_to_seconds(takes_start(&s));
        assert!((t0 - 2.0).abs() < 1e-6, "{name}: the clip starts at {t0} s");
        let before = s.project().arrangement().clips.clone();
        // Pass 3 is 4 to 6 s of the file: cut 0.9 to 1.2 s of it, across
        // the join at 1.0 s into take 1's segment.
        s.edit_audio(takes[2], Some((4.9, 5.2)), crate::AudioEdit::Delete)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        wait(&mut s, "edit", |s| !s.audio_edit_busy());
        assert_eq!(s.doc.undo_label(), Some("Delete audio"), "{name}");
        let segs = playing_segments(&s);
        let numbers: Vec<u32> = segs
            .iter()
            .map(|c| c.content.take().unwrap().number)
            .collect();
        assert_eq!(numbers, [3, 1, 3], "{name}");
        let end = map.beat_to_seconds(segs[2].end().as_f64());
        assert!((end - 3.7).abs() < 1e-3, "{name}: ends at {end}");
        let out = dir.path("mix.wav");
        export_to(&mut s, &out, 48_000).unwrap();
        let mix = read_wav(&out);
        let k = level(&mix, 2.2, 2.4) / 0.3;
        assert!(k > 0.1, "{name}: it sounds");
        for (a, b, want) in [
            (2.6, 2.85, 0.9),
            (2.95, 3.15, 0.1),
            (3.25, 3.65, 0.3),
            (3.72, 3.78, 0.0),
        ] {
            let got = level(&mix, a, b) / k;
            assert!(
                (got - want).abs() < 0.01,
                "{name}: {a}-{b} s is {got}, not {want}"
            );
        }
        // Still a comp a new swipe works on: take 2 over 2.2 to 2.4 s.
        let at = |sec: f64| Time::from_f64(map.seconds_to_beat(sec), 1 << 22);
        s.doc.edit("Comp again", |p| {
            assert!(
                p.arrangement_mut()
                    .comp_take(takes[2], at(2.2), at(2.4), 2, &map)
            );
        });
        playing_segments(&s);
        export_to(&mut s, &out, 48_000).unwrap();
        let got = level(&read_wav(&out), 2.25, 2.35) / k;
        assert!((got - 0.2).abs() < 0.01, "{name}: take 2 plays: {got}");
        s.doc.undo();
        s.doc.undo();
        assert_eq!(s.project().arrangement().clips, before, "{name}: undo");
    }
}

#[test]
fn a_crop_on_a_comp_keeps_its_place_and_drops_what_is_outside() {
    for (name, tempo) in comp_tempos() {
        let dir = Scratch::new();
        let (mut s, takes) = comped_takes(&dir, tempo.clone());
        let map = TempoMap::from_segments(&tempo);
        let count = s.project().arrangement().clips.len();
        // Keep 1.1 to 1.8 s of the pass: 3.1 to 3.8 s of the song.
        s.edit_audio(takes[2], Some((5.1, 5.8)), crate::AudioEdit::Crop)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        wait(&mut s, "edit", |s| !s.audio_edit_busy());
        assert_eq!(s.doc.undo_label(), Some("Crop audio"), "{name}");
        assert_eq!(
            s.project().arrangement().clips.len(),
            count - 3,
            "{name}: the first segment's takes are gone"
        );
        let segs = playing_segments(&s);
        let start = map.beat_to_seconds(segs[0].start.as_f64());
        assert!((start - 3.1).abs() < 1e-3, "{name}: starts at {start}");
        // The editor showed a segment the crop removed: it moves to what
        // is left of the same take.
        let next = s.take_cut_replacement(takes[2]).expect("a piece is left");
        let piece = s
            .project()
            .arrangement()
            .clips
            .iter()
            .find(|c| c.id == next)
            .cloned();
        assert_eq!(
            piece.and_then(|c| c.content.take().map(|t| t.number)),
            Some(3),
            "{name}"
        );
        let out = dir.path("mix.wav");
        export_to(&mut s, &out, 48_000).unwrap();
        let mix = read_wav(&out);
        let k = level(&mix, 3.55, 3.75) / 0.3;
        assert!(k > 0.1, "{name}: it sounds");
        for (a, b, want) in [(2.2, 3.0, 0.0), (3.15, 3.45, 0.1), (3.82, 3.88, 0.0)] {
            let got = level(&mix, a, b) / k;
            assert!(
                (got - want).abs() < 0.01,
                "{name}: {a}-{b} s is {got}, not {want}"
            );
        }
    }
}

#[test]
fn a_cut_that_brings_one_take_together_joins_it_into_one_level_segment() {
    for (name, tempo) in comp_tempos() {
        let dir = Scratch::new();
        // Take 1 plays 3.2 to 3.5 s; take 3 the rest, 0.3 on both sides.
        let (mut s, takes) = comped_takes_at(&dir, tempo.clone(), (3.2, 3.5));
        s.edit_audio(takes[2], Some((5.2, 5.5)), crate::AudioEdit::Delete)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        wait(&mut s, "edit", |s| !s.audio_edit_busy());
        let segs = playing_segments(&s);
        assert_eq!(segs.len(), 1, "{name}: one segment of take 3 again");
        let out = dir.path("mix.wav");
        export_to(&mut s, &out, 48_000).unwrap();
        let mix = read_wav(&out);
        let k = level(&mix, 2.1, 2.4) / 0.3;
        let around = &mix[(3.1 * 48_000.0) as usize..(3.3 * 48_000.0) as usize];
        let (lo, hi) = around
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, b), &x| (a.min(x), b.max(x)));
        assert!(
            (lo / k - 0.3).abs() < 0.01 && (hi / k - 0.3).abs() < 0.01,
            "{name}: level across the join {lo}..{hi}, not {}",
            0.3 * k
        );
    }
}

#[test]
fn a_cut_on_a_comp_with_a_short_last_pass() {
    let dir = Scratch::new();
    let (mut s, takes) = comped_takes(&dir, comp_tempos()[0].1.clone());
    // The last pass stopped at 1.6 s: take 3 ends at 3.6 s of the song.
    s.doc.edit("Short", |p| {
        let map = TempoMap::from_segments(&p.tempo);
        let end = Time::from_f64(map.seconds_to_beat(3.6), 1 << 22);
        let arr = p.arrangement_mut();
        let last = arr
            .clips
            .iter()
            .filter(|c| c.content.take().is_some_and(|t| t.number == 3))
            .max_by_key(|c| c.start)
            .unwrap()
            .id;
        let c = arr.clips.iter_mut().find(|c| c.id == last).unwrap();
        c.length = end - c.start;
    });
    // Cut 3.4 to 3.7 s: all that was left of take 3 after the comp.
    s.edit_audio(takes[2], Some((5.4, 5.7)), crate::AudioEdit::Delete)
        .unwrap();
    wait(&mut s, "edit", |s| !s.audio_edit_busy());
    let out = dir.path("mix.wav");
    export_to(&mut s, &out, 48_000).unwrap();
    let mix = read_wav(&out);
    let k = level(&mix, 2.1, 2.4) / 0.3;
    for (a, b, want) in [(3.05, 3.35, 0.1), (3.45, 3.65, 0.0)] {
        let got = level(&mix, a, b) / k;
        assert!((got - want).abs() < 0.01, "{a}-{b} s is {got}, not {want}");
    }
}

/// The cut is planned again against the comp as it is when the audio is
/// ready: a swipe meanwhile leaves the same stretches of the file to cut,
/// so the cut lands on the comp's new shape.
#[test]
fn a_comp_changed_while_a_cut_runs_gets_the_cut_on_its_new_shape() {
    let dir = Scratch::new();
    let (mut s, takes) = comped_takes(
        &dir,
        vec![TempoSegment {
            start: Time::ZERO,
            bpm: 120.0,
            ramp_to: None,
        }],
    );
    s.edit_audio(takes[2], Some((4.9, 5.2)), crate::AudioEdit::Delete)
        .unwrap();
    s.doc.edit("Comp", |p| {
        assert!(p.arrangement_mut().comp_take(
            takes[2],
            Time::beats(5),
            Time::beats(6),
            2,
            &TempoMap::constant(120.0)
        ));
    });
    wait(&mut s, "edit", |s| !s.audio_edit_busy());
    assert_eq!(s.doc.undo_label(), Some("Delete audio"));
    let numbers: Vec<u32> = playing_segments(&s)
        .iter()
        .map(|c| c.content.take().unwrap().number)
        .collect();
    assert_eq!(numbers, [3, 2, 1, 3]);
}
