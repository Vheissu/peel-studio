//! Four-band parametric EQ with high-pass and low-pass cuts.
//!
//! Signal path: high-pass cut, low shelf, two bells, high shelf, low-pass
//! cut, output gain. Every stage is an RBJ biquad (transposed direct form II)
//! whose coefficients ramp over a few milliseconds, so automation and knob
//! drags are click-free. Cuts are Butterworth cascades of 6, 12, 24 or
//! 48 dB/oct. A disabled bell or shelf glides to 0 dB gain before it is
//! skipped, so toggling a band does not click either.
//!
//! Each band can work on the stereo signal or on its mid or side part, and
//! can be dynamic: its own band of the signal is measured, and as that rises
//! above the band's threshold the band's gain moves by up to its range
//! (a negative range ducks the band when it gets loud, like a de-esser; a
//! positive one lifts it). The full range is reached 12 dB above the
//! threshold. Auto gain offsets the output by the average static boost or
//! cut of the bands, so comparing with the bypass is fair. With every band
//! on stereo, no range and auto gain off, the EQ is exactly the static one.

use peel_dsp::biquad::{self, Biquad, Coeffs, FilterKind, StereoBiquad};
use peel_dsp::device::{DeviceDescriptor, DeviceKind, ProcessContext};
use peel_dsp::param::{ParamDescriptor, ParamId, Unit};
use peel_dsp::preset::Preset;
use peel_dsp::util::{Smoothed, db_to_gain};

use crate::common::{Fx, ParamStore, RAMP_SECONDS, SilenceTracker, impl_device, refresh_all};

// Parameter ids. Stable: never renumber, only append.
pub const ID_HP_ENABLE: ParamId = 1;
pub const ID_HP_FREQ: ParamId = 2;
pub const ID_HP_SLOPE: ParamId = 3;
pub const ID_LP_ENABLE: ParamId = 4;
pub const ID_LP_FREQ: ParamId = 5;
pub const ID_LP_SLOPE: ParamId = 6;
pub const ID_OUTPUT: ParamId = 0;
pub const ID_AUTO_GAIN: ParamId = 7;
/// Band `n` (1..=4) parameter ids are `10 * n + {0: enable, 1: freq, 2: gain,
/// 3: q, 4: channel, 5: dynamic range, 6: threshold}`.
pub const fn band_id(band: u32, field: u32) -> ParamId {
    10 * band + field
}

const SLOPES: &[&str] = &["6 dB/oct", "12 dB/oct", "24 dB/oct", "48 dB/oct"];
/// What a band works on.
pub const CHANNELS: &[&str] = &["Stereo", "Mid", "Side"];
/// Decibels above the threshold where a dynamic band reaches its range.
const DYN_KNEE_DB: f32 = 12.0;
/// Samples between dynamic gain updates.
const DYN_CHUNK: usize = 32;

const fn band_extras(
    n: u32,
    group: &'static str,
    mode_key: &'static str,
    range_key: &'static str,
    thr_key: &'static str,
) -> [ParamDescriptor; 3] {
    [
        ParamDescriptor::choice(band_id(n, 4), mode_key, "Channel", group, CHANNELS, 0),
        ParamDescriptor::linear(
            band_id(n, 5),
            range_key,
            "Dynamic",
            group,
            -24.0,
            24.0,
            0.0,
            Unit::Decibels,
        ),
        ParamDescriptor::linear(
            band_id(n, 6),
            thr_key,
            "Threshold",
            group,
            -60.0,
            0.0,
            -30.0,
            Unit::Decibels,
        ),
    ]
}

const X1: [ParamDescriptor; 3] =
    band_extras(1, "Band 1", "band1.mode", "band1.range", "band1.threshold");
const X2: [ParamDescriptor; 3] =
    band_extras(2, "Band 2", "band2.mode", "band2.range", "band2.threshold");
const X3: [ParamDescriptor; 3] =
    band_extras(3, "Band 3", "band3.mode", "band3.range", "band3.threshold");
const X4: [ParamDescriptor; 3] =
    band_extras(4, "Band 4", "band4.mode", "band4.range", "band4.threshold");

#[allow(clippy::too_many_arguments)]
const fn band_params(
    n: u32,
    group: &'static str,
    enable_key: &'static str,
    freq_key: &'static str,
    gain_key: &'static str,
    q_key: &'static str,
    freq: f32,
    q: f32,
) -> [ParamDescriptor; 4] {
    [
        ParamDescriptor::toggle(band_id(n, 0), enable_key, "Enable", group, true),
        ParamDescriptor::log(
            band_id(n, 1),
            freq_key,
            "Freq",
            group,
            20.0,
            20_000.0,
            freq,
            Unit::Hertz,
        ),
        ParamDescriptor::linear(
            band_id(n, 2),
            gain_key,
            "Gain",
            group,
            -24.0,
            24.0,
            0.0,
            Unit::Decibels,
        ),
        ParamDescriptor::log(band_id(n, 3), q_key, "Q", group, 0.1, 18.0, q, Unit::None),
    ]
}

