//! Vertical layout shared by pattern thumbnails and linked Playlist clips.

use std::collections::HashSet;

use peel_document::{Id, Note, Pattern, Project};

pub struct Rows {
    lanes: Vec<(Id, u8)>,
    low: u8,
    span: f32,
}

impl Rows {
    /// Small kits get one row per channel and key in rack order. Melodies
    /// use pitch height. Stop collecting keys once we know it's a melody.
    pub fn new(project: &Project, pattern: &Pattern) -> Self {
        let mut keys = HashSet::new();
        let (mut low, mut high) = (127, 0);
        for note in &pattern.notes {
            if keys.len() <= 12 {
                keys.insert((note.channel, note.key));
            }
            low = low.min(note.key);
            high = high.max(note.key);
        }
        let mut lanes = Vec::new();
        if keys.len() <= 12
            && let Some((first, _)) = keys.iter().next()
            && keys.iter().any(|(channel, _)| channel != first)
        {
            lanes.extend(keys);
            lanes.sort_unstable_by_key(|&(channel, key)| {
                (project.channels.iter().position(|c| c.id == channel), key)
            });
        }
        let span = if lanes.is_empty() {
            (high as f32 - low as f32 + 1.0).max(6.0)
        } else {
            lanes.len() as f32
        };
        Self { lanes, low, span }
    }

    /// Centre of a note as a fraction of the preview height, from the top.
    pub fn y(&self, n: &Note) -> f32 {
        if self.lanes.is_empty() {
            1.0 - (f32::from(n.key - self.low) + 0.5) / self.span
        } else {
            let row = self
                .lanes
                .iter()
                .position(|&key| key == (n.channel, n.key))
                .unwrap_or(0);
            (row as f32 + 0.5) / self.span
        }
    }

    pub fn height(&self, h: f32) -> f32 {
        (h / self.span * 0.7).clamp(1.5, 5.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drums_follow_rack_order_and_melodies_follow_pitch() {
        let p = peel_session::template::beat_and_melody();
        let beat = &p.patterns[0];
        let drum_rows = Rows::new(&p, beat);
        let kick = beat.notes_for(p.channels[0].id).next().unwrap();
        let clap = beat.notes_for(p.channels[1].id).next().unwrap();
        assert!(drum_rows.y(kick) < drum_rows.y(clap));

        let mut melody = beat.duplicate("Scale".into());
        melody.notes.truncate(2);
        melody.notes[0].channel = kick.channel;
        melody.notes[0].key = 52;
        melody.notes[1].channel = kick.channel;
        melody.notes[1].key = 64;
        let rows = Rows::new(&p, &melody);
        assert!(rows.y(&melody.notes[0]) > rows.y(&melody.notes[1]));
    }
}
