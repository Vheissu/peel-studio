//! `peel.fx.tune`: pitch correction for a monophonic voice or instrument.
//!
//! The detector finds the sung pitch; Tune picks the nearest note of Key and
//! Scale and moves the voice toward it with formant-keeping grains (PSOLA),
//! so a corrected vocal still sounds like the singer. Speed is how long the
//! glide to the note takes: 0 snaps at once for the hard, stepped effect,
//! longer times leave scoops and vibrato alone. Amount scales the
//! correction, and Transpose and Formant move the result as a whole.
//!
//! Humanize slows the correction the longer a note is held: quick notes
//! still land at Speed, while a held note glides at up to Speed plus
//! 400 ms, so its natural drift and vibrato survive. Vibrato adds a
//! steady vibrato of the given depth and rate on top of the corrected
//! note; it fades in over a quarter second after each note starts, as a
//! singer's would, and stops with the note.
//!
//! A note keeps its target until the voice is clearly nearer another one,
//! so a pitch that hovers between two notes does not flap. Breaths,
//! consonants and silence are left uncorrected: the correction glides back
//! to none. Each grain is corrected with the detection made at its own
//! moment in the input, not the newest one, so note changes land on time.
//! Tune has a fixed latency, which the host compensates.

use peel_dsp::delay::fast_sin_turns;
use peel_dsp::device::{DeviceDescriptor, DeviceKind, ProcessContext};
use peel_dsp::param::{ParamDescriptor, ParamId, Unit};
use peel_dsp::preset::Preset;
use peel_dsp::util::{Smoothed, sanitize};

use crate::common::{
    Fx, ParamStore, RAMP_SECONDS, SilenceTracker, equal_power, impl_device, refresh_all,
};
use crate::pitch_core::{
    Detection, Detector, FORMANT_RANGE, GrainSpec, KEYS, MIN_HZ, Psola, SCALES, in_scale,
    nearest_in_scale,
};

pub const ID_KEY: ParamId = 1;
pub const ID_SCALE: ParamId = 2;
pub const ID_SPEED: ParamId = 3;
pub const ID_AMOUNT: ParamId = 4;
pub const ID_TRANSPOSE: ParamId = 5;
pub const ID_FORMANT: ParamId = 6;
pub const ID_MIX: ParamId = 7;
pub const ID_HUMANIZE: ParamId = 8;
pub const ID_VIBRATO: ParamId = 9;
pub const ID_VIBRATO_RATE: ParamId = 10;

/// Extra glide time a fully humanized, fully held note gets.
const HUMANIZE_MS: f32 = 400.0;
/// How long a note must be held to get all of it.
const HUMANIZE_HOLD_MS: f32 = 300.0;
/// Vibrato fade-in after a note starts.
const VIBRATO_ONSET_MS: f32 = 250.0;

/// How much nearer another note must be before the target moves, in
/// semitones past the halfway point.
const HYSTERESIS: f32 = 0.15;
/// Slowest glide back to no correction when the voice stops.
const RELEASE_MS: f32 = 40.0;
/// Detections kept: comfortably more than the latency spans.
const TRACK_LEN: usize = 64;

static PARAMS: [ParamDescriptor; 10] = [
    ParamDescriptor::choice(ID_KEY, "key", "Key", "Scale", KEYS, 0),
    ParamDescriptor::choice(ID_SCALE, "scale", "Scale", "Scale", SCALES, 0),
    ParamDescriptor::power(
        ID_SPEED,
        "speed",
        "Speed",
        "Correction",
        0.0,
        400.0,
        25.0,
        Unit::Milliseconds,
        2.0,
    ),
    ParamDescriptor::linear(
        ID_AMOUNT,
        "amount",
        "Amount",
        "Correction",
        0.0,
        1.0,
        1.0,
        Unit::Percent,
    ),
    ParamDescriptor::linear(
        ID_TRANSPOSE,
        "transpose",
        "Transpose",
        "Voice",
        -12.0,
        12.0,
        0.0,
        Unit::Semitones,
    ),
    ParamDescriptor::linear(
        ID_FORMANT,
        "formant",
        "Formant",
        "Voice",
        -FORMANT_RANGE,
        FORMANT_RANGE,
        0.0,
        Unit::Semitones,
    ),
    ParamDescriptor::linear(
        ID_HUMANIZE,
        "humanize",
        "Humanize",
        "Style",
        0.0,
        1.0,
        0.0,
        Unit::Percent,
    ),
    ParamDescriptor::linear(
        ID_VIBRATO,
        "vibrato",
        "Vibrato",
        "Style",
        0.0,
        100.0,
        0.0,
        Unit::Cents,
    ),
    ParamDescriptor::linear(
        ID_VIBRATO_RATE,
        "vibrato.rate",
        "Vibrato Rate",
        "Style",
        3.0,
        8.0,
        5.5,
        Unit::Hertz,
    ),
    ParamDescriptor::linear(ID_MIX, "mix", "Mix", "Output", 0.0, 1.0, 1.0, Unit::Percent),
];

