//! Scales and chord shapes for the Piano Roll.

pub const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

pub const SCALES: &[(&str, &[u8])] = &[
    ("Major", &[0, 2, 4, 5, 7, 9, 11]),
    ("Minor", &[0, 2, 3, 5, 7, 8, 10]),
    ("Dorian", &[0, 2, 3, 5, 7, 9, 10]),
    ("Phrygian", &[0, 1, 3, 5, 7, 8, 10]),
    ("Lydian", &[0, 2, 4, 6, 7, 9, 11]),
    ("Mixolydian", &[0, 2, 4, 5, 7, 9, 10]),
    ("Harmonic minor", &[0, 2, 3, 5, 7, 8, 11]),
    ("Major pentatonic", &[0, 2, 4, 7, 9]),
    ("Minor pentatonic", &[0, 3, 5, 7, 10]),
    ("Blues", &[0, 3, 5, 6, 7, 10]),
];

/// Chord shapes. Diatonic shapes stack scale degrees when a scale is set
/// and fall back to the fixed intervals otherwise.
pub enum Shape {
    Fixed(&'static [i32]),
    Diatonic(usize),
}

/// Four related choices per row in the picker.
pub const CHORDS: &[(&str, Shape)] = &[
    ("Single note", Shape::Fixed(&[0])),
    ("Triad in scale", Shape::Diatonic(3)),
    ("Seventh in scale", Shape::Diatonic(4)),
    ("Ninth in scale", Shape::Diatonic(5)),
    ("Major", Shape::Fixed(&[0, 4, 7])),
    ("Major 6", Shape::Fixed(&[0, 4, 7, 9])),
    ("Major 7", Shape::Fixed(&[0, 4, 7, 11])),
    ("Major 9", Shape::Fixed(&[0, 4, 7, 11, 14])),
    ("Minor", Shape::Fixed(&[0, 3, 7])),
    ("Minor 6", Shape::Fixed(&[0, 3, 7, 9])),
    ("Minor 7", Shape::Fixed(&[0, 3, 7, 10])),
    ("Minor 9", Shape::Fixed(&[0, 3, 7, 10, 14])),
    ("Dominant 7", Shape::Fixed(&[0, 4, 7, 10])),
    ("Dominant 9", Shape::Fixed(&[0, 4, 7, 10, 14])),
    ("Add 9", Shape::Fixed(&[0, 4, 7, 14])),
    ("Minor add 9", Shape::Fixed(&[0, 3, 7, 14])),
    ("Diminished", Shape::Fixed(&[0, 3, 6])),
    ("Diminished 7", Shape::Fixed(&[0, 3, 6, 9])),
    ("Minor 7♭5", Shape::Fixed(&[0, 3, 6, 10])),
    ("Augmented", Shape::Fixed(&[0, 4, 8])),
    ("Power", Shape::Fixed(&[0, 7, 12])),
    ("Octave", Shape::Fixed(&[0, 12])),
    ("Sus2", Shape::Fixed(&[0, 2, 7])),
    ("Sus4", Shape::Fixed(&[0, 5, 7])),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scale {
    pub root: u8,
    pub kind: usize,
}

impl Scale {
    pub fn steps(&self) -> &'static [u8] {
        SCALES[self.kind.min(SCALES.len() - 1)].1
    }

    pub fn name(&self) -> String {
        format!(
            "{} {}",
            NOTE_NAMES[(self.root % 12) as usize],
            SCALES[self.kind.min(SCALES.len() - 1)].0
        )
    }

    pub fn contains(&self, key: u8) -> bool {
        let pc = (key as i32 - self.root as i32).rem_euclid(12) as u8;
        self.steps().contains(&pc)
    }

    /// Nearest key in the scale (ties go down).
    pub fn snap(&self, key: i32) -> i32 {
        for d in 0..12 {
            for k in [key - d, key + d] {
                if (0..=127).contains(&k) && self.contains(k as u8) {
                    return k;
                }
            }
        }
        key
    }

    /// Keep calculating above the MIDI ceiling. The whole voicing can be
    /// lowered an octave when needed, instead of collapsing notes onto G9.
    fn degree_above(self, key: i32, offset: usize) -> i32 {
        let steps = self.steps();
        let tonic = i32::from(self.root);
        let pc = (key - tonic).rem_euclid(12) as u8;
        let degree = steps.iter().position(|&s| s == pc).unwrap_or(0) + offset;
        key - i32::from(pc)
            + 12 * (degree / steps.len()) as i32
            + i32::from(steps[degree % steps.len()])
    }

    /// Move to the next scale tone in either direction, including from
    /// chromatic passing notes. Leave the boundary key alone.
    pub fn neighbour(self, key: u8, up: bool) -> u8 {
        let dir = if up { 1 } else { -1 };
        (1..=12)
            .filter_map(|n| u8::try_from(i32::from(key) + n * dir).ok())
            .find(|&k| k <= 127 && self.contains(k))
            .unwrap_or(key)
    }
}

#[derive(Default, Clone)]
pub struct Stamp {
    pub shape: usize,
    pub inversion: usize,
    pub spread: usize,
    pub custom: Vec<i32>,
}

impl Stamp {
    pub fn name(&self) -> &'static str {
        CHORDS.get(self.shape).map_or("Custom", |chord| chord.0)
    }

