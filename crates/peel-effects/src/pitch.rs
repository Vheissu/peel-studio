//! `peel.fx.pitch`: a pitch shifter with a classic mode and a voice mode.
//!
//! Classic resamples short grains with two crossfading delay taps. It works
//! on anything, chords and drums included, and formants move with the pitch.
//! Grain sets the grain length: short grains track transients, long ones
//! smear less on sustained tones. The taps sit half a grain apart, so on a
//! tone whose period does not divide that gap they would partly cancel:
//! while a single pitch is detected, the grain is rounded to an even number
//! of periods, which keeps the taps in phase. Spread detunes the two sides in opposite
//! directions, and Feedback sends the shifted output back in, so each repeat
//! climbs (or falls) by the interval again.
//!
//! Voice keeps formants: it detects the period of a monophonic source and
//! moves whole pitch periods (PSOLA), so a vocal sounds like the same singer
//! in another key rather than a chipmunk. Formant then shifts the vocal
//! character on its own. Voice adds a fixed latency, which the host
//! compensates, and covers an octave either way. Grain, Spread and Feedback
//! apply to Classic only.
//!
//! Semitones, Fine and Formant glide over a few milliseconds, so automation
//! bends rather than steps. Switching mode crossfades.

use peel_dsp::biquad::{Coeffs, FilterKind, StereoBiquad};
use peel_dsp::device::{DeviceDescriptor, DeviceKind, ProcessContext};
use peel_dsp::param::{ParamDescriptor, ParamId, Unit};
use peel_dsp::preset::Preset;
use peel_dsp::util::{Smoothed, sanitize};

use crate::common::{
    Fx, ParamStore, RAMP_SECONDS, SilenceTracker, equal_power, impl_device, refresh_all, soft_limit,
};
use crate::pitch_core::{Detector, FORMANT_RANGE, GrainSpec, MIN_HZ, Psola, Rotator};

pub const ID_MODE: ParamId = 1;
pub const ID_SEMITONES: ParamId = 2;
pub const ID_FINE: ParamId = 3;
pub const ID_FORMANT: ParamId = 4;
pub const ID_GRAIN: ParamId = 5;
pub const ID_SPREAD: ParamId = 6;
pub const ID_FEEDBACK: ParamId = 7;
pub const ID_HIGH_CUT: ParamId = 8;
pub const ID_MIX: ParamId = 9;

const MODES: &[&str] = &["Classic", "Voice"];
/// Longest grain, in milliseconds.
const MAX_GRAIN_MS: f32 = 120.0;
/// Glide time of pitch changes.
const PITCH_GLIDE: f32 = 0.03;

static PARAMS: [ParamDescriptor; 9] = [
    ParamDescriptor::choice(ID_MODE, "mode", "Mode", "Pitch", MODES, 0),
    ParamDescriptor::linear(
        ID_SEMITONES,
        "semitones",
        "Semitones",
        "Pitch",
        -24.0,
        24.0,
        0.0,
        Unit::Semitones,
    ),
    ParamDescriptor::linear(
        ID_FINE,
        "fine",
        "Fine",
        "Pitch",
        -100.0,
        100.0,
        0.0,
        Unit::Cents,
    ),
    ParamDescriptor::linear(
        ID_FORMANT,
        "formant",
        "Formant",
        "Pitch",
        -FORMANT_RANGE,
        FORMANT_RANGE,
        0.0,
        Unit::Semitones,
    ),
    ParamDescriptor::log(
        ID_GRAIN,
        "grain",
        "Grain",
        "Texture",
        10.0,
        MAX_GRAIN_MS,
        50.0,
        Unit::Milliseconds,
    ),
    ParamDescriptor::linear(
        ID_SPREAD,
        "spread",
        "Spread",
        "Texture",
        0.0,
        50.0,
        0.0,
        Unit::Cents,
    ),
    ParamDescriptor::linear(
        ID_FEEDBACK,
        "feedback",
        "Feedback",
        "Texture",
        0.0,
        0.9,
        0.0,
        Unit::Percent,
    ),
    ParamDescriptor::log(
        ID_HIGH_CUT,
        "high_cut",
        "High Cut",
        "Texture",
        1_000.0,
        20_000.0,
        20_000.0,
        Unit::Hertz,
    ),
    ParamDescriptor::linear(ID_MIX, "mix", "Mix", "Output", 0.0, 1.0, 1.0, Unit::Percent),
];

pub static DESCRIPTOR: DeviceDescriptor = DeviceDescriptor {
    type_id: "peel.fx.pitch",
    name: "Pitch",
    description: "Pitch shifter with a formant-keeping voice mode",
    category: "Pitch",
    kind: DeviceKind::Effect,
    version: 1,
    params: &PARAMS,
};

