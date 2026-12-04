//! Controller pads for Perform: notes learned to slots and scenes are
//! taken off the MIDI callback before they reach an instrument, and handed
//! to the control thread through fixed atomic bitsets (no locks, no
//! allocation, presses of the same pad between two frames coalesce).

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// 16 channels by 128 notes, one bit each.
const WORDS: usize = 16 * 128 / 64;

#[derive(Default)]
pub(crate) struct PadMailbox {
    mapped: [AtomicU64; WORDS],
    pressed: [AtomicU64; WORDS],
    released: [AtomicU64; WORDS],
    learning: AtomicBool,
    /// The note learned, packed `channel << 8 | key`, plus one (0: none).
    learned: AtomicU32,
}

fn bit(channel: u8, key: u8) -> Option<(usize, u64)> {
    (channel < 16 && key < 128).then(|| {
        let i = usize::from(channel) * 128 + usize::from(key);
        (i / 64, 1u64 << (i % 64))
    })
}

impl PadMailbox {
    /// On the MIDI thread: takes a note that belongs to a pad (or is being
    /// learned). Returns false for notes that should play as usual.
    pub(crate) fn take(&self, channel: u8, key: u8, on: bool) -> bool {
        let Some((w, b)) = bit(channel, key) else {
            return false;
        };
        // While learning, the next note-on is the answer. Note-offs pass,
        // so keys already sounding when learning began still end.
        if on && self.learning.load(Ordering::Acquire) {
            let packed = (u32::from(channel) << 8 | u32::from(key)) + 1;
            self.learned.store(packed, Ordering::Release);
            self.learning.store(false, Ordering::Release);
            return true;
        }
        if self.mapped[w].load(Ordering::Acquire) & b == 0 {
            return false;
        }
        let list = if on { &self.pressed } else { &self.released };
        list[w].fetch_or(b, Ordering::AcqRel);
        true
    }

    pub(crate) fn set_learning(&self, on: bool) {
        self.learned.store(0, Ordering::Release);
        self.learning.store(on, Ordering::Release);
    }

    pub(crate) fn take_learned(&self) -> Option<(u8, u8)> {
        let v = self.learned.swap(0, Ordering::AcqRel);
        (v != 0).then(|| (((v - 1) >> 8) as u8, (v - 1) as u8))
    }

    /// Replaces the set of notes that belong to pads.
    pub(crate) fn set_mapped(&self, notes: impl Iterator<Item = (u8, u8)>) {
        let mut words = [0u64; WORDS];
        for (c, k) in notes {
            if let Some((w, b)) = bit(c, k) {
                words[w] |= b;
            }
        }
        for (slot, w) in self.mapped.iter().zip(words) {
            slot.store(w, Ordering::Release);
        }
    }

    /// Presses and releases since the last call, as (channel, key, on).
    pub(crate) fn drain(&self) -> Vec<(u8, u8, bool)> {
        let mut out = Vec::new();
        for (list, on) in [(&self.pressed, true), (&self.released, false)] {
            for (w, word) in list.iter().enumerate() {
                let mut bits = word.swap(0, Ordering::AcqRel);
                while bits != 0 {
                    let i = w * 64 + bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    out.push(((i / 128) as u8, (i % 128) as u8, on));
                }
            }
        }
        out
    }
}