const B1: [ParamDescriptor; 4] = band_params(
    1,
    "Band 1",
    "band1.enable",
    "band1.freq",
    "band1.gain",
    "band1.q",
    100.0,
    0.71,
);
const B2: [ParamDescriptor; 4] = band_params(
    2,
    "Band 2",
    "band2.enable",
    "band2.freq",
    "band2.gain",
    "band2.q",
    400.0,
    1.0,
);
const B3: [ParamDescriptor; 4] = band_params(
    3,
    "Band 3",
    "band3.enable",
    "band3.freq",
    "band3.gain",
    "band3.q",
    2_500.0,
    1.0,
);
const B4: [ParamDescriptor; 4] = band_params(
    4,
    "Band 4",
    "band4.enable",
    "band4.freq",
    "band4.gain",
    "band4.q",
    8_000.0,
    0.71,
);

/// Number of parameters; `eq_response_db` expects a slice of this length.
pub const PARAM_COUNT: usize = 36;

static PARAMS: [ParamDescriptor; PARAM_COUNT] = [
    ParamDescriptor::toggle(ID_HP_ENABLE, "hp.enable", "Enable", "Low Cut", false),
    ParamDescriptor::log(
        ID_HP_FREQ,
        "hp.freq",
        "Freq",
        "Low Cut",
        20.0,
        2_000.0,
        80.0,
        Unit::Hertz,
    ),
    ParamDescriptor::choice(ID_HP_SLOPE, "hp.slope", "Slope", "Low Cut", SLOPES, 1),
    // Projects store values by key, so the descriptor order is free to
    // change; ids never move.
    B1[0],
    B1[1],
    B1[2],
    B1[3],
    X1[0],
    X1[1],
    X1[2],
    B2[0],
    B2[1],
    B2[2],
    B2[3],
    X2[0],
    X2[1],
    X2[2],
    B3[0],
    B3[1],
    B3[2],
    B3[3],
    X3[0],
    X3[1],
    X3[2],
    B4[0],
    B4[1],
    B4[2],
    B4[3],
    X4[0],
    X4[1],
    X4[2],
    ParamDescriptor::toggle(ID_LP_ENABLE, "lp.enable", "Enable", "High Cut", false),
    ParamDescriptor::log(
        ID_LP_FREQ,
        "lp.freq",
        "Freq",
        "High Cut",
        1_000.0,
        20_000.0,
        18_000.0,
        Unit::Hertz,
    ),
    ParamDescriptor::choice(ID_LP_SLOPE, "lp.slope", "Slope", "High Cut", SLOPES, 1),
    ParamDescriptor::linear(
        ID_OUTPUT,
        "output",
        "Gain",
        "Output",
        -24.0,
        24.0,
        0.0,
        Unit::Decibels,
    ),
    ParamDescriptor::toggle(ID_AUTO_GAIN, "auto_gain", "Auto Gain", "Output", false),
];

pub static DESCRIPTOR: DeviceDescriptor = DeviceDescriptor {
    type_id: "peel.fx.eq",
    name: "EQ",
    description: "Four-band parametric equalizer with dynamic and mid/side bands",
    category: "EQ",
    kind: DeviceKind::Effect,
    version: 1,
    params: &PARAMS,
};

pub static PRESETS: [Preset; 8] = [
    Preset {
        name: "Flat",
        params: &[],
    },
    Preset {
        name: "Clean Low End",
        params: &[
            ("hp.enable", 1.0),
            ("hp.freq", 30.0),
            ("hp.slope", 2.0),
            ("band1.gain", 2.0),
            ("band1.freq", 70.0),
            ("band2.gain", -3.0),
            ("band2.freq", 300.0),
            ("band2.q", 1.2),
        ],
    },
    Preset {
        name: "Vocal Presence",
        params: &[
            ("hp.enable", 1.0),
            ("hp.freq", 90.0),
            ("band2.gain", -2.5),
            ("band2.freq", 280.0),
            ("band3.gain", 3.0),
            ("band3.freq", 3_200.0),
            ("band3.q", 0.9),
            ("band4.gain", 2.5),
            ("band4.freq", 11_000.0),
        ],
    },
    Preset {
        name: "Air",
        params: &[
            ("band4.gain", 4.0),
            ("band4.freq", 10_000.0),
            ("band3.gain", 1.5),
            ("band3.freq", 5_500.0),
            ("band3.q", 0.7),
        ],
    },
    Preset {
        name: "Telephone",
        params: &[
            ("hp.enable", 1.0),
            ("hp.freq", 450.0),
            ("hp.slope", 2.0),
            ("lp.enable", 1.0),
            ("lp.freq", 3_400.0),
            ("lp.slope", 2.0),
            ("band3.gain", 4.0),
            ("band3.freq", 1_500.0),
            ("band3.q", 1.5),
        ],
    },
    Preset {
        name: "De-Ess",
        params: &[
            ("band3.freq", 6_500.0),
            ("band3.q", 2.0),
            ("band3.range", -8.0),
            ("band3.threshold", -32.0),
        ],
    },
    Preset {
        name: "Tame Low End",
        params: &[
            ("band1.freq", 120.0),
            ("band1.range", -6.0),
            ("band1.threshold", -24.0),
            ("band2.freq", 250.0),
            ("band2.q", 1.4),
            ("band2.range", -4.0),
            ("band2.threshold", -30.0),
        ],
    },
    Preset {
        name: "Wide Air",
        params: &[
            ("hp.enable", 1.0),
            ("hp.freq", 30.0),
            ("band1.freq", 150.0),
            ("band1.mode", 2.0),
            ("band1.gain", -6.0),
            ("band4.mode", 2.0),
            ("band4.gain", 4.0),
            ("band4.freq", 9_000.0),
            ("auto_gain", 1.0),
        ],
    },
];

