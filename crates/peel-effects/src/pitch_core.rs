//! Pitch machinery shared by `peel.fx.pitch` and `peel.fx.tune`.
//!
//! - [`Detector`] finds the period of a monophonic voice with YIN on a
//!   decimated copy of the input. It takes a snapshot of its history every
//!   hop and spreads the lag search evenly over the input samples of the
//!   next hop, so the cost per sample is flat and the result does not depend
//!   on the host's block size.
//! - [`Rotator`] is the classic two-tap shifter: two reads from a delay line
//!   sweep in opposite phase and crossfade, which resamples short grains. It
//!   suits any material, chords included, and moves formants with the pitch.
//! - [`Psola`] is pitch-synchronous overlap-add: grains two periods long are
//!   taken one period apart and laid down one period / ratio apart. The
//!   grains keep their spectral envelope, so a voice changes pitch without
//!   the chipmunk effect. It needs a detected period and has a fixed latency.
//!
//! Every buffer is allocated in `configure`; processing never allocates.

use peel_dsp::biquad::{Biquad, Coeffs, FilterKind};
use peel_dsp::delay::{DelayLine, fast_sin_turns};

/// Lowest and highest fundamental the detector looks for, in Hz.
pub(crate) const MIN_HZ: f32 = 80.0;
pub(crate) const MAX_HZ: f32 = 1_000.0;
/// Largest formant shift, in semitones either way.
pub(crate) const FORMANT_RANGE: f32 = 5.0;
/// YIN's threshold on the cumulative mean normalised difference: the first
/// dip below it wins, which avoids octave errors.
const YIN_THRESHOLD: f32 = 0.15;
/// A frame whose best dip is above this is unvoiced.
const VOICED_LIMIT: f32 = 0.3;
/// Below this RMS (about -50 dBFS) a frame is silent, so unvoiced.
const GATE_RMS: f32 = 0.003;
/// Decimated rate the detector aims for.
const DETECT_RATE: f32 = 24_000.0;
/// Time between detections.
const HOP_SECONDS: f32 = 0.005;

/// One detection: the period (input samples, 0 when unvoiced) found in a
/// frame centred at input sample `time`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Detection {
    pub time: i64,
    pub period: f32,
}

/// YIN period detector. See the module docs.
pub(crate) struct Detector {
    dec: usize,
    phase: usize,
    lp: Biquad,
    /// Decimated history, circular.
    ring: Vec<f32>,
    ring_pos: usize,
    /// Snapshot being analysed, oldest first: `window + tau_max` samples.
    frame: Vec<f32>,
    /// Difference function d(tau) for tau in 0..=tau_max.
    diff: Vec<f32>,
    window: usize,
    tau_min: usize,
    tau_max: usize,
    hop: usize,
    hop_count: usize,
    /// Next lag to compute; past `tau_max` once the frame is done.
    next_lag: usize,
    lags_per_sample: usize,
    finished: bool,
    frame_time: i64,
    /// Input samples seen.
    time: i64,
    latest: Detection,
    fresh: bool,
}

impl Detector {
    pub fn new() -> Detector {
        let mut d = Detector {
            dec: 2,
            phase: 0,
            lp: Biquad::default(),
            ring: Vec::new(),
            ring_pos: 0,
            frame: Vec::new(),
            diff: Vec::new(),
            window: 1,
            tau_min: 2,
            tau_max: 2,
            hop: 1,
            hop_count: 0,
            next_lag: 0,
            lags_per_sample: 1,
            finished: true,
            frame_time: 0,
            time: 0,
            latest: Detection::default(),
            fresh: false,
        };
        d.configure(48_000.0);
        d
    }

