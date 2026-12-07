//! Peel Studio's musical document: identities, model, validation and
//! transactional undo. Pure data; no device, GUI or engine dependencies.

mod color;
mod history;
mod id;
mod model;
mod validate;

pub use color::{Color, PALETTE};
pub use history::Document;
pub use id::Id;
pub use model::*;
pub use validate::{Issue, Severity, validate};

pub use peel_time::{TempoSegment, Time, TimeSignature};

use std::collections::BTreeMap;
use std::sync::Arc;

impl Project {
    /// An empty project: master track, one arrangement with eight lanes and
    /// one empty one-bar pattern.
    pub fn empty(title: impl Into<String>) -> Project {
        let master = MixerTrack {
            id: Id::new(),
            name: "Master".into(),
            color: Color::hex(0xACB7C7),
            gain_db: 0.0,
            pan: 0.0,
            muted: false,
            solo: false,
            inserts: Vec::new(),
            output: None,
            sends: Vec::new(),
        };
        let tracks = (1..=8)
            .map(|i| Track {
                id: Id::new(),
                name: format!("Track {i}"),
                color: None,
                muted: false,
            })
            .collect();
        let arrangement = Arrangement {
            id: Id::new(),
            name: "Arrangement".into(),
            tracks,
            clips: Vec::new(),
            markers: Vec::new(),
            loop_range: None,
            launch: Vec::new(),
            pads: Vec::new(),
        };
        let pattern = Pattern {
            id: Id::new(),
            name: "Pattern 1".into(),
            color: PALETTE[6],
            length: Time::beats(4),
            notes: Vec::new(),
            expression: Vec::new(),
            controllers: Vec::new(),
        };
        Project {
            format: FORMAT.to_string(),
            schema: BASE_SCHEMA_VERSION,
            id: Id::new(),
            revision: 0,
            meta: ProjectMeta {
                title: title.into(),
                ..Default::default()
            },
            tempo: vec![TempoSegment {
                start: Time::ZERO,
                bpm: 120.0,
                ramp_to: None,
            }],
            time_signature: TimeSignature::default(),
            swing: 0.0,
            seed: uuid::Uuid::new_v4().as_u64_pair().0,
            channels: Vec::new(),
            patterns: vec![Arc::new(pattern)],
            active_arrangement: arrangement.id,
            arrangements: vec![Arc::new(arrangement)],
            mixer: Mixer {
                tracks: vec![master],
            },
            assets: Vec::new(),
            extensions: BTreeMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_channel() -> Project {
        let mut p = Project::empty("Test");
        let track = MixerTrack {
            id: Id::new(),
            name: "Kick".into(),
            color: PALETTE[0],
            gain_db: 0.0,
            pan: 0.0,
            muted: false,
            solo: false,
            inserts: vec![],
            output: None,
            sends: Vec::new(),
        };
        let ch = Channel {
            id: Id::new(),
            name: "Kick".into(),
            color: PALETTE[0],
            device: DeviceInstance::new("peel.drum.kick", 1),
            track: track.id,
            gain_db: 0.0,
            pan: 0.0,
            muted: false,
            root_key: DEFAULT_ROOT_KEY,
        };
        p.mixer.tracks.push(track);
        p.channels.push(ch);
        p
    }

    #[test]
    fn empty_project_is_valid() {
        let p = Project::empty("Song");
        assert!(validate(&p).is_empty(), "{:?}", validate(&p));
    }

    #[test]
    fn undo_redo_restores_states() {
        let p = with_channel();
        let ch = p.channels[0].id;
        let pat = p.patterns[0].id;
        let mut doc = Document::new(p);
        doc.edit("Add step", |p| {
            p.pattern_mut(pat).unwrap().notes.push(Note::new(
                ch,
                Time::ZERO,
                Time::new(1, 4),
                60,
                0.8,
            ));
        });
        assert_eq!(doc.project().pattern(pat).unwrap().notes.len(), 1);
        assert_eq!(doc.undo().as_deref(), Some("Add step"));
        assert!(doc.project().pattern(pat).unwrap().notes.is_empty());
        assert_eq!(doc.redo().as_deref(), Some("Add step"));
        assert_eq!(doc.project().pattern(pat).unwrap().notes.len(), 1);
    }

    #[test]
    fn gestures_coalesce() {
        let mut doc = Document::new(with_channel());
        for i in 0..10 {
            doc.edit_gesture(7, "Change tempo", |p| p.set_bpm(120.0 + i as f64));
        }
        doc.end_gesture();
        assert_eq!(doc.history_labels().count(), 1);
        doc.undo();
        assert_eq!(doc.project().bpm(), 120.0);
    }

    #[test]
    fn checkpoints_share_untouched_patterns() {
        let mut p = with_channel();
        p.patterns.push(Arc::new(Pattern {
            id: Id::new(),
            name: "B".into(),
            color: PALETTE[1],
            length: Time::beats(4),
            notes: vec![],
            expression: vec![],
            controllers: vec![],
        }));
        let a = p.patterns[0].id;
        let mut doc = Document::new(p);
        doc.edit("Rename", |p| {
            p.pattern_mut(a).unwrap().name = "Intro".into()
        });
        doc.undo();
        doc.redo();
        let shared = Arc::strong_count(&doc.project().patterns[1]);
        assert!(
            shared >= 2,
            "untouched pattern should be shared with history"
        );
    }

    #[test]
    fn json_round_trip() {
        let p = with_channel();
        let json = serde_json::to_string_pretty(&p).unwrap();
        let back: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(back, p);
    }

    fn audio_json(extra: &str) -> String {
        let (asset, track) = (Id::new(), Id::new());
        format!(
            r#"{{"type":"audio","asset":"{asset}","track":"{track}"{extra}}}"#,
            asset = asset,
            track = track
        )
    }

    #[test]
    fn audio_clips_from_before_fades_still_load() {
        // Projects saved before fades existed have neither field.
        let old: ClipContent = serde_json::from_str(&audio_json("")).unwrap();
        let ClipContent::Audio {
            fade_in,
            fade_out,
            gain_db,
            reversed,
            ..
        } = old
        else {
            panic!("audio clip");
        };
        assert_eq!((fade_in, fade_out), (Time::ZERO, Time::ZERO));
        assert_eq!((gain_db, reversed), (0.0, false));
    }

    #[test]
    fn a_piece_of_audio_resumes_at_the_same_second_across_a_tempo_change() {
        use peel_time::{TempoMap, TempoSegment};
        let tempo = TempoMap::from_segments(&[
            TempoSegment {
                start: Time::ZERO,
                bpm: 120.0,
                ramp_to: None,
            },
            TempoSegment {
                start: Time::beats(6),
                bpm: 90.0,
                ramp_to: None,
            },
        ]);
        let clip = Clip {
            id: Id::new(),
            track: Id::new(),
            start: Time::beats(4),
            length: Time::beats(4),
            // 0.5 s into the file at 120 BPM.
            offset: Time::beats(1),
            muted: false,
            content: ClipContent::audio(Id::new(), Id::new()),
        };
        // Steady tempo: the exact sum.
        assert_eq!(clip.offset_at(&tempo, Time::beats(5)), Time::beats(2));
        // Beat 7 is 1.0 + 0.667 s after the start: 2.1667 s into the file,
        // which is 3.25 beats at 90 BPM.
        let at = clip.offset_at(&tempo, Time::beats(7)).as_f64();
        assert!((at - 3.25).abs() < 1e-6, "{at}");
        // Notes and tempo-following audio move in beats.
        let mut stretched = clip.clone();
        if let ClipContent::Audio { source_bpm, .. } = &mut stretched.content {
            *source_bpm = Some(100.0);
        }
        assert_eq!(stretched.offset_at(&tempo, Time::beats(7)), Time::beats(4));
    }

    #[test]
    fn audio_clip_fades_round_trip_and_zero_fades_are_not_written() {
        let plain = ClipContent::audio(Id::new(), Id::new());
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("\"fade_"), "{json}");

        let ClipContent::Audio {
            asset,
            gain_db,
            reversed,
            track,
            ..
        } = plain
        else {
            panic!("audio clip");
        };
        let faded = ClipContent::Audio {
            asset,
            gain_db,
            reversed,
            track,
            fade_in: Time::new(1, 3),
            fade_out: Time::new(5, 4),
            source_bpm: None,
            take: None,
            pitch: Vec::new(),
        };
        let json = serde_json::to_string(&faded).unwrap();
        assert!(
            json.contains("fade_in") && json.contains("fade_out"),
            "{json}"
        );
        assert_eq!(serde_json::from_str::<ClipContent>(&json).unwrap(), faded);
    }

    #[test]
    fn validation_rejects_negative_audio_fades() {
        let mut p = with_channel();
        let track = p.mixer.tracks[0].id;
        let asset = AudioAsset {
            id: Id::new(),
            hash: "00".into(),
            name: "a.wav".into(),
            path: "a.wav".into(),
            managed: false,
            sample_rate: 48_000,
            channels: 1,
            frames: 48_000,
            markers: Vec::new(),
            history: Vec::new(),
        };
        let lane = p.arrangement().tracks[0].id;
        let clip = |fade_in: Time| Clip {
            id: Id::new(),
            track: lane,
            start: Time::ZERO,
            length: Time::beats(2),
            offset: Time::ZERO,
            muted: false,
            content: ClipContent::Audio {
                asset: asset.id,
                gain_db: 0.0,
                reversed: false,
                track,
                fade_in,
                fade_out: Time::ZERO,
                source_bpm: None,
                take: None,
                pitch: Vec::new(),
            },
        };
        p.assets.push(asset.clone());
        p.arrangement_mut().clips.push(clip(Time::new(1, 2)));
        assert!(
            validate(&p).iter().all(|i| !i.is_error()),
            "{:?}",
            validate(&p)
        );
        p.arrangement_mut().clips.push(clip(Time::new(-1, 2)));
        assert!(validate(&p).iter().any(Issue::is_error));
    }

    #[test]
    fn detects_dangling_references() {
        let mut p = with_channel();
        p.channels[0].track = Id::new();
        assert!(validate(&p).iter().any(Issue::is_error));
    }
}

#[cfg(test)]
mod expression_tests;

#[cfg(test)]
mod take_tests {
    use super::*;

