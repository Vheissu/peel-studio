//! Audio editor: the whole file under an audio clip, one lane per channel,
//! with the part the clip plays marked. Drag to select a stretch, then
//! process it (or the whole file with nothing selected). Each edit writes
//! a new file and is one undo step; the original file is never changed.

use peel_document::{ClipContent, Id};
use peel_session::{AudioEdit, AudioStats, MarkerEdge, Session};
use peel_time::TempoMap;
use peel_ui::Id as W;
use peel_ui::{Align, Color, CursorIcon, LayerId, MenuItem, Rect, Ui, icons, vec2};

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
    /// Where a click left the insertion point, in seconds: where a paste
    /// goes when nothing is selected.
    pub cursor: Option<f64>,
    /// Level figures for (asset, selection), kept until either changes.
    stats: Option<(StatsKey, AudioStats)>,
    /// Where an asset's sound starts and ends, kept per asset.
    span: Option<(Id, Option<(f64, f64)>)>,
    /// The marker whose menu is open, and where.
    mark_menu: Option<(usize, Rect)>,
    /// The marker being renamed.
    renaming: Option<Id>,
    /// The region whose note is being typed.
    noting: Option<Id>,
    /// A press on a marker, region or region edge: the widget, where it
    /// went down (x, pixels), how far the grabbed point is from what it
    /// moves (seconds), and whether it has moved far enough to drag.
    mark_press: Option<(W, f32, f64, bool)>,
    /// The hits in a file, in seconds, found the first time one of its
    /// markers is grabbed: what a drag snaps to.
    hits: Option<(Id, Vec<f64>)>,
    /// The stretch of the file in view, in seconds; the whole file when
    /// `None`.
    pub view: Option<(f64, f64)>,
    /// A stretch being auditioned: its seconds and when it started (UI
    /// time).
    pub audition: Option<(f64, f64, f64)>,
    /// Showing the spectrum instead of the waveform.
    pub spectrum: bool,
    /// The frequencies a box selected in the spectrum spans, in Hz; all of
    /// them when `None`.
    pub band: Option<(f32, f32)>,
    /// Where a box drag started, in Hz.
    drag_hz: Option<f32>,
    /// The spectrogram in view, kept until the view changes.
    spectrogram: Option<Spectrogram>,
}

/// Spectrum columns on a fixed grid of times, so scrolling only works out
/// the new ones: each holds `rows` levels in dB, low frequencies first.
struct Spectrogram {
    /// The asset, the grid step (seconds, as bits) and the rows.
    key: (Id, u64, usize),
    columns: std::collections::HashMap<i64, Vec<f32>>,
}

/// The lowest frequency the spectrum shows, in Hz.
const LOW_HZ: f32 = 30.0;
/// The quietest level the spectrum shows, in dB below the loudest in view.
const FLOOR_DB: f32 = -84.0;
/// Samples per spectrum column.
const COLUMN_SIZE: usize = 2048;

/// Works out the columns `indices` (times `index · step` seconds) of
/// `buf`, its channels mixed, as `rows` levels in dB on a log frequency
/// scale.
fn spectrum_columns(
    buf: &peel_media::SampleBuffer,
    step: f64,
    indices: &[i64],
    rows: usize,
) -> Vec<(i64, Vec<f32>)> {
    let rate = buf.sample_rate;
    let n = buf.frames();
    let k = buf.channels.len().max(1) as f32;
    let span = (rate / 2.0 / LOW_HZ).ln();
    let mut analyser = peel_dsp::spectral::Columns::new(COLUMN_SIZE);
    // Each row's bins, worked out once.
    let bins: Vec<(usize, usize)> = (0..rows)
        .map(|r| {
            let lo = LOW_HZ * (span * r as f32 / rows as f32).exp();
            let hi = LOW_HZ * (span * (r + 1) as f32 / rows as f32).exp();
            let b1 = ((hi / rate * COLUMN_SIZE as f32).ceil() as usize).min(COLUMN_SIZE / 2);
            (((lo / rate * COLUMN_SIZE as f32) as usize).min(b1), b1)
        })
        .collect();
    let frame = |index: i64, out: &mut Vec<f32>| {
        let center = (index as f64 * step * f64::from(rate)) as isize;
        let start = center - (COLUMN_SIZE / 2) as isize;
        out.clear();
        out.extend((0..COLUMN_SIZE).map(|i| {
            let at = start + i as isize;
            if at >= 0 && (at as usize) < n {
                buf.channels.iter().map(|ch| ch[at as usize]).sum::<f32>() / k
            } else {
                0.0
            }
        }));
    };
    let levels = |mags: &[f32]| -> Vec<f32> {
        bins.iter()
            .map(|&(b0, b1)| {
                let m = mags[b0..=b1].iter().fold(0.0f32, |a, &b| a.max(b));
                20.0 * m.max(1e-9).log10()
            })
            .collect()
    };
    let (mut fa, mut fb) = (Vec::new(), Vec::new());
    let (mut ma, mut mb) = (
        vec![0.0; COLUMN_SIZE / 2 + 1],
        vec![0.0; COLUMN_SIZE / 2 + 1],
    );
    let mut out = Vec::with_capacity(indices.len());
    for pair in indices.chunks(2) {
        frame(pair[0], &mut fa);
        frame(*pair.last().unwrap_or(&pair[0]), &mut fb);
        analyser.pair(&fa, &fb, &mut ma, &mut mb);
        out.push((pair[0], levels(&ma)));
        if pair.len() == 2 {
            out.push((pair[1], levels(&mb)));
        }
    }
    out
}

/// How close a dragged edge comes to a hit before landing on it, in pixels.
const SNAP_PX: f32 = 6.0;

/// The narrowest view, in seconds: a few hundred samples across.
const MIN_VIEW_S: f64 = 0.005;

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
        ws.sample.cursor = None;
        ws.sample.view = None;
        ws.sample.audition = None;
    }
    ws.sample.clip = Some(clip);
    ws.sample.drag_from = None;
    ws.focus = Some(Focus::Clip(clip));
}

