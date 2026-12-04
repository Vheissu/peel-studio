//! Audio clips on the Playlist: adding them, loading their audio and
//! answering the questions a waveform view asks.
//!
//! Decoding, resampling to the engine rate and the peak pyramid all happen on
//! the sample loader thread. The session only compiles a clip into the plan
//! once its audio has arrived; until then the clip is silent, and the arrival
//! bumps a generation counter so the next [`Session::tick`] recompiles even
//! though the document did not change.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use peel_document::{AudioAsset, Clip, ClipContent, Id, MixerTrack, PALETTE, Project, Time};
use peel_dsp::SampleBuffer;
use peel_media::Peaks;
use peel_time::TempoMap;

use crate::Session;

/// A clip added from a file is rounded up to this many quarter notes (a
/// sixteenth note), so it covers the whole file without a long empty tail.
const CLIP_GRID: i64 = 4;

/// Session bookkeeping for audio clips.
#[derive(Default)]
pub(crate) struct AudioState {
    /// Incremented whenever audio used by a clip finishes loading.
    pub generation: u64,
    /// Assets that failed to decode. They are not requested again until the
    /// project is replaced, so a broken file does not retry on every edit.
    pub failed: HashSet<Id>,
    /// Time-stretched copies for tempo-following clips, by stretched key.
    pub stretched: std::collections::HashMap<Id, Arc<SampleBuffer>>,
    /// Stretches running in the background: asset -> stretched key. One
    /// per asset at a time, so dragging the tempo does not queue dozens.
    pub stretching: std::collections::HashMap<Id, Id>,
    pub stretch_tx: Option<std::sync::mpsc::Sender<(Id, SampleBuffer)>>,
    pub stretch_rx: Option<std::sync::mpsc::Receiver<(Id, SampleBuffer)>>,
    /// The derived copy each clip last played, so it keeps sounding while
    /// a new one (after a pitch edit) renders.
    pub last_derived: std::collections::HashMap<Id, Arc<SampleBuffer>>,
    /// Pitch analyses for the pitch editor, by asset, and those running.
    pub analyses: std::collections::HashMap<Id, Arc<PitchAnalysis>>,
    pub analysing: HashSet<Id>,
    pub analysis_tx: Option<std::sync::mpsc::Sender<(Id, PitchAnalysis)>>,
    pub analysis_rx: Option<std::sync::mpsc::Receiver<(Id, PitchAnalysis)>>,
}

/// What the pitch editor shows for an asset: its pitch track and notes.
#[derive(Clone, Debug, Default)]
pub struct PitchAnalysis {
    pub track: peel_effects::melody::PitchTrack,
    pub notes: Vec<peel_effects::melody::NoteBlob>,
}

/// Assets used by audio clips of the active arrangement (muted or not, so
/// every visible waveform has its audio).
pub(crate) fn clip_assets(p: &Project) -> Vec<Id> {
    let mut out: Vec<Id> = Vec::new();
    for clip in &p.arrangement().clips {
        if let ClipContent::Audio { asset, .. } = &clip.content
            && !out.contains(asset)
        {
            out.push(*asset);
        }
    }
    out
}

/// What a file contains: sample rate, channels, frames and seconds.
pub(crate) struct FileInfo {
    pub(crate) sample_rate: u32,
    pub(crate) channels: u16,
    pub(crate) frames: u64,
    pub(crate) seconds: f64,
}

/// Reads a file's header (decoding it only when the container does not state
/// its length, which some MP3 files do not).
pub(crate) fn describe(path: &Path) -> Result<FileInfo, String> {
    let info = peel_media::probe(path).map_err(|e| e.to_string())?;
    let rate = f64::from(info.sample_rate.max(1));
    let frames = match (info.frames, info.duration_seconds) {
        (Some(frames), _) => frames,
        (None, Some(seconds)) => (seconds * rate).round() as u64,
        (None, None) => peel_media::decode_file(path)
            .map_err(|e| e.to_string())?
            .frames() as u64,
    };
    Ok(FileInfo {
        sample_rate: info.sample_rate,
        channels: info.channels.min(usize::from(u16::MAX)) as u16,
        frames,
        seconds: frames as f64 / rate,
    })
}

