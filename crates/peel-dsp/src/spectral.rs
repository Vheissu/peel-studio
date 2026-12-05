//! Short-time spectra of audio, and edits made in them.
//!
//! [`column`] gives the magnitudes of one windowed frame, for drawing a
//! spectrogram. [`edit_band`] takes a stretch of samples apart into
//! overlapping frames, changes a band of frequencies in the frames over
//! the stretch and puts the frames back together. Frames it leaves alone
//! come back as they were (Hann windows at a quarter-frame hop sum to a
//! constant), so only the box that was edited changes.

use std::f32::consts::PI;

/// The longest frame edits use: about 43 ms at 48 kHz, fine enough in
/// frequency for a hum or a whistle.
pub const FRAME: usize = 2048;

/// In-place radix-2 FFT of `re` + i·`im` (length a power of two). With
/// `inverse`, the inverse transform, scaled by 1/n.
pub fn fft(re: &mut [f32], im: &mut [f32], inverse: bool) {
    let n = re.len();
    debug_assert!(n.is_power_of_two() && im.len() == n);
    if n < 2 {
        return;
    }
    let bits = n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if j > i {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let sign = if inverse { 1.0 } else { -1.0 };
    let mut len = 2;
    while len <= n {
        let angle = sign * 2.0 * PI / len as f32;
        let (wi, wr) = angle.sin_cos();
        for start in (0..n).step_by(len) {
            let (mut tr, mut ti) = (1.0f32, 0.0f32);
            for j in 0..len / 2 {
                let a = start + j;
                let b = a + len / 2;
                let br = re[b] * tr - im[b] * ti;
                let bi = re[b] * ti + im[b] * tr;
                re[b] = re[a] - br;
                im[b] = im[a] - bi;
                re[a] += br;
                im[a] += bi;
                (tr, ti) = (tr * wr - ti * wi, tr * wi + ti * wr);
            }
        }
        len *= 2;
    }
    if inverse {
        let k = 1.0 / n as f32;
        re.iter_mut().for_each(|x| *x *= k);
        im.iter_mut().for_each(|x| *x *= k);
    }
}

fn hann(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / n as f32).cos())
        .collect()
}

/// Magnitudes of the `size`-sample Hann-windowed frame centred on sample
/// `center` of `x` (zero outside it): `size / 2 + 1` bins, scaled so a
/// full-scale sine reads about 1.
pub fn column(x: &[f32], center: usize, size: usize) -> Vec<f32> {
    let mut frame = vec![0.0; size];
    let start = center as isize - (size / 2) as isize;
    for (i, f) in frame.iter_mut().enumerate() {
        let k = start + i as isize;
        if k >= 0 && (k as usize) < x.len() {
            *f = x[k as usize];
        }
    }
    let mut out = vec![0.0; size / 2 + 1];
    let mut spare = vec![0.0; size / 2 + 1];
    Columns::new(size).pair(&frame, &frame, &mut out, &mut spare);
    out
}

/// Works out spectrum columns for drawing, two frames per transform, with
/// its window and buffers kept between calls.
pub struct Columns {
    size: usize,
    window: Vec<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
}

impl Columns {
    /// For frames of `size` samples (a power of two).
    pub fn new(size: usize) -> Columns {
        Columns {
            size,
            window: hann(size),
            re: vec![0.0; size],
            im: vec![0.0; size],
        }
    }

    pub fn size(&self) -> usize {
        self.size
    }

    /// The magnitudes of frames `a` and `b` (`size` samples each, not yet
    /// windowed) into `out_a` and `out_b` (`size / 2 + 1` each), scaled so
    /// a full-scale sine reads about 1.
    pub fn pair(&mut self, a: &[f32], b: &[f32], out_a: &mut [f32], out_b: &mut [f32]) {
        let n = self.size;
        // One complex transform of a + i·b holds both real spectra.
        for i in 0..n {
            self.re[i] = a[i] * self.window[i];
            self.im[i] = b[i] * self.window[i];
        }
        fft(&mut self.re, &mut self.im, false);
        let scale = 2.0 / n as f32;
        for k in 0..=n / 2 {
            let m = (n - k) % n;
            let (zr, zi) = (self.re[k], self.im[k]);
            let (wr, wi) = (self.re[m], -self.im[m]);
            // A = (Z[k] + conj Z[n-k]) / 2, B = (Z[k] - conj Z[n-k]) / 2i.
            out_a[k] = ((zr + wr).powi(2) + (zi + wi).powi(2)).sqrt() * scale;
            out_b[k] = ((zr - wr).powi(2) + (zi - wi).powi(2)).sqrt() * scale;
        }
    }
}