    fn stack(active: Option<u32>) -> (Arrangement, Vec<Id>, Id) {
        let group = Id::new();
        let (asset, track, lane) = (Id::new(), Id::new(), Id::new());
        let clips: Vec<Clip> = (1..=3)
            .map(|n| {
                let mut content = ClipContent::audio(asset, track);
                if let ClipContent::Audio { take, .. } = &mut content {
                    *take = Some(Take {
                        group,
                        number: n,
                        active: active == Some(n),
                        comp: None,
                    });
                }
                Clip {
                    id: Id::new(),
                    track: lane,
                    start: Time::beats(4),
                    length: Time::beats(4),
                    offset: Time::beats(4 * (n as i64 - 1)),
                    muted: active != Some(n),
                    content,
                }
            })
            .collect();
        let ids = clips.iter().map(|c| c.id).collect();
        let plain = Clip {
            id: Id::new(),
            track: lane,
            start: Time::ZERO,
            length: Time::beats(1),
            offset: Time::ZERO,
            muted: false,
            content: ClipContent::audio(asset, track),
        };
        let plain_id = plain.id;
        let mut a = Arrangement {
            id: Id::new(),
            name: "A".into(),
            tracks: Vec::new(),
            clips,
            markers: Vec::new(),
            loop_range: None,
            launch: Vec::new(),
            pads: Vec::new(),
        };
        a.clips.push(plain);
        (a, ids, plain_id)
    }

