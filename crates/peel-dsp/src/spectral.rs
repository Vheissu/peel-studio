//! Short-time spectra of audio, and edits made in them.
//!
//! [`column`] gives the magnitudes of one windowed frame, for drawing a
//! spectrogram. [`edit_band`] takes a stretch of samples apart into
//! overlapping frames, changes a band of frequencies in the frames over
//! the stretch and puts the frames back together. Frames it leaves alone
//! come back as they were (Hann windows at a quarter-frame hop sum to a
//! constant), so only the box that was edited changes.

use std::f32::consts::PI;

/// Frame length for edits: about 43 ms at 48 kHz, fine enough in time for
/// a click and in frequency for a whistle.
pub const FRAME: usize = 2048;
const HOP: usize = FRAME / 4;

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
    let window = hann(size);
    let mut re = vec![0.0; size];
    let mut im = vec![0.0; size];
    let start = center as isize - (size / 2) as isize;
    for (i, w) in window.iter().enumerate() {
        let k = start + i as isize;
        if k >= 0 && (k as usize) < x.len() {
            re[i] = x[k as usize] * w;
        }
    }
    fft(&mut re, &mut im, false);
    let scale = 4.0 / size as f32;
    (0..=size / 2)
        .map(|k| (re[k] * re[k] + im[k] * im[k]).sqrt() * scale)
        .collect()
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
/// false when nothing changed.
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
    // The stretch with a frame either side, padded with silence by a
    // frame more so every real sample is covered by whole frames.
    let s0 = a.saturating_sub(FRAME * 2);
    let s1 = (b + FRAME * 2).min(n);
    let pad = FRAME;
    let mut y = vec![0.0f32; (s1 - s0) + 2 * pad];
    y[pad..pad + (s1 - s0)].copy_from_slice(&x[s0..s1]);
    let frames = (y.len() - FRAME) / HOP + 1;
    let window = hann(FRAME);
    let mut spectra: Vec<(Vec<f32>, Vec<f32>)> = (0..frames)
        .map(|j| {
            let at = j * HOP;
            let mut re: Vec<f32> = y[at..at + FRAME]
                .iter()
                .zip(&window)
                .map(|(s, w)| s * w)
                .collect();
            let mut im = vec![0.0; FRAME];
            fft(&mut re, &mut im, false);
            (re, im)
        })
        .collect();
    // A gain edits the frames centred in the stretch, so it changes the
    // stretch and eases over a hop at its ends. A repair edits every frame
    // that hears any of it, so nothing of a click is left in a frame's
    // edge; it never makes anything louder, so frames of good sound
    // around it barely change.
    let begin = |j: usize| (j * HOP) as isize - pad as isize + s0 as isize;
    let (a_i, b_i) = (a as isize, b as isize);
    let inside: Vec<usize> = (0..frames)
        .filter(|&j| match edit {
            BandEdit::Gain(_) => (a_i..b_i).contains(&(begin(j) + (FRAME / 2) as isize)),
            BandEdit::Repair => begin(j) < b_i && begin(j) + FRAME as isize > a_i,
        })
        .collect();
    let (Some(&first), Some(&last)) = (inside.first(), inside.last()) else {
        return false;
    };
    let nyquist = rate / 2.0;
    let (lo, hi) = band.map_or((0.0, nyquist), |(p, q)| {
        (p.min(q).max(0.0), p.max(q).min(nyquist))
    });
    let bin_of = |hz: f32| hz / rate * FRAME as f32;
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
    let mag = |s: &(Vec<f32>, Vec<f32>), k: usize| (s.0[k] * s.0[k] + s.1[k] * s.1[k]).sqrt();
    // The level of each bin either side of the stretch: the mean of a few
    // frames just outside it.
    const SIDE: usize = 4;
    let side = |frames: &[usize]| -> Vec<f32> {
        (0..=FRAME / 2)
            .map(|k| {
                if frames.is_empty() {
                    return 0.0;
                }
                frames.iter().map(|&j| mag(&spectra[j], k)).sum::<f32>() / frames.len() as f32
            })
            .collect()
    };
    let before: Vec<usize> = (first.saturating_sub(SIDE)..first).collect();
    let after: Vec<usize> = (last + 1..(last + 1 + SIDE).min(frames)).collect();
    let (left, right) = match edit {
        BandEdit::Repair => {
            let (l, r) = (side(&before), side(&after));
            // With silence on one side only, both sides are what is there.
            match (before.is_empty(), after.is_empty()) {
                (true, false) => (r.clone(), r),
                (false, true) => (l.clone(), l),
                _ => (l, r),
            }
        }
        BandEdit::Gain(_) => (Vec::new(), Vec::new()),
    };
    let span = (last - first).max(1) as f32;
    for &j in &inside {
        let t = (j - first) as f32 / span;
        let (re, im) = &mut spectra[j];
        for k in 0..=FRAME / 2 {
            let w = share(k);
            if w <= 0.0 {
                continue;
            }
            let factor = match edit {
                BandEdit::Gain(g) => g,
                BandEdit::Repair => {
                    let m = (re[k] * re[k] + im[k] * im[k]).sqrt();
                    if m <= 1e-12 {
                        continue;
                    }
                    // Between the sides in level (dB), never louder.
                    let (p, q) = (left[k].max(1e-9), right[k].max(1e-9));
                    let target = (p.ln() * (1.0 - t) + q.ln() * t).exp();
                    (target / m).min(1.0)
                }
            };
            let f = 1.0 + (factor - 1.0) * w;
            re[k] *= f;
            im[k] *= f;
            // The mirror bin keeps the signal real.
            if k > 0 && k < FRAME / 2 {
                re[FRAME - k] *= f;
                im[FRAME - k] *= f;
            }
        }
    }
    // Back together: windowed overlap-add, divided by the summed windows.
    let mut out = vec![0.0f32; y.len()];
    let mut weight = vec![0.0f32; y.len()];
    for (j, (re, im)) in spectra.iter_mut().enumerate() {
        fft(re, im, true);
        let at = j * HOP;
        for i in 0..FRAME {
            out[at + i] += re[i] * window[i];
            weight[at + i] += window[i] * window[i];
        }
    }
    let mut changed = false;
    for i in 0..(s1 - s0) {
        let w = weight[pad + i];
        if w <= 1e-6 {
            continue;
        }
        let v = out[pad + i] / w;
        if (v - x[s0 + i]).abs() > 1e-7 {
            changed = true;
        }
        x[s0 + i] = v;
    }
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
