//! Sample editing: processing an audio clip's source into a new file.
//!
//! The source file is never written to. An edit decodes it at its own
//! rate, processes a range (or all of it), writes the result as a new
//! asset and points the clip at it as one undo step, so undo simply points
//! it back. Every edit keeps the file's length, so clip positions, fades,
//! pitch edits and take timing stay valid.
//!
//! The work runs on a worker thread. The worker also builds the engine-rate
//! buffer and waveform summary, which go into the sample cache before the
//! clip switches, so playback never drops out while the new file loads.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use peel_document::{AudioAsset, ClipContent, Id};
use peel_media::{Peaks, SampleBuffer, WavFormat};

use crate::Session;

/// Level a normalize brings the loudest sample to, in dBFS.
pub const NORMALIZE_DBFS: f32 = -1.0;
/// Length of the ramp at the edges of a partial edit, in seconds, so a
/// gain step does not click.
const EDGE_RAMP_S: f64 = 0.005;

/// One processing step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AudioEdit {
    /// Changes the level by this many dB.
    Gain(f32),
    /// Brings the loudest sample to [`NORMALIZE_DBFS`].
    Normalize,
    FadeIn,
    FadeOut,
    Silence,
    /// Removes any constant offset from zero.
    RemoveDc,
    /// Flips the polarity.
    Invert,
}

impl AudioEdit {
    /// The undo label.
    pub fn label(self) -> String {
        match self {
            AudioEdit::Gain(db) => format!("Gain {db:+.1} dB"),
            AudioEdit::Normalize => "Normalize".into(),
            AudioEdit::FadeIn => "Fade in".into(),
            AudioEdit::FadeOut => "Fade out".into(),
            AudioEdit::Silence => "Silence".into(),
            AudioEdit::RemoveDc => "Remove DC offset".into(),
            AudioEdit::Invert => "Invert polarity".into(),
        }
    }
}

/// Applies `edit` to frames `range` of `channels`. Returns false when
/// nothing changed. Edges of a range that do not reach the ends of the
/// file get a short ramp so the change does not click.
pub fn apply_edit(
    channels: &mut [Vec<f32>],
    sample_rate: u32,
    range: (usize, usize),
    edit: AudioEdit,
) -> bool {
    let frames = channels.first().map_or(0, Vec::len);
    let (a, b) = (range.0.min(frames), range.1.min(frames));
    if b <= a {
        return false;
    }
    let len = b - a;
    let ramp = ((f64::from(sample_rate) * EDGE_RAMP_S) as usize)
        .min(len / 2)
        .max(1);
    // How much of the edit applies at frame `i`: 1 inside, easing in and
    // out at edges that sit inside the file.
    let weight = |i: usize| -> f32 {
        let mut w = 1.0f32;
        if a > 0 && i - a < ramp {
            w = w.min((i - a) as f32 / ramp as f32);
        }
        if b < frames && b - i <= ramp {
            w = w.min((b - i - 1) as f32 / ramp as f32);
        }
        w
    };
    let gain_by = |channels: &mut [Vec<f32>], g: f32| {
        for ch in channels.iter_mut() {
            for (i, x) in ch.iter_mut().enumerate().take(b).skip(a) {
                *x *= 1.0 + (g - 1.0) * weight(i);
            }
        }
    };
    let before: Vec<Vec<f32>> = channels.iter().map(|c| c[a..b].to_vec()).collect();
    match edit {
        AudioEdit::Gain(db) => gain_by(channels, 10f32.powf(db / 20.0)),
        AudioEdit::Silence => gain_by(channels, 0.0),
        AudioEdit::Invert => gain_by(channels, -1.0),
        AudioEdit::Normalize => {
            let peak = channels
                .iter()
                .flat_map(|c| c[a..b].iter())
                .fold(0.0f32, |m, x| m.max(x.abs()));
            if peak <= 0.0 || !peak.is_finite() {
                return false;
            }
            gain_by(channels, 10f32.powf(NORMALIZE_DBFS / 20.0) / peak);
        }
        AudioEdit::FadeIn | AudioEdit::FadeOut => {
            let span = (len.max(2) - 1) as f32;
            for ch in channels.iter_mut() {
                for (i, x) in ch.iter_mut().enumerate().take(b).skip(a) {
                    let t = (i - a) as f32 / span;
                    *x *= if edit == AudioEdit::FadeIn {
                        t
                    } else {
                        1.0 - t
                    };
                }
            }
        }
        AudioEdit::RemoveDc => {
            for ch in channels.iter_mut() {
                let mean =
                    (ch[a..b].iter().map(|x| f64::from(*x)).sum::<f64>() / len as f64) as f32;
                for (i, x) in ch.iter_mut().enumerate().take(b).skip(a) {
                    *x -= mean * weight(i);
                }
            }
        }
    }
    channels
        .iter()
        .zip(&before)
        .any(|(c, old)| c[a..b] != old[..])
}