    #[test]
    fn only_the_active_take_shows() {
        let (a, ids, plain) = stack(Some(2));
        let hidden = a.hidden_takes();
        assert_eq!(hidden.len(), 2);
        assert!(!hidden.contains(&ids[1]) && !hidden.contains(&plain));
        // Without an active mark the newest pass shows, so a stack is never
        // invisible.
        let (a, ids, _) = stack(None);
        let hidden = a.hidden_takes();
        assert!(!hidden.contains(&ids[2]) && hidden.contains(&ids[0]));
        assert_eq!(a.take_stack(ids[1]).len(), 3);
        assert_eq!(a.take_stack(plain).len(), 0);
    }

    #[test]
    fn picking_a_take_moves_the_mute_with_it() {
        let (mut a, ids, plain) = stack(Some(3));
        assert!(a.select_take(ids[0], 1));
        let muted: Vec<bool> = a.clips[..3].iter().map(|c| c.muted).collect();
        assert_eq!(muted, [false, true, true]);
        assert!(a.hidden_takes().contains(&ids[2]));
        // A user-muted stack stays muted on the new take.
        a.clips[0].muted = true;
        assert!(a.select_take(ids[2], 2));
        let muted: Vec<bool> = a.clips[..3].iter().map(|c| c.muted).collect();
        assert_eq!(muted, [true, true, true]);
        assert_eq!(a.clips[1].content.take().map(|t| t.active), Some(true));
        assert!(!a.select_take(ids[0], 9), "no such take");
        assert!(!a.select_take(plain, 1), "not a take");
    }
}

#[cfg(test)]
mod pitch_edit_tests {
    use super::*;

