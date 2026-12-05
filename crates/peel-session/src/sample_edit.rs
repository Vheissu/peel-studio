//! Sample editing: processing an audio clip's source into a new file.
//!
//! The source file is never written to. An edit decodes it at its own
//! rate, processes a range (or all of it), writes the result as a new
//! asset and points the clip at it as one undo step, so undo simply points
//! it back. Most edits keep the file's length, so clip positions, fades,
//! pitch edits and take timing stay valid. Crop and Delete change it: the
//! clip is remapped so what it still plays stays where it was (Crop) or
//! closes up (Delete), and only that clip moves to the new file.
//!
//! The work runs on a worker thread. The worker also builds the engine-rate
//! buffer and waveform summary, which go into the sample cache before the
//! clip switches, so playback never drops out while the new file loads.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use peel_document::{AudioAsset, AudioMarker, AudioStep, Clip, ClipContent, Id, Time};
use peel_media::{Peaks, SampleBuffer, WavFormat};
use peel_time::TempoMap;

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
    /// Plays the selection backwards.
    Reverse,
    /// Swaps the left and right channels.
    SwapChannels,
    /// Puts the mix of all channels on each of them.
    MixToMono,
    /// Keeps only the selection.
    Crop,
    /// Removes the selection and closes the gap.
    Delete,
    /// Puts the copied audio in place of the selection, or in at a point
    /// when the selection is empty.
    Paste,
    /// Fills the selection, in a band of frequencies (Hz; all of them when
    /// `None`), from the sound either side of it: for clicks, thumps and
    /// short noises.
    Repair(Option<(f32, f32)>),
    /// Lowers a band of frequencies (Hz) by this many dB over the
    /// selection.
    ReduceBand((f32, f32), f32),
}

/// "2.0–4.5 kHz" or "80–300 Hz".
fn band_label((lo, hi): (f32, f32)) -> String {
    if hi >= 1000.0 {
        format!("{:.1}–{:.1} kHz", lo / 1000.0, hi / 1000.0)
    } else {
        format!("{lo:.0}–{hi:.0} Hz")
    }
}

/// The part of a marker or region a drag moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerEdge {
    /// A region's start, or a marker.
    Start,
    /// A region's end.
    End,
    /// The whole region, keeping its length, or a marker.
    Whole,
}

/// The shortest region a drag leaves, in seconds.
const MIN_REGION_S: f64 = 1e-3;

/// Steps per beat for remapped clip times: fine enough to be exact to the
/// sample at any tempo.
const FINE: i64 = 1 << 22;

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
            AudioEdit::Reverse => "Reverse audio".into(),
            AudioEdit::SwapChannels => "Swap channels".into(),
            AudioEdit::MixToMono => "Mix to mono".into(),
            AudioEdit::Crop => "Crop audio".into(),
            AudioEdit::Delete => "Delete audio".into(),
            AudioEdit::Paste => "Paste audio".into(),
            AudioEdit::Repair(None) => "Repair audio".into(),
            AudioEdit::Repair(Some(band)) => format!("Repair {}", band_label(band)),
            AudioEdit::ReduceBand(band, db) => format!("Reduce {} by {db:.0} dB", band_label(band)),
        }
    }

    /// True for the edits that change the file's length.
    pub fn changes_length(self) -> bool {
        matches!(self, AudioEdit::Crop | AudioEdit::Delete | AudioEdit::Paste)
    }
}

/// Puts `insert` in place of frames `a..b` of `channels` (an insert when
/// `a == b`). Joins inside the file ease out and in over a few
/// milliseconds so they do not click.
pub fn splice_frames(
    channels: &[Vec<f32>],
    sample_rate: u32,
    (a, b): (usize, usize),
    insert: &[Vec<f32>],
) -> Vec<Vec<f32>> {
    let n = channels.first().map_or(0, Vec::len);
    let (a, b) = (a.min(n), b.min(n).max(a.min(n)));
    let len = insert.first().map_or(0, Vec::len);
    let ramp = ((f64::from(sample_rate) * EDGE_RAMP_S / 2.0) as usize)
        .min(len / 2)
        .max(1);
    channels
        .iter()
        .enumerate()
        .map(|(i, c)| {
            // The copy's channels fitted to the file's: a mono copy goes to
            // every channel, more channels fold down to one.
            let piece: Vec<f32> = if insert.len() == channels.len() {
                insert[i].clone()
            } else if channels.len() == 1 {
                let k = insert.len().max(1) as f32;
                (0..len)
                    .map(|j| insert.iter().map(|ch| ch[j]).sum::<f32>() / k)
                    .collect()
            } else {
                insert[i % insert.len().max(1)].clone()
            };
            let mut out = Vec::with_capacity(n - (b - a) + len);
            out.extend_from_slice(&c[..a]);
            out.extend_from_slice(&piece);
            out.extend_from_slice(&c[b..]);
            // Only a join with audio on both sides eases.
            let ease = |out: &mut [f32], at: usize, join: bool| {
                if !join {
                    return;
                }
                let k = ramp.min(at).min(out.len() - at);
                for j in 0..k {
                    let w = (j as f32 + 0.5) / k as f32;
                    out[at - 1 - j] *= w;
                    out[at + j] *= w;
                }
            };
            ease(&mut out, a, a > 0 && len > 0);
            ease(&mut out, a + len, len > 0 && b < n);
            out
        })
        .collect()
}

/// Removes or keeps frames `a..b`, returning the new channels. A delete
/// crossfades the two sides of the cut over a few milliseconds so the join
/// does not click; a crop eases its new ends in and out.
pub fn cut_frames(
    channels: &[Vec<f32>],
    sample_rate: u32,
    (a, b): (usize, usize),
    edit: AudioEdit,
) -> Vec<Vec<f32>> {
    let n = channels.first().map_or(0, Vec::len);
    let (a, b) = (a.min(n), b.min(n).max(a.min(n)));
    let ramp = (f64::from(sample_rate) * EDGE_RAMP_S) as usize;
    match edit {
        AudioEdit::Crop => channels
            .iter()
            .map(|c| {
                let mut out = c[a..b].to_vec();
                let len = out.len();
                let r = ramp.min(len / 2).max(1);
                for i in 0..r.min(len) {
                    let w = i as f32 / r as f32;
                    if a > 0 {
                        out[i] *= w;
                    }
                    if b < n {
                        out[len - 1 - i] *= w;
                    }
                }
                out
            })
            .collect(),
        _ => {
            // Half the crossfade on each side of each cut edge.
            let h = (ramp / 2).min(a).min(n - b).min((b - a) / 2);
            channels
                .iter()
                .map(|c| {
                    let mut out = Vec::with_capacity(n - (b - a));
                    out.extend_from_slice(&c[..a - h]);
                    for i in 0..2 * h {
                        let w = (i as f32 + 0.5) / (2 * h) as f32;
                        out.push(c[a - h + i] * (1.0 - w) + c[b - h + i] * w);
                    }
                    out.extend_from_slice(&c[b + h..]);
                    out
                })
                .collect()
        }
    }
}

/// Removes frame ranges `cuts` (in order and apart) from `channels`,
/// easing what is kept in and out at each removed stretch as a crop does,
/// so each kept part starts and ends at silence.
pub fn keep_between(
    channels: &[Vec<f32>],
    sample_rate: u32,
    cuts: &[(usize, usize)],
) -> Vec<Vec<f32>> {
    let n = channels.first().map_or(0, Vec::len);
    let ramp = (f64::from(sample_rate) * EDGE_RAMP_S) as usize;
    // The kept parts, and whether a removed stretch sits on each side.
    let mut kept = Vec::new();
    let mut at = 0;
    for &(a, b) in cuts {
        let (a, b) = (a.min(n), b.min(n));
        if a > at {
            kept.push((at, a));
        }
        at = at.max(b);
    }
    if at < n {
        kept.push((at, n));
    }
    channels
        .iter()
        .map(|c| {
            let mut out = Vec::with_capacity(kept.iter().map(|(a, b)| b - a).sum());
            for &(a, b) in &kept {
                let piece = out.len();
                out.extend_from_slice(&c[a..b]);
                let len = b - a;
                let r = ramp.min(len / 2).max(1);
                for i in 0..r.min(len) {
                    let w = i as f32 / r as f32;
                    if a > 0 {
                        out[piece + i] *= w;
                    }
                    if b < n {
                        out[piece + len - 1 - i] *= w;
                    }
                }
            }
            out
        })
        .collect()
}

/// Where `clip` lands once its file is cut at `range` (file seconds):
/// what it still plays keeps its place in the song after a crop, and
/// closes up after a delete. `None` when nothing of the clip would be left.
/// Pitch edits move with their audio; fades are kept within the clip.
pub fn remap_cut_clip(
    clip: &Clip,
    tempo: &TempoMap,
    (a, b): (f64, f64),
    edit: AudioEdit,
    inserted: f64,
) -> Option<Clip> {
    match edit {
        // A crop removes everything before and after the selection.
        AudioEdit::Crop => remap_cuts(
            clip,
            tempo,
            &[(a.min(0.0), a), (b, f64::INFINITY)],
            true,
            0.0,
        ),
        AudioEdit::Paste => remap_cuts(clip, tempo, &[(a, b)], false, inserted),
        _ => remap_cuts(clip, tempo, &[(a, b)], false, 0.0),
    }
}

