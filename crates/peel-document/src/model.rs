//! The authoritative musical document.
//!
//! Heavy collections (`Pattern`, `Arrangement`) sit behind `Arc` so that an
//! undo checkpoint is a cheap structural copy: editing a pattern clones only
//! that pattern (`Arc::make_mut`), while every untouched pattern is shared
//! between the live document and its history.

use std::collections::BTreeMap;
use std::sync::Arc;

use peel_time::{TempoMap, TempoSegment, Time, TimeSignature};
use serde::{Deserialize, Serialize};

use crate::{Color, Id};

pub const FORMAT: &str = "peel-project";
/// Schema used when a project does not need newer musical data.
pub const BASE_SCHEMA_VERSION: u32 = 1;
/// First schema that stores per-note expression without data loss in older readers.
pub const NOTE_EXPRESSION_SCHEMA: u32 = 2;
/// First schema that stores loop-recording takes. Older readers would drop
/// the take tags on save and leave the stack as loose muted clips.
pub const TAKES_SCHEMA: u32 = 3;
/// First schema that stores note-level pitch edits on audio clips. Older
/// readers would drop them and play the clip uncorrected.
pub const PITCH_SCHEMA: u32 = 4;
/// First schema that stores Perform launch modes and follow actions, and
/// comp ids on takes. Older readers would drop them: every slot would
/// launch as a trigger and a comp's segments would come apart.
pub const LAUNCH_SCHEMA: u32 = 5;
/// First schema that stores markers and regions on audio files. Older
/// readers would drop them.
pub const AUDIO_MARKERS_SCHEMA: u32 = 6;
/// First schema that stores detected pitches on regions. Older readers
/// would drop them and a zone-mapped Sampler would go silent.
pub const REGION_PITCH_SCHEMA: u32 = 7;
/// First schema that stores MIDI controller moves in patterns. Older
/// readers would drop them and the mod wheel would stop moving.
pub const CONTROLLERS_SCHEMA: u32 = 8;
/// Newest project schema this reader supports.
pub const SCHEMA_VERSION: u32 = CONTROLLERS_SCHEMA;

/// Key used for a step that has not been given a pitch (C5 in Peel's
/// convention, MIDI 60).
pub const DEFAULT_ROOT_KEY: u8 = 60;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub format: String,
    pub schema: u32,
    pub id: Id,
    /// Incremented by every committed transaction.
    pub revision: u64,
    pub meta: ProjectMeta,
    /// Tempo map. The first segment is the song tempo.
    pub tempo: Vec<TempoSegment>,
    pub time_signature: TimeSignature,
    /// Global swing amount, 0..=1.
    pub swing: f32,
    /// Seed for probability and generators.
    pub seed: u64,
    pub channels: Vec<Channel>,
    pub patterns: Vec<Arc<Pattern>>,
    pub arrangements: Vec<Arc<Arrangement>>,
    pub active_arrangement: Id,
    pub mixer: Mixer,
    pub assets: Vec<AudioAsset>,
    /// Namespaced data from newer minor versions, preserved on save.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extensions: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProjectMeta {
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub notes: String,
}

/// A sound or control generator in the shared rack. Not an arrangement lane.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Channel {
    pub id: Id,
    pub name: String,
    pub color: Color,
    pub device: DeviceInstance,
    /// Destination mixer track.
    pub track: Id,
    pub gain_db: f32,
    pub pan: f32,
    pub muted: bool,
    /// Pitch used for new steps in the step sequencer.
    pub root_key: u8,
}

/// A native (or, later, external) device and its saved parameter values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceInstance {
    pub id: Id,
    /// Stable device type, e.g. `peel.synth.poly`.
    pub type_id: String,
    /// DSP algorithm version the parameters were saved with.
    pub version: u32,
    /// Plain parameter values by stable parameter key.
    pub params: BTreeMap<String, f32>,
    /// Sample asset for sample-based devices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample: Option<Id>,
    #[serde(default)]
    pub bypass: bool,
    /// Optional user preset name shown in the device header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// Opaque state of an external plugin (base64), captured on save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// Mixer track whose post-fader signal keys this device (a compressor
    /// ducking under the kick). Only for devices that accept a sidechain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidechain: Option<Id>,
}

impl DeviceInstance {
    pub fn new(type_id: impl Into<String>, version: u32) -> DeviceInstance {
        DeviceInstance {
            id: Id::new(),
            type_id: type_id.into(),
            version,
            params: BTreeMap::new(),
            sample: None,
            bypass: false,
            preset: None,
            state: None,
            sidechain: None,
        }
    }
}

/// A reusable container of notes addressing any subset of channels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pattern {
    pub id: Id,
    pub name: String,
    pub color: Color,
    /// Declared length in quarter notes; pattern mode loops this range.
    pub length: Time,
    /// All notes, for every channel. Kept sorted by (start, key).
    pub notes: Vec<Note>,
    /// Per-note performance events, addressed by the note's stable identity.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expression: Vec<NoteExpression>,
    /// Recorded MIDI controller moves (mod wheel, expression pedal, ...),
    /// one lane per channel and controller number.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub controllers: Vec<ControllerLane>,
}

/// Most points one controller lane may hold.
pub const MAX_CONTROLLER_POINTS: usize = 65_536;