/// Length in quarter notes of a clip that plays `seconds` of audio from
/// `start`, rounded up to a sixteenth note.
pub(crate) fn clip_length(tempo: &TempoMap, start: Time, seconds: f64) -> Time {
    let from = start.as_f64();
    let end = tempo.seconds_to_beat(tempo.beat_to_seconds(from) + seconds);
    let grid = CLIP_GRID as f64;
    let steps = ((end - from) * grid - 1e-9).ceil().max(1.0) as i64;
    Time::new(steps, CLIP_GRID)
}

/// The mixer track an audio clip on `lane` plays through. The lane keeps
/// using the track of its existing audio clips; failing that it adopts an
/// otherwise unused track named like the lane; failing that a new one is
/// created. A full mixer sends the clip to the master instead.
pub(crate) fn route_for_lane(
    p: &mut Project,
    lane: Id,
    name: &str,
    color: Option<peel_document::Color>,
) -> Id {
    let arr = p.arrangement();
    let audio_track = |c: &Clip| match c.content {
        ClipContent::Audio { track, .. } => Some(track),
        _ => None,
    };
    if let Some(existing) = arr
        .clips
        .iter()
        .rev()
        .filter(|c| c.track == lane)
        .filter_map(audio_track)
        .find(|t| p.mixer.track(*t).is_some())
    {
        return existing;
    }
    let master = p.mixer.master().id;
    let used_elsewhere = |t: Id| {
        p.channels.iter().any(|c| c.track == t)
            || arr
                .clips
                .iter()
                .any(|c| c.track != lane && audio_track(c) == Some(t))
    };
    if let Some(t) = p
        .mixer
        .tracks
        .iter()
        .skip(1)
        .find(|t| t.name == name && !used_elsewhere(t.id))
    {
        return t.id;
    }
    if p.mixer.tracks.len() >= peel_engine::MAX_TRACKS {
        return master;
    }
    let id = Id::new();
    let color = color.unwrap_or(PALETTE[p.mixer.tracks.len() % PALETTE.len()]);
    p.mixer.tracks.push(MixerTrack {
        id,
        name: name.to_string(),
        color,
        gain_db: 0.0,
        pan: 0.0,
        muted: false,
        solo: false,
        inserts: Vec::new(),
        output: None,
        sends: Vec::new(),
    });
    id
}

/// One audio clip to place on the Playlist.
pub(crate) struct Placement {
    pub lane: Id,
    pub start: Time,
    pub length: Time,
    /// Where in the file the clip's first audible frame lies, in quarter
    /// notes (see [`Clip::offset`](peel_document::Clip)).
    pub offset: Time,
    /// A loop-recording pass; an inactive one is placed muted.
    pub take: Option<peel_document::Take>,
}