/// Butterworth order for a slope choice index.
fn slope_order(choice: f32) -> u32 {
    match choice as u32 {
        0 => 1,
        1 => 2,
        2 => 4,
        _ => 8,
    }
}

fn filter_kind(band: u32) -> FilterKind {
    match band {
        1 => FilterKind::LowShelf,
        4 => FilterKind::HighShelf,
        _ => FilterKind::Peak,
    }
}

/// Plain value of the parameter with `id` in an index-ordered slice.
fn pv(params: &[f32], id: ParamId) -> f32 {
    match PARAMS.iter().position(|p| p.id == id) {
        Some(i) => params.get(i).copied().unwrap_or(PARAMS[i].default),
        None => 0.0,
    }
}

fn band_coeffs_from(params: &[f32], band: u32, sample_rate: f32) -> Option<Coeffs> {
    if pv(params, band_id(band, 0)) < 0.5 {
        return None;
    }
    Some(Coeffs::design(
        filter_kind(band),
        sample_rate,
        pv(params, band_id(band, 1)),
        pv(params, band_id(band, 3)),
        pv(params, band_id(band, 2)),
    ))
}

fn cut_sections(
    params: &[f32],
    highpass: bool,
    sample_rate: f32,
    out: &mut [Coeffs; 4],
) -> Option<usize> {
    let (en, fr, sl) = if highpass {
        (ID_HP_ENABLE, ID_HP_FREQ, ID_HP_SLOPE)
    } else {
        (ID_LP_ENABLE, ID_LP_FREQ, ID_LP_SLOPE)
    };
    if pv(params, en) < 0.5 {
        return None;
    }
    Some(biquad::butterworth(
        highpass,
        slope_order(pv(params, sl)),
        sample_rate,
        pv(params, fr),
        out,
    ))
}

/// Magnitude response of one band in dB at `freq` Hz.
///
/// `band` is 1..=4. `params` is the plain value of every EQ parameter in
/// descriptor order (`DESCRIPTOR.params[i]` is described by `params[i]`; see
/// [`crate::read_params`]). Returns 0 dB for a disabled band.
pub fn eq_band_response_db(params: &[f32], band: u32, sample_rate: f32, freq: f32) -> f32 {
    band_coeffs_from(params, band.clamp(1, 4), sample_rate)
        .map_or(0.0, |c| c.magnitude_db(sample_rate, freq))
}

/// Total magnitude response of the EQ in dB at `freq` Hz, including the
/// output gain. This evaluates the same coefficients the audio path uses, so
/// a UI can draw the curve with it. `params` is the plain value of every
/// parameter in descriptor order (`DESCRIPTOR.params[i]` is described by
/// `params[i]`; see [`crate::read_params`]). Missing entries fall back to
/// the descriptor default, so a short slice is safe.
pub fn eq_response_db(params: &[f32], sample_rate: f32, freq: f32) -> f32 {
    let mut db = pv(params, ID_OUTPUT) + auto_gain_db(params, sample_rate);
    let mut sections = [Coeffs::IDENTITY; 4];
    for highpass in [true, false] {
        if let Some(n) = cut_sections(params, highpass, sample_rate, &mut sections) {
            db += sections[..n]
                .iter()
                .map(|c| c.magnitude_db(sample_rate, freq))
                .sum::<f32>();
        }
    }
    for band in 1..=4 {
        db += eq_band_response_db(params, band, sample_rate, freq);
    }
    db
}