/// Whether MIDI controller `number` can be stored in a pattern: 0..=119,
/// except data entry and RPN/NRPN selection (6, 38, 98-101) and sustain
/// (64), which have roles of their own.
pub fn storable_controller(number: u8) -> bool {
    number < 120 && !matches!(number, 6 | 38 | 64 | 98..=101)
}

/// One MIDI controller's moves on one channel of a pattern.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ControllerLane {
    pub channel: Id,
    /// The MIDI controller number; see [`storable_controller`].
    pub number: u8,
    /// Moves sorted by position. Each value holds until the next move.
    pub points: Vec<ControllerPoint>,
}

/// A controller value 0..=1 from a pattern-relative position on.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ControllerPoint {
    pub position: Time,
    pub value: f32,
}

impl ControllerLane {
    /// The value at pattern position `at`, if a move comes at or before it.
    pub fn value_at(&self, at: Time) -> Option<f32> {
        let i = self.points.partition_point(|p| p.position <= at);
        i.checked_sub(1).map(|i| self.points[i].value)
    }

    /// The moves heard in a clip of a pattern `pattern_length` long that
    /// starts at `start`, enters the pattern at `offset` and lasts `length`,
    /// as absolute positions. The first entry is the value already in force
    /// at `start`, if any; moves past a shortened pattern's end never play.
    pub fn clip_moves(
        &self,
        pattern_length: Time,
        start: Time,
        offset: Time,
        length: Time,
    ) -> Vec<(Time, f32)> {
        let l = pattern_length;
        let mut moves = Vec::new();
        if !l.is_positive() || !length.is_positive() {
            return moves;
        }
        let end = start + length;
        let lead = offset.rem_euclid(l);
        let held = self.value_at(lead).or_else(|| {
            // Carried round from the previous loop.
            (offset >= l)
                .then(|| self.points.iter().rev().find(|p| p.position < l))
                .flatten()
                .map(|p| p.value)
        });
        if let Some(v) = held {
            moves.push((start, v.clamp(0.0, 1.0)));
        }
        let first = offset.checked_div(l).map(|q| q.floor_int()).unwrap_or(0);
        let mut k = first.max(0);
        loop {
            let origin = start - offset + l.mul_int(k as i64);
            if origin >= end || k > 1_000_000 {
                break;
            }
            for p in self.points.iter().filter(|p| p.position < l) {
                let at = origin + p.position;
                // A move at the start is already the held value.
                if at > start && at < end {
                    moves.push((at, p.value.clamp(0.0, 1.0)));
                }
            }
            k += 1;
        }
        moves
    }
}

/// Maximum stored control points across the three curves of one note.
pub const MAX_EXPRESSION_POINTS: usize = 65_536;

/// One recorded control value at a note-relative quarter-note position.
/// Values hold until the next point; the instrument supplies its usual smoothing.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExpressionPoint {
    pub offset: Time,
    pub value: f32,
}

/// Recorded performance curves belonging to one note in a pattern.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NoteExpression {
    pub note: Id,
    /// Pitch displacement in semitones, including any MPE manager bend.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pitch: Vec<ExpressionPoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pressure: Vec<ExpressionPoint>,
    /// Brightness/slide, 0..1 with neutral at 0.5.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub timbre: Vec<ExpressionPoint>,
}

/// Complete expression at a point in a note.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExpressionValue {
    pub pitch: f32,
    pub pressure: f32,
    pub timbre: f32,
}

impl Default for ExpressionValue {
    fn default() -> Self {
        Self {
            pitch: 0.0,
            pressure: 0.0,
            timbre: 0.5,
        }
    }
}

impl NoteExpression {
    pub fn at(&self, offset: Time) -> ExpressionValue {
        fn held(points: &[ExpressionPoint], offset: Time, neutral: f32) -> f32 {
            let end = points.partition_point(|p| p.offset <= offset);
            end.checked_sub(1).map_or(neutral, |i| points[i].value)
        }
        ExpressionValue {
            pitch: held(&self.pitch, offset, 0.0),
            pressure: held(&self.pressure, offset, 0.0),
            timbre: held(&self.timbre, offset, 0.5),
        }
    }

    /// Keeps the source interval, chasing its starting values to offset zero.
    pub fn slice(&self, note: Id, from: Time, length: Time) -> Self {
        fn slice_curve(
            points: &[ExpressionPoint],
            from: Time,
            length: Time,
            neutral: f32,
        ) -> Vec<ExpressionPoint> {
            if points.is_empty() {
                return Vec::new();
            }
            let mut out = Vec::new();
            let end = points.partition_point(|p| p.offset <= from);
            let value = end.checked_sub(1).map_or(neutral, |i| points[i].value);
            out.push(ExpressionPoint {
                offset: Time::ZERO,
                value,
            });
            out.extend(
                points[end..]
                    .iter()
                    .filter(|p| p.offset < from + length)
                    .map(|p| ExpressionPoint {
                        offset: p.offset - from,
                        value: p.value,
                    }),
            );
            out
        }
        Self {
            note,
            pitch: slice_curve(&self.pitch, from, length, 0.0),
            pressure: slice_curve(&self.pressure, from, length, 0.0),
            timbre: slice_curve(&self.timbre, from, length, 0.5),
        }
    }
}