impl Session {
    /// Adds `placements` of one asset as clips, in a single undoable step
    /// named `label`, and registers the asset first if it is `new_asset`.
    /// Every clip routes like [`add_audio_clip`](Session::add_audio_clip)'s
    /// does. Placements on lanes that no longer exist are skipped. Returns
    /// the ids of the clips added, in placement order.
    pub(crate) fn place_audio_clips(
        &mut self,
        label: &str,
        new_asset: Option<AudioAsset>,
        asset: Id,
        placements: &[Placement],
    ) -> Vec<Id> {
        // Adding a file again is an explicit retry for one that failed before.
        self.audio.failed.remove(&asset);
        let ids: Vec<Id> = placements.iter().map(|_| Id::new()).collect();
        let mut placed = Vec::new();
        self.doc.edit(label, |p| {
            if let Some(a) = new_asset {
                crate::inherit_audio_credits(p, &a);
                if p.asset(a.id).is_none() {
                    p.assets.push(a);
                }
            }
            for (pl, id) in placements.iter().zip(&ids) {
                let Some((name, color)) = p
                    .arrangement()
                    .tracks
                    .iter()
                    .find(|t| t.id == pl.lane)
                    .map(|t| (t.name.clone(), t.color))
                else {
                    continue;
                };
                let track = route_for_lane(p, pl.lane, &name, color);
                p.arrangement_mut().clips.push(Clip {
                    id: *id,
                    track: pl.lane,
                    start: pl.start,
                    length: pl.length,
                    offset: pl.offset,
                    muted: pl.take.is_some_and(|t| !t.active),
                    content: {
                        let mut content = ClipContent::audio(asset, track);
                        if let ClipContent::Audio { take, .. } = &mut content {
                            *take = pl.take;
                        }
                        content
                    },
                });
                placed.push(*id);
            }
            // A new active take joining an existing stack takes over from
            // the take that played.
            let joined: std::collections::HashSet<Id> = placements
                .iter()
                .filter_map(|pl| pl.take.filter(|t| t.active).map(|t| t.group))
                .collect();
            if !joined.is_empty() {
                for c in p.arrangement_mut().clips.iter_mut() {
                    if ids.contains(&c.id) {
                        continue;
                    }
                    if let ClipContent::Audio { take: Some(t), .. } = &mut c.content
                        && joined.contains(&t.group)
                    {
                        t.active = false;
                        c.muted = true;
                    }
                }
            }
        });
        placed
    }

    /// Places an audio file on a Playlist lane as a clip, as one undoable
    /// step.
    ///
    /// The file is referenced in place (see
    /// [`reference_audio_file`](Session::reference_audio_file)) and added to
    /// the project's assets if new. The clip starts at `start`, plays the
    /// whole file at its native speed (no time stretching), and is as long as
    /// the file at the tempo in force there, rounded up to a sixteenth note.
    /// It routes to the mixer track of the lane's other audio clips, or to a
    /// new mixer track named after the lane.
    ///
    /// Decoding happens on the loader thread; the clip is silent until it
    /// finishes, and [`audio_peaks`](Session::audio_peaks) returns `None`
    /// until then. Returns the new clip's id.
    pub fn add_audio_clip(
        &mut self,
        track_lane: Id,
        start: Time,
        path: &Path,
    ) -> Result<Id, String> {
        if !self
            .doc
            .project()
            .arrangement()
            .tracks
            .iter()
            .any(|t| t.id == track_lane)
        {
            return Err("That playlist track no longer exists".into());
        }
        let start = start.max(Time::ZERO);

        let mut asset = self.reference_audio_file(path)?;
        let known = self.doc.project().asset(asset.id).is_some();
        let info = describe(path)?;
        if !known {
            asset.sample_rate = info.sample_rate;
            asset.channels = info.channels;
            asset.frames = info.frames;
        }
        let tempo = TempoMap::from_segments(&self.doc.project().tempo);
        let length = clip_length(&tempo, start, info.seconds);

        let asset_id = asset.id;
        let placed = self.place_audio_clips(
            "Add audio clip",
            Some(asset),
            asset_id,
            &[Placement {
                lane: track_lane,
                start,
                length,
                offset: Time::ZERO,
                take: None,
            }],
        );
        // Start decoding now instead of at the next frame.
        self.sync();
        placed
            .first()
            .copied()
            .ok_or_else(|| "That playlist track no longer exists".to_string())
    }

    /// Waveform summary of an audio asset, for drawing clips with
    /// [`Peaks::query`](peel_media::Peaks::query). Built on the loader thread
    /// right after decoding and cached; `None` until then (and for assets
    /// that failed to load).
    ///
    /// The peaks cover the audio as decoded at the engine sample rate, so
    /// frame `n` of the pyramid is `n / sample_rate()` seconds into the file.
    pub fn audio_peaks(&self, asset: Id) -> Option<Arc<Peaks>> {
        self.samples.peaks(asset)
    }