pub static PRESETS: [Preset; 8] = [
    Preset {
        name: "Default",
        params: &[],
    },
    Preset {
        name: "Octave Up",
        params: &[("semitones", 12.0), ("grain", 40.0)],
    },
    Preset {
        name: "Octave Down",
        params: &[("semitones", -12.0), ("grain", 70.0)],
    },
    Preset {
        name: "Fifth Layer",
        params: &[("semitones", 7.0), ("mix", 0.4), ("high_cut", 9_000.0)],
    },
    Preset {
        name: "Wide Doubler",
        params: &[("spread", 12.0), ("grain", 35.0), ("mix", 0.5)],
    },
    Preset {
        name: "Shimmer Climb",
        params: &[
            ("semitones", 12.0),
            ("grain", 90.0),
            ("feedback", 0.55),
            ("high_cut", 7_000.0),
            ("mix", 0.35),
        ],
    },
    Preset {
        name: "Voice Up",
        params: &[("mode", 1.0), ("semitones", 3.0)],
    },
    Preset {
        name: "Deep Voice",
        params: &[("mode", 1.0), ("semitones", -5.0), ("formant", -2.0)],
    },
];

/// Pitch effect. See the module docs.
pub struct Pitch {
    store: ParamStore,
    sample_rate: f32,
    rot: [Rotator; 2],
    psola: Psola,
    detector: Detector,
    /// Latest period from the detector (input samples, 0 = unvoiced).
    period: f32,
    /// Grain set by the Grain control, in samples, before period rounding.
    grain_base: f32,
    shift: Smoothed,
    spread: Smoothed,
    formant: Smoothed,
    grain: Smoothed,
    feedback: Smoothed,
    dry: Smoothed,
    wet: Smoothed,
    /// 0 = Classic, 1 = Voice.
    voice: Smoothed,
    tone: StereoBiquad,
    fb: [f32; 2],
    silence: SilenceTracker,
}

impl Default for Pitch {
    fn default() -> Self {
        Pitch::new()
    }
}

impl Pitch {
    pub fn new() -> Pitch {
        let mut p = Pitch {
            store: ParamStore::new(&DESCRIPTOR),
            sample_rate: 48_000.0,
            rot: [Rotator::new(16), Rotator::new(16)],
            psola: Psola::new(),
            detector: Detector::new(),
            period: 0.0,
            grain_base: 2_400.0,
            shift: Smoothed::new(0.0),
            spread: Smoothed::new(0.0),
            formant: Smoothed::new(0.0),
            grain: Smoothed::new(2_400.0),
            feedback: Smoothed::new(0.0),
            dry: Smoothed::new(0.0),
            wet: Smoothed::new(1.0),
            voice: Smoothed::new(0.0),
            tone: StereoBiquad::default(),
            fb: [0.0; 2],
            silence: SilenceTracker::default(),
        };
        Fx::setup(&mut p, 48_000.0, 512);
        p
    }

    /// Aims the grain at the control's length, rounded to an even number of
    /// periods while a pitch is detected.
    fn retune_grain(&mut self) {
        let base = self.grain_base;
        let p = self.period;
        let g = if p > 0.0 {
            let pairs = (base / (2.0 * p)).round().max(1.0);
            (pairs * 2.0 * p).min(MAX_GRAIN_MS * 0.001 * self.sample_rate - 8.0)
        } else {
            base
        };
        self.grain.set_target(g);
    }

    fn voice_mode(&self) -> bool {
        self.store.get(ID_MODE) >= 0.5
    }

    fn tail_samples(&self) -> f32 {
        if self.voice_mode() {
            return self.psola.latency() as f32 + 2.0 * self.detector.max_period();
        }
        let fb = self.store.get(ID_FEEDBACK);
        let grain = self.store.get(ID_GRAIN) * 0.001 * self.sample_rate;
        let repeats = if fb < 1e-3 {
            1.0
        } else {
            (1e-3f32.ln() / fb.ln()).ceil().clamp(1.0, 200.0)
        };
        grain * (repeats + 1.0)
    }
}

impl Fx for Pitch {
    fn store(&self) -> &ParamStore {
        &self.store
    }

    fn store_mut(&mut self) -> &mut ParamStore {
        &mut self.store
    }