impl Pattern {
    /// An independent source for the same performance. The new notes still
    /// address the original rack, but own their own expression curves.
    pub fn duplicate(&self, name: String) -> Pattern {
        let mut copy = self.clone();
        copy.id = Id::new();
        copy.name = name;
        let mut curves: std::collections::HashMap<_, _> =
            copy.expression.iter_mut().map(|e| (e.note, e)).collect();
        for note in &mut copy.notes {
            let id = Id::new();
            if let Some(curve) = curves.get_mut(&note.id) {
                curve.note = id;
            }
            note.id = id;
        }
        copy
    }

    /// Removes expression for deleted notes and points beyond shortened notes.
    pub fn retain_expression(&mut self) {
        let lengths: std::collections::HashMap<_, _> =
            self.notes.iter().map(|n| (n.id, n.length)).collect();
        self.expression.retain_mut(|expression| {
            let Some(&length) = lengths.get(&expression.note) else {
                return false;
            };
            for points in [
                &mut expression.pitch,
                &mut expression.pressure,
                &mut expression.timbre,
            ] {
                points.retain(|p| p.offset >= Time::ZERO && p.offset <= length);
            }
            true
        });
    }

    pub fn expression_for(&self, note: Id) -> Option<&NoteExpression> {
        self.expression.iter().find(|e| e.note == note)
    }

    pub fn notes_for(&self, channel: Id) -> impl Iterator<Item = &Note> {
        self.notes.iter().filter(move |n| n.channel == channel)
    }

    /// Whether the pattern has notes or controller moves for `channel`.
    pub fn uses_channel(&self, channel: Id) -> bool {
        self.notes.iter().any(|n| n.channel == channel)
            || self.controllers.iter().any(|l| l.channel == channel)
    }

    pub fn sort_notes(&mut self) {
        self.notes.sort_by(|a, b| {
            a.start
                .cmp(&b.start)
                .then(a.key.cmp(&b.key))
                .then(a.id.cmp(&b.id))
        });
    }

    /// End of the last note, or zero.
    pub fn content_end(&self) -> Time {
        self.notes
            .iter()
            .map(|n| n.start + n.length)
            .max()
            .unwrap_or(Time::ZERO)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub id: Id,
    pub channel: Id,
    pub start: Time,
    pub length: Time,
    pub key: u8,
    /// Attack velocity 0..=1.
    pub velocity: f32,
    /// Release velocity 0..=1.
    #[serde(default = "default_release")]
    pub release: f32,
    /// Per-note pan -1..=1.
    #[serde(default)]
    pub pan: f32,
    /// Fine pitch in cents.
    #[serde(default)]
    pub fine: f32,
    #[serde(default)]
    pub muted: bool,
    /// Trigger probability 0..=1 (1 = always).
    #[serde(default = "default_probability")]
    pub probability: f32,
}

fn default_release() -> f32 {
    0.5
}

fn default_probability() -> f32 {
    1.0
}

impl Note {
    pub fn new(channel: Id, start: Time, length: Time, key: u8, velocity: f32) -> Note {
        Note {
            id: Id::new(),
            channel,
            start,
            length,
            key,
            velocity,
            release: 0.5,
            pan: 0.0,
            fine: 0.0,
            muted: false,
            probability: 1.0,
        }
    }

    pub fn end(&self) -> Time {
        self.start + self.length
    }
}

/// An arrangement: lanes holding clips. Alternate arrangements share the
/// underlying patterns and media.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Arrangement {
    pub id: Id,
    pub name: String,
    pub tracks: Vec<Track>,
    pub clips: Vec<Clip>,
    #[serde(default)]
    pub markers: Vec<Marker>,
    /// Half-open loop range in quarter notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_range: Option<(Time, Time)>,
    /// How slots launch in Perform, for slots not left at the default.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub launch: Vec<SlotLaunch>,
    /// Controller notes that launch Perform slots and scenes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pads: Vec<Pad>,
}

/// A MIDI note on a channel (0 to 15), as a controller pad sends it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PadNote {
    pub channel: u8,
    pub key: u8,
}

/// What a pad launches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PadTarget {
    /// The slot of `source` (a pattern or audio file) on `lane`.
    Slot { lane: Id, source: Id },
    /// Scene `index`, counted from 0.
    Scene { index: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pad {
    pub note: PadNote,
    pub target: PadTarget,
}

/// How a Perform slot plays once launched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchMode {
    /// Plays until stopped or replaced.
    #[default]
    Trigger,
    /// Plays while held.
    Gate,
    /// Plays through once, then stops.
    OneShot,
}

/// What a slot does after its follow time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FollowAction {
    Next,
    Previous,
    First,
    /// Any slot of the lane, this one included.
    Random,
    /// Any other slot of the lane.
    Other,
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Follow {
    /// Bars after the launch, 1 to 64.
    pub after_bars: u32,
    pub action: FollowAction,
}

/// Launch settings of one slot: the clips of `source` (a pattern or an
/// audio file) on lane `lane`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotLaunch {
    pub lane: Id,
    pub source: Id,
    #[serde(default)]
    pub mode: LaunchMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow: Option<Follow>,
}

