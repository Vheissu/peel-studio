//! Comp editor: one row per take of a loop recording, with its waveform,
//! and the parts that play lit. Swipe across a take to play it there;
//! click a segment of a take to switch that whole segment to it. Each
//! change splits the recording at the edges and crossfades the joins, so
//! the takes themselves are never cut or lost.

use peel_document::{ClipContent, Id, Time};
use peel_session::Session;
use peel_time::TempoMap;
use peel_ui::Id as W;
use peel_ui::{Align, Color, CursorIcon, LayerId, Rect, Ui, icons};

use crate::workspace::{Focus, Workspace};

/// View state of the comp editor. Session only.
#[derive(Default)]
pub struct CompState {
    /// A clip of the recording being comped.
    pub clip: Option<Id>,
    /// A swipe in progress: take number and the two beats.
    drag: Option<(u32, f64, f64)>,
}

impl CompState {
    pub fn is_open(&self) -> bool {
        self.clip.is_some()
    }
}

pub fn open(ws: &mut Workspace, clip: Id) {
    ws.fx.close();
    ws.io_open = false;
    ws.inst.target = None;
    ws.sample.clip = None;
    ws.pitch.clip = None;
    ws.comp.clip = Some(clip);
    ws.comp.drag = None;
    ws.focus = Some(Focus::Clip(clip));
}

pub fn close(ws: &mut Workspace) {
    ws.comp.clip = None;
    ws.comp.drag = None;
}

/// One take of one segment.
struct Piece {
    number: u32,
    start: f64,
    end: f64,
    active: bool,
    clip: peel_document::Clip,
}

/// Swipes snap to a sixteenth unless Alt is held.
const GRID: f64 = 0.25;