    fn setup(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate.max(8_000.0);
        let sr = self.sample_rate;
        let max_grain = (MAX_GRAIN_MS * 0.001 * sr).ceil() as usize;
        self.rot = [Rotator::new(max_grain), Rotator::new(max_grain)];
        self.detector.configure(sr);
        self.psola.configure(sr, sr / MIN_HZ);
        for s in [&mut self.shift, &mut self.spread, &mut self.formant] {
            s.set_ramp(sr, PITCH_GLIDE);
        }
        self.grain.set_ramp(sr, 0.1);
        for s in [
            &mut self.feedback,
            &mut self.dry,
            &mut self.wet,
            &mut self.voice,
        ] {
            s.set_ramp(sr, RAMP_SECONDS);
        }
        self.tone.set_ramp_time(sr, 0.02);
        refresh_all(self);
        for s in [
            &mut self.shift,
            &mut self.spread,
            &mut self.formant,
            &mut self.grain,
            &mut self.feedback,
            &mut self.dry,
            &mut self.wet,
            &mut self.voice,
        ] {
            let t = s.target();
            s.set_immediate(t);
        }
        let t = self.tone.target();
        self.tone.set_immediate(t);
        self.clear();
    }

    fn param_changed(&mut self, id: ParamId, value: f32) {
        let v = |id| self.store.get(id);
        match id {
            ID_MODE => self.voice.set_target(if value >= 0.5 { 1.0 } else { 0.0 }),
            ID_SEMITONES | ID_FINE => {
                self.shift
                    .set_target(v(ID_SEMITONES).round() + v(ID_FINE) * 0.01);
            }
            ID_FORMANT => self.formant.set_target(value),
            ID_GRAIN => {
                self.grain_base = value * 0.001 * self.sample_rate;
                self.retune_grain();
            }
            ID_SPREAD => self.spread.set_target(value * 0.01),
            ID_FEEDBACK => self.feedback.set_target(value.clamp(0.0, 0.9)),
            ID_HIGH_CUT => {
                let c = if value >= 19_500.0 {
                    Coeffs::IDENTITY
                } else {
                    Coeffs::design(
                        FilterKind::LowPass,
                        self.sample_rate,
                        value.min(self.sample_rate * 0.45),
                        std::f32::consts::FRAC_1_SQRT_2,
                        0.0,
                    )
                };
                self.tone.set_target(c);
            }
            ID_MIX => {
                let (d, w) = equal_power(value);
                self.dry.set_target(d);
                self.wet.set_target(w);
            }
            _ => {}
        }
    }

    fn clear(&mut self) {
        for r in &mut self.rot {
            r.clear();
        }
        self.psola.clear();
        self.detector.clear();
        self.period = 0.0;
        self.tone.reset();
        self.fb = [0.0; 2];
        self.silence.reset();
    }

    fn render(&mut self, _ctx: &ProcessContext, left: &mut [f32], right: &mut [f32]) {
        self.silence.feed(left, right);
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let (in_l, in_r) = (sanitize(*l), sanitize(*r));
            let shift = self.shift.next();
            let spread = self.spread.next();
            let formant = self.formant.next();
            let grain = self.grain.next();
            let feedback = self.feedback.next();
            let dry = self.dry.next();
            let wet = self.wet.next();
            let voice = self.voice.next();

            // Classic: heard while not fully in Voice.
            let (mut c_l, mut c_r) = (0.0, 0.0);
            let fb_in_l = sanitize(soft_limit(in_l + feedback * self.fb[0]));
            let fb_in_r = sanitize(soft_limit(in_r + feedback * self.fb[1]));
            if voice < 1.0 {
                let ratio_l = 2f32.powf((shift - spread) / 12.0);
                let ratio_r = 2f32.powf((shift + spread) / 12.0);
                c_l = self.rot[0].process(fb_in_l, ratio_l, grain);
                c_r = self.rot[1].process(fb_in_r, ratio_r, grain);
            } else {
                self.rot[0].push(fb_in_l);
                self.rot[1].push(fb_in_r);
            }

            if let Some(d) = self.detector.push(0.5 * (in_l + in_r))
                && d.period != self.period
            {
                self.period = d.period;
                self.retune_grain();
            }
            // Voice: grains run only while heard.
            let (mut v_l, mut v_r, mut vd_l, mut vd_r) = (0.0, 0.0, 0.0, 0.0);
            if voice > 0.0 {
                let period = self.period;
                let ratio = 2f32.powf(shift.clamp(-12.0, 12.0) / 12.0);
                let formant = 2f32.powf(formant / 12.0);
                (v_l, v_r) = self.psola.process(in_l, in_r, |_| GrainSpec {
                    period,
                    ratio,
                    formant,
                });
                (vd_l, vd_r) = self.psola.dry();
            } else {
                self.psola.push(in_l, in_r);
                self.psola.restart();
            }

            let (s_l, s_r) = (c_l + (v_l - c_l) * voice, c_r + (v_r - c_r) * voice);
            let (s_l, s_r) = self.tone.process(s_l, s_r);
            self.fb = [s_l, s_r];
            let (d_l, d_r) = (in_l + (vd_l - in_l) * voice, in_r + (vd_r - in_r) * voice);
            *l = d_l * dry + s_l * wet;
            *r = d_r * dry + s_r * wet;
        }
    }

    fn latency_samples(&self) -> u32 {
        if self.voice_mode() {
            self.psola.latency() as u32
        } else {
            0
        }
    }

    fn tail(&self) -> Option<f32> {
        Some((self.tail_samples() / self.sample_rate).min(30.0))
    }

    fn silent(&self) -> bool {
        self.silence
            .quiet_for(self.tail_samples().min(30.0 * self.sample_rate) as u32)
    }
}