impl Arrangement {
    /// The launch settings of `source`'s slot on `lane` (the default when
    /// none are stored).
    pub fn launch_for(&self, lane: Id, source: Id) -> SlotLaunch {
        self.launch
            .iter()
            .find(|l| l.lane == lane && l.source == source)
            .copied()
            .unwrap_or(SlotLaunch {
                lane,
                source,
                mode: LaunchMode::Trigger,
                follow: None,
            })
    }

    /// The pad note that launches `target`, if one is learned.
    pub fn pad_for(&self, target: PadTarget) -> Option<PadNote> {
        self.pads
            .iter()
            .find(|p| p.target == target)
            .map(|p| p.note)
    }

    /// Maps `note` to `target`, or clears `target`'s pad with `None`. A
    /// note launches one thing: any other use of it is dropped.
    pub fn set_pad(&mut self, target: PadTarget, note: Option<PadNote>) {
        self.pads
            .retain(|p| p.target != target && Some(p.note) != note);
        if let Some(note) = note {
            self.pads.push(Pad { note, target });
        }
    }

    /// Stores launch settings, dropping them when they are the default.
    pub fn set_launch(&mut self, l: SlotLaunch) {
        self.launch
            .retain(|x| !(x.lane == l.lane && x.source == l.source));
        if l.mode != LaunchMode::Trigger || l.follow.is_some() {
            self.launch.push(l);
        }
    }

    /// Takes that do not show: in each take group every clip but the active
    /// one (or, if none is marked active, but the highest numbered).
    pub fn hidden_takes(&self) -> std::collections::HashSet<Id> {
        let mut shown: BTreeMap<Id, (bool, u32, Id)> = BTreeMap::new();
        for c in &self.clips {
            let Some(t) = c.content.take() else {
                continue;
            };
            let candidate = (t.active, t.number, c.id);
            shown
                .entry(t.group)
                .and_modify(|best| {
                    if (candidate.0, candidate.1) > (best.0, best.1) {
                        *best = candidate;
                    }
                })
                .or_insert(candidate);
        }
        self.clips
            .iter()
            .filter(|c| {
                c.content
                    .take()
                    .is_some_and(|t| shown.get(&t.group).is_some_and(|b| b.2 != c.id))
            })
            .map(|c| c.id)
            .collect()
    }

    /// The clips of `clip`'s take group in take order, or just `clip`.
    pub fn take_stack(&self, clip: Id) -> Vec<&Clip> {
        let Some(c) = self.clips.iter().find(|c| c.id == clip) else {
            return Vec::new();
        };
        let Some(group) = c.content.take().map(|t| t.group) else {
            return vec![c];
        };
        let mut stack: Vec<&Clip> = self
            .clips
            .iter()
            .filter(|c| c.content.take().is_some_and(|t| t.group == group))
            .collect();
        stack.sort_by_key(|c| c.content.take().map_or(0, |t| t.number));
        stack
    }

    /// Makes take `number` of `clip`'s group the one that plays. The take
    /// that played passes on its mute state; the others are muted. Returns
    /// false if there is no such take.
    pub fn select_take(&mut self, clip: Id, number: u32) -> bool {
        let Some(group) = self
            .clips
            .iter()
            .find(|c| c.id == clip)
            .and_then(|c| c.content.take())
            .map(|t| t.group)
        else {
            return false;
        };
        let in_group = |c: &Clip| c.content.take().is_some_and(|t| t.group == group);
        if !self
            .clips
            .iter()
            .any(|c| in_group(c) && c.content.take().is_some_and(|t| t.number == number))
        {
            return false;
        }
        let hidden = self.hidden_takes();
        let user_muted = self
            .clips
            .iter()
            .find(|c| in_group(c) && !hidden.contains(&c.id))
            .is_some_and(|c| c.muted);
        for c in self.clips.iter_mut().filter(|c| in_group(c)) {
            if let ClipContent::Audio { take: Some(t), .. } = &mut c.content {
                t.active = t.number == number;
                c.muted = if t.active { user_muted } else { true };
            }
        }
        true
    }

    /// The take groups of `clip`'s comp, in time order: comping splits one
    /// recording into a group per segment, all sharing the take's `comp`
    /// id. Just `clip`'s own group when it has not been comped; empty when
    /// it is not a take.
    pub fn comp_family(&self, clip: Id) -> Vec<Id> {
        let Some(c) = self.clips.iter().find(|c| c.id == clip) else {
            return Vec::new();
        };
        let Some(take) = c.content.take() else {
            return Vec::new();
        };
        let Some(comp) = take.comp else {
            return vec![take.group];
        };
        let lane = c.track;
        let mut starts: BTreeMap<Id, Time> = BTreeMap::new();
        for x in &self.clips {
            if x.track != lane {
                continue;
            }
            if let ClipContent::Audio { take: Some(t), .. } = &x.content
                && t.comp == Some(comp)
            {
                starts
                    .entry(t.group)
                    .and_modify(|s| *s = (*s).min(x.start))
                    .or_insert(x.start);
            }
        }
        let mut groups: Vec<(Time, Id)> = starts.into_iter().map(|(g, s)| (s, g)).collect();
        groups.sort();
        groups.into_iter().map(|(_, g)| g).collect()
    }

