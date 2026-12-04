//! Pitch editor: a sheet that shows an audio clip's notes as blobs on a
//! piano grid, with the sung pitch drawn through each. Drag a note up or
//! down to retune it (to the semitone, to a scale, or freely); Flatten
//! holds its drift on the note's centre. Edits are stored on the clip in
//! source time and rendered in the background, so the original audio is
//! never touched. Timing, splitting and formant are not edited here.

use peel_document::{Clip, ClipContent, Id, PitchEdit};
use peel_effects::melody::{KEYS, NoteBlob, SCALES, nearest_in_scale};
use peel_session::Session;
use peel_time::TempoMap;
use peel_ui::Id as W;
use peel_ui::{Align, Color, CursorIcon, LayerId, MenuItem, Rect, Ui, icons, vec2};

use crate::workspace::{Focus, Workspace};

/// How dragged notes land.
pub const SNAPS: &[&str] = &["Free", "Semitone", "Scale"];
const SNAP_FREE: usize = 0;
const SNAP_SEMITONE: usize = 1;

/// View state of the pitch editor. Session only.
#[derive(Default)]
pub struct PitchState {
    /// The audio clip being edited.
    pub clip: Option<Id>,
    pub snap: usize,
    pub key: usize,
    pub scale: usize,
    /// Index of the selected note in the analysis.
    pub selected: Option<usize>,
    drag: Option<Drag>,
}

/// A note being dragged: shown at `shift` until the button comes up.
#[derive(Clone, Copy)]
struct Drag {
    note: usize,
    base: f32,
    moved: f32,
    shift: f32,
}

impl PitchState {
    pub fn is_open(&self) -> bool {
        self.clip.is_some()
    }
}

pub fn open(ws: &mut Workspace, clip: Id) {
    ws.fx.close();
    ws.io_open = false;
    ws.inst.target = None;
    ws.sample.clip = None;
    ws.comp.clip = None;
    if ws.pitch.clip != Some(clip) {
        ws.pitch.selected = None;
        ws.pitch.drag = None;
    }
    ws.pitch.snap = SNAP_SEMITONE.max(ws.pitch.snap);
    ws.pitch.clip = Some(clip);
    ws.focus = Some(Focus::Clip(clip));
}

pub fn close(ws: &mut Workspace) {
    ws.pitch.clip = None;
    ws.pitch.drag = None;
}

const NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

fn note_name(midi: i32) -> String {
    format!(
        "{}{}",
        NAMES[midi.rem_euclid(12) as usize],
        midi.div_euclid(12) - 1
    )
}

fn is_black(midi: i32) -> bool {
    matches!(midi.rem_euclid(12), 1 | 3 | 6 | 8 | 10)
}

/// The edit a note carries, if any: one whose range is the note's.
fn edit_for(edits: &[PitchEdit], n: &NoteBlob) -> Option<PitchEdit> {
    edits
        .iter()
        .find(|e| (e.start - n.start).abs() < 1e-3 && (e.end - n.end).abs() < 1e-3)
        .copied()
}

/// Where a note lands for a raw shift under the snap mode.
fn snapped(snap: usize, key: usize, scale: usize, centre: f32, raw: f32) -> f32 {
    match snap {
        SNAP_FREE => (raw * 100.0).round() / 100.0,
        SNAP_SEMITONE => (centre + raw).round() - centre,
        _ => nearest_in_scale(centre + raw, key, scale) as f32 - centre,
    }
}

/// Sets (or clears, when both are zero) the edit of `note` on `clip`.
fn set_edit(
    s: &mut Session,
    clip: Id,
    note: &NoteBlob,
    shift: f32,
    flatten: f32,
    label: &str,
    gesture: Option<u64>,
) {
    let n = note.clone();
    let apply = move |p: &mut peel_document::Project| {
        let Some(c) = p.arrangement_mut().clips.iter_mut().find(|c| c.id == clip) else {
            return;
        };
        let ClipContent::Audio { pitch, .. } = &mut c.content else {
            return;
        };
        pitch.retain(|e| !((e.start - n.start).abs() < 1e-3 && (e.end - n.end).abs() < 1e-3));
        if shift.abs() > 1e-4 || flatten > 1e-4 {
            pitch.push(PitchEdit {
                start: n.start,
                end: n.end,
                shift: shift.clamp(-24.0, 24.0),
                flatten: flatten.clamp(0.0, 1.0),
                centre: n.centre,
            });
            pitch.sort_by(|a, b| a.start.total_cmp(&b.start));
        }
    };
    match gesture {
        Some(g) => s.doc.edit_gesture(g, label, apply),
        None => s.doc.edit(label, apply),
    }
}

