//! Stereo / ping-pong / mono delay with tempo sync, filtered feedback and
//! tape-style time glide.
//!
//! * **Time**: free in milliseconds, or synced to the host tempo with the
//!   note value snapped to a musical division (1/32 up to two bars, straight,
//!   triplet and dotted). Left and right are independent.
//! * **Time changes** are smooth in one of two selectable ways. *Glide* slews
//!   the read position toward its target with a rate cap, so the repeats bend
//!   in pitch like a tape delay (large jumps are bounded to roughly a 0.6x to
//!   1.4x read speed). *Crossfade* keeps the pitch steady: a second read head
//!   jumps to the new time and the two are blended over 50 ms. Either way
//!   there is no click, and cubic Hermite interpolation keeps reads clean.
//! * **Feedback** is below 100%, filtered by a high-pass and a low-pass that
//!   sit in the loop (so every repeat is a little thinner and darker), and
//!   soft-limited above 0 dBFS so it cannot run away.
//! * **Ping-pong** feeds the input into the left line only and bounces each
//!   repeat to the other side: with equal times the echoes arrive left at
//!   `t`, right at `2t`, left at `3t`, ...
//! * **Mix** is an equal-power crossfade.
//! * **Type** colours the repeats. *Digital* is the clean design above.
//!   *Tape* adds wow and flutter to the read position and saturates and
//!   darkens each pass through the loop, so repeats wobble, thicken and
//!   fade into warmth. *Filter* runs the loop through a resonant band-pass
//!   whose centre sweeps slowly between about 300 Hz and 4.8 kHz, so the
//!   repeats talk. *Diffuse* passes each repeat through four all-passes,
//!   smearing echoes into a wash that sits between a delay and a reverb.

use peel_dsp::biquad::{Coeffs, FilterKind, StereoBiquad};
use peel_dsp::delay::{DelayLine, Lfo, TimeGlide, fast_sin_turns};
use peel_dsp::device::{DeviceDescriptor, DeviceKind, ProcessContext};
use peel_dsp::param::{ParamDescriptor, ParamId, Unit};
use peel_dsp::preset::Preset;
use peel_dsp::reverb::Allpass;
use peel_dsp::util::{Smoothed, sanitize};

use crate::common::{
    Fx, ParamStore, RAMP_SECONDS, SilenceTracker, equal_power, impl_device, refresh_all,
    snap_beats, soft_limit,
};

pub const ID_SYNC: ParamId = 0;
pub const ID_TIME_L: ParamId = 1;
pub const ID_TIME_R: ParamId = 2;
pub const ID_BEATS_L: ParamId = 3;
pub const ID_BEATS_R: ParamId = 4;
pub const ID_MODE: ParamId = 5;
pub const ID_FEEDBACK: ParamId = 6;
pub const ID_FB_HP: ParamId = 7;
pub const ID_FB_LP: ParamId = 8;
pub const ID_MIX: ParamId = 9;
pub const ID_MOD_RATE: ParamId = 10;
pub const ID_MOD_DEPTH: ParamId = 11;
pub const ID_TIME_CHANGE: ParamId = 12;
pub const ID_TYPE: ParamId = 13;

pub const TYPES: &[&str] = &["Digital", "Tape", "Filter", "Diffuse"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Digital,
    Tape,
    Filter,
    Diffuse,
}

impl Kind {
    fn from_value(v: f32) -> Kind {
        match v.round() as i32 {
            1 => Kind::Tape,
            2 => Kind::Filter,
            3 => Kind::Diffuse,
            _ => Kind::Digital,
        }
    }
}

/// Tape wow and flutter: rates in hertz and peak excursions in seconds.
const WOW_HZ: f32 = 0.55;
const WOW_SECONDS: f32 = 0.0006;
const FLUTTER_HZ: f32 = 6.3;
const FLUTTER_SECONDS: f32 = 0.00008;
/// Tape loop saturation drive and head-loss low-pass.
const TAPE_DRIVE: f32 = 1.6;
const TAPE_LP_HZ: f32 = 6_500.0;
/// Filter sweep: rate, centre, range in octaves either side, and Q.
const SWEEP_HZ: f32 = 0.18;
const SWEEP_CENTRE_HZ: f32 = 1_200.0;
const SWEEP_OCTAVES: f32 = 2.0;
const SWEEP_Q: f32 = 2.5;
/// Samples between filter coefficient updates.
const SWEEP_CONTROL: u32 = 16;
/// Diffuse all-pass lengths (milliseconds, left and right) and gain.
const DIFFUSE_MS: [[f32; 4]; 2] = [[3.1, 5.3, 8.9, 13.7], [3.7, 5.9, 9.7, 14.9]];
const DIFFUSE_GAIN: f32 = 0.62;

/// Topology-preserving state-variable band-pass, normalised to unity gain
/// at its centre.
#[derive(Clone, Copy, Default)]
struct Svf {
    g: f32,
    k: f32,
    ic1: f32,
    ic2: f32,
}

impl Svf {
    fn tune(&mut self, sample_rate: f32, hz: f32, q: f32) {
        let hz = hz.clamp(20.0, sample_rate * 0.45);
        self.g = (std::f32::consts::PI * hz / sample_rate).tan();
        self.k = 1.0 / q;
    }

    fn reset(&mut self) {
        self.ic1 = 0.0;
        self.ic2 = 0.0;
    }