pub static DESCRIPTOR: DeviceDescriptor = DeviceDescriptor {
    type_id: "peel.fx.tune",
    name: "Tune",
    description: "Pitch correction to a key and scale, keeping formants",
    category: "Pitch",
    kind: DeviceKind::Effect,
    version: 1,
    params: &PARAMS,
};

pub static PRESETS: [Preset; 11] = [
    Preset {
        name: "Default",
        params: &[],
    },
    Preset {
        name: "Natural",
        params: &[("speed", 80.0), ("amount", 0.8), ("humanize", 0.4)],
    },
    Preset {
        // The stepped, robotic snap, in a major key.
        name: "Hard Snap",
        params: &[("scale", 1.0), ("speed", 0.0)],
    },
    Preset {
        name: "Silk Lift",
        params: &[("speed", 45.0), ("amount", 0.9), ("humanize", 0.8)],
    },
    Preset {
        // Hard snap in a minor key with a slightly darker throat.
        name: "Heartbreak Robot",
        params: &[
            ("key", 9.0),
            ("scale", 2.0),
            ("speed", 0.0),
            ("formant", -0.8),
        ],
    },
    Preset {
        name: "Diva Vibrato",
        params: &[
            ("speed", 15.0),
            ("humanize", 0.5),
            ("vibrato", 35.0),
            ("vibrato.rate", 5.8),
        ],
    },
    Preset {
        name: "Late Night Croon",
        params: &[
            ("speed", 120.0),
            ("amount", 0.7),
            ("humanize", 0.9),
            ("vibrato", 15.0),
            ("vibrato.rate", 4.6),
        ],
    },
    Preset {
        name: "Pentatonic Bot",
        params: &[("scale", 6.0), ("speed", 0.0), ("key", 9.0)],
    },
    Preset {
        name: "Helium Sparkle",
        params: &[("transpose", 12.0), ("formant", 3.0), ("speed", 0.0)],
    },
    Preset {
        name: "Octave Down Voice",
        params: &[("transpose", -12.0), ("formant", -1.0)],
    },
    Preset {
        name: "Gentle Lift",
        params: &[("speed", 200.0), ("amount", 0.5)],
    },
];

/// Pitch-correction effect. See the module docs.
pub struct Tune {
    store: ParamStore,
    sample_rate: f32,
    detector: Detector,
    psola: Psola,
    /// Recent detections, oldest overwritten first.
    track: [Detection; TRACK_LEN],
    track_pos: usize,
    /// Note the voice is being held to, while voiced.
    target: Option<i32>,
    /// Correction applied now, in semitones.
    correction: f32,
    /// Grain centre of the last correction step.
    last_time: i64,
    /// Samples the current target note has been held.
    held: f32,
    /// Vibrato phase in turns.
    vib_phase: f32,
    dry: Smoothed,
    wet: Smoothed,
    silence: SilenceTracker,
}

impl Default for Tune {
    fn default() -> Self {
        Tune::new()
    }
}

impl Tune {
    pub fn new() -> Tune {
        let mut t = Tune {
            store: ParamStore::new(&DESCRIPTOR),
            sample_rate: 48_000.0,
            detector: Detector::new(),
            psola: Psola::new(),
            track: [Detection::default(); TRACK_LEN],
            track_pos: 0,
            target: None,
            correction: 0.0,
            last_time: 0,
            held: 0.0,
            vib_phase: 0.0,
            dry: Smoothed::new(0.0),
            wet: Smoothed::new(1.0),
            silence: SilenceTracker::default(),
        };
        Fx::setup(&mut t, 48_000.0, 512);
        t
    }

    fn tail_samples(&self) -> f32 {
        self.psola.latency() as f32 + 2.0 * self.detector.max_period()
    }
}

/// The detection in effect at input sample `time`: the latest one made in a
/// frame centred no later than `time`.
fn lookup(track: &[Detection; TRACK_LEN], newest: usize, time: i64) -> Detection {
    for k in 0..TRACK_LEN {
        let d = track[(newest + TRACK_LEN - k) % TRACK_LEN];
        if d.time <= time {
            return d;
        }
    }
    Detection::default()
}

