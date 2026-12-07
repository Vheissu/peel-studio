//! Notes and performance expression for VST3 instruments.
//!
//! - Every note carries an id (the engine's voice), so its note-off,
//!   pressure and note expression reach that note alone.
//! - Channel pitch bend and pressure go to the parameters the plugin's
//!   `IMidiMapping` assigns to MIDI pitch bend and aftertouch, as wheel
//!   positions: the plugin applies its own bend range, so the host's range
//!   only scales semitones to a wheel position.
//! - Other MIDI controllers (mod wheel, expression, ...) go to the
//!   parameters the plugin assigns to them.
//! - Polyphonic pressure is a `PolyPressureEvent`.
//! - A voice's own expression is note expression: tuning (less any channel
//!   bend, which the plugin adds) and brightness when the plugin lists
//!   them, and pressure as polyphonic pressure for that note.
//!
//! Nothing here allocates: the voice table is fixed.

use peel_dsp::EventKind;
use vst3::Steinberg::Vst::*;

use super::Vst3Device;

/// Notes tracked at once; beyond this the oldest slot is reused.
pub(crate) const MAX_VOICES: usize = 256;

#[derive(Clone, Copy, Default)]
pub(crate) struct Voice {
    id: i32,
    key: u8,
    on: bool,
    /// The voice has expression of its own.
    explicit: bool,
    pitch: f32,
}

/// MIDI controllers 0..=119 can be assigned; the rest are mode messages.
pub(crate) const CONTROLLERS: usize = 120;

/// What the plugin takes performance input through, read once at load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Mapping {
    pub(crate) bend: Option<ParamID>,
    pub(crate) pressure: Option<ParamID>,
    /// The parameter each MIDI controller number is assigned to.
    pub(crate) controllers: [Option<ParamID>; CONTROLLERS],
    pub(crate) tuning: bool,
    pub(crate) brightness: bool,
}

impl Default for Mapping {
    fn default() -> Mapping {
        Mapping {
            bend: None,
            pressure: None,
            controllers: [None; CONTROLLERS],
            tuning: false,
            brightness: false,
        }
    }
}

impl Mapping {
    /// Every parameter performance input may change.
    pub(crate) fn params(&self) -> impl Iterator<Item = ParamID> + '_ {
        [self.bend, self.pressure]
            .into_iter()
            .chain(self.controllers.iter().copied())
            .flatten()
    }
}

pub(crate) struct Expression {
    voices: Box<[Voice]>,
    /// The slot the next note takes when every slot is in use.
    next: usize,
    bend: f32,
    range: f32,
    pressure: f32,
    keys: [f32; 128],
    /// Bend and pressure need sending again (after a restart).
    pending: bool,
    /// Bend or pressure has been sent, so a restart sends it again. Until
    /// then the plugin's own values are left alone.
    touched: bool,
    pub(crate) map: Mapping,
}

impl Expression {
    pub(crate) fn new(map: Mapping) -> Expression {
        Expression {
            voices: vec![Voice::default(); MAX_VOICES].into_boxed_slice(),
            next: 0,
            bend: 0.0,
            range: 2.0,
            pressure: 0.0,
            keys: [0.0; 128],
            pending: false,
            touched: false,
            map,
        }
    }

    /// Sends bend and pressure again with the next block, as after the
    /// plugin was restarted.
    pub(crate) fn replay(&mut self) {
        self.pending = self.touched;
    }

    /// The parameter values channel bend and pressure come to.
    fn bend_norm(&self) -> f64 {
        let wheel = if self.range > 0.0 {
            (self.bend / self.range).clamp(-1.0, 1.0)
        } else {
            0.0
        };
        f64::from(wheel * 0.5 + 0.5)
    }

    fn voice(&self, id: i32) -> Option<usize> {
        self.voices.iter().position(|v| v.on && v.id == id)
    }
}

/// VST3 note ids are non-negative; -1 means none.
fn note_id(voice: u32) -> i32 {
    (voice & 0x7fff_ffff) as i32
}

/// Tuning as note expression: 0.5 is none, the range ±120 semitones.
fn tuning_norm(semitones: f32) -> f64 {
    (0.5 + f64::from(semitones.clamp(-120.0, 120.0)) / 240.0).clamp(0.0, 1.0)
}

fn event(offset: u32, kind: Event_::EventTypes) -> Event {
    let mut e: Event = unsafe { std::mem::zeroed() };
    e.sampleOffset = offset as i32;
    e.r#type = kind as u16;
    e
}