    pub fn size(&self) -> usize {
        match CHORDS.get(self.shape) {
            Some((_, Shape::Diatonic(n))) => *n,
            Some((_, Shape::Fixed(keys))) => keys.len(),
            None => self.custom.len(),
        }
    }

    pub fn select(&mut self, shape: usize) {
        self.shape = shape;
        self.inversion = self.inversion.min(self.size().saturating_sub(1));
        if self.size() < 3 {
            self.spread = 0;
        }
    }

    /// Store the actual voicing relative to the lowest selected note.
    pub fn capture(&mut self, mut keys: Vec<u8>) -> bool {
        keys.sort_unstable();
        keys.dedup();
        if keys.len() < 2 {
            return false;
        }
        let bass = keys[0];
        self.custom = keys.into_iter().map(|k| i32::from(k - bass)).collect();
        self.inversion = 0;
        self.spread = 0;
        self.select(CHORDS.len());
        true
    }

    pub fn keys(&self, key: i32, scale: Option<Scale>) -> Vec<u8> {
        let root = scale.map_or(key, |s| s.snap(key));
        let mut keys: Vec<i32> = match (CHORDS.get(self.shape), scale) {
            (Some((_, Shape::Diatonic(n))), Some(sc)) => {
                (0..*n).map(|i| sc.degree_above(root, i * 2)).collect()
            }
            (Some((_, Shape::Diatonic(n))), None) => {
                [0, 4, 7, 10, 14][..*n].iter().map(|i| root + i).collect()
            }
            (Some((_, Shape::Fixed(iv))), _) => iv.iter().map(|i| root + i).collect(),
            (None, _) => self.custom.iter().map(|i| root + i).collect(),
        };
        if keys.is_empty() {
            return Vec::new();
        }
        // Move each bass note above the remaining voices, including
        // extensions. Octave doublings must stay distinct.
        for _ in 0..self.inversion {
            let mut bass = keys.remove(0);
            while keys.last().is_some_and(|&top| bass <= top) {
                bass += 12;
            }
            keys.push(bass);
        }
        if self.spread != 0 {
            for i in (1..keys.len()).step_by(2) {
                let raised = keys[i] + 12;
                if !keys.contains(&raised) {
                    keys[i] = raised;
                }
            }
            keys.sort_unstable();
        }
        let shift = (keys[keys.len() - 1] - 127).max(0);
        let shift = (shift + 11) / 12 * 12;
        if keys[0] < shift {
            return Vec::new();
        }
        keys.into_iter().map(|k| (k - shift) as u8).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_membership_and_snap() {
        let a_minor = Scale { root: 9, kind: 1 };
        assert!(a_minor.contains(57)); // A3
        assert!(a_minor.contains(60)); // C4
        assert!(!a_minor.contains(61)); // C#4
        assert_eq!(a_minor.snap(61), 60);
        assert_eq!(a_minor.snap(63), 62);
    }

    #[test]
    fn voicings_preserve_all_voices_and_reuse_the_selection() {
        let mut stamp = Stamp::default();
        stamp.select(4);
        stamp.inversion = 1;
        assert_eq!(stamp.keys(60, None), [64, 67, 72]);
        stamp.spread = 1;
        assert_eq!(stamp.keys(60, None), [64, 72, 79]);
        assert!(stamp.capture(vec![76, 60, 67, 67]));
        assert_eq!(stamp.keys(62, None), [62, 69, 78]);
        assert!(!stamp.capture(vec![64, 64]));
        assert_eq!(stamp.keys(62, None), [62, 69, 78]);
        let sc = Scale { root: 0, kind: 0 };
        assert_eq!(sc.neighbour(61, true), 62);
        assert_eq!(sc.neighbour(60, false), 59);
        assert_eq!(sc.neighbour(0, false), 0);
        assert_eq!(sc.neighbour(127, true), 127);
        for shape in 0..CHORDS.len() {
            stamp.select(shape);
            for inversion in 0..stamp.size() {
                stamp.inversion = inversion;
                for spread in 0..2 {
                    stamp.spread = spread;
                    let keys = stamp.keys(127, Some(sc));
                    assert_eq!(keys.len(), stamp.size());
                    assert!(keys.windows(2).all(|p| p[0] < p[1]));
                    assert!(keys.iter().all(|&key| key <= 127));
                }
            }
        }
    }

    #[test]
    fn diatonic_triads_follow_the_scale() {
        let chord_keys = |shape, key, scale| {
            Stamp {
                shape,
                ..Default::default()
            }
            .keys(key, scale)
        };
        let c_major = Scale { root: 0, kind: 0 };
        assert_eq!(chord_keys(1, 60, Some(c_major)), vec![60, 64, 67]); // C E G
        assert_eq!(chord_keys(1, 62, Some(c_major)), vec![62, 65, 69]); // D F A
        assert_eq!(chord_keys(2, 67, Some(c_major)), vec![67, 71, 74, 77]); // G7
        assert_eq!(chord_keys(8, 57, None), vec![57, 60, 64]); // A minor
    }
}