/// Level figures for a stretch of audio, for the editor's readout.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AudioStats {
    pub peak_db: f32,
    pub rms_db: f32,
    /// Mean of all channels, as a fraction of full scale.
    pub dc: f32,
    /// Samples at or beyond full scale.
    pub clipped: usize,
}

/// Peak, RMS, DC and clipping over frames `range` of `buf`.
pub fn audio_stats(buf: &SampleBuffer, range: (usize, usize)) -> AudioStats {
    let frames = buf.channels.first().map_or(0, Vec::len);
    let (a, b) = (range.0.min(frames), range.1.min(frames));
    let n = (b.saturating_sub(a) * buf.channels.len()).max(1) as f64;
    let (mut peak, mut sq, mut sum, mut clipped) = (0.0f32, 0.0f64, 0.0f64, 0usize);
    for ch in &buf.channels {
        for x in &ch[a..b.max(a)] {
            peak = peak.max(x.abs());
            sq += f64::from(*x) * f64::from(*x);
            sum += f64::from(*x);
            if x.abs() >= 0.9999 {
                clipped += 1;
            }
        }
    }
    let db = |v: f64| {
        if v > 1e-9 {
            20.0 * v.log10() as f32
        } else {
            -144.0
        }
    };
    AudioStats {
        peak_db: db(f64::from(peak)),
        rms_db: db((sq / n).sqrt()),
        dc: (sum / n) as f32,
        clipped,
    }
}

struct Processed {
    path: PathBuf,
    sample_rate: u32,
    channels: u16,
    frames: u64,
    engine: Arc<SampleBuffer>,
    peaks: Arc<Peaks>,
}

pub(crate) struct SampleEditJob {
    rx: Receiver<Result<Option<Processed>, String>>,
    clip: Id,
    source: Id,
    edit: AudioEdit,
}

fn process(
    source: &Path,
    out: &Path,
    seconds: Option<(f64, f64)>,
    edit: AudioEdit,
    engine_rate: f32,
) -> Result<Option<Processed>, String> {
    let mut buf = peel_media::decode_file(source).map_err(|e| e.to_string())?;
    let rate = buf.sample_rate.round() as u32;
    let frames = buf.channels.first().map_or(0, Vec::len);
    let range = seconds.map_or((0, frames), |(a, b)| {
        let f = |s: f64| ((s.max(0.0) * f64::from(rate)).round() as usize).min(frames);
        (f(a.min(b)), f(a.max(b)))
    });
    if !apply_edit(&mut buf.channels, rate, range, edit) {
        return Ok(None);
    }
    let channel_count = buf.channels.len() as u16;
    let chans: Vec<&[f32]> = buf.channels.iter().map(Vec::as_slice).collect();
    peel_media::write_wav(
        out,
        &chans,
        rate,
        WavFormat {
            bits: 32,
            dither: false,
        },
    )
    .map_err(|e| e.to_string())?;
    let engine = if (buf.sample_rate - engine_rate).abs() < 0.5 {
        buf
    } else {
        peel_media::resample(&buf, engine_rate)
    };
    let peaks = Arc::new(Peaks::compute(&engine));
    Ok(Some(Processed {
        path: out.to_path_buf(),
        sample_rate: rate,
        channels: channel_count,
        frames: frames as u64,
        engine: Arc::new(engine),
        peaks,
    }))
}

impl Session {
    /// Starts processing the audio under `clip`: `range` is a stretch of
    /// the source file in seconds, or all of it. The clip switches to the
    /// result when it is ready (see [`tick`](Session::tick)).
    pub fn edit_audio(
        &mut self,
        clip: Id,
        range: Option<(f64, f64)>,
        edit: AudioEdit,
    ) -> Result<(), String> {
        if self.sample_edit.is_some() {
            return Err("Still processing the last edit".into());
        }
        let source = self
            .project()
            .arrangement()
            .clips
            .iter()
            .find(|c| c.id == clip)
            .and_then(|c| match c.content {
                ClipContent::Audio { asset, .. } => Some(asset),
                _ => None,
            })
            .ok_or("That is not an audio clip")?;
        let asset = self
            .project()
            .asset(source)
            .cloned()
            .ok_or("The clip's audio is missing")?;
        let path = self.asset_path(&asset);
        let dir = self.recordings_dir();
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
        let out = dir.join(format!("edit-{:08x}.wav", Id::new().as_u128() as u32));
        let rate = self.sample_rate();
        let (tx, rx) = channel();
        std::thread::Builder::new()
            .name("peel-sample-edit".into())
            .spawn(move || {
                let _ = tx.send(process(&path, &out, range, edit, rate));
            })
            .map_err(|e| e.to_string())?;
        self.sample_edit = Some(SampleEditJob {
            rx,
            clip,
            source,
            edit,
        });
        Ok(())
    }