impl Vst3Device {
    pub(super) fn note_on(&mut self, offset: u32, key: u8, velocity: f32, voice: u32) {
        let key = key.min(127);
        let id = note_id(voice);
        // An id still sounding (which the engine never sends) or the slot
        // taken from the oldest note when all are in use: that note ends.
        let x = &mut self.expression;
        let slot = x
            .voice(id)
            .or_else(|| x.voices.iter().position(|v| !v.on))
            .unwrap_or_else(|| {
                let s = x.next;
                x.next = (x.next + 1) % MAX_VOICES;
                s
            });
        let old = x.voices[slot];
        if old.on {
            self.push_note_off(offset, old.key, 0.0, old.id);
        }
        let x = &mut self.expression;
        x.voices[slot] = Voice {
            id,
            key,
            on: true,
            explicit: false,
            pitch: 0.0,
        };
        let mut e = event(offset, Event_::EventTypes_::kNoteOnEvent);
        e.__field0.noteOn = NoteOnEvent {
            channel: 0,
            pitch: i16::from(key),
            tuning: 0.0,
            velocity,
            length: 0,
            noteId: id,
        };
        self.events.push(e);
        // A key already under pressure starts with it.
        let poly = self.expression.keys[usize::from(key)];
        if poly > 0.0 {
            self.poly_pressure(offset, key, id, poly);
        }
    }

    fn push_note_off(&self, offset: u32, key: u8, velocity: f32, id: i32) {
        let mut e = event(offset, Event_::EventTypes_::kNoteOffEvent);
        e.__field0.noteOff = NoteOffEvent {
            channel: 0,
            pitch: i16::from(key),
            velocity,
            noteId: id,
            tuning: 0.0,
        };
        self.events.push(e);
    }

    pub(super) fn note_off(&mut self, offset: u32, key: u8, velocity: f32, voice: u32) {
        let id = note_id(voice);
        match self.expression.voice(id) {
            Some(i) => {
                let v = &mut self.expression.voices[i];
                v.on = false;
                let key = v.key;
                self.push_note_off(offset, key, velocity, id);
            }
            // Not tracked (the table was full): its key, by id.
            None => self.push_note_off(offset, key.min(127), velocity, id),
        }
    }

    /// Lets go of every note still held.
    pub(super) fn release_all(&mut self, offset: u32) {
        for i in 0..self.expression.voices.len() {
            let v = self.expression.voices[i];
            if v.on {
                self.expression.voices[i].on = false;
                self.push_note_off(offset, v.key, 0.0, v.id);
            }
        }
    }

    /// Forgets every expression value, for a panic.
    pub(super) fn clear_expression(&mut self) {
        let x = &mut self.expression;
        x.bend = 0.0;
        x.pressure = 0.0;
        x.keys = [0.0; 128];
        for v in x.voices.iter_mut() {
            v.explicit = false;
        }
        x.pending = x.touched;
    }

    fn bend_param(&mut self, offset: u32) {
        if let Some(id) = self.expression.map.bend {
            self.expression.touched = true;
            self.in_changes
                .add(id, offset as i32, self.expression.bend_norm());
        }
    }

    fn pressure_param(&mut self, offset: u32) {
        if let Some(id) = self.expression.map.pressure {
            self.expression.touched = true;
            self.in_changes
                .add(id, offset as i32, f64::from(self.expression.pressure));
        }
    }

    fn poly_pressure(&self, offset: u32, key: u8, id: i32, value: f32) {
        let mut e = event(offset, Event_::EventTypes_::kPolyPressureEvent);
        e.__field0.polyPressure = PolyPressureEvent {
            channel: 0,
            pitch: i16::from(key),
            pressure: value.clamp(0.0, 1.0),
            noteId: id,
        };
        self.events.push(e);
    }

    fn note_expression(&self, offset: u32, kind: NoteExpressionTypeIDs, id: i32, value: f64) {
        let mut e = event(offset, Event_::EventTypes_::kNoteExpressionValueEvent);
        e.__field0.noteExpressionValue = NoteExpressionValueEvent {
            typeId: kind as NoteExpressionTypeID,
            noteId: id,
            value,
        };
        self.events.push(e);
    }

    /// The tuning voice `i` needs on top of the channel bend the plugin
    /// already applies.
    fn voice_tuning(&self, offset: u32, i: usize) {
        if !self.expression.map.tuning {
            return;
        }
        let v = self.expression.voices[i];
        let channel = if self.expression.map.bend.is_some() {
            self.expression.bend
        } else {
            0.0
        };
        let net = if v.explicit { v.pitch - channel } else { 0.0 };
        self.note_expression(
            offset,
            NoteExpressionTypeIDs_::kTuningTypeID,
            v.id,
            tuning_norm(net),
        );
    }

    /// Bend and pressure as they stand, if they need sending again.
    pub(super) fn flush_expression(&mut self) {
        if std::mem::take(&mut self.expression.pending) {
            self.bend_param(0);
            self.pressure_param(0);
        }
    }