/// One correction step for a grain centred at `time`.
struct Corrector<'a> {
    track: &'a [Detection; TRACK_LEN],
    newest: usize,
    target: &'a mut Option<i32>,
    correction: &'a mut f32,
    last_time: &'a mut i64,
    held: &'a mut f32,
    vib_phase: &'a mut f32,
    humanize_samples: f32,
    hold_samples: f32,
    onset_samples: f32,
    /// Vibrato depth in semitones and rate in turns per sample.
    vibrato: f32,
    vibrato_rate: f32,
    key: usize,
    scale: usize,
    speed_samples: f32,
    release_samples: f32,
    amount: f32,
    transpose: f32,
    formant: f32,
    sample_rate: f32,
}

impl Corrector<'_> {
    fn spec(&mut self, time: i64) -> GrainSpec {
        let d = lookup(self.track, self.newest, time);
        let elapsed = (time - *self.last_time).max(0) as f32;
        *self.last_time = time;
        let (aim, tau) = if d.period > 0.0 {
            let midi = 69.0 + 12.0 * (self.sample_rate / d.period / 440.0).log2();
            let keep = self.target.filter(|&n| {
                in_scale(n, self.key, self.scale) && (midi - n as f32).abs() < 0.5 + HYSTERESIS
            });
            let note = keep.unwrap_or_else(|| nearest_in_scale(midi, self.key, self.scale));
            if *self.target == Some(note) {
                *self.held += elapsed;
            } else {
                *self.held = 0.0;
            }
            *self.target = Some(note);
            let hold = (*self.held / self.hold_samples.max(1.0)).min(1.0);
            let tau = self.speed_samples + self.humanize_samples * hold;
            ((note as f32 - midi) * self.amount, tau)
        } else {
            *self.target = None;
            *self.held = 0.0;
            (0.0, self.release_samples)
        };
        let k = if tau <= 1.0 {
            1.0
        } else {
            1.0 - (-elapsed / tau).exp()
        };
        *self.correction += (aim - *self.correction) * k;
        if !self.correction.is_finite() {
            *self.correction = 0.0;
        }
        let mut vib = 0.0;
        if self.vibrato > 0.0 && self.target.is_some() {
            *self.vib_phase += self.vibrato_rate * elapsed;
            *self.vib_phase -= self.vib_phase.floor();
            let fade = (*self.held / self.onset_samples.max(1.0)).min(1.0);
            vib = self.vibrato * fade * fast_sin_turns(*self.vib_phase);
        } else {
            *self.vib_phase = 0.0;
        }
        GrainSpec {
            period: d.period,
            ratio: 2f32.powf((*self.correction + vib + self.transpose) / 12.0),
            formant: 2f32.powf(self.formant / 12.0),
        }
    }
}

impl Fx for Tune {
    fn store(&self) -> &ParamStore {
        &self.store
    }

    fn store_mut(&mut self) -> &mut ParamStore {
        &mut self.store
    }

    fn setup(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate.max(8_000.0);
        let sr = self.sample_rate;
        self.detector.configure(sr);
        self.psola.configure(sr, sr / MIN_HZ);
        self.dry.set_ramp(sr, RAMP_SECONDS);
        self.wet.set_ramp(sr, RAMP_SECONDS);
        refresh_all(self);
        for s in [&mut self.dry, &mut self.wet] {
            let t = s.target();
            s.set_immediate(t);
        }
        self.clear();
    }

    fn param_changed(&mut self, id: ParamId, value: f32) {
        if id == ID_MIX {
            let (d, w) = equal_power(value);
            self.dry.set_target(d);
            self.wet.set_target(w);
        }
    }

    fn clear(&mut self) {
        self.detector.clear();
        self.psola.clear();
        self.track = [Detection::default(); TRACK_LEN];
        self.track_pos = 0;
        self.target = None;
        self.correction = 0.0;
        self.last_time = 0;
        self.held = 0.0;
        self.vib_phase = 0.0;
        self.silence.reset();
    }

