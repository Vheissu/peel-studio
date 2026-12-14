//! Pattern variations and the Playlist clips that share them.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use peel_document::{Arrangement, Clip, ClipContent, Id, PadTarget, Pattern, Project, Track};
use peel_session::Session;

use crate::workspace::Workspace;

pub fn duplicate(project: &Project, source: &Pattern) -> Pattern {
    source.duplicate(crate::util::next_name(
        &source.name,
        project.patterns.iter().map(|p| p.name.as_str()),
    ))
}

pub fn channels(source: &Pattern) -> HashSet<Id> {
    source
        .notes
        .iter()
        .map(|n| n.channel)
        .chain(source.controllers.iter().map(|l| l.channel))
        .collect()
}

/// Divide a single independent copy in rack order. A channel with only
/// controller moves still gets a pattern, and no other part receives them.
fn split_parts(project: &Project, source: &Pattern) -> Vec<Pattern> {
    let used = channels(source);
    if used.len() < 2 {
        return Vec::new();
    }
    let mut parts = Vec::new();
    let mut index = HashMap::new();
    let mut taken: HashSet<_> = project.patterns.iter().map(|pt| pt.name.clone()).collect();
    for ch in project.channels.iter().filter(|c| used.contains(&c.id)) {
        let mut name = format!("{} · {}", source.name, ch.name);
        if taken.contains(&name) {
            name = crate::util::next_name(&name, taken.iter().map(String::as_str));
        }
        taken.insert(name.clone());
        index.insert(ch.id, parts.len());
        parts.push(Pattern {
            id: Id::new(),
            name,
            color: ch.color,
            length: source.length,
            notes: Vec::new(),
            expression: Vec::new(),
            controllers: Vec::new(),
        });
    }
    if parts.len() != used.len() {
        return Vec::new();
    }
    let copy = source.duplicate(String::new());
    let mut curves: HashMap<_, _> = copy.expression.into_iter().map(|e| (e.note, e)).collect();
    for note in copy.notes {
        let part = &mut parts[index[&note.channel]];
        if let Some(curve) = curves.remove(&note.id) {
            part.expression.push(curve);
        }
        part.notes.push(note);
    }
    for lane in copy.controllers {
        parts[index[&lane.channel]].controllers.push(lane);
    }
    parts
}

fn uses(clip: &Clip, source: Id) -> bool {
    matches!(clip.content, ClipContent::Pattern { pattern } if pattern == source)
}

