//! Offline pitch analysis and note-level pitch editing for audio clips.
//!
//! [`analyze`] runs the YIN detector over a whole recording and keeps its
//! pitch track (one reading every 5 ms). [`notes`] cuts that track into
//! notes: runs of voiced readings that stay near one pitch. [`render`]
//! applies [`PitchEdit`]s with the formant-keeping PSOLA shifter that Tune
//! uses, so an edited note still sounds like the same voice.
//!
//! An edit is self-contained: a time range in the source, a shift in
//! semitones, and how much of the note's drift around its centre to
//! flatten. It does not refer to an analysed note by index, so trimming or
//! slicing a clip, or a change to how notes are found, never moves an edit
//! onto the wrong audio. Audio outside every edit comes out unchanged, sample
//! for sample; the shifted signal fades in and out over a few milliseconds
//! at each edit's ends.

use crate::pitch_core::{Detection, Detector, GrainSpec, MIN_HZ, Psola};
pub use crate::pitch_core::{KEYS, SCALES, in_scale, nearest_in_scale};

/// A pitch track: fractional MIDI note numbers (NaN where unvoiced) for
/// frames centred at `times` (source samples).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PitchTrack {
    pub sample_rate: f32,
    pub times: Vec<i64>,
    pub midi: Vec<f32>,
}

impl PitchTrack {
    /// The reading in effect at source sample `t`: the latest frame centred
    /// no later than `t`. NaN before the first and where unvoiced.
    pub fn midi_at(&self, t: i64) -> f32 {
        match self.times.partition_point(|&x| x <= t) {
            0 => f32::NAN,
            i => self.midi[i - 1],
        }
    }

    fn period_at(&self, t: i64) -> f32 {
        let m = self.midi_at(t);
        if m.is_finite() {
            self.sample_rate / (440.0 * 2f32.powf((m - 69.0) / 12.0))
        } else {
            0.0
        }
    }
}

/// One detected note.
#[derive(Clone, Debug, PartialEq)]
pub struct NoteBlob {
    /// Source time in seconds.
    pub start: f64,
    pub end: f64,
    /// Median pitch, as a fractional MIDI note number.
    pub centre: f32,
}

/// A change to one stretch of the source.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PitchEdit {
    /// Source time in seconds.
    pub start: f64,
    pub end: f64,
    /// Semitones to move the note by.
    pub shift: f32,
    /// 0 keeps the note's drift around `centre`; 1 holds it on `centre`.
    pub flatten: f32,
    /// The note's centre before the edit (fractional MIDI).
    pub centre: f32,
}

/// Pitch moves of at least this many semitones start a new note...
const SPLIT_SEMITONES: f32 = 0.7;
/// ...once they last this many readings (5 ms each).
const SPLIT_FRAMES: usize = 5;
/// Unvoiced gaps this short do not end a note.
const GAP_FRAMES: usize = 3;
/// Shortest note kept, in seconds.
const MIN_NOTE_S: f64 = 0.04;
/// Fade between the original and the shifted signal at an edit's ends.
const EDGE_S: f64 = 0.012;

/// Runs the detector over `mono` (one channel or a downmix).
pub fn analyze(mono: &[f32], sample_rate: f32) -> PitchTrack {
    let sr = sample_rate.max(8_000.0);
    let mut det = Detector::new();
    det.configure(sr);
    let mut track = PitchTrack {
        sample_rate: sr,
        ..PitchTrack::default()
    };
    let add = |d: Detection, track: &mut PitchTrack| {
        track.times.push(d.time);
        track.midi.push(if d.period > 0.0 {
            69.0 + 12.0 * (sr / d.period / 440.0).log2()
        } else {
            f32::NAN
        });
    };
    for x in mono {
        if let Some(d) = det.push(*x) {
            add(d, &mut track);
        }
    }
    // Flush the last frames with silence.
    let tail = (det.max_period() * 3.0) as usize + (sr * 0.02) as usize;
    for _ in 0..tail {
        if let Some(d) = det.push(0.0) {
            add(d, &mut track);
        }
    }
    track
}