    /// Sizes every buffer for `sample_rate`. Allocates.
    pub fn configure(&mut self, sample_rate: f32) {
        self.dec = ((sample_rate / DETECT_RATE).round() as usize).max(1);
        let sd = sample_rate / self.dec as f32;
        self.tau_min = ((sd / MAX_HZ).floor() as usize).max(2);
        self.tau_max = ((sd / MIN_HZ).ceil() as usize).max(self.tau_min + 2);
        self.window = self.tau_max;
        self.hop = ((sd * HOP_SECONDS).round() as usize).max(8);
        let frame_len = self.window + self.tau_max;
        self.ring = vec![0.0; frame_len];
        self.frame = vec![0.0; frame_len];
        self.diff = vec![0.0; self.tau_max + 1];
        let per_hop = self.hop * self.dec;
        self.lags_per_sample = self.tau_max.div_ceil(per_hop) + 1;
        let cutoff = (sd * 0.4).min(sample_rate * 0.45);
        self.lp = Biquad::new(Coeffs::design(
            FilterKind::LowPass,
            sample_rate,
            cutoff,
            std::f32::consts::FRAC_1_SQRT_2,
            0.0,
        ));
        self.clear();
    }

    pub fn clear(&mut self) {
        self.phase = 0;
        self.lp.reset();
        self.ring.fill(0.0);
        self.ring_pos = 0;
        self.frame.fill(0.0);
        self.diff.fill(0.0);
        self.hop_count = 0;
        self.next_lag = self.tau_max + 1;
        self.finished = true;
        self.frame_time = 0;
        self.time = 0;
        self.latest = Detection::default();
        self.fresh = false;
    }

    /// Longest period the detector reports, in input samples.
    pub fn max_period(&self) -> f32 {
        (self.tau_max * self.dec) as f32
    }

    /// Feeds one input sample. Returns a detection when a frame finishes.
    #[inline]
    pub fn push(&mut self, x: f32) -> Option<Detection> {
        let y = self.lp.process(x);
        self.time += 1;
        self.phase += 1;
        if self.phase >= self.dec {
            self.phase = 0;
            self.ring[self.ring_pos] = y;
            self.ring_pos = (self.ring_pos + 1) % self.ring.len();
            self.hop_count += 1;
            if self.hop_count >= self.hop {
                self.hop_count = 0;
                self.snapshot();
            }
        }
        self.work();
        if self.fresh {
            self.fresh = false;
            Some(self.latest)
        } else {
            None
        }
    }

    fn snapshot(&mut self) {
        let n = self.ring.len();
        let (newer, older) = self.ring.split_at(self.ring_pos);
        self.frame[..older.len()].copy_from_slice(older);
        self.frame[older.len()..n].copy_from_slice(newer);
        self.next_lag = 0;
        self.finished = false;
        self.frame_time = self.time - (n * self.dec / 2) as i64;
    }

    fn work(&mut self) {
        if self.finished {
            return;
        }
        let w = self.window;
        for _ in 0..self.lags_per_sample {
            if self.next_lag > self.tau_max {
                break;
            }
            let tau = self.next_lag;
            let mut sum = 0.0f32;
            for j in 0..w {
                let d = self.frame[j] - self.frame[j + tau];
                sum += d * d;
            }
            self.diff[tau] = sum;
            self.next_lag += 1;
        }
        if self.next_lag > self.tau_max {
            self.finished = true;
            self.latest = Detection {
                time: self.frame_time,
                period: self.pick() * self.dec as f32,
            };
            self.fresh = true;
        }
    }