    /// Plays seconds `range` of `asset` on the preview route, at its true
    /// level. False when the audio is not decoded yet.
    pub fn audition_audio(&mut self, asset: Id, range: (f64, f64)) -> bool {
        let Some(buf) = self.samples.cached(asset) else {
            return false;
        };
        let rate = f64::from(buf.sample_rate);
        let frames = buf.channels.first().map_or(0, Vec::len);
        let at = |s: f64| ((s.max(0.0) * rate) as usize).min(frames);
        let (a, b) = (at(range.0.min(range.1)), at(range.0.max(range.1)));
        if b <= a {
            return false;
        }
        let slice = SampleBuffer {
            name: buf.name.clone(),
            sample_rate: buf.sample_rate,
            channels: buf.channels.iter().map(|c| c[a..b].to_vec()).collect(),
            root_key: buf.root_key,
            loop_range: None,
        };
        self.samples.cancel_preview();
        let _ = self.engine.send(peel_engine::EngineCommand::Preview {
            sample: Some(Arc::new(slice)),
            gain: 1.0,
        });
        true
    }

    /// True while an audio edit is being processed.
    pub fn audio_edit_busy(&self) -> bool {
        self.sample_edit.is_some()
    }

    /// The clips that share `clip`'s audio as one recording: every take
    /// of its stack or comp on the same file, or just the clip.
    pub fn audio_edit_targets(&self, clip: Id) -> Vec<Id> {
        let arr = self.project().arrangement();
        let Some(c) = arr.clips.iter().find(|c| c.id == clip) else {
            return Vec::new();
        };
        let ClipContent::Audio { asset, .. } = c.content else {
            return Vec::new();
        };
        let family = arr.comp_family(clip);
        if family.is_empty() {
            return vec![clip];
        }
        arr.clips
            .iter()
            .filter(|x| x.track == c.track)
            .filter(|x| match &x.content {
                ClipContent::Audio {
                    asset: a,
                    take: Some(t),
                    ..
                } => *a == asset && family.contains(&t.group),
                _ => false,
            })
            .map(|x| x.id)
            .collect()
    }