/// The source window a clip plays, in seconds: (start, end).
fn source_window(s: &Session, clip: &Clip) -> (f64, f64) {
    let tempo = TempoMap::from_segments(&s.project().tempo);
    let start = peel_session::clip_source_start_seconds(&tempo, clip);
    let a = clip.start.as_f64();
    let b = (clip.start + clip.length).as_f64();
    let mut secs = tempo.beat_to_seconds(b) - tempo.beat_to_seconds(a);
    if let Some(r) = peel_session::stretch_ratio(&tempo, clip) {
        secs /= r;
    }
    (start, start + secs.max(0.01))
}

pub fn draw(ui: &mut Ui, area: Rect, s: &mut Session, ws: &mut Workspace) {
    let Some(clip_id) = ws.pitch.clip else {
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
    let ClipContent::Audio { asset, pitch, .. } = &clip.content else {
        close(ws);
        return;
    };
    let (asset, edits) = (*asset, pitch.clone());
    let name = s
        .project()
        .asset(asset)
        .map_or_else(|| "Audio".to_string(), |a| a.name.clone());
    let t = ui.theme.clone();
    let sheet = crate::fx_editor::sheet_rect(area);
    ui.with_layer(LayerId::ABOVE, |ui| {
        ui.scene.push_clip_absolute(area);
        ui.scene
            .rect(area, 0.0, Color::rgba(0.03, 0.04, 0.06, 0.62));
        let scrim = ui.interact(W::new("pe-scrim"), area);
        ui.scene.shadow(sheet, t.radius_l, 18.0, t.shadow);
        ui.scene.rect(sheet, t.radius_l, t.panel);
        let swallow = ui.interact(W::new("pe-sheet"), sheet);
        if scrim.clicked && !swallow.hovered {
            close(ws);
            ui.scene.pop_clip();
            return;
        }
        let mut body = sheet;
        let head = body.cut_top(t.header_h + 4.0);
        let analysis = s.pitch_analysis(asset);
        if header(ui, head, &name, s, ws, clip_id, &edits, analysis.as_deref()) {
            ui.scene.pop_clip();
            return;
        }
        ui.scene.hline(sheet.x, sheet.right(), body.y, t.line);
        let mut body = body.shrink2(14.0, 12.0);
        let foot = body.cut_bottom(36.0);
        body.cut_bottom(8.0);
        let Some(a) = analysis else {
            let msg = if s.audio_loading(asset) || s.sample(asset).is_none() {
                "Loading audio…"
            } else {
                "Finding notes…"
            };
            ui.text(body, msg, t.label, t.text_dim, Align::Center);
            ui.scene.pop_clip();
            return;
        };
        let window = source_window(s, &clip);
        grid(ui, body, s, ws, clip_id, &edits, &a, window);
        footer(ui, foot, s, ws, clip_id, &edits, &a);
        ui.scene.pop_clip();
    });
}

#[allow(clippy::too_many_arguments)]
fn header(
    ui: &mut Ui,
    head: Rect,
    name: &str,
    s: &mut Session,
    ws: &mut Workspace,
    clip: Id,
    edits: &[PitchEdit],
    analysis: Option<&peel_session::PitchAnalysis>,
) -> bool {
    let t = ui.theme.clone();
    let mut row = head.shrink2(12.0, 5.0);
    let close_btn = ui.icon_button(
        W::new("pe-close"),
        row.cut_right(30.0),
        icons::X,
        false,
        None,
    );
    ui.name(&close_btn, "Close pitch editor");
    ui.tooltip(&close_btn, "Close (Esc)");
    if close_btn.clicked {
        close(ws);
        return true;
    }
    row.cut_right(8.0);
    let reset = ui.button(W::new("pe-reset"), row.cut_right(64.0), "Reset");
    ui.tooltip(&reset, "Remove every pitch edit from this clip");
    if reset.clicked && !edits.is_empty() {
        s.doc.edit("Reset pitch", |p| {
            if let Some(c) = p.arrangement_mut().clips.iter_mut().find(|c| c.id == clip)
                && let ClipContent::Audio { pitch, .. } = &mut c.content
            {
                pitch.clear();
            }
        });
    }
    row.cut_right(6.0);
    let snap_all = ui.button(W::new("pe-snap-all"), row.cut_right(76.0), "Snap all");
    ui.tooltip(
        &snap_all,
        "Move every note to the nearest note of the snap setting",
    );
    if snap_all.clicked
        && let Some(a) = analysis
    {
        let (snap, key, scale) = (
            ws.pitch.snap.max(SNAP_SEMITONE),
            ws.pitch.key,
            ws.pitch.scale,
        );
        let notes = a.notes.clone();
        let old: Vec<PitchEdit> = edits.to_vec();
        s.doc.edit("Snap notes", |p| {
            let Some(c) = p.arrangement_mut().clips.iter_mut().find(|c| c.id == clip) else {
                return;
            };
            let ClipContent::Audio { pitch, .. } = &mut c.content else {
                return;
            };
            pitch.clear();
            for n in &notes {
                let flatten = edit_for(&old, n).map_or(0.0, |e| e.flatten);
                let shift = snapped(snap, key, scale, n.centre, 0.0);
                if shift.abs() > 1e-4 || flatten > 1e-4 {
                    pitch.push(PitchEdit {
                        start: n.start,
                        end: n.end,
                        shift,
                        flatten,
                        centre: n.centre,
                    });
                }
            }
        });
    }
    row.cut_right(12.0);

    ui.text(row.cut_left(44.0), "Pitch", t.heading, t.text, Align::Start);
    let title_w = (ui.measure(name, t.label).x + 12.0).min(row.w * 0.3);
    let title = row.cut_left(title_w);
    let shown = ui.fit_text(name, t.label, title.w);
    ui.text(title, &shown, t.label, t.text_dim, Align::Start);
    row.cut_left(8.0);
    ui.divider_v(row.cut_left(1.0));
    row.cut_left(10.0);
    ui.text(
        row.cut_left(36.0),
        "Snap",
        t.caption,
        t.text_dim,
        Align::Start,
    );
    let mut snap = ws.pitch.snap;
    if ui.segmented(
        W::new("pe-snap"),
        row.cut_left(210.0).shrink2(0.0, 2.0),
        SNAPS,
        &mut snap,
    ) {
        ws.pitch.snap = snap;
    }
    if ws.pitch.snap == 2 {
        row.cut_left(8.0);
        let kr = row.cut_left(64.0).shrink2(0.0, 2.0);
        let kid = W::new("pe-key");
        if ui.dropdown(kid, kr, KEYS[ws.pitch.key], "Key").clicked {
            ui.open_popup(kid.with("menu"), kr);
        }
        let items: Vec<MenuItem> = KEYS
            .iter()
            .enumerate()
            .map(|(i, k)| MenuItem::new(*k).checked(i == ws.pitch.key))
            .collect();
        if let Some(i) = ui.menu(kid.with("menu"), vec2(kr.x, kr.bottom() + 4.0), &items) {
            ws.pitch.key = i;
        }
        row.cut_left(6.0);
        let sr = row.cut_left(150.0).shrink2(0.0, 2.0);
        let sid = W::new("pe-scale");
        if ui
            .dropdown(sid, sr, SCALES[ws.pitch.scale], "Scale")
            .clicked
        {
            ui.open_popup(sid.with("menu"), sr);
        }
        let items: Vec<MenuItem> = SCALES
            .iter()
            .enumerate()
            .map(|(i, k)| MenuItem::new(*k).checked(i == ws.pitch.scale))
            .collect();
        if let Some(i) = ui.menu(sid.with("menu"), vec2(sr.x, sr.bottom() + 4.0), &items) {
            ws.pitch.scale = i;
        }
    }
    false
}

/// Shift and flatten a note shows with: the drag preview, else its edit.
fn shown(ws: &Workspace, edits: &[PitchEdit], i: usize, n: &NoteBlob) -> (f32, f32) {
    let e = edit_for(edits, n);
    let flatten = e.map_or(0.0, |e| e.flatten);
    match ws.pitch.drag {
        Some(d) if d.note == i => (d.shift, flatten),
        _ => (e.map_or(0.0, |e| e.shift), flatten),
    }
}

#[allow(clippy::too_many_arguments)]
fn grid(
    ui: &mut Ui,
    area: Rect,
    s: &mut Session,
    ws: &mut Workspace,
    clip: Id,
    edits: &[PitchEdit],
    a: &peel_session::PitchAnalysis,
    (w0, w1): (f64, f64),
) {
    let t = ui.theme.clone();
    let mut area = area;
    let ruler = area.cut_top(20.0);
    let gutter = area.cut_left(44.0);
    let plot = area;
    ui.scene.rect(plot, t.radius_s, t.well);

    // Notes in the window, and the pitch range to show.
    let visible: Vec<usize> = a
        .notes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.end > w0 && n.start < w1)
        .map(|(i, _)| i)
        .collect();
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for &i in &visible {
        let n = &a.notes[i];
        let (shift, _) = shown(ws, edits, i, n);
        for m in [n.centre, n.centre + shift] {
            lo = lo.min(m);
            hi = hi.max(m);
        }
    }
    if lo > hi {
        (lo, hi) = (55.0, 67.0);
    }
    let mid = (lo + hi) * 0.5;
    let span = (hi - lo + 10.0).max(18.0);
    let top = (mid + span * 0.5).ceil() as i32;
    let bottom = (mid - span * 0.5).floor() as i32;
    let rows = (top - bottom + 1) as f32;
    let row_h = plot.h / rows;
    let y_of = |m: f32| plot.y + (top as f32 + 0.5 - m) * row_h;
    let x_of = |sec: f64| plot.x + ((sec - w0) / (w1 - w0)) as f32 * plot.w;

    ui.scene.push_clip(plot);
    for k in bottom..=top {
        let y = y_of(k as f32) - row_h * 0.5;
        if is_black(k) {
            ui.scene.rect(
                Rect {
                    x: plot.x,
                    y,
                    w: plot.w,
                    h: row_h,
                },
                0.0,
                Color::rgba(0.0, 0.0, 0.0, 0.18),
            );
        }
        if k.rem_euclid(12) == 0 {
            ui.scene.hline(plot.x, plot.right(), y + row_h, t.line);
        }
    }
    // Second lines.
    let len = w1 - w0;
    let step = if len > 20.0 {
        5.0
    } else if len > 6.0 {
        1.0
    } else {
        0.5
    };
    let mut sec = (w0 / step).ceil() * step;
    while sec < w1 {
        let x = x_of(sec);
        ui.scene.vline(x, plot.y, plot.bottom(), t.line.alpha(0.5));
        sec += step;
    }
    // The recording itself, faint behind the notes, so a note can be
    // matched to the sound it came from.
    let asset = s
        .project()
        .arrangement()
        .clips
        .iter()
        .find(|c| c.id == clip)
        .and_then(|c| match &c.content {
            peel_document::ClipContent::Audio { asset, .. } => Some(*asset),
            _ => None,
        });
    if let Some(peaks) = asset.and_then(|a| s.audio_peaks(a)) {
        let rate = s.sample_rate() as f64;
        let frames = peaks.frames() as f64;
        let (mid, amp) = (plot.center().y, plot.h * 0.42);
        let shade = t.text.alpha(0.07);
        let cols = plot.w.max(1.0) as usize;
        let frame = |x: f32| (((x - plot.x) / plot.w) as f64 * (w1 - w0) + w0) * rate;
        for i in 0..cols {
            let x = plot.x + i as f32;
            let (f0, f1) = (
                frame(x).clamp(0.0, frames),
                frame(x + 1.0).clamp(0.0, frames),
            );
            if f1 - f0 < 1.0 {
                continue;
            }
            if let Some((lo, hi)) = peaks.query(f0 as usize, f1 as usize, 1).next() {
                let peak = hi.abs().max(lo.abs()).min(1.0);
                let h = (peak * amp).max(0.5);
                ui.scene.rect(
                    Rect {
                        x,
                        y: mid - h,
                        w: 1.0,
                        h: h * 2.0,
                    },
                    0.0,
                    shade,
                );
            }
        }
    }
    ui.scene.pop_clip();

    // Ruler and key names.
    let mut sec = (w0 / step).ceil() * step;
    while sec < w1 {
        let x = x_of(sec);
        let label = format!("{:.1}s", sec - w0);
        ui.text(
            Rect {
                x: x + 3.0,
                y: ruler.y,
                w: 60.0,
                h: ruler.h,
            },
            &label,
            t.caption,
            t.text_faint,
            Align::Start,
        );
        sec += step;
    }
    for k in bottom..=top {
        if row_h < 11.0 && k.rem_euclid(12) != 0 {
            continue;
        }
        let y = y_of(k as f32);
        ui.text(
            Rect {
                x: gutter.x,
                y: y - 8.0,
                w: gutter.w - 8.0,
                h: 16.0,
            },
            &note_name(k),
            t.caption,
            if k.rem_euclid(12) == 0 {
                t.text_dim
            } else {
                t.text_faint
            },
            Align::End,
        );
    }

    // Notes.
    let accent = t.accent;
    let (snap, key, scale) = (ws.pitch.snap, ws.pitch.key, ws.pitch.scale);
    ui.scene.push_clip(plot);
    let bg = ui.interact(W::new(("pe-bg", clip)), plot);
    if bg.clicked {
        ws.pitch.selected = None;
    }
    for &i in &visible {
        let n = a.notes[i].clone();
        let (shift, flatten) = shown(ws, edits, i, &n);
        let (x0, x1) = (x_of(n.start), x_of(n.end));
        let blob = Rect {
            x: x0,
            y: y_of(n.centre + shift) - row_h * 0.42,
            w: (x1 - x0).max(3.0),
            h: row_h * 0.84,
        };
        let selected = ws.pitch.selected == Some(i);
        if shift.abs() > 1e-3 {
            let ghost = Rect {
                y: y_of(n.centre) - row_h * 0.42,
                ..blob
            };
            ui.scene.outline(ghost, 4.0, 1.0, t.text_faint.alpha(0.5));
        }
        let id = W::new(("pe-note", clip, i));
        let resp = ui.interact(id, blob);
        let hot = resp.hovered || resp.active;
        // Solid blobs: grey while untouched, the accent once retuned or
        // flattened, so edited notes stand out at a glance.
        let edited = shift.abs() > 1e-3 || flatten > 1e-3;
        let base = if edited {
            accent.mix(t.raised, 0.15)
        } else {
            t.control_active
        };
        let fill = if hot { base.lighten(0.07) } else { base };
        ui.scene.rect(blob, 4.0, fill);
        if selected {
            ui.scene.outline(blob, 4.0, 1.5, t.text);
        }
        let ink = crate::util::ink_on(fill);
        // The sung pitch through the note, as it will sound.
        let pts: Vec<_> = a
            .track
            .times
            .iter()
            .zip(&a.track.midi)
            .filter_map(|(time, m)| {
                let sec = *time as f64 / f64::from(a.track.sample_rate);
                (sec >= n.start && sec <= n.end && m.is_finite()).then(|| {
                    let heard = m + shift + flatten * (n.centre - m);
                    vec2(x_of(sec), y_of(heard))
                })
            })
            .collect();
        if pts.len() > 1 {
            ui.scene.polyline(&pts, 1.5, ink.alpha(0.85));
        }
        if resp.hovered {
            ui.set_cursor(CursorIcon::Grab);
            ui.tooltip(
                &resp,
                &format!(
                    "{}  {:+.0} ct",
                    note_name((n.centre + shift).round() as i32),
                    ((n.centre + shift) - (n.centre + shift).round()) * 100.0
                ),
            );
        }
        if resp.pressed {
            ws.pitch.selected = Some(i);
            let base = edit_for(edits, &n).map_or(0.0, |e| e.shift);
            ws.pitch.drag = Some(Drag {
                note: i,
                base,
                moved: 0.0,
                shift: base,
            });
        }
        if resp.dragging
            && let Some(d) = ws.pitch.drag.as_mut()
            && d.note == i
        {
            d.moved -= resp.drag_delta.y / row_h;
            let mode = if ui.input.modifiers.alt {
                SNAP_FREE
            } else {
                snap
            };
            d.shift = snapped(mode, key, scale, n.centre, d.base + d.moved).clamp(-24.0, 24.0);
            ui.set_cursor(CursorIcon::Grabbing);
        }
        if resp.released
            && let Some(d) = ws.pitch.drag.take()
            && (d.shift - d.base).abs() > 1e-4
        {
            set_edit(s, clip, &n, d.shift, flatten, "Move note", None);
        }
        if resp.double_clicked {
            let to = snapped(snap.max(SNAP_SEMITONE), key, scale, n.centre, 0.0);
            set_edit(s, clip, &n, to, flatten, "Snap note", None);
        }
    }
    ui.scene.pop_clip();
    if ws.pitch.drag.is_some() && !ui.input.down[0] {
        ws.pitch.drag = None;
    }
    // Delete removes the selected note's edit.
    if let Some(i) = ws.pitch.selected
        && let Some(n) = a.notes.get(i)
        && edit_for(edits, n).is_some()
        && !ui.any_popup()
        && (ui.input.take_named(peel_ui::NamedKey::Delete)
            || ui.input.take_named(peel_ui::NamedKey::Backspace))
    {
        set_edit(s, clip, n, 0.0, 0.0, "Reset note", None);
    }
}

