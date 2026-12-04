//! Audio editor: the whole file under an audio clip, one lane per channel,
//! with the part the clip plays marked. Drag to select a stretch, then
//! process it (or the whole file with nothing selected). Each edit writes
//! a new file and is one undo step; the original file is never changed.

use peel_document::{ClipContent, Id};
use peel_session::{AudioEdit, AudioStats, Session};
use peel_time::TempoMap;
use peel_ui::Id as W;
use peel_ui::{Align, Color, CursorIcon, LayerId, Rect, Ui, icons};

use crate::workspace::{Focus, Workspace};

/// What a level readout was measured over: the asset and the selection.
type StatsKey = (Id, Option<(f64, f64)>);

/// View state of the audio editor. Session only.
#[derive(Default)]
pub struct SampleState {
    pub clip: Option<Id>,
    /// Selected stretch of the file, in seconds.
    pub selection: Option<(f64, f64)>,
    /// Where a selecting drag started, in seconds.
    drag_from: Option<f64>,
    /// Level figures for (asset, selection), kept until either changes.
    stats: Option<(StatsKey, AudioStats)>,
}

impl SampleState {
    pub fn is_open(&self) -> bool {
        self.clip.is_some()
    }
}

pub fn open(ws: &mut Workspace, clip: Id) {
    ws.fx.close();
    ws.io_open = false;
    ws.inst.target = None;
    ws.pitch.clip = None;
    ws.comp.clip = None;
    if ws.sample.clip != Some(clip) {
        ws.sample.selection = None;
    }
    ws.sample.clip = Some(clip);
    ws.sample.drag_from = None;
    ws.focus = Some(Focus::Clip(clip));
}

pub fn close(ws: &mut Workspace) {
    ws.sample.clip = None;
    ws.sample.drag_from = None;
}

/// The edits on the toolbar, in order.
const EDITS: [(&str, AudioEdit, &str); 8] = [
    ("−3 dB", AudioEdit::Gain(-3.0), "Turn down by 3 dB"),
    ("+3 dB", AudioEdit::Gain(3.0), "Turn up by 3 dB"),
    (
        "Normalize",
        AudioEdit::Normalize,
        "Bring the loudest peak to −1 dBFS",
    ),
    ("Fade in", AudioEdit::FadeIn, "Fade in across the selection"),
    (
        "Fade out",
        AudioEdit::FadeOut,
        "Fade out across the selection",
    ),
    ("Silence", AudioEdit::Silence, "Silence the selection"),
    (
        "Remove DC",
        AudioEdit::RemoveDc,
        "Centre the waveform on zero",
    ),
    ("Invert", AudioEdit::Invert, "Flip the polarity"),
];