    /// Splits every clip of take group `group` that spans `at`. The right
    /// pieces form a new group (returned), and both sides of the cut get a
    /// short fade so a join between different takes does not click.
    fn split_take_group(&mut self, group: Id, at: Time, tempo: &TempoMap) -> Option<Id> {
        let in_group = |c: &Clip| c.content.take().is_some_and(|t| t.group == group);
        if !self
            .clips
            .iter()
            .any(|c| in_group(c) && c.start < at && at < c.start + c.length)
        {
            return None;
        }
        let new_group = Id::new();
        let mut right = Vec::new();
        for c in self.clips.iter_mut().filter(|c| in_group(c)) {
            if !(c.start < at && at < c.start + c.length) {
                continue;
            }
            let cut = at - c.start;
            let mut r = c.clone();
            r.id = Id::new();
            r.start = at;
            r.offset = c.offset_at(tempo, at);
            r.length = c.length - cut;
            c.length = cut;
            if let ClipContent::Audio {
                fade_in, fade_out, ..
            } = &mut c.content
            {
                *fade_in = (*fade_in).min(cut);
                *fade_out = COMP_FADE.min(cut);
            }
            if let ClipContent::Audio {
                fade_in,
                fade_out,
                take,
                ..
            } = &mut r.content
            {
                *fade_in = COMP_FADE.min(r.length);
                *fade_out = (*fade_out).min(r.length);
                if let Some(t) = take {
                    t.group = new_group;
                }
            }
            right.push(r);
        }
        self.clips.extend(right);
        Some(new_group)
    }

    /// Plays take `number` from `from` to `to` across `clip`'s comp family,
    /// splitting segments at the two edges. Segments outside the range keep
    /// their take. `tempo` is the song's, for where split audio resumes.
    /// Returns false when nothing changed.
    pub fn comp_take(
        &mut self,
        clip: Id,
        from: Time,
        to: Time,
        number: u32,
        tempo: &TempoMap,
    ) -> bool {
        if from >= to {
            return false;
        }
        let family = self.comp_family(clip);
        if family.is_empty() {
            return false;
        }
        let before = self.clips.clone();
        // The first comp of a recording names it, so its segments stay
        // together.
        let comp = Id::new();
        for c in &mut self.clips {
            if let ClipContent::Audio { take: Some(t), .. } = &mut c.content
                && family.contains(&t.group)
                && t.comp.is_none()
            {
                t.comp = Some(comp);
            }
        }
        for g in family {
            if let Some(right) = self.split_take_group(g, from, tempo) {
                self.split_take_group(right, to, tempo);
            } else {
                self.split_take_group(g, to, tempo);
            }
        }
        // Every segment now lies inside the range or outside it.
        let family = self.comp_family(clip);
        let mut inside: BTreeMap<Id, Id> = BTreeMap::new();
        for c in &self.clips {
            if let Some(t) = c.content.take()
                && family.contains(&t.group)
                && c.start >= from
                && c.start + c.length <= to
            {
                inside.entry(t.group).or_insert(c.id);
            }
        }
        for (_, c) in inside {
            self.select_take(c, number);
        }
        self.merge_comp_joins(clip, tempo);
        // Naming the comp alone is not a change.
        let bare = |clips: &[Clip]| {
            let mut v = clips.to_vec();
            for c in &mut v {
                if let ClipContent::Audio { take: Some(t), .. } = &mut c.content {
                    t.comp = None;
                }
            }
            v
        };
        if bare(&self.clips) == bare(&before) {
            self.clips = before;
            return false;
        }
        true
    }

    /// Joins neighbouring segments of `clip`'s recording where the same
    /// take plays on both sides, so continuous audio has no fades at a cut
    /// that no longer chooses anything.
    /// `tempo` is the song's: the take must play on from the same place in
    /// its file.
    pub fn merge_comp_joins(&mut self, clip: Id, tempo: &TempoMap) {
        let family = self.comp_family(clip);
        let playing = |a: &Self, g: Id| {
            let hidden = a.hidden_takes();
            a.clips
                .iter()
                .find(|c| c.content.take().is_some_and(|t| t.group == g) && !hidden.contains(&c.id))
                .and_then(|c| c.content.take().map(|t| t.number))
        };
        let mut left = match family.first() {
            Some(g) => *g,
            None => return,
        };
        for &right in &family[1..] {
            if playing(self, left).is_none() || playing(self, left) != playing(self, right) {
                left = right;
                continue;
            }
            // Pair every take of the right group with its left partner.
            let pairs: Option<Vec<(Id, Id)>> = self
                .clips
                .iter()
                .filter(|c| c.content.take().is_some_and(|t| t.group == right))
                .map(|r| {
                    let n = r.content.take()?.number;
                    self.clips
                        .iter()
                        .find(|l| {
                            l.content
                                .take()
                                .is_some_and(|t| t.group == left && t.number == n)
                                && l.start + l.length == r.start
                                && (l.offset_at(tempo, r.start).as_f64() - r.offset.as_f64()).abs()
                                    < 1e-6
                        })
                        .map(|l| (l.id, r.id))
                })
                .collect();
            let Some(pairs) = pairs else {
                left = right;
                continue;
            };
            for (l, r) in pairs {
                let Some(rc) = self.clips.iter().find(|c| c.id == r).cloned() else {
                    continue;
                };
                if let Some(lc) = self.clips.iter_mut().find(|c| c.id == l) {
                    lc.length += rc.length;
                    if let (
                        ClipContent::Audio { fade_out, .. },
                        ClipContent::Audio { fade_out: rf, .. },
                    ) = (&mut lc.content, &rc.content)
                    {
                        *fade_out = *rf;
                    }
                }
                self.clips.retain(|c| c.id != r);
            }
        }
    }