/// The output offset auto gain applies, in dB: minus the bands' average
/// static response over 40 Hz..16 kHz on a log scale. 0 when auto gain is
/// off. The cuts are left out: they remove what should not be there.
pub fn auto_gain_db(params: &[f32], sample_rate: f32) -> f32 {
    if pv(params, ID_AUTO_GAIN) < 0.5 {
        return 0.0;
    }
    const POINTS: usize = 24;
    let (lo, hi) = (40.0f32.ln(), 16_000.0f32.min(sample_rate * 0.45).ln());
    let mut sum = 0.0;
    for i in 0..POINTS {
        let f = (lo + (hi - lo) * i as f32 / (POINTS - 1) as f32).exp();
        for band in 1..=4 {
            sum += eq_band_response_db(params, band, sample_rate, f);
        }
    }
    -(sum / POINTS as f32).clamp(-24.0, 24.0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Channel {
    Stereo,
    Mid,
    Side,
}

struct Band {
    filter: StereoBiquad,
    enabled: bool,
    channel: Channel,
    /// Dynamic range in dB (0: static).
    range: f32,
    threshold: f32,
    /// The static settings the dynamic gain moves from.
    freq: f32,
    q: f32,
    gain: f32,
    /// Band-pass on the detection signal.
    detect: Biquad,
    /// Detected band level, linear peak.
    env: f32,
    /// Gain last designed for the dynamic path, in dB.
    applied: f32,
}

impl Band {
    fn new() -> Band {
        Band {
            filter: StereoBiquad::default(),
            enabled: false,
            channel: Channel::Stereo,
            range: 0.0,
            threshold: -30.0,
            freq: 1_000.0,
            q: 1.0,
            gain: 0.0,
            detect: Biquad::default(),
            env: 0.0,
            applied: f32::NAN,
        }
    }

    fn dynamic(&self) -> bool {
        self.enabled && self.range != 0.0
    }
}

/// Four-band parametric EQ. See the module docs.
pub struct Eq {
    store: ParamStore,
    sample_rate: f32,
    hp: [StereoBiquad; 4],
    lp: [StereoBiquad; 4],
    bands: [Band; 4],
    gain: Smoothed,
    silence: SilenceTracker,
    /// Envelope coefficients for dynamic bands.
    attack: f32,
    release: f32,
    /// Samples since the last dynamic gain update, so updates fall on the
    /// same samples whatever the block size.
    phase: usize,
}

impl Default for Eq {
    fn default() -> Self {
        Eq::new()
    }
}

impl Eq {
    pub fn new() -> Eq {
        let mut eq = Eq {
            store: ParamStore::new(&DESCRIPTOR),
            sample_rate: 48_000.0,
            hp: [StereoBiquad::default(); 4],
            lp: [StereoBiquad::default(); 4],
            bands: [Band::new(), Band::new(), Band::new(), Band::new()],
            gain: Smoothed::new(1.0),
            silence: SilenceTracker::default(),
            attack: 0.0,
            release: 0.0,
            phase: 0,
        };
        Fx::setup(&mut eq, 48_000.0, 512);
        eq
    }

    fn update_cut(&mut self, highpass: bool) {
        let mut sections = [Coeffs::IDENTITY; 4];
        let params = self.store.values();
        let used = cut_sections(params, highpass, self.sample_rate, &mut sections);
        let filters = if highpass { &mut self.hp } else { &mut self.lp };
        let n = used.unwrap_or(0);
        for (i, f) in filters.iter_mut().enumerate() {
            f.set_target(if i < n { sections[i] } else { Coeffs::IDENTITY });
        }
    }

    fn update_band(&mut self, band: u32) {
        let params = self.store.values();
        let enabled = pv(params, band_id(band, 0)) >= 0.5;
        let kind = filter_kind(band);
        // A disabled band glides to 0 dB so the switch is click-free.
        let gain = if enabled {
            pv(params, band_id(band, 2))
        } else {
            0.0
        };
        let freq = pv(params, band_id(band, 1));
        let q = pv(params, band_id(band, 3));
        let channel = match pv(params, band_id(band, 4)).round() as u32 {
            1 => Channel::Mid,
            2 => Channel::Side,
            _ => Channel::Stereo,
        };
        let range = pv(params, band_id(band, 5));
        let threshold = pv(params, band_id(band, 6));
        let sr = self.sample_rate;
        let c = Coeffs::design(kind, sr, freq, q, gain);
        let b = &mut self.bands[band as usize - 1];
        if b.channel != channel {
            // The filter's state belongs to the other signal now.
            b.filter.reset();
            b.channel = channel;
        }
        b.enabled = enabled;
        b.range = if range.is_finite() { range } else { 0.0 };
        b.threshold = threshold;
        (b.freq, b.q, b.gain) = (freq, q, gain);
        // Shelves listen to what they shape: below or above their corner.
        let detect_kind = match kind {
            FilterKind::LowShelf => FilterKind::LowPass,
            FilterKind::HighShelf => FilterKind::HighPass,
            _ => FilterKind::BandPass,
        };
        b.detect.coeffs = Coeffs::design(detect_kind, sr, freq, q.max(0.5), 0.0);
        if b.dynamic() {
            // Follow the detector quickly; it is smoothed by its envelope.
            b.filter.set_ramp_samples(DYN_CHUNK as u32);
            b.applied = f32::NAN;
        } else {
            b.filter.set_ramp_time(sr, 0.006);
            b.filter.set_target(c);
        }
    }

    fn update_gain(&mut self) {
        let params = self.store.values();
        let db = pv(params, ID_OUTPUT) + auto_gain_db(params, self.sample_rate);
        self.gain.set_target(db_to_gain(db));
    }

    /// Mid/side, dynamic or both: in segments that end where a dynamic
    /// gain update is due, band by band.
    fn render_bands_flexible(&mut self, left: &mut [f32], right: &mut [f32]) {
        let (attack, release) = (self.attack, self.release);
        let sr = self.sample_rate;
        let n = left.len().min(right.len());
        let mut pos = 0;
        while pos < n {
            let len = (n - pos).min(DYN_CHUNK - self.phase);
            let due = self.phase == 0;
            let l = &mut left[pos..pos + len];
            let r = &mut right[pos..pos + len];
            for (i, b) in self.bands.iter_mut().enumerate() {
                if !b.enabled && !b.filter.is_ramping() {
                    b.filter.reset();
                    continue;
                }
                if b.dynamic() {
                    if due {
                        let env_db = 20.0 * b.env.max(1e-9).log10();
                        let amount = ((env_db - b.threshold) / DYN_KNEE_DB).clamp(0.0, 1.0);
                        let gain = (b.gain + b.range * amount).clamp(-30.0, 30.0);
                        if b.applied.is_nan() || (gain - b.applied).abs() > 0.05 {
                            b.applied = gain;
                            let kind = filter_kind(i as u32 + 1);
                            b.filter
                                .set_target(Coeffs::design(kind, sr, b.freq, b.q, gain));
                        }
                    }
                    for (x, y) in l.iter().zip(r.iter()) {
                        let probe = match b.channel {
                            Channel::Stereo | Channel::Mid => 0.5 * (x + y),
                            Channel::Side => 0.5 * (x - y),
                        };
                        let level = b.detect.process(probe).abs();
                        let k = if level > b.env { attack } else { release };
                        b.env += (level - b.env) * k;
                    }
                }
                match b.channel {
                    Channel::Stereo => b.filter.process_block(l, r),
                    Channel::Mid | Channel::Side => {
                        for (x, y) in l.iter_mut().zip(r.iter_mut()) {
                            let m = 0.5 * (*x + *y);
                            let s = 0.5 * (*x - *y);
                            let (m, s) = match b.channel {
                                Channel::Mid => (b.filter.process(m, 0.0).0, s),
                                _ => (m, b.filter.process(0.0, s).1),
                            };
                            *x = m + s;
                            *y = m - s;
                        }
                    }
                }
            }
            self.phase = (self.phase + len) % DYN_CHUNK;
            pos += len;
        }
    }
}

impl Fx for Eq {
    fn store(&self) -> &ParamStore {
        &self.store
    }

    fn store_mut(&mut self) -> &mut ParamStore {
        &mut self.store
    }

    fn setup(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate.max(8_000.0);
        let ramp = |f: &mut StereoBiquad| f.set_ramp_time(sample_rate, 0.006);
        self.hp.iter_mut().for_each(ramp);
        self.lp.iter_mut().for_each(ramp);
        self.bands.iter_mut().for_each(|b| ramp(&mut b.filter));
        self.gain.set_ramp(sample_rate, RAMP_SECONDS);
        // 3 ms attack, 120 ms release for dynamic bands.
        self.attack = 1.0 - (-1.0 / (0.003 * self.sample_rate)).exp();
        self.release = 1.0 - (-1.0 / (0.120 * self.sample_rate)).exp();
        refresh_all(self);
        // Snap everything to the stored values: no ramp from stale state.
        for f in self.hp.iter_mut().chain(self.lp.iter_mut()) {
            let t = f.target();
            f.set_immediate(t);
        }
        for b in &mut self.bands {
            let t = b.filter.target();
            b.filter.set_immediate(t);
        }
        let g = db_to_gain(
            self.store.get(ID_OUTPUT) + auto_gain_db(self.store.values(), self.sample_rate),
        );
        self.gain.set_immediate(g);
        self.clear();
    }

    fn param_changed(&mut self, id: ParamId, _value: f32) {
        match id {
            ID_HP_ENABLE | ID_HP_FREQ | ID_HP_SLOPE => self.update_cut(true),
            ID_LP_ENABLE | ID_LP_FREQ | ID_LP_SLOPE => self.update_cut(false),
            ID_OUTPUT | ID_AUTO_GAIN => self.update_gain(),
            _ => {
                let band = id / 10;
                if (1..=4).contains(&band) {
                    self.update_band(band);
                    // Auto gain follows the bands' static settings.
                    if self.store.get(ID_AUTO_GAIN) >= 0.5 {
                        self.update_gain();
                    }
                }
            }
        }
    }

    fn clear(&mut self) {
        for f in self.hp.iter_mut().chain(self.lp.iter_mut()) {
            f.reset();
        }
        for b in &mut self.bands {
            b.filter.reset();
            b.detect.reset();
            b.env = 0.0;
            b.applied = f32::NAN;
        }
        self.phase = 0;
        self.silence.reset();
    }

    fn render(&mut self, _ctx: &ProcessContext, left: &mut [f32], right: &mut [f32]) {
        self.silence.feed(left, right);
        // Unused cut sections sit at identity and cost nothing.
        for f in &mut self.hp {
            f.process_block(left, right);
        }
        let flexible = self
            .bands
            .iter()
            .any(|b| b.channel != Channel::Stereo || b.dynamic());
        if flexible {
            self.render_bands_flexible(left, right);
        } else {
            for b in &mut self.bands {
                if !b.enabled && !b.filter.is_ramping() {
                    b.filter.reset();
                    continue;
                }
                b.filter.process_block(left, right);
            }
            self.phase = (self.phase + left.len()) % DYN_CHUNK;
        }
        for f in &mut self.lp {
            f.process_block(left, right);
        }
        if self.gain.is_smoothing() || (self.gain.value() - 1.0).abs() > 1e-6 {
            for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                let g = self.gain.next();
                *l *= g;
                *r *= g;
            }
        }
    }

    fn tail(&self) -> Option<f32> {
        // Resonant low-frequency bells ring for a short while.
        Some(0.5)
    }

    fn silent(&self) -> bool {
        self.silence.quiet_for((self.sample_rate * 0.5) as u32)
    }
}

impl_device!(Eq, DESCRIPTOR);

#[cfg(test)]
mod tests {
    use super::*;
    use peel_dsp::device::Device;

    fn run_sine(eq: &mut Eq, freq: f32, sr: f32) -> f32 {
        let n = (sr as usize) / 2;
        let mut l: Vec<f32> = (0..n)
            .map(|i| (std::f32::consts::TAU * freq * i as f32 / sr).sin())
            .collect();
        let mut r = l.clone();
        let ctx = ProcessContext::new(sr);
        for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            eq.process(&ctx, &[], cl, cr);
        }
        l[n / 2..].iter().fold(0.0f32, |m, v| m.max(v.abs()))
    }

    #[test]
    fn descriptor_is_consistent() {
        let ids: std::collections::HashSet<_> = PARAMS.iter().map(|p| p.id).collect();
        assert_eq!(ids.len(), PARAMS.len());
        let keys: std::collections::HashSet<_> = PARAMS.iter().map(|p| p.key).collect();
        assert_eq!(keys.len(), PARAMS.len());
        assert_eq!(DESCRIPTOR.params.len(), PARAM_COUNT);
    }

    #[test]
    fn response_function_matches_audio_path_at_band_centers() {
        let sr = 48_000.0;
        let mut eq = Eq::new();
        eq.prepare(sr, 256);
        let setup = [
            (1, 120.0, 6.0, 0.8),
            (2, 500.0, -5.0, 1.4),
            (3, 3_000.0, 7.5, 2.0),
            (4, 9_000.0, -4.0, 0.9),
        ];
        for (band, f, g, q) in setup {
            eq.set_param(band_id(band, 1), f);
            eq.set_param(band_id(band, 2), g);
            eq.set_param(band_id(band, 3), q);
        }
        eq.prepare(sr, 256); // snap smoothers
        let values: Vec<f32> = DESCRIPTOR.params.iter().map(|p| eq.param(p.id)).collect();
        for (band, f, g, _q) in setup {
            // Each band alone reaches its gain at its center (shelves reach
            // half their gain there).
            let alone = eq_band_response_db(&values, band, sr, f);
            let expected = if band == 1 || band == 4 { g * 0.5 } else { g };
            assert!(
                (alone - expected).abs() < 0.5,
                "band {band}: {alone} vs {expected}"
            );
            // The audio path agrees with the analytic total.
            let analytic = eq_response_db(&values, sr, f);
            let measured = {
                let mut e = Eq::new();
                for p in DESCRIPTOR.params {
                    e.set_param(p.id, eq.param(p.id));
                }
                e.prepare(sr, 256);
                20.0 * run_sine(&mut e, f, sr).log10()
            };
            assert!(
                (analytic - measured).abs() < 0.3,
                "band {band}: analytic {analytic} measured {measured}"
            );
        }
    }

    #[test]
    fn peak_bands_hit_configured_gain_at_center() {
        let sr = 44_100.0;
        for (band, g) in [(2u32, 9.0f32), (3, -9.0)] {
            let mut eq = Eq::new();
            eq.set_param(band_id(band, 1), 1_234.0);
            eq.set_param(band_id(band, 2), g);
            eq.prepare(sr, 256);
            let m = 20.0 * run_sine(&mut eq, 1_234.0, sr).log10();
            assert!((m - g).abs() < 0.5, "{m} vs {g}");
        }
    }

    #[test]
    fn cuts_roll_off() {
        let sr = 48_000.0;
        let mut eq = Eq::new();
        eq.set_param(ID_HP_ENABLE, 1.0);
        eq.set_param(ID_HP_FREQ, 1_000.0);
        eq.set_param(ID_HP_SLOPE, 2.0);
        eq.set_param(ID_LP_ENABLE, 1.0);
        eq.set_param(ID_LP_FREQ, 4_000.0);
        eq.set_param(ID_LP_SLOPE, 3.0);
        eq.prepare(sr, 256);
        let values: Vec<f32> = DESCRIPTOR.params.iter().map(|p| eq.param(p.id)).collect();
        assert!((eq_response_db(&values, sr, 1_000.0) + 3.0).abs() < 0.3);
        assert!((eq_response_db(&values, sr, 4_000.0) + 3.0).abs() < 0.3);
        // 24 dB/oct high-pass: one octave down is about -24 dB.
        assert!((eq_response_db(&values, sr, 500.0) + 24.0).abs() < 2.0);
        let m = 20.0 * run_sine(&mut eq, 250.0, sr).log10();
        assert!(m < -45.0, "{m}");
        let m = 20.0 * run_sine(&mut eq, 12_000.0, sr).log10();
        assert!(m < -60.0, "{m}");
        let m = 20.0 * run_sine(&mut eq, 2_000.0, sr).log10();
        assert!(m.abs() < 1.0, "{m}");
    }

    #[test]
    fn default_eq_is_transparent() {
        let sr = 48_000.0;
        let mut eq = Eq::new();
        eq.prepare(sr, 256);
        for f in [50.0, 1_000.0, 15_000.0] {
            let m = 20.0 * run_sine(&mut eq, f, sr).log10();
            assert!(m.abs() < 0.01, "{f}: {m}");
        }
    }

    fn render(eq: &mut Eq, l: &mut [f32], r: &mut [f32], sr: f32) {
        let ctx = ProcessContext::new(sr);
        for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            eq.process(&ctx, &[], cl, cr);
        }
    }

    fn peak(buf: &[f32]) -> f32 {
        buf[buf.len() / 2..]
            .iter()
            .fold(0.0f32, |m, v| m.max(v.abs()))
    }

    fn sine(freq: f32, amp: f32, sr: f32) -> Vec<f32> {
        (0..(sr as usize) / 2)
            .map(|i| amp * (std::f32::consts::TAU * freq * i as f32 / sr).sin())
            .collect()
    }

    #[test]
    fn a_mid_band_leaves_the_sides_alone() {
        let sr = 48_000.0;
        let mut eq = Eq::new();
        eq.set_param(band_id(3, 1), 1_000.0);
        eq.set_param(band_id(3, 2), 12.0);
        eq.set_param(band_id(3, 4), 1.0);
        eq.prepare(sr, 256);
        // Mono (all mid) is lifted 12 dB.
        let mut l = sine(1_000.0, 0.1, sr);
        let mut r = l.clone();
        render(&mut eq, &mut l, &mut r, sr);
        let db = 20.0 * (peak(&l) / 0.1).log10();
        assert!((db - 12.0).abs() < 0.5, "mid {db}");
        // Opposite channels (all side) pass untouched.
        eq.clear();
        let mut l = sine(1_000.0, 0.1, sr);
        let mut r: Vec<f32> = l.iter().map(|x| -x).collect();
        render(&mut eq, &mut l, &mut r, sr);
        assert!((peak(&l) - 0.1).abs() < 1e-3 && (peak(&r) - 0.1).abs() < 1e-3);
        // A side band does the opposite.
        eq.set_param(band_id(3, 4), 2.0);
        eq.clear();
        let mut l = sine(1_000.0, 0.1, sr);
        let mut r = l.clone();
        render(&mut eq, &mut l, &mut r, sr);
        assert!((peak(&l) - 0.1).abs() < 1e-3, "mono passes a side band");
    }

    #[test]
    fn a_dynamic_band_ducks_only_loud_signals() {
        let sr = 48_000.0;
        let mut eq = Eq::new();
        eq.set_param(band_id(3, 1), 5_000.0);
        eq.set_param(band_id(3, 3), 2.0);
        eq.set_param(band_id(3, 5), -12.0);
        eq.set_param(band_id(3, 6), -40.0);
        eq.prepare(sr, 256);
        // Loud: well past the knee, the full 12 dB comes off.
        let mut l = sine(5_000.0, 0.5, sr);
        let mut r = l.clone();
        render(&mut eq, &mut l, &mut r, sr);
        let db = 20.0 * (peak(&l) / 0.5).log10();
        assert!((db + 12.0).abs() < 1.0, "loud {db}");
        // Quiet (below the threshold): untouched.
        eq.clear();
        let mut l = sine(5_000.0, 0.001, sr);
        let mut r = l.clone();
        render(&mut eq, &mut l, &mut r, sr);
        let db = 20.0 * (peak(&l) / 0.001).log10();
        assert!(db.abs() < 0.2, "quiet {db}");
        // Other frequencies do not trigger it.
        eq.clear();
        let mut l = sine(200.0, 0.5, sr);
        let mut r = l.clone();
        render(&mut eq, &mut l, &mut r, sr);
        let db = 20.0 * (peak(&l) / 0.5).log10();
        assert!(db.abs() < 0.3, "off-band {db}");
    }

    #[test]
    fn dynamic_output_does_not_depend_on_the_block_size() {
        let sr = 48_000.0;
        let input: Vec<f32> = (0..20_000)
            .map(|i| {
                let t = i as f32 / sr;
                (std::f32::consts::TAU * 4_000.0 * t).sin() * (0.05 + 0.5 * (t * 7.0).sin().abs())
            })
            .collect();
        let run = |block: usize| {
            let mut eq = Eq::new();
            eq.set_param(band_id(3, 1), 4_000.0);
            eq.set_param(band_id(3, 5), -9.0);
            eq.set_param(band_id(3, 6), -30.0);
            eq.set_param(band_id(2, 4), 2.0);
            eq.set_param(band_id(2, 2), 3.0);
            eq.prepare(sr, 4096);
            let mut l = input.clone();
            let mut r: Vec<f32> = input.iter().map(|x| x * 0.5).collect();
            let ctx = ProcessContext::new(sr);
            for (cl, cr) in l.chunks_mut(block).zip(r.chunks_mut(block)) {
                eq.process(&ctx, &[], cl, cr);
            }
            (l, r)
        };
        let reference = run(256);
        for block in [1, 7, 33, 1000] {
            assert!(run(block) == reference, "block {block}");
        }
    }

    #[test]
    fn auto_gain_offsets_the_average_boost() {
        let sr = 48_000.0;
        let mut eq = Eq::new();
        eq.set_param(band_id(2, 2), 6.0);
        eq.set_param(band_id(2, 3), 0.3);
        eq.set_param(ID_AUTO_GAIN, 1.0);
        eq.prepare(sr, 256);
        let values: Vec<f32> = DESCRIPTOR.params.iter().map(|p| eq.param(p.id)).collect();
        let offset = auto_gain_db(&values, sr);
        assert!(offset < -1.0 && offset > -6.0, "{offset}");
        // The drawn curve includes it, and the audio agrees.
        let analytic = eq_response_db(&values, sr, 400.0);
        let measured = 20.0 * run_sine(&mut eq, 400.0, sr).log10();
        assert!(
            (analytic - measured).abs() < 0.3,
            "{analytic} vs {measured}"
        );
        // Off, it is gone.
        eq.set_param(ID_AUTO_GAIN, 0.0);
        let values: Vec<f32> = DESCRIPTOR.params.iter().map(|p| eq.param(p.id)).collect();
        assert_eq!(auto_gain_db(&values, sr), 0.0);
    }

    #[test]
    fn output_gain_and_band_toggle_are_smooth() {
        let sr = 48_000.0;
        let mut eq = Eq::new();
        eq.set_param(band_id(2, 2), 12.0);
        eq.set_param(band_id(2, 1), 200.0);
        eq.prepare(sr, 256);
        let ctx = ProcessContext::new(sr);
        let mut prev = 0.0f32;
        let mut worst = 0.0f32;
        for block in 0..40 {
            let mut l: Vec<f32> = (0..256)
                .map(|i| {
                    (std::f32::consts::TAU * 200.0 * (block * 256 + i) as f32 / sr).sin() * 0.3
                })
                .collect();
            let mut r = l.clone();
            if block == 20 {
                eq.set_param(band_id(2, 0), 0.0);
            }
            eq.process(&ctx, &[], &mut l, &mut r);
            for v in l {
                worst = worst.max((v - prev).abs());
                prev = v;
            }
        }
        // 200 Hz at 0.3 * 4x gain: slope per sample is tiny; a click would
        // be far larger.
        assert!(worst < 0.1, "{worst}");
        // After disabling, the band is flat again.
        let m = 20.0 * run_sine(&mut eq, 200.0, sr).log10();
        assert!(m.abs() < 0.1, "{m}");
    }
}
