//! Grid quantisation in quarter notes. Swing delays the second step of
//! each pair, reaching a 2:1 triplet feel at full strength.

use super::{MIN_LENGTH, Note, Time};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Starts,
    Lengths,
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quantize {
    pub grid: Time,
    pub target: Target,
    pub strength: f32,
    pub swing: f32,
    pub loop_end: Time,
}

impl Quantize {
    pub fn apply(self, note: &mut Note) {
        if !self.grid.is_positive() || !self.strength.is_finite() || self.strength <= 0.0 {
            return;
        }
        if self.target != Target::Lengths {
            let start = note.start;
            let pair = self.grid.mul_int(2);
            let first = start.floor_to(pair);
            let delay = interpolate(Time::ZERO, self.grid.div_int(3), self.swing);
            let middle = first + self.grid + delay;
            let last = first + pair;
            // A late hit in the final cell must not snap out of the loop.
            let allowed = |at| start >= self.loop_end || at < self.loop_end;
            let dest = if allowed(last) && start >= middle + (last - middle).div_int(2) {
                last
            } else if allowed(middle) && start >= first + (middle - first).div_int(2) {
                middle
            } else {
                first
            };
            note.start = interpolate(start, dest, self.strength).max(Time::ZERO);
        }
        if self.target != Target::Starts {
            let dest = note.length.round_to(self.grid).max(self.grid);
            note.length = interpolate(note.length, dest, self.strength).max(MIN_LENGTH);
        }
    }
}

fn interpolate(from: Time, to: Time, amount: f32) -> Time {
    if !amount.is_finite() || amount <= 0.0 || from == to {
        return from;
    }
    if amount >= 1.0 {
        return to;
    }
    let fraction = Time::from_f64(f64::from(amount), 1000);
    to.checked_sub(from)
        .and_then(|d| d.checked_mul(fraction))
        .and_then(|d| from.checked_add(d))
        .unwrap_or(from)
}