/// Where `clip` lands once stretches `cuts` (file seconds, in order and
/// apart) are removed from its file. With `crop`, what it still plays
/// keeps its place in the song; otherwise it closes up. `inserted` is the
/// audio a paste put in place of its one cut. `None` when nothing of the
/// clip would be left.
pub fn remap_cuts(
    clip: &Clip,
    tempo: &TempoMap,
    cuts: &[(f64, f64)],
    crop: bool,
    inserted: f64,
) -> Option<Clip> {
    let s0 = tempo.beat_to_seconds(clip.start.as_f64());
    let s1 = tempo.beat_to_seconds(clip.end().as_f64());
    // A clip that follows the song tempo plays a stretched copy: its
    // window in file seconds is the stretched one over the ratio.
    let ratio = crate::compile::stretch_ratio(tempo, clip).unwrap_or(1.0);
    let w0 = crate::compile::clip_source_start_seconds(tempo, clip) / ratio;
    let w1 = w0 + (s1 - s0) / ratio;
    let map = |t: f64| {
        let mut x = t;
        for &(a, b) in cuts {
            if t <= a {
            } else if t < b {
                x -= t - a;
            } else {
                x -= (b - a) - inserted;
            }
        }
        x
    };
    let (mut n0, mut n1) = (map(w0), map(w1));
    if inserted > 0.0
        && let [(a, b)] = cuts
    {
        // The clip keeps the pasted audio when its window reaches into the
        // replaced stretch from either side, or touches an insert point.
        const EPS: f64 = 1e-4;
        if w0 > a + EPS && w0 < b - EPS {
            n0 = *a;
        }
        if w1 >= a - EPS && w1 <= b + EPS {
            n1 = a + inserted;
        }
    }
    if n1 - n0 < 1e-4 {
        return None;
    }
    // A crop moves the start by what was trimmed off what plays first:
    // the front of the window, or its end when the clip plays reversed.
    let reversed = matches!(clip.content, ClipContent::Audio { reversed: true, .. });
    let trimmed = if !crop {
        0.0
    } else if reversed {
        let mut t = w1;
        for &(a, b) in cuts.iter().rev() {
            if a < t && t <= b {
                t = a;
            }
        }
        w1 - t
    } else {
        let mut t = w0;
        for &(a, b) in cuts {
            if a <= t && t < b {
                t = b;
            }
        }
        t - w0
    };
    let new_s0 = s0 + trimmed * ratio;
    // A delete keeps the start exactly; a crop moves it.
    let start = if crop {
        Time::from_f64(tempo.seconds_to_beat(new_s0), FINE)
    } else {
        clip.start
    };
    let mut c = clip.clone();
    c.start = start;
    // The stretch is set by the tempo where the clip starts, which a crop
    // may move.
    let ratio = crate::compile::stretch_ratio(tempo, &c).unwrap_or(1.0);
    let end = Time::from_f64(tempo.seconds_to_beat(new_s0 + (n1 - n0) * ratio), FINE);
    c.length = end - start;
    c.offset = Time::from_f64(n0 * ratio * tempo.bpm_at(start.as_f64()) / 60.0, FINE);
    if let ClipContent::Audio {
        fade_in,
        fade_out,
        pitch,
        ..
    } = &mut c.content
    {
        *fade_in = (*fade_in).min(c.length);
        *fade_out = (*fade_out).min(c.length - *fade_in);
        for e in pitch.iter_mut() {
            e.start = map(e.start);
            e.end = map(e.end);
        }
        pitch.retain(|e| e.end - e.start > 1e-3);
    }
    Some(c)
}