    /// End of the last clip, or zero.
    pub fn end(&self) -> Time {
        self.clips
            .iter()
            .map(|c| c.start + c.length)
            .max()
            .unwrap_or(Time::ZERO)
    }
}

/// A playlist lane. Any clip type may be placed on any lane.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: Id,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
    #[serde(default)]
    pub muted: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub id: Id,
    pub track: Id,
    /// Arrangement position.
    pub start: Time,
    /// Visible length. A pattern clip longer than its pattern loops it.
    pub length: Time,
    /// Offset into the source where playback begins.
    #[serde(default)]
    pub offset: Time,
    #[serde(default)]
    pub muted: bool,
    pub content: ClipContent,
}

impl Clip {
    /// The `offset` a piece of this clip that starts at `at` (instead of
    /// at the clip's start) needs to play what the clip plays there.
    ///
    /// An offset is in beats of the tempo where the clip starts. Notes and
    /// audio that follows the song tempo move in beats, so that is the
    /// offset plus the distance; other audio plays in seconds, so across a
    /// tempo change or ramp its offset is worked out from the seconds.
    pub fn offset_at(&self, tempo: &TempoMap, at: Time) -> Time {
        let by_beats = self.offset + (at - self.start);
        if !matches!(
            self.content,
            ClipContent::Audio {
                source_bpm: None,
                ..
            }
        ) {
            return by_beats;
        }
        let sec = |t: Time| tempo.beat_to_seconds(t.as_f64());
        let file = self.offset.as_f64() * 60.0 / tempo.bpm_at(self.start.as_f64()) + sec(at)
            - sec(self.start);
        let beats = file * tempo.bpm_at(at.as_f64()) / 60.0;
        // Under one steady tempo they agree: keep the exact sum.
        if (beats - by_beats.as_f64()).abs() < 1e-9 {
            by_beats
        } else {
            Time::from_f64(beats, 1 << 22)
        }
    }

    pub fn end(&self) -> Time {
        self.start + self.length
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClipContent {
    /// A linked instance of a pattern source.
    Pattern { pattern: Id },
    /// Audio from an immutable asset, routed to a mixer track.
    ///
    /// The enclosing [`Clip`] places and trims it: `start` is where the
    /// audio sounds, `length` is how much of it plays, and `offset` is how
    /// far into the file (in quarter notes at the tempo in force at `start`)
    /// the first audible frame lies. Without `source_bpm` the audio plays at
    /// its native speed, so a tempo change moves the clip but never changes
    /// how fast it plays. With it, the audio is time-stretched (pitch kept)
    /// from that tempo to the song's tempo at the clip start.
    Audio {
        asset: Id,
        #[serde(default)]
        gain_db: f32,
        /// Play the visible window of the clip backwards.
        #[serde(default)]
        reversed: bool,
        track: Id,
        /// Fade-in length from the clip start, in quarter notes.
        #[serde(default, skip_serializing_if = "time_is_zero")]
        fade_in: Time,
        /// Fade-out length to the clip end, in quarter notes.
        #[serde(default, skip_serializing_if = "time_is_zero")]
        fade_out: Time,
        /// Tempo the audio was played at; when set, it follows the song.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_bpm: Option<f64>,
        /// One pass of a loop recording, stacked with the others of its
        /// group (see [`Take`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        take: Option<Take>,
        /// Note-level pitch changes, applied to the source before any
        /// time-stretch or reversal (see [`PitchEdit`]).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pitch: Vec<PitchEdit>,
    },
    /// An envelope that drives one parameter while the clip plays.
    Automation {
        target: AutomationTarget,
        /// Breakpoints sorted by position, relative to the clip's source
        /// (the clip `offset` applies as for patterns).
        points: Vec<AutomationPoint>,
    },
}

/// What an automation clip controls. Targets use stable identities: the
/// device instance id plus the parameter's stable key, never a position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AutomationTarget {
    Param { device: Id, param: String },
    TrackGain { track: Id },
    TrackPan { track: Id },
}

/// One breakpoint. `value` is normalized 0..=1 across the target's range;
/// segments interpolate linearly to the next point.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutomationPoint {
    pub position: Time,
    pub value: f32,
    /// Bend of the segment to the next point, -1..=1 (0 is a straight
    /// line); see [`automation_curve`].
    #[serde(default, skip_serializing_if = "f32_is_zero")]
    pub tension: f32,
}

impl AutomationPoint {
    pub fn new(position: Time, value: f32) -> AutomationPoint {
        AutomationPoint {
            position,
            value,
            tension: 0.0,
        }
    }
}

fn f32_is_zero(v: &f32) -> bool {
    *v == 0.0
}