    #[inline]
    fn band(&mut self, x: f32) -> f32 {
        let (g, k) = (self.g, self.k);
        let a1 = 1.0 / (1.0 + g * (g + k));
        let v3 = x - self.ic2;
        let v1 = a1 * self.ic1 + g * a1 * v3;
        let v2 = self.ic2 + g * v1;
        self.ic1 = sanitize(2.0 * v1 - self.ic1);
        self.ic2 = sanitize(2.0 * v2 - self.ic2);
        v1 * k
    }
}

pub const MODE_STEREO: u32 = 0;
pub const MODE_PING_PONG: u32 = 1;
pub const MODE_MONO: u32 = 2;

const MODES: &[&str] = &["Stereo", "Ping-Pong", "Mono"];
const TIME_CHANGE: &[&str] = &["Glide", "Crossfade"];

pub const TIME_GLIDE: u32 = 0;
pub const TIME_CROSSFADE: u32 = 1;

/// Length of a crossfade between read heads, in seconds.
const CROSSFADE_SECONDS: f32 = 0.05;

/// Longest delay in seconds. Synced times beyond it are clamped.
const MAX_SECONDS: f32 = 4.0;
/// Peak modulation excursion at full depth, in seconds.
const MOD_SECONDS: f32 = 0.003;

static PARAMS: [ParamDescriptor; 14] = [
    ParamDescriptor::choice(ID_TYPE, "type", "Type", "Time", TYPES, 0),
    ParamDescriptor::choice(ID_MODE, "mode", "Mode", "Time", MODES, 0),
    ParamDescriptor::toggle(ID_SYNC, "sync", "Sync", "Time", true),
    ParamDescriptor::log(
        ID_TIME_L,
        "time.left",
        "Left",
        "Time",
        1.0,
        2_000.0,
        375.0,
        Unit::Milliseconds,
    ),
    ParamDescriptor::log(
        ID_TIME_R,
        "time.right",
        "Right",
        "Time",
        1.0,
        2_000.0,
        375.0,
        Unit::Milliseconds,
    ),
    ParamDescriptor::log(
        ID_BEATS_L,
        "beats.left",
        "Left Note",
        "Time",
        0.125,
        8.0,
        0.5,
        Unit::Beats,
    ),
    ParamDescriptor::log(
        ID_BEATS_R,
        "beats.right",
        "Right Note",
        "Time",
        0.125,
        8.0,
        0.5,
        Unit::Beats,
    ),
    ParamDescriptor::choice(
        ID_TIME_CHANGE,
        "time_change",
        "Time Change",
        "Time",
        TIME_CHANGE,
        0,
    ),
    ParamDescriptor::linear(
        ID_FEEDBACK,
        "feedback",
        "Amount",
        "Feedback",
        0.0,
        0.95,
        0.4,
        Unit::Percent,
    ),
    ParamDescriptor::log(
        ID_FB_HP,
        "feedback.hp",
        "High-pass",
        "Feedback",
        20.0,
        2_000.0,
        80.0,
        Unit::Hertz,
    ),
    ParamDescriptor::log(
        ID_FB_LP,
        "feedback.lp",
        "Low-pass",
        "Feedback",
        500.0,
        20_000.0,
        8_000.0,
        Unit::Hertz,
    ),
    ParamDescriptor::log(
        ID_MOD_RATE,
        "mod.rate",
        "Rate",
        "Modulation",
        0.05,
        5.0,
        0.5,
        Unit::Hertz,
    ),
    ParamDescriptor::linear(
        ID_MOD_DEPTH,
        "mod.depth",
        "Depth",
        "Modulation",
        0.0,
        1.0,
        0.0,
        Unit::Percent,
    ),
    ParamDescriptor::linear(ID_MIX, "mix", "Mix", "Output", 0.0, 1.0, 0.3, Unit::Percent),
];

pub static DESCRIPTOR: DeviceDescriptor = DeviceDescriptor {
    type_id: "peel.fx.delay",
    name: "Delay",
    description: "Stereo and ping-pong delay with tempo sync and filtered feedback",
    category: "Delay",
    kind: DeviceKind::Effect,
    version: 1,
    params: &PARAMS,
};