pub fn close(ws: &mut Workspace) {
    ws.sample.band = None;
    // An audition still playing is stopped on the next frame.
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
        // An audition ends with the sheet, however it closed.
        if ws.sample.audition.take().is_some() {
            s.stop_preview();
        }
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
        // A cut that removed this piece of a comp: show what is left.
        match s.take_cut_replacement(clip_id) {
            Some(next) => ws.sample.clip = Some(next),
            None => close(ws),
        }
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
        // Crop and Delete change the file's length: they need a selection,
        // and say why when they cannot apply.
        bar.cut_left(10.0);
        for (k, (label, edit)) in [("Crop", AudioEdit::Crop), ("Delete", AudioEdit::Delete)]
            .into_iter()
            .enumerate()
        {
            let w = ui.measure(label, t.label).x + 22.0;
            let r = bar.cut_left(w);
            bar.cut_left(4.0);
            let refusal = match ws.sample.selection {
                None => Some(format!("Select the audio to {} first", label.to_lowercase())),
                Some(range) => s.cut_refusal(clip_id, range, edit),
            };
            let resp = ui.button(W::new(("sample-cut", k)), r, label);
            if refusal.is_some() {
                ui.scene.rect(r, t.radius_m, t.panel.alpha(0.55));
            }
            ui.tooltip(
                &resp,
                refusal.as_deref().unwrap_or(match (edit, moving > 1) {
                    (AudioEdit::Crop, false) => "Keep only the selection; the clip keeps its timing",
                    (AudioEdit::Crop, true) => {
                        "Keep the same part of every take; they keep their timing"
                    }
                    (_, false) => "Remove the selection and close the gap (Delete)",
                    (_, true) => "Remove the same part from every take (Delete)",
                }),
            );
            if resp.clicked && !busy && refusal.is_none() {
                chosen = Some(edit);
            }
        }
        // Delete or Backspace removes the selection.
        if ws.sample.selection.is_some()
            && !busy
            && !ui.any_popup()
            && !ui.text_focus()
            && (ui.input.take_named(peel_ui::NamedKey::Delete)
                || ui.input.take_named(peel_ui::NamedKey::Backspace))
        {
            chosen = Some(AudioEdit::Delete);
        }
        // Copy, and Paste over the selection or in at the cursor.
        bar.cut_left(10.0);
        let paste_at = ws
            .sample
            .selection
            .or(ws.sample.cursor.map(|c| (c, c)));
        let paste_refusal = match (s.audio_clipboard_seconds(), paste_at) {
            (None, _) => Some("Copy some audio first".to_string()),
            (Some(_), None) => Some("Click where to paste, or select what to replace".to_string()),
            (Some(_), Some(range)) => s.cut_refusal(clip_id, range, AudioEdit::Paste),
        };
        let copy_r = bar.cut_left(ui.measure("Copy", t.label).x + 22.0);
        bar.cut_left(4.0);
        let paste_r = bar.cut_left(ui.measure("Paste", t.label).x + 22.0);
        let copy = ui.button(W::new(("sample-clip", 0)), copy_r, "Copy");
        if ws.sample.selection.is_none() {
            ui.scene.rect(copy_r, t.radius_m, t.panel.alpha(0.55));
        }
        let cmd = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };
        let copy_tip = if ws.sample.selection.is_some() {
            format!("Copy the selection ({cmd}+C; {cmd}+X cuts)")
        } else {
            "Select the audio to copy first".to_string()
        };
        ui.tooltip(&copy, &copy_tip);
        let paste = ui.button(W::new(("sample-clip", 1)), paste_r, "Paste");
        if paste_refusal.is_some() {
            ui.scene.rect(paste_r, t.radius_m, t.panel.alpha(0.55));
        }
        let paste_tip = paste_refusal.clone().unwrap_or_else(|| {
            format!("Paste over the selection, or in at the cursor ({cmd}+V)")
        });
        ui.tooltip(&paste, &paste_tip);
        // Less common edits, in a menu.
        bar.cut_left(10.0);
        let more_r = bar.cut_left(ui.measure("More", t.label).x + 22.0);
        let more = ui.button(W::new(("sample-more", clip_id)), more_r, "More");
        ui.tooltip(
            &more,
            "Reverse, channels, trimming silence, new clips, and repairs in the spectrum",
        );
        let menu_id = W::new(("sample-more-menu", clip_id));
        if more.clicked {
            ui.open_popup(menu_id, more_r);
        }
        // Markers, slicing and what regions become, in their own menu.
        bar.cut_left(4.0);
        let regions_r = bar.cut_left(ui.measure("Regions", t.label).x + 22.0);
        let regions_btn = ui.button(W::new(("sample-regions", clip_id)), regions_r, "Regions");
        ui.tooltip(&regions_btn, "Markers, slicing, and regions as clips, samplers or files");
        let regions_menu = W::new(("sample-regions-menu", clip_id));
        if regions_btn.clicked {
            ui.open_popup(regions_menu, regions_r);
        }
        // What was done to the file, and going back to an earlier version.
        bar.cut_left(4.0);
        let history: Vec<peel_document::AudioStep> =
            info.as_ref().map(|a| a.history.clone()).unwrap_or_default();
        let history_r = bar.cut_left(ui.measure("History", t.label).x + 22.0);
        let history_btn = ui.button(W::new(("sample-history", clip_id)), history_r, "History");
        if history.is_empty() {
            ui.scene.rect(history_r, t.radius_m, t.panel.alpha(0.55));
        }
        ui.tooltip(
            &history_btn,
            if history.is_empty() {
                "The edits made to this audio will be listed here"
            } else {
                "The edits made to this audio; pick one to go back to it"
            },
        );
        let history_menu = W::new(("sample-history-menu", clip_id));
        if history_btn.clicked && !history.is_empty() {
            ui.open_popup(history_menu, history_r);
        }
        if ui.is_popup_open(history_menu) {
            let mut items = vec![
                MenuItem::new("Original")
                    .checked(history.is_empty())
                    .enabled(s.audio_version_refusal(clip_id, 0).is_none()),
            ];
            for (k, step) in history.iter().enumerate() {
                let label = match step.range {
                    Some((a, b)) => format!(
                        "{} · {}–{} s",
                        step.label,
                        seconds_label(a, 0.01),
                        seconds_label(b, 0.01)
                    ),
                    None => step.label.clone(),
                };
                let version = k + 1;
                items.push(
                    MenuItem::new(label)
                        .checked(version == history.len())
                        .enabled(
                            version == history.len()
                                || s.audio_version_refusal(clip_id, version).is_none(),
                        ),
                );
            }
            if history.iter().any(|h| h.reshapes) {
                items.push(MenuItem::Separator);
                items.push(
                    MenuItem::new("Undo to go back past a cut, paste or reverse").enabled(false),
                );
            }
            if let Some(version) =
                ui.menu(history_menu, vec2(history_r.x, history_r.bottom() + 4.0), &items)
                && version < history.len()
                && !busy
                && let Err(e) = s.restore_audio_version(clip_id, version)
            {
                s.notify(e, true);
            }
        }
        let stereo = channels_of(&info) >= 2;
        let has_regions = info
            .as_ref()
            .is_some_and(|a| a.markers.iter().any(|m| m.end.is_some()));
        // Trimming crops the file to where its sound starts and ends.
        let span = if ui.is_popup_open(menu_id) {
            match ws.sample.span {
                Some((k, v)) if k == asset => v,
                _ => {
                    let v = s.audio_sound_span(asset);
                    if s.sample(asset).is_some() {
                        ws.sample.span = Some((asset, v));
                    }
                    v
                }
            }
        } else {
            None
        };
        let trim = span.filter(|&(a, b)| {
            // The file's sound spans every take, so this is for single clips.
            moving == 1
                && (a > 1e-4 || b < duration - 1e-4)
                && s.cut_refusal(clip_id, (a, b), AudioEdit::Crop).is_none()
        });
        // A box drawn in the spectrum: a stretch and a band of frequencies.
        let boxed = ws.sample.selection.is_some() && ws.sample.band.is_some();
        let items = [
            MenuItem::new("Reverse"),
            MenuItem::new("Swap channels").enabled(stereo),
            MenuItem::new("Mix to mono").enabled(stereo),
            MenuItem::Separator,
            MenuItem::new("Trim silence").enabled(trim.is_some()),
            MenuItem::Separator,
            MenuItem::new("New clip from selection").enabled(ws.sample.selection.is_some()),
            MenuItem::Separator,
            MenuItem::new(if ws.sample.band.is_some() {
                "Repair box"
            } else {
                "Repair selection"
            })
            .enabled(ws.sample.selection.is_some()),
            MenuItem::new("Reduce box by 6 dB").enabled(boxed),
            MenuItem::new("Reduce box by 12 dB").enabled(boxed),
            MenuItem::new("Remove box").enabled(boxed),
        ];
        let mut add_mark = false;
        let mut trim_chosen = false;
        match ui.menu(menu_id, vec2(more_r.x, more_r.bottom() + 4.0), &items) {
            Some(0) => chosen = Some(AudioEdit::Reverse),
            Some(1) => chosen = Some(AudioEdit::SwapChannels),
            Some(2) => chosen = Some(AudioEdit::MixToMono),
            Some(8) => chosen = Some(AudioEdit::Repair(ws.sample.band)),
            Some(n @ 9..=11) => {
                if let Some(band) = ws.sample.band {
                    chosen = Some(AudioEdit::ReduceBand(band, [6.0, 12.0, 60.0][n - 9]));
                }
            }
            Some(4) if trim.is_some() => trim_chosen = true,
            Some(6) => {
                if let Some(range) = ws.sample.selection {
                    match s.clip_from_audio(clip_id, range) {
                        Ok(new) => {
                            let p = s.project();
                            let bar = p.time_signature.bar_length();
                            let at = p
                                .arrangement()
                                .clips
                                .iter()
                                .find(|c| c.id == new)
                                .map_or(0, |c| (c.start.as_f64() / bar.as_f64()).round() as i64 + 1);
                            s.notify(format!("Added a clip at bar {at}"), false);
                        }
                        Err(e) => s.notify(e, true),
                    }
                }
            }
            _ => {}
        }
        if let Some(ch) = s.take_new_instrument() {
            ws.selected_channel = Some(ch);
        }
        let writing = s.region_job_busy();
        let region_items = [
            MenuItem::new(if ws.sample.selection.is_some() {
                "Add region"
            } else {
                "Add marker"
            })
            .shortcut("M")
            .enabled(ws.sample.selection.is_some() || ws.sample.cursor.is_some()),
            MenuItem::new("Slice at transients"),
            MenuItem::Separator,
            MenuItem::new("Regions to clips").enabled(has_regions),
            MenuItem::new("Regions to samplers").enabled(has_regions && !writing),
            MenuItem::new("Regions to pattern").enabled(has_regions && !writing),
            MenuItem::new("Regions to instrument").enabled(has_regions && !s.instrument_busy()),
            MenuItem::new("Export regions…").enabled(has_regions && !writing),
        ];
        let count = |n: usize, what: &str| format!("Added {n} {what}{}", if n == 1 { "" } else { "s" });
        match ui.menu(regions_menu, vec2(regions_r.x, regions_r.bottom() + 4.0), &region_items) {
            Some(0) => add_mark = true,
            Some(1) => match s.slice_at_transients(asset, ws.sample.selection) {
                Ok(n) => s.notify(count(n, "slice"), false),
                Err(e) => s.notify(e, true),
            },
            Some(3) => match s.regions_to_clips(clip_id) {
                Ok(n) => s.notify(count(n, "clip"), false),
                Err(e) => s.notify(e, true),
            },
            Some(4) => {
                if let Err(e) = s.regions_to_samplers(asset) {
                    s.notify(e, true);
                }
            }
            Some(5) => {
                match s.regions_to_pattern(clip_id) {
                    Ok(_) => s.notify("Added a sliced Sampler and a pattern that plays it", false),
                    Err(e) => s.notify(e, true),
                }
            }
            Some(6) => match s.regions_to_instrument(clip_id) {
                Ok(Some(ch)) => {
                    ws.selected_channel = Some(ch);
                    s.notify(
                        if s.instrument_reused() {
                            "Updated the notes of the Sampler already playing these regions"
                        } else {
                            "Added a Sampler that plays the regions by pitch"
                        },
                        false,
                    );
                }
                Ok(None) => s.notify("Finding the regions' pitches…", false),
                Err(e) => s.notify(e, true),
            },
            Some(7) => {
                let start = s.recordings_dir();
                if let Some(dir) = crate::dialogs::folder(&start)
                    && let Err(e) = s.export_regions(asset, &dir)
                {
                    s.notify(e, true);
                }
            }
            _ => {}
        }
        if busy {
            chosen = None;
            trim_chosen = false;
        }
        let keys = !busy && !ui.any_popup() && !ui.text_focus();
        if keys && ui.input.take_key(&peel_ui::Key::Character("m".into()), false, Some(false)) {
            add_mark = true;
        }
        if add_mark {
            let made = match (ws.sample.selection, ws.sample.cursor) {
                (Some((a, b)), _) => Some(s.add_audio_marker(asset, a, Some(b))),
                (None, Some(c)) => Some(s.add_audio_marker(asset, c, None)),
                (None, None) => None,
            };
            if let Some(Err(e)) = made {
                s.notify(e, true);
            }
        }
        let copy_key = keys && ui.input.take_command("c", false);
        let cut_key = keys && ui.input.take_command("x", false);
        let paste_key = keys && ui.input.take_command("v", false);
        if (copy.clicked || copy_key || cut_key)
            && let Some(range) = ws.sample.selection
        {
            match s.copy_audio(clip_id, range) {
                Ok(()) if cut_key => {
                    chosen = Some(AudioEdit::Delete);
                }
                Ok(()) => {}
                Err(e) => s.notify(e, true),
            }
        }
        if (paste.clicked || paste_key) && !busy {
            match &paste_refusal {
                None => chosen = Some(AudioEdit::Paste),
                Some(why) if paste_key => s.notify(why.clone(), true),
                Some(_) => {}
            }
        }
        // Play and Fit sit at the right end.
        let fit_r = bar.cut_right(52.0);
        bar.cut_right(4.0);
        let play_r = bar.cut_right(64.0);
        bar.cut_right(12.0);
        let fit = ui.button(W::new(("sample-fit", clip_id)), fit_r, "Fit");
        ui.tooltip(&fit, "Show the whole file");
        if fit.clicked {
            ws.sample.view = None;
        }
        let auditioning = ws.sample.audition.is_some();
        let play = ui.button(
            W::new(("sample-play", clip_id)),
            play_r,
            if auditioning { "Stop" } else { "Play" },
        );
        ui.tooltip(&play, "Hear the selection, or what is in view");
        let mut play_clicked = play.clicked;
        let scope = if busy {
            "Processing…".to_string()
        } else {
            match ws.sample.selection {
                Some((a, b)) => {
                    let band = match ws.sample.band.filter(|_| ws.sample.spectrum) {
                        Some((lo, hi)) if hi >= 1_000.0 => {
                            format!("  ·  {:.1}–{:.1} kHz", lo / 1_000.0, hi / 1_000.0)
                        }
                        Some((lo, hi)) => format!("  ·  {lo:.0}–{hi:.0} Hz"),
                        None => String::new(),
                    };
                    format!("Selection  {a:.3}–{b:.3} s  ({:.3} s){band}", b - a)
                }
                None => match ws.sample.cursor {
                    Some(c) => format!("Cursor  {c:.3} s"),
                    None => "Whole file".to_string(),
                },
            }
        };

        let foot = body.cut_bottom(40.0);
        let ruler = body.cut_top(20.0);
        let mark_lane = body.cut_top(20.0);
        let channels = info.as_ref().map_or(1, |a| a.channels.max(1)) as usize;
        let plot = body;
        // Zoom with Cmd/Ctrl+wheel or a pinch, around the pointer; scroll
        // to move along the file.
        let (mut v0, mut v1) = ws.sample.view.unwrap_or((0.0, duration));
        if ui.pointer_in(Rect {
            y: ruler.y,
            h: plot.bottom() - ruler.y,
            ..plot
        }) {
            let sc = ui.input.scroll;
            let zoom = ui.input.zoom;
            let span = v1 - v0;
            if zoom != 0.0 || (sc.y != 0.0 && ui.input.modifiers.command()) {
                let f = if zoom != 0.0 {
                    1.0 / (1.0 + f64::from(zoom))
                } else {
                    (1.0 - f64::from(sc.y) * 0.004).clamp(0.5, 2.0)
                };
                let px = ui.pointer().map_or(0.5, |p| f64::from((p.x - plot.x) / plot.w));
                let at = v0 + px * span;
                let new = (span * f).clamp(MIN_VIEW_S.min(duration), duration);
                v0 = at - px * new;
                v1 = v0 + new;
            } else if sc != peel_ui::Vec2::ZERO {
                let d = if sc.x != 0.0 { sc.x } else { sc.y };
                let dt = -f64::from(d) / f64::from(plot.w) * span;
                v0 += dt;
                v1 += dt;
            }
            if sc != peel_ui::Vec2::ZERO || zoom != 0.0 {
                ui.input.scroll = peel_ui::Vec2::ZERO;
                ui.input.zoom = 0.0;
            }
        }
        // Keep the view inside the file.
        let span = (v1 - v0).clamp(MIN_VIEW_S.min(duration), duration);
        v0 = v0.clamp(0.0, duration - span);
        v1 = v0 + span;
        ws.sample.view = (span < duration - 1e-9).then_some((v0, v1));
        let x_of = |sec: f64| plot.x + ((sec - v0) / span) as f32 * plot.w;
        let sec_of = |x: f32| (v0 + f64::from((x - plot.x) / plot.w) * span).clamp(0.0, duration);
        ui.scene.push_clip(Rect {
            y: ruler.y,
            h: plot.bottom() - ruler.y,
            ..plot
        });

        // Ruler in seconds, at a step that leaves room for the labels.
        let step = [
            0.001, 0.002, 0.005, 0.01, 0.02, 0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0,
            60.0,
        ]
        .into_iter()
        .find(|st| plot.w / (span / st) as f32 >= 70.0)
        .unwrap_or(120.0);
        let mut sec = (v0 / step).floor() * step;
        while sec <= v1 + 1e-9 {
            let x = x_of(sec);
            ui.scene.vline(x, ruler.bottom() - 6.0, ruler.bottom(), t.line_strong);
            ui.scene.vline(x, plot.y, plot.bottom(), t.line.alpha(0.5));
            // A label that would run off the end is left out.
            let label = seconds_label(sec, step);
            if x + 4.0 + ui.measure(&label, t.caption).x > plot.right() {
                sec += step;
                continue;
            }
            ui.text(
                Rect {
                    x: x + 3.0,
                    y: ruler.y,
                    w: 60.0,
                    h: ruler.h - 4.0,
                },
                &label,
                t.caption,
                t.text_faint,
                Align::Start,
            );
            sec += step;
        }

        // One lane per channel.
        let peaks = s.audio_peaks(asset);
        let buffer = s.sample(asset);
        let engine_rate = buffer.as_ref().map_or(48_000.0, |b| f64::from(b.sample_rate));
        let lane_h = plot.h / channels as f32;
        let wave = t.accent.mix(t.text, 0.15);
        let nyquist = buffer.as_ref().map_or(24_000.0, |b| b.sample_rate / 2.0);
        let octaves = (nyquist / LOW_HZ).ln();
        let y_of_hz = |hz: f32| {
            plot.bottom() - ((hz.max(LOW_HZ) / LOW_HZ).ln() / octaves).clamp(0.0, 1.0) * plot.h
        };
        let hz_of_y = |y: f32| LOW_HZ * (((plot.bottom() - y) / plot.h).clamp(0.0, 1.0) * octaves).exp();
        if ws.sample.spectrum {
            draw_spectrum(ui, plot, &t, buffer.as_deref(), (v0, v1), asset, &mut ws.sample);
            // Frequencies up the left edge.
            for (hz, label) in [(100.0f32, "100 Hz"), (1_000.0, "1 kHz"), (10_000.0, "10 kHz")] {
                if hz >= nyquist {
                    continue;
                }
                let y = y_of_hz(hz);
                ui.scene.hline(plot.x, plot.right(), y, t.line.alpha(0.35));
                ui.text(
                    Rect {
                        x: plot.x + 4.0,
                        y: y - 16.0,
                        w: 60.0,
                        h: 14.0,
                    },
                    label,
                    t.caption,
                    t.text_dim,
                    Align::Start,
                );
            }
        }
        for ch in (0..channels).filter(|_| !ws.sample.spectrum) {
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
            let (f0, f1) = ((v0 * engine_rate) as usize, (v1 * engine_rate).ceil() as usize);
            let amp = lr.h * 0.46;
            let ch_peaks = ch.min(peaks.channels().saturating_sub(1));
            // Zoomed in past the summary's finest blocks, the samples
            // themselves are drawn.
            let per_col = (f1 - f0) as f64 / cols as f64;
            let columns: Vec<(f32, f32)> = match &buffer {
                Some(buf) if per_col < 64.0 => {
                    let data = &buf.channels[ch.min(buf.channels.len() - 1)];
                    let n = data.len();
                    (0..cols)
                        .map(|i| {
                            let a = (f0 as f64 + i as f64 * per_col) as usize;
                            let b = ((f0 as f64 + (i + 1) as f64 * per_col).ceil() as usize)
                                .max(a + 1);
                            // Reach one sample back so the trace joins up.
                            let range = a.saturating_sub(1).min(n)..b.min(n);
                            data[range].iter().fold((f32::MAX, f32::MIN), |(lo, hi), x| {
                                (lo.min(*x), hi.max(*x))
                            })
                        })
                        .filter(|(lo, hi)| lo <= hi)
                        .collect()
                }
                _ => peaks.query_channel(ch_peaks, f0, f1, cols).collect(),
            };
            for (i, (lo, hi)) in columns.into_iter().enumerate() {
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

        // Markers and regions, in their own lane under the ruler.
        let marks = info.as_ref().map(|a| a.markers.clone()).unwrap_or_default();
        let mark_menu = W::new(("sample-mark-menu", clip_id));
        for (i, m) in marks.iter().enumerate() {
            let x0 = x_of(m.start);
            let x1 = m.end.map_or(x0, x_of);
            // A region's note, when it has one, follows its name.
            let label = match m.pitch.filter(|_| m.end.is_some()) {
                Some(p) => format!(
                    "{}  {}",
                    m.name,
                    crate::util::note_name(p.round().clamp(0.0, 127.0) as u8)
                ),
                None => m.name.clone(),
            };
            let label_w = ui.measure(&label, t.caption).x + 8.0;
            let hit = Rect {
                x: x0,
                y: mark_lane.y + 2.0,
                w: (x1 - x0).max(label_w + 4.0),
                h: mark_lane.h - 4.0,
            };
            if hit.right() < plot.x || hit.x > plot.right() {
                continue;
            }
            let colour = t.text;
            match m.end {
                Some(_) => {
                    ui.scene.rect(hit, 3.0, colour.alpha(0.10));
                    ui.scene.vline(x0, hit.y, plot.bottom(), colour.alpha(0.35));
                    ui.scene.vline(x1, hit.y, plot.bottom(), colour.alpha(0.35));
                }
                None => {
                    ui.scene.vline(x0, hit.y, plot.bottom(), colour.alpha(0.55));
                }
            }
            ui.text(
                Rect {
                    x: x0 + 4.0,
                    w: (hit.w - 6.0).max(0.0),
                    ..hit
                },
                &label,
                t.caption,
                t.text_dim,
                Align::Start,
            );
            let resp = ui.interact(W::new(("sample-mark", m.id)), hit);
            ui.tooltip(
                &resp,
                "Click to go there, drag to move; right-click to rename or remove",
            );
            let gesture = W::new(("sample-mark-drag", m.id)).0;
            let span = (m.start, m.end);
            // Pressing grabs; only moving a few pixels makes it a drag, so
            // a click never nudges a marker or parts joined slices.
            let drag = |ui: &mut Ui,
                        s: &mut Session,
                        st: &mut SampleState,
                        r: &peel_ui::Response,
                        edge: MarkerEdge,
                        at: f64| {
                if r.released {
                    s.doc.end_gesture();
                }
                let (Some(p), id) = (ui.input.pointer, r.id) else {
                    return;
                };
                if r.pressed {
                    st.mark_press = Some((id, p.x, sec_of(p.x) - at, false));
                    if st.hits.as_ref().is_none_or(|(a, _)| *a != asset) {
                        st.hits = s.audio_hits(asset).map(|h| (asset, h));
                    }
                }
                let Some((pid, x, grab, moving)) = st.mark_press else {
                    return;
                };
                if pid != id || !r.dragging {
                    return;
                }
                let moving = moving || (p.x - x).abs() >= 3.0;
                st.mark_press = Some((pid, x, grab, moving));
                if !moving {
                    return;
                }
                if edge == MarkerEdge::Whole {
                    ui.set_cursor(CursorIcon::Grabbing);
                }
                // Within a few pixels of a hit, the edge lands on it;
                // Alt drags freely.
                let raw = sec_of(p.x) - grab;
                // Other regions' edges count too, so a region can be
                // brought back against its neighbour.
                let edges = marks
                    .iter()
                    .filter(|o| o.id != m.id)
                    .flat_map(|o| [Some(o.start), o.end])
                    .flatten()
                    // A joined neighbour's edge moves along with this one.
                    .filter(|&x| x != m.start && Some(x) != m.end);
                let hits = st
                    .hits
                    .as_ref()
                    .filter(|(a, _)| *a == asset)
                    .map(|(_, h)| h.as_slice())
                    .unwrap_or_default();
                let snapped = (!ui.input.modifiers.alt)
                    .then(|| {
                        hits.iter()
                            .copied()
                            .chain(edges)
                            .filter(|&h| (x_of(h) - x_of(raw)).abs() <= SNAP_PX)
                            .min_by(|a, b| (a - raw).abs().total_cmp(&(b - raw).abs()))
                    })
                    .flatten();
                s.drag_audio_marker(asset, m.id, edge, snapped.unwrap_or(raw), gesture);
                // A selection of the region follows it.
                if let (Some(old_end), Some(sel)) = (span.1, st.selection)
                    && sel == (span.0, old_end)
                    && let Some(now) = s
                        .project()
                        .asset(asset)
                        .and_then(|a| a.markers.iter().find(|x| x.id == m.id))
                    && let Some(e) = now.end
                {
                    st.selection = Some((now.start, e));
                    st.band = None;
                }
            };
            drag(ui, s, &mut ws.sample, &resp, MarkerEdge::Whole, m.start);
            // A region's edges drag on their own; an edge shared with the
            // next region moves both.
            if let Some(e) = m.end {
                for (edge, x, at) in [(MarkerEdge::Start, x0, m.start), (MarkerEdge::End, x1, e)] {
                    let grip = Rect {
                        x: x - 4.0,
                        w: 8.0,
                        ..hit
                    };
                    let r = ui.interact(W::new(("sample-mark-edge", m.id, edge as u8)), grip);
                    if r.hovered || r.active {
                        ui.set_cursor(CursorIcon::EwResize);
                        ui.scene.vline(x, hit.y, plot.bottom(), colour.alpha(0.9));
                        ui.tooltip(&r, &format!("{at:.3} s"));
                    }
                    drag(ui, s, &mut ws.sample, &r, edge, at);
                }
            }
            if resp.clicked {
                match m.end {
                    Some(e) => {
                        ws.sample.selection = Some((m.start, e));
                        ws.sample.band = None;
                        ws.sample.cursor = None;
                    }
                    None => {
                        ws.sample.selection = None;
                        ws.sample.cursor = Some(m.start);
                    }
                }
            }
            if resp.secondary_clicked {
                ws.sample.mark_menu = Some((i, hit));
                ui.open_popup(mark_menu, hit);
            }
        }
        // While a marker moves, ticks show the hits it can land on.
        if ws.sample.mark_press.is_some_and(|(.., moving)| moving)
            && !ui.input.modifiers.alt
            && let Some((a, hits)) = &ws.sample.hits
            && *a == asset
        {
            for &h in hits {
                let x = x_of(h);
                if x >= plot.x && x <= plot.right() {
                    ui.scene
                        .vline(x.round(), plot.y, plot.y + 10.0, t.accent.alpha(0.8));
                }
            }
        }
        if let Some((i, at)) = ws.sample.mark_menu
            && let Some(m) = marks.get(i)
        {
            let mut items = vec![MenuItem::new("Rename…"), MenuItem::new("Remove")];
            if m.end.is_some() {
                // A region's note: where a Sampler in zone mode plays it.
                items.push(MenuItem::Separator);
                items.push(MenuItem::new("Set note…"));
                items.push(MenuItem::new("Clear note").enabled(m.pitch.is_some()));
            }
            match ui.menu(mark_menu, vec2(at.x, at.bottom() + 4.0), &items) {
                Some(0) => crate::rename::open(ui, W::new(("sample-mark-rename", clip_id)), at, &m.name),
                Some(1) => s.remove_audio_marker(asset, m.id),
                Some(3) => {
                    let now = m
                        .pitch
                        .map_or(60, |p| p.round().clamp(0.0, 127.0) as u8);
                    crate::rename::open(
                        ui,
                        W::new(("sample-mark-note", clip_id)),
                        at,
                        &crate::util::note_name(now),
                    );
                }
                Some(4) => s.set_region_pitch(asset, m.id, None),
                _ => {}
            }
            if !ui.is_popup_open(mark_menu) {
                ws.sample.renaming = Some(m.id);
                ws.sample.noting = Some(m.id);
                ws.sample.mark_menu = None;
            }
        }
        if let Some(text) = crate::rename::show(ui, W::new(("sample-mark-note", clip_id)))
            && let Some(id) = ws.sample.noting
        {
            match crate::util::parse_note(&text) {
                Some(k) => s.set_region_pitch(asset, id, Some(f32::from(k))),
                None => s.notify("Type a note such as C3, F#2 or a MIDI number", true),
            }
        }
        if let Some(name) = crate::rename::show(ui, W::new(("sample-mark-rename", clip_id)))
            && let Some(id) = ws.sample.renaming
        {
            s.rename_audio_marker(asset, id, &name);
        }

        // Selecting: drag across the lanes; a click clears.
        let resp = ui.interact(W::new(("sample-plot", clip_id)), plot);
        if resp.hovered {
            ui.set_cursor(CursorIcon::Text);
        }
        if resp.pressed
            && let Some(p) = ui.input.pointer
        {
            let at = sec_of(p.x).clamp(0.0, duration);
            ws.sample.drag_from = Some(at);
            ws.sample.cursor = Some(at);
            ws.sample.selection = None;
            ws.sample.band = None;
            ws.sample.drag_hz = ws.sample.spectrum.then(|| hz_of_y(p.y));
        }
        if (resp.dragging || resp.active)
            && let (Some(from), Some(p)) = (ws.sample.drag_from, ui.input.pointer)
        {
            let to = sec_of(p.x);
            ws.sample.selection = (f64::from((x_of(to) - x_of(from)).abs()) >= 3.0)
                .then(|| (from.min(to).max(0.0), from.max(to).min(duration)));
            if ws.sample.selection.is_some() {
                ws.sample.cursor = None;
            }
            // In the spectrum, a drag up or down as well boxes a band.
            ws.sample.band = ws.sample.drag_hz.and_then(|h0| {
                let h1 = hz_of_y(p.y);
                ((y_of_hz(h0) - y_of_hz(h1)).abs() >= 4.0).then(|| (h0.min(h1), h0.max(h1)))
            });
        }
        if !ui.input.down[0] {
            ws.sample.drag_from = None;
            ws.sample.drag_hz = None;
            ws.sample.mark_press = None;
        }
        if resp.double_clicked {
            // The second press is not the start of a drag.
            ws.sample.drag_from = None;
            ws.sample.cursor = None;
            ws.sample.selection = Some((w0.max(0.0), w1.min(duration)));
            ws.sample.band = None;
        }
        if let Some((a, b)) = ws.sample.selection {
            let sel = match ws.sample.band.filter(|_| ws.sample.spectrum) {
                Some((lo, hi)) => {
                    let r = Rect {
                        x: x_of(a),
                        y: y_of_hz(hi),
                        w: (x_of(b) - x_of(a)).max(1.0),
                        h: (y_of_hz(lo) - y_of_hz(hi)).max(1.0),
                    };
                    ui.scene.outline(r, 0.0, 1.0, t.text);
                    r
                }
                None => Rect {
                    x: x_of(a),
                    w: (x_of(b) - x_of(a)).max(1.0),
                    ..plot
                },
            };
            ui.scene.rect(sel, 0.0, t.text.alpha(0.12));
            if sel.h >= plot.h - 0.5 {
                ui.scene.vline(sel.x, ruler.y, plot.bottom(), t.text);
                ui.scene.vline(sel.right(), ruler.y, plot.bottom(), t.text);
            }
        }
        if let (Some(c), None) = (ws.sample.cursor, ws.sample.selection) {
            ui.scene.vline(x_of(c), ruler.y, plot.bottom(), t.text.alpha(0.7));
        }
        // An audition's own playhead, until it reaches the end.
        if let Some((a, b, t0)) = ws.sample.audition {
            let sec = a + (ui.time() - t0);
            if sec >= b {
                ws.sample.audition = None;
            } else {
                ui.scene.vline(x_of(sec), ruler.y, plot.bottom(), t.text);
                ui.request_repaint();
            }
        }
        // Playhead, where the clip is playing this file.
        let at = s.position();
        if !reversed && (clip.start.as_f64()..clip.end().as_f64()).contains(&at) {
            let sec = w0 + (tempo.beat_to_seconds(at) - tempo.beat_to_seconds(clip.start.as_f64())) / ratio;
            let x = x_of(sec);
            ui.scene.vline(x, ruler.y, plot.bottom(), t.accent);
            ui.request_repaint();
        }
        ui.scene.pop_clip();
        if play_clicked && ws.sample.audition.is_some() {
            s.stop_preview();
            ws.sample.audition = None;
            play_clicked = false;
        }
        if play_clicked {
            let range = ws.sample.selection.unwrap_or((v0, v1));
            if s.audition_audio(asset, range) {
                ws.sample.audition = Some((range.0, range.1, ui.time()));
            }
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
        let mut line1 = foot.cut_top(20.0);
        // Waveform or spectrum.
        let mut view_r = line1.cut_right(150.0);
        line1.cut_right(12.0);
        let half = view_r.w / 2.0;
        for (k, (label, on)) in [("Wave", false), ("Spectrum", true)].into_iter().enumerate() {
            let r = view_r.cut_left(half).shrink2(1.0, 1.0);
            let picked = ws.sample.spectrum == on;
            let b = ui.interact_button(W::new(("sample-view", k)), r, label);
            ui.scene.rect(
                r,
                t.radius_s,
                if picked { t.raised } else if b.hovered { t.raised.alpha(0.5) } else { t.well },
            );
            ui.text(r, label, t.caption, if picked { t.text } else { t.text_dim }, Align::Center);
            ui.focus_ring(b.id, r, t.radius_s);
            ui.tooltip(
                &b,
                if on {
                    "Show the frequencies: drag a box around a sound to repair or reduce it (More)"
                } else {
                    "Show the waveform"
                },
            );
            if b.clicked {
                ws.sample.spectrum = on;
                if !on {
                    ws.sample.band = None;
                }
            }
        }
        // What the edits apply to, at the right of the readout.
        ui.text(
            line1,
            &scope,
            t.label,
            if busy { t.accent } else { t.text_dim },
            Align::End,
        );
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
        let cmd = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };
        ui.text(
            foot,
            &format!(
                "{}{cmd}+scroll zooms. Each edit makes a new file and the original is never changed.{shared}",
                if ws.sample.spectrum {
                    "Drag a box around a click or noise, then repair or reduce it from More. "
                } else {
                    "Drag to select, or click to place the cursor for a paste; double-click selects the clip's part. "
                }
            ),
            t.caption,
            t.text_faint,
            Align::Start,
        );

        if trim_chosen && let Some(span) = trim {
            ws.sample.selection = Some(span);
            ws.sample.band = None;
            chosen = Some(AudioEdit::Crop);
        }
        if let Some(edit) = chosen {
            let range = if edit == AudioEdit::Paste {
                paste_at
            } else {
                ws.sample.selection
            };
            match s.edit_audio(clip_id, range, edit) {
                // A cut moves the audio, so the selection no longer marks
                // the same sound.
                Ok(()) if edit.changes_length() => {
                    ws.sample.selection = None;
                    ws.sample.cursor = None;
                    ws.sample.view = None;
                }
                Ok(()) => {}
                Err(e) => s.notify(e, true),
            }
        }
        ui.scene.pop_clip();
    });
}