/// Shape of a segment: maps progress `t` (0..=1) through a segment to
/// progress in value. Positive tension starts slowly and finishes fast,
/// negative the reverse; both ends stay fixed.
pub fn automation_curve(t: f32, tension: f32) -> f32 {
    let k = tension.clamp(-1.0, 1.0);
    if k.abs() < 1e-4 {
        return t;
    }
    let e = 1.0 + k.abs() * 6.0;
    if k > 0.0 {
        t.powf(e)
    } else {
        1.0 - (1.0 - t).powf(e)
    }
}

/// Value of a breakpoint envelope at `pos` (holds outside the points).
pub fn automation_value(points: &[AutomationPoint], pos: Time) -> Option<f32> {
    let first = points.first()?;
    if pos <= first.position {
        return Some(first.value);
    }
    for w in points.windows(2) {
        let (a, b) = (w[0], w[1]);
        if pos < b.position {
            let span = (b.position - a.position).as_f64();
            if span <= 0.0 {
                return Some(b.value);
            }
            let t = ((pos - a.position).as_f64() / span) as f32;
            return Some(a.value + (b.value - a.value) * automation_curve(t, a.tension));
        }
    }
    points.last().map(|p| p.value)
}

fn time_is_zero(t: &Time) -> bool {
    t.is_zero()
}

impl ClipContent {
    /// Audio clip content with no fades.
    pub fn audio(asset: Id, track: Id) -> ClipContent {
        ClipContent::Audio {
            asset,
            gain_db: 0.0,
            reversed: false,
            track,
            fade_in: Time::ZERO,
            fade_out: Time::ZERO,
            source_bpm: None,
            take: None,
            pitch: Vec::new(),
        }
    }

    /// What the clip plays: its pattern or audio file. `None` for
    /// automation.
    pub fn source_id(&self) -> Option<Id> {
        match self {
            ClipContent::Pattern { pattern } => Some(*pattern),
            ClipContent::Audio { asset, .. } => Some(*asset),
            ClipContent::Automation { .. } => None,
        }
    }

    /// The pitch edits of an audio clip (empty for other clips).
    pub fn pitch_edits(&self) -> &[PitchEdit] {
        match self {
            ClipContent::Audio { pitch, .. } => pitch,
            _ => &[],
        }
    }

    /// The take tag of an audio clip from a loop recording.
    pub fn take(&self) -> Option<&Take> {
        match self {
            ClipContent::Audio { take, .. } => take.as_ref(),
            _ => None,
        }
    }
}

/// A change to the pitch of one stretch of an audio clip's source. Times
/// are seconds into the asset, so trimming, slicing or moving the clip
/// keeps each edit on the audio it was made for.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PitchEdit {
    pub start: f64,
    pub end: f64,
    /// Semitones the note moves by.
    #[serde(default)]
    pub shift: f32,
    /// 0 keeps the note's drift around `centre`; 1 holds it on `centre`.
    #[serde(default)]
    pub flatten: f32,
    /// The note's detected centre (fractional MIDI), which `flatten` aims
    /// at.
    pub centre: f32,
}

/// Fade on each side of a join between two takes, in quarter notes.
pub const COMP_FADE: Time = Time::new_const(1, 64);

/// A pass of a loop recording. The passes of one recording on one lane share
/// a `group` and sit on top of each other; the `active` one is the take that
/// plays and shows, and the rest are muted. Picking another take moves
/// `active` and the mute with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Take {
    pub group: Id,
    /// 1 for the first pass.
    pub number: u32,
    #[serde(default)]
    pub active: bool,
    /// The comp this stack is a segment of. Comping splits one recording
    /// into a stack per segment; they share this id so the recording still
    /// moves and deletes as one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comp: Option<Id>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub id: Id,
    pub position: Time,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mixer {
    /// Mixer tracks. `tracks[0]` is always the master.
    pub tracks: Vec<MixerTrack>,
}

impl Mixer {
    pub fn master(&self) -> &MixerTrack {
        &self.tracks[0]
    }

    pub fn track(&self, id: Id) -> Option<&MixerTrack> {
        self.tracks.iter().find(|t| t.id == id)
    }

    pub fn track_mut(&mut self, id: Id) -> Option<&mut MixerTrack> {
        self.tracks.iter_mut().find(|t| t.id == id)
    }

    /// Tracks with an insert keyed from `source`: sidechain connections
    /// run from `source` to each of them.
    pub fn sidechain_targets(&self, source: Id) -> impl Iterator<Item = Id> + '_ {
        self.tracks
            .iter()
            .filter(move |t| t.inserts.iter().any(|d| d.sidechain == Some(source)))
            .map(|t| t.id)
    }

    /// Every track `id` feeds: its output, sends and sidechain keys.
    pub fn feeds(&self, id: Id) -> Vec<Id> {
        let Some(t) = self.track(id) else {
            return Vec::new();
        };
        let master = self.tracks[0].id;
        let mut v = Vec::new();
        if id != master {
            v.push(t.output.unwrap_or(master));
        }
        v.extend(t.sends.iter().map(|s| s.target));
        v.extend(self.sidechain_targets(id));
        v
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MixerTrack {
    pub id: Id,
    pub name: String,
    pub color: Color,
    pub gain_db: f32,
    pub pan: f32,
    pub muted: bool,
    pub solo: bool,
    /// Insert effects in processing order.
    pub inserts: Vec<DeviceInstance>,
    /// Destination track (master when `None`; ignored on the master).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<Id>,
    /// Post-fader sends to other tracks (effect returns).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sends: Vec<MixerSend>,
}

/// A post-fader send to another mixer track.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MixerSend {
    pub target: Id,
    pub gain_db: f32,
}