pub static PRESETS: [Preset; 11] = [
    Preset {
        name: "Eighth Note",
        params: &[],
    },
    Preset {
        name: "Dotted Ping-Pong",
        params: &[
            ("mode", 1.0),
            ("beats.left", 0.75),
            ("beats.right", 0.75),
            ("feedback", 0.5),
            ("feedback.hp", 150.0),
            ("feedback.lp", 6_000.0),
            ("mix", 0.28),
        ],
    },
    Preset {
        name: "Slapback",
        params: &[
            ("sync", 0.0),
            ("time.left", 95.0),
            ("time.right", 110.0),
            ("feedback", 0.1),
            ("feedback.lp", 5_000.0),
            ("mix", 0.22),
        ],
    },
    Preset {
        name: "Tape Echo",
        params: &[
            ("sync", 0.0),
            ("time.left", 340.0),
            ("time.right", 340.0),
            ("feedback", 0.55),
            ("feedback.hp", 200.0),
            ("feedback.lp", 3_200.0),
            ("mod.depth", 0.35),
            ("mod.rate", 0.35),
            ("mix", 0.3),
        ],
    },
    Preset {
        name: "Wide Quarter",
        params: &[
            ("beats.left", 1.0),
            ("beats.right", 0.75),
            ("feedback", 0.35),
            ("mix", 0.25),
        ],
    },
    Preset {
        name: "Long Ambient",
        params: &[
            ("mode", 1.0),
            ("beats.left", 2.0),
            ("beats.right", 1.5),
            ("feedback", 0.75),
            ("feedback.hp", 300.0),
            ("feedback.lp", 4_000.0),
            ("mod.depth", 0.2),
            ("mix", 0.35),
        ],
    },
    Preset {
        name: "Worn Echo",
        params: &[
            ("mode", 2.0),
            ("beats.left", 0.75),
            ("beats.right", 0.75),
            ("feedback", 0.35),
            ("feedback.hp", 250.0),
            ("feedback.lp", 2_500.0),
            ("mod.rate", 0.4),
            ("mod.depth", 0.35),
            ("mix", 0.22),
        ],
    },
    Preset {
        name: "Half Note Wash",
        params: &[
            ("mode", 1.0),
            ("beats.left", 2.0),
            ("beats.right", 1.5),
            ("feedback", 0.55),
            ("feedback.hp", 300.0),
            ("feedback.lp", 4_500.0),
            ("mod.rate", 0.2),
            ("mod.depth", 0.2),
            ("mix", 0.25),
        ],
    },
    Preset {
        name: "Warm Tape Echo",
        params: &[
            ("type", 1.0),
            ("beats.left", 0.75),
            ("beats.right", 0.75),
            ("feedback", 0.5),
            ("feedback.hp", 150.0),
            ("feedback.lp", 5_000.0),
            ("mix", 0.28),
        ],
    },
    Preset {
        name: "Talking Filter",
        params: &[
            ("type", 2.0),
            ("mode", 1.0),
            ("beats.left", 0.5),
            ("beats.right", 0.5),
            ("feedback", 0.6),
            ("mix", 0.3),
        ],
    },
    Preset {
        name: "Diffuse Cloud",
        params: &[
            ("type", 3.0),
            ("beats.left", 0.75),
            ("beats.right", 1.0),
            ("feedback", 0.65),
            ("feedback.hp", 200.0),
            ("feedback.lp", 6_000.0),
            ("mix", 0.3),
        ],
    },
];

/// Two read positions with a blend between them, for pitch-stable time
/// changes. `a` is the audible head; when the wanted time differs, `b` jumps
/// to it and the output fades from `a` to `b`, after which `b` becomes `a`.
#[derive(Clone, Copy, Debug)]
struct CrossfadeTap {
    a: f32,
    b: f32,
    blend: f32,
    fading: bool,
}

impl CrossfadeTap {
    fn new(time: f32) -> CrossfadeTap {
        CrossfadeTap {
            a: time,
            b: time,
            blend: 0.0,
            fading: false,
        }
    }

    fn set_immediate(&mut self, time: f32) {
        *self = CrossfadeTap::new(time);
    }

    /// Advances one sample toward `target`; returns `(a, b, blend)`.
    #[inline]
    fn advance(&mut self, target: f32, step: f32) -> (f32, f32, f32) {
        if !self.fading && (target - self.a).abs() > 0.25 {
            self.b = target;
            self.blend = 0.0;
            self.fading = true;
        }
        if self.fading {
            self.blend += step;
            if self.blend >= 1.0 {
                self.a = self.b;
                self.blend = 0.0;
                self.fading = false;
            }
        }
        (self.a, self.b, if self.fading { self.blend } else { 0.0 })
    }
}

/// Delay effect. See the module docs.
pub struct Delay {
    store: ParamStore,
    sample_rate: f32,
    lines: [DelayLine; 2],
    glide: [TimeGlide; 2],
    fade: [CrossfadeTap; 2],
    fade_step: f32,
    crossfade: bool,
    hp: StereoBiquad,
    lp: StereoBiquad,
    feedback: Smoothed,
    dry: Smoothed,
    wet: Smoothed,
    lfo: [Lfo; 2],
    mod_samples: f32,
    max_delay: f32,
    fresh: bool,
    spb: f32,
    silence: SilenceTracker,
    kind: Kind,
    /// Tape wow and flutter phases (turns) and per-sample increments.
    wow: [f32; 2],
    wow_inc: [f32; 2],
    tape_lp: [f32; 2],
    tape_lp_a: f32,
    sweep: [Svf; 2],
    sweep_phase: f32,
    sweep_inc: f32,
    sweep_ctrl: u32,
    diffuse: [[Allpass; 4]; 2],
}

impl Default for Delay {
    fn default() -> Self {
        Delay::new()
    }
}

fn make_diffusers(sample_rate: f32) -> [[Allpass; 4]; 2] {
    std::array::from_fn(|ch| {
        std::array::from_fn(|k| {
            Allpass::new(
                (DIFFUSE_MS[ch][k] * 0.001 * sample_rate).round().max(2.0) as usize,
                DIFFUSE_GAIN,
            )
        })
    })
}

/// Extra read margin Tape needs for its wow and flutter, in seconds.
const TAPE_MARGIN_SECONDS: f32 = WOW_SECONDS + FLUTTER_SECONDS;

impl Delay {
    pub fn new() -> Delay {
        let mut d = Delay {
            store: ParamStore::new(&DESCRIPTOR),
            sample_rate: 48_000.0,
            lines: [DelayLine::new(16), DelayLine::new(16)],
            glide: [TimeGlide::new(0.0); 2],
            fade: [CrossfadeTap::new(0.0); 2],
            fade_step: 0.0,
            crossfade: false,
            hp: StereoBiquad::default(),
            lp: StereoBiquad::default(),
            feedback: Smoothed::new(0.0),
            dry: Smoothed::new(1.0),
            wet: Smoothed::new(0.0),
            // Quarter-cycle offset between channels for a gentle stereo wobble.
            lfo: [Lfo::new(0.0), Lfo::new(0.25)],
            mod_samples: 0.0,
            max_delay: 0.0,
            fresh: true,
            spb: 24_000.0,
            silence: SilenceTracker::default(),
            kind: Kind::Digital,
            wow: [0.0, 0.37],
            wow_inc: [0.0; 2],
            tape_lp: [0.0; 2],
            tape_lp_a: 0.0,
            sweep: [Svf::default(); 2],
            sweep_phase: 0.0,
            sweep_inc: 0.0,
            sweep_ctrl: 0,
            diffuse: make_diffusers(48_000.0),
        };
        Fx::setup(&mut d, 48_000.0, 512);
        d
    }