/// What [`edit_band`] does to the band.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BandEdit {
    /// Fills the band from the sound just before and after the stretch:
    /// each frequency is brought down to a level that runs smoothly from
    /// one side to the other. Nothing is made louder.
    Repair,
    /// Multiplies the band by this gain.
    Gain(f32),
}

/// Changes frequencies `band` (Hz; all of them when `None`) of samples
/// `range` of `x`, at `rate`. Samples up to a frame either side of the
/// range can change a little, as the edited frames overlap them. Returns
/// false when nothing changed, or when a repair has no sound beside the
/// range to repair from.
///
/// Frames are worked through one at a time and written back as soon as no
/// later frame reaches them, so a band can be lowered across an hour of
/// audio in little memory.
pub fn edit_band(
    x: &mut [f32],
    rate: f32,
    range: (usize, usize),
    band: Option<(f32, f32)>,
    edit: BandEdit,
) -> bool {
    let n = x.len();
    let (a, b) = (range.0.min(n), range.1.min(n));
    if b <= a || rate <= 0.0 {
        return false;
    }
    // A repair edits every frame that hears the range, so a short one
    // uses short frames and leaves sound near it alone.
    let size = match edit {
        BandEdit::Gain(_) => FRAME,
        BandEdit::Repair => (b - a).next_power_of_two().clamp(256, FRAME),
    };
    let hop = size / 4;
    let window = hann(size);
    // Frame `j` covers samples `origin + j·hop ..+ size`, from a frame
    // before the range to a frame after it (silence outside the file).
    let origin = a as isize - 2 * size as isize;
    let count = ((b as isize + 2 * size as isize - origin) as usize - size) / hop + 1;
    let begin = |j: usize| origin + (j * hop) as isize;
    let (a_i, b_i) = (a as isize, b as isize);
    let edited = |j: usize| match edit {
        BandEdit::Gain(_) => (a_i..b_i).contains(&(begin(j) + (size / 2) as isize)),
        BandEdit::Repair => begin(j) < b_i && begin(j) + size as isize > a_i,
    };
    let Some(first) = (0..count).find(|&j| edited(j)) else {
        return false;
    };
    let last = (0..count).rev().find(|&j| edited(j)).unwrap_or(first);
    let analyse = |x: &[f32], j: usize| -> (Vec<f32>, Vec<f32>) {
        let at = begin(j);
        let mut re: Vec<f32> = (0..size)
            .map(|i| {
                let k = at + i as isize;
                if k >= 0 && (k as usize) < n {
                    x[k as usize] * window[i]
                } else {
                    0.0
                }
            })
            .collect();
        let mut im = vec![0.0; size];
        fft(&mut re, &mut im, false);
        (re, im)
    };
    let half = size / 2;
    let mag = |s: &(Vec<f32>, Vec<f32>), k: usize| (s.0[k] * s.0[k] + s.1[k] * s.1[k]).sqrt();
    // A repair's levels either side: a few frames just outside the edited
    // ones, of real audio only.
    const SIDE: usize = 4;
    let real = |j: isize| {
        j >= 0 && begin(j as usize) >= 0 && begin(j as usize) + size as isize <= n as isize
    };
    let side = |frames: Vec<usize>| -> Option<Vec<f32>> {
        if frames.is_empty() {
            return None;
        }
        let spectra: Vec<_> = frames.iter().map(|&j| analyse(x, j)).collect();
        Some(
            (0..=half)
                .map(|k| spectra.iter().map(|s| mag(s, k)).sum::<f32>() / spectra.len() as f32)
                .collect(),
        )
    };
    let refs = match edit {
        BandEdit::Gain(_) => None,
        BandEdit::Repair => {
            let before: Vec<usize> = (first.saturating_sub(SIDE)..first)
                .filter(|&j| real(j as isize))
                .collect();
            // Frames after the edited ones, reaching past the planned
            // frames when the file goes on.
            let after: Vec<usize> = (last + 1..last + 1 + SIDE)
                .filter(|&j| real(j as isize))
                .collect();
            match (side(before), side(after)) {
                (Some(l), Some(r)) => Some((l, r)),
                (Some(l), None) => Some((l.clone(), l)),
                (None, Some(r)) => Some((r.clone(), r)),
                (None, None) => return false,
            }
        }
    };
    let nyquist = rate / 2.0;
    let (lo, hi) = band.map_or((0.0, nyquist), |(p, q)| {
        (p.min(q).max(0.0), p.max(q).min(nyquist))
    });
    let bin_of = |hz: f32| hz / rate * size as f32;
    let (k0, k1) = (bin_of(lo), bin_of(hi));
    // How much of the edit bin `k` gets: the band's edges ease over two
    // bins, unless they are the ends of the spectrum.
    let share = |k: usize| -> f32 {
        let k = k as f32;
        let up = if lo <= 0.0 {
            1.0
        } else {
            ((k - k0) / 2.0 + 1.0).clamp(0.0, 1.0)
        };
        let down = if hi >= nyquist {
            1.0
        } else {
            ((k1 - k) / 2.0 + 1.0).clamp(0.0, 1.0)
        };
        up.min(down)
    };
    let span = (last - first).max(1) as f32;
    // Overlap-add into a frame-long accumulator; what falls behind the
    // next frame's start is final and goes back into `x`.
    let mut acc = vec![0.0f32; size];
    let mut wsum = vec![0.0f32; size];
    let mut base = begin(0);
    let mut changed = false;
    let mut flush =
        |x: &mut [f32], acc: &mut Vec<f32>, wsum: &mut Vec<f32>, base: &mut isize, upto: isize| {
            let k = ((upto - *base).max(0) as usize).min(size);
            for i in 0..k {
                let at = *base + i as isize;
                if at >= 0 && (at as usize) < n && wsum[i] > 1e-6 {
                    let v = acc[i] / wsum[i];
                    let old = &mut x[at as usize];
                    if (v - *old).abs() > 1e-7 {
                        changed = true;
                    }
                    *old = v;
                }
            }
            acc.copy_within(k.., 0);
            wsum.copy_within(k.., 0);
            acc[size - k..].fill(0.0);
            wsum[size - k..].fill(0.0);
            *base += k as isize;
        };
    for j in 0..count {
        let (mut re, mut im) = analyse(x, j);
        if (first..=last).contains(&j) && edited(j) {
            let t = (j - first) as f32 / span;
            for k in 0..=half {
                let w = share(k);
                if w <= 0.0 {
                    continue;
                }
                let factor = match (&edit, &refs) {
                    (BandEdit::Gain(g), _) => *g,
                    (BandEdit::Repair, Some((left, right))) => {
                        let m = (re[k] * re[k] + im[k] * im[k]).sqrt();
                        if m <= 1e-12 {
                            continue;
                        }
                        // Between the sides in level (dB), never louder.
                        let (p, q) = (left[k].max(1e-9), right[k].max(1e-9));
                        let target = (p.ln() * (1.0 - t) + q.ln() * t).exp();
                        (target / m).min(1.0)
                    }
                    (BandEdit::Repair, None) => 1.0,
                };
                let f = 1.0 + (factor - 1.0) * w;
                re[k] *= f;
                im[k] *= f;
                // The mirror bin keeps the signal real.
                if k > 0 && k < half {
                    re[size - k] *= f;
                    im[size - k] *= f;
                }
            }
        }
        fft(&mut re, &mut im, true);
        let at = begin(j);
        // The samples before this frame are complete.
        flush(x, &mut acc, &mut wsum, &mut base, at);
        let off = (at - base) as usize;
        for i in 0..size - off {
            acc[off + i] += re[i] * window[i];
            wsum[off + i] += window[i] * window[i];
        }
    }
    let end = base + size as isize;
    flush(x, &mut acc, &mut wsum, &mut base, end);
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f32, rate: f32, n: usize, amp: f32) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (2.0 * PI * hz * i as f32 / rate).sin())
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn the_fft_round_trips() {
        let mut re: Vec<f32> = (0..64).map(|i| (i as f32 * 0.37).sin()).collect();
        let orig = re.clone();
        let mut im = vec![0.0; 64];
        fft(&mut re, &mut im, false);
        fft(&mut re, &mut im, true);
        for (a, b) in re.iter().zip(&orig) {
            assert!((a - b).abs() < 1e-5);
        }
    }

    #[test]
    fn a_column_finds_a_sine_at_its_bin() {
        let x = sine(1000.0, 48_000.0, 8192, 1.0);
        let m = column(&x, 4096, 2048);
        let peak = (0..m.len()).max_by(|&a, &b| m[a].total_cmp(&m[b])).unwrap();
        let bin = 1000.0 / 48_000.0 * 2048.0;
        assert!((peak as f32 - bin).abs() <= 1.0, "{peak} vs {bin}");
        assert!((m[peak] - 1.0).abs() < 0.2, "{}", m[peak]);
    }

    #[test]
    fn reducing_a_band_removes_a_tone_and_leaves_the_rest() {
        let rate = 48_000.0;
        let low = sine(200.0, rate, 48_000, 0.3);
        let high = sine(4_000.0, rate, 48_000, 0.3);
        let mut x: Vec<f32> = low.iter().zip(&high).map(|(a, b)| a + b).collect();
        let range = (12_000, 36_000);
        assert!(edit_band(
            &mut x,
            rate,
            range,
            Some((3_000.0, 5_000.0)),
            BandEdit::Gain(0.0)
        ));
        // Inside the stretch only the low tone is left.
        let mid = 18_000..30_000;
        let rest: Vec<f32> = x[mid.clone()]
            .iter()
            .zip(&low[mid])
            .map(|(a, b)| a - b)
            .collect();
        assert!(rms(&rest) < 0.01, "residue {}", rms(&rest));
        // Well outside it, nothing changed.
        let far = 0..4_000;
        let orig: Vec<f32> = low[far.clone()]
            .iter()
            .zip(&high[far.clone()])
            .map(|(a, b)| a + b)
            .collect();
        let diff: Vec<f32> = x[far].iter().zip(&orig).map(|(a, b)| a - b).collect();
        assert!(rms(&diff) < 1e-5, "outside {}", rms(&diff));
    }

    #[test]
    fn repair_fills_a_click_from_the_sound_around_it() {
        let rate = 48_000.0;
        let tone = sine(440.0, rate, 48_000, 0.2);
        let mut x = tone.clone();
        // A loud burst of noise over 2 ms.
        let mut seed = 1u32;
        for v in &mut x[24_000..24_096] {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *v += (seed >> 8) as f32 / (1u32 << 24) as f32 * 1.6 - 0.8;
        }
        let damaged = rms(&diff(&x[23_000..25_000], &tone[23_000..25_000]));
        assert!(edit_band(
            &mut x,
            rate,
            (23_900, 24_200),
            None,
            BandEdit::Repair
        ));
        let after = rms(&diff(&x[23_000..25_000], &tone[23_000..25_000]));
        assert!(after < damaged * 0.25, "{after} vs {damaged}");
        // The tone itself is kept.
        assert!((rms(&x[23_000..25_000]) - rms(&tone[23_000..25_000])).abs() < 0.03);
    }

    fn diff(a: &[f32], b: &[f32]) -> Vec<f32> {
        a.iter().zip(b).map(|(x, y)| x - y).collect()
    }

    #[test]
    fn a_band_comes_out_of_minutes_of_audio() {
        let rate = 48_000.0;
        let n = 48_000 * 180;
        // A hum over three minutes, and a tone to keep.
        let keep = sine(1_000.0, rate, n, 0.2);
        let mut x: Vec<f32> = sine(60.0, rate, n, 0.2)
            .iter()
            .zip(&keep)
            .map(|(a, b)| a + b)
            .collect();
        assert!(edit_band(
            &mut x,
            rate,
            (0, n),
            Some((40.0, 90.0)),
            BandEdit::Gain(0.0)
        ));
        let mid = n / 2..n / 2 + 48_000;
        let rest = rms(&diff(&x[mid.clone()], &keep[mid]));
        assert!(rest < 0.01, "hum left: {rest}");
    }

    #[test]
    fn a_repair_needs_sound_beside_it_and_uses_only_real_audio() {
        let rate = 48_000.0;
        let tone = sine(440.0, rate, 48_000, 0.2);
        // The whole file: nothing to repair from.
        let mut x = tone.clone();
        assert!(!edit_band(
            &mut x,
            rate,
            (0, 48_000),
            None,
            BandEdit::Repair
        ));
        assert_eq!(x, tone);
        // Right at the start: the sound after it is the reference, not
        // the silence before the file.
        let mut x = tone.clone();
        edit_band(&mut x, rate, (0, 200), None, BandEdit::Repair);
        let level = rms(&x[50..2_000]) / rms(&tone[50..2_000]);
        assert!(level > 0.8, "kept at {level}");
    }

    #[test]
    fn a_short_repair_leaves_a_transient_beside_it_alone() {
        let rate = 48_000.0;
        let mut x = sine(440.0, rate, 48_000, 0.1);
        // A drum hit 20 ms after the selection.
        for (i, v) in x[25_160..25_400].iter_mut().enumerate() {
            *v += 0.8 * (-(i as f32) / 60.0).exp();
        }
        let hit = rms(&x[25_160..25_400]);
        edit_band(&mut x, rate, (24_000, 24_200), None, BandEdit::Repair);
        let after = rms(&x[25_160..25_400]);
        assert!((after - hit).abs() / hit < 0.01, "{after} vs {hit}");
    }

    #[test]
    fn an_untouched_band_leaves_the_audio_as_it_was() {
        let rate = 48_000.0;
        let mut x = sine(300.0, rate, 20_000, 0.5);
        let orig = x.clone();
        // A band with nothing in it: nothing moves by more than rounding.
        edit_band(
            &mut x,
            rate,
            (5_000, 15_000),
            Some((10_000.0, 12_000.0)),
            BandEdit::Gain(0.0),
        );
        let d = rms(&diff(&x, &orig));
        assert!(d < 1e-4, "{d}");
    }
}