    /// Picks the period (decimated samples) from the difference function,
    /// or 0 when the frame is unvoiced.
    fn pick(&mut self) -> f32 {
        let w = self.window;
        let energy: f32 = self.frame[..w].iter().map(|v| v * v).sum();
        if !energy.is_finite() || (energy / w as f32).sqrt() < GATE_RMS {
            return 0.0;
        }
        // Cumulative mean normalised difference, in place.
        let mut running = 0.0f32;
        self.diff[0] = 1.0;
        for tau in 1..=self.tau_max {
            running += self.diff[tau];
            self.diff[tau] = if running > 0.0 {
                self.diff[tau] * tau as f32 / running
            } else {
                1.0
            };
        }
        let (lo, hi) = (self.tau_min, self.tau_max);
        let mut best = None;
        let mut tau = lo;
        while tau <= hi {
            if self.diff[tau] < YIN_THRESHOLD {
                while tau < hi && self.diff[tau + 1] < self.diff[tau] {
                    tau += 1;
                }
                best = Some(tau);
                break;
            }
            tau += 1;
        }
        let tau = best.unwrap_or_else(|| {
            (lo..=hi)
                .min_by(|&a, &b| self.diff[a].total_cmp(&self.diff[b]))
                .unwrap_or(lo)
        });
        // NaN counts as unvoiced too.
        if self.diff[tau].is_nan() || self.diff[tau] >= VOICED_LIMIT {
            return 0.0;
        }
        // Parabolic interpolation around the dip.
        if tau > lo && tau < hi {
            let (a, b, c) = (self.diff[tau - 1], self.diff[tau], self.diff[tau + 1]);
            let den = a - 2.0 * b + c;
            if den.abs() > 1e-9 {
                let shift = (0.5 * (a - c) / den).clamp(-0.5, 0.5);
                return tau as f32 + shift;
            }
        }
        tau as f32
    }
}

/// Smallest read delay, so four-point reads stay inside written samples.
const ROT_MIN_DELAY: f32 = 2.0;

/// Two-tap rotating shifter (one channel). See the module docs.
pub(crate) struct Rotator {
    line: DelayLine,
    phase: f32,
}

impl Rotator {
    /// A shifter for grains up to `max_grain` samples. Allocates.
    pub fn new(max_grain: usize) -> Rotator {
        Rotator {
            line: DelayLine::new(max_grain + 8),
            phase: 0.0,
        }
    }

    pub fn clear(&mut self) {
        self.line.clear();
        self.phase = 0.0;
    }

    /// Writes `x` without reading, to keep the history current while the
    /// shifter is not heard.
    #[inline]
    pub fn push(&mut self, x: f32) {
        self.line.push(x);
    }

    /// Reads the shifted sample for `ratio` with grains of `grain` samples,
    /// then writes `x`.
    #[inline]
    pub fn process(&mut self, x: f32, ratio: f32, grain: f32) -> f32 {
        let grain = grain.clamp(16.0, self.line.max_delay() as f32 - ROT_MIN_DELAY - 4.0);
        self.phase += (1.0 - ratio) / grain;
        self.phase -= self.phase.floor();
        let p2 = if self.phase >= 0.5 {
            self.phase - 0.5
        } else {
            self.phase + 0.5
        };
        // sin²(πφ) and its partner half a turn on sum to one.
        let w1 = 0.5 - 0.5 * fast_sin_turns(self.phase + 0.25);
        let a = self.line.read_hermite(ROT_MIN_DELAY + self.phase * grain);
        let b = self.line.read_hermite(ROT_MIN_DELAY + p2 * grain);
        self.line.push(x);
        w1 * a + (1.0 - w1) * b
    }
}

/// Grains that may overlap at once. At a ratio of 2 four overlap.
const MAX_GRAINS: usize = 8;

#[derive(Clone, Copy, Debug, Default)]
struct Grain {
    /// Centre on the output timeline (input-sample coordinates).
    syn: f64,
    /// Centre in the input it reads from.
    ana: f64,
    /// Half length in samples.
    half: f64,
    /// Formant factor: input samples read per output sample.
    formant: f32,
    live: bool,
}

/// What [`Psola`] asks for each time it lays down a grain at `time`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GrainSpec {
    /// Period at `time` in input samples, or 0 when unvoiced.
    pub period: f32,
    /// Pitch ratio, clamped to 0.5..=2.
    pub ratio: f32,
    /// Formant ratio, clamped to the formant range.
    pub formant: f32,
}