    /// Target delay in samples for a channel at the given tempo.
    fn target_samples(&self, channel: usize, spb: f32) -> f32 {
        let s = &self.store;
        let samples = if s.get(ID_SYNC) >= 0.5 {
            let id = if channel == 0 { ID_BEATS_L } else { ID_BEATS_R };
            snap_beats(s.get(id)) * spb
        } else {
            let id = if channel == 0 { ID_TIME_L } else { ID_TIME_R };
            s.get(id) * 0.001 * self.sample_rate
        };
        let extra = if self.kind == Kind::Tape {
            TAPE_MARGIN_SECONDS * self.sample_rate
        } else {
            0.0
        };
        let margin = self.mod_samples + extra + 4.0;
        let samples = samples.clamp(
            2.0 + self.mod_samples + extra,
            (self.max_delay - margin).max(8.0),
        );
        // With no modulation a whole-sample time reads the line exactly. A
        // fractional read low-passes the signal a little, and in the feedback
        // loop that darkens every repeat (about 0.7 dB per repeat at 10 kHz),
        // while the timing error is at most half a sample.
        if self.mod_samples <= 0.0 && extra <= 0.0 {
            samples.round()
        } else {
            samples
        }
    }

    /// Reads channel `ch`'s line at its current time plus `modulation`.
    #[inline]
    fn read_tap(&mut self, ch: usize, modulation: f32) -> f32 {
        if self.crossfade {
            let target = self.glide[ch].target();
            let (a, b, blend) = self.fade[ch].advance(target, self.fade_step);
            let line = &self.lines[ch];
            let first = line.read_hermite(a + modulation);
            if blend > 0.0 {
                first + (line.read_hermite(b + modulation) - first) * blend
            } else {
                first
            }
        } else {
            let t = self.glide[ch].next();
            self.lines[ch].read_hermite(t + modulation)
        }
    }

    fn retarget(&mut self, spb: f32) {
        self.spb = spb;
        let mode = self.store.get(ID_MODE) as u32;
        let left = self.target_samples(0, spb);
        let right = if mode == MODE_MONO {
            left
        } else {
            self.target_samples(1, spb)
        };
        self.glide[0].set_target(left);
        self.glide[1].set_target(right);
        if self.fresh {
            self.glide[0].set_immediate(left);
            self.glide[1].set_immediate(right);
            self.fade[0].set_immediate(left);
            self.fade[1].set_immediate(right);
            self.fresh = false;
        }
    }

    fn update_filters(&mut self) {
        let sr = self.sample_rate;
        let hp = self.store.get(ID_FB_HP);
        let lp = self.store.get(ID_FB_LP);
        let q = std::f32::consts::FRAC_1_SQRT_2;
        self.hp.set_target(if hp <= 20.5 {
            Coeffs::IDENTITY
        } else {
            Coeffs::design(FilterKind::HighPass, sr, hp, q, 0.0)
        });
        self.lp.set_target(if lp >= 19_500.0 {
            Coeffs::IDENTITY
        } else {
            Coeffs::design(FilterKind::LowPass, sr, lp, q, 0.0)
        });
    }

    fn update_mix(&mut self) {
        let (d, w) = equal_power(self.store.get(ID_MIX));
        self.dry.set_target(d);
        self.wet.set_target(w);
    }

    fn reset_colour(&mut self) {
        self.tape_lp = [0.0; 2];
        for f in &mut self.sweep {
            f.reset();
        }
        self.sweep_ctrl = 0;
        for chain in &mut self.diffuse {
            for a in chain {
                a.clear();
            }
        }
    }

    /// Tape wow and flutter offset in samples for channel `ch`; advances
    /// the shared phases once per sample when `ch` is 0.
    #[inline]
    fn tape_wobble(&mut self, ch: usize) -> f32 {
        if ch == 0 {
            for k in 0..2 {
                self.wow[k] += self.wow_inc[k];
                self.wow[k] -= self.wow[k].floor();
            }
        }
        // The right channel reads the wow a little later, for width.
        let off = ch as f32 * 0.13;
        let sr = self.sample_rate;
        WOW_SECONDS * sr * fast_sin_turns(self.wow[0] + off)
            + FLUTTER_SECONDS * sr * fast_sin_turns(self.wow[1] + off)
    }