/// Highlight every linked clip in this arrangement without moving playback.
pub fn select_clips(s: &Session, ws: &mut Workspace, source: Id) {
    let arr = s.project().arrangement();
    let view = &mut ws.playlist;
    view.selection = arr
        .clips
        .iter()
        .filter(|c| uses(c, source))
        .map(|c| c.id)
        .collect();
    if let Some(first) = arr
        .clips
        .iter()
        .filter(|c| uses(c, source))
        .min_by_key(|c| c.start)
    {
        let lane = arr
            .tracks
            .iter()
            .position(|t| t.id == first.track)
            .unwrap_or(0);
        view.fit = 0;
        view.scroll_beats = (first.start.as_f64() as f32 - 24.0 / view.zoom_x).max(0.0);
        view.scroll_y = lane as f32 * view.lane_h;
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Variation {
    Unique,
    Split,
}

/// One new source per part, shared among the selected clips. Only those
/// clips change. Even the last use leaves the old pattern in the project.
pub fn vary_selection(s: &mut Session, ws: &mut Workspace, source: Id, action: Variation) {
    let p = s.project();
    let Some(pt) = p.pattern(source) else { return };
    let selection = &ws.playlist.selection;
    let selected: Vec<_> = p
        .arrangement()
        .clips
        .iter()
        .filter(|c| selection.contains(&c.id))
        .collect();
    if selected.is_empty() || selected.iter().any(|c| !uses(c, source)) {
        return;
    }
    let lanes: HashSet<_> = selected.iter().map(|c| c.track).collect();
    let (label, parts) = match action {
        Variation::Unique => ("Make unique", vec![duplicate(p, pt)]),
        Variation::Split => ("Split by channel", split_parts(p, pt)),
    };
    let Some(first) = parts.first() else { return };
    let first_id = first.id;
    let new_selection = s.doc.edit(label, |p| {
        let arr = p.arrangement_mut();
        let mut created = HashSet::new();
        // The first part stays on its lane. Insert the rest immediately
        // below, sharing the same lanes across repeated instances.
        let mut targets = HashMap::new();
        if parts.len() > 1 {
            let tracks = std::mem::take(&mut arr.tracks);
            for track in tracks {
                let (id, muted) = (track.id, track.muted);
                arr.tracks.push(track);
                if lanes.contains(&id) {
                    for part in &parts[1..] {
                        let lane = Id::new();
                        targets.insert((id, part.id), lane);
                        arr.tracks.push(Track {
                            id: lane,
                            name: part.name.clone(),
                            color: Some(part.color),
                            muted,
                        });
                    }
                }
            }
        }
        let mut extra = Vec::new();
        for clip in arr.clips.iter_mut().filter(|c| selection.contains(&c.id)) {
            clip.content = ClipContent::Pattern { pattern: first_id };
            created.insert(clip.id);
            for part in &parts[1..] {
                let id = Id::new();
                created.insert(id);
                extra.push(Clip {
                    id,
                    track: targets[&(clip.track, part.id)],
                    content: ClipContent::Pattern { pattern: part.id },
                    ..clip.clone()
                });
            }
        }
        arr.clips.extend(extra);
        for lane in lanes {
            update_slot(arr, lane, source, first_id);
        }
        p.patterns.extend(parts.into_iter().map(Arc::new));
        created
    });
    ws.playlist.selection = new_selection;
    s.select_pattern(first_id);
}

/// Launch settings follow the clip on its existing lane. A learned pad
/// stays with the old slot until its last instance on that lane moves.
fn update_slot(arr: &mut Arrangement, lane: Id, source: Id, replacement: Id) {
    let mut launch = arr.launch_for(lane, source);
    launch.source = replacement;
    arr.set_launch(launch);
    if !arr.clips.iter().any(|c| c.track == lane && uses(c, source)) {
        arr.launch.retain(|l| l.lane != lane || l.source != source);
        for pad in &mut arr.pads {
            if pad.target == (PadTarget::Slot { lane, source }) {
                pad.target = PadTarget::Slot {
                    lane,
                    source: replacement,
                };
            }
        }
    }
}

/// Count all arrangements in one pass, including muted instances.
pub fn usage(project: &Project) -> HashMap<Id, usize> {
    let mut counts = HashMap::new();
    for clip in project.arrangements.iter().flat_map(|a| &a.clips) {
        if let ClipContent::Pattern { pattern } = clip.content {
            *counts.entry(pattern).or_default() += 1;
        }
    }
    counts
}

pub fn add(s: &mut Session, from: Option<Id>) {
    let project = s.project();
    let (label, pattern) = match from {
        Some(source) => {
            let Some(pt) = project.pattern(source) else {
                return;
            };
            ("Duplicate pattern", duplicate(project, pt))
        }
        None => {
            let n = project.patterns.len();
            let name = (n + 1..)
                .map(|i| format!("Pattern {i}"))
                .find(|name| project.patterns.iter().all(|pt| pt.name != *name))
                .unwrap();
            (
                "New pattern",
                Pattern {
                    id: Id::new(),
                    name,
                    color: peel_document::PALETTE[(n * 5 + 3) % peel_document::PALETTE.len()],
                    length: project.time_signature.bar_length(),
                    notes: vec![],
                    expression: vec![],
                    controllers: vec![],
                },
            )
        }
    };
    let id = pattern.id;
    s.doc.edit(label, |p| p.patterns.push(Arc::new(pattern)));
    s.select_pattern(id);
}

pub fn remove(s: &mut Session, ws: &mut Workspace, pid: Id) {
    let p = s.project();
    if p.patterns.len() <= 1 || s.pattern_recording_active() {
        return;
    }
    let Some(index) = p.patterns.iter().position(|pt| pt.id == pid) else {
        return;
    };
    let was_selected = s.selected_pattern() == pid;
    s.doc.edit("Delete pattern", |p| {
        p.patterns.remove(index);
        for arr in &mut p.arrangements {
            let mapped = |pad: &peel_document::Pad| matches!(pad.target, PadTarget::Slot { source, .. } if source == pid);
            if arr.clips.iter().any(|c| uses(c, pid))
                || arr.launch.iter().any(|l| l.source == pid)
                || arr.pads.iter().any(mapped)
            {
                let arr = Arc::make_mut(arr);
                arr.clips.retain(|c| !uses(c, pid));
                arr.launch.retain(|l| l.source != pid);
                arr.pads.retain(|pad| !mapped(pad));
            }
        }
    });
    let p = s.project();
    let remaining: HashSet<_> = p.arrangement().clips.iter().map(|c| c.id).collect();
    ws.playlist.selection.retain(|id| remaining.contains(id));
    if was_selected {
        s.select_pattern(p.patterns[index.min(p.patterns.len() - 1)].id);
    }
}