impl_device!(Pitch, DESCRIPTOR);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::testing::{SR, sine, tone_level};
    use peel_dsp::device::Device;

    /// A buzzy, voice-like tone: harmonics falling at 1/h.
    fn buzz(freq: f64, i: usize) -> f32 {
        (1..=20)
            .map(|h| sine(freq * h as f64, i, 0.25 / h as f32))
            .sum()
    }

    fn run(d: &mut Pitch, freq: f64, n: usize) -> Vec<f32> {
        run_with(d, n, |i| sine(freq, i, 0.5))
    }

    fn run_with(d: &mut Pitch, n: usize, x: impl Fn(usize) -> f32) -> Vec<f32> {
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

    #[test]
    fn an_octave_up_moves_the_tone_up_an_octave() {
        let mut d = Pitch::new();
        d.set_param(ID_SEMITONES, 12.0);
        let out = run(&mut d, 220.0, 48_000);
        let tail = &out[24_000..];
        let up = tone_level(tail, 440.0);
        let orig = tone_level(tail, 220.0);
        assert!(up > 0.2, "440 Hz at {up}");
        assert!(up > orig * 6.0, "440 Hz {up} vs 220 Hz {orig}");
    }

    #[test]
    fn voice_mode_moves_a_voice_and_keeps_its_formants() {
        // A pure sine has its whole envelope at its own pitch, so PSOLA
        // cannot move it; a buzz with a broad envelope moves cleanly.
        let mut d = Pitch::new();
        d.set_param(ID_MODE, 1.0);
        d.set_param(ID_SEMITONES, 12.0);
        let out = run_with(&mut d, 48_000, |i| buzz(220.0, i));
        let tail = &out[24_000..];
        let up = tone_level(tail, 440.0);
        let orig = tone_level(tail, 220.0);
        assert!(up > 0.05, "440 Hz at {up}");
        assert!(up > orig * 6.0, "440 Hz {up} vs 220 Hz {orig}");
    }

    /// A vowel-like tone: harmonics of `f0` under a resonance at 1 kHz.
    fn vowel(f0: f64, i: usize) -> f32 {
        (1..=30)
            .map(|h| {
                let f = f0 * h as f64;
                let a = 0.3 * (-((f - 1_000.0) / 300.0).powi(2)).exp() + 0.01;
                sine(f, i, a as f32)
            })
            .sum()
    }

    #[test]
    fn voice_mode_keeps_the_formant_where_classic_moves_it() {
        // An octave up, the 1 kHz resonance should stay near 880 Hz (the
        // new harmonic next to it) in Voice, and move toward 2 kHz in
        // Classic, which resamples.
        let peak_ratio = |mode: f32| {
            let mut d = Pitch::new();
            d.set_param(ID_MODE, mode);
            d.set_param(ID_SEMITONES, 12.0);
            let out = run_with(&mut d, 48_000, |i| vowel(220.0, i));
            let tail = &out[24_000..];
            tone_level(tail, 880.0) / tone_level(tail, 1_760.0)
        };
        let voice = peak_ratio(1.0);
        let classic = peak_ratio(0.0);
        assert!(voice > 2.0, "voice keeps 880 over 1760: {voice}");
        assert!(classic < 1.0, "classic moves the peak up: {classic}");
    }

    #[test]
    fn zero_semitones_is_transparent() {
        for mode in [0.0, 1.0] {
            let mut d = Pitch::new();
            d.set_param(ID_MODE, mode);
            let out = run(&mut d, 330.0, 48_000);
            let level = tone_level(&out[24_000..], 330.0);
            assert!((level - 0.5).abs() < 0.03, "mode {mode}: {level}");
        }
    }

    #[test]
    fn voice_mode_reports_its_latency() {
        let mut d = Pitch::new();
        assert_eq!(d.latency(), 0);
        d.set_param(ID_MODE, 1.0);
        assert!(d.latency() > 0);
    }

    #[test]
    fn presets_are_finite_and_automation_is_smooth() {
        crate::common::testing::presets_are_finite("peel.fx.pitch");
        crate::common::testing::automation_is_click_free("peel.fx.pitch", 0.35);
    }
}