    /// Channel and per-note expression. Returns whether `kind` was one.
    pub(super) fn expression_event(&mut self, offset: u32, kind: &EventKind) -> bool {
        match *kind {
            EventKind::PitchBend { semitones } if semitones.is_finite() => {
                self.expression.bend = semitones.clamp(-120.0, 120.0);
                self.bend_param(offset);
                // Voices with their own pitch keep it.
                for i in 0..self.expression.voices.len() {
                    let v = self.expression.voices[i];
                    if v.on && v.explicit {
                        self.voice_tuning(offset, i);
                    }
                }
            }
            EventKind::PitchBendRange { semitones } if semitones.is_finite() => {
                self.expression.range = semitones.clamp(0.0, 96.0);
                self.bend_param(offset);
            }
            EventKind::ChannelPressure { value } if value.is_finite() => {
                self.expression.pressure = value.clamp(0.0, 1.0);
                self.pressure_param(offset);
            }
            EventKind::Controller { number, value } if value.is_finite() => {
                if let Some(&Some(id)) = self.expression.map.controllers.get(usize::from(number)) {
                    self.in_changes
                        .add(id, offset as i32, f64::from(value.clamp(0.0, 1.0)));
                }
            }
            EventKind::PolyPressure { key, value } if key < 128 && value.is_finite() => {
                let value = value.clamp(0.0, 1.0);
                self.expression.keys[usize::from(key)] = value;
                // Each note on the key without pressure of its own; with no
                // note on it, the key itself.
                let mut sounding = false;
                for i in 0..self.expression.voices.len() {
                    let v = self.expression.voices[i];
                    if v.on && v.key == key {
                        sounding = true;
                        if !v.explicit {
                            self.poly_pressure(offset, key, v.id, value);
                        }
                    }
                }
                if !sounding {
                    self.poly_pressure(offset, key, -1, value);
                }
            }
            EventKind::VoiceExpression {
                voice,
                pitch,
                pressure,
                timbre,
            } if pitch.is_finite() && pressure.is_finite() && timbre.is_finite() => {
                let Some(i) = self.expression.voice(note_id(voice)) else {
                    return true;
                };
                let v = &mut self.expression.voices[i];
                v.explicit = true;
                v.pitch = pitch.clamp(-120.0, 120.0);
                let (id, key) = (v.id, v.key);
                self.voice_tuning(offset, i);
                self.poly_pressure(offset, key, id, pressure);
                if self.expression.map.brightness {
                    self.note_expression(
                        offset,
                        NoteExpressionTypeIDs_::kBrightnessTypeID,
                        id,
                        f64::from(timbre.clamp(0.0, 1.0)),
                    );
                }
            }
            EventKind::ClearVoiceExpression { voice } => {
                let Some(i) = self.expression.voice(note_id(voice)) else {
                    return true;
                };
                let v = &mut self.expression.voices[i];
                if !std::mem::take(&mut v.explicit) {
                    return true;
                }
                let (id, key) = (v.id, v.key);
                self.voice_tuning(offset, i);
                self.poly_pressure(offset, key, id, self.expression.keys[usize::from(key)]);
                if self.expression.map.brightness {
                    self.note_expression(
                        offset,
                        NoteExpressionTypeIDs_::kBrightnessTypeID,
                        id,
                        0.5,
                    );
                }
            }
            EventKind::ResetExpression => {
                self.expression.bend = 0.0;
                self.expression.pressure = 0.0;
                self.bend_param(offset);
                self.pressure_param(offset);
                for key in 0..128u8 {
                    if std::mem::take(&mut self.expression.keys[usize::from(key)]) > 0.0 {
                        self.poly_pressure(offset, key, -1, 0.0);
                    }
                }
                for i in 0..self.expression.voices.len() {
                    let v = self.expression.voices[i];
                    if v.on && v.explicit {
                        self.voice_tuning(offset, i);
                    }
                }
            }
            EventKind::PitchBend { .. }
            | EventKind::PitchBendRange { .. }
            | EventKind::ChannelPressure { .. }
            | EventKind::PolyPressure { .. }
            | EventKind::Controller { .. }
            | EventKind::VoiceExpression { .. } => {}
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_scale_to_their_vst3_ranges() {
        assert_eq!(tuning_norm(0.0), 0.5);
        assert_eq!(tuning_norm(120.0), 1.0);
        assert_eq!(tuning_norm(-240.0), 0.0);
        let mut x = Expression::new(Mapping::default());
        assert_eq!(x.bend_norm(), 0.5);
        x.bend = 1.0;
        assert_eq!(x.bend_norm(), 0.75);
        x.bend = 12.0;
        assert_eq!(x.bend_norm(), 1.0, "past the range, the wheel's end");
        x.range = 0.0;
        assert_eq!(x.bend_norm(), 0.5);
        assert_eq!(note_id(u32::MAX), i32::MAX);
    }
}