/// Stereo pitch-synchronous overlap-add. Both channels share grain marks,
/// so the stereo image holds. See the module docs.
pub(crate) struct Psola {
    ring: [Vec<f32>; 2],
    mask: usize,
    latency: usize,
    /// Period used while unvoiced.
    unvoiced_period: f32,
    max_period: f32,
    /// Input samples written.
    time: i64,
    next_syn: f64,
    last_ana: f64,
    grains: [Grain; MAX_GRAINS],
    started: bool,
    /// Spec for the grain at `next_syn`, asked for once.
    pending: Option<GrainSpec>,
}

impl Psola {
    pub fn new() -> Psola {
        let mut p = Psola {
            ring: [Vec::new(), Vec::new()],
            mask: 0,
            latency: 0,
            unvoiced_period: 1.0,
            max_period: 1.0,
            time: 0,
            next_syn: 0.0,
            last_ana: 0.0,
            grains: [Grain::default(); MAX_GRAINS],
            started: false,
            pending: None,
        };
        p.configure(48_000.0, 600.0);
        p
    }

    /// Sizes the history for `sample_rate` and periods up to `max_period`
    /// samples. Allocates.
    pub fn configure(&mut self, sample_rate: f32, max_period: f32) {
        self.max_period = max_period.max(8.0);
        let f_max = 2f32.powf(FORMANT_RANGE / 12.0);
        // A grain reads its input as it plays: at offset m from its centre
        // it reads `ana + m * formant`, and `ana` never lies after the
        // centre. So the output only runs ahead of the input by the formant
        // stretch over a half grain (at most two periods): that is the
        // latency.
        self.latency = (2.0 * self.max_period * (f_max - 1.0)).ceil() as usize + 8;
        let span = self.latency + (6.0 * self.max_period * f_max) as usize + 64;
        let cap = span.next_power_of_two();
        self.ring = [vec![0.0; cap], vec![0.0; cap]];
        self.mask = cap - 1;
        self.unvoiced_period = (sample_rate * 0.006).min(self.max_period);
        self.clear();
    }

    pub fn clear(&mut self) {
        for r in &mut self.ring {
            r.fill(0.0);
        }
        self.time = 0;
        self.grains = [Grain::default(); MAX_GRAINS];
        self.started = false;
        self.pending = None;
        self.next_syn = 0.0;
        self.last_ana = 0.0;
    }

    /// Fixed delay of the output, in samples.
    pub fn latency(&self) -> usize {
        self.latency
    }

    /// Drops every grain so the next sample starts afresh, as after a
    /// period of not being heard.
    pub fn restart(&mut self) {
        self.grains = [Grain::default(); MAX_GRAINS];
        self.started = false;
        self.pending = None;
    }

    #[inline]
    fn at(&self, ch: usize, i: i64) -> f32 {
        self.ring[ch][(i as usize) & self.mask]
    }

    #[inline]
    fn read(&self, ch: usize, pos: f64) -> f32 {
        let i = pos.floor();
        let f = (pos - i) as f32;
        let i = i as i64;
        let a = self.at(ch, i);
        let b = self.at(ch, i + 1);
        a + (b - a) * f
    }

    /// Writes a frame of input without producing output.
    #[inline]
    pub fn push(&mut self, l: f32, r: f32) {
        let i = (self.time as usize) & self.mask;
        self.ring[0][i] = l;
        self.ring[1][i] = r;
        self.time += 1;
    }

    /// The input delayed by the latency: the dry signal that lines up with
    /// [`Psola::process`]'s output. Call after `push`.
    #[inline]
    pub fn dry(&self) -> (f32, f32) {
        let t = self.time - 1 - self.latency as i64;
        (self.at(0, t), self.at(1, t))
    }