pub fn draw(ui: &mut Ui, area: Rect, s: &mut Session, ws: &mut Workspace) {
    let Some(clip_id) = ws.sample.clip else {
        return;
    };
    let Some(clip) = s
        .project()
        .arrangement()
        .clips
        .iter()
        .find(|c| c.id == clip_id)
        .cloned()
    else {
        close(ws);
        return;
    };
    let ClipContent::Audio {
        asset, reversed, ..
    } = clip.content
    else {
        close(ws);
        return;
    };
    let info = s.project().asset(asset).cloned();
    let duration = s.asset_duration_seconds(asset).unwrap_or(0.0).max(1e-3);
    let tempo = TempoMap::from_segments(&s.project().tempo);
    // The stretch of the file the clip plays, in file seconds.
    let ratio = peel_session::stretch_ratio(&tempo, &clip).unwrap_or(1.0);
    let w0 = peel_session::clip_source_start_seconds(&tempo, &clip) / ratio;
    let w1 = w0
        + (tempo.beat_to_seconds(clip.end().as_f64()) - tempo.beat_to_seconds(clip.start.as_f64()))
            / ratio;
    let users = s
        .project()
        .arrangement()
        .clips
        .iter()
        .filter(|c| matches!(c.content, ClipContent::Audio { asset: a, .. } if a == asset))
        .count();
    let moving = s.audio_edit_targets(clip_id).len();

    let t = ui.theme.clone();
    let sheet = crate::fx_editor::sheet_rect(area);
    ui.with_layer(LayerId::ABOVE, |ui| {
        ui.scene.push_clip_absolute(area);
        ui.scene
            .rect(area, 0.0, Color::rgba(0.03, 0.04, 0.06, 0.62));
        let scrim = ui.interact(W::new("sample-scrim"), area);
        ui.scene.shadow(sheet, t.radius_l, 18.0, t.shadow);
        ui.scene.rect(sheet, t.radius_l, t.panel);
        let swallow = ui.interact(W::new("sample-sheet"), sheet);
        if scrim.clicked && !swallow.hovered {
            close(ws);
            ui.scene.pop_clip();
            return;
        }
        let mut body = sheet;
        let head = body.cut_top(t.header_h + 4.0);
        let mut row = head.shrink2(12.0, 5.0);
        let close_btn =
            ui.icon_button(W::new("sample-close"), row.cut_right(30.0), icons::X, false, None);
        ui.name(&close_btn, "Close audio editor");
        ui.tooltip(&close_btn, "Close (Esc)");
        if close_btn.clicked {
            close(ws);
            ui.scene.pop_clip();
            return;
        }
        ui.text(row.cut_left(56.0), "Audio", t.heading, t.text, Align::Start);
        let detail = match &info {
            Some(a) => format!(
                "{} · {:.2} s · {} · {}",
                a.name,
                duration,
                rate_label(a.sample_rate),
                match a.channels {
                    1 => "mono".to_string(),
                    2 => "stereo".to_string(),
                    n => format!("{n} channels"),
                }
            ),
            None => format!("{duration:.2} s"),
        };
        ui.text(row, &detail, t.label, t.text_dim, Align::Start);
        ui.scene.hline(sheet.x, sheet.right(), body.y, t.line);

        let mut body = body.shrink2(14.0, 12.0);
        // Toolbar: the edits, then what they apply to.
        let mut bar = body.cut_top(30.0);
        body.cut_top(12.0);
        let busy = s.audio_edit_busy();
        let mut chosen = None;
        for (i, (label, edit, tip)) in EDITS.iter().enumerate() {
            let w = ui.measure(label, t.label).x + 22.0;
            if i == 3 || i == 5 {
                bar.cut_left(10.0);
            }
            let r = bar.cut_left(w);
            bar.cut_left(4.0);
            let resp = ui.button(W::new(("sample-edit", i)), r, label);
            ui.tooltip(&resp, tip);
            if resp.clicked && !busy {
                chosen = Some(*edit);
            }
        }
        let scope = if busy {
            "Processing…".to_string()
        } else {
            match ws.sample.selection {
                Some((a, b)) => format!("Selection  {a:.3}–{b:.3} s  ({:.3} s)", b - a),
                None => "Whole file".to_string(),
            }
        };
        ui.text(bar, &scope, t.label, if busy { t.accent } else { t.text_dim }, Align::End);

        let foot = body.cut_bottom(40.0);
        let ruler = body.cut_top(20.0);
        let channels = info.as_ref().map_or(1, |a| a.channels.max(1)) as usize;
        let plot = body;
        let x_of = |sec: f64| plot.x + (sec / duration) as f32 * plot.w;
        let sec_of = |x: f32| (f64::from((x - plot.x) / plot.w) * duration).clamp(0.0, duration);

        // Ruler in seconds, at a step that leaves room for the labels.
        let step = [0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0]
            .into_iter()
            .find(|st| plot.w / (duration / st) as f32 >= 70.0)
            .unwrap_or(120.0);
        let mut sec = 0.0;
        while sec <= duration + 1e-9 {
            let x = x_of(sec);
            ui.scene.vline(x, ruler.bottom() - 6.0, ruler.bottom(), t.line_strong);
            ui.scene.vline(x, plot.y, plot.bottom(), t.line.alpha(0.5));
            ui.text(
                Rect {
                    x: x + 3.0,
                    y: ruler.y,
                    w: 60.0,
                    h: ruler.h - 4.0,
                },
                &seconds_label(sec, step),
                t.caption,
                t.text_faint,
                Align::Start,
            );
            sec += step;
        }

        // One lane per channel.
        let peaks = s.audio_peaks(asset);
        let engine_rate = s.sample(asset).map_or(48_000.0, |b| f64::from(b.sample_rate));
        let lane_h = plot.h / channels as f32;
        let wave = t.accent.mix(t.text, 0.15);
        for ch in 0..channels {
            let lr = Rect {
                y: plot.y + ch as f32 * lane_h,
                h: lane_h,
                ..plot
            }
            .shrink2(0.0, 2.0);
            ui.scene.rect(lr, 3.0, t.well);
            let mid = lr.center().y;
            ui.scene.hline(lr.x, lr.right(), mid, t.line.alpha(0.6));
            let Some(peaks) = &peaks else {
                if ch == 0 {
                    ui.text(lr, "Loading audio…", t.label, t.text_faint, Align::Center);
                }
                continue;
            };
            let cols = lr.w.max(1.0) as usize;
            let frames = (duration * engine_rate) as usize;
            let amp = lr.h * 0.46;
            let ch_peaks = ch.min(peaks.channels().saturating_sub(1));
            for (i, (lo, hi)) in peaks.query_channel(ch_peaks, 0, frames, cols).enumerate() {
                let x = lr.x + i as f32;
                let y0 = mid - hi.clamp(-1.0, 1.0) * amp;
                let y1 = mid - lo.clamp(-1.0, 1.0) * amp;
                ui.scene.rect(
                    Rect {
                        x,
                        y: y0,
                        w: 1.0,
                        h: (y1 - y0).max(1.0),
                    },
                    0.0,
                    wave,
                );
            }
        }
        // Outside the clip's window is dimmed: it does not play. A clip
        // that plays the whole file needs no marks.
        let partial = w0 > 1e-3 || w1 < duration - 1e-3;
        let dim = t.panel.alpha(0.62);
        let (wx0, wx1) = (x_of(w0.clamp(0.0, duration)), x_of(w1.clamp(0.0, duration)));
        if partial {
        ui.scene.rect(Rect { w: wx0 - plot.x, ..plot }, 0.0, dim);
        ui.scene.rect(
            Rect {
                x: wx1,
                w: plot.right() - wx1,
                ..plot
            },
            0.0,
            dim,
        );
        for x in [wx0, wx1] {
            ui.scene.vline(x, ruler.y + 4.0, plot.bottom(), t.text_dim);
        }
        ui.text(
            Rect {
                x: wx0 + 4.0,
                y: ruler.y,
                w: (wx1 - wx0 - 8.0).max(0.0),
                h: ruler.h - 4.0,
            },
            if reversed { "Clip (reversed)" } else { "Clip" },
            t.caption,
            t.text_dim,
            Align::End,
        );
        }

        // Selecting: drag across the lanes; a click clears.
        let resp = ui.interact(W::new(("sample-plot", clip_id)), plot);
        if resp.hovered {
            ui.set_cursor(CursorIcon::Text);
        }
        if resp.pressed
            && let Some(p) = ui.input.pointer
        {
            ws.sample.drag_from = Some(sec_of(p.x));
            ws.sample.selection = None;
        }
        if (resp.dragging || resp.active)
            && let (Some(from), Some(p)) = (ws.sample.drag_from, ui.input.pointer)
        {
            let to = sec_of(p.x);
            ws.sample.selection = (f64::from((x_of(to) - x_of(from)).abs()) >= 3.0)
                .then(|| (from.min(to), from.max(to)));
        }
        if !ui.input.down[0] {
            ws.sample.drag_from = None;
        }
        if resp.double_clicked {
            // The second press is not the start of a drag.
            ws.sample.drag_from = None;
            ws.sample.selection = Some((w0.max(0.0), w1.min(duration)));
        }
        if let Some((a, b)) = ws.sample.selection {
            let sel = Rect {
                x: x_of(a),
                w: (x_of(b) - x_of(a)).max(1.0),
                ..plot
            };
            ui.scene.rect(sel, 0.0, t.text.alpha(0.12));
            ui.scene.vline(sel.x, ruler.y, plot.bottom(), t.text);
            ui.scene.vline(sel.right(), ruler.y, plot.bottom(), t.text);
        }
        // Playhead, where the clip is playing this file.
        let at = s.position();
        if !reversed && (clip.start.as_f64()..clip.end().as_f64()).contains(&at) {
            let sec = w0 + (tempo.beat_to_seconds(at) - tempo.beat_to_seconds(clip.start.as_f64())) / ratio;
            let x = x_of(sec);
            ui.scene.vline(x, ruler.y, plot.bottom(), t.accent);
            ui.request_repaint();
        }

        // Levels of the selection (or file), then what an edit touches.
        let key = (asset, ws.sample.selection);
        // Measured once a drag settles, not on every frame of it.
        if ws.sample.drag_from.is_none()
            && ws.sample.stats.as_ref().is_none_or(|(k, _)| *k != key)
            && let Some(buf) = s.sample(asset)
        {
            let rate = f64::from(buf.sample_rate);
            let range = ws.sample.selection.map_or((0, usize::MAX), |(a, b)| {
                ((a * rate) as usize, (b * rate).ceil() as usize)
            });
            ws.sample.stats = Some((key, peel_session::audio_stats(&buf, range)));
        }
        let mut foot = foot;
        let line1 = foot.cut_top(20.0);
        if let Some((_, st)) = ws.sample.stats.as_ref().filter(|(k, _)| *k == key) {
            let clip_note = if st.clipped > 0 {
                format!("  ·  {} clipped", st.clipped)
            } else {
                String::new()
            };
            ui.text(
                line1,
                &format!(
                    "Peak {}  ·  RMS {}  ·  DC {:+.2}%{clip_note}",
                    db_label(st.peak_db),
                    db_label(st.rms_db),
                    st.dc * 100.0
                ),
                t.label,
                if st.clipped > 0 { t.warn } else { t.text_dim },
                Align::Start,
            );
        }
        let shared = if moving > 1 {
            format!(" All {moving} takes of this recording switch together.")
        } else if users > moving {
            let others = users - moving;
            format!(
                " {others} other clip{} using this file keep{} the original.",
                if others == 1 { "" } else { "s" },
                if others == 1 { "s" } else { "" }
            )
        } else {
            String::new()
        };
        ui.text(
            foot,
            &format!(
                "Drag to select; double-click selects the clip's part. Each edit makes a new file and the original is never changed.{shared}"
            ),
            t.caption,
            t.text_faint,
            Align::Start,
        );

        if let Some(edit) = chosen
            && let Err(e) = s.edit_audio(clip_id, ws.sample.selection, edit)
        {
            s.notify(e, true);
        }
        ui.scene.pop_clip();
    });
}