    /// Colours what goes back into the lines, per the delay type.
    #[inline]
    fn colour(&mut self, w_l: f32, w_r: f32) -> (f32, f32) {
        match self.kind {
            Kind::Digital => (w_l, w_r),
            Kind::Tape => {
                let a = self.tape_lp_a;
                let sat = |x: f32| (x * TAPE_DRIVE).tanh() / TAPE_DRIVE;
                let mut out = [sat(w_l), sat(w_r)];
                for (o, z) in out.iter_mut().zip(&mut self.tape_lp) {
                    *z = sanitize((1.0 - a) * *o + a * *z);
                    *o = *z;
                }
                (out[0], out[1])
            }
            Kind::Filter => {
                if self.sweep_ctrl == 0 {
                    self.sweep_phase += self.sweep_inc * SWEEP_CONTROL as f32;
                    self.sweep_phase -= self.sweep_phase.floor();
                    let sr = self.sample_rate;
                    for (ch, f) in self.sweep.iter_mut().enumerate() {
                        let s = fast_sin_turns(self.sweep_phase + ch as f32 * 0.25);
                        let hz = SWEEP_CENTRE_HZ * 2f32.powf(SWEEP_OCTAVES * s);
                        f.tune(sr, hz, SWEEP_Q);
                    }
                    self.sweep_ctrl = SWEEP_CONTROL;
                }
                self.sweep_ctrl -= 1;
                (self.sweep[0].band(w_l), self.sweep[1].band(w_r))
            }
            Kind::Diffuse => {
                let (mut a, mut b) = (w_l, w_r);
                for k in 0..4 {
                    a = self.diffuse[0][k].process(a);
                    b = self.diffuse[1][k].process(b);
                }
                (a, b)
            }
        }
    }

    fn tail_samples(&self) -> f32 {
        let fb = self.store.get(ID_FEEDBACK);
        let t = self.glide[0].target().max(self.glide[1].target()) + self.mod_samples;
        let repeats = if fb < 1e-3 {
            1.0
        } else {
            (1e-3f32.ln() / fb.ln()).ceil().clamp(1.0, 400.0)
        };
        // Ping-pong passes through both lines per cycle but each pass is one
        // feedback factor, so the same count applies.
        t * (repeats + 1.0)
    }
}

impl Fx for Delay {
    fn store(&self) -> &ParamStore {
        &self.store
    }

    fn store_mut(&mut self) -> &mut ParamStore {
        &mut self.store
    }

    fn setup(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate.max(8_000.0);
        let sr = self.sample_rate;
        let max = (MAX_SECONDS * sr) as usize + 8;
        self.lines = [DelayLine::new(max), DelayLine::new(max)];
        self.max_delay = max as f32;
        for g in &mut self.glide {
            g.configure(sr, 0.12, 0.4);
        }
        self.fade_step = 1.0 / (CROSSFADE_SECONDS * sr);
        self.wow_inc = [WOW_HZ / sr, FLUTTER_HZ / sr];
        self.tape_lp_a = (-std::f32::consts::TAU * TAPE_LP_HZ / sr).exp();
        self.sweep_inc = SWEEP_HZ / sr;
        self.diffuse = make_diffusers(sr);
        for l in &mut self.lfo {
            l.set_rate(self.store.get(ID_MOD_RATE), sr);
        }
        self.hp.set_ramp_time(sr, 0.01);
        self.lp.set_ramp_time(sr, 0.01);
        for s in [&mut self.feedback, &mut self.dry, &mut self.wet] {
            s.set_ramp(sr, RAMP_SECONDS);
        }
        refresh_all(self);
        for f in [&mut self.hp, &mut self.lp] {
            let t = f.target();
            f.set_immediate(t);
        }
        for s in [&mut self.feedback, &mut self.dry, &mut self.wet] {
            let t = s.target();
            s.set_immediate(t);
        }
        self.clear();
    }

    fn param_changed(&mut self, id: ParamId, value: f32) {
        match id {
            ID_FEEDBACK => self.feedback.set_target(value),
            ID_FB_HP | ID_FB_LP => self.update_filters(),
            ID_MIX => self.update_mix(),
            ID_MOD_RATE => {
                for l in &mut self.lfo {
                    l.set_rate(value, self.sample_rate);
                }
            }
            ID_MOD_DEPTH => {
                self.mod_samples = value * MOD_SECONDS * self.sample_rate;
                let spb = self.spb;
                self.retarget(spb);
            }
            ID_TIME_CHANGE => {
                let crossfade = value as u32 == TIME_CROSSFADE;
                if crossfade != self.crossfade {
                    // Hand the current read position to the other scheme.
                    for ch in 0..2 {
                        if crossfade {
                            let t = self.glide[ch].current();
                            self.fade[ch].set_immediate(t);
                        } else {
                            let t = self.fade[ch].a;
                            let target = self.glide[ch].target();
                            self.glide[ch].set_immediate(t);
                            self.glide[ch].set_target(target);
                        }
                    }
                    self.crossfade = crossfade;
                }
            }
            ID_TYPE => {
                let kind = Kind::from_value(value);
                if kind != self.kind {
                    self.kind = kind;
                    self.reset_colour();
                    let spb = self.spb;
                    self.retarget(spb);
                }
            }
            ID_SYNC | ID_TIME_L | ID_TIME_R | ID_BEATS_L | ID_BEATS_R | ID_MODE => {
                let spb = self.spb;
                self.retarget(spb);
            }
            _ => {}
        }
    }

    fn clear(&mut self) {
        for l in &mut self.lines {
            l.clear();
        }
        self.hp.reset();
        self.lp.reset();
        self.reset_colour();
        self.fresh = true;
        self.silence.reset();
    }

