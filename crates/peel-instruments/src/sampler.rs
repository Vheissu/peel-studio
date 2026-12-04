//! `peel.sampler`: a pitched sample player.
//!
//! Plays the `SampleBuffer` installed with `set_sample` relative to its root
//! key, with cubic Hermite interpolation, a start offset, reverse playback,
//! forward or ping-pong looping over the buffer's `loop_range`, an ADSR, a
//! low-pass filter, and gate or one-shot behavior. In slice mode each key
//! from C2 (key 36) up plays one of the slices installed with `set_slices`, at
//! the sample's own pitch; in zone mode each key plays the slice whose pitch
//! is nearest, retuned to the key. Sixteen voices. With no
//! sample loaded it outputs silence. The previous sample is always handed
//! back from `set_sample`, never dropped on the audio thread.

use std::sync::Arc;

use peel_dsp::envelope::{Adsr, Stage};
use peel_dsp::filter::Svf;
use peel_dsp::param::{ParamDescriptor, Unit};
use peel_dsp::util::{db_to_gain, pan_gains};
use peel_dsp::voice::StealPolicy;
use peel_dsp::{
    Device, DeviceDescriptor, DeviceKind, ParamId, Preset, ProcessContext, SampleBuffer, Slice,
    Slices,
};

use crate::common::{
    CTRL, Expression, Fade, Instrument, Pool, PoolVoice, Ramp, STEAL_FADE_MS, Synth, Tilt,
    ramp_coef, st_ratio, vel_gain,
};

/// Fastest playback, in source frames per output sample. Far above any
/// musical use; it keeps extreme per-note bends from skipping whole loops.
const MAX_STEP: f64 = 32.0;

const START: ParamId = 1;
const REVERSE: ParamId = 2;
const MODE: ParamId = 3;
const LOOP: ParamId = 4;
const TUNE: ParamId = 5;
const FINE: ParamId = 6;
const KEYTRACK: ParamId = 7;
const SLICE: ParamId = 8;
const ROUND_ROBIN: ParamId = 9;

/// In round robin, recordings of a note within this level ratio (3 dB) of
/// the next quieter one take turns; a larger step starts a new velocity
/// layer.
const ROUND_ROBIN_RATIO: f32 = 1.413;

/// Slices within this many semitones of each other are one note's
/// velocity layers in zone mode.
const LAYER_SEMITONES: f32 = 0.5;

/// What a Sampler's keys play.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyMap {
    Pitch,
    Slices,
    Zones,
}

use peel_dsp::SLICE_BASE_KEY;
const ATTACK: ParamId = 10;
const DECAY: ParamId = 11;
const SUSTAIN: ParamId = 12;
const RELEASE: ParamId = 13;
const CUTOFF: ParamId = 20;
const RESONANCE: ParamId = 21;
const GAIN: ParamId = 30;
const PAN: ParamId = 31;
const VELOCITY: ParamId = 32;

