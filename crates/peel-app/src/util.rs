//! Small helpers shared by the editors.

use peel_document::{Color as DocColor, Time, TimeSignature};
use peel_ui::{Color, Id as W, Rect, Ui, Vec2, icons, vec2};

/// Thickness of the timeline scrollbars.
pub const SCROLLBAR: f32 = 8.0;

/// Names for the twelve palette colors, in palette order.
pub const COLOR_NAMES: [&str; 12] = [
    "Red", "Orange", "Yellow", "Lime", "Jade", "Teal", "Blue", "Violet", "Pink", "Coral", "Sand",
    "Slate",
];

/// "Kick" gives "Kick 2", "Kick 2" gives "Kick 3": the first number not
/// already in use.
pub fn next_name<'a>(name: &str, taken: impl Iterator<Item = &'a str>) -> String {
    let taken: std::collections::HashSet<&str> = taken.collect();
    let base = match name.rsplit_once(' ') {
        Some((base, n)) if !base.is_empty() && n.parse::<u32>().is_ok() => base,
        _ => name,
    };
    (2u32..)
        .map(|n| format!("{base} {n}"))
        .find(|c| !taken.contains(c.as_str()))
        .unwrap_or_else(|| name.to_string())
}

/// Document color to UI color.
pub fn col(c: DocColor) -> Color {
    Color::from_rgb8(c.r, c.g, c.b)
}

/// Text color that reads on top of a fill.
pub fn ink_on(fill: Color) -> Color {
    if fill.luminance() > 0.38 {
        Color::hex(0x141414)
    } else {
        Color::hex(0xF4F4F4)
    }
}