    fn render(&mut self, ctx: &ProcessContext, left: &mut [f32], right: &mut [f32]) {
        self.silence.feed(left, right);
        self.retarget(ctx.samples_per_beat());
        let mode = self.store.get(ID_MODE) as u32;
        let mod_on = self.mod_samples > 0.0;

        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let (in_l, in_r) = (*l, *r);
            let (mut m_l, mut m_r) = if mod_on {
                (
                    self.lfo[0].next_sine() * self.mod_samples,
                    self.lfo[1].next_sine() * self.mod_samples,
                )
            } else {
                (0.0, 0.0)
            };
            if self.kind == Kind::Tape {
                m_l += self.tape_wobble(0);
                m_r += self.tape_wobble(1);
            }
            let d_l = self.read_tap(0, m_l);
            let d_r = if mode == MODE_MONO {
                d_l
            } else {
                self.read_tap(1, m_r)
            };

            let fb = self.feedback.next();
            let (src_l, src_r) = match mode {
                MODE_PING_PONG => (d_r, d_l),
                _ => (d_l, d_r),
            };
            let (inj_l, inj_r) = match mode {
                MODE_STEREO => (in_l, in_r),
                MODE_PING_PONG => ((in_l + in_r) * 0.5, 0.0),
                _ => ((in_l + in_r) * 0.5, 0.0),
            };
            let (w_l, w_r) = (inj_l + fb * src_l, inj_r + fb * src_r);
            let (w_l, w_r) = self.hp.process(w_l, w_r);
            let (w_l, w_r) = self.lp.process(w_l, w_r);
            let (w_l, w_r) = self.colour(w_l, w_r);
            self.lines[0].push(sanitize(soft_limit(w_l)));
            self.lines[1].push(sanitize(soft_limit(w_r)));

            let dry = self.dry.next();
            let wet = self.wet.next();
            *l = in_l * dry + d_l * wet;
            *r = in_r * dry + d_r * wet;
        }
    }

    fn tail(&self) -> Option<f32> {
        Some((self.tail_samples() / self.sample_rate).min(60.0))
    }

    fn silent(&self) -> bool {
        let n = (self.tail_samples()).min(60.0 * self.sample_rate);
        self.silence.quiet_for(n as u32)
    }
}

impl_device!(Delay, DESCRIPTOR);

#[cfg(test)]
mod tests {
    use super::*;
    use peel_dsp::device::Device;

    const SR: f32 = 48_000.0;