fn footer(
    ui: &mut Ui,
    foot: Rect,
    s: &mut Session,
    ws: &mut Workspace,
    clip: Id,
    edits: &[PitchEdit],
    a: &peel_session::PitchAnalysis,
) {
    let t = ui.theme.clone();
    let mut row = foot;
    let Some((i, n)) = ws
        .pitch
        .selected
        .and_then(|i| a.notes.get(i).map(|n| (i, n.clone())))
    else {
        let hint = if a.notes.is_empty() {
            "No notes found. Pitch editing works on a single voice or instrument."
        } else {
            "Drag a note to retune it. Hold Alt for free tuning; double-click to snap."
        };
        ui.text(row, hint, t.caption, t.text_faint, Align::Start);
        return;
    };
    let (shift, flatten) = shown(ws, edits, i, &n);
    let now = n.centre + shift;
    let label = format!(
        "{}  {:+.0} ct",
        note_name(now.round() as i32),
        (now - now.round()) * 100.0
    );
    ui.text(
        row.cut_left(110.0),
        &label,
        t.readout_small,
        t.text,
        Align::Start,
    );
    row.cut_left(12.0);
    for (name, k) in [("Shift", 0), ("Flatten", 1)] {
        ui.text(
            row.cut_left(52.0),
            name,
            t.caption,
            t.text_dim,
            Align::Start,
        );
        let id = W::new(("pe-num", clip, i, k));
        let mut v = f64::from(if k == 0 { shift } else { flatten * 100.0 });
        let (lo, hi, per) = if k == 0 {
            (-12.0, 12.0, 0.01)
        } else {
            (0.0, 100.0, 0.5)
        };
        let fmt = if k == 0 {
            (|v: f64| format!("{v:+.2} st")) as fn(f64) -> String
        } else {
            (|v: f64| format!("{v:.0}%")) as fn(f64) -> String
        };
        let resp = ui.drag_number(
            id,
            row.cut_left(84.0).shrink2(0.0, 4.0),
            &mut v,
            lo,
            hi,
            per,
            t.readout_small,
            t.text,
            fmt,
        );
        ui.name(&resp, &format!("Note {}", name.to_lowercase()));
        if k == 1 {
            ui.tooltip(&resp, "How much of the note's drift to hold on its centre");
        }
        if resp.changed {
            let (sh, fl) = if k == 0 {
                (v as f32, flatten)
            } else {
                (shift, v as f32 / 100.0)
            };
            let label = if k == 0 { "Shift note" } else { "Flatten note" };
            set_edit(s, clip, &n, sh, fl, label, Some(id.0));
        }
        if resp.released {
            s.doc.end_gesture();
        }
        row.cut_left(16.0);
    }
    if s.stretching() {
        ui.text(row, "Rendering…", t.caption, t.text_faint, Align::End);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapping_lands_on_notes() {
        // A note centred 30 cents sharp of A3.
        let c = 57.3;
        assert!((snapped(SNAP_SEMITONE, 0, 0, c, 0.0) - -0.3).abs() < 1e-5);
        assert!((snapped(SNAP_SEMITONE, 0, 0, c, 1.6) - 1.7).abs() < 1e-5);
        // In C major A#3 is not available: a drag toward it lands on B3.
        assert!((snapped(2, 0, 1, c, 1.3) - 1.7).abs() < 1e-5);
        assert!((snapped(SNAP_FREE, 0, 0, c, 0.123) - 0.12).abs() < 1e-5);
        assert_eq!(note_name(57), "A3");
        assert_eq!(note_name(60), "C4");
    }
}