    /// Writes a frame and returns the shifted output, calling `spec` once for
    /// each grain, with the grain's centre, for its period and ratios.
    #[inline]
    pub fn process(
        &mut self,
        l: f32,
        r: f32,
        mut spec: impl FnMut(i64) -> GrainSpec,
    ) -> (f32, f32) {
        self.push(l, r);
        let t = self.time - 1 - self.latency as i64;
        let now = t as f64;
        if !self.started {
            self.started = true;
            self.next_syn = now;
            self.last_ana = now;
        }
        // Lay down every grain whose first sample has arrived.
        loop {
            let s = match self.pending {
                Some(s) => s,
                None => {
                    let s = spec(self.next_syn.floor() as i64);
                    self.pending = Some(s);
                    s
                }
            };
            let voiced = s.period > 0.0;
            let period = f64::from(if voiced {
                s.period.clamp(8.0, self.max_period)
            } else {
                self.unvoiced_period
            });
            let ratio = f64::from(s.ratio.clamp(0.5, 2.0));
            let spacing = period / ratio;
            let half = spacing.max(period).min(2.0 * period);
            if now < self.next_syn - half {
                break;
            }
            let syn = self.next_syn;
            // The analysis mark: the latest whole number of periods after
            // the last one that does not pass the synthesis centre.
            let k = ((syn - self.last_ana) / period + 1e-6).floor();
            let mut ana = self.last_ana + k * period;
            if !voiced && (ratio - 1.0).abs() < 1e-3 {
                ana = syn;
            }
            self.last_ana = ana;
            let fmax = 2f32.powf(FORMANT_RANGE / 12.0);
            let grain = Grain {
                syn,
                ana,
                half,
                formant: s.formant.clamp(1.0 / fmax, fmax),
                live: true,
            };
            if let Some(slot) = self.grains.iter_mut().find(|g| !g.live) {
                *slot = grain;
            } else {
                // Full: replace the oldest.
                let oldest = self
                    .grains
                    .iter_mut()
                    .min_by(|a, b| a.syn.total_cmp(&b.syn))
                    .expect("grains is never empty");
                *oldest = grain;
            }
            self.next_syn += spacing;
            self.pending = None;
        }
        let (mut acc_l, mut acc_r, mut wsum) = (0.0f32, 0.0f32, 0.0f32);
        for gi in 0..MAX_GRAINS {
            let g = self.grains[gi];
            if !g.live {
                continue;
            }
            let m = now - g.syn;
            if m >= g.half {
                self.grains[gi].live = false;
                continue;
            }
            if m < -g.half {
                continue;
            }
            let w = 0.5 + 0.5 * fast_sin_turns((m / g.half) as f32 * 0.5 + 0.25);
            let pos = g.ana + m * f64::from(g.formant);
            acc_l += w * self.read(0, pos);
            acc_r += w * self.read(1, pos);
            wsum += w;
        }
        if wsum <= 0.0 {
            return (0.0, 0.0);
        }
        let norm = 1.0 / wsum.max(0.25);
        (acc_l * norm, acc_r * norm)
    }
}

/// Scales by name, as semitone masks from the root (bit n = n semitones up).
pub(crate) const SCALES: &[&str] = &[
    "Chromatic",
    "Major",
    "Minor",
    "Harmonic Minor",
    "Dorian",
    "Major Pentatonic",
    "Minor Pentatonic",
    "Blues",
];

const SCALE_MASKS: [u16; 8] = [
    0b1111_1111_1111,
    0b1010_1011_0101,
    0b0101_1010_1101,
    0b1001_1010_1101,
    0b0110_1010_1101,
    0b0010_1001_0101,
    0b0100_1010_1001,
    0b0100_1110_1001,
];