/// Draws the spectrogram of what is in view. Columns sit on a grid of
/// times whose step moves in quarter octaves as the view zooms, so a
/// scroll or a small zoom reuses the columns already worked out.
fn draw_spectrum(
    ui: &mut Ui,
    plot: Rect,
    t: &peel_ui::Theme,
    buffer: Option<&peel_media::SampleBuffer>,
    (v0, v1): (f64, f64),
    asset: Id,
    st: &mut SampleState,
) {
    ui.scene.rect(plot, 3.0, t.well);
    let Some(buf) = buffer else {
        ui.text(plot, "Loading audio…", t.label, t.text_faint, Align::Center);
        return;
    };
    let rows = (plot.h / 3.0).max(1.0) as usize;
    let span = (v1 - v0).max(1e-6);
    let wanted = span / f64::from((plot.w / 3.0).max(1.0));
    let step = 2f64.powf((wanted.log2() * 4.0).round() / 4.0);
    let key = (asset, step.to_bits(), rows);
    if st.spectrogram.as_ref().is_none_or(|g| g.key != key) {
        st.spectrogram = Some(Spectrogram {
            key,
            columns: std::collections::HashMap::new(),
        });
    }
    let Some(g) = st.spectrogram.as_mut() else {
        return;
    };
    let first = (v0 / step).floor() as i64;
    let last = (v1 / step).ceil() as i64;
    let missing: Vec<i64> = (first..=last)
        .filter(|i| !g.columns.contains_key(i))
        .collect();
    if !missing.is_empty() {
        g.columns
            .extend(spectrum_columns(buf, step, &missing, rows));
    }
    // Keep what is near the view.
    let width = last - first;
    if g.columns.len() as i64 > width * 4 {
        g.columns
            .retain(|i, _| (first - width..=last + width).contains(i));
    }
    // The loudest in view is the top of the scale, so quiet files show
    // as clearly as loud ones.
    let top = (first..=last)
        .filter_map(|i| g.columns.get(&i))
        .flat_map(|c| c.iter())
        .fold(FLOOR_DB, |a, &b| a.max(b))
        .min(0.0);
    // Quiet is the panel; loud runs through the accent to near white.
    const STEPS: usize = 24;
    let deep = t.accent.mix(t.well, 0.35);
    let colour = |v: f32| {
        if v < 0.6 {
            t.well.mix(deep, v / 0.6)
        } else {
            deep.mix(t.text, (v - 0.6) / 0.4)
        }
    };
    let rh = plot.h / rows as f32;
    let cw = (step / span) as f32 * plot.w;
    let level =
        |db: f32| (((db - top - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0) * STEPS as f32) as usize;
    for i in first..=last {
        let Some(col) = g.columns.get(&i) else {
            continue;
        };
        let x = plot.x + ((i as f64 * step - step / 2.0 - v0) / span) as f32 * plot.w;
        // Rows of the same shade are drawn as one rectangle.
        let mut r = 0;
        while r < rows {
            let q = level(col[r]);
            let mut end = r + 1;
            while end < rows && level(col[end]) == q {
                end += 1;
            }
            if q > 2 {
                ui.scene.rect(
                    Rect {
                        x,
                        y: plot.bottom() - end as f32 * rh,
                        w: cw + 0.5,
                        h: (end - r) as f32 * rh + 0.5,
                    },
                    0.0,
                    colour(q as f32 / STEPS as f32),
                );
            }
            r = end;
        }
    }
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
    } else if step < 0.01 {
        format!("{sec:.3}")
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

/// The file's channel count, or 1 when unknown.
fn channels_of(info: &Option<peel_document::AudioAsset>) -> u16 {
    info.as_ref().map_or(1, |a| a.channels.max(1))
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