/// Where a segment `clip` of a comped recording lands once song beats
/// `span` are cut from the recording and stretches `cuts` (file seconds)
/// from its file. Every edge goes through the same mapping of song time, so
/// segments that met still meet exactly. With `crop`, only `span` is kept
/// and stays in place; otherwise what follows it closes up. `None` when
/// nothing of the clip is left. Comps that play reversed or follow the
/// tempo are refused before this.
pub fn remap_comp_clip(
    clip: &Clip,
    tempo: &TempoMap,
    cuts: &[(f64, f64)],
    crop: bool,
    (a, b): (Time, Time),
) -> Option<Clip> {
    let sec = |t: Time| tempo.beat_to_seconds(t.as_f64());
    let removed = sec(b) - sec(a);
    let edge = |t: Time| -> Time {
        if crop {
            t.max(a).min(b)
        } else if t <= a {
            t
        } else if t < b {
            a
        } else {
            Time::from_f64(tempo.seconds_to_beat(sec(t) - removed), FINE)
        }
    };
    let (start, end) = (edge(clip.start), edge(clip.end()));
    if end <= start {
        return None;
    }
    // The first song time of the clip that is kept, and where it is in
    // the file before and after the cut.
    let first = if crop {
        clip.start.max(a)
    } else if clip.start >= a && clip.start < b {
        b
    } else {
        clip.start
    };
    let old_file =
        crate::compile::clip_source_start_seconds(tempo, clip) + sec(first) - sec(clip.start);
    let mut new_file = old_file;
    for &(p, q) in cuts {
        if old_file >= q - 1e-9 {
            new_file -= q - p;
        } else if old_file > p {
            new_file -= old_file - p;
        }
    }
    let mut c = clip.clone();
    c.start = start;
    c.length = end - start;
    c.offset = Time::from_f64(
        new_file.max(0.0) * tempo.bpm_at(start.as_f64()) / 60.0,
        FINE,
    );
    let length = c.length;
    // Where a delete brings two segments together they crossfade, as at
    // any comp join.
    let joined_end = !crop && clip.end() > a && clip.end() <= b && clip.start < a;
    let joined_start = !crop && clip.start >= a && clip.start < b && clip.end() > b;
    if let ClipContent::Audio {
        fade_in,
        fade_out,
        pitch,
        ..
    } = &mut c.content
    {
        if joined_start {
            *fade_in = peel_document::COMP_FADE;
        }
        if joined_end {
            *fade_out = peel_document::COMP_FADE;
        }
        *fade_in = (*fade_in).min(length);
        *fade_out = (*fade_out).min(length - *fade_in);
        // Pitch edits are in file seconds.
        let map = |t: f64| {
            let mut x = t;
            for &(p, q) in cuts {
                if t >= q {
                    x -= q - p;
                } else if t > p {
                    x -= t - p;
                }
            }
            x
        };
        for e in pitch.iter_mut() {
            e.start = map(e.start);
            e.end = map(e.end);
        }
        pitch.retain(|e| e.end - e.start > 1e-3);
    }
    Some(c)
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
    // Spectral edits work in overlapping frames, which ease them in and
    // out by themselves.
    let spectral = match edit {
        AudioEdit::Repair(band) => Some((band, peel_dsp::spectral::BandEdit::Repair)),
        AudioEdit::ReduceBand(band, db) => Some((
            Some(band),
            peel_dsp::spectral::BandEdit::Gain(10f32.powf(-db.abs() / 20.0)),
        )),
        _ => None,
    };
    if let Some((band, how)) = spectral {
        let mut changed = false;
        for ch in channels.iter_mut() {
            changed |= peel_dsp::spectral::edit_band(ch, sample_rate as f32, (a, b), band, how);
        }
        return changed;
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
    // Moves each channel towards `target` (frames `a..b`), easing at the
    // edges like a gain change.
    let blend = |channels: &mut [Vec<f32>], target: &[Vec<f32>]| {
        for (ch, t) in channels.iter_mut().zip(target) {
            for (i, x) in ch.iter_mut().enumerate().take(b).skip(a) {
                let w = weight(i);
                *x = if w >= 1.0 {
                    t[i - a]
                } else {
                    *x + (t[i - a] - *x) * w
                };
            }
        }
    };
    match edit {
        AudioEdit::Reverse => {
            let target: Vec<Vec<f32>> = before
                .iter()
                .map(|c| c.iter().rev().copied().collect())
                .collect();
            blend(channels, &target);
        }
        AudioEdit::SwapChannels => {
            if before.len() < 2 {
                return false;
            }
            let mut target = before.clone();
            target.swap(0, 1);
            blend(channels, &target);
        }
        AudioEdit::MixToMono => {
            if before.len() < 2 {
                return false;
            }
            let k = before.len() as f32;
            let mono: Vec<f32> = (0..len)
                .map(|i| before.iter().map(|c| c[i]).sum::<f32>() / k)
                .collect();
            let target = vec![mono; before.len()];
            blend(channels, &target);
        }
        AudioEdit::Gain(db) => gain_by(channels, 10f32.powf(db / 20.0)),
        AudioEdit::Silence => gain_by(channels, 0.0),
        AudioEdit::Invert => gain_by(channels, -1.0),
        // Length changes go through `cut_frames`.
        AudioEdit::Crop | AudioEdit::Delete | AudioEdit::Paste => return false,
        AudioEdit::Repair(_) | AudioEdit::ReduceBand(..) => unreachable!("handled above"),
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

/// Where a file's markers land once `edit` has processed stretch `(a, b)`
/// (file seconds), `inserted` seconds coming in for a paste. A point in
/// audio that is cut away goes; a region keeps what is left of it.
pub fn remap_markers(
    markers: &[AudioMarker],
    edit: AudioEdit,
    (a, b): (f64, f64),
    inserted: f64,
) -> Vec<AudioMarker> {
    let inside = |t: f64| t > a && t < b;
    markers
        .iter()
        .filter_map(|m| {
            let mut m = m.clone();
            match (edit, m.end) {
                (AudioEdit::Reverse, None) if inside(m.start) => m.start = a + b - m.start,
                (AudioEdit::Reverse, Some(e)) if m.start >= a && e <= b => {
                    (m.start, m.end) = (a + b - e, Some(a + b - m.start));
                }
                (AudioEdit::Crop, None) => {
                    if !(a..=b).contains(&m.start) {
                        return None;
                    }
                    m.start -= a;
                }
                (AudioEdit::Crop, Some(e)) => {
                    let (s, e) = (m.start.max(a) - a, e.min(b) - a);
                    if e <= s {
                        return None;
                    }
                    (m.start, m.end) = (s, Some(e));
                }
                (AudioEdit::Delete | AudioEdit::Paste, end) => {
                    let ins = if edit == AudioEdit::Paste {
                        inserted
                    } else {
                        0.0
                    };
                    let after = |t: f64| t - (b - a) + ins;
                    match end {
                        None if inside(m.start) => return None,
                        // A point right at an insert stays before the
                        // pasted audio.
                        None if m.start > b || (m.start == b && b > a) => m.start = after(m.start),
                        None => {}
                        Some(e) => {
                            let s = if m.start <= a {
                                m.start
                            } else if m.start < b {
                                a
                            } else {
                                after(m.start)
                            };
                            let e = if e <= a {
                                e
                            } else if e < b {
                                a + ins
                            } else {
                                after(e)
                            };
                            if e <= s {
                                return None;
                            }
                            (m.start, m.end) = (s, Some(e));
                        }
                    }
                }
                _ => {}
            }
            Some(m)
        })
        .collect()
}

/// Moves pitch edits inside a reversed stretch (file seconds) to where
/// their audio now is. One that straddles an edge no longer has its note
/// in one piece, so it goes.
fn mirror_pitch_edits(pitch: &mut Vec<peel_document::PitchEdit>, (a, b): (f64, f64)) {
    pitch.retain(|e| e.end <= a || e.start >= b || (e.start >= a && e.end <= b));
    for e in pitch.iter_mut() {
        if e.start >= a && e.end <= b {
            (e.start, e.end) = (a + b - e.end, a + b - e.start);
        }
    }
    pitch.sort_by(|x, y| x.start.total_cmp(&y.start));
}

/// Level below which the ends of a file count as silence, in dBFS.
pub const SILENCE_DBFS: f32 = -60.0;

/// The stretch of `buf` from its first to its last sample above
/// [`SILENCE_DBFS`], in seconds; `None` when it is all silence.
pub fn sound_span(buf: &SampleBuffer) -> Option<(f64, f64)> {
    let floor = 10f32.powf(SILENCE_DBFS / 20.0);
    let frames = buf.channels.first().map_or(0, Vec::len);
    let loud = |i: usize| buf.channels.iter().any(|c| c[i].abs() > floor);
    let first = (0..frames).find(|&i| loud(i))?;
    let last = (0..frames).rev().find(|&i| loud(i))?;
    let rate = f64::from(buf.sample_rate);
    Some((first as f64 / rate, (last + 1) as f64 / rate))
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

/// The length of `buf` in seconds.
fn seconds_of(buf: &SampleBuffer) -> f64 {
    buf.channels.first().map_or(0, Vec::len) as f64 / f64::from(buf.sample_rate)
}

struct Processed {
    path: PathBuf,
    sample_rate: u32,
    channels: u16,
    frames: u64,
    engine: Arc<SampleBuffer>,
    peaks: Arc<Peaks>,
    /// The processed stretch in file seconds, snapped to samples.
    cut: (f64, f64),
    /// Seconds of audio a paste put in.
    inserted: f64,
    /// The stretches a cut on takes removed, in file seconds, snapped to
    /// samples.
    cuts: Option<Vec<(f64, f64)>>,
}

/// What a crop or delete on takes removes: see [`Session::take_cuts`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TakeCuts {
    /// Every take it moves.
    pub clips: Vec<Id>,
    /// File seconds to remove, in order and apart.
    pub cuts: Vec<(f64, f64)>,
    /// For a comp, the song beats cut from it.
    pub comp: Option<(Time, Time)>,
    /// For a stack, where each take (by its index in `clips`) starts
    /// afterwards: seconds after the opened take's new start. Takes that
    /// began later in the pass move with what the cut removes before them.
    pub leads: Vec<f64>,
}

const OVERLAPPING_TAKES: &str =
    "A take plays on into another's part of the recording, so the cut would reach it too";

/// True when a cut made for one take (`owned`: the take's index and the
/// file seconds) falls inside another take's file window (`windows`) where
/// that take does not lose the same audio itself: a take stretched past
/// the end of its pass would lose audio it plays.
fn cuts_reach_other_takes(owned: &[(usize, (f64, f64))], windows: &[(f64, f64)]) -> bool {
    // Pass windows are rounded to the recording grid, so neighbours may
    // touch by a tick; real overlaps are far longer.
    const EPS: f64 = 5e-4;
    owned.iter().any(|&(i, (a, b))| {
        windows.iter().enumerate().any(|(j, &(x0, x1))| {
            if j == i {
                return false;
            }
            let (p, q) = (a.max(x0), b.min(x1));
            if q - p <= EPS {
                return false;
            }
            // What take `j` loses itself covers the overlap.
            let mut own: Vec<(f64, f64)> = owned
                .iter()
                .filter(|(k, _)| *k == j)
                .map(|(_, c)| *c)
                .collect();
            own.sort_by(|x, y| x.0.total_cmp(&y.0));
            let mut reach = p;
            for (c0, c1) in own {
                if c0 <= reach + EPS {
                    reach = reach.max(c1);
                }
            }
            reach < q - EPS
        })
    })
}

/// `cuts` sorted, with overlapping and touching stretches joined and empty
/// ones dropped.
fn merge_cuts(mut cuts: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    cuts.retain(|(a, b)| b - a >= 1e-6);
    cuts.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (a, b) in cuts {
        match merged.last_mut() {
            Some(last) if a <= last.1 + 1e-6 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    merged
}

pub(crate) struct SampleEditJob {
    rx: Receiver<Result<Option<Processed>, String>>,
    clip: Id,
    source: Id,
    edit: AudioEdit,
    range: Option<(f64, f64)>,
    /// The stretches a cut on takes removes, as planned.
    cuts: Option<Vec<(f64, f64)>>,
}

fn process(
    source: &Path,
    out: &Path,
    seconds: Option<(f64, f64)>,
    edit: AudioEdit,
    engine_rate: f32,
    paste: Option<Arc<SampleBuffer>>,
    cuts: Option<Vec<(f64, f64)>>,
) -> Result<Option<Processed>, String> {
    let mut buf = peel_media::decode_file(source).map_err(|e| e.to_string())?;
    let rate = buf.sample_rate.round() as u32;
    let frames = buf.channels.first().map_or(0, Vec::len);
    let range = seconds.map_or((0, frames), |(a, b)| {
        let f = |s: f64| ((s.max(0.0) * f64::from(rate)).round() as usize).min(frames);
        (f(a.min(b)), f(a.max(b)))
    });
    let mut inserted = 0.0;
    let at = |s: f64| ((s.max(0.0) * f64::from(rate)).round() as usize).min(frames);
    let cuts = cuts.map(|cuts| {
        let mut frames: Vec<(usize, usize)> = cuts
            .iter()
            .map(|&(a, b)| (at(a), at(b)))
            .filter(|(a, b)| b > a)
            .collect();
        frames.dedup();
        frames
    });
    if let Some(cuts) = &cuts {
        if cuts.is_empty() {
            return Ok(None);
        }
        if edit == AudioEdit::Crop {
            buf.channels = keep_between(&buf.channels, rate, cuts);
        } else {
            // From the end, so each cut leaves the frames before it in place.
            for &range in cuts.iter().rev() {
                buf.channels = cut_frames(&buf.channels, rate, range, AudioEdit::Delete);
            }
        }
    } else if edit == AudioEdit::Paste {
        let copy = paste.ok_or("Nothing has been copied")?;
        // At the file's own rate.
        let copy = if (copy.sample_rate - buf.sample_rate).abs() < 0.5 {
            copy
        } else {
            Arc::new(peel_media::resample(&copy, buf.sample_rate))
        };
        let len = copy.channels.first().map_or(0, Vec::len);
        if len == 0 {
            return Ok(None);
        }
        inserted = len as f64 / f64::from(rate);
        buf.channels = splice_frames(&buf.channels, rate, range, &copy.channels);
    } else if edit.changes_length() {
        if range.1 <= range.0 || (edit == AudioEdit::Crop && range == (0, frames)) {
            return Ok(None);
        }
        buf.channels = cut_frames(&buf.channels, rate, range, edit);
    } else if !apply_edit(&mut buf.channels, rate, range, edit) {
        return Ok(None);
    }
    let frames = buf.channels.first().map_or(0, Vec::len);
    if frames == 0 {
        return Err("nothing would be left of the file".into());
    }
    // The exact cut, at the file's own sample positions.
    let cut = (
        range.0 as f64 / f64::from(rate),
        range.1 as f64 / f64::from(rate),
    );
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
        cut,
        inserted,
        cuts: cuts.map(|c| {
            c.iter()
                .map(|&(a, b)| (a as f64 / f64::from(rate), b as f64 / f64::from(rate)))
                .collect()
        }),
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
        if edit.changes_length() {
            let what = match edit {
                AudioEdit::Crop => "crop",
                AudioEdit::Paste => "replace, or click where to paste,",
                _ => "delete",
            };
            let range = range.ok_or_else(|| format!("Select the audio to {what} first"))?;
            self.cut_refusal(clip, range, edit).map_or(Ok(()), Err)?;
        }
        if matches!(edit, AudioEdit::Repair(_) | AudioEdit::ReduceBand(..)) && range.is_none() {
            return Err("Select the sound to work on first".into());
        }
        // A repair works from the sound either side of the selection.
        if let (AudioEdit::Repair(_), Some((a, b))) = (edit, range)
            && let Some(asset) = self.clip_audio_asset(clip)
            && let Some(info) = self.project().asset(asset)
        {
            let duration = info.frames as f64 / f64::from(info.sample_rate.max(1));
            const NEED: f64 = 0.05;
            if a.min(b) < NEED && a.max(b) > duration - NEED {
                return Err("Leave some sound either side of the selection to repair from".into());
            }
        }
        let cuts = match (edit, range) {
            (AudioEdit::Crop | AudioEdit::Delete, Some(range)) => {
                self.take_cuts(clip, range, edit)?.map(|t| t.cuts)
            }
            _ => None,
        };
        let paste = (edit == AudioEdit::Paste)
            .then(|| self.audio_clipboard.clone())
            .flatten();
        // Reversing the whole file would make a clip that plays part of it
        // play other audio: with nothing selected, reverse the clip's part.
        let range = match (edit, range) {
            (AudioEdit::Reverse, None) => Some(
                self.clip_file_window(clip)
                    .ok_or("That is not an audio clip")?,
            ),
            _ => range,
        };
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
        let planned = cuts.clone();
        std::thread::Builder::new()
            .name("peel-sample-edit".into())
            .spawn(move || {
                let _ = tx.send(process(&path, &out, range, edit, rate, paste, planned));
            })
            .map_err(|e| e.to_string())?;
        self.sample_edit = Some(SampleEditJob {
            rx,
            clip,
            source,
            edit,
            range,
            cuts,
        });
        Ok(())
    }

    /// Copies seconds `range` of `clip`'s audio for [`AudioEdit::Paste`].
    pub fn copy_audio(&mut self, clip: Id, range: (f64, f64)) -> Result<(), String> {
        let asset = self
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
        let buf = self
            .samples
            .cached(asset)
            .ok_or("The audio is still loading")?;
        let rate = f64::from(buf.sample_rate);
        let frames = buf.channels.first().map_or(0, Vec::len);
        let at = |s: f64| ((s.max(0.0) * rate).round() as usize).min(frames);
        let (a, b) = (at(range.0.min(range.1)), at(range.0.max(range.1)));
        if b <= a {
            return Err("Select the audio to copy first".into());
        }
        self.audio_clipboard = Some(Arc::new(SampleBuffer {
            name: buf.name.clone(),
            sample_rate: buf.sample_rate,
            channels: buf.channels.iter().map(|c| c[a..b].to_vec()).collect(),
            root_key: buf.root_key,
            loop_range: None,
        }));
        Ok(())
    }

    /// Adds a marker at `start` (seconds into `asset`'s file), or a region
    /// to `end`, named by its number. Returns its id.
    pub fn add_audio_marker(
        &mut self,
        asset: Id,
        start: f64,
        end: Option<f64>,
    ) -> Result<Id, String> {
        let a = self.project().asset(asset).ok_or("That audio is missing")?;
        let (start, end) = match end {
            Some(e) if (e - start).abs() >= 1e-3 => (start.min(e), Some(start.max(e))),
            Some(_) => return Err("Select a stretch for the region".into()),
            None => (start, None),
        };
        if !start.is_finite() || start < 0.0 {
            return Err("That is outside the file".into());
        }
        // The next number of its kind not already in use.
        let kind = if end.is_some() { "Region" } else { "Marker" };
        let mut n = a
            .markers
            .iter()
            .filter(|m| {
                m.name
                    .strip_prefix(kind)
                    .and_then(|r| r.strip_prefix(' '))
                    .is_some_and(|r| r.parse::<u32>().is_ok())
            })
            .count()
            + 1;
        while a.markers.iter().any(|m| m.name == format!("{kind} {n}")) {
            n += 1;
        }
        let name = format!("{kind} {n}");
        let id = Id::new();
        let label = if end.is_some() {
            "Add region"
        } else {
            "Add marker"
        };
        self.doc.edit(label, |p| {
            if let Some(a) = p.assets.iter_mut().find(|a| a.id == asset) {
                a.markers.push(AudioMarker {
                    id,
                    name,
                    start,
                    end,
                    pitch: None,
                });
                a.markers.sort_by(|x, y| x.start.total_cmp(&y.start));
            }
        });
        Ok(id)
    }

    /// Renames a marker or region.
    pub fn rename_audio_marker(&mut self, asset: Id, marker: Id, name: &str) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        self.doc.edit("Rename marker", |p| {
            if let Some(m) = p
                .assets
                .iter_mut()
                .find(|a| a.id == asset)
                .and_then(|a| a.markers.iter_mut().find(|m| m.id == marker))
            {
                m.name = name;
            }
        });
    }

    /// Moves `edge` of a marker or region of `asset` to `to` (file
    /// seconds), within the file. A region keeps at least a millisecond,
    /// and a region whose end is the moved start (or whose start is the
    /// moved end, to within half a sample) moves with it, so adjacent
    /// slices stay joined. Calls with
    /// the same `gesture` make one undo step.
    pub fn drag_audio_marker(
        &mut self,
        asset: Id,
        marker: Id,
        edge: MarkerEdge,
        to: f64,
        gesture: u64,
    ) {
        let Some(a) = self.project().asset(asset) else {
            return;
        };
        let Some(m) = a.markers.iter().find(|m| m.id == marker).cloned() else {
            return;
        };
        if !to.is_finite() {
            return;
        }
        let dur = a.frames as f64 / f64::from(a.sample_rate.max(1));
        // Edges within half a sample of each other are joined.
        let tol = 0.5 / f64::from(a.sample_rate.max(1));
        let mut moves: Vec<(Id, f64, Option<f64>)> = Vec::new();
        match (edge, m.end) {
            (_, None) => moves.push((marker, to.clamp(0.0, dur), None)),
            (MarkerEdge::Whole, Some(e)) => {
                let len = e - m.start;
                let s = to.clamp(0.0, (dur - len).max(0.0));
                moves.push((marker, s, Some(s + len)));
            }
            (MarkerEdge::Start, Some(e)) => {
                let joined: Vec<&AudioMarker> = a
                    .markers
                    .iter()
                    .filter(|o| {
                        o.id != marker && o.end.is_some_and(|oe| (oe - m.start).abs() <= tol)
                    })
                    .collect();
                let lo = joined
                    .iter()
                    .map(|o| o.start + MIN_REGION_S)
                    .fold(0.0, f64::max);
                let s = to.clamp(lo, (e - MIN_REGION_S).max(lo));
                moves.push((marker, s, Some(e)));
                moves.extend(joined.iter().map(|o| (o.id, o.start, Some(s))));
            }
            (MarkerEdge::End, Some(e)) => {
                let joined: Vec<&AudioMarker> = a
                    .markers
                    .iter()
                    .filter(|o| o.id != marker && o.end.is_some() && (o.start - e).abs() <= tol)
                    .collect();
                let hi = joined
                    .iter()
                    .filter_map(|o| o.end)
                    .map(|oe| oe - MIN_REGION_S)
                    .fold(dur, f64::min);
                let hi = hi.max(m.start + MIN_REGION_S);
                let n = to.clamp(m.start + MIN_REGION_S, hi);
                moves.push((marker, m.start, Some(n)));
                moves.extend(joined.iter().map(|o| (o.id, n, o.end)));
            }
        }
        // Holding still (or pushing against a limit) changes nothing and
        // makes no undo step.
        let same = moves.iter().all(|(id, start, end)| {
            a.markers
                .iter()
                .any(|m| m.id == *id && m.start == *start && m.end == *end)
        });
        if same {
            return;
        }
        let label = if m.end.is_some() {
            "Move region"
        } else {
            "Move marker"
        };
        self.doc.edit_gesture(gesture, label, |p| {
            if let Some(a) = p.assets.iter_mut().find(|a| a.id == asset) {
                for (id, start, end) in &moves {
                    if let Some(m) = a.markers.iter_mut().find(|m| m.id == *id) {
                        m.start = *start;
                        m.end = *end;
                    }
                }
                a.markers.sort_by(|x, y| x.start.total_cmp(&y.start));
            }
        });
    }

    /// Sets the note a region sounds at, where a Sampler in zone mode plays
    /// it, or clears it. Markers have no note.
    pub fn set_region_pitch(&mut self, asset: Id, marker: Id, pitch: Option<f32>) {
        if pitch.is_some_and(|p| !p.is_finite() || !(0.0..=127.0).contains(&p)) {
            return;
        }
        let label = if pitch.is_some() {
            "Set note"
        } else {
            "Clear note"
        };
        self.doc.edit(label, |p| {
            if let Some(m) = p
                .assets
                .iter_mut()
                .find(|a| a.id == asset)
                .and_then(|a| a.markers.iter_mut().find(|m| m.id == marker))
                .filter(|m| m.end.is_some())
            {
                m.pitch = pitch;
            }
        });
    }

    /// Removes a marker or region.
    pub fn remove_audio_marker(&mut self, asset: Id, marker: Id) {
        self.doc.edit("Remove marker", |p| {
            if let Some(a) = p.assets.iter_mut().find(|a| a.id == asset) {
                a.markers.retain(|m| m.id != marker);
            }
        });
    }

    /// A new clip for each region of `clip`'s file, in order along the
    /// lane after it. Returns how many were made.
    pub fn regions_to_clips(&mut self, clip: Id) -> Result<usize, String> {
        let asset = self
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
        let regions: Vec<(f64, f64)> = self
            .project()
            .asset(asset)
            .map(|a| {
                a.markers
                    .iter()
                    .filter_map(|m| Some((m.start, m.end?)))
                    .collect()
            })
            .unwrap_or_default();
        if regions.is_empty() {
            return Err("Add a region first".into());
        }
        // Each goes after the one before, all as one undo step.
        let mut planned: Vec<Clip> = Vec::new();
        for r in &regions {
            let c = self.plan_clip_from_audio(clip, *r, &planned)?;
            planned.push(c);
        }
        let n = planned.len();
        self.doc.edit("Regions to clips", |p| {
            p.arrangement_mut().clips.extend(planned);
        });
        Ok(n)
    }

    /// The stretch of its file `clip` plays, in file seconds (the end may
    /// run past the file's).
    pub fn clip_file_window(&self, clip: Id) -> Option<(f64, f64)> {
        let c = self
            .project()
            .arrangement()
            .clips
            .iter()
            .find(|c| c.id == clip)?;
        let tempo = TempoMap::from_segments(&self.project().tempo);
        let ratio = crate::compile::stretch_ratio(&tempo, c).unwrap_or(1.0);
        let w0 = crate::compile::clip_source_start_seconds(&tempo, c) / ratio;
        let sounding =
            tempo.beat_to_seconds(c.end().as_f64()) - tempo.beat_to_seconds(c.start.as_f64());
        Some((w0, w0 + sounding / ratio))
    }

    /// Adds a clip that plays seconds `range` of `clip`'s file, with the
    /// clip's settings, on the same lane at the first bar after it where
    /// it fits. Returns the new clip.
    pub fn clip_from_audio(&mut self, clip: Id, range: (f64, f64)) -> Result<Id, String> {
        let c = self.plan_clip_from_audio(clip, range, &[])?;
        let id = c.id;
        self.doc.edit("New clip from selection", |p| {
            p.arrangement_mut().clips.push(c);
        });
        Ok(id)
    }

    /// The clip [`clip_from_audio`](Session::clip_from_audio) would add,
    /// placed after `clip` and clear of the arrangement's clips and
    /// `planned`.
    fn plan_clip_from_audio(
        &self,
        clip: Id,
        range: (f64, f64),
        planned: &[Clip],
    ) -> Result<Clip, String> {
        let (a, b) = (range.0.min(range.1).max(0.0), range.0.max(range.1));
        if b - a < 1e-3 {
            return Err("Select the audio for the new clip first".into());
        }
        let p = self.project();
        let arr = p.arrangement();
        let src = arr
            .clips
            .iter()
            .find(|c| c.id == clip)
            .filter(|c| matches!(c.content, ClipContent::Audio { .. }))
            .ok_or("That is not an audio clip")?;
        let tempo = TempoMap::from_segments(&p.tempo);
        let bar = p.time_signature.bar_length();
        let mut c = src.clone();
        c.id = Id::new();
        if let ClipContent::Audio { take, .. } = &mut c.content {
            *take = None;
        }
        // Length and offset at a start, through the clip's stretch.
        let fit = |c: &mut Clip, start: Time| {
            c.start = start;
            let ratio = crate::compile::stretch_ratio(&tempo, c).unwrap_or(1.0);
            let s0 = tempo.beat_to_seconds(start.as_f64());
            let end = Time::from_f64(tempo.seconds_to_beat(s0 + (b - a) * ratio), FINE);
            c.length = end - start;
            c.offset = Time::from_f64(a * ratio * tempo.bpm_at(start.as_f64()) / 60.0, FINE);
        };
        let mut start = planned
            .last()
            .map_or(src.end(), Clip::end)
            .max(src.end())
            .ceil_to(bar);
        for _ in 0..4096 {
            fit(&mut c, start);
            let blocker = arr
                .clips
                .iter()
                .chain(planned)
                .filter(|o| o.track == c.track && o.start < c.end() && c.start < o.end())
                .map(Clip::end)
                .max();
            match blocker {
                Some(end) => start = end.ceil_to(bar).max(start + bar),
                None => break,
            }
        }
        if let ClipContent::Audio {
            fade_in, fade_out, ..
        } = &mut c.content
        {
            *fade_in = (*fade_in).min(c.length);
            *fade_out = (*fade_out).min(c.length - *fade_in);
        }
        Ok(c)
    }

    /// The stretch of `asset` from where its sound starts to where it
    /// ends, in seconds; `None` while it loads or when it is silent.
    pub fn audio_sound_span(&self, asset: Id) -> Option<(f64, f64)> {
        sound_span(&*self.samples.cached(asset)?)
    }

    /// Seconds of audio copied, if any.
    pub fn audio_clipboard_seconds(&self) -> Option<f64> {
        self.audio_clipboard.as_deref().map(seconds_of)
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

    /// Why `edit` (a crop or delete of file seconds `range`) cannot apply to
    /// `clip`, or `None` when it can.
    pub fn cut_refusal(&self, clip: Id, range: (f64, f64), edit: AudioEdit) -> Option<String> {
        let c = self
            .project()
            .arrangement()
            .clips
            .iter()
            .find(|c| c.id == clip)?;
        if !matches!(c.content, ClipContent::Audio { .. }) {
            return Some("That is not an audio clip".into());
        }
        if c.content.take().is_some() {
            if edit == AudioEdit::Paste {
                return Some("Paste works on single clips, not takes".into());
            }
            return self.take_cuts(clip, range, edit).err();
        }
        let inserted = match edit {
            AudioEdit::Paste => match &self.audio_clipboard {
                Some(copy) => seconds_of(copy),
                None => return Some("Copy some audio first".into()),
            },
            _ => 0.0,
        };
        let tempo = TempoMap::from_segments(&self.project().tempo);
        if remap_cut_clip(c, &tempo, range, edit, inserted).is_none() {
            return Some(match edit {
                AudioEdit::Crop => "The selection is outside the part the clip plays".into(),
                _ => "That would leave nothing of the clip".into(),
            });
        }
        None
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

    /// For a crop or delete of file seconds `range` of `clip` when it is a
    /// take: every take of its stack (or of its whole comp) on the same
    /// file, and the stretches to remove from the file so each take loses
    /// the same part and they stay in line. `None` when `clip` is not a
    /// take.
    pub(crate) fn take_cuts(
        &self,
        clip: Id,
        range: (f64, f64),
        edit: AudioEdit,
    ) -> Result<Option<TakeCuts>, String> {
        let arr = self.project().arrangement();
        let Some(c) = arr.clips.iter().find(|c| c.id == clip) else {
            return Err("That is not an audio clip".into());
        };
        let (ClipContent::Audio { asset, .. }, Some(take)) = (&c.content, c.content.take()) else {
            return Ok(None);
        };
        if take.comp.is_some() {
            return self.comp_cuts(c, range, edit).map(Some);
        }
        let stack: Vec<&Clip> = arr
            .clips
            .iter()
            .filter(|x| {
                x.track == c.track && x.content.take().is_some_and(|t| t.group == take.group)
            })
            .collect();
        if stack
            .iter()
            .any(|x| !matches!(x.content, ClipContent::Audio { asset: a, .. } if a == *asset))
        {
            return Err("Takes from another recording share this stack, so a cut would put them out of line".into());
        }
        // Takes line up by song position. Played forwards at the file's own
        // speed, a first pass begun after the loop start or a last one cut
        // short by the stop simply covers less of it; reversed or
        // tempo-following takes must match exactly.
        let shape = |x: &Clip| match &x.content {
            ClipContent::Audio {
                reversed,
                source_bpm,
                ..
            } => (
                (*reversed || source_bpm.is_some()).then_some(x.start),
                reversed.then_some(x.length),
                source_bpm.map(f64::to_bits),
            ),
            _ => unreachable!("checked above"),
        };
        // A forward take starts with the stack (a last pass the stop cut
        // short may end early), or begins later and ends where the takes
        // that start with it end (a first pass begun late). One moved on
        // its own does neither.
        let first = stack.iter().map(|x| x.start).min().unwrap_or(c.start);
        let full_end = stack
            .iter()
            .filter(|x| x.start == first)
            .map(|x| x.end())
            .max()
            .unwrap_or(c.end());
        if stack
            .iter()
            .any(|x| shape(x) != shape(c) || (x.start != first && x.end() != full_end))
        {
            return Err("The takes are no longer in line, so a cut would not fall evenly".into());
        }
        let (w0, w1) = self
            .clip_file_window(clip)
            .ok_or("That is not an audio clip")?;
        let (a, b) = (range.0.min(range.1).max(w0), range.0.max(range.1).min(w1));
        if b - a < 1e-4 {
            return Err(match edit {
                AudioEdit::Crop => "The selection is outside the part the take plays".into(),
                _ => "Select some of the part the take plays".into(),
            });
        }
        // Each take loses the same part of its own pass, and nothing of
        // another's. Takes line up by song position, so one starting later
        // than the opened take is that much further into its pass.
        let tempo = TempoMap::from_segments(&self.project().tempo);
        let at = |t: Time| tempo.beat_to_seconds(t.as_f64());
        let mut owned = Vec::new();
        let mut windows = Vec::new();
        for (i, x) in stack.iter().enumerate() {
            let (x0, x1) = self
                .clip_file_window(x.id)
                .ok_or("That is not an audio clip")?;
            windows.push((x0, x1));
            let d = (x0 - w0) - (at(x.start) - at(c.start));
            let within = |(p, q): (f64, f64)| (p.clamp(x0, x1), q.clamp(x0, x1));
            match edit {
                AudioEdit::Crop => {
                    owned.push((i, within((x0, a + d))));
                    owned.push((i, within((b + d, x1))));
                }
                _ => owned.push((i, within((a + d, b + d)))),
            }
        }
        if cuts_reach_other_takes(&owned, &windows) {
            return Err(OVERLAPPING_TAKES.into());
        }
        let merged = merge_cuts(owned.into_iter().map(|(_, c)| c).collect());
        if merged.is_empty() {
            return Err("The selection already is the whole take".into());
        }
        if let Some(x) = stack
            .iter()
            .find(|x| remap_cuts(x, &tempo, &merged, edit == AudioEdit::Crop, 0.0).is_none())
        {
            let n = x.content.take().map_or(0, |t| t.number);
            return Err(format!("That would leave nothing of take {n}"));
        }
        // In pass seconds from the opened take's start: the selection, and
        // where each take starts.
        let (p, q) = (a - w0, b - w0);
        let leads = stack
            .iter()
            .map(|x| {
                let lead = at(x.start) - at(c.start);
                match edit {
                    // The opened take now starts at `p`.
                    AudioEdit::Crop => (lead - p).max(0.0),
                    _ => lead - (lead.min(q) - p).clamp(0.0, q - p),
                }
            })
            .collect();
        Ok(Some(TakeCuts {
            clips: stack.iter().map(|x| x.id).collect(),
            cuts: merged,
            comp: None,
            leads,
        }))
    }

    /// [`take_cuts`](Self::take_cuts) for a take of a comped recording:
    /// the selection, measured on the opened take's pass, becomes a stretch
    /// of song time cut from every segment of the comp.
    fn comp_cuts(&self, c: &Clip, range: (f64, f64), edit: AudioEdit) -> Result<TakeCuts, String> {
        let arr = self.project().arrangement();
        let take = c.content.take().expect("a take");
        let ClipContent::Audio { asset, .. } = c.content else {
            unreachable!("a take is audio")
        };
        let family = arr.comp_family(c.id);
        let comp: Vec<&Clip> = arr
            .clips
            .iter()
            .filter(|x| {
                x.track == c.track && x.content.take().is_some_and(|t| family.contains(&t.group))
            })
            .collect();
        for x in &comp {
            match &x.content {
                ClipContent::Audio { asset: a, .. } if *a != asset => {
                    return Err("Takes from another recording share this comp, so a cut would put them out of line".into());
                }
                ClipContent::Audio { reversed: true, .. } => {
                    return Err("A reversed comp cannot be cut; reverse it back first".into());
                }
                ClipContent::Audio {
                    source_bpm: Some(_),
                    ..
                } => {
                    return Err("A comp that follows the song tempo cannot be cut".into());
                }
                _ => {}
            }
        }
        // Every segment's takes start together.
        for g in &family {
            let mut starts = comp
                .iter()
                .filter(|x| x.content.take().is_some_and(|t| t.group == *g))
                .map(|x| x.start);
            let first = starts.next();
            if starts.any(|s| Some(s) != first) {
                return Err(
                    "The takes are no longer in line, so a cut would not fall evenly".into(),
                );
            }
        }
        let tempo = TempoMap::from_segments(&self.project().tempo);
        let sec = |t: Time| tempo.beat_to_seconds(t.as_f64());
        let file_at = |x: &Clip, t: Time| {
            crate::compile::clip_source_start_seconds(&tempo, x) + sec(t) - sec(x.start)
        };
        // The opened take's whole pass, across the segments, in the file
        // and in the song: one stretch of each.
        let pass: Vec<&&Clip> = comp
            .iter()
            .filter(|x| x.content.take().is_some_and(|t| t.number == take.number))
            .collect();
        let first = pass.iter().map(|x| x.start).min().unwrap_or(c.start);
        let last = pass.iter().map(|x| x.end()).max().unwrap_or(c.end());
        let base = file_at(c, c.start) - sec(c.start);
        let (f0, f1) = (base + sec(first), base + sec(last));
        let (a, b) = (range.0.min(range.1).max(f0), range.0.max(range.1).min(f1));
        if b - a < 1e-4 {
            return Err(match edit {
                AudioEdit::Crop => "The selection is outside the part the comp plays".into(),
                _ => "Select some of the part the comp plays".into(),
            });
        }
        let beat = |file: f64| Time::from_f64(tempo.seconds_to_beat(file - base), FINE);
        let span = (beat(a), beat(b));
        let mut owned = Vec::new();
        let mut windows = Vec::new();
        for (i, x) in comp.iter().enumerate() {
            let (xs, xe) = (x.start, x.end());
            windows.push((file_at(x, xs), file_at(x, xe)));
            let mut cut = |p: Time, q: Time| {
                if p < q {
                    owned.push((i, (file_at(x, p), file_at(x, q))));
                }
            };
            match edit {
                AudioEdit::Crop => {
                    cut(xs, span.0.min(xe));
                    cut(span.1.max(xs), xe);
                }
                _ => cut(span.0.max(xs), span.1.min(xe)),
            }
        }
        if cuts_reach_other_takes(&owned, &windows) {
            return Err(OVERLAPPING_TAKES.into());
        }
        let merged = merge_cuts(owned.into_iter().map(|(_, c)| c).collect());
        if merged.is_empty() {
            return Err("The selection already is the whole comp".into());
        }
        let crop = edit == AudioEdit::Crop;
        if comp
            .iter()
            .all(|x| remap_comp_clip(x, &tempo, &merged, crop, span).is_none())
        {
            return Err("That would leave nothing of the comp".into());
        }
        Ok(TakeCuts {
            clips: comp.iter().map(|x| x.id).collect(),
            cuts: merged,
            comp: Some(span),
            leads: Vec::new(),
        })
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
        // A cut is checked again against the clip as it is now (it may
        // have been reversed or made a take meanwhile), then remapped; other
        // edits move every take of the recording.
        // Comp segments a cut leaves nothing of.
        let mut removed: Vec<Id> = Vec::new();
        let (targets, remapped) = if let Some(cuts) = &done.cuts {
            // The takes must still be as they were planned.
            let now = job
                .range
                .and_then(|r| self.take_cuts(job.clip, r, job.edit).ok().flatten())
                .filter(|t| Some(&t.cuts) == job.cuts.as_ref());
            let tempo = TempoMap::from_segments(&self.project().tempo);
            let crop = job.edit == AudioEdit::Crop;
            let moved: Option<Vec<(Id, Option<Clip>)>> = now.map(|plan| {
                let mut moved: Vec<(Id, Option<Clip>)> = self
                    .project()
                    .arrangement()
                    .clips
                    .iter()
                    .filter(|c| plan.clips.contains(&c.id))
                    .map(|c| {
                        let m = match plan.comp {
                            Some(span) => remap_comp_clip(c, &tempo, cuts, crop, span),
                            None => remap_cuts(c, &tempo, cuts, crop, 0.0),
                        };
                        (c.id, m)
                    })
                    .collect();
                // Rounding to samples moves each take's start by a hair:
                // in a stack, takes that start with the opened one take its
                // start exactly, so they still start together. One that
                // began later in the pass goes where the cut leaves it. A
                // comp's edges are exact already.
                if plan.comp.is_none()
                    && let Some(start) = moved
                        .iter()
                        .find(|(id, _)| *id == job.clip)
                        .and_then(|(_, c)| c.as_ref())
                        .map(|c| c.start)
                {
                    let at = |t: Time| tempo.beat_to_seconds(t.as_f64());
                    for (id, c) in moved.iter_mut() {
                        let Some(c) = c.as_mut() else { continue };
                        let lead = plan
                            .clips
                            .iter()
                            .position(|x| x == id)
                            .and_then(|i| plan.leads.get(i))
                            .copied()
                            .unwrap_or(0.0);
                        if lead.abs() < 1e-6 {
                            c.start = start;
                            continue;
                        }
                        // Forward and at the file's speed (the line-up check
                        // ensures it): same audio, new place.
                        let sounding = at(c.end()) - at(c.start);
                        let file = crate::compile::clip_source_start_seconds(&tempo, c);
                        let s0 = at(start) + lead;
                        c.start = Time::from_f64(tempo.seconds_to_beat(s0), FINE);
                        let end = Time::from_f64(tempo.seconds_to_beat(s0 + sounding), FINE);
                        c.length = end - c.start;
                        c.offset =
                            Time::from_f64(file * tempo.bpm_at(c.start.as_f64()) / 60.0, FINE);
                    }
                }
                moved
            });
            match moved {
                Some(moved) if moved.iter().any(|(_, c)| c.is_some()) => {
                    let (kept, gone): (Vec<_>, Vec<_>) =
                        moved.into_iter().partition(|(_, c)| c.is_some());
                    removed = gone.into_iter().map(|(id, _)| id).collect();
                    let kept: Vec<Clip> = kept.into_iter().filter_map(|(_, c)| c).collect();
                    (kept.iter().map(|c| c.id).collect(), kept)
                }
                _ => {
                    let _ = std::fs::remove_file(&done.path);
                    return Err("the takes changed while they were processing".into());
                }
            }
        } else if job.edit.changes_length() {
            let tempo = TempoMap::from_segments(&self.project().tempo);
            let clip = self
                .project()
                .arrangement()
                .clips
                .iter()
                .find(|c| c.id == job.clip)
                .cloned()
                .expect("checked above");
            let moved = match self.cut_refusal(job.clip, done.cut, job.edit) {
                Some(why) => Err(why),
                None => remap_cut_clip(&clip, &tempo, done.cut, job.edit, done.inserted)
                    .ok_or_else(|| "nothing of the clip would be left".to_string()),
            };
            match moved {
                Ok(moved) => (vec![job.clip], vec![moved]),
                Err(why) => {
                    let _ = std::fs::remove_file(&done.path);
                    return Err(why);
                }
            }
        } else {
            (self.audio_edit_targets(job.clip), Vec::new())
        };
        let mut asset = match self.derived_asset(&done, &source) {
            Ok(mut a) => {
                a.markers = match &done.cuts {
                    // From the end, so each cut leaves earlier marks in place.
                    Some(cuts) => cuts.iter().rev().fold(source.markers.clone(), |m, &cut| {
                        remap_markers(&m, AudioEdit::Delete, cut, 0.0)
                    }),
                    None => remap_markers(&source.markers, job.edit, done.cut, done.inserted),
                };
                a.history = source.history.clone();
                a.history.push(AudioStep {
                    label: job.edit.label(),
                    range: job.range,
                    from: source.id,
                    reshapes: job.edit.changes_length() || job.edit == AudioEdit::Reverse,
                });
                a
            }
            Err(e) => {
                let _ = std::fs::remove_file(&done.path);
                return Err(e);
            }
        };
        if asset.hash == source.hash {
            // The same audio: nothing to do, and no working file to keep.
            let _ = std::fs::remove_file(&done.path);
            return Ok(());
        }
        let asset_id = Id::new();
        asset.id = asset_id;
        self.samples
            .insert(asset_id, done.engine.clone(), done.peaks.clone());
        // Where the clip being edited was, in case the cut removes it.
        let opened = self
            .project()
            .arrangement()
            .clips
            .iter()
            .find(|c| c.id == job.clip)
            .map(|c| (c.start, c.track, c.content.take().copied()));
        let source_hash = source.hash.clone();
        self.doc.edit(job.edit.label(), |p| {
            crate::credits::inherit_credit(p, &source_hash, &asset.hash);
            p.assets.push(asset);
            p.arrangement_mut()
                .clips
                .retain(|c| !removed.contains(&c.id));
            for c in &mut p.arrangement_mut().clips {
                if !targets.contains(&c.id) {
                    continue;
                }
                if let Some(moved) = remapped.iter().find(|m| m.id == c.id) {
                    *c = moved.clone();
                }
                if let ClipContent::Audio { asset, pitch, .. } = &mut c.content {
                    *asset = asset_id;
                    if job.edit == AudioEdit::Reverse {
                        mirror_pitch_edits(pitch, done.cut);
                    }
                }
            }
            // A sliced Sampler plays the file's regions, which move with the
            // edit: it follows to the new file so it keeps playing them,
            // unless another clip still plays the old one.
            let still_played = p.arrangements.iter().flat_map(|a| &a.clips).any(
                |c| matches!(c.content, ClipContent::Audio { asset, .. } if asset == job.source),
            );
            for ch in p.channels.iter_mut().filter(|_| !still_played) {
                let d = &mut ch.device;
                if d.sample == Some(job.source)
                    && d.params.get("sample.slice").is_some_and(|v| *v >= 0.5)
                {
                    d.sample = Some(asset_id);
                }
            }
            // Where a cut brings the same take together across a join, its
            // segments become one again.
            if let Some(&kept) = targets.first()
                && done.cuts.is_some()
            {
                let tempo = TempoMap::from_segments(&p.tempo);
                p.arrangement_mut().merge_comp_joins(kept, &tempo);
            }
        });
        // An editor showing a segment the cut removed (or joined to its
        // neighbour) moves to the nearest piece of the same take that is
        // left, or of any take of the comp.
        let arr = self.project().arrangement();
        if let Some((start, track, Some(take))) = opened
            && !arr.clips.iter().any(|c| c.id == job.clip)
        {
            let comp = arr.clips.iter().filter(|c| {
                c.track == track
                    && c.content
                        .take()
                        .is_some_and(|t| take.comp.is_some() && t.comp == take.comp)
            });
            let distance = |c: &&Clip| {
                if c.start <= start && start < c.end() {
                    0.0
                } else {
                    (c.start - start).as_f64().abs()
                }
            };
            let nearest = |same: bool| {
                comp.clone()
                    .filter(|c| !same || c.content.take().map(|t| t.number) == Some(take.number))
                    .min_by(|a, b| distance(a).total_cmp(&distance(b)))
                    .map(|c| c.id)
            };
            self.cut_replacement = nearest(true)
                .or_else(|| nearest(false))
                .map(|n| (job.clip, n));
        }
        self.sync();
        Ok(())
    }

    /// The piece an audio edit left in place of `clip` when it cut that
    /// clip away (a segment of a comp), once.
    pub fn take_cut_replacement(&mut self, clip: Id) -> Option<Id> {
        match self.cut_replacement {
            Some((old, new)) if old == clip => {
                self.cut_replacement = None;
                Some(new)
            }
            _ => None,
        }
    }

    /// Why the clip's audio cannot go back to `version` of its history (0
    /// is the file before any edit, the history's length is the file as it
    /// is), or `None` when it can.
    pub fn audio_version_refusal(&self, clip: Id, version: usize) -> Option<String> {
        let asset = self.clip_audio_asset(clip)?;
        let history = &self.project().asset(asset)?.history;
        if version >= history.len() {
            return Some("This is the version it plays".into());
        }
        if let Some(step) = history[version..].iter().find(|s| s.reshapes) {
            return Some(format!(
                "{} changed the audio's length or order: undo to go back past it",
                step.label
            ));
        }
        match self.project().asset(history[version].from) {
            None => Some("That version is no longer in the project".into()),
            Some(a) if !self.asset_path(a).is_file() => {
                Some("That version's file is missing".into())
            }
            Some(_) => None,
        }
    }

    fn clip_audio_asset(&self, clip: Id) -> Option<Id> {
        self.project()
            .arrangement()
            .clips
            .iter()
            .find(|c| c.id == clip)
            .and_then(|c| match c.content {
                ClipContent::Audio { asset, .. } => Some(asset),
                _ => None,
            })
    }

    /// Points the clip's audio, with every take of its recording, back at
    /// `version` of its history (see
    /// [`audio_version_refusal`](Self::audio_version_refusal)), as one undo
    /// step. Markers and regions stay as they are now, unless another clip
    /// or a Sampler still uses the earlier file: its own marks stay then.
    pub fn restore_audio_version(&mut self, clip: Id, version: usize) -> Result<(), String> {
        if let Some(why) = self.audio_version_refusal(clip, version) {
            return Err(why);
        }
        let current = self
            .clip_audio_asset(clip)
            .ok_or("That clip has no audio")?;
        let source = self
            .project()
            .asset(current)
            .cloned()
            .ok_or("That audio is missing")?;
        let target = source.history[version].from;
        let targets = self.audio_edit_targets(clip);
        let label = if version == 0 {
            "Restore original audio".to_string()
        } else {
            format!("Restore audio after {}", source.history[version - 1].label)
        };
        let shared = self
            .project()
            .arrangements
            .iter()
            .flat_map(|a| &a.clips)
            .any(|c| matches!(c.content, ClipContent::Audio { asset, .. } if asset == target))
            || self
                .project()
                .channels
                .iter()
                .any(|ch| ch.device.sample == Some(target));
        self.doc.edit(label, |p| {
            if !shared && let Some(a) = p.assets.iter_mut().find(|a| a.id == target) {
                a.markers = source.markers.clone();
            }
            for c in &mut p.arrangement_mut().clips {
                if !targets.contains(&c.id) {
                    continue;
                }
                if let ClipContent::Audio { asset, .. } = &mut c.content {
                    *asset = target;
                }
            }
            // A sliced Sampler on the file follows, as it does an edit.
            let still_played =
                p.arrangements.iter().flat_map(|a| &a.clips).any(
                    |c| matches!(c.content, ClipContent::Audio { asset, .. } if asset == current),
                );
            for ch in p.channels.iter_mut().filter(|_| !still_played) {
                let d = &mut ch.device;
                if d.sample == Some(current)
                    && d.params.get("sample.slice").is_some_and(|v| *v >= 0.5)
                {
                    d.sample = Some(target);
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
            markers: Vec::new(),
            history: Vec::new(),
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
            AudioEdit::Reverse,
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
    fn reverse_swap_and_mono_move_samples_and_channels() {
        let l: Vec<f32> = (0..1_000).map(|i| i as f32 * 1e-3).collect();
        let r = vec![0.25f32; 1_000];
        // Whole file: exact, no edge eases.
        let mut c = vec![l.clone(), r.clone()];
        assert!(apply_edit(&mut c, 48_000, (0, 1_000), AudioEdit::Reverse));
        assert_eq!(c[0][0], l[999]);
        assert_eq!(c[0][999], l[0]);
        let mut c = vec![l.clone(), r.clone()];
        assert!(apply_edit(
            &mut c,
            48_000,
            (0, 1_000),
            AudioEdit::SwapChannels
        ));
        assert_eq!((c[0].clone(), c[1].clone()), (r.clone(), l.clone()));
        let mut c = vec![l.clone(), r.clone()];
        assert!(apply_edit(&mut c, 48_000, (0, 1_000), AudioEdit::MixToMono));
        assert_eq!(c[0], c[1]);
        assert!((c[0][500] - (l[500] + 0.25) / 2.0).abs() < 1e-7);
        // A mono file has no channels to swap or mix.
        let mut m = vec![l.clone()];
        assert!(!apply_edit(
            &mut m,
            48_000,
            (0, 1_000),
            AudioEdit::SwapChannels
        ));
        assert!(!apply_edit(
            &mut m,
            48_000,
            (0, 1_000),
            AudioEdit::MixToMono
        ));
    }

    #[test]
    fn the_sound_span_skips_silence_at_both_ends() {
        let mut x = vec![0.0f32; 48_000];
        for v in &mut x[12_000..36_000] {
            *v = 0.3;
        }
        x[100] = 1e-4; // below -60 dBFS: still silence
        let buf = SampleBuffer::new("t", 48_000.0, vec![x]);
        assert_eq!(sound_span(&buf), Some((0.25, 0.75)));
        let quiet = SampleBuffer::new("q", 48_000.0, vec![vec![0.0; 100]]);
        assert_eq!(sound_span(&quiet), None);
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
    fn delete_closes_the_gap_without_a_step_and_crop_keeps_the_middle() {
        let steady = vec![vec![0.5f32; 48_000]];
        let d = cut_frames(&steady, 48_000, (10_000, 20_000), AudioEdit::Delete);
        assert_eq!(d[0].len(), 38_000);
        assert!(
            d[0].iter().all(|x| (x - 0.5).abs() < 1e-6),
            "a seamless join"
        );
        // A step across the cut is crossfaded, not jumped.
        let step: Vec<f32> = (0..48_000)
            .map(|i| if i < 15_000 { 0.0 } else { 1.0 })
            .collect();
        let d = cut_frames(
            std::slice::from_ref(&step),
            48_000,
            (10_000, 20_000),
            AudioEdit::Delete,
        );
        let biggest = d[0]
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        assert!(biggest < 0.02, "steps of {biggest}");
        let ramp: Vec<f32> = (0..48_000).map(|i| i as f32).collect();
        let c = cut_frames(&[ramp], 48_000, (10_000, 20_000), AudioEdit::Crop);
        assert_eq!(c[0].len(), 10_000);
        assert_eq!(c[0][5_000], 15_000.0, "the middle is untouched");
        assert_eq!(c[0][0], 0.0, "the new start eases in");
    }

    fn tempo_120() -> TempoMap {
        TempoMap::from_segments(&[peel_document::TempoSegment {
            start: Time::ZERO,
            bpm: 120.0,
            ramp_to: None,
        }])
    }

    fn clip_at(start: i64, offset: Time, length: i64) -> Clip {
        Clip {
            id: Id::new(),
            track: Id::new(),
            start: Time::beats(start),
            length: Time::beats(length),
            offset,
            muted: false,
            content: ClipContent::Audio {
                asset: Id::new(),
                gain_db: 0.0,
                reversed: false,
                track: Id::new(),
                fade_in: Time::beats(1),
                fade_out: Time::ZERO,
                source_bpm: None,
                take: None,
                pitch: vec![peel_document::PitchEdit {
                    start: 1.0,
                    end: 1.2,
                    shift: 1.0,
                    flatten: 0.0,
                    centre: 60.0,
                }],
            },
        }
    }

    #[test]
    fn a_crop_keeps_what_plays_in_place_and_a_delete_closes_up() {
        let tempo = tempo_120();
        // Beat 4, playing the first 2 s (4 beats) of its file.
        let c = clip_at(4, Time::ZERO, 4);
        let crop = remap_cut_clip(&c, &tempo, (0.5, 1.5), AudioEdit::Crop, 0.0).unwrap();
        assert_eq!(
            crop.start,
            Time::beats(5),
            "the kept audio stays at its beat"
        );
        assert_eq!(crop.length, Time::beats(2));
        assert_eq!(crop.offset, Time::ZERO);
        let ClipContent::Audio { pitch, fade_in, .. } = &crop.content else {
            unreachable!()
        };
        assert!((pitch[0].start - 0.5).abs() < 1e-9 && (pitch[0].end - 0.7).abs() < 1e-9);
        assert_eq!(*fade_in, Time::beats(1));
        let del = remap_cut_clip(&c, &tempo, (0.5, 1.0), AudioEdit::Delete, 0.0).unwrap();
        assert_eq!(del.start, Time::beats(4));
        assert_eq!(del.length, Time::beats(3));
        let ClipContent::Audio { pitch, .. } = &del.content else {
            unreachable!()
        };
        assert!((pitch[0].start - 0.5).abs() < 1e-9, "{pitch:?}");
        // A clip playing 0.5..1.5 s of its file, with audio before it cut.
        let c = clip_at(4, Time::beats(1), 2);
        let del = remap_cut_clip(&c, &tempo, (0.0, 0.25), AudioEdit::Delete, 0.0).unwrap();
        assert_eq!(del.start, Time::beats(4));
        assert_eq!(del.length, Time::beats(2));
        assert_eq!(del.offset, Time::new(1, 2));
        // Nothing of the clip left: refused.
        assert!(remap_cut_clip(&c, &tempo, (1.6, 1.9), AudioEdit::Crop, 0.0).is_none());
        assert!(remap_cut_clip(&c, &tempo, (0.4, 1.6), AudioEdit::Delete, 0.0).is_none());
    }

    #[test]
    fn a_cut_on_a_clip_following_the_tempo_maps_through_the_stretch() {
        let tempo = tempo_120();
        // Recorded at 60 bpm, so at 120 it plays twice as fast: each file
        // second sounds for half a second (one beat).
        let mut c = clip_at(4, Time::beats(1), 2);
        if let ClipContent::Audio { source_bpm, .. } = &mut c.content {
            *source_bpm = Some(60.0);
        }
        // Offset 1 beat = 0.5 s of the stretched copy = file 1 s; the clip
        // plays file 1..3 s.
        let crop = remap_cut_clip(&c, &tempo, (1.25, 1.75), AudioEdit::Crop, 0.0).unwrap();
        assert_eq!(crop.start, Time::new(17, 4), "file 1.25 s sat at beat 4.25");
        assert_eq!(crop.length, Time::new(1, 2));
        assert_eq!(crop.offset, Time::ZERO);
        let ClipContent::Audio { pitch, .. } = &crop.content else {
            unreachable!()
        };
        assert!(pitch.is_empty(), "the edit at 1.0..1.2 s is cut away");
        // Deleting file 1.0..1.5 s leaves 1.5 s of file: 1.5 beats.
        let del = remap_cut_clip(&c, &tempo, (1.0, 1.5), AudioEdit::Delete, 0.0).unwrap();
        assert_eq!(del.start, Time::beats(4));
        assert_eq!(del.length, Time::new(3, 2));
        assert_eq!(del.offset, Time::beats(1));
    }

    #[test]
    fn a_splice_puts_the_copy_in_and_eases_its_joins() {
        let ones = vec![vec![1.0f32; 48_000]; 2];
        let copy = vec![vec![0.5f32; 4_800]];
        // Insert a mono copy into stereo at 10 000.
        let out = splice_frames(&ones, 48_000, (10_000, 10_000), &copy);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].len(), 52_800);
        assert_eq!(out[1][12_000], 0.5, "the copy on both channels");
        assert_eq!(out[0][20_000], 1.0);
        assert!(
            out[0][9_999] < 0.1 && out[0][10_000] < 0.1,
            "the join eases"
        );
        // Replace 10 000..20 000: shorter by the difference.
        let out = splice_frames(&ones, 48_000, (10_000, 20_000), &copy);
        assert_eq!(out[0].len(), 48_000 - 10_000 + 4_800);
        // Stereo into mono folds down; at the file's start nothing eases
        // before the copy.
        let stereo = vec![vec![0.2f32; 1_000], vec![0.6f32; 1_000]];
        let out = splice_frames(&[vec![1.0f32; 1_000]], 48_000, (0, 0), &stereo);
        assert!((out[0][0] - 0.4).abs() < 1e-6, "no ease at the file start");
        assert!((out[0][500] - 0.4).abs() < 1e-6);
        assert_eq!(out[0].len(), 2_000);
    }

    #[test]
    fn a_paste_grows_the_clip_by_what_it_puts_in() {
        let tempo = tempo_120();
        let c = clip_at(4, Time::ZERO, 4);
        // Half a second in at file 1.0 s: one beat longer.
        let ins = remap_cut_clip(&c, &tempo, (1.0, 1.0), AudioEdit::Paste, 0.5).unwrap();
        assert_eq!((ins.start, ins.length), (Time::beats(4), Time::beats(5)));
        // Replacing 0.5..1.5 s with 0.5 s: one beat shorter, and the pitch
        // edit inside the replaced part goes.
        let rep = remap_cut_clip(&c, &tempo, (0.5, 1.5), AudioEdit::Paste, 0.5).unwrap();
        assert_eq!(rep.length, Time::beats(3));
        let ClipContent::Audio { pitch, .. } = &rep.content else {
            unreachable!()
        };
        assert!(pitch.is_empty());
    }

    #[test]
    fn a_paste_reaching_the_clip_end_stays_in_the_clip() {
        let tempo = tempo_120();
        // Plays file 0..2 s.
        let c = clip_at(4, Time::ZERO, 4);
        let len =
            |range, ins| remap_cut_clip(&c, &tempo, range, AudioEdit::Paste, ins).map(|x| x.length);
        // Over the tail, up to or past the window's end.
        assert_eq!(len((1.0, 2.0), 0.5), Some(Time::beats(3)));
        assert_eq!(len((1.0, 2.5), 0.5), Some(Time::beats(3)));
        // Over the whole part, snapped a little short of its end.
        let whole = len((0.0, 1.99999), 0.5).unwrap();
        assert!((whole.as_f64() - 1.0).abs() < 1e-3, "{whole:?}");
        // In at the very end: the clip grows to take it.
        assert_eq!(len((2.0, 2.0), 0.5), Some(Time::beats(5)));
        // A stretch before the clip: the clip keeps its audio, now later.
        let late = clip_at(4, Time::beats(2), 2);
        let moved = remap_cut_clip(&late, &tempo, (0.25, 0.75), AudioEdit::Paste, 1.0).unwrap();
        assert_eq!(moved.length, Time::beats(2));
        assert_eq!(moved.offset, Time::beats(3), "1 s + the 0.5 s it grew");
    }

    #[test]
    fn markers_follow_their_audio_through_edits() {
        let m = |start: f64, end: Option<f64>| AudioMarker {
            id: Id::new(),
            name: "m".into(),
            start,
            end,
            pitch: None,
        };
        let marks = vec![m(0.2, None), m(0.6, None), m(1.2, None), m(0.4, Some(0.8))];
        let at = |v: &[AudioMarker]| -> Vec<(f64, Option<f64>)> {
            v.iter()
                .map(|m| {
                    let r = |x: f64| (x * 1e6).round() / 1e6;
                    (r(m.start), m.end.map(r))
                })
                .collect()
        };
        // Crop to 0.5..1.0: only what is inside stays, shifted.
        let c = remap_markers(&marks, AudioEdit::Crop, (0.5, 1.0), 0.0);
        assert_eq!(at(&c), vec![(0.1, None), (0.0, Some(0.3))]);
        // Delete 0.5..1.0: the point inside goes, the rest closes up.
        let d = remap_markers(&marks, AudioEdit::Delete, (0.5, 1.0), 0.0);
        assert_eq!(at(&d), vec![(0.2, None), (0.7, None), (0.4, Some(0.5))]);
        // Insert 0.25 s at 0.6: the point there stays, later ones move.
        let p = remap_markers(&marks, AudioEdit::Paste, (0.6, 0.6), 0.25);
        assert_eq!(
            at(&p),
            vec![(0.2, None), (0.6, None), (1.45, None), (0.4, Some(1.05))]
        );
        // Reverse 0.3..0.9: what is wholly inside turns around.
        let v = remap_markers(&marks, AudioEdit::Reverse, (0.3, 0.9), 0.0);
        assert_eq!(
            at(&v),
            vec![(0.2, None), (0.6, None), (1.2, None), (0.4, Some(0.8))]
        );
        let v = remap_markers(&marks, AudioEdit::Reverse, (0.0, 1.0), 0.0);
        assert_eq!(
            at(&v),
            vec![(0.8, None), (0.4, None), (1.2, None), (0.2, Some(0.6))]
        );
        // Same-length edits leave them be.
        assert_eq!(
            remap_markers(&marks, AudioEdit::Silence, (0.0, 1.0), 0.0),
            marks
        );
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