fn rate_label(rate: u32) -> String {
    if rate.is_multiple_of(1000) {
        format!("{} kHz", rate / 1000)
    } else {
        format!("{:.1} kHz", f64::from(rate) / 1000.0)
    }
}

fn seconds_label(sec: f64, step: f64) -> String {
    if sec >= 60.0 {
        format!("{}:{:02}", (sec / 60.0) as u32, (sec % 60.0).round() as u32)
    } else if (step * 10.0).fract().abs() > 1e-9 {
        // Steps such as 0.25 or 0.05 need hundredths.
        format!("{sec:.2}")
    } else if step < 1.0 {
        format!("{sec:.1}")
    } else {
        format!("{sec:.0}")
    }
}

fn db_label(db: f32) -> String {
    if db <= -143.0 {
        "−inf".to_string()
    } else {
        format!("{db:.1} dB")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ruler_labels_keep_the_digits_their_step_needs() {
        assert_eq!(seconds_label(0.25, 0.25), "0.25");
        assert_eq!(seconds_label(0.75, 0.25), "0.75");
        assert_eq!(seconds_label(0.5, 0.5), "0.5");
        assert_eq!(seconds_label(0.1 + 0.2, 0.1), "0.3");
        assert_eq!(seconds_label(2.0, 1.0), "2");
        assert_eq!(seconds_label(90.0, 30.0), "1:30");
        assert_eq!(rate_label(44_100), "44.1 kHz");
    }
}