    fn render(&mut self, _ctx: &ProcessContext, left: &mut [f32], right: &mut [f32]) {
        self.silence.feed(left, right);
        let v = |id| self.store.get(id);
        let sr = self.sample_rate;
        let key = v(ID_KEY).round() as usize;
        let scale = v(ID_SCALE).round() as usize;
        let speed_samples = v(ID_SPEED) * 0.001 * sr;
        let release_samples = speed_samples.max(RELEASE_MS * 0.001 * sr);
        let amount = v(ID_AMOUNT);
        let transpose = v(ID_TRANSPOSE).round();
        let formant = v(ID_FORMANT);
        let humanize_samples = v(ID_HUMANIZE) * HUMANIZE_MS * 0.001 * sr;
        let vibrato = v(ID_VIBRATO) * 0.01;
        let vibrato_rate = v(ID_VIBRATO_RATE) / sr;
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let (in_l, in_r) = (sanitize(*l), sanitize(*r));
            if let Some(d) = self.detector.push(0.5 * (in_l + in_r)) {
                self.track_pos = (self.track_pos + 1) % TRACK_LEN;
                self.track[self.track_pos] = d;
            }
            let mut c = Corrector {
                track: &self.track,
                newest: self.track_pos,
                target: &mut self.target,
                correction: &mut self.correction,
                last_time: &mut self.last_time,
                held: &mut self.held,
                vib_phase: &mut self.vib_phase,
                humanize_samples,
                hold_samples: HUMANIZE_HOLD_MS * 0.001 * sr,
                onset_samples: VIBRATO_ONSET_MS * 0.001 * sr,
                vibrato,
                vibrato_rate,
                key,
                scale,
                speed_samples,
                release_samples,
                amount,
                transpose,
                formant,
                sample_rate: sr,
            };
            let (w_l, w_r) = self.psola.process(in_l, in_r, |t| c.spec(t));
            let (d_l, d_r) = self.psola.dry();
            let dry = self.dry.next();
            let wet = self.wet.next();
            *l = d_l * dry + w_l * wet;
            *r = d_r * dry + w_r * wet;
        }
    }

    fn latency_samples(&self) -> u32 {
        self.psola.latency() as u32
    }

    fn tail(&self) -> Option<f32> {
        Some(self.tail_samples() / self.sample_rate)
    }

    fn silent(&self) -> bool {
        self.silence.quiet_for(self.tail_samples() as u32)
    }
}