static PARAMS: [ParamDescriptor; 18] = [
    ParamDescriptor::linear(
        START,
        "sample.start",
        "Start",
        "Sample",
        0.0,
        1.0,
        0.0,
        Unit::Percent,
    ),
    ParamDescriptor::toggle(REVERSE, "sample.reverse", "Reverse", "Sample", false),
    ParamDescriptor::choice(
        MODE,
        "sample.mode",
        "Mode",
        "Sample",
        &["Gate", "One-Shot"],
        1,
    ),
    ParamDescriptor::choice(
        LOOP,
        "sample.loop",
        "Loop",
        "Sample",
        &["Off", "Forward", "Ping-Pong"],
        0,
    ),
    ParamDescriptor::linear(
        TUNE,
        "sample.tune",
        "Tune",
        "Sample",
        -24.0,
        24.0,
        0.0,
        Unit::Semitones,
    ),
    ParamDescriptor::linear(
        FINE,
        "sample.fine",
        "Fine",
        "Sample",
        -100.0,
        100.0,
        0.0,
        Unit::Cents,
    ),
    ParamDescriptor::toggle(KEYTRACK, "sample.keytrack", "Key Track", "Sample", true),
    ParamDescriptor::choice(
        SLICE,
        "sample.slice",
        "Keys",
        "Sample",
        &["Pitch", "Slices", "Zones"],
        0,
    ),
    ParamDescriptor::toggle(ROUND_ROBIN, "sample.rr", "Round Robin", "Sample", false),
    ParamDescriptor::log(
        ATTACK,
        "amp.attack",
        "Attack",
        "Envelope",
        0.000_5,
        5.0,
        0.001,
        Unit::Seconds,
    ),
    ParamDescriptor::log(
        DECAY,
        "amp.decay",
        "Decay",
        "Envelope",
        0.005,
        5.0,
        0.3,
        Unit::Seconds,
    ),
    ParamDescriptor::linear(
        SUSTAIN,
        "amp.sustain",
        "Sustain",
        "Envelope",
        0.0,
        1.0,
        1.0,
        Unit::Percent,
    ),
    ParamDescriptor::log(
        RELEASE,
        "amp.release",
        "Release",
        "Envelope",
        0.005,
        5.0,
        0.08,
        Unit::Seconds,
    ),
    ParamDescriptor::log(
        CUTOFF,
        "filter.cutoff",
        "Cutoff",
        "Filter",
        40.0,
        20_000.0,
        20_000.0,
        Unit::Hertz,
    ),
    ParamDescriptor::linear(
        RESONANCE,
        "filter.resonance",
        "Resonance",
        "Filter",
        0.0,
        1.0,
        0.1,
        Unit::Percent,
    ),
    ParamDescriptor::linear(
        GAIN,
        "out.gain",
        "Gain",
        "Output",
        -24.0,
        12.0,
        0.0,
        Unit::Decibels,
    ),
    ParamDescriptor::linear(PAN, "out.pan", "Pan", "Output", -1.0, 1.0, 0.0, Unit::Pan),
    ParamDescriptor::linear(
        VELOCITY,
        "out.velocity",
        "Velocity",
        "Output",
        0.0,
        1.0,
        0.7,
        Unit::Percent,
    ),
];

pub static DESC: DeviceDescriptor = DeviceDescriptor {
    type_id: "peel.sampler",
    name: "Sampler",
    description: "Pitched sample player with loop, reverse and envelope",
    category: "Sampler",
    kind: DeviceKind::Instrument,
    version: 1,
    params: &PARAMS,
};

pub static PRESETS: [Preset; 6] = [
    Preset {
        name: "One-Shot",
        params: &[
            ("sample.start", 0.0),
            ("sample.reverse", 0.0),
            ("sample.mode", 1.0),
            ("sample.loop", 0.0),
            ("sample.tune", 0.0),
            ("sample.fine", 0.0),
            ("sample.keytrack", 1.0),
            ("amp.attack", 0.001),
            ("amp.decay", 0.3),
            ("amp.sustain", 1.0),
            ("amp.release", 0.08),
            ("filter.cutoff", 20_000.0),
            ("filter.resonance", 0.1),
            ("out.gain", 0.0),
            ("out.pan", 0.0),
            ("out.velocity", 0.7),
        ],
    },
    Preset {
        name: "Gate",
        params: &[("sample.mode", 0.0), ("amp.release", 0.15)],
    },
    Preset {
        name: "Looped Pad",
        params: &[
            ("sample.mode", 0.0),
            ("sample.loop", 1.0),
            ("amp.attack", 0.2),
            ("amp.release", 0.9),
            ("filter.cutoff", 6_000.0),
        ],
    },
    Preset {
        name: "Reverse",
        params: &[
            ("sample.reverse", 1.0),
            ("sample.mode", 1.0),
            ("amp.attack", 0.002),
        ],
    },
    Preset {
        name: "Ping-Pong",
        params: &[
            ("sample.mode", 0.0),
            ("sample.loop", 2.0),
            ("amp.attack", 0.05),
            ("amp.release", 0.5),
        ],
    },
    Preset {
        name: "Muffled",
        params: &[
            ("sample.mode", 1.0),
            ("filter.cutoff", 1_400.0),
            ("filter.resonance", 0.25),
            ("amp.release", 0.2),
        ],
    },
];