pub fn draw(ui: &mut Ui, area: Rect, s: &mut Session, ws: &mut Workspace) {
    let Some(clip) = ws.comp.clip else {
        // A solo ends with the sheet, however it closed.
        if s.take_audition().is_some() {
            s.set_take_audition(None);
        }
        return;
    };
    let arr = s.project().arrangement();
    let family = arr.comp_family(clip);
    if family.is_empty() {
        close(ws);
        return;
    }
    let hidden = arr.hidden_takes();
    let mut pieces: Vec<Piece> = arr
        .clips
        .iter()
        .filter_map(|c| {
            let t = c.content.take()?;
            family.contains(&t.group).then(|| Piece {
                number: t.number,
                start: c.start.as_f64(),
                end: c.end().as_f64(),
                active: !hidden.contains(&c.id),
                clip: c.clone(),
            })
        })
        .collect();
    pieces.sort_by(|a, b| a.start.total_cmp(&b.start));
    let lane_name = arr
        .tracks
        .iter()
        .find(|t| Some(t.id) == pieces.first().map(|p| p.clip.track))
        .map_or_else(String::new, |t| t.name.clone());
    let mut numbers: Vec<u32> = pieces.iter().map(|p| p.number).collect();
    numbers.sort_unstable();
    numbers.dedup();
    let b0 = pieces.iter().map(|p| p.start).fold(f64::MAX, f64::min);
    let b1 = pieces.iter().map(|p| p.end).fold(f64::MIN, f64::max);
    let asset = match &pieces[0].clip.content {
        ClipContent::Audio { asset, .. } => *asset,
        _ => return,
    };

    let t = ui.theme.clone();
    let sheet = crate::fx_editor::sheet_rect(area);
    ui.with_layer(LayerId::ABOVE, |ui| {
        ui.scene.push_clip_absolute(area);
        ui.scene
            .rect(area, 0.0, Color::rgba(0.03, 0.04, 0.06, 0.62));
        let scrim = ui.interact(W::new("comp-scrim"), area);
        ui.scene.shadow(sheet, t.radius_l, 18.0, t.shadow);
        ui.scene.rect(sheet, t.radius_l, t.panel);
        let swallow = ui.interact(W::new("comp-sheet"), sheet);
        if scrim.clicked && !swallow.hovered {
            close(ws);
            ui.scene.pop_clip();
            return;
        }
        let mut body = sheet;
        let head = body.cut_top(t.header_h + 4.0);
        let mut row = head.shrink2(12.0, 5.0);
        let close_btn =
            ui.icon_button(W::new("comp-close"), row.cut_right(30.0), icons::X, false, None);
        ui.name(&close_btn, "Close comp editor");
        ui.tooltip(&close_btn, "Close (Esc)");
        if close_btn.clicked {
            close(ws);
            ui.scene.pop_clip();
            return;
        }
        ui.text(row.cut_left(52.0), "Comp", t.heading, t.text, Align::Start);
        ui.text(
            row,
            &format!("{lane_name} · {} takes", numbers.len()),
            t.label,
            t.text_dim,
            Align::Start,
        );
        ui.scene.hline(sheet.x, sheet.right(), body.y, t.line);

        let mut body = body.shrink2(14.0, 12.0);
        let foot = body.cut_bottom(28.0);
        let ruler = body.cut_top(20.0);
        let gutter_w = 86.0;
        // The result lane on top, then one row per take filling the rest.
        let result = Rect {
            x: body.x + gutter_w,
            w: body.w - gutter_w,
            ..body.cut_top(30.0)
        };
        body.cut_top(10.0);
        let row_h = (body.h / numbers.len() as f32).clamp(28.0, 140.0);
        let plot = Rect {
            x: body.x + gutter_w,
            w: body.w - gutter_w,
            h: row_h * numbers.len() as f32,
            ..body
        };
        let x_of = |b: f64| plot.x + ((b - b0) / (b1 - b0)) as f32 * plot.w;
        let b_of = |x: f32| b0 + f64::from((x - plot.x) / plot.w) * (b1 - b0);

        // Ruler: bars and beats from the song's signature.
        let sig = s.project().time_signature;
        let bar = sig.bar_length().as_f64();
        let step = if (b1 - b0) / bar > 16.0 { bar * 4.0 } else { bar };
        let mut b = (b0 / step).floor() * step;
        while b <= b1 {
            if b >= b0 {
                let x = x_of(b);
                ui.scene.vline(x, result.y, plot.bottom(), t.line_strong);
                ui.text(
                    Rect {
                        x: x + 3.0,
                        y: ruler.y,
                        w: 48.0,
                        h: ruler.h,
                    },
                    &format!("{}", (b / bar).round() as i64 + 1),
                    t.caption,
                    t.text_faint,
                    Align::Start,
                );
            }
            b += step;
        }
        // Beat ticks between the bars.
        if (b1 - b0) / bar <= 16.0 {
            let mut b = b0.ceil();
            while b < b1 {
                if (b / bar).fract().abs() > 1e-6 {
                    let x = x_of(b);
                    ui.scene.vline(x, plot.y, plot.bottom(), t.line.alpha(0.5));
                }
                b += 1.0;
            }
        }

        // What plays: each segment, named by its take.
        ui.text(
            Rect {
                x: body.x,
                w: gutter_w - 8.0,
                ..result
            },
            "Result",
            t.label,
            t.text,
            Align::Start,
        );
        ui.scene.rect(result, 3.0, t.well);
        // During a solo the comp is not what plays: dim it and say so.
        let solo = s.take_audition().map(|(_, n)| n);
        for p in pieces.iter().filter(|p| p.active) {
            let pr = Rect {
                x: x_of(p.start) + 1.0,
                w: (x_of(p.end) - x_of(p.start) - 2.0).max(1.0),
                ..result.shrink2(0.0, 3.0)
            };
            if solo.is_some() {
                ui.scene.outline(pr, 2.0, 1.0, t.accent.alpha(0.5));
                continue;
            }
            ui.scene.rect(pr, 2.0, t.accent);
            if pr.w > 24.0 {
                ui.text(
                    pr.shrink2(6.0, 0.0),
                    &format!("{}", p.number),
                    t.caption,
                    t.text_on_accent,
                    Align::Start,
                );
            }
        }

        if let Some(n) = solo {
            ui.text(
                result.shrink2(8.0, 0.0),
                &format!("Soloing take {n}. The comp is unchanged."),
                t.caption,
                t.text,
                Align::Start,
            );
        }
        let peaks = s.audio_peaks(asset);
        let tempo = TempoMap::from_segments(&s.project().tempo);
        let rate = s.sample_rate() as f64;
        let alt = ui.input.modifiers.alt;
        let snap = |b: f64| {
            let b = b.clamp(b0, b1);
            if alt { b } else { (b / GRID).round() * GRID }
        };
        let mut apply: Option<(u32, Time, Time)> = None;
        for (k, &n) in numbers.iter().enumerate() {
            let rr = Rect {
                y: plot.y + k as f32 * row_h,
                h: row_h,
                ..plot
            };
            // Solo: hear this take across the whole comp, unchanged.
            let soloed = s.take_audition().is_some_and(|(_, k)| k == n);
            let mut gut = Rect {
                x: body.x,
                w: gutter_w - 6.0,
                ..rr
            };
            let solo_r = Rect::from_center(gut.cut_right(24.0).center(), 24.0, 22.0);
            let solo = ui.icon_button(
                W::new(("comp-solo", clip, n)),
                solo_r,
                icons::HEADPHONES,
                soloed,
                None,
            );
            ui.name(&solo, &format!("Solo take {n}"));
            ui.tooltip(
                &solo,
                if soloed {
                    "Back to the comp"
                } else {
                    "Hear this take all the way through"
                },
            );
            if solo.clicked {
                s.set_take_audition(if soloed { None } else { Some((clip, n)) });
            }
            ui.text(
                gut,
                &format!("Take {n}"),
                t.label,
                if soloed { t.accent } else { t.text_dim },
                Align::Start,
            );
            ui.scene.rect(rr.shrink2(0.0, 1.0), 2.0, t.well);
            for p in pieces.iter().filter(|p| p.number == n) {
                let pr = Rect {
                    x: x_of(p.start),
                    w: (x_of(p.end) - x_of(p.start)).max(1.0),
                    ..rr.shrink2(0.0, 3.0)
                };
                let (fill, wave) = if p.active {
                    (t.raised, t.accent)
                } else {
                    (t.panel_alt, t.text_faint.alpha(0.45))
                };
                ui.scene.rect(pr, 2.0, fill);
                if p.active {
                    ui.scene.rect(Rect { h: 2.0, ..pr }, 0.0, t.accent);
                }
                if let Some(peaks) = &peaks {
                    let c = &p.clip;
                    let src0 = peel_session::clip_source_start_seconds(&tempo, c);
                    let sec0 = tempo.beat_to_seconds(p.start);
                    let frames = peaks.frames() as f64;
                    let (mid, amp) = (pr.center().y, pr.h * 0.45);
                    let cols = pr.w.max(1.0) as usize;
                    for i in 0..cols {
                        let x = pr.x + i as f32;
                        let f = |x: f32| {
                            ((src0 + tempo.beat_to_seconds(b_of(x)) - sec0) * rate)
                                .clamp(0.0, frames)
                        };
                        let (a, z) = (f(x), f(x + 1.0));
                        if z - a < 1.0 {
                            continue;
                        }
                        if let Some((lo, hi)) =
                            peaks.query(a as usize, z as usize, 1).next()
                        {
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
                }
            }
            // Swipe or click on the row.
            let resp = ui.interact(W::new(("comp-row", clip, n)), rr);
            if resp.hovered {
                ui.set_cursor(CursorIcon::Crosshair);
            }
            if resp.pressed
                && let Some(p) = ui.input.pointer
            {
                let b = snap(b_of(p.x));
                ws.comp.drag = Some((n, b, b));
            }
            if (resp.dragging || resp.active)
                && let (Some((dn, from, _)), Some(p)) = (ws.comp.drag, ui.input.pointer)
                && dn == n
            {
                ws.comp.drag = Some((n, from, snap(b_of(p.x))));
            }
            if resp.released
                && let Some((dn, from, to)) = ws.comp.drag.take()
                && dn == n
            {
                let (lo, hi) = (from.min(to), from.max(to));
                if hi - lo >= GRID * 0.5 || alt && hi - lo > 1e-3 {
                    apply = Some((n, time_of(lo), time_of(hi)));
                } else if let Some(p) = pieces
                    .iter()
                    .find(|p| p.number == n && p.start <= from && from < p.end)
                {
                    // A click picks the whole segment under it, at its exact
                    // edges.
                    apply = Some((n, p.clip.start, p.clip.end()));
                }
            }
        }
        if let Some((n, from, to)) = ws.comp.drag {
            let k = numbers.iter().position(|x| *x == n).unwrap_or(0);
            let (lo, hi) = (from.min(to), from.max(to));
            let sel = Rect {
                x: x_of(lo),
                y: plot.y + k as f32 * row_h + 1.0,
                w: (x_of(hi) - x_of(lo)).max(1.0),
                h: row_h - 2.0,
            };
            ui.scene.rect(sel, 3.0, t.text.alpha(0.16));
            ui.scene.outline(sel, 3.0, 1.0, t.text.alpha(0.6));
        }
        if ws.comp.drag.is_some() && !ui.input.down[0] {
            ws.comp.drag = None;
        }
        // The playhead, and a click on the ruler to move it there.
        let ruler_resp = ui.interact(W::new(("comp-ruler", clip)), Rect {
            x: plot.x,
            w: plot.w,
            ..ruler
        });
        if ruler_resp.pressed
            && let Some(p) = ui.input.pointer
        {
            s.seek(b_of(p.x).clamp(b0, b1));
        }
        let at = s.position();
        if (b0..=b1).contains(&at) {
            let x = x_of(at);
            ui.scene.vline(x, ruler.y, plot.bottom(), t.text);
        }
        if let Some((n, from, to)) = apply {
            // Only a comp that changes something becomes an undo step.
            let mut trial = (**s.project().arrangement()).clone();
            let tempo = peel_time::TempoMap::from_segments(&s.project().tempo);
            if trial.comp_take(clip, from, to, n, &tempo) {
                s.doc.edit(format!("Comp take {n}"), |p| {
                    p.arrangement_mut().comp_take(clip, from, to, n, &tempo);
                });
            }
        }
        ui.text(
            foot,
            "Swipe across a take to play it there. Click a segment to switch it. Hold Alt to swipe off the grid. Click the ruler to move the playhead; Space plays.",
            t.caption,
            t.text_faint,
            Align::Start,
        );
        ui.scene.pop_clip();
    });
}

/// A beat position as an exact time, on a 1/960 grid.
fn time_of(b: f64) -> Time {
    Time::new((b * 960.0).round() as i64, 960)
}