    #[test]
    fn clips_without_pitch_edits_write_no_field_and_old_clips_load() {
        let plain = ClipContent::audio(Id::new(), Id::new());
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("pitch"), "{json}");
        let back: ClipContent = serde_json::from_str(&json).unwrap();
        assert!(back.pitch_edits().is_empty());
    }
}

#[cfg(test)]
mod comp_tests {
    use super::*;

    /// Three takes of one recording at beats 4..12 on one lane, take 3
    /// playing; pass n reads the audio 8 beats further in.
    fn recording() -> (Arrangement, Vec<Id>) {
        let group = Id::new();
        let (asset, track, lane) = (Id::new(), Id::new(), Id::new());
        let clips: Vec<Clip> = (1..=3)
            .map(|n| {
                let mut content = ClipContent::audio(asset, track);
                if let ClipContent::Audio { take, .. } = &mut content {
                    *take = Some(Take {
                        group,
                        number: n,
                        active: n == 3,
                        comp: None,
                    });
                }
                Clip {
                    id: Id::new(),
                    track: lane,
                    start: Time::beats(4),
                    length: Time::beats(8),
                    offset: Time::beats(8 * (n as i64 - 1)),
                    muted: n != 3,
                    content,
                }
            })
            .collect();
        let ids = clips.iter().map(|c| c.id).collect();
        let a = Arrangement {
            id: Id::new(),
            name: "A".into(),
            tracks: Vec::new(),
            clips,
            markers: Vec::new(),
            loop_range: None,
            launch: Vec::new(),
            pads: Vec::new(),
        };
        (a, ids)
    }

    /// (start, length, offset) of what plays, in time order.
    fn playing(a: &Arrangement) -> Vec<(Time, Time, Time, u32)> {
        let hidden = a.hidden_takes();
        let mut v: Vec<_> = a
            .clips
            .iter()
            .filter(|c| !hidden.contains(&c.id) && !c.muted)
            .map(|c| {
                (
                    c.start,
                    c.length,
                    c.offset,
                    c.content.take().unwrap().number,
                )
            })
            .collect();
        v.sort_by_key(|x| x.0);
        v
    }