    /// Length of an audio asset in seconds, from the project's record of the
    /// file or, for assets without one, from the decoded audio.
    pub fn asset_duration_seconds(&self, asset: Id) -> Option<f64> {
        if let Some(a) = self.doc.project().asset(asset)
            && a.sample_rate > 0
            && a.frames > 0
        {
            return Some(a.frames as f64 / f64::from(a.sample_rate));
        }
        let buf = self.samples.cached(asset)?;
        (buf.sample_rate > 0.0).then(|| buf.frames() as f64 / f64::from(buf.sample_rate))
    }

    /// True while the audio of an asset is being decoded.
    pub fn audio_loading(&self, asset: Id) -> bool {
        self.samples.is_pending(asset)
    }

    /// Decoded audio for the clips of the active arrangement. Assets that are
    /// not decoded yet are requested from the loader (once) and left out.
    pub(crate) fn clip_samples(&mut self) -> std::collections::HashMap<Id, Arc<SampleBuffer>> {
        let rate = self.engine.sample_rate();
        let mut out = std::collections::HashMap::new();
        for id in clip_assets(self.doc.project()) {
            if let Some(buf) = self.samples.cached(id) {
                out.insert(id, buf);
            } else if !self.audio.failed.contains(&id)
                && let Some(asset) = self.doc.project().asset(id).cloned()
            {
                let path = self.asset_path(&asset);
                self.samples.request(id, path, rate);
            }
        }
        // Derived copies: tuned for clips with pitch edits, stretched for
        // clips that follow the song tempo. Made in the background the first
        // time one is needed; until it lands the clip keeps the copy it
        // played before, or its plain audio when it is not stretched.
        let tempo = TempoMap::from_segments(&self.doc.project().tempo);
        type Want = (Id, Id, Id, Vec<peel_document::PitchEdit>, Option<f64>);
        let wanted: Vec<Want> = self
            .doc
            .project()
            .arrangement()
            .clips
            .iter()
            .filter_map(|c| {
                let ClipContent::Audio { asset, pitch, .. } = &c.content else {
                    return None;
                };
                let key = crate::compile::clip_source_key(&tempo, c)?;
                (key != *asset).then(|| {
                    let ratio = crate::compile::stretch_ratio(&tempo, c);
                    (c.id, *asset, key, pitch.clone(), ratio)
                })
            })
            .collect();
        let keep: HashSet<Id> = wanted.iter().map(|w| w.2).collect();
        self.audio.stretched.retain(|k, _| keep.contains(k));
        let clips: HashSet<Id> = wanted.iter().map(|w| w.0).collect();
        self.audio.last_derived.retain(|c, _| clips.contains(c));
        for (clip, asset, key, edits, ratio) in wanted {
            if let Some(buf) = self.audio.stretched.get(&key) {
                out.insert(key, buf.clone());
                self.audio.last_derived.insert(clip, buf.clone());
                continue;
            }
            let Some(src) = out.get(&asset).cloned() else {
                continue;
            };
            if let std::collections::hash_map::Entry::Vacant(e) = out.entry(key) {
                if let Some(prev) = self.audio.last_derived.get(&clip) {
                    e.insert(prev.clone());
                } else if ratio.is_none() {
                    e.insert(src.clone());
                }
            }
            if self.audio.stretching.contains_key(&asset) {
                continue;
            }
            self.audio.stretching.insert(asset, key);
            if self.audio.stretch_tx.is_none() {
                let (tx, rx) = std::sync::mpsc::channel();
                self.audio.stretch_tx = Some(tx);
                self.audio.stretch_rx = Some(rx);
            }
            let tx = self.audio.stretch_tx.clone();
            std::thread::Builder::new()
                .name("peel-stretch".into())
                .spawn(move || {
                    let buf = crate::export::derived(&src, &edits, ratio);
                    if let Some(tx) = tx {
                        let _ = tx.send((key, buf));
                    }
                })
                .ok();
        }
        out
    }