/// An immutable audio file owned by or referenced from the project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioAsset {
    pub id: Id,
    /// BLAKE3 hash of the original file bytes.
    pub hash: String,
    /// Original file name.
    pub name: String,
    /// Location: relative to the project's data directory when managed,
    /// absolute when referenced externally.
    pub path: String,
    #[serde(default)]
    pub managed: bool,
    pub sample_rate: u32,
    pub channels: u16,
    pub frames: u64,
    /// Named points and regions in the file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<AudioMarker>,
    /// The edits that made this file from the one it started as, oldest
    /// first. Empty for a file that was never edited.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<AudioStep>,
}

/// One edit in an audio file's history.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioStep {
    /// What was done ("Gain +3.0 dB").
    pub label: String,
    /// The seconds of the file it applied to; `None` for all of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<(f64, f64)>,
    /// The file it was made from.
    pub from: Id,
    /// It changed the file's length or order (a cut, paste or reverse), so
    /// clips cannot simply go back past it.
    #[serde(default)]
    pub reshapes: bool,
}

/// A named point, or a region when it has an end, in an audio file.
/// Times are seconds into the file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioMarker {
    pub id: Id,
    pub name: String,
    pub start: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<f64>,
    /// The pitch a region sounds at, as a fractional MIDI note, once
    /// detected: where a Sampler in zone mode plays it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch: Option<f32>,
}

impl Project {
    pub fn channel(&self, id: Id) -> Option<&Channel> {
        self.channels.iter().find(|c| c.id == id)
    }

    pub fn channel_mut(&mut self, id: Id) -> Option<&mut Channel> {
        self.channels.iter_mut().find(|c| c.id == id)
    }

    pub fn pattern(&self, id: Id) -> Option<&Arc<Pattern>> {
        self.patterns.iter().find(|p| p.id == id)
    }

    /// Mutable access to a pattern, cloning it only if history shares it.
    pub fn pattern_mut(&mut self, id: Id) -> Option<&mut Pattern> {
        self.patterns
            .iter_mut()
            .find(|p| p.id == id)
            .map(Arc::make_mut)
    }

    pub fn arrangement(&self) -> &Arc<Arrangement> {
        self.arrangements
            .iter()
            .find(|a| a.id == self.active_arrangement)
            .unwrap_or(&self.arrangements[0])
    }

    pub fn arrangement_mut(&mut self) -> &mut Arrangement {
        let idx = self
            .arrangements
            .iter()
            .position(|a| a.id == self.active_arrangement)
            .unwrap_or(0);
        Arc::make_mut(&mut self.arrangements[idx])
    }

    pub fn asset(&self, id: Id) -> Option<&AudioAsset> {
        self.assets.iter().find(|a| a.id == id)
    }

    /// Song tempo (first tempo segment).
    pub fn bpm(&self) -> f64 {
        self.tempo.first().map_or(120.0, |s| s.bpm)
    }

    pub fn set_bpm(&mut self, bpm: f64) {
        let bpm = bpm.clamp(10.0, 999.0);
        match self.tempo.first_mut() {
            Some(s) => s.bpm = bpm,
            None => self.tempo.push(TempoSegment {
                start: Time::ZERO,
                bpm,
                ramp_to: None,
            }),
        }
    }

    /// Number of arrangement clips that reference a pattern.
    pub fn pattern_usage(&self, pattern: Id) -> usize {
        self.arrangements
            .iter()
            .flat_map(|a| a.clips.iter())
            .filter(|c| matches!(c.content, ClipContent::Pattern { pattern: p } if p == pattern))
            .count()
    }

    /// Next palette color not yet used by a channel, cycling when all are.
    pub fn next_channel_color(&self) -> Color {
        let n = self.channels.len();
        crate::color::PALETTE[n % crate::color::PALETTE.len()]
    }
}

/// Fader position (0..=1) to decibels: unity at 0.8, +6 dB at the top,
/// a curved scale down to -60 dB, and silence at 0. Shared by the mixer UI
/// and volume automation so both agree exactly.
pub fn fader_to_db(pos: f32) -> f32 {
    if pos <= 0.001 {
        return -96.0;
    }
    if pos >= 0.8 {
        (pos - 0.8) / 0.2 * 6.0
    } else {
        let x = pos / 0.8;
        -60.0 * (1.0 - x).powf(1.6)
    }
}

/// Inverse of [`fader_to_db`].
pub fn db_to_fader(db: f32) -> f32 {
    if db <= -95.0 {
        return 0.0;
    }
    if db >= 0.0 {
        0.8 + (db.min(6.0) / 6.0) * 0.2
    } else {
        let x = 1.0 - (-db / 60.0).min(1.0).powf(1.0 / 1.6);
        x * 0.8
    }
}