    /// Places a finished edit. Called from `tick`.
    pub(crate) fn poll_audio_edit(&mut self) {
        let Some(job) = &self.sample_edit else {
            return;
        };
        let result = match job.rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("The edit stopped unexpectedly".into()),
        };
        let job = self.sample_edit.take().expect("job");
        match result {
            Ok(None) => self.notify(format!("{}: nothing to change", job.edit.label()), false),
            Ok(Some(done)) => {
                if let Err(e) = self.place_audio_edit(&job, done) {
                    self.notify(format!("Could not edit the audio: {e}"), true);
                }
            }
            Err(e) => self.notify(format!("Could not edit the audio: {e}"), true),
        }
    }

    fn place_audio_edit(&mut self, job: &SampleEditJob, done: Processed) -> Result<(), String> {
        // The clip must still exist and still play the audio that was
        // processed (it may have been deleted, undone or replaced).
        let still = self.project().arrangement().clips.iter().any(|c| {
            c.id == job.clip
                && matches!(c.content, ClipContent::Audio { asset, .. } if asset == job.source)
        });
        let Some(source) = self.project().asset(job.source).cloned().filter(|_| still) else {
            let _ = std::fs::remove_file(&done.path);
            return Err("the clip changed while it was processing".into());
        };
        let mut asset = self.derived_asset(&done, &source)?;
        if asset.hash == source.hash {
            return Ok(());
        }
        let asset_id = Id::new();
        asset.id = asset_id;
        self.samples
            .insert(asset_id, done.engine.clone(), done.peaks.clone());
        let targets = self.audio_edit_targets(job.clip);
        let source_hash = source.hash.clone();
        self.doc.edit(job.edit.label(), |p| {
            crate::credits::inherit_credit(p, &source_hash, &asset.hash);
            p.assets.push(asset);
            for c in &mut p.arrangement_mut().clips {
                if targets.contains(&c.id)
                    && let ClipContent::Audio { asset, .. } = &mut c.content
                {
                    *asset = asset_id;
                }
            }
        });
        self.sync();
        Ok(())
    }

    /// The asset for an edit's file: a managed copy when the project is
    /// saved (the working file is then removed), otherwise the file where
    /// it was written.
    fn derived_asset(&self, done: &Processed, source: &AudioAsset) -> Result<AudioAsset, String> {
        let name = if source.name.contains("(edited)") {
            source.name.clone()
        } else {
            match source.name.rsplit_once('.') {
                Some((stem, _)) => format!("{stem} (edited).wav"),
                None => format!("{} (edited)", source.name),
            }
        };
        if let Some(project) = &self.path {
            let probe = peel_project::AudioProbe {
                sample_rate: done.sample_rate,
                channels: done.channels,
                frames: done.frames,
            };
            if let Ok(mut asset) =
                peel_project::import_asset_with(project, &done.path, |_| Some(probe))
            {
                let _ = std::fs::remove_file(&done.path);
                asset.name = name;
                return Ok(asset);
            }
        }
        let bytes = std::fs::read(&done.path).map_err(|e| e.to_string())?;
        Ok(AudioAsset {
            id: Id::NIL,
            hash: blake3::hash(&bytes).to_hex().to_string(),
            name,
            path: done.path.to_string_lossy().into_owned(),
            managed: false,
            sample_rate: done.sample_rate,
            channels: done.channels,
            frames: done.frames,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp_signal(n: usize) -> Vec<Vec<f32>> {
        vec![(0..n).map(|i| 0.5 + (i % 7) as f32 * 0.01).collect(); 2]
    }

    #[test]
    fn a_partial_edit_leaves_the_rest_bit_identical() {
        let src = ramp_signal(48_000);
        for edit in [
            AudioEdit::Gain(-6.0),
            AudioEdit::Normalize,
            AudioEdit::FadeIn,
            AudioEdit::FadeOut,
            AudioEdit::Silence,
            AudioEdit::RemoveDc,
            AudioEdit::Invert,
        ] {
            let mut c = src.clone();
            assert!(
                apply_edit(&mut c, 48_000, (10_000, 20_000), edit),
                "{edit:?}"
            );
            for ch in 0..2 {
                assert_eq!(c[ch][..10_000], src[ch][..10_000], "{edit:?} before");
                assert_eq!(c[ch][20_000..], src[ch][20_000..], "{edit:?} after");
            }
        }
    }

    #[test]
    fn gain_and_silence_ramp_in_at_inner_edges() {
        let mut c = vec![vec![1.0f32; 48_000]];
        apply_edit(&mut c, 48_000, (10_000, 20_000), AudioEdit::Silence);
        let ch = &c[0];
        // No step bigger than a ramp's slope at either edge.
        let biggest = ch
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        assert!(biggest < 0.01, "steps of {biggest}");
        assert_eq!(ch[15_000], 0.0);
        // A whole-file edit has no ramp to sit in.
        let mut d = vec![vec![1.0f32; 100]];
        apply_edit(&mut d, 48_000, (0, 100), AudioEdit::Silence);
        assert!(d[0].iter().all(|x| *x == 0.0));
    }

    #[test]
    fn normalize_reaches_the_target_and_reports_no_change_on_silence() {
        let mut c = vec![vec![0.25f32, -0.5, 0.1]];
        assert!(apply_edit(&mut c, 48_000, (0, 3), AudioEdit::Normalize));
        let target = 10f32.powf(NORMALIZE_DBFS / 20.0);
        assert!((c[0][1].abs() - target).abs() < 1e-5);
        let mut quiet = vec![vec![0.0f32; 10]];
        assert!(!apply_edit(
            &mut quiet,
            48_000,
            (0, 10),
            AudioEdit::Normalize
        ));
        assert!(!apply_edit(
            &mut quiet,
            48_000,
            (0, 10),
            AudioEdit::Gain(6.0)
        ));
    }

    #[test]
    fn remove_dc_centres_the_signal() {
        let mut c = vec![
            (0..4800)
                .map(|i| 0.2 + if i % 2 == 0 { 0.1 } else { -0.1 })
                .collect(),
        ];
        apply_edit(&mut c, 48_000, (0, 4800), AudioEdit::RemoveDc);
        let mean: f32 = c[0].iter().sum::<f32>() / 4800.0;
        assert!(mean.abs() < 1e-4, "{mean}");
    }

    #[test]
    fn stats_measure_peak_rms_dc_and_clipping() {
        let buf = SampleBuffer {
            name: String::new(),
            sample_rate: 48_000.0,
            channels: vec![vec![1.0, -1.0, 0.5, 0.5]],
            root_key: 60,
            loop_range: None,
        };
        let s = audio_stats(&buf, (0, 4));
        assert!(s.peak_db.abs() < 1e-4);
        assert_eq!(s.clipped, 2);
        assert!((s.dc - 0.25).abs() < 1e-6);
    }
}