    /// Takes finished stretches; true when any arrived (the plan must be
    /// rebuilt to use them).
    pub(crate) fn poll_stretches(&mut self) -> bool {
        let Some(rx) = &self.audio.stretch_rx else {
            return false;
        };
        let mut any = false;
        while let Ok((key, buf)) = rx.try_recv() {
            self.audio.stretching.retain(|_, k| *k != key);
            self.audio.stretched.insert(key, Arc::new(buf));
            any = true;
        }
        if any {
            self.audio.generation += 1;
        }
        any
    }

    /// The pitch analysis of `asset` for the pitch editor. Starts one in the
    /// background the first time it is asked for once the audio is
    /// decoded; `None` until it is ready.
    pub fn pitch_analysis(&mut self, asset: Id) -> Option<Arc<PitchAnalysis>> {
        if let Some(a) = self.audio.analyses.get(&asset) {
            return Some(a.clone());
        }
        if self.audio.analysing.contains(&asset) {
            return None;
        }
        let src = self.samples.cached(asset)?;
        self.audio.analysing.insert(asset);
        if self.audio.analysis_tx.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            self.audio.analysis_tx = Some(tx);
            self.audio.analysis_rx = Some(rx);
        }
        let tx = self.audio.analysis_tx.clone();
        std::thread::Builder::new()
            .name("peel-pitch".into())
            .spawn(move || {
                let track = crate::export::pitch_track(&src);
                let notes = peel_effects::melody::notes(&track);
                if let Some(tx) = tx {
                    let _ = tx.send((asset, PitchAnalysis { track, notes }));
                }
            })
            .ok();
        None
    }

    /// True while a pitch analysis runs.
    pub fn analysing_pitch(&self) -> bool {
        !self.audio.analysing.is_empty()
    }

    /// Takes finished pitch analyses.
    pub(crate) fn poll_analyses(&mut self) {
        let Some(rx) = &self.audio.analysis_rx else {
            return;
        };
        while let Ok((asset, a)) = rx.try_recv() {
            self.audio.analysing.remove(&asset);
            self.audio.analyses.insert(asset, Arc::new(a));
        }
    }

    /// True while a tempo-following clip's audio is being stretched.
    pub fn stretching(&self) -> bool {
        !self.audio.stretching.is_empty()
    }

    /// Audio of unmuted clips that is not decoded yet, with where to read it
    /// from, for the export thread to load itself.
    pub(crate) fn export_loads(&self) -> Vec<(Id, PathBuf)> {
        let p = self.doc.project();
        let arr = p.arrangement();
        let mut out: Vec<(Id, PathBuf)> = Vec::new();
        for clip in &arr.clips {
            let ClipContent::Audio { asset, .. } = &clip.content else {
                continue;
            };
            let lane_muted = arr.tracks.iter().any(|t| t.id == clip.track && t.muted);
            if clip.muted
                || lane_muted
                || self.samples.cached(*asset).is_some()
                || out.iter().any(|(id, _)| id == asset)
            {
                continue;
            }
            if let Some(a) = p.asset(*asset) {
                out.push((*asset, self.asset_path(a)));
            }
        }
        out
    }

    /// Audio for a clip finished loading: recompile when a clip uses it.
    pub(crate) fn audio_loaded(&mut self, asset: Id) {
        self.audio.failed.remove(&asset);
        if clip_assets(self.doc.project()).contains(&asset) {
            self.audio.generation += 1;
        }
    }

    /// Audio for an asset could not be decoded.
    pub(crate) fn audio_failed(&mut self, asset: Id) {
        self.audio.failed.insert(asset);
    }
}

#[cfg(test)]
#[path = "audio_tests.rs"]
mod tests;