fn median(v: &mut [f32]) -> f32 {
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

/// Cuts a pitch track into notes.
pub fn notes(track: &PitchTrack) -> Vec<NoteBlob> {
    let sr = f64::from(track.sample_rate);
    let n = track.midi.len();
    let mut out = Vec::new();
    // Note being built: first and last frame index.
    let mut cur: Option<(usize, usize)> = None;
    let mut gap = 0;
    let finish = |a: usize, b: usize, out: &mut Vec<NoteBlob>| {
        let start = track.times[a] as f64 / sr;
        let end = track.times[(b + 1).min(n - 1)] as f64 / sr;
        if end - start < MIN_NOTE_S {
            return;
        }
        let mut v: Vec<f32> = track.midi[a..=b]
            .iter()
            .copied()
            .filter(|m| m.is_finite())
            .collect();
        if v.is_empty() {
            return;
        }
        out.push(NoteBlob {
            start,
            end,
            centre: median(&mut v),
        });
    };
    let mut i = 0;
    while i < n {
        let m = track.midi[i];
        if !m.is_finite() {
            gap += 1;
            if gap > GAP_FRAMES
                && let Some((a, b)) = cur.take()
            {
                finish(a, b, &mut out);
            }
            i += 1;
            continue;
        }
        gap = 0;
        match cur {
            None => cur = Some((i, i)),
            Some((a, _)) => {
                // Centre so far (the last few readings, for drift).
                let from = a.max(i.saturating_sub(20));
                let mut v: Vec<f32> = track.midi[from..i]
                    .iter()
                    .copied()
                    .filter(|m| m.is_finite())
                    .collect();
                let centre = if v.is_empty() { m } else { median(&mut v) };
                // A sustained move away starts a new note at its first frame.
                let moved = (i..(i + SPLIT_FRAMES).min(n)).all(|k| {
                    let x = track.midi[k];
                    x.is_finite() && (x - centre).abs() >= SPLIT_SEMITONES
                }) && i + SPLIT_FRAMES <= n;
                if moved {
                    finish(a, i - 1, &mut out);
                    cur = Some((i, i));
                } else {
                    cur = Some((a, i));
                }
            }
        }
        i += 1;
    }
    if let Some((a, b)) = cur {
        finish(a, b, &mut out);
    }
    out
}

/// The edit covering source sample `t`, and how much of it applies there
/// (fading in and out at its ends).
fn edit_at(edits: &[PitchEdit], t: i64, sr: f64) -> Option<(PitchEdit, f32)> {
    let s = t as f64 / sr;
    edits.iter().find_map(|e| {
        if s < e.start - EDGE_S || s > e.end + EDGE_S {
            return None;
        }
        let w = ((s - (e.start - EDGE_S)) / EDGE_S)
            .min(((e.end + EDGE_S) - s) / EDGE_S)
            .clamp(0.0, 1.0);
        Some((*e, w as f32))
    })
}

/// Whether an edit changes anything.
fn active(e: &PitchEdit) -> bool {
    e.shift.abs() > 1e-4 || e.flatten > 1e-4
}

/// Applies `edits` to `channels` (one or two). Returns new channels of
/// the same length. With no active edits the input comes back unchanged.
pub fn render(
    channels: &[Vec<f32>],
    sample_rate: f32,
    track: &PitchTrack,
    edits: &[PitchEdit],
) -> Vec<Vec<f32>> {
    let edits: Vec<PitchEdit> = edits.iter().copied().filter(active).collect();
    if edits.is_empty() || channels.is_empty() {
        return channels.to_vec();
    }
    let sr = sample_rate.max(8_000.0);
    let srd = f64::from(sr);
    let mut psola = Psola::new();
    psola.configure(sr, sr / MIN_HZ);
    let lat = psola.latency();
    let len = channels[0].len();
    let (left, right) = (&channels[0], channels.get(1).unwrap_or(&channels[0]));
    let mut out_l = vec![0.0f32; len];
    let mut out_r = vec![0.0f32; len];
    for i in 0..len + lat {
        let (l, r) = if i < len {
            (left[i], right[i])
        } else {
            (0.0, 0.0)
        };
        let (w_l, w_r) = psola.process(l, r, |t| {
            let period = track.period_at(t);
            let semis = match edit_at(&edits, t, srd) {
                Some((e, w)) => {
                    let midi = track.midi_at(t);
                    let flat = if midi.is_finite() {
                        e.flatten * (e.centre - midi)
                    } else {
                        0.0
                    };
                    (e.shift + flat) * w
                }
                None => 0.0,
            };
            GrainSpec {
                period,
                ratio: 2f32.powf(semis / 12.0),
                formant: 1.0,
            }
        });
        if i < lat {
            continue;
        }
        // The output now lines up with source sample `j`.
        let j = i - lat;
        let w = edit_at(&edits, j as i64, srd).map_or(0.0, |(_, w)| w);
        let (d_l, d_r) = (left[j], right[j]);
        out_l[j] = d_l + (w_l - d_l) * w;
        out_r[j] = d_r + (w_r - d_r) * w;
    }
    if channels.len() == 1 {
        vec![out_l]
    } else {
        let mut out = vec![out_l, out_r];
        // More than two channels: the rest pass through.
        out.extend(channels[2..].iter().cloned());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    /// A voice-like tone: notes given as (MIDI, seconds), phase-continuous.
    fn melody(notes: &[(f32, f64)]) -> Vec<f32> {
        let mut out = Vec::new();
        let mut phase = 0.0f64;
        for &(midi, secs) in notes {
            let f = 440.0 * 2f64.powf(f64::from(midi - 69.0) / 12.0);
            for _ in 0..(secs * f64::from(SR)) as usize {
                phase += f / f64::from(SR);
                let x: f64 = (1..=12)
                    .map(|h| 0.25 / h as f64 * (std::f64::consts::TAU * h as f64 * phase).sin())
                    .sum();
                out.push(if midi > 0.0 { x as f32 } else { 0.0 });
            }
        }
        out
    }

    /// Median MIDI pitch the analyser hears in `x` between two times.
    fn heard(x: &[f32], from: f64, to: f64) -> f32 {
        let t = analyze(x, SR);
        let mut v: Vec<f32> = t
            .times
            .iter()
            .zip(&t.midi)
            .filter(|(time, m)| {
                let s = **time as f64 / f64::from(SR);
                s >= from && s <= to && m.is_finite()
            })
            .map(|(_, m)| *m)
            .collect();
        median(&mut v)
    }

    #[test]
    fn finds_the_notes_of_a_melody() {
        let x = melody(&[(57.0, 0.4), (60.0, 0.3), (0.0, 0.15), (64.4, 0.5)]);
        let found = notes(&analyze(&x, SR));
        assert_eq!(found.len(), 3, "{found:?}");
        let want = [(57.0, 0.0, 0.4), (60.0, 0.4, 0.7), (64.4, 0.85, 1.35)];
        for (n, (m, a, b)) in found.iter().zip(want) {
            assert!((n.centre - m).abs() < 0.1, "{n:?}");
            assert!(
                (n.start - a).abs() < 0.04 && (n.end - b).abs() < 0.04,
                "{n:?}"
            );
        }
    }

    #[test]
    fn a_shifted_note_measures_at_its_new_pitch() {
        let x = melody(&[(57.0, 0.5), (60.0, 0.5)]);
        let track = analyze(&x, SR);
        let edit = PitchEdit {
            start: 0.5,
            end: 1.0,
            shift: 2.0,
            flatten: 0.0,
            centre: 60.0,
        };
        let out = render(std::slice::from_ref(&x), SR, &track, &[edit]);
        assert_eq!(out[0].len(), x.len());
        let after = heard(&out[0], 0.6, 0.95);
        assert!((after - 62.0).abs() < 0.08, "moved to {after}");
        // The unedited note is untouched, sample for sample.
        let before_edit = (0.45 * f64::from(SR)) as usize;
        assert_eq!(&out[0][..before_edit], &x[..before_edit]);
    }

    #[test]
    fn flatten_holds_a_wobbly_note_on_its_centre() {
        // A3 with a ±40 cent, 5 Hz vibrato.
        let n = SR as usize;
        let mut phase = 0.0f64;
        let x: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f64 / f64::from(SR);
                let c = 0.4 * (std::f64::consts::TAU * 5.0 * t).sin();
                phase += 220.0 * 2f64.powf(c / 12.0) / f64::from(SR);
                (1..=10)
                    .map(|h| {
                        (0.25 / h as f64 * (std::f64::consts::TAU * h as f64 * phase).sin()) as f32
                    })
                    .sum()
            })
            .collect();
        let track = analyze(&x, SR);
        let spread = |t: &PitchTrack| {
            let v: Vec<f32> = t
                .times
                .iter()
                .zip(&t.midi)
                .filter(|(time, m)| **time > 9_600 && **time < 38_400 && m.is_finite())
                .map(|(_, m)| *m)
                .collect();
            v.iter().fold(f32::MIN, |a, b| a.max(*b)) - v.iter().fold(f32::MAX, |a, b| a.min(*b))
        };
        let edit = PitchEdit {
            start: 0.0,
            end: 1.0,
            shift: 0.0,
            flatten: 1.0,
            centre: 57.0,
        };
        let out = render(std::slice::from_ref(&x), SR, &track, &[edit]);
        let (was, now) = (spread(&track), spread(&analyze(&out[0], SR)));
        assert!(was > 0.6, "input spread {was}");
        assert!(now < was * 0.35, "flattened spread {now} of {was}");
    }

    #[test]
    fn no_edits_return_the_input() {
        let x = melody(&[(57.0, 0.3)]);
        let track = analyze(&x, SR);
        let still = PitchEdit {
            start: 0.0,
            end: 0.3,
            shift: 0.0,
            flatten: 0.0,
            centre: 57.0,
        };
        let out = render(&[x.clone(), x.clone()], SR, &track, &[still]);
        assert_eq!(out, vec![x.clone(), x]);
    }
}