impl_device!(Tune, DESCRIPTOR);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::testing::{Rng, SR, sine, tone_level};
    use peel_dsp::device::Device;

    /// A voice-like tone at `freq`.
    fn buzz(freq: f64, i: usize) -> f32 {
        (1..=20)
            .map(|h| sine(freq * h as f64, i, 0.25 / h as f32))
            .sum()
    }

    fn run(d: &mut Tune, n: usize, x: impl Fn(usize) -> f32) -> Vec<f32> {
        d.prepare(SR, 256);
        let ctx = ProcessContext::new(SR);
        let mut out = Vec::with_capacity(n);
        for b in 0..n / 256 {
            let mut l: Vec<f32> = (0..256).map(|i| x(b * 256 + i)).collect();
            let mut r = l.clone();
            d.process(&ctx, &[], &mut l, &mut r);
            out.extend_from_slice(&l);
        }
        out
    }

    fn cents(a: f64, b: f64) -> f64 {
        1200.0 * (a / b).log2()
    }

    /// The strongest frequency near `around`, in 1 Hz steps.
    fn peak_near(x: &[f32], around: f64, span: f64) -> f64 {
        let mut best = (0.0, around);
        let mut f = around - span;
        while f <= around + span {
            let l = tone_level(x, f);
            if l > best.0 {
                best = (l, f);
            }
            f += 1.0;
        }
        best.1
    }

    #[test]
    fn a_flat_note_lands_on_pitch() {
        // 40 cents flat of A3 (220 Hz), chromatic, instant correction.
        let input = 220.0 * 2f64.powf(-0.4 / 12.0);
        let mut d = Tune::new();
        d.set_param(ID_SPEED, 0.0);
        let out = run(&mut d, 48_000, |i| buzz(input, i));
        let found = peak_near(&out[24_000..], 220.0, 12.0);
        assert!(cents(found, 220.0).abs() < 8.0, "landed at {found} Hz");
    }

    #[test]
    fn notes_outside_the_scale_go_to_the_nearest_scale_note() {
        // A#3 sung in C major goes to A3 or B3, whichever is nearer: here
        // A#3 + 20 cents is nearer B3.
        let input = 233.08 * 2f64.powf(0.2 / 12.0);
        let mut d = Tune::new();
        d.set_param(ID_SCALE, 1.0);
        d.set_param(ID_SPEED, 0.0);
        let out = run(&mut d, 48_000, |i| buzz(input, i));
        let found = peak_near(&out[24_000..], 240.0, 15.0);
        assert!(cents(found, 246.94).abs() < 8.0, "landed at {found} Hz");
    }

    #[test]
    fn an_in_tune_note_keeps_its_pitch_and_level() {
        // A small detection error makes a tiny correction, which may shift
        // the waveform's phase; pitch and level must not change.
        let mut d = Tune::new();
        let out = run(&mut d, 48_000, |i| buzz(220.0, i));
        let tail = &out[24_000..];
        let found = peak_near(tail, 220.0, 12.0);
        assert!(cents(found, 220.0).abs() < 5.0, "moved to {found} Hz");
        let input: Vec<f32> = (24_000..out.len()).map(|i| buzz(220.0, i)).collect();
        let (a, b) = (tone_level(tail, 220.0), tone_level(&input, 220.0));
        assert!((a / b - 1.0).abs() < 0.1, "level {a} vs {b}");
    }

    #[test]
    fn noise_passes_through_without_jumps() {
        let mut d = Tune::new();
        let lat = d.latency() as usize;
        let mut rng = Rng(11);
        let input: Vec<f32> = (0..48_000).map(|_| rng.next() * 0.3).collect();
        let out = run(&mut d, 48_000, |i| input[i]);
        let mut err = 0.0f64;
        let mut energy = 0.0f64;
        for i in 24_000..out.len() {
            err += f64::from(out[i] - input[i - lat]).powi(2);
            energy += f64::from(input[i - lat]).powi(2);
        }
        assert!(err < energy * 0.05, "noise changed: {err} of {energy}");
    }

    /// Spread in cents of the fundamental's frequency, from its rising zero
    /// crossings: how much the pitch moves.
    fn pitch_spread_cents(x: &[f32], around: f64) -> f64 {
        // Isolate the fundamental with a two-pole resonator.
        let w = std::f64::consts::TAU * around / f64::from(SR);
        let (r, c) = (0.995f64, 2.0 * w.cos());
        let (mut y1, mut y2) = (0.0f64, 0.0f64);
        let f: Vec<f64> = x
            .iter()
            .map(|v| {
                let y = f64::from(*v) + r * c * y1 - r * r * y2;
                y2 = y1;
                y1 = y;
                y
            })
            .collect();
        let mut crossings = Vec::new();
        for i in 1..f.len() {
            if f[i - 1] < 0.0 && f[i] >= 0.0 {
                let t = (i - 1) as f64 + f[i - 1] / (f[i - 1] - f[i]);
                crossings.push(t);
            }
        }
        // Average over eight periods, so grain jitter does not count.
        let freqs: Vec<f64> = crossings
            .windows(9)
            .map(|w| 8.0 * f64::from(SR) / (w[8] - w[0]))
            .collect();
        let (lo, hi) = freqs
            .iter()
            .fold((f64::MAX, 0.0f64), |(a, b), v| (a.min(*v), b.max(*v)));
        cents(hi, lo)
    }

    #[test]
    fn vibrato_moves_a_steady_note() {
        let steady = |depth: f32| {
            let mut d = Tune::new();
            d.set_param(ID_SPEED, 0.0);
            d.set_param(ID_VIBRATO, depth);
            let out = run(&mut d, 96_000, |i| buzz(220.0, i));
            pitch_spread_cents(&out[48_000..], 220.0)
        };
        let (off, on) = (steady(0.0), steady(50.0));
        assert!(on > 60.0 && on < 160.0, "with vibrato {on}");
        assert!(off < on * 0.5, "without {off} with {on}");
    }

    #[test]
    fn humanize_leaves_a_held_note_its_drift() {
        // A held A3 that drifts ±25 cents at 1.5 Hz, phase-continuous.
        let n = 96_000;
        let mut phase = 0.0f64;
        let input: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f64 / f64::from(SR);
                let cents = 25.0 * (std::f64::consts::TAU * 1.5 * t).sin();
                phase += 220.0 * 2f64.powf(cents / 1200.0) / f64::from(SR);
                (1..=10)
                    .map(|h| {
                        (0.25 / h as f64 * (std::f64::consts::TAU * h as f64 * phase).sin()) as f32
                    })
                    .sum()
            })
            .collect();
        let spread = |humanize: f32| {
            let mut d = Tune::new();
            d.set_param(ID_SPEED, 5.0);
            d.set_param(ID_HUMANIZE, humanize);
            let out = run(&mut d, n, |i| input[i]);
            pitch_spread_cents(&out[48_000..], 220.0)
        };
        let (snapped, kept) = (spread(0.0), spread(1.0));
        assert!(kept > snapped * 2.0, "humanized {kept} vs {snapped}");
        assert!(kept > 25.0, "humanized {kept}");
    }

    #[test]
    fn presets_are_finite() {
        crate::common::testing::presets_are_finite("peel.fx.tune");
    }
}