/// "bar.beat.sixteenth" (1-based) for a position in quarter notes.
pub fn format_position(beat: f64, sig: TimeSignature) -> String {
    let bar_len = sig.bar_length().as_f64();
    let beat_len = sig.beat_length().as_f64();
    let beat = beat.max(0.0);
    let bar = (beat / bar_len).floor();
    let in_bar = beat - bar * bar_len;
    let b = (in_bar / beat_len).floor();
    let sub = ((in_bar - b * beat_len) / (beat_len / 4.0)).floor();
    format!("{}.{}.{}", bar as i64 + 1, b as i64 + 1, sub as i64 + 1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridLine {
    Bar(i128),
    Beat,
    Step,
}

/// Draw the snap grid and meter independently. A triplet grid can skip a
/// bar line in 7/8. Thin out the subdivisions first as the view zooms out.
pub fn grid_lines(
    sig: TimeSignature,
    scroll: f32,
    end: f64,
    zoom: f32,
    step: Time,
    mut draw: impl FnMut(f64, GridLine),
) {
    let bar = sig.bar_length();
    let beat = sig.beat_length();
    let start = Time::from_f64(scroll.max(0.0) as f64, 960);
    let pulse = if zoom * beat.as_f64() as f32 >= 10.0 {
        beat
    } else {
        bar
    };
    if zoom * step.as_f64() as f32 >= 6.0 && !step.rem_euclid(pulse).is_zero() {
        let mut b = start.floor_to(step);
        while b.as_f64() <= end {
            if !b.rem_euclid(pulse).is_zero() {
                draw(b.as_f64(), GridLine::Step);
            }
            b += step;
        }
    }
    let mut b = start.floor_to(pulse);
    while b.as_f64() <= end {
        let line = if b.rem_euclid(bar).is_zero() {
            GridLine::Bar(b.checked_div(bar).unwrap_or(Time::ZERO).floor_int())
        } else {
            GridLine::Beat
        };
        draw(b.as_f64(), line);
        b += pulse;
    }
}

/// A pattern's loop length in bars of the project meter.
pub fn format_bars(length: Time, sig: TimeSignature) -> String {
    let bar = sig.bar_length();
    if length == bar {
        return "1 bar".into();
    }
    let bars = format!("{:.2}", length.as_f64() / bar.as_f64());
    format!("{} bars", bars.trim_end_matches('0').trim_end_matches('.'))
}

/// Musical length label for a grid or note length.
pub fn format_length(t: Time) -> String {
    // Exact rational matches: triplets never pass through floats.
    let table: [(Time, &str); 16] = [
        (Time::new(4, 1), "1 bar"),
        (Time::new(2, 1), "1/2"),
        (Time::new(1, 1), "1/4"),
        (Time::new(1, 2), "1/8"),
        (Time::new(1, 4), "1/16"),
        (Time::new(1, 8), "1/32"),
        (Time::new(1, 16), "1/64"),
        (Time::new(2, 3), "1/4T"),
        (Time::new(1, 3), "1/8T"),
        (Time::new(1, 6), "1/16T"),
        (Time::new(1, 12), "1/32T"),
        (Time::new(3, 8), "1/16D"),
        (Time::new(3, 4), "1/8D"),
        (Time::new(3, 2), "1/4D"),
        (Time::new(8, 1), "2 bars"),
        (Time::new(16, 1), "4 bars"),
    ];
    for (b, l) in table {
        if t == b {
            return l.to_string();
        }
    }
    format!("{:.2}", t.as_f64())
}

/// Note name, using C4 = MIDI 60.
pub fn note_name(key: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    format!("{}{}", NAMES[(key % 12) as usize], key as i32 / 12 - 1)
}

/// A note typed as a name ("C3", "f#2", "Bb4", C4 = 60) or a MIDI number.
pub fn parse_note(text: &str) -> Option<u8> {
    let t = text.trim();
    if let Ok(n) = t.parse::<i32>() {
        return u8::try_from(n).ok().filter(|n| *n <= 127);
    }
    let mut chars = t.chars();
    let letter = chars.next()?.to_ascii_uppercase();
    let base: i32 = match letter {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let rest = chars.as_str();
    let (shift, octave) = match rest.chars().next()? {
        '#' | '♯' => (1, &rest[rest.chars().next()?.len_utf8()..]),
        'b' | '♭' => (-1, &rest[rest.chars().next()?.len_utf8()..]),
        _ => (0, rest),
    };
    let octave: i32 = octave.trim().parse().ok()?;
    u8::try_from((octave + 1) * 12 + base + shift)
        .ok()
        .filter(|n| *n <= 127)
}

pub fn is_black_key(key: u8) -> bool {
    matches!(key % 12, 1 | 3 | 6 | 8 | 10)
}

pub use peel_document::{db_to_fader, fader_to_db};

pub fn format_db(db: f32) -> String {
    if db <= -95.0 {
        "-inf".into()
    } else {
        format!("{db:+.1}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fader_law_round_trips() {
        for db in [-48.0f32, -12.0, -6.0, 0.0, 3.0, 6.0] {
            assert!((fader_to_db(db_to_fader(db)) - db).abs() < 0.05, "{db}");
        }
    }

    #[test]
    fn triplet_grid_keeps_seven_eight_downbeats_and_never_doubles_lines() {
        let sig = TimeSignature {
            numerator: 7,
            denominator: 8,
        };
        let mut lines = Vec::new();
        grid_lines(sig, 0.0, 7.0, 100.0, Time::new(1, 3), |b, line| {
            lines.push((b, line))
        });
        assert!(lines.contains(&(3.5, GridLine::Bar(1))));
        assert!(lines.contains(&(7.0, GridLine::Bar(2))));
        assert!(lines.contains(&(0.5, GridLine::Beat)));
        assert!(lines.contains(&(1.0 / 3.0, GridLine::Step)));
        lines.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert!(lines.windows(2).all(|pair| pair[0].0 < pair[1].0));
    }

    #[test]
    fn positions() {
        let sig = TimeSignature::default();
        assert_eq!(format_position(0.0, sig), "1.1.1");
        assert_eq!(format_position(4.25, sig), "2.1.2");
        assert_eq!(format_position(7.5, sig), "2.4.3");
        assert_eq!(note_name(60), "C4");
    }
}

/// Per-frame copy of `Prefs::show_help`, so editors that only see the
/// workspace can ask whether usage hints are on.
#[derive(Default)]
struct HelpOn(bool);

const HELP: W = W(0x4e1b_77a0_5c03);

/// Sets whether usage hints show this frame (called by the studio).
pub fn set_help(ui: &mut Ui, on: bool) {
    ui.state::<HelpOn>(HELP).0 = on;
}

/// Usage hints are on.
pub fn help(ui: &mut Ui) -> bool {
    ui.state::<HelpOn>(HELP).0
}

/// An optional usage hint. With hints on, the text wraps into `r` and the
/// height used is returned; with hints off only a small info mark shows
/// at the top left of `r`, carrying the text as its tooltip (and name).
/// Warnings never go through here: they always show.
pub fn hint(ui: &mut Ui, id: W, r: Rect, text: &str) -> f32 {
    let t = ui.theme.clone();
    if help(ui) {
        ui.text_wrapped(r.min(), r.w, text, t.caption, t.text_faint)
    } else {
        let mark = Rect {
            x: r.x,
            y: r.y,
            w: 18.0,
            h: 18.0,
        };
        let resp = ui.interact_node(
            id,
            mark,
            peel_ui::FocusKind::Activate,
            peel_ui::Semantics::new(peel_ui::Role::Button)
                .label("Hint")
                .description(text),
        );
        let c = if resp.hovered {
            t.text_dim
        } else {
            t.text_faint
        };
        ui.icon(mark, icons::INFO, 14.0, c);
        ui.tooltip(&resp, text);
        ui.focus_ring(id, mark, 9.0);
        18.0
    }
}

/// Peak of a mixer track since the previous frame. Telemetry is read
/// destructively, so every view of the same track (the mixer strip, the
/// top-bar meter) shares one read per frame.
pub fn track_peaks(ui: &mut Ui, s: &peel_session::Session, track: peel_document::Id) -> (f32, f32) {
    let now = ui.time();
    let st = ui.state::<(f64, (f32, f32))>(W::new(("track-peaks", track)));
    if st.0 != now {
        *st = (now, s.take_track_meter(track));
    }
    st.1
}

/// Gain reduction (dB, positive) of a dynamics device since the previous
/// frame, read once per frame however many views show it.
pub fn reduction_db(ui: &mut Ui, s: &peel_session::Session, device: peel_document::Id) -> f32 {
    let now = ui.time();
    let st = ui.state::<(f64, f32)>(W::new(("reduction-read", device)));
    if st.0 != now {
        *st = (now, s.take_reduction_db(device));
    }
    st.1
}

/// True (after a short notice) when the project already has as many mixer
/// tracks as the engine can play; adding another would be silently wrong.
pub fn mixer_full(s: &mut peel_session::Session) -> bool {
    let full = s.project().mixer.tracks.len() >= peel_engine::MAX_TRACKS;
    if full {
        s.notify(
            format!("The mixer is full ({} tracks)", peel_engine::MAX_TRACKS),
            true,
        );
    }
    full
}

/// Linear peak as dBFS text; `-inf` below -90.
pub fn peak_text(peak: f32) -> String {
    if peak <= 3.2e-5 {
        "-inf".into()
    } else {
        format!("{:+.1}", 20.0 * peak.log10())
    }
}

/// Pan as the console legend: `C`, `L35`, `R100`.
pub fn format_pan(pan: f32) -> String {
    let v = (pan.abs() * 100.0).round() as i32;
    match v {
        0 => "C".into(),
        _ if pan < 0.0 => format!("L{v}"),
        _ => format!("R{v}"),
    }
}

#[cfg(test)]
mod audio_tests {
    use super::*;

    #[test]
    fn pan_and_peak_legends() {
        assert_eq!(format_pan(0.0), "C");
        assert_eq!(format_pan(-0.35), "L35");
        assert_eq!(format_pan(1.0), "R100");
        assert_eq!(peak_text(0.0), "-inf");
        assert_eq!(peak_text(1.0), "+0.0");
        assert_eq!(peak_text(0.5), "-6.0");
    }
}

/// The mark: a cut orange with a curl of peel lifting away. `radius` is
/// the fruit's; `ground` is the color behind it, which cuts the gap
/// between fruit and peel.
pub fn logo(ui: &mut Ui, c: Vec2, radius: f32, ground: Color) {
    let t = ui.theme.clone();
    let k = radius / 12.0;
    ui.scene.circle(c, radius, t.accent);
    ui.scene.circle(c, 9.2 * k, t.accent.darken(0.18));
    for i in 0..4 {
        let a = i as f32 * std::f32::consts::FRAC_PI_4;
        let d = vec2(a.sin(), -a.cos()) * (8.6 * k);
        ui.scene.line(c - d, c + d, 1.2 * k, t.accent);
    }
    ui.scene.arc(c, radius, 2.8 * k, 0.35, 1.25, ground);
    ui.scene.arc(
        c + vec2(9.4, -8.8) * k,
        3.8 * k,
        2.0 * k,
        3.5,
        2.5,
        t.accent.lighten(0.15),
    );
}

#[cfg(test)]
mod note_tests {
    use super::{note_name, parse_note};

    #[test]
    fn notes_parse_from_names_and_numbers() {
        assert_eq!(parse_note("C4"), Some(60));
        assert_eq!(parse_note(" c#3 "), Some(49));
        assert_eq!(parse_note("Bb2"), Some(46));
        assert_eq!(parse_note("C-1"), Some(0));
        assert_eq!(parse_note("G9"), Some(127));
        assert_eq!(parse_note("64"), Some(64));
        for bad in ["", "H3", "C", "G#9", "200", "-1", "C4x"] {
            assert_eq!(parse_note(bad), None, "{bad}");
        }
        for k in 0..=127u8 {
            assert_eq!(parse_note(&note_name(k)), Some(k));
        }
    }
}