    fn run_impulse(d: &mut Delay, n: usize) -> (Vec<f32>, Vec<f32>) {
        let mut l = vec![0.0; n];
        let mut r = vec![0.0; n];
        l[0] = 1.0;
        r[0] = 1.0;
        let ctx = ProcessContext::new(SR);
        for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            d.process(&ctx, &[], cl, cr);
        }
        (l, r)
    }

    fn free_delay(ms_l: f32, ms_r: f32, fb: f32, mode: u32) -> Delay {
        let mut d = Delay::new();
        d.set_param(ID_SYNC, 0.0);
        d.set_param(ID_TIME_L, ms_l);
        d.set_param(ID_TIME_R, ms_r);
        d.set_param(ID_FEEDBACK, fb);
        d.set_param(ID_FB_HP, 20.0);
        d.set_param(ID_FB_LP, 20_000.0);
        d.set_param(ID_MIX, 1.0);
        d.set_param(ID_MODE, mode as f32);
        d.prepare(SR, 256);
        d
    }

    fn typed(kind: Kind, fb: f32) -> Delay {
        let mut d = free_delay(100.0, 100.0, fb, MODE_STEREO);
        d.set_param(ID_TYPE, kind as i32 as f32);
        d
    }

    fn energy(x: &[f32]) -> f32 {
        x.iter().map(|v| v * v).sum()
    }

    #[test]
    fn every_type_stays_bounded_at_full_feedback() {
        for kind in [Kind::Digital, Kind::Tape, Kind::Filter, Kind::Diffuse] {
            let mut d = typed(kind, 0.98);
            let ctx = ProcessContext::new(SR);
            let mut peak = 0.0f32;
            for block in 0..2_000 {
                let mut l: Vec<f32> = (0..256)
                    .map(|i| {
                        if block < 40 {
                            ((block * 256 + i) as f32 * 0.05).sin()
                        } else {
                            0.0
                        }
                    })
                    .collect();
                let mut r = l.clone();
                d.process(&ctx, &[], &mut l, &mut r);
                assert!(l.iter().chain(&r).all(|v| v.is_finite()), "{kind:?}");
                peak = l.iter().chain(&r).fold(peak, |m, v| m.max(v.abs()));
            }
            assert!(peak < 4.0, "{kind:?} peak {peak}");
        }
    }

    #[test]
    fn tape_rounds_off_loud_repeats() {
        // A loud burst's first echo comes back lower through tape, a quiet
        // one about the same.
        let echo = |kind, amp: f32| {
            let mut d = typed(kind, 0.0);
            d.set_param(ID_FB_LP, 20_000.0);
            let n = (0.2 * SR) as usize;
            let mut l: Vec<f32> = (0..n)
                .map(|i| {
                    if i < 2_400 {
                        amp * (i as f32 * 0.03).sin()
                    } else {
                        0.0
                    }
                })
                .collect();
            let mut r = l.clone();
            let ctx = ProcessContext::new(SR);
            for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
                d.process(&ctx, &[], cl, cr);
            }
            let at = (0.1 * SR) as usize;
            l[at + 200..at + 2_200]
                .iter()
                .fold(0.0f32, |m, v| m.max(v.abs()))
        };
        let loud = echo(Kind::Tape, 1.0) / echo(Kind::Digital, 1.0);
        let quiet = echo(Kind::Tape, 0.05) / echo(Kind::Digital, 0.05);
        assert!(loud < 0.8, "loud {loud}");
        assert!(quiet > 0.9, "quiet {quiet}");
    }

    #[test]
    fn filter_repeats_lose_their_lows() {
        // A 60 Hz tone through one echo: the band-pass sits far above it.
        let echo = |kind| {
            let mut d = typed(kind, 0.0);
            d.set_param(ID_FB_HP, 20.0);
            let n = (0.3 * SR) as usize;
            let mut l: Vec<f32> = (0..n)
                .map(|i| 0.5 * (std::f32::consts::TAU * 60.0 * i as f32 / SR).sin())
                .collect();
            let mut r = l.clone();
            let ctx = ProcessContext::new(SR);
            for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
                d.process(&ctx, &[], cl, cr);
            }
            energy(&l[(0.15 * SR) as usize..])
        };
        let (filter, digital) = (echo(Kind::Filter), echo(Kind::Digital));
        assert!(filter < digital * 0.1, "filter {filter} digital {digital}");
    }

    #[test]
    fn diffuse_smears_an_echo() {
        let first_echo = |kind| {
            let mut d = typed(kind, 0.0);
            let (l, _) = run_impulse(&mut d, (0.2 * SR) as usize);
            let at = (0.1 * SR) as usize;
            let w = &l[at - 10..at + 3_000];
            (w.iter().fold(0.0f32, |m, v| m.max(v.abs())), energy(w))
        };
        let (dp, de) = first_echo(Kind::Diffuse);
        let (gp, ge) = first_echo(Kind::Digital);
        assert!(dp < gp * 0.7, "peak {dp} vs {gp}");
        assert!(de > ge * 0.5, "energy {de} vs {ge}");
    }

    #[test]
    fn echo_arrives_at_the_exact_sample() {
        let mut d = free_delay(100.0, 100.0, 0.0, MODE_STEREO);
        let (l, r) = run_impulse(&mut d, 9_000);
        let at = (0.1 * SR) as usize;
        assert!((l[at] - 1.0).abs() < 1e-4, "{}", l[at]);
        assert!((r[at] - 1.0).abs() < 1e-4);
        for (i, v) in l.iter().enumerate() {
            if i != at {
                assert!(v.abs() < 1e-4, "stray energy at {i}: {v}");
            }
        }
    }

    #[test]
    fn feedback_repeats_decay_geometrically() {
        let mut d = free_delay(50.0, 50.0, 0.5, MODE_STEREO);
        let (l, _) = run_impulse(&mut d, 20_000);
        let t = (0.05 * SR) as usize;
        assert!((l[t] - 1.0).abs() < 1e-4);
        assert!((l[2 * t] - 0.5).abs() < 1e-4);
        assert!((l[3 * t] - 0.25).abs() < 1e-4);
    }

    #[test]
    fn ping_pong_alternates_sides() {
        let mut d = free_delay(60.0, 60.0, 0.6, MODE_PING_PONG);
        let (l, r) = run_impulse(&mut d, 30_000);
        let t = (0.06 * SR) as usize;
        // Input enters the left line: first echo left, then right, then left.
        assert!(l[t].abs() > 0.4 && r[t].abs() < 1e-4);
        assert!(r[2 * t].abs() > 0.2 && l[2 * t].abs() < 1e-4);
        assert!(l[3 * t].abs() > 0.1 && r[3 * t].abs() < 1e-4);
    }

    #[test]
    fn tempo_sync_uses_samples_per_beat() {
        let mut d = Delay::new();
        d.set_param(ID_SYNC, 1.0);
        d.set_param(ID_BEATS_L, 1.0);
        d.set_param(ID_BEATS_R, 1.0);
        d.set_param(ID_FEEDBACK, 0.0);
        d.set_param(ID_FB_HP, 20.0);
        d.set_param(ID_FB_LP, 20_000.0);
        d.set_param(ID_MIX, 1.0);
        d.prepare(SR, 256);
        let mut ctx = ProcessContext::new(SR);
        ctx.tempo_bpm = 150.0;
        let spb = (SR * 60.0 / 150.0) as usize; // 19200
        let mut l = vec![0.0; 256];
        let mut r = vec![0.0; 256];
        l[0] = 1.0;
        let mut found = None;
        d.process(&ctx, &[], &mut l, &mut r);
        for block in 1..=(spb / 256 + 2) {
            let mut l = vec![0.0; 256];
            let mut r = vec![0.0; 256];
            d.process(&ctx, &[], &mut l, &mut r);
            for (i, v) in l.iter().enumerate() {
                if v.abs() > 0.5 {
                    found = Some(block * 256 + i);
                }
            }
        }
        assert_eq!(found, Some(spb));
    }

    #[test]
    fn time_change_is_smooth() {
        let mut d = free_delay(80.0, 80.0, 0.3, MODE_STEREO);
        d.set_param(ID_MIX, 0.5);
        d.prepare(SR, 256);
        let ctx = ProcessContext::new(SR);
        let mut prev = 0.0f32;
        let mut worst = 0.0f32;
        for block in 0..300 {
            let mut l: Vec<f32> = (0..256)
                .map(|i| {
                    0.5 * (std::f32::consts::TAU * 220.0 * (block * 256 + i) as f32 / SR).sin()
                })
                .collect();
            let mut r = l.clone();
            if block == 100 {
                d.set_param(ID_TIME_L, 700.0);
                d.set_param(ID_TIME_R, 40.0);
            }
            d.process(&ctx, &[], &mut l, &mut r);
            for v in l.iter().chain(r.iter()) {
                assert!(v.is_finite() && v.abs() < 4.0);
            }
            for v in l {
                worst = worst.max((v - prev).abs());
                prev = v;
            }
        }
        // A 220 Hz sine at 0.5 changes at most ~0.03 per sample; glide may
        // raise the pitch by up to 1.4x but must not jump.
        assert!(worst < 0.2, "{worst}");
    }

    /// Estimated frequency of the left output in Hz from upward zero
    /// crossings in successive windows after the time change.
    fn pitch_track(mode: u32) -> Vec<f32> {
        let mut d = free_delay(60.0, 60.0, 0.0, MODE_STEREO);
        d.set_param(ID_TIME_CHANGE, mode as f32);
        d.prepare(SR, 256);
        let ctx = ProcessContext::new(SR);
        let freq = 220.0f64;
        let mut out = Vec::new();
        for block in 0..400 {
            let mut l: Vec<f32> = (0..256)
                .map(|i| {
                    let idx = (block * 256 + i) as f64;
                    (std::f64::consts::TAU * (idx * freq / f64::from(SR)).fract()).sin() as f32
                })
                .collect();
            let mut r = l.clone();
            if block == 40 {
                d.set_param(ID_TIME_L, 400.0);
            }
            d.process(&ctx, &[], &mut l, &mut r);
            out.extend(l);
        }
        // 2400-sample windows (50 ms) starting at the change.
        out[40 * 256..]
            .chunks(2400)
            .filter(|c| c.len() == 2400)
            .map(|c| {
                let crossings = c.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
                crossings as f32 / 0.05
            })
            .collect()
    }

    #[test]
    fn glide_bends_pitch_but_crossfade_keeps_it() {
        let glide = pitch_track(TIME_GLIDE);
        let fade = pitch_track(TIME_CROSSFADE);
        let dev = |track: &[f32]| track.iter().fold(0.0f32, |m, f| m.max((f - 220.0).abs()));
        // Glide: the read head moves, so pitch is audibly off for a while.
        assert!(dev(&glide) > 30.0, "glide deviation {}", dev(&glide));
        // Crossfade: only the 50 ms blend window can disturb the count.
        assert!(
            fade[1..].iter().all(|f| (f - 220.0).abs() <= 25.0),
            "crossfade drifted: {fade:?}"
        );
    }

    #[test]
    fn crossfade_mode_lands_on_the_new_time_exactly() {
        let mut d = free_delay(100.0, 100.0, 0.0, MODE_STEREO);
        d.set_param(ID_TIME_CHANGE, TIME_CROSSFADE as f32);
        d.prepare(SR, 256);
        let ctx = ProcessContext::new(SR);
        let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
        d.process(&ctx, &[], &mut l, &mut r);
        d.set_param(ID_TIME_L, 250.0);
        d.set_param(ID_TIME_R, 250.0);
        // Let the 50 ms fade finish, then fire an impulse.
        for _ in 0..20 {
            let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
            d.process(&ctx, &[], &mut l, &mut r);
        }
        let mut found = Vec::new();
        for block in 0..60 {
            let mut l = vec![0.0; 256];
            let mut r = vec![0.0; 256];
            if block == 0 {
                l[0] = 1.0;
            }
            d.process(&ctx, &[], &mut l, &mut r);
            for (i, v) in l.iter().enumerate() {
                if v.abs() > 0.5 {
                    found.push(block * 256 + i);
                }
            }
        }
        assert_eq!(found, vec![(0.25 * SR) as usize]);
    }

    #[test]
    fn feedback_filters_darken_repeats() {
        let run = |lp: f32| {
            let mut d = free_delay(20.0, 20.0, 0.8, MODE_STEREO);
            d.set_param(ID_FB_LP, lp);
            d.prepare(SR, 256);
            let (l, _) = run_impulse(&mut d, 24_000);
            // Energy in the later repeats relative to the first.
            let t = (0.02 * SR) as usize;
            let e = |k: usize| l[k * t - 8..k * t + 8].iter().map(|v| v * v).sum::<f32>();
            e(5) / e(1)
        };
        assert!(run(1_000.0) < run(20_000.0) * 0.7);
    }

    #[test]
    fn tail_and_silence() {
        let mut d = free_delay(100.0, 100.0, 0.5, MODE_STEREO);
        let tail = d.tail_seconds().unwrap();
        assert!(tail > 0.5 && tail < 3.0, "{tail}");
        assert!(!d.is_silent() || tail > 0.0);
        let ctx = ProcessContext::new(SR);
        let mut l = vec![0.5; 256];
        let mut r = vec![0.5; 256];
        d.process(&ctx, &[], &mut l, &mut r);
        assert!(!d.is_silent());
        for _ in 0..((tail * SR) as usize / 256 + 4) {
            let mut l = vec![0.0; 256];
            let mut r = vec![0.0; 256];
            d.process(&ctx, &[], &mut l, &mut r);
        }
        assert!(d.is_silent());
    }

    #[test]
    fn repeats_keep_their_brightness_at_fractional_times() {
        // 333.37 ms is not a whole number of samples. A fractional read would
        // smear every repeat through an interpolation low-pass, so the sharp
        // click would shrink with each pass; a whole-sample read keeps it.
        let mut d = free_delay(333.37, 333.37, 0.8, MODE_STEREO);
        let (l, _) = run_impulse(&mut d, (SR * 2.0) as usize);
        let step = (0.33337 * SR).round() as usize;
        let click = |k: usize| {
            l[k * step - 2..=k * step + 2]
                .iter()
                .fold(0.0f32, |m, v| m.max(v.abs()))
        };
        let want = 0.8f32.powi(4);
        assert!(
            (click(5) / want - 1.0).abs() < 0.02,
            "repeat 5 click {} vs {want}",
            click(5)
        );
    }
}