    #[test]
    fn comping_a_range_plays_that_take_there_and_keeps_the_rest() {
        let (mut a, ids) = recording();
        assert!(a.comp_take(
            ids[0],
            Time::beats(6),
            Time::beats(8),
            1,
            &peel_time::TempoMap::constant(120.0)
        ));
        assert_eq!(
            playing(&a),
            vec![
                (Time::beats(4), Time::beats(2), Time::beats(16), 3),
                (Time::beats(6), Time::beats(2), Time::beats(2), 1),
                (Time::beats(8), Time::beats(4), Time::beats(20), 3),
            ]
        );
        // Three segments of three takes, each its own group.
        assert_eq!(a.clips.len(), 9);
        assert_eq!(a.comp_family(ids[0]).len(), 3);
        // Joins between takes fade; the outer ends do not.
        let first = a.clips.iter().find(|c| c.id == ids[2]).unwrap();
        if let ClipContent::Audio {
            fade_in, fade_out, ..
        } = first.content
        {
            assert_eq!((fade_in, fade_out), (Time::ZERO, COMP_FADE));
        }
    }

    #[test]
    fn switching_a_segment_back_merges_the_recording_whole_again() {
        let (mut a, ids) = recording();
        a.comp_take(
            ids[0],
            Time::beats(6),
            Time::beats(8),
            1,
            &peel_time::TempoMap::constant(120.0),
        );
        assert!(a.comp_take(
            ids[0],
            Time::beats(6),
            Time::beats(8),
            3,
            &peel_time::TempoMap::constant(120.0)
        ));
        assert_eq!(a.clips.len(), 3);
        for c in &a.clips {
            assert_eq!((c.start, c.length), (Time::beats(4), Time::beats(8)));
            if let ClipContent::Audio {
                fade_in, fade_out, ..
            } = c.content
            {
                assert_eq!((fade_in, fade_out), (Time::ZERO, Time::ZERO));
            }
        }
    }

    #[test]
    fn a_second_comp_across_segments_and_take_numbers_reach_every_piece() {
        let (mut a, ids) = recording();
        a.comp_take(
            ids[0],
            Time::beats(6),
            Time::beats(8),
            1,
            &peel_time::TempoMap::constant(120.0),
        );
        // Take 2 over beats 5..10 covers parts of all three segments.
        assert!(a.comp_take(
            ids[1],
            Time::beats(5),
            Time::beats(10),
            2,
            &peel_time::TempoMap::constant(120.0)
        ));
        let numbers: Vec<(Time, u32)> = playing(&a).iter().map(|x| (x.0, x.3)).collect();
        assert_eq!(
            numbers,
            vec![
                (Time::beats(4), 3),
                (Time::beats(5), 2),
                (Time::beats(10), 3),
            ]
        );
        // Take 2 now runs unbroken from 5 to 10: the joins at 6 and 8 that
        // chose nothing are merged away, fades and all.
        let hidden = a.hidden_takes();
        let mid = a
            .clips
            .iter()
            .find(|c| !hidden.contains(&c.id) && c.start == Time::beats(5))
            .unwrap();
        assert_eq!((mid.length, mid.offset), (Time::beats(5), Time::beats(9)));
        if let ClipContent::Audio {
            fade_in, fade_out, ..
        } = mid.content
        {
            assert_eq!((fade_in, fade_out), (COMP_FADE, COMP_FADE));
        }
        assert_eq!(a.comp_family(ids[0]).len(), 3);
        // Comping the same again changes nothing.
        assert!(!a.comp_take(
            ids[1],
            Time::beats(5),
            Time::beats(10),
            2,
            &peel_time::TempoMap::constant(120.0)
        ));
        assert!(!a.comp_take(
            ids[1],
            Time::beats(5),
            Time::beats(5),
            1,
            &peel_time::TempoMap::constant(120.0)
        ));
    }
}