pub(crate) fn create() -> Box<dyn Device> {
    Box::new(Instrument::new(&DESC, Sampler::new()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LoopMode {
    Off,
    Forward,
    PingPong,
}

/// Cubic Hermite (Catmull-Rom) interpolation between `x1` and `x2`.
#[inline]
fn hermite(x0: f32, x1: f32, x2: f32, x3: f32, t: f32) -> f32 {
    let c1 = 0.5 * (x2 - x0);
    let c2 = x0 - 2.5 * x1 + 2.0 * x2 - 0.5 * x3;
    let c3 = 0.5 * (x3 - x0) + 1.5 * (x1 - x2);
    ((c3 * t + c2) * t + c1) * t + x1
}

/// Reads a frame, treating everything outside the buffer as silence and
/// wrapping inside the loop region when looping.
#[inline]
fn fetch(data: &[f32], i: isize, looping: Option<(usize, usize)>) -> f32 {
    let mut i = i;
    if let Some((ls, le)) = looping {
        let len = (le - ls) as isize;
        if i >= le as isize {
            i = ls as isize + (i - ls as isize).rem_euclid(len);
        }
    }
    if i < 0 || i as usize >= data.len() {
        0.0
    } else {
        data[i as usize]
    }
}

#[derive(Clone, Copy)]
struct SamplerVoice {
    active: bool,
    pos: f64,
    /// Source frames advanced per output sample, signed for direction.
    step: f64,
    loop_mode: LoopMode,
    loop_start: usize,
    loop_end: usize,
    /// Where a non-looping voice ends (the whole sample, or its slice).
    lo: f64,
    hi: f64,
    honors_off: bool,
    env: Adsr,
    filter_l: Svf,
    filter_r: Svf,
    gain: f32,
    tail_fade: f32,
    fade: Fade,
    key: u8,
    /// Aftertouch gain, 1.0 when nothing is pressed.
    xgain: f32,
    /// Unbent step magnitude and the pitch ratio applied to `step`.
    base_step: f64,
    applied: f32,
    /// Runtime voice ID, for per-note expression.
    id: u32,
    /// Brightness from timbre.
    tilt: Tilt,
}

impl SamplerVoice {
    fn new(sr: f32) -> SamplerVoice {
        SamplerVoice {
            active: false,
            pos: 0.0,
            step: 1.0,
            loop_mode: LoopMode::Off,
            loop_start: 0,
            loop_end: 0,
            lo: 0.0,
            hi: 0.0,
            honors_off: true,
            env: Adsr::new(sr),
            filter_l: Svf::new(),
            filter_r: Svf::new(),
            gain: 1.0,
            tail_fade: 1.0,
            fade: Fade::new(),
            key: 60,
            xgain: 1.0,
            base_step: 1.0,
            applied: 1.0,
            id: 0,
            tilt: Tilt::new(),
        }
    }

    /// Scales the playback rate by the live bend, keeping direction.
    fn retune(&mut self, ratio: f32) {
        if ratio == self.applied {
            return;
        }
        self.applied = ratio;
        self.step =
            self.step.signum() * (self.base_step * ratio as f64).min(MAX_STEP.max(self.base_step));
    }

    #[inline]
    fn tick(&mut self, sample: &SampleBuffer, filter_on: bool) -> (f32, f32) {
        let loop_region = if self.loop_mode == LoopMode::Off {
            None
        } else {
            Some((self.loop_start, self.loop_end))
        };
        let left = sample.left();
        let right = sample.right();
        let i = self.pos.floor();
        let t = (self.pos - i) as f32;
        let i = i as isize;
        let mut l = hermite(
            fetch(left, i - 1, loop_region),
            fetch(left, i, loop_region),
            fetch(left, i + 1, loop_region),
            fetch(left, i + 2, loop_region),
            t,
        );
        let mut r = hermite(
            fetch(right, i - 1, loop_region),
            fetch(right, i, loop_region),
            fetch(right, i + 1, loop_region),
            fetch(right, i + 2, loop_region),
            t,
        );

        // Advance and handle the end of the sample or loop.
        self.pos += self.step;
        match self.loop_mode {
            LoopMode::Off => {
                if self.pos >= self.hi || self.pos < self.lo {
                    self.active = false;
                }
            }
            LoopMode::Forward => {
                let (ls, le) = (self.loop_start as f64, self.loop_end as f64);
                if (self.step > 0.0 && self.pos >= le) || (self.step < 0.0 && self.pos < ls) {
                    self.pos = ls + (self.pos - ls).rem_euclid(le - ls);
                }
            }
            LoopMode::PingPong => {
                let (ls, le) = (self.loop_start as f64, self.loop_end as f64);
                if self.step > 0.0 && self.pos >= le {
                    self.pos = 2.0 * le - self.pos;
                    self.step = -self.step;
                } else if self.step < 0.0 && self.pos < ls {
                    self.pos = 2.0 * ls - self.pos;
                    self.step = -self.step;
                }
            }
        }

        // Short fade over the last few milliseconds of a non-looping sample so
        // the end never clicks.
        let mut tail = 1.0;
        if self.loop_mode == LoopMode::Off && self.active {
            let remaining = if self.step > 0.0 {
                self.hi - self.pos
            } else {
                self.pos - self.lo
            };
            tail = (remaining as f32 / self.tail_fade).clamp(0.0, 1.0);
        }

        if filter_on {
            l = self.filter_l.process(l, peel_dsp::filter::SvfMode::LowPass);
            r = self.filter_r.process(r, peel_dsp::filter::SvfMode::LowPass);
        }
        (l, r) = self.tilt.tick(l, r);
        let env = self.env.tick();
        let g = env * self.gain * tail * self.fade.tick() * self.xgain;
        if self.env.is_idle() || self.fade.is_done() {
            self.active = false;
        }
        // Zero sustain with a decayed envelope also ends the voice.
        if self.env.stage() == Stage::Sustain && self.env.level() < 1.0e-4 {
            self.active = false;
        }
        (l * g, r * g)
    }
}

impl PoolVoice for SamplerVoice {
    fn is_active(&self) -> bool {
        self.active
    }
    fn level(&self) -> f32 {
        self.env.level()
    }
    fn fade_out(&mut self, sample_rate: f32) {
        self.fade.start(sample_rate, STEAL_FADE_MS);
    }
    fn kill(&mut self) {
        self.active = false;
        self.env.reset();
    }
}

pub(crate) struct Sampler {
    expr: Expression,
    sr: f32,
    ramp_k: f32,
    ctrl: usize,
    pool: Pool<SamplerVoice>,
    sample: Option<Arc<SampleBuffer>>,
    slices: Option<Slices>,
    // Unsmoothed settings.
    /// What keys play: the sample at their pitch, a slice each, or the
    /// slice whose pitch is nearest.
    key_map: KeyMap,
    /// Same-level recordings of a note take turns (zone mode).
    round_robin: bool,
    /// Each key's next turn among its round-robin recordings.
    turns: [u32; 128],
    /// The transport was playing at the last block.
    was_playing: bool,
    start: f32,
    reverse: bool,
    gate_mode: bool,
    loop_mode: LoopMode,
    tune: f32,
    fine: f32,
    keytrack: bool,
    adsr: [f32; 4],
    vel_sens: f32,
    // Smoothed settings.
    cutoff: Ramp,
    res: Ramp,
    gain: Ramp,
    pan: Ramp,
    // Control-rate values.
    filter_on: bool,
    cutoff_hz: f32,
    resonance: f32,
    out_gain: f32,
    pan_l: f32,
    pan_r: f32,
}

impl Sampler {
    pub(crate) fn new() -> Sampler {
        Sampler {
            expr: Expression::new(),
            sr: 48_000.0,
            ramp_k: 0.1,
            ctrl: 0,
            pool: Pool::new(20, 16, StealPolicy::Oldest, 48_000.0, || {
                SamplerVoice::new(48_000.0)
            }),
            sample: None,
            slices: None,
            key_map: KeyMap::Pitch,
            round_robin: false,
            turns: [0; 128],
            was_playing: false,
            start: 0.0,
            reverse: false,
            gate_mode: false,
            loop_mode: LoopMode::Off,
            tune: 0.0,
            fine: 0.0,
            keytrack: true,
            adsr: [0.001, 0.3, 1.0, 0.08],
            vel_sens: 0.7,
            cutoff: Ramp::new(20_000.0f32.ln()),
            res: Ramp::new(0.1),
            gain: Ramp::new(0.0),
            pan: Ramp::new(0.0),
            filter_on: false,
            cutoff_hz: 20_000.0,
            resonance: 0.1,
            out_gain: 1.0,
            pan_l: 1.0,
            pan_r: 1.0,
        }
    }

    fn apply_envelopes(&mut self) {
        let a = self.adsr;
        for v in &mut self.pool.voices {
            v.env.set(a[0], a[1], a[2], a[3], false);
        }
    }

    fn derive(&mut self) {
        self.cutoff_hz = self.cutoff.get().exp();
        self.resonance = self.res.get();
        self.filter_on = self.cutoff_hz < 19_500.0;
        self.out_gain = db_to_gain(self.gain.get());
        (self.pan_l, self.pan_r) = pan_gains(self.pan.get());
        if self.filter_on {
            let (c, r, sr) = (self.cutoff_hz, self.resonance, self.sr);
            for v in self.pool.voices.iter_mut().filter(|v| v.active) {
                v.filter_l.set(c, r, sr);
                v.filter_r.copy_coeffs(&v.filter_l);
            }
        }
    }

    fn control(&mut self) {
        let k = self.ramp_k;
        self.cutoff.tick(k);
        self.res.tick(k);
        self.gain.tick(k);
        self.pan.tick(k);
        self.derive();
        self.expr.tick();
        let ex = &self.expr;
        for v in self.pool.voices.iter_mut().filter(|v| v.active) {
            let x = ex.voice(v.id, v.key);
            v.xgain = x.gain();
            v.retune(x.ratio);
            v.tilt.set(&x);
        }
        self.pool.sync();
    }
}

impl Synth for Sampler {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sr = sample_rate;
        self.ramp_k = ramp_coef(sample_rate);
        self.pool = Pool::new(20, 16, StealPolicy::Oldest, sample_rate, || {
            SamplerVoice::new(sample_rate)
        });
        self.ctrl = 0;
        self.apply_envelopes();
    }

    fn reset(&mut self) {
        self.pool.kill_all();
        self.ctrl = 0;
        self.turns = [0; 128];
    }

    fn param_changed(&mut self, id: ParamId, v: f32, imm: bool) {
        match id {
            START => self.start = v,
            REVERSE => self.reverse = v >= 0.5,
            MODE => self.gate_mode = v < 0.5,
            LOOP => {
                self.loop_mode = match v as usize {
                    0 => LoopMode::Off,
                    1 => LoopMode::Forward,
                    _ => LoopMode::PingPong,
                }
            }
            TUNE => self.tune = v,
            FINE => self.fine = v,
            KEYTRACK => self.keytrack = v >= 0.5,
            ROUND_ROBIN => self.round_robin = v >= 0.5,
            SLICE => {
                self.key_map = match v.round() as i32 {
                    1 => KeyMap::Slices,
                    2 => KeyMap::Zones,
                    _ => KeyMap::Pitch,
                }
            }
            ATTACK => {
                self.adsr[0] = v;
                self.apply_envelopes();
            }
            DECAY => {
                self.adsr[1] = v;
                self.apply_envelopes();
            }
            SUSTAIN => {
                self.adsr[2] = v;
                self.apply_envelopes();
            }
            RELEASE => {
                self.adsr[3] = v;
                self.apply_envelopes();
            }
            CUTOFF => self.cutoff.set(v.ln(), imm),
            RESONANCE => self.res.set(v, imm),
            GAIN => self.gain.set(v, imm),
            PAN => self.pan.set(v, imm),
            VELOCITY => self.vel_sens = v,
            _ => {}
        }
        if imm {
            self.derive();
        }
    }

    fn note_on(&mut self, key: u8, velocity: f32, id: u32) {
        let slot = self.pool.begin(key, id);
        let Some(sample) = self.sample.as_deref() else {
            self.pool.voices[slot].active = false;
            return;
        };
        let frames = sample.frames();
        if frames < 2 || sample.sample_rate <= 0.0 {
            self.pool.voices[slot].active = false;
            return;
        }
        // Slices: the key picks a slice, played at the sample's pitch.
        // Zones: the slice whose pitch is nearest the key, retuned to it.
        let slice = |s: &Slice| (s.end > s.start + 1 && s.end <= frames).then_some(*s);
        let picked = match self.key_map {
            KeyMap::Pitch => None,
            KeyMap::Slices => {
                let i = key.checked_sub(SLICE_BASE_KEY).map(usize::from);
                i.and_then(|i| self.slices.as_deref()?.get(i))
                    .and_then(slice)
            }
            KeyMap::Zones => {
                let all = self.slices.as_deref().unwrap_or_default();
                let pitched = || {
                    all.iter()
                        .filter_map(slice)
                        .filter_map(|s| Some((s, s.pitch.filter(|p| p.is_finite())?)))
                };
                let nearest = pitched()
                    .min_by(|(_, a), (_, b)| {
                        let (da, db) = ((key as f32 - a).abs(), (key as f32 - b).abs());
                        da.total_cmp(&db).then(a.total_cmp(b))
                    })
                    .map(|(_, p)| p);
                // Slices on the nearest note are velocity layers, quietest
                // first: the velocity picks one (no allocation here).
                let rr = self.round_robin;
                let turn = self.turns[usize::from(key.min(127))];
                nearest.and_then(|note| {
                    let layer = |p: f32| (p - note).abs() <= LAYER_SEMITONES;
                    // Ties (same level) go by place in the list, so every
                    // rank exists.
                    let layers = || {
                        pitched()
                            .enumerate()
                            .filter(move |&(_, (_, p))| layer(p))
                            .map(|(i, (s, _))| (i, s))
                    };
                    let rank_of = |i: usize, s: &Slice| {
                        layers()
                            .filter(|&(j, o)| o.level < s.level || (o.level == s.level && j < i))
                            .count()
                    };
                    let by_rank = |r: usize| layers().find(|&(i, s)| rank_of(i, &s) == r);
                    let n = layers().count();
                    // Round robin: a step of more than 3 dB from the next
                    // quieter recording starts a new velocity layer.
                    let gap = |r: usize| {
                        rr && r > 0
                            && match (by_rank(r - 1), by_rank(r)) {
                                (Some((_, a)), Some((_, b))) => {
                                    b.level > a.level.max(1e-9) * ROUND_ROBIN_RATIO
                                }
                                _ => true,
                            }
                    };
                    let starts = |r: usize| r == 0 || !rr || gap(r);
                    let groups = (0..n).filter(|&r| starts(r)).count();
                    let g = ((velocity.clamp(0.0, 1.0) * groups as f32) as usize).min(groups - 1);
                    let first = (0..n).filter(|&r| starts(r)).nth(g)?;
                    let size = (first + 1..n).take_while(|&r| !starts(r)).count() + 1;
                    let pick = first + turn as usize % size;
                    by_rank(pick).map(|(_, s)| s)
                })
            }
        };
        if self.key_map != KeyMap::Pitch && picked.is_none() {
            self.pool.voices[slot].active = false;
            return;
        }
        if self.key_map == KeyMap::Zones && self.round_robin {
            let t = &mut self.turns[usize::from(key.min(127))];
            *t = t.wrapping_add(1);
        }
        let bounds = picked.map_or((0, frames), |s| (s.start, s.end));
        let root = match (self.key_map, picked.and_then(|s| s.pitch)) {
            (KeyMap::Zones, Some(p)) => p,
            _ => sample.root_key as f32,
        };
        let semis = self.tune
            + self.fine * 0.01
            + if self.keytrack && self.key_map != KeyMap::Slices {
                key as f32 - root
            } else {
                0.0
            };
        let ratio = st_ratio(semis) as f64 * sample.sample_rate as f64 / self.sr as f64;
        if !ratio.is_finite() || ratio <= 0.0 {
            self.pool.voices[slot].active = false;
            return;
        }
        let (ls, le) = match sample.loop_range {
            _ if picked.is_some() => bounds,
            Some((a, b)) if b > a + 1 && b <= frames => (a, b),
            _ => (0, frames),
        };
        let (lo, hi) = (bounds.0 as f64, bounds.1 as f64);
        let offset = (self.start as f64 * (hi - lo)).min(hi - lo - 2.0);
        let vel = vel_gain(velocity, self.vel_sens) * 0.9;
        let loop_mode = self.loop_mode;
        let reverse = self.reverse;
        let honors_off = self.gate_mode || loop_mode != LoopMode::Off;
        let (c, r, sr, adsr) = (self.cutoff_hz, self.resonance, self.sr, self.adsr);
        let x = self.expr.voice(id, key);
        let (bend_ratio, xgain) = (x.ratio, x.gain());
        let v = &mut self.pool.voices[slot];
        v.active = true;
        v.key = key;
        v.id = id;
        v.xgain = xgain;
        v.tilt.prepare(sr);
        v.tilt.reset();
        v.tilt.set(&x);
        v.base_step = ratio;
        v.applied = 1.0;
        v.step = if reverse { -ratio } else { ratio };
        v.retune(bend_ratio);
        v.pos = if reverse {
            hi - 1.0 - offset
        } else {
            lo + offset
        };
        v.lo = lo;
        v.hi = hi;
        v.loop_mode = loop_mode;
        v.loop_start = ls;
        v.loop_end = le;
        v.honors_off = honors_off;
        v.tail_fade = (0.003 * sample.sample_rate).max(2.0);
        v.gain = vel;
        v.filter_l.set(c, r, sr);
        v.filter_r.copy_coeffs(&v.filter_l);
        v.filter_l.reset();
        v.filter_r.reset();
        v.env.reset();
        v.env.set(adsr[0], adsr[1], adsr[2], adsr[3], false);
        v.env.note_on();
        v.fade.reset();
    }

    fn note_off(&mut self, _key: u8, _velocity: f32, id: u32) {
        let mut found = [0usize; 8];
        let n = self.pool.alloc.find_held(id, &mut found);
        for &slot in &found[..n] {
            if self.pool.voices[slot].honors_off {
                self.pool.alloc.release(slot);
                self.pool.voices[slot].env.note_off();
            }
        }
    }

    fn all_notes_off(&mut self) {
        self.pool.release_all(|v| v.env.note_off());
    }

    fn all_sound_off(&mut self) {
        self.pool.kill_all();
    }

    fn render(&mut self, _ctx: &ProcessContext, left: &mut [f32], right: &mut [f32]) {
        let frames = left.len().min(right.len());
        // Move the sample out of `self` while rendering so the control code
        // can borrow `self` freely; it is put back below (no refcount change).
        let held = self.sample.take();
        let Some(sample) = held.as_deref() else {
            left[..frames].fill(0.0);
            right[..frames].fill(0.0);
            // Keep the control counter in step so behavior does not depend on
            // when a sample arrives.
            for _ in 0..frames {
                if self.ctrl == 0 {
                    self.ctrl = CTRL;
                }
                self.ctrl -= 1;
            }
            self.sample = held;
            return;
        };
        for n in 0..frames {
            if self.ctrl == 0 {
                self.control();
                self.ctrl = CTRL;
            }
            self.ctrl -= 1;
            let (mut l, mut r) = (0.0, 0.0);
            let filter_on = self.filter_on;
            for v in self.pool.voices.iter_mut().filter(|v| v.active) {
                let (a, b) = v.tick(sample, filter_on);
                l += a;
                r += b;
            }
            left[n] = l * self.out_gain * self.pan_l;
            right[n] = r * self.out_gain * self.pan_r;
        }
        self.sample = held;
    }

    fn expression(&mut self) -> &mut Expression {
        &mut self.expr
    }

    fn is_silent(&self) -> bool {
        self.pool.is_silent()
    }

    fn set_sample(&mut self, sample: Option<Arc<SampleBuffer>>) -> Option<Arc<SampleBuffer>> {
        // Voices read the old buffer, so stop them before swapping.
        self.pool.kill_all();
        std::mem::replace(&mut self.sample, sample)
    }

    fn transport(&mut self, playing: bool) {
        // Round-robin turns start over with playback, so a song plays the
        // same takes each time.
        if playing && !self.was_playing {
            self.turns = [0; 128];
        }
        self.was_playing = playing;
    }

    fn set_slices(&mut self, slices: Option<Slices>) -> Option<Slices> {
        // Sounding voices keep the bounds they started with (the buffer is
        // the same), so moving a slice edge never cuts a note; the next
        // note plays the new slice.
        std::mem::replace(&mut self.slices, slices)
    }
}