pub(crate) const KEYS: &[&str] = &[
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// Whether MIDI note `note` belongs to `scale` rooted at `key` (0 = C).
pub(crate) fn in_scale(note: i32, key: usize, scale: usize) -> bool {
    let mask = SCALE_MASKS[scale.min(SCALE_MASKS.len() - 1)];
    let degree = (note - key as i32).rem_euclid(12);
    mask & (1 << degree) != 0
}

/// The scale note nearest `midi` (fractional MIDI note number). Ties go
/// down.
pub(crate) fn nearest_in_scale(midi: f32, key: usize, scale: usize) -> i32 {
    let base = midi.round() as i32;
    let mut best = base;
    let mut best_d = f32::MAX;
    for off in -6..=6 {
        let n = base + off;
        if in_scale(n, key, scale) {
            let d = (n as f32 - midi).abs();
            if d < best_d - 1e-4 {
                best = n;
                best_d = d;
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::testing::{SR, sine};

    #[test]
    fn scale_masks_hold_the_right_degrees() {
        // C major: C D E F G A B.
        let major: Vec<i32> = (60..72).filter(|n| in_scale(*n, 0, 1)).collect();
        assert_eq!(major, [60, 62, 64, 65, 67, 69, 71]);
        // A minor has the same notes.
        let minor: Vec<i32> = (60..72).filter(|n| in_scale(*n, 9, 2)).collect();
        assert_eq!(minor, major);
        // C minor pentatonic: C Eb F G Bb.
        let pent: Vec<i32> = (60..72).filter(|n| in_scale(*n, 0, 6)).collect();
        assert_eq!(pent, [60, 63, 65, 67, 70]);
        // C blues adds the flat fifth.
        let blues: Vec<i32> = (60..72).filter(|n| in_scale(*n, 0, 7)).collect();
        assert_eq!(blues, [60, 63, 65, 66, 67, 70]);
    }

    #[test]
    fn snaps_to_the_nearest_scale_note() {
        assert_eq!(nearest_in_scale(69.4, 0, 0), 69);
        // A# is not in C major: the nearer of A and B wins, ties go down.
        assert_eq!(nearest_in_scale(69.8, 0, 1), 69);
        assert_eq!(nearest_in_scale(70.0, 0, 1), 69);
        assert_eq!(nearest_in_scale(70.4, 0, 1), 71);
    }

    fn detect(freq: f64, amp: f32) -> Option<f32> {
        let mut d = Detector::new();
        d.configure(SR);
        let mut last = None;
        for i in 0..(SR as usize / 4) {
            if let Some(r) = d.push(sine(freq, i, amp)) {
                last = Some(r.period);
            }
        }
        last
    }

    #[test]
    fn detects_the_period_of_a_tone() {
        for freq in [82.4, 110.0, 220.0, 440.0, 880.0] {
            let period = detect(freq, 0.5).unwrap();
            let found = SR / period;
            let cents = 1200.0 * (found as f64 / freq).log2();
            assert!(cents.abs() < 5.0, "{freq} Hz read as {found} Hz");
        }
    }

    #[test]
    fn silence_and_noise_are_unvoiced() {
        assert_eq!(detect(220.0, 0.0), Some(0.0));
        let mut d = Detector::new();
        let mut rng = crate::common::testing::Rng(3);
        let mut voiced = 0;
        let mut total = 0;
        for _ in 0..(SR as usize / 2) {
            if let Some(r) = d.push(rng.next() * 0.5) {
                total += 1;
                voiced += usize::from(r.period > 0.0);
            }
        }
        assert!(
            voiced * 10 < total,
            "{voiced} of {total} noise frames voiced"
        );
    }

    #[test]
    fn the_rotator_at_unity_is_a_short_delay() {
        let mut r = Rotator::new(4_800);
        let mut out = Vec::new();
        for i in 0..4_000 {
            out.push(r.process(sine(440.0, i, 0.5), 1.0, 2_400.0));
        }
        // Phase never moves at a ratio of 1: a fixed delay, full level.
        let peak = out[2_000..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((peak - 0.5).abs() < 0.02, "{peak}");
    }

    #[test]
    fn psola_at_unity_returns_the_delayed_input() {
        let mut p = Psola::new();
        p.configure(SR, SR / MIN_HZ);
        let lat = p.latency();
        let input: Vec<f32> = (0..20_000).map(|i| sine(220.0, i, 0.5)).collect();
        let spec = |_| GrainSpec {
            period: SR / 220.0,
            ratio: 1.0,
            formant: 1.0,
        };
        let out: Vec<f32> = input.iter().map(|&x| p.process(x, x, spec).0).collect();
        for i in (lat + 4_000)..20_000 {
            assert!((out[i] - input[i - lat]).abs() < 1e-3, "{i}");
        }
    }
}
