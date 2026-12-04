//! Design tokens.
//!
//! Reference: the dark theme of a modern production DAW in the Ableton
//! Live mould. Neutral charcoal panes a small step apart, small type,
//! flat square controls whose on state is a solid fill, and nothing lit,
//! bevelled or shadowed. Peel keeps its own orange for the on state and
//! the playhead, and its step keys colored by beat of the bar.
//!
//! Panes meet at thin dark seams instead of floating as cards; hierarchy
//! comes from value steps and 1 px separators. Channel colors appear only
//! on musical content, so notes, clips, waveforms and the playhead stay
//! the brightest things on screen.

use crate::geom::Color;
use crate::text::{FontWeight, TextStyle};

#[derive(Clone, Debug)]
pub struct Theme {
    // Surfaces, darkest to lightest.
    pub bg: Color,
    pub panel: Color,
    pub panel_alt: Color,
    pub raised: Color,
    pub control: Color,
    pub control_hover: Color,
    pub control_active: Color,
    /// Separators where a value step is not enough.
    pub line: Color,
    pub line_strong: Color,
    /// Recessed tray behind a group of related quiet controls.
    pub well: Color,

    // Text.
    pub text: Color,
    pub text_dim: Color,
    pub text_faint: Color,
    pub text_on_accent: Color,

    // Signals.
    pub accent: Color,
    pub focus: Color,
    pub record: Color,
    pub play: Color,
    pub warn: Color,
    pub shadow: Color,

    // Editor grids.
    pub grid_bar: Color,
    pub grid_beat: Color,
    pub grid_step: Color,
    pub key_white: Color,
    pub key_black: Color,
    /// Step keys by beat of the bar: red, orange, yellow, cream.
    pub step_keys: [Color; 4],
    /// Lit readouts inside a display window (position, tempo).
    pub display: Color,

    // Metrics.
    pub radius_s: f32,
    pub radius_m: f32,
    pub radius_l: f32,
    pub control_h: f32,
    pub control_h_compact: f32,
    /// Width of the navigation rails beside the side panels.
    pub rail_w: f32,
    /// Height of pane headers (browser, inspector, playlist, dock).
    pub header_h: f32,

    // Type.
    pub caption: TextStyle,
    pub body: TextStyle,
    pub label: TextStyle,
    pub heading: TextStyle,
    pub readout: TextStyle,
    pub readout_small: TextStyle,
}

impl Theme {
    pub fn dark() -> Theme {
        Theme {
            bg: Color::hex(0x111111),
            panel: Color::hex(0x1D1D1D),
            panel_alt: Color::hex(0x232323),
            raised: Color::hex(0x2D2D2D),
            control: Color::hex(0x333333),
            control_hover: Color::hex(0x3D3D3D),
            control_active: Color::hex(0x484848),
            line: Color::hex(0x2A2A2A),
            line_strong: Color::hex(0x3A3A3A),
            well: Color::hex(0x161616),

            text: Color::hex(0xE4E4E4),
            text_dim: Color::hex(0xABABAB),
            text_faint: Color::hex(0x8C8C8C),
            text_on_accent: Color::hex(0x141414),

            accent: Color::hex(0xF7992B),
            focus: Color::hex(0x6CC4EB),
            record: Color::hex(0xF0564A),
            play: Color::hex(0x8ACF5A),
            warn: Color::hex(0xE9C143),
            shadow: Color::rgba(0.0, 0.0, 0.0, 0.5),

            grid_bar: Color::rgba(1.0, 1.0, 1.0, 0.12),
            grid_beat: Color::rgba(1.0, 1.0, 1.0, 0.06),
            grid_step: Color::rgba(1.0, 1.0, 1.0, 0.028),
            key_white: Color::hex(0xD6D6D6),
            key_black: Color::hex(0x262626),
            step_keys: [
                Color::hex(0xDE5A47),
                Color::hex(0xE88B38),
                Color::hex(0xE2BE47),
                Color::hex(0xD8D6D0),
            ],
            display: Color::hex(0xE4E4E4),

            radius_s: 1.0,
            radius_m: 2.0,
            radius_l: 4.0,
            control_h: 22.0,
            control_h_compact: 18.0,
            rail_w: 32.0,
            header_h: 28.0,

            caption: TextStyle::ui(11.0),
            body: TextStyle::ui(12.0),
            label: TextStyle::ui(12.0),
            heading: TextStyle::ui(13.0).weight(FontWeight::SemiBold),
            readout: TextStyle::ui(16.0).tabular(),
            readout_small: TextStyle::ui(11.5).weight(FontWeight::Medium).tabular(),
        }
    }

    /// Meter color for a linear peak value.
    pub fn meter_color(&self, peak: f32) -> Color {
        if peak >= 1.0 {
            self.record
        } else if peak >= 0.708 {
            // above -3 dB
            self.accent
        } else {
            self.play
        }
    }
}

impl Default for Theme {
    fn default() -> Self {
        Theme::dark()
    }
}
